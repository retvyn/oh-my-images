mod checkout;
mod settlement;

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
    PLAN_PR = "SELECT p.id::text, p.type, p.name, p.is_renewable, p.is_enabled, pp.id::text, pp.plan_id::text, pp.name, pp.duration_days, CASE WHEN pp.promo_price_cents IS NOT NULL AND (pp.promo_starts_at IS NULL OR pp.promo_starts_at <= now()) AND (pp.promo_ends_at IS NULL OR pp.promo_ends_at >= now()) THEN pp.promo_price_cents ELSE pp.price_cents END, pp.currency, COALESCE(ARRAY(SELECT group_id::text FROM plan_groups WHERE plan_id = p.id ORDER BY group_id ASC), ARRAY[]::text[]), COALESCE((SELECT capacity_bytes FROM plan_capacities WHERE plan_id = p.id), 0)::bigint FROM plans p LEFT JOIN plan_prices pp ON pp.id = $2 AND pp.plan_id = p.id WHERE p.id = $1",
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
        if let Err(e) = try_tx!(pool, |tx| {
            sql!(opt tx, PAY_LK_ONE, self.uid, self.ts)?
                .ok_or_else(|| AppError::order_not_found("payment attempt not found"))?;
            sql!(exec tx, PAY_MERGE_SAFE, self.uid, OptS::None, "", Some(&patch), self.ts, true)?;
            Ok(())
        }) {
            warn!(payment_id = %self.uid, why, err = %e, "persist locked reconciliation error failed");
        }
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
                if let Err(e) = pa
                    .merge_safe(&self.pool, Some(PAY_CLOSED), "", &patch, false)
                    .await
                {
                    warn!(payment_no = %pa.att.payment_no, err = %e, "close reconciled paid attempt failed");
                }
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
                if let Err(e) = sql!(
                    exec self.pool,
                    PAY_SET_CAP,
                    pa.uid,
                    CAP_UNCERTAIN,
                    "",
                    Some(&patch),
                    pa.ts
                ) {
                    warn!(payment_no = %pa.att.payment_no, err = %e, "mark timed-out capture uncertain failed");
                }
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
        if let Err(e) = sql!(
            exec self.pool,
            WH_INS,
            did,
            dk,
            r.payment_no,
            r.trade_no,
            r.order_status,
            r.payment_status,
            r.ack_body,
            r.ack_content_type
        ) {
            warn!(driver_id = %did, err = %e, "record webhook idempotency log failed");
        }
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
    const PLAN_PR_SHARE: &str = "SELECT p.id::text, p.type, p.name, p.is_renewable, p.is_enabled, pp.id::text, pp.plan_id::text, pp.name, pp.duration_days, CASE WHEN pp.promo_price_cents IS NOT NULL AND (pp.promo_starts_at IS NULL OR pp.promo_starts_at <= now()) AND (pp.promo_ends_at IS NULL OR pp.promo_ends_at >= now()) THEN pp.promo_price_cents ELSE pp.price_cents END, pp.currency, COALESCE(ARRAY(SELECT group_id::text FROM plan_groups WHERE plan_id = p.id ORDER BY group_id ASC), ARRAY[]::text[]), COALESCE((SELECT capacity_bytes FROM plan_capacities WHERE plan_id = p.id), 0)::bigint FROM plans p LEFT JOIN plan_prices pp ON pp.id = $2 AND pp.plan_id = p.id WHERE p.id = $1 FOR SHARE OF p";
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
