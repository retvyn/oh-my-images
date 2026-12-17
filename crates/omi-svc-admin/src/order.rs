use std::str::FromStr;

use omi_core::model::{
    ORDER_STATUS_CANCELLED as ST_CANC, ORDER_STATUS_EXPIRED as ST_EXP,
    ORDER_STATUS_PAID as ST_PAID, ORDER_STATUS_PENDING as ST_PEND,
    ORDER_STATUS_REFUNDED as ST_REFUND, Order, OrderPayment, OrderPreview, OrderStatus,
    PAYMENT_STATUS_CLOSED as PAY_CLOSED, PAYMENT_STATUS_FAILED as PAY_FAIL,
    PAYMENT_STATUS_INITIATED as PAY_INIT, PAYMENT_STATUS_SUCCEEDED as PAY_OK, PLAN_TYPE_CAPACITY,
    PLAN_TYPE_GROUP, PayInitResult, Plan, PlanPrice, UserCapacityGrant, UserGroupGrant,
};
use omi_core::policy::compute_coupon_discount;
use omi_core::tiering::ensure_months;
use omi_core::worker::{QueueClient, Runner};
use omi_drivers::DriverError;
use omi_drivers::payment::{
    PayInitRequest, PaymentGateway, RefundRequest, VERIFY_STATUS_CLOSED as V_CLOSED,
    VERIFY_STATUS_FAILED as V_FAIL, VERIFY_STATUS_IGNORED as V_IGN, VERIFY_STATUS_PAID as V_PAID,
    VERIFY_STATUS_PENDING as V_PEND, WebhookRequest, WebhookVerification,
    convert_cents_with_exchange_rate,
};
use omi_drivers::util::{DriverOptions, opt_string};
use omi_svc_media::factory::DriverFactory;
use tracing::warn;

use crate::coupon::{COUPON_COLS, CouponService, scan_coupon};
use crate::plan::PlanService;
use crate::util::*;

pub const JOB_TYPE_EXPIRE_PENDING_ORDERS: &str = "expire_pending_orders";
pub const JOB_TYPE_RECONCILE_CAPTURES: &str = "reconcile_uncertain_captures";

const PAY_INITIATING: &str = "initiating";
const CAP_CAPTURING: &str = "capturing";
const CAP_CAPTURED: &str = "captured";
const CAP_UNCERTAIN: &str = "capture_uncertain";
const CAP_FAILED: &str = "capture_failed";
const INIT_CLAIM_TTL_SECS: i64 = 30;
const CAPTURE_CLAIM_TTL_SECS: i64 = 60;
const DEFAULT_RECONCILE_AGE_SECS: i64 = 120;

const ORDER_LIST_Q: PageSpec = (
    "v_orders o LEFT JOIN users u ON u.id = o.user_id LEFT JOIN plans p ON p.id = o.plan_id LEFT JOIN plan_prices pp ON pp.id = o.plan_price_id",
    "o.id::text, o.trade_no, o.user_id::text, COALESCE(u.username, ''), COALESCE(u.email, ''), o.plan_id::text, COALESCE(p.name, ''), COALESCE(p.type, ''), o.plan_price_id::text, COALESCE(pp.name, ''), pp.duration_days, o.coupon_id::text, o.amount_cents, o.discount_cents, o.payable_cents, o.currency, o.status, o.paid_at, o.expires_at, o.created_at, o.is_hot",
    "o.created_at DESC",
);
const ORDER_LIST_HOT_Q: PageSpec = (
    "orders_hot o LEFT JOIN users u ON u.id = o.user_id LEFT JOIN plans p ON p.id = o.plan_id LEFT JOIN plan_prices pp ON pp.id = o.plan_price_id",
    "o.id::text, o.trade_no, o.user_id::text, COALESCE(u.username, ''), COALESCE(u.email, ''), o.plan_id::text, COALESCE(p.name, ''), COALESCE(p.type, ''), o.plan_price_id::text, COALESCE(pp.name, ''), pp.duration_days, o.coupon_id::text, o.amount_cents, o.discount_cents, o.payable_cents, o.currency, o.status, o.paid_at, o.expires_at, o.created_at, true",
    "o.created_at DESC",
);
const EXPIRE_BATCH: usize = 500;

macro_rules! order_get_sql {
    ($cond:literal) => {
        concat!(
            "SELECT o.id::text, o.trade_no, o.user_id::text, COALESCE(u.username, ''), COALESCE(u.email, ''), o.plan_id::text, COALESCE(p.name, ''), COALESCE(p.type, ''), o.plan_price_id::text, COALESCE(pp.name, ''), pp.duration_days, o.coupon_id::text, o.amount_cents, o.discount_cents, o.payable_cents, o.currency, o.status, o.paid_at, o.expires_at, o.created_at, o.is_hot, ",
            "COALESCE((SELECT json_agg(json_build_object('id', op.id::text, 'order_id', op.order_id::text, 'trade_no', op.trade_no, 'payment_no', op.payment_no, 'driver_id', op.driver_id::text, 'channel', op.channel, 'expected_cents', op.expected_cents, 'actual_cents', op.actual_cents, 'gateway_trade_no', op.gateway_trade_no, 'status', op.status, 'raw_callback', CASE WHEN $2 THEN op.raw_callback ELSE NULL END, 'created_at', op.created_at) ORDER BY op.created_at DESC) FROM v_order_payments op WHERE op.order_id = o.id), '[]'::json) ",
            "FROM v_orders o LEFT JOIN users u ON u.id = o.user_id LEFT JOIN plans p ON p.id = o.plan_id LEFT JOIN plan_prices pp ON pp.id = o.plan_price_id WHERE ",
            $cond,
            " ORDER BY o.created_at DESC LIMIT 1"
        )
    };
}
const ORDER_GET_ID: &str = order_get_sql!("o.id = $1");
const ORDER_GET_TNO: &str = order_get_sql!("o.trade_no = $1");

macro_rules! hot_sql {
    ($cond:literal, $ord:literal, $suf:literal) => {
        concat!(
            "SELECT id, trade_no, user_id, plan_id, plan_price_id, payable_cents, currency, status, expires_at, created_at FROM orders_hot WHERE ",
            $cond,
            " ORDER BY ",
            $ord,
            " LIMIT 1",
            $suf
        )
    };
}
const HOT_BY_ID: &str = hot_sql!("id = $1", "created_at DESC", "");
const HOT_BY_ID_LK: &str = hot_sql!("id = $1", "id ASC, created_at DESC", " FOR UPDATE");
const HOT_BY_TNO_LK: &str = hot_sql!("trade_no = $1", "id ASC, created_at DESC", " FOR UPDATE");

macro_rules! find_att_sql {
    ($cond:literal) => {
        concat!(
            "SELECT op.id::text, op.order_id::text, op.trade_no, op.payment_no, op.driver_id::text, op.channel, op.expected_cents, op.actual_cents, op.gateway_trade_no, op.status, op.created_at, COALESCE(NULLIF(op.raw_callback->>'expected_currency', ''), COALESCE(o.currency, '')), COALESCE(op.raw_callback->>'capture_gateway_order_id', ''), COALESCE(op.capture_state, '') ",
            "FROM order_payments_hot op LEFT JOIN orders_hot o ON o.id = op.order_id WHERE ",
            $cond,
            " ORDER BY op.created_at DESC LIMIT 1"
        )
    };
}
const FIND_ATT_BY_NO: &str = find_att_sql!("op.payment_no = $1");
const FIND_ATT_BY_GW: &str = find_att_sql!(
    "(op.gateway_trade_no = $1 OR op.raw_callback->>'capture_gateway_order_id' = $1)"
);

sql_consts!(
    ORDER_INS = "WITH o AS (INSERT INTO orders_hot (trade_no, user_id, plan_id, plan_price_id, coupon_id, amount_cents, discount_cents, payable_cents, currency, status, paid_at, expires_at, created_at) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13) RETURNING *) SELECT o.id::text, o.trade_no, o.user_id::text, COALESCE(u.username, ''), COALESCE(u.email, ''), o.plan_id::text, COALESCE(p.name, ''), COALESCE(p.type, ''), o.plan_price_id::text, COALESCE(pp.name, ''), pp.duration_days, o.coupon_id::text, o.amount_cents, o.discount_cents, o.payable_cents, o.currency, o.status, o.paid_at, o.expires_at, o.created_at, true FROM o LEFT JOIN users u ON u.id = o.user_id LEFT JOIN plans p ON p.id = o.plan_id LEFT JOIN plan_prices pp ON pp.id = o.plan_price_id",
    CAP_BUSY = "SELECT EXISTS(SELECT 1 FROM (SELECT id, status, capture_state, raw_callback, created_at FROM order_payments_hot WHERE order_id = $1 ORDER BY id ASC FOR UPDATE) x WHERE status = 'succeeded' OR (status = 'initiating' AND COALESCE(NULLIF(raw_callback->>'init_claimed_at', '')::timestamptz, created_at) > ($2::timestamptz - interval '2 minutes')) OR (status = 'initiated' AND COALESCE(capture_state, raw_callback->>'capture_state', '') IN ('capturing', 'captured', 'capture_uncertain')))",
    EXP_CAND = "SELECT id, coupon_id FROM orders_hot WHERE status = 'pending' AND expires_at <= $1 AND ($2::uuid IS NULL OR id > $2) ORDER BY id ASC LIMIT 500 FOR UPDATE SKIP LOCKED",
    EXP_BUSY = "SELECT DISTINCT order_id FROM (SELECT id, order_id, status, capture_state, raw_callback, created_at FROM order_payments_hot WHERE order_id = ANY($1) ORDER BY id ASC FOR UPDATE) x WHERE status = 'succeeded' OR (status = 'initiating' AND COALESCE(NULLIF(raw_callback->>'init_claimed_at', '')::timestamptz, created_at) > ($2::timestamptz - interval '2 minutes')) OR (status = 'initiated' AND COALESCE(capture_state, raw_callback->>'capture_state', '') IN ('capturing', 'captured', 'capture_uncertain'))",
    EXP_UPD = "UPDATE orders_hot SET status = 'expired' WHERE id = ANY($1) AND status = 'pending'",
    EXP_CLOSE_PAYS = "UPDATE order_payments_hot SET status = 'closed' WHERE order_id = ANY($1) AND status IN ('initiating', 'initiated') AND COALESCE(capture_state, raw_callback->>'capture_state', '') NOT IN ('capturing', 'captured', 'capture_uncertain')",
    EXP_CP_LK = "SELECT 1 FROM coupons WHERE id = ANY($1) ORDER BY id ASC FOR UPDATE",
    EXP_CP_UPD = "UPDATE coupons c SET used_count = GREATEST(0, c.used_count - v.cnt) FROM unnest($1::uuid[], $2::int[]) AS v(id, cnt) WHERE c.id = v.id",
    GRANT_GRP = "WITH grp AS (SELECT x AS group_id FROM unnest($2::uuid[]) AS x), cur AS (SELECT group_id, COALESCE(bool_or(expired_at IS NULL), false) AS perm, MAX(expired_at) AS latest FROM user_groups WHERE user_id = $1 AND group_id = ANY($2) GROUP BY group_id), calc AS (SELECT grp.group_id, CASE WHEN cur.latest IS NOT NULL AND NOT cur.perm AND cur.latest > $4 THEN cur.latest ELSE $4 END AS st FROM grp LEFT JOIN cur ON cur.group_id = grp.group_id) INSERT INTO user_groups (user_id, group_id, source_order_id, started_at, expired_at, created_at) SELECT $1, group_id, $3, st, CASE WHEN $5::bigint IS NOT NULL THEN st + ($5::bigint * interval '1 second') ELSE NULL END, $4 FROM calc ON CONFLICT (source_order_id, group_id) WHERE source_order_id IS NOT NULL DO NOTHING",
    GRANT_CAP = "INSERT INTO user_capacities (user_id, capacity_bytes, source_order_id, started_at, expired_at, created_at) VALUES ($1,$2,$3,$4,$5,$6) ON CONFLICT (source_order_id) WHERE source_order_id IS NOT NULL DO NOTHING",
    REVOKE_GRP = "UPDATE user_groups SET expired_at = LEAST(COALESCE(expired_at, now()), now()) WHERE user_id = $1 AND source_order_id = $2 AND (expired_at IS NULL OR expired_at > now())",
    REVOKE_CAP = "UPDATE user_capacities SET expired_at = LEAST(COALESCE(expired_at, now()), now()) WHERE user_id = $1 AND source_order_id = $2 AND (expired_at IS NULL OR expired_at > now())",
    ACT_SUB = "SELECT ($4::bool AND EXISTS(SELECT 1 FROM orders_hot WHERE user_id = $1 AND plan_id = $2 AND status = 'pending')) OR ($5::bool AND EXISTS(SELECT 1 FROM user_groups WHERE user_id = $1 AND group_id = ANY($6) AND (expired_at IS NULL OR expired_at > $3))) OR ($7::bool AND EXISTS(SELECT 1 FROM user_capacities uc JOIN v_orders o ON o.id = uc.source_order_id WHERE uc.user_id = $1 AND o.plan_id = $2 AND (uc.expired_at IS NULL OR uc.expired_at > $3)))",
    PLAN_PR = "SELECT p.id::text, p.type, p.name, p.is_renewable, p.is_enabled, pp.id::text, pp.plan_id::text, pp.name, pp.duration_days, pp.price_cents, pp.currency, COALESCE(ARRAY(SELECT group_id::text FROM plan_groups WHERE plan_id = p.id ORDER BY group_id ASC), ARRAY[]::text[]), COALESCE((SELECT capacity_bytes FROM plan_capacities WHERE plan_id = p.id), 0)::bigint FROM plans p LEFT JOIN plan_prices pp ON pp.id = $2 AND pp.plan_id = p.id WHERE p.id = $1",
    // F-03 / PAY-05: Safe JSONB merge update — never overwrites raw_callback/gateway_trade_no on succeeded or active-capture rows.
    PAY_MERGE_SAFE = "UPDATE order_payments_hot SET status = COALESCE($2, status), gateway_trade_no = CASE WHEN NULLIF(COALESCE(gateway_trade_no, ''), '') IS NULL THEN NULLIF($3, '') ELSE gateway_trade_no END, raw_callback = COALESCE(raw_callback, '{}'::jsonb) || COALESCE($4, '{}'::jsonb) WHERE id = $1 AND created_at = $5 AND status IN ('initiating', 'initiated') AND (NOT $6 OR COALESCE(capture_state, raw_callback->>'capture_state', '') NOT IN ('capturing', 'captured', 'capture_uncertain'))",
    // Updates dedicated capture_state column alongside JSONB merge (guarded by 0015 monotonic trigger).
    PAY_SET_CAP = "UPDATE order_payments_hot SET capture_state = $2, gateway_trade_no = COALESCE(NULLIF($3, ''), gateway_trade_no), raw_callback = COALESCE(raw_callback, '{}'::jsonb) || COALESCE($4, '{}'::jsonb) WHERE id = $1 AND created_at = $5",
    PAY_INIT_DONE = "UPDATE order_payments_hot SET status = 'initiated', gateway_trade_no = COALESCE(NULLIF($2, ''), gateway_trade_no), raw_callback = COALESCE(raw_callback, '{}'::jsonb) || COALESCE($3, '{}'::jsonb) WHERE id = $1 AND created_at = $4 AND status = 'initiating'",
    PAY_INIT_FAIL = "UPDATE order_payments_hot SET status = CASE WHEN $4 THEN status ELSE 'failed' END, gateway_trade_no = COALESCE(NULLIF($2, ''), gateway_trade_no), raw_callback = COALESCE(raw_callback, '{}'::jsonb) || COALESCE($3, '{}'::jsonb) WHERE id = $1 AND created_at = $5 AND status = 'initiating'",
    PAY_INIT_RECLAIM = "UPDATE order_payments_hot SET raw_callback = COALESCE(raw_callback, '{}'::jsonb) || $2 WHERE id = $1 AND created_at = $3 AND status = 'initiating'",
    PAY_INS = "INSERT INTO order_payments_hot (order_id, trade_no, payment_no, driver_id, channel, expected_cents, status, raw_callback, created_at) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9) RETURNING id",
    PAY_LK_ALL = "SELECT id, status, driver_id, payment_no, created_at, COALESCE(capture_state, ''), raw_callback, COALESCE(gateway_trade_no, '') FROM order_payments_hot WHERE order_id = $1 ORDER BY id ASC FOR UPDATE",
    PAY_CLOSE_OTHER_DRV = "UPDATE order_payments_hot SET status = 'closed' WHERE order_id = $1 AND driver_id <> $2 AND status IN ('initiating', 'initiated') AND COALESCE(capture_state, raw_callback->>'capture_state', '') NOT IN ('capturing', 'captured', 'capture_uncertain')",
    PAY_CLOSE_LOSERS = "UPDATE order_payments_hot SET status = 'closed' WHERE order_id = $1 AND id <> $2 AND status IN ('initiating', 'initiated') AND COALESCE(capture_state, raw_callback->>'capture_state', '') NOT IN ('capturing', 'captured', 'capture_uncertain')",
    PAY_CLOSE_ORD = "UPDATE order_payments_hot SET status = 'closed' WHERE order_id = $1 AND status IN ('initiating', 'initiated') AND COALESCE(capture_state, raw_callback->>'capture_state', '') NOT IN ('capturing', 'captured', 'capture_uncertain')",
    PAY_LK_ONE = "SELECT 1 FROM order_payments_hot WHERE id = $1 AND created_at = $2 ORDER BY id ASC FOR UPDATE",
    PAY_DUP_OK = "SELECT EXISTS(SELECT 1 FROM order_payments_hot WHERE order_id = $1 AND status = 'succeeded' AND id <> $2)",
    PAY_SETTLE = "UPDATE order_payments_hot SET status = $2, actual_cents = $3, gateway_trade_no = COALESCE(NULLIF($4, ''), gateway_trade_no), raw_callback = COALESCE(raw_callback, '{}'::jsonb) || COALESCE($5, '{}'::jsonb) WHERE id = $1 AND created_at = $6",
    PAY_ST_SEL =
        "SELECT status FROM order_payments_hot WHERE id = $1 ORDER BY created_at DESC LIMIT 1",
    PAY_OK_SEL = "SELECT id, payment_no, driver_id, COALESCE(gateway_trade_no, ''), COALESCE(actual_cents, expected_cents), COALESCE(NULLIF(raw_callback->>'expected_currency', ''), $2) FROM order_payments_hot WHERE order_id = $1 AND status = 'succeeded' ORDER BY created_at DESC LIMIT 1",
    PAY_RECON_CAP_CAND = "SELECT op.id::text, op.order_id::text, op.trade_no, op.payment_no, op.driver_id::text, op.channel, op.expected_cents, op.actual_cents, op.gateway_trade_no, op.status, op.created_at, COALESCE(NULLIF(op.raw_callback->>'expected_currency', ''), COALESCE(o.currency, '')), COALESCE(op.raw_callback->>'capture_gateway_order_id', ''), COALESCE(op.capture_state, ''), COALESCE(o.status, ''), COALESCE((op.raw_callback->>'captured_cents')::bigint, op.expected_cents), COALESCE(NULLIF(op.raw_callback->>'captured_gateway_trade_no', ''), COALESCE(op.gateway_trade_no, '')) FROM order_payments_hot op LEFT JOIN orders_hot o ON o.id = op.order_id WHERE op.status = 'initiated' AND op.capture_state IN ('capturing', 'capture_uncertain', 'captured') AND COALESCE(NULLIF(op.raw_callback->>'capture_started_at', '')::timestamptz, op.created_at) <= $1 ORDER BY op.created_at ASC LIMIT 200",
    ORD_UID_ID = "SELECT user_id FROM orders_hot WHERE id = $1 ORDER BY created_at DESC LIMIT 1",
    ORD_UID_TNO =
        "SELECT user_id FROM orders_hot WHERE trade_no = $1 ORDER BY created_at DESC LIMIT 1",
    ORD_ST_SEL = "SELECT status FROM v_orders WHERE trade_no = $1 ORDER BY created_at DESC LIMIT 1",
    ORD_PAID_UPD =
        "UPDATE orders_hot SET status = $2, paid_at = $3 WHERE id = $1 AND created_at = $4",
    ORD_CLOSE_SQL = "WITH u AS (UPDATE orders_hot SET status = $2 WHERE id = $1 AND created_at = $3 RETURNING coupon_id) UPDATE coupons SET used_count = GREATEST(used_count - 1, 0) WHERE $4 AND id = (SELECT coupon_id FROM u)",
    ORD_SET_REFUNDED = "UPDATE orders_hot SET status = 'refunded' WHERE id = $1 AND created_at = $2 AND status = 'paid'",
    CP_INC = "UPDATE coupons SET used_count = used_count + 1 WHERE id = $1",
    USER_LK = "SELECT 1 FROM users WHERE id = $1 FOR UPDATE",
    LEDGER_INS = "INSERT INTO job_effect_ledger (effect_scope, effect_key, result_json) VALUES ('order_settled_payment', $1, $2) ON CONFLICT (effect_scope, effect_key) DO NOTHING",
    LEDGER_WIN = "SELECT COALESCE(result_json->>'payment_no', '') FROM job_effect_ledger WHERE effect_scope = 'order_settled_payment' AND effect_key = $1",
    RECON_INS = "INSERT INTO payment_reconciliation_queue (order_id, trade_no, payment_no, driver_id, gateway_trade_no, reason, actual_cents, currency, payload) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9) ON CONFLICT (driver_id, gateway_trade_no, reason) WHERE driver_id IS NOT NULL AND gateway_trade_no <> '' DO NOTHING",
    RECON_EXISTS_NO_GW = "SELECT EXISTS(SELECT 1 FROM payment_reconciliation_queue WHERE payment_no = $1 AND reason = $2 AND status = 'pending')",
    REFUND_BY_IDEM = "SELECT id::text, refund_no, order_id::text, payment_id::text, payment_no, driver_id::text, gateway_refund_no, amount_cents, currency, reason, status, error_message, refunded_at, created_at, updated_at FROM order_refunds WHERE order_id = $1 AND idempotency_key = $2 LIMIT 1",
    REFUND_SUM_ACTIVE = "SELECT COALESCE(SUM(amount_cents), 0)::bigint FROM order_refunds WHERE order_id = $1 AND status IN ('pending', 'succeeded')",
    REFUND_SUM_OK = "SELECT COALESCE(SUM(amount_cents), 0)::bigint FROM order_refunds WHERE order_id = $1 AND status = 'succeeded'",
    REFUND_INS = "INSERT INTO order_refunds (refund_no, order_id, payment_id, payment_no, driver_id, amount_cents, currency, reason, status, idempotency_key, created_by, refunded_at, created_at, updated_at) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$13) RETURNING id::text, refund_no, order_id::text, payment_id::text, payment_no, driver_id::text, gateway_refund_no, amount_cents, currency, reason, status, error_message, refunded_at, created_at, updated_at",
    REFUND_UPD = "UPDATE order_refunds SET status = $2, gateway_refund_no = COALESCE(NULLIF($3, ''), gateway_refund_no), raw_response = $4, error_message = $5, refunded_at = COALESCE($6, refunded_at), updated_at = $7 WHERE id = $1 RETURNING id::text, refund_no, order_id::text, payment_id::text, payment_no, driver_id::text, gateway_refund_no, amount_cents, currency, reason, status, error_message, refunded_at, created_at, updated_at",
    REFUND_LIST_BY_ORDER = "SELECT id::text, refund_no, order_id::text, payment_id::text, payment_no, driver_id::text, gateway_refund_no, amount_cents, currency, reason, status, error_message, refunded_at, created_at, updated_at FROM order_refunds WHERE order_id = $1 ORDER BY created_at DESC",
    WH_SEL = "SELECT payment_no, trade_no, order_status, payment_status, ack_body, ack_content_type FROM webhook_deliveries WHERE driver_id = $1 AND delivery_key = $2",
    WH_INS = "INSERT INTO webhook_deliveries (driver_id, delivery_key, payment_no, trade_no, order_status, payment_status, ack_body, ack_content_type) VALUES ($1,$2,$3,$4,$5,$6,$7,$8) ON CONFLICT (driver_id, delivery_key) DO NOTHING",
    SUB_GRP = "SELECT ug.id::text, ug.user_id::text, ug.group_id::text, COALESCE(g.name, ''), ug.source_order_id::text, ug.started_at, ug.expired_at, ug.created_at FROM user_groups ug LEFT JOIN groups g ON g.id = ug.group_id WHERE ug.user_id = $1 ORDER BY ug.created_at DESC",
    SUB_CAP = "SELECT id::text, user_id::text, capacity_bytes, source_order_id::text, started_at, expired_at, created_at FROM user_capacities WHERE user_id = $1 ORDER BY created_at DESC",
    PLAN_NAME_SEL = "SELECT name FROM plans WHERE id = $1",
    BIND_MSG = "payment callback order or gateway binding does not match payment attempt",
);

err_fns!(
    order_nf => AppError::order_not_found("order not found"),
    not_payable => AppError::order_not_payable("order is not in a payable state"),
    plan_nf => AppError::plan_not_found("plan not found"),
    price_nf => AppError::plan_not_found("plan price not found"),
    bad_driver => AppError::payment_driver_invalid("invalid payment driver id"),
    cap_busy => AppError::conflict("PAYMENT_CAPTURE_IN_PROGRESS", "payment capture or initiation in progress"),
    init_busy => AppError::conflict("PAYMENT_INIT_IN_PROGRESS", "payment initiation already in progress"),
    non_renew => AppError::plan_not_renewable("plan not renewable while active subscription exists"),
    bind_err => AppError::bad_request("BINDING_MISMATCH", BIND_MSG),
);

type WhRes = WebhookHandleResult;
type RetRes = ReturnHandleResult;

pub_dto! {
    #[derive(Default, PartialEq, Eq)] pub struct WebhookHandleResult { pub ack_body: String, pub ack_content_type: String, pub order_status: String, pub payment_status: String, pub trade_no: String, pub payment_no: String }
    #[derive(Default, PartialEq, Eq)] pub struct ReturnHandleResult { pub trade_no: String, #[serde(default, skip_serializing_if = "String::is_empty")] pub payment_no: String, pub order_status: String, #[serde(default, skip_serializing_if = "std::ops::Not::not")] pub captured: bool, pub redirect_url: String }
    #[derive(Default, PartialEq, Eq)] #[serde(default)] pub struct RefundOrderInput { pub amount_cents: Option<i64>, pub reason: String }
    #[derive(Default, PartialEq, Eq)] pub struct OrderRefund { pub id: String, pub refund_no: String, pub order_id: String, pub payment_id: Option<String>, pub payment_no: String, pub driver_id: Option<String>, pub gateway_refund_no: String, pub amount_cents: i64, pub currency: String, pub reason: String, pub status: String, pub error_message: String, pub refunded_at: Option<Ts>, pub created_at: Ts, pub updated_at: Ts }
    #[derive(Default, PartialEq, Eq)] pub struct PaymentReconciliationItem { pub id: String, pub order_id: Option<String>, pub trade_no: String, pub payment_no: String, pub driver_id: Option<String>, pub gateway_trade_no: String, pub reason: String, pub actual_cents: i64, pub currency: String, pub status: String, pub note: String, pub resolved_by: Option<String>, pub resolved_at: Option<Ts>, pub created_at: Ts, pub updated_at: Ts }
}

pub struct OrderService {
    pool: PgPool,
    settings: OptSt,
    _plans: Arc<PlanService>,
    coupons: Arc<CouponService>,
    drivers: Arc<DriverFactory>,
    _queue: Option<Arc<QueueClient>>,
    site_url: String,
}
data_structs! {
    #[derive(Debug, Clone, Default)] pub struct OrderListFilter { pub user_id: String, pub status: String, pub trade_no: String, pub query: String }
    #[derive(Debug, Clone, Copy)] pub struct InitiatePaymentInput<'a> { pub user_id: &'a str, pub trade_no: &'a str, pub driver_id: &'a str, pub return_url: &'a str, pub client_ip: &'a str, pub fallback_base_url: &'a str, pub idempotency_key: OptS<'a> }
    struct HotOrder { id: Uuid, trade_no: String, user_id: Uuid, plan_id: Uuid, plan_price_id: Uuid, payable_cents: i64, currency: String, status: String, expires_at: Ts, created_at: Ts }
    struct PayAtt { att: OrderPayment, uid: Uuid, ts: Ts, cur: String, cap_oid: String, cap_state: String }
    struct InitClaim { aid: Uuid, att_ts: Ts, pno: String, subj: String, expires_at: Ts, expected_cents: i64, currency: String }
}
impl_opaque_debug!(OrderService, site_url);

enum InitPlan {
    Done(PayInitResult),
    Call(InitClaim),
}

enum CapturePlan {
    AlreadySettled,
    SettleExisting {
        cents: i64,
        currency: String,
        eff_gw: String,
        raw: Value,
    },
    CallGateway,
}

enum SettleOutcome {
    Settled {
        ost: String,
        pst: String,
        notif: Option<(Uuid, Value)>,
    },
    AlreadyPaid {
        ost: String,
        pst: String,
    },
    Reconcile {
        ost: String,
        pst: String,
        reason: &'static str,
    },
}

enum RefundPlan {
    Replay(OrderRefund),
    LocalDone(OrderRefund),
    CallGateway {
        refund: OrderRefund,
        refund_id: Uuid,
        order_id: Uuid,
        driver_id: String,
        gateway_trade_no: String,
        total_cents: i64,
    },
}

fn is_active_capture_state(s: &str) -> bool {
    matches!(s, CAP_CAPTURING | CAP_CAPTURED | CAP_UNCERTAIN)
}

fn is_ambiguous_driver_err(err: &DriverError) -> bool {
    match err {
        DriverError::HttpRequest { .. } | DriverError::Decode { .. } => true,
        DriverError::HttpStatus { status, .. } => *status >= 500 || matches!(*status, 408 | 429),
        _ => false,
    }
}

fn is_already_captured_err(err: &DriverError) -> bool {
    match err {
        DriverError::HttpStatus {
            status: 422, body, ..
        } => body.contains("ORDER_ALREADY_CAPTURED"),
        DriverError::Provider { message, .. } => message.contains("ORDER_ALREADY_CAPTURED"),
        _ => false,
    }
}

fn deterministic_payment_no(order_id: Uuid, driver_id: Uuid, attempt_seq: usize) -> String {
    let digest = crypto::sha256_hex(format!("{order_id}:{driver_id}:{attempt_seq}").as_bytes());
    format!("PAY{}", digest[..20].to_ascii_uppercase())
}

fn parse_rfc3339_opt(v: Option<&Value>) -> Option<Ts> {
    v.and_then(Value::as_str)
        .and_then(|s| DateTime::parse_from_rfc3339(s.trim()).ok())
        .map(|dt| dt.with_timezone(&Utc))
}

impl PayAtt {
    fn matches_gw(&self, gw: &str) -> bool {
        let ag = opt_trim(self.att.gateway_trade_no.as_deref()).unwrap_or("");
        (!ag.is_empty() && ag == gw) || (!self.cap_oid.is_empty() && self.cap_oid == gw)
    }
    /// F-03 / PAY-05: Safely merge JSONB metadata without clobbering succeeded or active-capture rows.
    async fn merge_safe(
        &self,
        d: &impl DbExt,
        st: OptS<'_>,
        gw: &str,
        patch: &Value,
        guard_capture: bool,
    ) -> Res {
        sql!(exec d, PAY_MERGE_SAFE, self.uid, st, gw, Some(patch), self.ts, guard_capture)?;
        Ok(())
    }
    /// F-03 / PAY-06: Record reconciliation error under row lock, preserving existing metadata & capture fence.
    async fn fail_locked<T>(&self, pool: &PgPool, why: &str, raw: &Value, err: AppError) -> Res<T> {
        let patch = json!({
            "expected_currency": self.cur,
            "reconciliation_error": why,
            "last_error_callback": raw,
        });
        let _ = try_tx!(pool, |tx| {
            let _ = sql!(opt tx, PAY_LK_ONE, self.uid, self.ts)?;
            sql!(exec tx, PAY_MERGE_SAFE, self.uid, OptS::None, "", Some(&patch), self.ts, true)?;
            Ok(())
        });
        Err(err)
    }
    async fn verify(&self, pool: &PgPool, c: i64, cur: &str, pfx: &str, r: &Value) -> Res {
        if c != self.att.expected_cents {
            let w = format!("{pfx}_amount_mismatch");
            return self
                .fail_locked(pool, &w, r, AppError::amount_mismatch())
                .await;
        }
        if !self.cur.is_empty() && !cur.trim().eq_ignore_ascii_case(&self.cur) {
            let e = AppError::bad_request(
                "CURRENCY_MISMATCH",
                format!("expected {} got {cur:?}", self.cur),
            );
            return self
                .fail_locked(pool, &format!("{pfx}_currency_mismatch"), r, e)
                .await;
        }
        Ok(())
    }
}

fn can_trans(st: &str, to: OrderStatus) -> bool {
    OrderStatus::from_str(st).is_ok_and(|c| c.can_transition_to(to))
}
fn cap_meta(state: &str, oid: &str, eff: &str, xs: Value) -> JMap {
    let mut m = xs.as_object().cloned().unwrap_or_default();
    m.insert("capture_state".into(), state.into());
    if !oid.is_empty() {
        m.insert("capture_gateway_order_id".into(), oid.into());
    }
    if !eff.is_empty() && state == CAP_CAPTURED {
        m.insert("captured_gateway_trade_no".into(), eff.into());
    }
    m
}
async fn load_hot_sql(db: &impl DbExt, q: &str, arg: &(dyn ToSql + Sync)) -> Res<HotOrder> {
    let r = db.q_req(q, &[arg], order_nf).await?;
    Ok(
        from_row!(HotOrder, &r, 0; id, trade_no, user_id, plan_id, plan_price_id, payable_cents, currency, status, expires_at, created_at),
    )
}
async fn load_hot_id(db: &impl DbExt, id: Uuid, lk: bool) -> Res<HotOrder> {
    load_hot_sql(db, if lk { HOT_BY_ID_LK } else { HOT_BY_ID }, &id).await
}
async fn load_hot_tno(db: &impl DbExt, tno: &str) -> Res<HotOrder> {
    load_hot_sql(db, HOT_BY_TNO_LK, &tno).await
}
async fn close_hot(tx: &PgTx<'_>, ho: &HotOrder, st: &str, rel: bool) -> Res {
    sql!(exec tx, ORD_CLOSE_SQL, ho.id, st, ho.created_at, rel)?;
    sql!(exec tx, PAY_CLOSE_ORD, ho.id)?;
    Ok(())
}
#[expect(clippy::too_many_arguments)]
async fn enqueue_reconciliation_tx(
    db: &impl DbExt,
    order_id: Option<Uuid>,
    trade_no: &str,
    payment_no: &str,
    driver_id: Option<Uuid>,
    gateway_trade_no: &str,
    reason: &str,
    actual_cents: i64,
    currency: &str,
    payload: &Value,
) -> Res {
    let gw = gateway_trade_no.trim();
    if (driver_id.is_none() || gw.is_empty())
        && !payment_no.is_empty()
        && sql!(val bool; db, RECON_EXISTS_NO_GW, payment_no, reason)?
    {
        return Ok(());
    }
    sql!(
        exec db,
        RECON_INS,
        order_id,
        trade_no,
        payment_no,
        driver_id,
        gw,
        reason,
        actual_cents.max(0),
        currency,
        payload
    )?;
    Ok(())
}
async fn revoke_entitlements_tx(tx: &PgTx<'_>, oid: Uuid, uid: Uuid) -> Res {
    sql!(exec tx, REVOKE_GRP, uid, oid)?;
    sql!(exec tx, REVOKE_CAP, uid, oid)?;
    Ok(())
}

impl OrderService {
    pub fn new(
        pool: PgPool,
        settings: OptSt,
        plans: Arc<PlanService>,
        coupons: Arc<CouponService>,
        drivers: Arc<DriverFactory>,
        queue: Option<Arc<QueueClient>>,
        site_url: impl Into<String>,
    ) -> Self {
        Self {
            pool,
            settings,
            _plans: plans,
            coupons,
            drivers,
            _queue: queue,
            site_url: trim_site_url(site_url),
        }
    }
    async fn base_url(&self, fb: &str) -> String {
        str_or(
            &resolve_base_url(self.settings.as_deref(), &self.site_url).await,
            &trim_site_url(fb),
        )
    }

    pub fn register_worker_handler(self: &Arc<Self>, runner: &Runner) {
        let s = Arc::clone(self);
        runner.register_fn(JOB_TYPE_EXPIRE_PENDING_ORDERS, move |_, _| {
            let s = Arc::clone(&s);
            async move {
                s.expire_pending_orders()
                    .await
                    .map(|_| ())
                    .map_err(|e| e.to_string())
            }
        });
        let s2 = Arc::clone(self);
        runner.register_fn(JOB_TYPE_RECONCILE_CAPTURES, move |_, _| {
            let s = Arc::clone(&s2);
            async move {
                s.reconcile_uncertain_captures(DEFAULT_RECONCILE_AGE_SECS)
                    .await
                    .map(|_| ())
                    .map_err(|e| e.to_string())
            }
        });
    }

    /// CE-C3 & CE-C4: `L2(orders_hot ASC) -> L3(order_payments_hot ASC) -> L4(coupons ASC)`.
    pub async fn expire_pending_orders(&self) -> Res<i64> {
        self.expire_pending_orders_at(Utc::now()).await
    }

    /// Expires pending orders whose `expires_at <= now` in bounded batches using the same CE-C3/C4 lock order.
    pub async fn expire_pending_orders_at(&self, now: Ts) -> Res<i64> {
        let mut cursor: Option<Uuid> = None;
        let mut total = 0i64;
        loop {
            let (fetched, last_id, expired): (usize, Option<Uuid>, i64) =
                try_tx!(self.pool, |tx| {
                    let cand = sql!(all tx, EXP_CAND, now, cursor)?;
                    let fetched = cand.len();
                    let last_id = cand.last().map(|r| r.get::<_, Uuid>(0));
                    ret_if!(fetched == 0, Ok((0, None, 0)));
                    let ids: Vec<Uuid> = cand.iter().map(|r| r.get(0)).collect();
                    let busy: HashSet<Uuid> =
                        sql!(col tx, EXP_BUSY, ids, now)?.into_iter().collect();
                    let (mut exp, mut rel) =
                        (Vec::with_capacity(fetched), BTreeMap::<Uuid, i32>::new());
                    for r in &cand {
                        let id: Uuid = r.get(0);
                        if busy.contains(&id) {
                            continue;
                        }
                        exp.push(id);
                        if let Some(cid) = r.get::<_, Option<Uuid>>(1) {
                            *rel.entry(cid).or_default() += 1;
                        }
                    }
                    ret_if!(exp.is_empty(), Ok((fetched, last_id, 0)));
                    sql!(exec tx, EXP_UPD, exp)?;
                    sql!(exec tx, EXP_CLOSE_PAYS, exp)?;
                    if !rel.is_empty() {
                        let (cids, cnts): (Vec<Uuid>, Vec<i32>) = rel.into_iter().unzip();
                        sql!(exec tx, EXP_CP_LK, cids)?;
                        sql!(exec tx, EXP_CP_UPD, cids, cnts)?;
                    }
                    Ok((fetched, last_id, exp.len() as i64))
                })?;
            total += expired;
            if fetched < EXPIRE_BATCH || last_id.is_none() {
                break;
            }
            cursor = last_id;
        }
        Ok(total)
    }

    /// F-04 / PAY-04: Reconciles stale `capturing` / `capture_uncertain` / un-settled `captured` attempts.
    pub async fn reconcile_uncertain_captures(&self, older_than_secs: i64) -> Res<usize> {
        let cutoff = Utc::now() - Duration::seconds(older_than_secs.max(1));
        let rows = sql!(all self.pool, PAY_RECON_CAP_CAND, cutoff)?;
        let mut processed = 0usize;
        for row in rows {
            let Some(pa) = parse_pay_att_row(&row) else {
                continue;
            };
            let order_status: String = row.get(14);
            let cap_cents: i64 = row.get(15);
            let eff_gw: String = row.get(16);
            let oid = Uuid::parse_str(&pa.att.order_id).ok();
            let did = Uuid::parse_str(&pa.att.driver_id).ok();
            if order_status == ST_PAID {
                let patch = json!({ "reconciled_at": Utc::now().to_rfc3339(), "reconcile_note": "order_already_paid" });
                let _ = pa
                    .merge_safe(&self.pool, Some(PAY_CLOSED), "", &patch, false)
                    .await;
                processed += 1;
                continue;
            }
            if pa.cap_state == CAP_CAPTURED {
                let raw = json!({
                    "expected_currency": pa.cur,
                    "reconciled_at": Utc::now().to_rfc3339(),
                    "capture_state": CAP_CAPTURED,
                });
                if let Err(err) = self.settle_order(&pa, &eff_gw, cap_cents, &raw).await {
                    warn!(payment_no = %pa.att.payment_no, err = %err, "reconcile settle captured payment failed");
                }
                processed += 1;
                continue;
            }
            if pa.cap_state == CAP_CAPTURING {
                let patch = json!({
                    "capture_state": CAP_UNCERTAIN,
                    "capture_timed_out_at": Utc::now().to_rfc3339(),
                });
                let _ = sql!(exec self.pool, PAY_SET_CAP, pa.uid, CAP_UNCERTAIN, "", Some(&patch), pa.ts);
            }
            let payload = json!({
                "capture_state": CAP_UNCERTAIN,
                "order_status": order_status,
                "reconciled_at": Utc::now().to_rfc3339(),
            });
            enqueue_reconciliation_tx(
                &self.pool,
                oid,
                &pa.att.trade_no,
                &pa.att.payment_no,
                did,
                &eff_gw,
                "capture_uncertain_timeout",
                pa.att.expected_cents,
                &pa.cur,
                &payload,
            )
            .await?;
            processed += 1;
        }
        Ok(processed)
    }

    pub async fn preview_order(&self, pid: &str, ppid: &str, code: &str) -> Res<OrderPreview> {
        let (pu, ppu) = (parse_uuid_or(pid, plan_nf)?, parse_uuid_or(ppid, price_nf)?);
        let (plan, pr) = load_plan_price(&self.pool, pu, ppu, true, false).await?;
        let (mut valid, mut cc, mut disc, mut msg) = (false, String::new(), 0, String::new());
        if !code.trim().is_empty() {
            match self
                .coupons
                .evaluate_coupon(code.trim(), &plan.id, pr.price_cents, Utc::now())
                .await?
            {
                (Some(c), d, _) => (valid, cc, disc) = (true, c.code, d),
                (None, _, m) => msg = m,
            }
        }
        let pay = (pr.price_cents - disc).max(0);
        Ok(OrderPreview {
            plan_id: plan.id,
            plan_price_id: pr.id,
            amount_cents: pr.price_cents,
            discount_cents: disc,
            payable_cents: pay,
            currency: pr.currency,
            coupon_valid: valid,
            coupon_code: cc,
            message: msg,
        })
    }

    pub async fn create_order(&self, u: &str, p: &str, pp: &str, c: &str) -> Res<Order> {
        self.create_order_with_idempotency(u, p, pp, c, None).await
    }

    /// CE-C1/C2/C3/C5: `L1a(idem) -> L1b(sub_lifecycle) -> plans(FOR SHARE) -> L4(coupons) -> L7(users)`.
    pub async fn create_order_with_idempotency(
        &self,
        u: &str,
        p: &str,
        pp: &str,
        c: &str,
        k: OptS<'_>,
    ) -> Res<Order> {
        // PAY-01: normalize coupon_code (trim + uppercase) before hashing for idempotency.
        let (uid, now, p, pp, code_norm) = (
            user_uuid(u)?,
            Utc::now(),
            p.trim(),
            pp.trim(),
            c.trim().to_ascii_uppercase(),
        );
        let idem = if k.is_some() {
            let body = json!({ "plan_id": p, "plan_price_id": pp, "coupon_code": code_norm });
            IdemCtx::parse("create_order", uid.to_string(), k, &body, now)?
        } else {
            None
        };
        ensure_months(&self.pool, now, &["orders_hot"]).await?;
        let (order, notif) = try_tx!(self.pool, |tx| {
            if let Some(c) =
                IdemCtx::lock_tx::<Order>(idem.as_ref(), &tx, sub_lock_key(uid), IDEM_CONFLICT_MSG)
                    .await?
            {
                return Ok((c, None));
            }
            let (pid, ppid) = (parse_uuid_or(p, plan_nf)?, parse_uuid_or(pp, price_nf)?);
            let (plan, pr) = load_plan_price(&tx, pid, ppid, true, true).await?;
            ensure!(
                plan.is_renewable || !has_active_sub(&tx, uid, &plan, now, true).await?,
                non_renew()
            );
            let (mut cid, mut disc) = (None, 0i64);
            if !code_norm.is_empty() {
                let q =
                    format!("SELECT {COUPON_COLS} FROM coupons WHERE UPPER(code) = $1 FOR UPDATE");
                let cu_nf = || AppError::coupon_invalid("coupon not found");
                let cr = sql!(opt tx, &q, code_norm)?.ok_or_else(cu_nf)?;
                let cp = scan_coupon(&cr);
                let (d, why) = compute_coupon_discount(&cp, &plan.id, pr.price_cents, now);
                if let Some(why) = why {
                    return Err(AppError::coupon_invalid(format!("coupon invalid: {why}")));
                }
                let cu = parse_uuid_or(&cp.id, || AppError::coupon_not_found("coupon not found"))?;
                sql!(exec tx, CP_INC, cu)?;
                (cid, disc) = (Some(cu), d);
            }
            sql!(exec tx, USER_LK, uid)?;
            let (amt, cur, pay) = (pr.price_cents, &pr.currency, (pr.price_cents - disc).max(0));
            let tno = generate_prefixed_no("OMI", now, "%Y%m%d%H%M%S", 5);
            let (exp, st, paid) = (
                now + Duration::minutes(30),
                if pay == 0 { ST_PAID } else { ST_PEND },
                (pay == 0).then_some(now),
            );
            let r = sql!(one tx, ORDER_INS, tno, uid, pid, ppid, cid, amt, disc, pay, cur, st, paid, exp, now)?;
            let order = scan_order(&r, Vec::new());
            let mut notif = None;
            if pay == 0 {
                let oid = parse_uuid_or(&order.id, order_nf)?;
                grant_entitlements_tx(&tx, oid, uid, &plan, &pr, now).await?;
                notif = Some((
                    uid,
                    json!({ "trade_no": order.trade_no, "plan_name": plan.name, "amount": 0, "currency": cur }),
                ));
            }
            if let Some(ref idc) = idem {
                IdemCtx::store_opt(Some(idc), &tx, &to_json_val(&order)?).await?;
            }
            Ok((order, notif))
        })?;
        if let Some((nu, payload)) = notif {
            insert_notification_best_effort(&self.pool, nu, "order_paid", &payload, now).await;
        }
        Ok(order)
    }

    /// CE-C3 & CE-C4: `L2(orders_hot) -> L3(order_payments_hot) -> L4(coupons)`.
    /// PAY-10/13: Idempotent when already `cancelled`.
    pub async fn cancel_order(&self, uid: &str, tno: &str, is_admin: bool) -> Res {
        let now = Utc::now();
        try_tx!(self.pool, |tx| {
            let ho = load_hot_tno(&tx, tno).await?;
            ensure!(
                is_admin || ho.user_id.to_string() == uid,
                AppError::order_forbidden()
            );
            ret_if!(ho.status == ST_CANC, Ok(()));
            ensure!(can_trans(&ho.status, OrderStatus::Cancelled), not_payable());
            ensure!(!sql!(val bool; tx, CAP_BUSY, ho.id, now)?, cap_busy());
            close_hot(&tx, &ho, ST_CANC, true).await
        })
    }

    pub async fn initiate_payment(
        &self,
        u: &str,
        t: &str,
        d: &str,
        r: &str,
        ip: &str,
        fb: &str,
    ) -> Res<PayInitResult> {
        let inp = InitiatePaymentInput {
            user_id: u,
            trade_no: t,
            driver_id: d,
            return_url: r,
            client_ip: ip,
            fallback_base_url: fb,
            idempotency_key: None,
        };
        self.initiate_payment_with_idempotency(inp).await
    }

    /// PAY-02 & CE-C2: Persists `'initiating'` with a deterministic `payment_no` in a short tx
    /// under `orders_hot FOR UPDATE`, then releases the PG connection before calling `gw.initiate`.
    pub async fn initiate_payment_with_idempotency(
        &self,
        inp: InitiatePaymentInput<'_>,
    ) -> Res<PayInitResult> {
        let (tno, did, rurl, now) = (
            inp.trade_no.trim(),
            inp.driver_id.trim(),
            inp.return_url.trim(),
            Utc::now(),
        );
        let duid = parse_uuid_or(did, bad_driver)?;
        let idem = if inp.idempotency_key.is_some() {
            let body = json!({ "trade_no": tno, "driver_id": did, "return_url": rurl });
            IdemCtx::parse(
                "initiate_payment",
                inp.user_id.trim(),
                inp.idempotency_key,
                &body,
                now,
            )?
        } else {
            None
        };
        let (gw, prov, opts) = self.drivers.payment_gateway_for_driver_id(did).await?;
        let base = self.base_url(inp.fallback_base_url).await;
        ensure_months(&self.pool, now, &["order_payments_hot"]).await?;
        let pay_k = fnv1a_64(format!("omi:pay-init:{tno}").as_bytes()) as i64;
        let opts_ref = &opts;
        let prov_ref = &prov;
        let plan = try_tx!(self.pool, |tx| {
            if let Some(c) =
                IdemCtx::lock_tx::<PayInitResult>(idem.as_ref(), &tx, pay_k, IDEM_CONFLICT_MSG)
                    .await?
            {
                ret_if!(c.validate_invariants().is_ok(), Ok(InitPlan::Done(c)));
                return Err(AppError::internal(
                    "IDEMPOTENCY_CORRUPT_PAYLOAD",
                    "stored payment initiation response failed validation",
                ));
            }
            let ho = load_hot_tno(&tx, tno).await?;
            ensure!(
                ho.user_id.to_string() == inp.user_id,
                AppError::order_forbidden()
            );
            ret_if!(
                ho.status == ST_PAID,
                Ok(InitPlan::Done(PayInitResult::paid("", "", ho.expires_at)))
            );
            ensure!(can_trans(&ho.status, OrderStatus::Paid), not_payable());
            if now > ho.expires_at {
                if !sql!(val bool; tx, CAP_BUSY, ho.id, now)? {
                    close_hot(&tx, &ho, ST_EXP, true).await?;
                }
                return Err(AppError::order_expired("order has expired"));
            }
            let rows = sql!(all tx, PAY_LK_ALL, ho.id)?;
            let mut same_initiating: Option<(Uuid, Ts, String, bool, bool)> = None;
            let mut same_initiated_reuse: Option<Value> = None;
            let mut other_active_init = false;
            let mut prior_same_driver = 0usize;
            for r in &rows {
                let (rid, rst, rdrv, rpno, rts, rcap, rraw): (
                    Uuid,
                    String,
                    Uuid,
                    String,
                    Ts,
                    String,
                    Value,
                ) = (
                    r.get(0),
                    r.get(1),
                    r.get(2),
                    r.get(3),
                    r.get(4),
                    r.get(5),
                    r.get(6),
                );
                let eff_cap = if !rcap.is_empty() {
                    rcap.as_str()
                } else {
                    rraw.get("capture_state")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                };
                if rst == PAY_OK || is_active_capture_state(eff_cap) {
                    return Err(cap_busy());
                }
                if rdrv == duid {
                    prior_same_driver += 1;
                    if rst == PAY_INIT
                        && same_initiated_reuse.is_none()
                        && let Some(iv) = rraw.get("init_result")
                        && let Ok(reused) = serde_json::from_value::<PayInitResult>(iv.clone())
                        && reused.validate_invariants().is_ok()
                    {
                        same_initiated_reuse = Some(iv.clone());
                    } else if rst == PAY_INITIATING && same_initiating.is_none() {
                        let claimed_at =
                            parse_rfc3339_opt(rraw.get("init_claimed_at")).unwrap_or(rts);
                        let amb = rraw
                            .get("init_ambiguous")
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                        let stale = (now - claimed_at).num_seconds() >= INIT_CLAIM_TTL_SECS;
                        same_initiating = Some((rid, rts, rpno, amb, stale));
                    }
                } else if rst == PAY_INITIATING {
                    let claimed_at = parse_rfc3339_opt(rraw.get("init_claimed_at")).unwrap_or(rts);
                    let amb = rraw
                        .get("init_ambiguous")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    if !amb && (now - claimed_at).num_seconds() < INIT_CLAIM_TTL_SECS {
                        other_active_init = true;
                    }
                }
            }
            ensure!(!other_active_init, init_busy());
            if let Some(iv) = same_initiated_reuse {
                IdemCtx::store_opt(idem.as_ref(), &tx, &iv).await?;
                let reused: PayInitResult =
                    serde_json::from_value(iv).map_err(ierr("JSON_ERROR"))?;
                return Ok(InitPlan::Done(reused));
            }
            let amt = compute_gateway_expected_cents(ho.payable_cents, opts_ref);
            let cur = opt_string(opts_ref, "currency", &ho.currency).to_ascii_uppercase();
            let subj = sql!(opt_val String; tx, PLAN_NAME_SEL, ho.plan_id)?
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| "Oh-My-Images Plan".into());
            // Close prior initiated / stale initiating rows for other drivers.
            sql!(exec tx, PAY_CLOSE_OTHER_DRV, ho.id, duid)?;
            let (aid, att_ts, pno) = if let Some((rid, rts, rpno, amb, stale)) = same_initiating {
                ensure!(amb || stale, init_busy());
                let patch = json!({
                    "expected_currency": cur.trim(),
                    "init_claimed_at": now.to_rfc3339(),
                    "init_ambiguous": false,
                });
                sql!(exec tx, PAY_INIT_RECLAIM, rid, patch, rts)?;
                (rid, rts, rpno)
            } else {
                let pno = deterministic_payment_no(ho.id, duid, prior_same_driver);
                let raw0 = json!({
                    "expected_currency": cur.trim(),
                    "init_claimed_at": now.to_rfc3339(),
                    "init_ambiguous": false,
                });
                let rid: Uuid = sql!(val tx, PAY_INS, ho.id, tno, pno, duid, prov_ref, amt, PAY_INITIATING, raw0, now)?;
                (rid, now, pno)
            };
            Ok(InitPlan::Call(InitClaim {
                aid,
                att_ts,
                pno,
                subj,
                expires_at: ho.expires_at,
                expected_cents: amt,
                currency: cur,
            }))
        })?;
        let claim = match plan {
            InitPlan::Done(res) => return Ok(res),
            InitPlan::Call(c) => c,
        };
        let ret = if rurl.is_empty() || matches!(prov.as_str(), "paypal_v2" | "paypal") {
            format!(
                "{base}/api/v2/payments/return/{did}?trade_no={tno}&payment_no={}",
                claim.pno
            )
        } else {
            rurl.into()
        };
        let df_n = format!("{base}/api/v2/payments/notify/{did}");
        let req = PayInitRequest {
            trade_no: tno.into(),
            payment_no: claim.pno.clone(),
            subject: claim.subj,
            currency: claim.currency.clone(),
            notify_url: opt_string(&opts, "notify_url", &df_n),
            return_url: ret,
            client_ip: inp.client_ip.into(),
            amount_cents: claim.expected_cents,
        };
        let r = match gw.initiate(&req).await {
            Ok(r) => r,
            Err(e) => {
                let amb = is_ambiguous_driver_err(&e);
                let patch = json!({
                    "init_ambiguous": amb,
                    "init_error": e.to_string(),
                    "init_failed_at": Utc::now().to_rfc3339(),
                });
                let _ = sql!(exec self.pool, PAY_INIT_FAIL, claim.aid, "", Some(&patch), amb, claim.att_ts);
                return Err(map_driver_err(e));
            }
        };
        let built = PayInitResult::try_from_gateway(
            claim.pno.clone(),
            prov,
            &r.pay_url,
            &r.qr_code,
            &r.form_html,
            claim.expires_at,
        );
        let res = match built {
            Ok(v) => v,
            Err(w) => {
                let patch = json!({ "init_ambiguous": false, "init_error": w });
                let _ = sql!(exec self.pool, PAY_INIT_FAIL, claim.aid, r.gateway_trade_no, Some(&patch), false, claim.att_ts);
                return Err(AppError::bad_gateway("PAYMENT_INIT_INVALID_ACTION", w));
            }
        };
        let rval = to_json_val(&res)?;
        let meta = json!({
            "expected_currency": claim.currency.trim(),
            "init_result": rval,
            "init_ambiguous": false,
        });
        let gwn = r.gateway_trade_no;
        try_tx!(self.pool, |tx| {
            let updated = sql!(exec tx, PAY_INIT_DONE, claim.aid, gwn, Some(&meta), claim.att_ts)?;
            if updated == 0 {
                let cur_st = sql!(opt_val String; tx, PAY_ST_SEL, claim.aid)?.unwrap_or_default();
                ensure!(
                    cur_st == PAY_OK || cur_st == PAY_INIT,
                    AppError::internal(
                        "PAYMENT_ATTEMPT_PERSIST_FAILED",
                        "failed to persist initiated payment attempt",
                    )
                );
            }
            IdemCtx::store_opt(idem.as_ref(), &tx, &rval).await?;
            Ok(())
        })?;
        Ok(res)
    }

    pub async fn handle_payment_webhook(&self, did_s: &str, req: &WebhookRequest) -> Res<WhRes> {
        let duid = parse_uuid_or(did_s, bad_driver)?;
        let (gw, prov, _) = self.drivers.payment_gateway_for_driver_id(did_s).await?;
        let v = gw.verify_webhook(req).await.map_err(map_driver_err)?;
        // PAY-05: Ignored events (e.g. charge.updated / charge.refunded) ack 200 without lookup or DB mutation.
        if v.status == V_IGN && !v.needs_capture {
            return Ok(WhRes {
                ack_body: v.ack_body,
                ack_content_type: v.ack_content_type,
                order_status: String::new(),
                payment_status: String::new(),
                trade_no: String::new(),
                payment_no: v.payment_no,
            });
        }
        let pa = self.find_att(&v.payment_no, &v.gateway_trade_no).await?;
        ensure!(pa.att.driver_id == did_s, AppError::driver_mismatch());
        if !v.payment_no.trim().is_empty() && v.payment_no.trim() != pa.att.payment_no {
            let rv = Value::Object(v.raw.clone());
            return pa
                .fail_locked(&self.pool, "webhook_payment_no_mismatch", &rv, bind_err())
                .await;
        }
        let eid = ["notify_id", "event_id", "id"]
            .iter()
            .find_map(|k| opt_trim(v.raw.get(*k).and_then(Value::as_str)))
            .or_else(|| {
                ["paypal-transmission-id", "x-webhook-id", "x-event-id"]
                    .iter()
                    .find_map(|h| opt_trim(req.header(h)))
            });
        let sha = |s: &str| format!("sha256:{}", crypto::sha256_hex(s.as_bytes()));
        let raw_dk = match eid {
            Some(e) => format!("evt:{prov}:{e}:{}", v.status),
            None => sha(&format!(
                "{prov}|{}|{}|{}|{}",
                pa.att.payment_no.trim(),
                v.status.trim(),
                v.gateway_trade_no.trim(),
                v.needs_capture
            )),
        };
        let dkey = if raw_dk.len() <= 192 {
            raw_dk
        } else {
            sha(&raw_dk)
        };
        if let Some(c) = self.find_wh(duid, &dkey).await? {
            return Ok(c);
        }
        let (ack_body, ack_ct) = (v.ack_body.clone(), v.ack_content_type.clone());
        let mut v_mut = v;
        let (ost, pst) = self
            .process_webhook_event(&prov, gw.as_ref(), &pa, &mut v_mut)
            .await?;
        let res = WhRes {
            ack_body,
            ack_content_type: ack_ct,
            order_status: ost,
            payment_status: pst,
            trade_no: pa.att.trade_no.clone(),
            payment_no: pa.att.payment_no.clone(),
        };
        self.record_wh(duid, &dkey, &res).await;
        Ok(res)
    }

    async fn process_webhook_event(
        &self,
        prov: &str,
        gw: &dyn PaymentGateway,
        pa: &PayAtt,
        v: &mut WebhookVerification,
    ) -> Res<(String, String)> {
        if v.needs_capture {
            let ag = opt_trim(pa.att.gateway_trade_no.as_deref()).unwrap_or("");
            let cg = v.gateway_trade_no.trim();
            if !ag.is_empty() && !cg.is_empty() && !pa.matches_gw(cg) {
                let rv = Value::Object(v.raw.clone());
                return pa
                    .fail_locked(
                        &self.pool,
                        "webhook_gateway_order_mismatch",
                        &rv,
                        bind_err(),
                    )
                    .await;
            }
            let (_, ost, pst) = self
                .capture_paypal(gw, pa, &v.gateway_trade_no, "capture", Some(&v.raw))
                .await?;
            return Ok((ost, pst));
        }
        // F-03: Never allow an unmapped/late webhook payload to inject or overwrite capture_state.
        v.raw.remove("capture_state");
        if !pa.cur.is_empty() {
            v.raw
                .insert("expected_currency".into(), pa.cur.clone().into());
        }
        let rv = Value::Object(v.raw.clone());
        let gwn = &v.gateway_trade_no;
        match v.status.as_str() {
            V_CLOSED | V_FAIL => {
                let s = if v.status == V_FAIL {
                    PAY_FAIL
                } else {
                    PAY_CLOSED
                };
                pa.merge_safe(&self.pool, Some(s), gwn, &rv, true).await?;
                Ok((ST_PEND.into(), s.into()))
            }
            V_PEND => {
                // F-03 / PAY-05: JSONB merge, guarded so succeeded & active-capture rows are never overwritten.
                let patch = json!({ "last_pending_callback": rv });
                pa.merge_safe(&self.pool, None, gwn, &patch, true).await?;
                Ok((ST_PEND.into(), PAY_INIT.into()))
            }
            V_PAID => {
                let vr = pa
                    .verify(&self.pool, v.actual_cents, &v.currency, "webhook", &rv)
                    .await;
                if let Err(err) = vr {
                    if err.code == "AMOUNT_MISMATCH" {
                        warn!(provider = %prov, payment_no = %pa.att.payment_no, "amount mismatch");
                    }
                    return Err(err);
                }
                self.settle_order(pa, gwn, v.actual_cents, &rv).await
            }
            _ => Ok((String::new(), pa.att.status.clone())),
        }
    }

    pub async fn handle_payment_return(
        &self,
        did_s: &str,
        q: &BTreeMap<String, String>,
        fb: &str,
    ) -> Res<RetRes> {
        let (gw, prov, _) = self.drivers.payment_gateway_for_driver_id(did_s).await?;
        let g = |k: &str| q.get(k).map(|s| s.trim()).unwrap_or("");
        let (mut tno, tok, mut pno, base) = (
            g("trade_no").to_string(),
            g("token"),
            str_or(g("payment_no"), g("out_trade_no")),
            self.base_url(fb).await,
        );
        let (ost, captured) = if matches!(prov.as_str(), "paypal_v2" | "paypal") && !tok.is_empty()
        {
            let (duid, pa) = (
                parse_uuid_or(did_s, bad_driver)?,
                self.find_att(&pno, tok).await?,
            );
            ensure!(pa.att.driver_id == did_s, AppError::driver_mismatch());
            let dkey = format!("return:paypal:{}:{tok}", pa.att.payment_no);
            let (ost, cap) = if let Some(prev) = self.find_wh(duid, &dkey).await? {
                (str_or(&prev.order_status, ST_PAID), false)
            } else {
                if !pa.matches_gw(tok) {
                    let ag = opt_trim(pa.att.gateway_trade_no.as_deref()).unwrap_or("");
                    let b = json!({ "query_token": tok, "attempt_gateway": ag });
                    return pa
                        .fail_locked(&self.pool, "return_token_mismatch", &b, bind_err())
                        .await;
                }
                match self
                    .capture_paypal(gw.as_ref(), &pa, tok, "return_capture", None)
                    .await
                {
                    Ok((c, ost, pst)) => {
                        let w = WhRes {
                            order_status: ost.clone(),
                            payment_status: pst,
                            trade_no: pa.att.trade_no.clone(),
                            payment_no: pa.att.payment_no.clone(),
                            ..Default::default()
                        };
                        self.record_wh(duid, &dkey, &w).await;
                        (ost, c)
                    }
                    Err(err) => {
                        // Redirect cleanly with actual terminal status if the order is already closed.
                        let cur = sql!(opt_val String; self.pool, ORD_ST_SEL, pa.att.trade_no)?
                            .unwrap_or_default();
                        if matches!(cur.as_str(), ST_CANC | ST_EXP | ST_REFUND | ST_PAID) {
                            (cur, false)
                        } else {
                            return Err(err);
                        }
                    }
                }
            };
            (tno, pno) = (pa.att.trade_no, pa.att.payment_no);
            (ost, cap)
        } else {
            if tno.is_empty()
                && !pno.is_empty()
                && let Ok(pa) = self.find_att(&pno, "").await
            {
                tno = pa.att.trade_no;
            }
            let st = if tno.is_empty() {
                String::new()
            } else {
                sql!(opt_val String; self.pool, ORD_ST_SEL, tno)?.unwrap_or_default()
            };
            (str_or(&st, ST_PEND), false)
        };
        let redirect_url = format!("{base}/orders?trade_no={tno}&status={ost}");
        Ok(RetRes {
            redirect_url,
            trade_no: tno,
            payment_no: pno,
            order_status: ost,
            captured,
        })
    }

    /// F-04 / PAY-04 & CE-C4: Transitions dedicated `capture_state` column in a short tx
    /// (`NULL | 'capture_failed' -> 'capturing'`), releases PG conn across `gw.capture`,
    /// never re-calls `gw.capture` when `'captured'`, and fences ambiguous errors as `'capture_uncertain'`.
    async fn capture_paypal(
        &self,
        gw: &dyn PaymentGateway,
        pa: &PayAtt,
        gw_oid: &str,
        pfx: &str,
        extra: Option<&JMap>,
    ) -> Res<(bool, String, String)> {
        let oid = parse_uuid_or(&pa.att.order_id, order_nf)?;
        let did = Uuid::parse_str(&pa.att.driver_id).ok();
        ensure!(!gw_oid.trim().is_empty(), AppError::capture_failed());
        let cap_k = fnv1a_64(format!("omi:paypal-capture:{oid}").as_bytes()) as i64;
        let now = Utc::now();
        let plan = try_tx!(self.pool, |tx| {
            xact_lock(&tx, cap_k).await?;
            let ho = load_hot_id(&tx, oid, true).await?;
            ret_if!(ho.status == ST_PAID, Ok(CapturePlan::AlreadySettled));
            ensure!(ho.status == ST_PEND, not_payable());
            let rows = sql!(all tx, PAY_LK_ALL, oid)?;
            ret_if!(
                rows.iter().any(|r| r.get::<_, String>(1) == PAY_OK),
                Ok(CapturePlan::AlreadySettled)
            );
            let Some(mine) = rows.iter().find(|r| r.get::<_, Uuid>(0) == pa.uid) else {
                return Err(not_payable());
            };
            let mst: String = mine.get(1);
            ensure!(mst == PAY_INIT || mst == PAY_INITIATING, not_payable());
            let mcap: String = mine.get(5);
            let mraw: Value = mine.get(6);
            let mgw: String = mine.get(7);
            match mcap.as_str() {
                CAP_CAPTURED => {
                    let cents = mraw
                        .get("captured_cents")
                        .and_then(Value::as_i64)
                        .unwrap_or(pa.att.expected_cents);
                    let currency = mraw
                        .get("captured_currency")
                        .and_then(Value::as_str)
                        .unwrap_or(&pa.cur)
                        .to_string();
                    let eff_gw = mraw
                        .get("captured_gateway_trade_no")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .or_else(|| (!mgw.is_empty()).then_some(mgw.as_str()))
                        .unwrap_or(gw_oid)
                        .to_string();
                    return Ok(CapturePlan::SettleExisting {
                        cents,
                        currency,
                        eff_gw,
                        raw: mraw,
                    });
                }
                CAP_CAPTURING => {
                    let started =
                        parse_rfc3339_opt(mraw.get("capture_started_at")).unwrap_or(pa.ts);
                    if (now - started).num_seconds() >= CAPTURE_CLAIM_TTL_SECS {
                        let patch = json!({
                            "capture_state": CAP_UNCERTAIN,
                            "capture_timed_out_at": now.to_rfc3339(),
                        });
                        sql!(exec tx, PAY_SET_CAP, pa.uid, CAP_UNCERTAIN, "", Some(&patch), pa.ts)?;
                    }
                    return Err(cap_busy());
                }
                CAP_UNCERTAIN => return Err(cap_busy()),
                _ => {}
            }
            let patch = Value::Object(cap_meta(
                CAP_CAPTURING,
                gw_oid,
                "",
                json!({ "capture_started_at": now.to_rfc3339() }),
            ));
            sql!(exec tx, PAY_SET_CAP, pa.uid, CAP_CAPTURING, gw_oid, Some(&patch), pa.ts)?;
            Ok(CapturePlan::CallGateway)
        })?;
        match plan {
            CapturePlan::AlreadySettled => {
                let pst = sql!(opt_val String; self.pool, PAY_ST_SEL, pa.uid)?
                    .unwrap_or_else(|| PAY_OK.into());
                return Ok((false, ST_PAID.into(), pst));
            }
            CapturePlan::SettleExisting {
                cents,
                currency,
                eff_gw,
                raw,
            } => {
                pa.verify(&self.pool, cents, &currency, pfx, &raw).await?;
                let (ost, pst) = self.settle_order(pa, &eff_gw, cents, &raw).await?;
                return Ok((false, ost, pst));
            }
            CapturePlan::CallGateway => {}
        }
        // PG connection is released while invoking PayPal capture API.
        let cap = match gw.capture(gw_oid).await {
            Ok(c) if c.succeeded => c,
            Ok(c) => {
                let patch = json!({
                    "capture_state": CAP_FAILED,
                    "capture_failed_at": Utc::now().to_rfc3339(),
                    "capture_response": c.raw,
                });
                let _ =
                    sql!(exec self.pool, PAY_SET_CAP, pa.uid, CAP_FAILED, "", Some(&patch), pa.ts);
                return Err(AppError::capture_failed());
            }
            Err(err) if is_already_captured_err(&err) => {
                // Re-check whether an async webhook already settled the order.
                if let Ok(ho) = load_hot_id(&self.pool, oid, false).await
                    && ho.status == ST_PAID
                {
                    let pst = sql!(opt_val String; self.pool, PAY_ST_SEL, pa.uid)?
                        .unwrap_or_else(|| PAY_OK.into());
                    return Ok((false, ST_PAID.into(), pst));
                }
                let patch = json!({
                    "capture_state": CAP_UNCERTAIN,
                    "capture_error": "ORDER_ALREADY_CAPTURED",
                    "capture_updated_at": Utc::now().to_rfc3339(),
                });
                let _ = sql!(exec self.pool, PAY_SET_CAP, pa.uid, CAP_UNCERTAIN, gw_oid, Some(&patch), pa.ts);
                let _ = enqueue_reconciliation_tx(
                    &self.pool,
                    Some(oid),
                    &pa.att.trade_no,
                    &pa.att.payment_no,
                    did,
                    gw_oid,
                    "order_already_captured",
                    pa.att.expected_cents,
                    &pa.cur,
                    &patch,
                )
                .await;
                return Err(cap_busy());
            }
            Err(err) if is_ambiguous_driver_err(&err) => {
                let patch = json!({
                    "capture_state": CAP_UNCERTAIN,
                    "capture_error": err.to_string(),
                    "capture_updated_at": Utc::now().to_rfc3339(),
                });
                let _ = sql!(exec self.pool, PAY_SET_CAP, pa.uid, CAP_UNCERTAIN, "", Some(&patch), pa.ts);
                return Err(AppError::capture_failed());
            }
            Err(err) => {
                let patch = json!({
                    "capture_state": CAP_FAILED,
                    "capture_error": err.to_string(),
                    "capture_failed_at": Utc::now().to_rfc3339(),
                });
                let _ =
                    sql!(exec self.pool, PAY_SET_CAP, pa.uid, CAP_FAILED, "", Some(&patch), pa.ts);
                return Err(AppError::capture_failed());
            }
        };
        let eff = str_or(&cap.gateway_trade_no, gw_oid);
        let cm = json!({
            "captured_cents": cap.actual_cents,
            "captured_currency": cap.currency,
            "captured_at": Utc::now().to_rfc3339(),
        });
        let cmeta = Value::Object(cap_meta(CAP_CAPTURED, gw_oid, &eff, cm));
        sql!(exec self.pool, PAY_SET_CAP, pa.uid, CAP_CAPTURED, eff, Some(&cmeta), pa.ts)?;
        let craw = Value::Object(cap.raw.clone());
        if !cap.payment_no.trim().is_empty() && cap.payment_no.trim() != pa.att.payment_no {
            let ms = json!({
                "reconciliation_error": format!("{pfx}_payment_no_mismatch"),
                "callback": craw,
            });
            let _ = pa.merge_safe(&self.pool, None, &eff, &ms, false).await;
            return Err(AppError::bad_request(
                "BINDING_MISMATCH",
                "captured payment_no mismatch",
            ));
        }
        pa.verify(&self.pool, cap.actual_cents, &cap.currency, pfx, &craw)
            .await?;
        let mut raw = extra.cloned().unwrap_or_default();
        if !cap.raw.is_empty() {
            if raw.is_empty() {
                raw = cap.raw;
            } else {
                raw.insert("capture".into(), Value::Object(cap.raw));
            }
        }
        if !pa.cur.is_empty() {
            raw.insert("expected_currency".into(), pa.cur.clone().into());
        }
        raw.extend(cap_meta(CAP_CAPTURED, gw_oid, &eff, Value::Null));
        let (ost, pst) = self
            .settle_order(pa, &eff, cap.actual_cents, &Value::Object(raw))
            .await?;
        Ok((ost == ST_PAID, ost, pst))
    }

    /// CE-C1 & CE-C3: `L1(sub_lifecycle) -> L2(orders_hot) -> L3(order_payments_hot) -> L7(users)`.
    /// PAY-01: Closes losing `initiating`/`initiated` payments on settlement.
    /// PAY-08: Enqueues late-paid / duplicate / non-renewable conflicts into `payment_reconciliation_queue`
    /// and returns `Ok` (200 ack) instead of erroring so gateways stop retrying.
    async fn settle_order(
        &self,
        pa: &PayAtt,
        gw: &str,
        cents: i64,
        raw: &Value,
    ) -> Res<(String, String)> {
        let (now, oid) = (Utc::now(), parse_uuid_or(&pa.att.order_id, order_nf)?);
        let did = Uuid::parse_str(&pa.att.driver_id).ok();
        let uid: Uuid = sql!(req_val Uuid; self.pool, order_nf, ORD_UID_ID, oid)?;
        let outcome = try_tx!(self.pool, |tx| {
            xact_lock(&tx, sub_lock_key(uid)).await?;
            let ho = load_hot_id(&tx, oid, true).await?;
            let _ = sql!(opt tx, PAY_LK_ONE, pa.uid, pa.ts)?;
            if ho.status == ST_REFUND {
                return Ok(SettleOutcome::AlreadyPaid {
                    ost: ST_REFUND.into(),
                    pst: pa.att.status.clone(),
                });
            }
            if matches!(ho.status.as_str(), ST_CANC | ST_EXP) {
                let reason = if ho.status == ST_CANC {
                    "late_paid_cancelled"
                } else {
                    "late_paid_expired"
                };
                let detail = json!({ "order_status": ho.status, "callback": raw });
                pa.merge_safe(&tx, Some(PAY_CLOSED), gw, &json!({ "reconciliation_needed": true, "reconciliation_error": reason, "callback": raw }), false).await?;
                enqueue_reconciliation_tx(
                    &tx,
                    Some(ho.id),
                    &ho.trade_no,
                    &pa.att.payment_no,
                    did,
                    gw,
                    reason,
                    cents,
                    str_or(&pa.cur, &ho.currency).as_str(),
                    &detail,
                )
                .await?;
                return Ok(SettleOutcome::Reconcile {
                    ost: ho.status,
                    pst: PAY_CLOSED.into(),
                    reason,
                });
            }
            ensure!(ho.status == ST_PEND || ho.status == ST_PAID, not_payable());
            let okey = ho.id.to_string();
            let lp = json!({ "payment_no": pa.att.payment_no, "payment_id": pa.att.id, "gateway_trade_no": gw, "actual_cents": cents });
            let dup_win = if sql!(exec tx, LEDGER_INS, okey, lp)? == 0 {
                let w = sql!(opt_val String; tx, LEDGER_WIN, okey)?.unwrap_or_default();
                ret_if!(
                    w == pa.att.payment_no,
                    Ok(SettleOutcome::AlreadyPaid {
                        ost: ST_PAID.into(),
                        pst: PAY_OK.into(),
                    })
                );
                Some(w)
            } else if sql!(val bool; tx, PAY_DUP_OK, ho.id, pa.uid)? {
                Some(String::new())
            } else {
                None
            };
            if let Some(w) = dup_win {
                let detail = json!({ "duplicate_after_settlement": true, "winning_payment_no": w, "callback": raw });
                pa.merge_safe(&tx, Some(PAY_CLOSED), gw, &detail, false)
                    .await?;
                enqueue_reconciliation_tx(
                    &tx,
                    Some(ho.id),
                    &ho.trade_no,
                    &pa.att.payment_no,
                    did,
                    gw,
                    "duplicate_after_settlement",
                    cents,
                    str_or(&pa.cur, &ho.currency).as_str(),
                    &detail,
                )
                .await?;
                return Ok(SettleOutcome::Reconcile {
                    ost: ST_PAID.into(),
                    pst: PAY_CLOSED.into(),
                    reason: "duplicate_after_settlement",
                });
            }
            let plan = match mark_order_paid_tx(&tx, &ho, now).await {
                Ok(p) => p,
                Err(err) if err.code == "PLAN_NOT_RENEWABLE" => {
                    // Remove the optimistic ledger insert so the order is not marked settled.
                    sql!(exec tx, "DELETE FROM job_effect_ledger WHERE effect_scope = 'order_settled_payment' AND effect_key = $1 AND result_json->>'payment_no' = $2", okey, pa.att.payment_no)?;
                    let detail = json!({ "reconciliation_needed": true, "reconciliation_error": "PLAN_NOT_RENEWABLE", "callback": raw });
                    pa.merge_safe(&tx, Some(PAY_CLOSED), gw, &detail, false)
                        .await?;
                    enqueue_reconciliation_tx(
                        &tx,
                        Some(ho.id),
                        &ho.trade_no,
                        &pa.att.payment_no,
                        did,
                        gw,
                        "non_renewable_conflict",
                        cents,
                        str_or(&pa.cur, &ho.currency).as_str(),
                        &detail,
                    )
                    .await?;
                    if ho.status == ST_PEND {
                        close_hot(&tx, &ho, ST_CANC, true).await?;
                    }
                    let final_ost = if ho.status == ST_PEND {
                        ST_CANC.into()
                    } else {
                        ho.status
                    };
                    return Ok(SettleOutcome::Reconcile {
                        ost: final_ost,
                        pst: PAY_CLOSED.into(),
                        reason: "non_renewable_conflict",
                    });
                }
                Err(err) => return Err(err),
            };
            sql!(exec tx, PAY_SETTLE, pa.uid, PAY_OK, cents, gw, raw, pa.ts)?;
            sql!(exec tx, PAY_CLOSE_LOSERS, ho.id, pa.uid)?;
            let notif = plan.map(|p| {
                (
                    ho.user_id,
                    json!({ "trade_no": ho.trade_no, "plan_name": p.name, "amount_cents": cents, "currency": ho.currency }),
                )
            });
            Ok(SettleOutcome::Settled {
                ost: ST_PAID.into(),
                pst: PAY_OK.into(),
                notif,
            })
        })?;
        match outcome {
            SettleOutcome::Settled { ost, pst, notif } => {
                if let Some((nu, payload)) = notif {
                    insert_notification_best_effort(&self.pool, nu, "order_paid", &payload, now)
                        .await;
                }
                Ok((ost, pst))
            }
            SettleOutcome::AlreadyPaid { ost, pst } => Ok((ost, pst)),
            SettleOutcome::Reconcile { ost, pst, reason } => {
                warn!(trade_no = %pa.att.trade_no, payment_no = %pa.att.payment_no, reason, "payment queued for reconciliation");
                Ok((ost, pst))
            }
        }
    }

    /// PAY-12: Idempotent refund ledger (`order_refunds`) + `PaymentGateway::refund` + entitlement revocation.
    pub async fn refund_order(
        &self,
        key: &str,
        actor_id: OptS<'_>,
        inp: RefundOrderInput,
        idempotency_key: OptS<'_>,
    ) -> Res<(OrderRefund, bool)> {
        let now = Utc::now();
        let key_uuid = Uuid::parse_str(key).ok();
        let idem_k = opt_trim(idempotency_key);
        let created_by = actor_id.and_then(|s| Uuid::parse_str(s.trim()).ok());
        let uid: Uuid = if let Some(oid) = key_uuid {
            sql!(req_val Uuid; self.pool, order_nf, ORD_UID_ID, oid)?
        } else {
            sql!(req_val Uuid; self.pool, order_nf, ORD_UID_TNO, key)?
        };
        let reason = truncate_utf8(inp.reason.trim(), 512).to_string();
        let plan = try_tx!(self.pool, |tx| {
            xact_lock(&tx, sub_lock_key(uid)).await?;
            let ho = if let Some(oid) = key_uuid {
                load_hot_id(&tx, oid, true).await?
            } else {
                load_hot_tno(&tx, key).await?
            };
            if let Some(ik) = idem_k
                && let Some(row) = sql!(opt tx, REFUND_BY_IDEM, ho.id, ik)?
            {
                return Ok(RefundPlan::Replay(scan_refund(&row)));
            }
            ensure!(
                ho.status == ST_PAID,
                AppError::order_not_payable(format!(
                    "only paid orders can be refunded (status={})",
                    ho.status
                ))
            );
            let paid_row = sql!(opt tx, PAY_OK_SEL, ho.id, ho.currency)?;
            let (pay_id, pay_no, drv_id, gw_tno, total_cents, currency) = match paid_row {
                Some(r) => (
                    Some(r.get::<_, Uuid>(0)),
                    r.get::<_, String>(1),
                    Some(r.get::<_, Uuid>(2)),
                    r.get::<_, String>(3),
                    r.get::<_, i64>(4),
                    str_or(&r.get::<_, String>(5), &ho.currency),
                ),
                None => (
                    None,
                    String::new(),
                    None,
                    String::new(),
                    ho.payable_cents,
                    ho.currency.clone(),
                ),
            };
            let used: i64 = sql!(val tx, REFUND_SUM_ACTIVE, ho.id)?;
            let remaining = total_cents.saturating_sub(used);
            let amount = inp.amount_cents.unwrap_or(remaining);
            chk(
                amount > 0 && amount <= remaining,
                &format!("refund amount must be between 1 and {remaining}"),
            )?;
            let rno = generate_prefixed_no("RF", now, "%Y%m%d%H%M%S", 6);
            if let (Some(did), Some(_)) = (drv_id, pay_id) {
                let row = sql!(
                    one tx, REFUND_INS, rno, ho.id, pay_id, pay_no, drv_id, amount, currency,
                    reason, "pending", idem_k, created_by, Option::<Ts>::None, now
                )?;
                let refund = scan_refund(&row);
                let refund_id = parse_uuid_or(&refund.id, order_nf)?;
                Ok(RefundPlan::CallGateway {
                    refund,
                    refund_id,
                    order_id: ho.id,
                    driver_id: did.to_string(),
                    gateway_trade_no: gw_tno,
                    total_cents,
                })
            } else {
                // Manual admin-paid order with no gateway payment attempt: record local refund immediately.
                let row = sql!(
                    one tx, REFUND_INS, rno, ho.id, pay_id, pay_no, drv_id, amount, currency,
                    reason, "succeeded", idem_k, created_by, Some(now), now
                )?;
                let refund = scan_refund(&row);
                let total_ok: i64 = sql!(val tx, REFUND_SUM_OK, ho.id)?;
                if total_ok >= total_cents {
                    sql!(exec tx, ORD_SET_REFUNDED, ho.id, ho.created_at)?;
                    sql!(exec tx, PAY_CLOSE_ORD, ho.id)?;
                    revoke_entitlements_tx(&tx, ho.id, ho.user_id).await?;
                }
                Ok(RefundPlan::LocalDone(refund))
            }
        })?;
        let (refund, refund_id, order_id, driver_id, gateway_trade_no, total_cents) = match plan {
            RefundPlan::Replay(r) => return Ok((r, true)),
            RefundPlan::LocalDone(r) => return Ok((r, false)),
            RefundPlan::CallGateway {
                refund,
                refund_id,
                order_id,
                driver_id,
                gateway_trade_no,
                total_cents,
            } => (
                refund,
                refund_id,
                order_id,
                driver_id,
                gateway_trade_no,
                total_cents,
            ),
        };
        let gw_res = match self.drivers.payment_gateway_for_driver_id(&driver_id).await {
            Ok((gw, _, _)) => gw
                .refund(&RefundRequest {
                    refund_no: refund.refund_no.clone(),
                    payment_no: refund.payment_no.clone(),
                    gateway_trade_no,
                    refund_cents: refund.amount_cents,
                    total_cents,
                    currency: refund.currency.clone(),
                    reason: refund.reason.clone(),
                })
                .await
                .map_err(|e| (is_ambiguous_driver_err(&e), map_driver_err(e))),
            Err(err) => Err((
                err.status >= 500 || err.status == 408 || err.status == 429,
                err,
            )),
        };
        let done_at = Utc::now();
        match gw_res {
            Ok(res) if res.succeeded => {
                let updated = try_tx!(self.pool, |tx| {
                    xact_lock(&tx, sub_lock_key(uid)).await?;
                    let ho = load_hot_id(&tx, order_id, true).await?;
                    let row = sql!(
                        one tx, REFUND_UPD, refund_id, "succeeded", res.gateway_refund_no,
                        Value::Object(res.raw), "", Some(done_at), done_at
                    )?;
                    let total_ok: i64 = sql!(val tx, REFUND_SUM_OK, ho.id)?;
                    if total_ok >= total_cents {
                        sql!(exec tx, ORD_SET_REFUNDED, ho.id, ho.created_at)?;
                        sql!(exec tx, PAY_CLOSE_ORD, ho.id)?;
                        revoke_entitlements_tx(&tx, ho.id, ho.user_id).await?;
                    }
                    Ok(scan_refund(&row))
                })?;
                Ok((updated, false))
            }
            Ok(res) if res.pending => {
                let row = sql!(
                    one self.pool, REFUND_UPD, refund_id, "pending", res.gateway_refund_no,
                    Value::Object(res.raw), "", Option::<Ts>::None, done_at
                )?;
                Ok((scan_refund(&row), false))
            }
            Ok(res) => {
                let _ = sql!(
                    exec self.pool, REFUND_UPD, refund_id, "failed", res.gateway_refund_no,
                    Value::Object(res.raw), "gateway declined refund", Option::<Ts>::None, done_at
                );
                Err(AppError::bad_gateway(
                    "REFUND_FAILED",
                    "gateway declined refund request",
                ))
            }
            Err((is_amb, err)) => {
                let st = if is_amb { "pending" } else { "failed" };
                let _ = sql!(
                    exec self.pool, REFUND_UPD, refund_id, st, "",
                    json!({ "error_code": err.code }), err.message, Option::<Ts>::None, done_at
                );
                Err(err)
            }
        }
    }

    pub async fn list_order_refunds(&self, key: &str) -> Res<Vec<OrderRefund>> {
        let ho = if let Ok(oid) = Uuid::parse_str(key) {
            load_hot_id(&self.pool, oid, false).await?
        } else {
            load_hot_sql(
                &self.pool,
                hot_sql!("trade_no = $1", "created_at DESC", ""),
                &key,
            )
            .await?
        };
        let rows = sql!(all self.pool, REFUND_LIST_BY_ORDER, ho.id)?;
        Ok(rows.iter().map(scan_refund).collect())
    }

    pub async fn list_user_orders(&self, u: &str, st: &str, pg: i64, pp: i64) -> Page<Order> {
        let f = OrderListFilter {
            user_id: u.into(),
            status: st.into(),
            ..Default::default()
        };
        self.list_admin_orders(&f, pg, pp).await
    }
    pub async fn list_admin_orders(&self, f: &OrderListFilter, pg: i64, pp: i64) -> Page<Order> {
        let mut p = SqlParams::new();
        if !f.user_id.trim().is_empty() {
            p.push(|i| format!("o.user_id = ${i}"), user_uuid(&f.user_id)?);
        }
        p.push_nonempty(&f.status, |i| format!("o.status = ${i}"));
        p.push_nonempty(&f.trade_no, |i| format!("o.trade_no = ${i}"));
        push_ilike(
            &mut p,
            &f.query,
            &[
                "o.trade_no",
                "COALESCE(u.username, '')",
                "COALESCE(u.email, '')",
            ],
        );
        let spec = if f.status.trim() == ST_PEND {
            ORDER_LIST_HOT_Q
        } else {
            ORDER_LIST_Q
        };
        paged(&self.pool, spec, &mut p, (pg, pp), |r| {
            scan_order(r, Vec::new())
        })
        .await
    }
    pub async fn get_order(&self, key: &str, viewer: &str, adm: bool) -> Res<Order> {
        let r = if let Ok(oid) = Uuid::parse_str(key) {
            sql!(req self.pool, order_nf, ORDER_GET_ID, oid, adm)?
        } else {
            sql!(req self.pool, order_nf, ORDER_GET_TNO, key, adm)?
        };
        let ord = scan_order(
            &r,
            serde_json::from_value(r.get::<_, Value>(21)).unwrap_or_default(),
        );
        ensure!(adm || ord.user_id == viewer, AppError::order_forbidden());
        Ok(ord)
    }

    /// PAY-13: Checks `CAP_BUSY` on manual `pending -> paid`, skips `LEDGER_INS` when `cur == tgt`,
    /// and revokes entitlements when transitioning `paid -> refunded`.
    pub async fn admin_update_order(&self, key: &str, new_status: &str) -> Res<Order> {
        let st = normalize_target(new_status);
        let tgt = match OrderStatus::from_str(&st) {
            Ok(
                s @ (OrderStatus::Paid
                | OrderStatus::Cancelled
                | OrderStatus::Expired
                | OrderStatus::Refunded),
            ) => s,
            _ => return Err(verr(format!("unsupported order status {st:?}"))),
        };
        let (now, key_uuid) = (Utc::now(), Uuid::parse_str(key).ok());
        let uid: Uuid = if let Some(oid) = key_uuid {
            sql!(req_val Uuid; self.pool, order_nf, ORD_UID_ID, oid)?
        } else {
            sql!(req_val Uuid; self.pool, order_nf, ORD_UID_TNO, key)?
        };
        let tno = try_tx!(self.pool, |tx| {
            xact_lock(&tx, sub_lock_key(uid)).await?;
            let ho = if let Some(oid) = key_uuid {
                load_hot_id(&tx, oid, true).await?
            } else {
                load_hot_tno(&tx, key).await?
            };
            let cur = OrderStatus::from_str(&ho.status).map_err(|_| not_payable())?;
            ret_if!(cur == tgt, Ok(ho.trade_no));
            ensure!(
                cur.can_transition_to(tgt),
                AppError::order_not_payable(format!("cannot transition {cur} to {tgt}"))
            );
            if tgt == OrderStatus::Paid {
                ensure!(!sql!(val bool; tx, CAP_BUSY, ho.id, now)?, cap_busy());
                let _ = sql!(exec tx, LEDGER_INS, ho.id.to_string(), json!({ "payment_no": "admin_manual" }))?;
                mark_order_paid_tx(&tx, &ho, now).await?;
                sql!(exec tx, PAY_CLOSE_ORD, ho.id)?;
            } else if tgt == OrderStatus::Refunded {
                close_hot(&tx, &ho, tgt.as_str(), false).await?;
                revoke_entitlements_tx(&tx, ho.id, ho.user_id).await?;
            } else {
                let rel = cur == OrderStatus::Pending
                    && matches!(tgt, OrderStatus::Cancelled | OrderStatus::Expired);
                if rel {
                    ensure!(!sql!(val bool; tx, CAP_BUSY, ho.id, now)?, cap_busy());
                }
                close_hot(&tx, &ho, tgt.as_str(), rel).await?;
            }
            Ok(ho.trade_no)
        })?;
        self.get_order(&tno, "", true).await
    }

    pub async fn list_user_subscriptions(
        &self,
        u: &str,
    ) -> Res<(Vec<UserGroupGrant>, Vec<UserCapacityGrant>)> {
        let uid = user_uuid(u)?;
        let ua = args!(uid);
        let (gr, cr) =
            tokio::try_join!(self.pool.q_all(SUB_GRP, ua), self.pool.q_all(SUB_CAP, ua))?;
        let gs = gr.iter().map(|r| from_row!(UserGroupGrant, r, 0; id, user_id, group_id, group_name, source_order_id, started_at, expired_at, created_at)).collect();
        let cs = cr.iter().map(|r| from_row!(UserCapacityGrant, r, 0; id, user_id, capacity_bytes, source_order_id, started_at, expired_at, created_at)).collect();
        Ok((gs, cs))
    }

    async fn find_wh(&self, did: Uuid, dk: &str) -> Res<Option<WhRes>> {
        Ok(sql!(opt self.pool, WH_SEL, did, dk)?.map(|r| from_row!(WebhookHandleResult, &r, 0; payment_no, trade_no, order_status, payment_status, ack_body, ack_content_type)))
    }
    async fn record_wh(&self, did: Uuid, dk: &str, r: &WhRes) {
        let _ = sql!(exec self.pool, WH_INS, did, dk, r.payment_no, r.trade_no, r.order_status, r.payment_status, r.ack_body, r.ack_content_type);
    }
    async fn find_att(&self, pay_no: &str, gw_no: &str) -> Res<PayAtt> {
        let nf = || AppError::order_not_found("payment attempt not found");
        let (q, val) = match (opt_trim(Some(pay_no)), opt_trim(Some(gw_no))) {
            (Some(p), _) => (FIND_ATT_BY_NO, p),
            (None, Some(g)) => (FIND_ATT_BY_GW, g),
            _ => return Err(nf()),
        };
        let row = sql!(req self.pool, nf, q, val)?;
        parse_pay_att_row(&row).ok_or_else(nf)
    }
}

fn parse_pay_att_row(row: &Row) -> Option<PayAtt> {
    let att = from_row!(OrderPayment, row, 0; id, order_id, trade_no, payment_no, driver_id, channel, expected_cents, actual_cents, gateway_trade_no, status, created_at; raw_callback: None);
    let uid = Uuid::parse_str(&att.id).ok()?;
    let ts = att.created_at;
    let cur = row.get::<_, String>(11).trim().to_ascii_uppercase();
    let cap_oid = row.get::<_, String>(12).trim().into();
    let cap_state = row.get::<_, String>(13).trim().into();
    Some(PayAtt {
        att,
        uid,
        ts,
        cur,
        cap_oid,
        cap_state,
    })
}

async fn mark_order_paid_tx(tx: &PgTx<'_>, ho: &HotOrder, now: Ts) -> Res<Option<Plan>> {
    ret_if!(ho.status == ST_PAID, Ok(None));
    ensure!(can_trans(&ho.status, OrderStatus::Paid), not_payable());
    let (plan, pr) = load_plan_price(tx, ho.plan_id, ho.plan_price_id, false, false).await?;
    ensure!(
        plan.is_renewable || !has_active_sub(tx, ho.user_id, &plan, now, false).await?,
        non_renew()
    );
    sql!(exec tx, ORD_PAID_UPD, ho.id, ST_PAID, now, ho.created_at)?;
    sql!(exec tx, USER_LK, ho.user_id)?;
    grant_entitlements_tx(tx, ho.id, ho.user_id, &plan, &pr, now).await?;
    Ok(Some(plan))
}

async fn grant_entitlements_tx(
    tx: &PgTx<'_>,
    oid: Uuid,
    u: Uuid,
    pl: &Plan,
    pr: &PlanPrice,
    now: Ts,
) -> Res {
    let secs = pr
        .duration_days
        .filter(|&d| d > 0)
        .map(|d| i64::from(d) * 86_400);
    match pl.plan_type.as_str() {
        PLAN_TYPE_GROUP => {
            let err = || AppError::internal("INVALID_GROUP_ID", "invalid group_id");
            let gs: Vec<Uuid> = pl
                .group_ids
                .iter()
                .map(|g| parse_uuid_or(g, err))
                .collect::<Res<_>>()?;
            if !gs.is_empty() {
                sql!(exec tx, GRANT_GRP, u, gs, oid, now, secs)?;
            }
        }
        PLAN_TYPE_CAPACITY if pl.capacity_bytes > 0 => {
            let exp = secs.map(|s| now + Duration::seconds(s));
            sql!(exec tx, GRANT_CAP, u, pl.capacity_bytes, oid, now, exp, now)?;
        }
        _ => {}
    }
    Ok(())
}

async fn load_plan_price(
    q: &impl DbExt,
    pid: Uuid,
    ppid: Uuid,
    en: bool,
    sh: bool,
) -> Res<(Plan, PlanPrice)> {
    const PLAN_PR_SHARE: &str = "SELECT p.id::text, p.type, p.name, p.is_renewable, p.is_enabled, pp.id::text, pp.plan_id::text, pp.name, pp.duration_days, pp.price_cents, pp.currency, COALESCE(ARRAY(SELECT group_id::text FROM plan_groups WHERE plan_id = p.id ORDER BY group_id ASC), ARRAY[]::text[]), COALESCE((SELECT capacity_bytes FROM plan_capacities WHERE plan_id = p.id), 0)::bigint FROM plans p LEFT JOIN plan_prices pp ON pp.id = $2 AND pp.plan_id = p.id WHERE p.id = $1 FOR SHARE OF p";
    let s = if sh { PLAN_PR_SHARE } else { PLAN_PR };
    let r = sql!(req q, plan_nf, s, pid, ppid)?;
    ensure!(!en || r.get::<_, bool>(4), plan_nf());
    ensure!(r.get::<_, Option<String>>(5).is_some(), price_nf());
    let pr = from_row!(PlanPrice, &r, 5; id, plan_id, name, duration_days, price_cents, currency);
    let pl = from_row!(Plan, &r, 0; id, plan_type, name, is_renewable, is_enabled; intro: String::new(), features: Vec::new(), sort_order: 0, group_ids: r.get(11), capacity_bytes: r.get(12), prices: vec![pr.clone()], created_at: Utc::now());
    Ok((pl, pr))
}

async fn has_active_sub(tx: &PgTx<'_>, u: Uuid, pl: &Plan, now: Ts, chk_p: bool) -> Res<bool> {
    let (pid, gs) = (parse_uuid_or(&pl.id, plan_nf)?, parse_uuids(&pl.group_ids));
    let (ig, ic) = (
        pl.plan_type == PLAN_TYPE_GROUP && !gs.is_empty(),
        pl.plan_type == PLAN_TYPE_CAPACITY,
    );
    sql!(val tx, ACT_SUB, u, pid, now, chk_p, ig, gs, ic)
}

pub fn compute_gateway_expected_cents(cents: i64, opts: &DriverOptions) -> i64 {
    convert_cents_with_exchange_rate(cents, opts)
}

fn scan_order(r: &Row, payments: Vec<OrderPayment>) -> Order {
    from_row!(Order, r, 0; id, trade_no, user_id, username, email, plan_id, plan_name, plan_type, plan_price_id, price_name, duration_days, coupon_id, amount_cents, discount_cents, payable_cents, currency, status, paid_at, expires_at, created_at, is_hot; payments: payments)
}

fn scan_refund(r: &Row) -> OrderRefund {
    from_row!(OrderRefund, r, 0; id, refund_no, order_id, payment_id, payment_no, driver_id, gateway_refund_no, amount_cents, currency, reason, status, error_message, refunded_at, created_at, updated_at)
}
