#![expect(clippy::unwrap_used)]

mod common;

use std::collections::BTreeMap;
use std::io::Cursor;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use axum::Router;
use axum::extract::Path;
use axum::http::{HeaderMap, StatusCode};
use axum::response::IntoResponse;
use axum::routing::{get, post};
use chrono::Utc;
use omi_core::crypto;
use omi_core::db::{DbExt, PgPool, SeedParams, seed_initial_data};
use omi_core::model::{
    AI_TASK_STATUS_COMPLETED, Coupon, DRIVER_CATEGORY_AI, DRIVER_CATEGORY_HANDLE,
    DRIVER_CATEGORY_MAIL, DRIVER_CATEGORY_PAYMENT, DRIVER_CATEGORY_SCAN, DRIVER_CATEGORY_SMS,
    ORDER_STATUS_EXPIRED, ORDER_STATUS_PAID, PAYMENT_STATUS_CLOSED, PAYMENT_STATUS_SUCCEEDED,
    PHOTO_EXPORT_STATUS_COMPLETED, Plan, SCAN_STATUS_BLOCKED, SCAN_STATUS_PASSED,
    SCAN_STATUS_PENDING, SCAN_STATUS_SUSPECT,
};
use omi_core::worker::{
    EnqueueOptions, QUEUE_CRITICAL, QUEUE_DEFAULT, QUEUE_MEDIA, QueueClient, Runner,
};
use omi_drivers::payment::{WebhookRequest, epay_md5_sign};
use omi_drivers::scan::{
    BLOCKED_ACTION_QUARANTINE, MODE_ASYNC, MODE_SYNC, ScanPolicy, ScanResult, Verdict,
};
use omi_drivers::util::{data_uri, hmac_sha256};
use omi_media::{MediaEngine, MediaEngineConfig, MediaProcessor};
use omi_server::AppServices;
use omi_svc_admin::{
    AdminUserUpdateInput, CouponUpsertInput, ExecuteParams, InstallRequestContext, InstallerConfig,
    InstallerService, PlanPriceInput, PlanUpsertInput,
};
use omi_svc_media::{PhotoExporter, ShareUpsertRequest};
use reqwest::Method;
use reqwest::multipart::{Form, Part};
use serde_json::{Value, json};
use tokio::sync::Mutex;
use tokio::task::JoinHandle;
use tokio_postgres::types::ToSql;
use tokio_util::sync::CancellationToken;
use url::Url;
use uuid::Uuid;

use common::{
    SessionClient, assert_invariants_ok, build_test_png, exec_sql, insert_driver, jstr,
    plain_client, scalar, setup_installed_server, spawn_router, with_empty_db, with_temp_db,
};

fn next_idem_key(prefix: &str) -> String {
    static SEQ: AtomicUsize = AtomicUsize::new(1);
    format!("{prefix}-{}", SEQ.fetch_add(1, Ordering::Relaxed))
}

async fn post_idem_json(
    client: &SessionClient,
    path: &str,
    key: &str,
    body: &Value,
    expected: StatusCode,
) -> (HeaderMap, Value) {
    let resp = client.post_idempotent(path, key, body).await;
    let status = resp.status();
    let hdrs = resp.headers().clone();
    let text = resp.text().await.unwrap_or_default();
    assert_eq!(status, expected, "POST {path} (key={key}): {text}");
    let val = serde_json::from_str(&text).unwrap_or_else(|_| json!({ "raw": text }));
    (hdrs, val)
}

async fn upload_bytes_idempotent_raw(
    client: &SessionClient,
    filename: &str,
    data: Vec<u8>,
    fields: &[(&str, &str)],
    idem_key: &str,
) -> (StatusCode, Value) {
    let mut form = Form::new();
    for (k, v) in fields {
        form = form.text((*k).to_string(), (*v).to_string());
    }
    let part = Part::bytes(data)
        .file_name(filename.to_string())
        .mime_str("image/png")
        .unwrap();
    let resp = client
        .client
        .post(format!("{}/api/v1/upload", client.base_url))
        .header("X-CSRF-Token", &client.csrf)
        .header("Idempotency-Key", idem_key)
        .multipart(form.part("file", part))
        .send()
        .await
        .unwrap();
    let st = resp.status();
    let text = resp.text().await.unwrap_or_default();
    let val = serde_json::from_str(&text).unwrap_or_else(|_| json!({ "raw": text }));
    (st, val)
}

async fn count_where(pool: &PgPool, table_and_where: &str, p: &[&(dyn ToSql + Sync)]) -> i64 {
    scalar(pool, &format!("SELECT COUNT(*) FROM {table_and_where}"), p).await
}

fn sign_epay_webhook(
    pid: &str,
    out_no: &str,
    gw_no: &str,
    money: &str,
    key: &str,
) -> WebhookRequest {
    let mut p = BTreeMap::from([
        ("pid".into(), pid.into()),
        ("out_trade_no".into(), out_no.into()),
        ("trade_no".into(), gw_no.into()),
        ("trade_status".into(), "TRADE_SUCCESS".into()),
        ("type".into(), "alipay".into()),
        ("money".into(), money.into()),
        ("sign_type".into(), "MD5".into()),
    ]);
    p.insert("sign".into(), epay_md5_sign(&p, key));
    WebhookRequest::from_form_params(&p)
}

fn sign_stripe_webhook(secret: &str, body: &str) -> (String, String) {
    let ts = Utc::now().timestamp();
    let sig = hex::encode(hmac_sha256(
        secret.as_bytes(),
        format!("{ts}.{body}").as_bytes(),
    ));
    (format!("t={ts},v1={sig}"), body.to_string())
}

async fn spawn_mock_stripe(calls: Option<Arc<AtomicUsize>>) -> (String, JoinHandle<()>) {
    let router = Router::new().route("/v1/checkout/sessions", post(move || {
        let calls = calls.clone();
        async move {
            let n = calls.map(|c| c.fetch_add(1, Ordering::SeqCst) + 1).unwrap_or(1);
            (StatusCode::OK, axum::Json(json!({ "id": format!("cs_test_{n}"), "url": format!("https://checkout.stripe.test/cs_test_{n}") })))
        }
    }));
    spawn_router(router).await
}

async fn capacity_plan(
    svc: &AppServices,
    name: &str,
    cap_gb: i64,
    prices: &[(&str, i32, i64, &str)],
) -> Plan {
    let prices = prices
        .iter()
        .map(|(n, d, c, cur)| PlanPriceInput {
            id: String::new(),
            name: (*n).into(),
            duration_days: Some(*d),
            price_cents: *c,
            currency: (*cur).into(),
            ..Default::default()
        })
        .collect();
    svc.plans
        .create_plan(PlanUpsertInput {
            plan_type: "capacity".into(),
            name: name.into(),
            intro: String::new(),
            features: vec![],
            is_renewable: Some(true),
            is_enabled: Some(true),
            sort_order: 1,
            group_ids: vec![],
            capacity_bytes: cap_gb << 30,
            prices,
        })
        .await
        .expect("create plan")
}

async fn fixed_coupon(svc: &AppServices, code: &str, discount: i64, max_uses: i32) -> Coupon {
    svc.coupons
        .create_coupon(CouponUpsertInput {
            code: code.into(),
            discount_type: "fixed".into(),
            discount_value: discount,
            max_uses: Some(max_uses),
            applicable_plans: Some(vec![]),
            valid_from: None,
            valid_until: None,
            is_enabled: Some(true),
            ..Default::default()
        })
        .await
        .expect("create coupon")
}

async fn create_order_and_pay(
    buyer: &SessionClient,
    plan: &Plan,
    driver_id: &str,
) -> (String, String, String) {
    let (_, ord) = post_idem_json(
        buyer,
        "/api/v1/user/orders",
        &next_idem_key("ord"),
        &json!({ "plan_id": plan.id, "plan_price_id": plan.prices[0].id }),
        StatusCode::CREATED,
    )
    .await;
    let (oid, tno) = (jstr(&ord, "/data/id"), jstr(&ord, "/data/trade_no"));
    let (_, pay) = post_idem_json(
        buyer,
        &format!("/api/v1/user/orders/{tno}/pay"),
        &next_idem_key("pay"),
        &json!({ "driver_id": driver_id }),
        StatusCode::OK,
    )
    .await;
    (oid, tno, jstr(&pay, "/data/payment_no"))
}

async fn drain_queue_once(runner: &Arc<Runner>, queue: &QueueClient, qname: &str) {
    let cancel = CancellationToken::new();
    let (r, c) = (Arc::clone(runner), cancel.clone());
    let h = tokio::spawn(async move {
        r.run(c).await.ok();
    });
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while count_where(queue.pool(), "jobs WHERE queue = $1", &[&qname]).await > 0 {
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out draining {qname}"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    cancel.cancel();
    h.await.ok();
}

/// 1. `POST /api/v1/user/orders`: send-twice with `Idempotency-Key` + 409 conflict + free order.
#[tokio::test]
async fn create_order_send_twice_http_and_conflict() {
    with_temp_db("idem_ord", |pool, dsn| async move {
        let srv = setup_installed_server(pool.clone(), dsn, None).await;
        let svc = srv.state.services().unwrap();
        let mut alice = SessionClient::new(&srv.base_url);
        alice.register_and_login("ord_alice", "ord_alice@example.com", "AlicePass!123").await;

        let plan = capacity_plan(&svc, "Pro 10GB", 10, &[("Monthly", 30, 1000, "CNY"), ("Yearly", 365, 2000, "CNY")]).await;
        let c1 = fixed_coupon(&svc, "ONCE200", 200, 1).await;

        let b1 = json!({ "plan_id": plan.id, "plan_price_id": plan.prices[0].id, "coupon_code": "ONCE200" });
        let bc = json!({ "plan_id": plan.id, "plan_price_id": plan.prices[1].id, "coupon_code": "ONCE200" });
        let j1 = alice.assert_idempotent_post_and_conflict("/api/v1/user/orders", "ord-key-paid-1", &b1, StatusCode::CREATED, Some(("/api/v1/user/orders", &bc))).await;
        assert_eq!(j1["data"]["payable_cents"].as_i64(), Some(800));
        assert_eq!(count_where(&pool, "orders_hot", &[]).await, 1);
        assert_eq!(scalar::<i32>(&pool, "SELECT used_count FROM coupons WHERE id = $1::text::uuid", &[&c1.id]).await, 1);

        let free_c = fixed_coupon(&svc, "FREE1000", 1000, 5).await;
        let fb = json!({ "plan_id": plan.id, "plan_price_id": plan.prices[0].id, "coupon_code": "FREE1000" });
        let (_, jf1) = post_idem_json(&alice, "/api/v1/user/orders", "ord-key-free-1", &fb, StatusCode::CREATED).await;
        assert_eq!(jf1["data"]["status"].as_str(), Some(ORDER_STATUS_PAID));
        let (_, jf2) = post_idem_json(&alice, "/api/v1/user/orders", "ord-key-free-1", &fb, StatusCode::CREATED).await;
        assert_eq!(jf2["data"]["id"], jf1["data"]["id"]);

        assert_eq!(count_where(&pool, "orders_hot", &[]).await, 2);
        assert_eq!(scalar::<i32>(&pool, "SELECT used_count FROM coupons WHERE id = $1::text::uuid", &[&free_c.id]).await, 1);
        assert_eq!(count_where(&pool, "user_capacities", &[]).await, 1);
        assert_eq!(count_where(&pool, "notifications_hot WHERE type = 'order_paid'", &[]).await, 1);
        assert_invariants_ok(&pool).await;
        srv.shutdown().await;
    }).await;
}

/// 2. `POST /api/v1/user/orders/{trade_no}/pay`: calls gateway ONCE + active reuse + 409 conflict.
#[tokio::test]
async fn initiate_payment_send_twice_calls_gateway_once() {
    with_temp_db("idem_payinit", |pool, dsn| async move {
        let srv = setup_installed_server(pool.clone(), dsn, None).await;
        let svc = srv.state.services().unwrap();
        let cipher = svc.cipher.as_ref().unwrap();

        let init_calls = Arc::new(AtomicUsize::new(0));
        let (stripe_url, stripe_h) = spawn_mock_stripe(Some(Arc::clone(&init_calls))).await;
        let stripe_id = insert_driver(&pool, cipher, DRIVER_CATEGORY_PAYMENT, "stripe", "Mock Stripe", &json!({ "api_url": stripe_url, "secret_key": "sk_test_123", "webhook_secret": "whsec_test_123", "currency": "USD" }), true).await;
        let epay_id = insert_driver(&pool, cipher, DRIVER_CATEGORY_PAYMENT, "epay", "Mock Epay", &json!({ "api_url": "https://epay.test", "pid": "1001", "key": "epay_secret" }), false).await;

        let plan = capacity_plan(&svc, "Stripe Plan", 5, &[("Monthly", 30, 1500, "USD")]).await;
        let mut buyer = SessionClient::new(&srv.base_url);
        buyer.register_and_login("pay_buyer", "pay_buyer@example.com", "BuyerPass!123").await;
        let (_, ord) = post_idem_json(&buyer, "/api/v1/user/orders", &next_idem_key("ord-pi"), &json!({ "plan_id": plan.id, "plan_price_id": plan.prices[0].id }), StatusCode::CREATED).await;
        let pay_path = format!("/api/v1/user/orders/{}/pay", jstr(&ord, "/data/trade_no"));

        let b1 = json!({ "driver_id": stripe_id, "return_url": "https://app.example.com/orders" });
        let bc = json!({ "driver_id": epay_id, "return_url": "https://app.example.com/orders" });
        let pj1 = buyer.assert_idempotent_post_and_conflict(&pay_path, "pay-init-k1", &b1, StatusCode::OK, Some((&pay_path, &bc))).await;
        let (_, pj3) = post_idem_json(&buyer, &pay_path, "pay-init-k2", &b1, StatusCode::OK).await;
        assert_eq!((&pj1["data"]["payment_no"], &pj1["data"]["pay_url"]), (&pj3["data"]["payment_no"], &pj3["data"]["pay_url"]));
        assert_eq!(init_calls.load(Ordering::SeqCst), 1);
        assert_eq!(count_where(&pool, "order_payments_hot", &[]).await, 1);

        assert_invariants_ok(&pool).await;
        stripe_h.abort();
        srv.shutdown().await;
    }).await;
}

/// 3. Stripe webhook send-twice + dual-attempt cross-webhook single winner.
#[tokio::test]
async fn payment_webhook_send_twice_and_dual_attempt_single_winner() {
    with_temp_db("idem_wh", |pool, dsn| async move {
        let srv = setup_installed_server(pool.clone(), dsn, None).await;
        let svc = srv.state.services().unwrap();
        let (orders, cipher) = (svc.orders.as_ref().unwrap(), svc.cipher.as_ref().unwrap());

        let (stripe_url, stripe_h) = spawn_mock_stripe(None).await;
        let stripe_id = insert_driver(&pool, cipher, DRIVER_CATEGORY_PAYMENT, "stripe", "Stripe WH", &json!({ "api_url": stripe_url, "secret_key": "sk_wh_1", "webhook_secret": "whsec_wh_1", "currency": "USD" }), true).await;
        let epay1_id = insert_driver(&pool, cipher, DRIVER_CATEGORY_PAYMENT, "epay", "Epay 1", &json!({ "api_url": "https://epay1.test", "pid": "1001", "key": "k1", "currency": "USD" }), false).await;
        let epay2_id = insert_driver(&pool, cipher, DRIVER_CATEGORY_PAYMENT, "epay", "Epay 2", &json!({ "api_url": "https://epay2.test", "pid": "1002", "key": "k2", "currency": "USD" }), false).await;

        let plan = capacity_plan(&svc, "WH Capacity", 2, &[("Monthly", 30, 1200, "USD")]).await;
        let mut buyer = SessionClient::new(&srv.base_url);
        buyer.register_and_login("wh_buyer", "wh_buyer@example.com", "BuyerPass!123").await;

        let (order_a_id, trade_a, pno_a) = create_order_and_pay(&buyer, &plan, &stripe_id).await;
        let ev = json!({ "id": "evt_stripe_dup_1", "type": "checkout.session.completed", "data": { "object": { "id": "cs_test_1", "payment_status": "paid", "amount_total": 1200, "currency": "usd", "client_reference_id": pno_a, "metadata": { "payment_no": pno_a } } } }).to_string();
        let (sig, body_s) = sign_stripe_webhook("whsec_wh_1", &ev);
        let raw = reqwest::Client::new();
        for _ in 0..2 {
            let r = raw.post(format!("{}/api/v1/payments/notify/{stripe_id}", srv.base_url)).header("Content-Type", "application/json").header("Stripe-Signature", &sig).body(body_s.clone()).send().await.unwrap();
            assert_eq!(r.status(), StatusCode::OK);
            assert!(r.text().await.unwrap().contains("received"));
        }
        assert_eq!(count_where(&pool, "user_capacities WHERE source_order_id = $1::text::uuid", &[&order_a_id]).await, 1);
        assert_eq!(count_where(&pool, "notifications_hot WHERE type = 'order_paid' AND data->>'trade_no' = $1", &[&trade_a]).await, 1);
        assert_eq!(count_where(&pool, "webhook_deliveries WHERE payment_no = $1", &[&pno_a]).await, 1);

        let (order_b_id, trade_b, pay1) = create_order_and_pay(&buyer, &plan, &epay1_id).await;
        let (_, pay2_j) = post_idem_json(&buyer, &format!("/api/v1/user/orders/{trade_b}/pay"), &next_idem_key("pay2"), &json!({ "driver_id": epay2_id }), StatusCode::OK).await;
        let pay2 = jstr(&pay2_j, "/data/payment_no");
        assert_ne!(pay1, pay2);

        let r1 = orders.handle_payment_webhook(&epay1_id, &sign_epay_webhook("1001", &pay1, "EP1-GW-1", "12.00", "k1")).await.unwrap();
        assert_eq!((r1.order_status.as_str(), r1.payment_status.as_str()), (ORDER_STATUS_PAID, PAYMENT_STATUS_SUCCEEDED));
        let wh2 = sign_epay_webhook("1002", &pay2, "EP2-GW-2", "12.00", "k2");
        for _ in 0..2 {
            let r2 = orders.handle_payment_webhook(&epay2_id, &wh2).await.unwrap();
            assert_eq!((r2.order_status.as_str(), r2.payment_status.as_str()), (ORDER_STATUS_PAID, PAYMENT_STATUS_CLOSED));
        }
        assert_eq!(count_where(&pool, "order_payments_hot WHERE order_id = $1::text::uuid AND status = 'succeeded'", &[&order_b_id]).await, 1);
        assert_eq!(count_where(&pool, "order_payments_hot WHERE order_id = $1::text::uuid AND status = 'closed'", &[&order_b_id]).await, 1);
        assert_eq!(count_where(&pool, "user_capacities WHERE source_order_id = $1::text::uuid", &[&order_b_id]).await, 1);
        assert_eq!(count_where(&pool, "notifications_hot WHERE type = 'order_paid' AND data->>'trade_no' = $1", &[&trade_b]).await, 1);
        assert_eq!(count_where(&pool, "payment_reconciliation_queue WHERE order_id = $1::text::uuid AND reason = 'duplicate_after_settlement'", &[&order_b_id]).await, 1);

        assert_invariants_ok(&pool).await;
        stripe_h.abort();
        srv.shutdown().await;
    }).await;
}

/// 4. PayPal v2 return + webhook capture send-twice invokes capture ONCE.
#[tokio::test]
async fn paypal_return_and_webhook_capture_send_twice() {
    with_temp_db("idem_paypal", |pool, dsn| async move {
        let srv = setup_installed_server(pool.clone(), dsn, None).await;
        let svc = srv.state.services().unwrap();
        let cipher = svc.cipher.as_ref().unwrap();

        let (create_calls, capture_calls, last_pno) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)), Arc::new(Mutex::new(String::new())));
        let (cc, lpn_c, capc, lpn_cap) = (Arc::clone(&create_calls), Arc::clone(&last_pno), Arc::clone(&capture_calls), Arc::clone(&last_pno));
        let mock_pp = Router::new()
            .route("/v1/oauth2/token", post(|| async { (StatusCode::OK, axum::Json(json!({ "access_token": "pp_tok" }))) }))
            .route("/v1/notifications/verify-webhook-signature", post(|| async { (StatusCode::OK, axum::Json(json!({ "verification_status": "SUCCESS" }))) }))
            .route("/v2/checkout/orders", post(move |axum::Json(body): axum::Json<Value>| {
                let (cc, lpn) = (Arc::clone(&cc), Arc::clone(&lpn_c));
                async move {
                    cc.fetch_add(1, Ordering::SeqCst);
                    if let Some(pno) = body["purchase_units"][0]["custom_id"].as_str() { *lpn.lock().await = pno.to_string(); }
                    (StatusCode::OK, axum::Json(json!({ "id": "PP-ORD-IDEM-1", "links": [{ "rel": "approve", "href": "https://paypal.test/approve/PP-ORD-IDEM-1" }] })))
                }
            }))
            .route("/v2/checkout/orders/{id}/capture", post(move |Path(id): Path<String>| {
                let (capc, lpn) = (Arc::clone(&capc), Arc::clone(&lpn_cap));
                async move {
                    capc.fetch_add(1, Ordering::SeqCst);
                    let pno = lpn.lock().await.clone();
                    (StatusCode::OK, axum::Json(json!({ "id": id, "status": "COMPLETED", "purchase_units": [{ "reference_id": pno, "custom_id": pno, "payments": { "captures": [{ "id": "CAP-IDEM-1", "status": "COMPLETED", "custom_id": pno, "amount": { "currency_code": "USD", "value": "10.00" } }] } }] })))
                }
            }));
        let (pp_url, pp_h) = spawn_router(mock_pp).await;

        let pp_id = insert_driver(&pool, cipher, DRIVER_CATEGORY_PAYMENT, "paypal_v2", "Mock PayPal", &json!({ "api_url": pp_url, "client_id": "cid", "client_secret": "csec", "webhook_id": "WH-ID-1", "currency": "USD" }), true).await;
        let plan = capacity_plan(&svc, "PP Plan", 4, &[("Monthly", 30, 1000, "USD")]).await;
        let mut buyer = SessionClient::new(&srv.base_url);
        buyer.register_and_login("pp_buyer", "pp_buyer@example.com", "BuyerPass!123").await;
        let (order_id, trade_no, payment_no) = create_order_and_pay(&buyer, &plan, &pp_id).await;
        assert_eq!(create_calls.load(Ordering::SeqCst), 1);

        let plain = reqwest::Client::new();
        let ret_url = format!("{}/api/v1/payments/return/{pp_id}?trade_no={trade_no}&payment_no={payment_no}&token=PP-ORD-IDEM-1&format=json", srv.base_url);
        let rr1: Value = plain.get(&ret_url).send().await.unwrap().json().await.unwrap();
        assert_eq!((rr1["data"]["order_status"].as_str(), rr1["data"]["captured"].as_bool()), (Some(ORDER_STATUS_PAID), Some(true)));
        let rr2: Value = plain.get(&ret_url).send().await.unwrap().json().await.unwrap();
        assert_eq!((rr2["data"]["order_status"].as_str(), rr2["data"]["captured"].as_bool().unwrap_or(false)), (Some(ORDER_STATUS_PAID), false));
        assert_eq!(capture_calls.load(Ordering::SeqCst), 1);

        let wh_body = json!({ "id": "WH-PP-EVT-1", "event_type": "CHECKOUT.ORDER.APPROVED", "resource": { "id": "PP-ORD-IDEM-1", "purchase_units": [{ "custom_id": payment_no, "amount": { "currency_code": "USD", "value": "10.00" } }] } }).to_string();
        let tx_time = chrono::Utc::now().to_rfc3339();
        for tx_id in ["TX-1", "TX-2"] {
            assert_eq!(plain.post(format!("{}/api/v1/payments/notify/{pp_id}", srv.base_url)).header("Content-Type", "application/json").header("PAYPAL-TRANSMISSION-ID", tx_id).header("PAYPAL-TRANSMISSION-TIME", &tx_time).header("PAYPAL-TRANSMISSION-SIG", "mock-sig").header("PAYPAL-CERT-URL", "https://api-m.sandbox.paypal.com/v1/notifications/certs/CERT-MOCK").header("PAYPAL-AUTH-ALGO", "SHA256withRSA").body(wh_body.clone()).send().await.unwrap().status(), StatusCode::OK);
        }
        assert_eq!(capture_calls.load(Ordering::SeqCst), 1);
        assert_eq!(count_where(&pool, "user_capacities WHERE source_order_id = $1::text::uuid", &[&order_id]).await, 1);
        assert_eq!(count_where(&pool, "notifications_hot WHERE type = 'order_paid' AND data->>'trade_no' = $1", &[&trade_no]).await, 1);

        assert_invariants_ok(&pool).await;
        pp_h.abort();
        srv.shutdown().await;
    }).await;
}

/// 5. `send_verify_mail` & `send_verify_sms`: queue dedup + atomic claim + PII redaction.
#[tokio::test]
async fn verify_mail_and_sms_jobs_send_twice() {
    with_temp_db("idem_verify", |pool, dsn| async move {
        let srv = setup_installed_server(pool.clone(), dsn, None).await;
        let svc = srv.state.services().unwrap();
        let (cipher, queue) = (svc.cipher.as_ref().unwrap(), Arc::new(QueueClient::new(pool.clone())));

        let (mail_calls, sms_calls) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
        let fail_sync = Arc::new(AtomicBool::new(true));
        let (mc, sc, fsm, fss) = (Arc::clone(&mail_calls), Arc::clone(&sms_calls), Arc::clone(&fail_sync), Arc::clone(&fail_sync));
        let mock_comm = Router::new()
            .route("/email", post(move || {
                let (mc, fs) = (Arc::clone(&mc), Arc::clone(&fsm));
                async move {
                    if fs.load(Ordering::SeqCst) {
                        return (StatusCode::TOO_MANY_REQUESTS, "rate limited").into_response();
                    }
                    mc.fetch_add(1, Ordering::SeqCst);
                    (StatusCode::OK, axum::Json(json!({ "MessageID": "m1" }))).into_response()
                }
            }))
            .route("/sms", get(move || {
                let (sc, fs) = (Arc::clone(&sc), Arc::clone(&fss));
                async move {
                    if fs.load(Ordering::SeqCst) {
                        return (StatusCode::TOO_MANY_REQUESTS, "rate limited").into_response();
                    }
                    sc.fetch_add(1, Ordering::SeqCst);
                    (StatusCode::OK, "0").into_response()
                }
            }));
        let (comm_url, comm_h) = spawn_router(mock_comm).await;
        // AUTH-01: insert mock drivers before calling send_verify_code_verified (unconfigured now returns 503).
        insert_driver(&pool, cipher, DRIVER_CATEGORY_MAIL, "postmark", "Mock Postmark", &json!({ "endpoint": format!("{comm_url}/email"), "server_token": "tok_pm", "from_address": "noreply@example.com", "from_name": "OMI" }), true).await;
        insert_driver(&pool, cipher, DRIVER_CATEGORY_SMS, "smsbao", "Mock SmsBao", &json!({ "endpoint": format!("{comm_url}/sms"), "username": "omi", "api_key": "secret123", "sign": "[OMI]" }), true).await;

        let mail_code = svc.auth.send_verify_code_verified("mail", "verify_user@example.com", "register").await.unwrap();
        let sms_code = svc.auth.send_verify_code_verified("sms", "+15550001111", "login").await.unwrap();
        fail_sync.store(false, Ordering::SeqCst);
        let mail_vc_id: String = scalar(&pool, "SELECT id::text FROM verify_codes WHERE target = 'verify_user@example.com' LIMIT 1", &[]).await;
        let sms_vc_id: String = scalar(&pool, "SELECT id::text FROM verify_codes WHERE target = '+15550001111' LIMIT 1", &[]).await;

        let payloads: Vec<String> = pool.q_col("SELECT payload::text FROM jobs WHERE queue = $1 AND job_type IN ('send_verify_mail', 'send_verify_sms')", &[&QUEUE_CRITICAL]).await.unwrap();
        assert_eq!(payloads.len(), 2);
        for raw_p in &payloads {
            for s in ["verify_user@example.com", "+15550001111", &mail_code, &sms_code] { assert!(!raw_p.contains(s), "jobs.payload leaked {s}"); }
        }

        for (jt, k, p) in [
            ("send_verify_mail", format!("verify:mail:{mail_vc_id}"), json!({ "verify_code_id": mail_vc_id, "channel": "mail", "event": "register" })),
            ("send_verify_sms", format!("verify:sms:{sms_vc_id}"), json!({ "verify_code_id": sms_vc_id, "channel": "sms", "event": "login" })),
        ] { let _ = queue.enqueue(QUEUE_CRITICAL, jt, &p, Some(&EnqueueOptions::with_key(k))).await.unwrap(); }
        assert_eq!(count_where(&pool, "jobs WHERE queue = $1 AND job_type IN ('send_verify_mail', 'send_verify_sms')", &[&QUEUE_CRITICAL]).await, 2);

        exec_sql(&pool, "UPDATE verify_codes SET dispatch_state = 'claimed', dispatch_claim_expires_at = now() - interval '5 seconds' WHERE id::text = $1", &[&mail_vc_id]).await;

        let runner = Arc::new(Runner::new(Arc::clone(&queue), vec![]));
        svc.register_worker_handlers(&runner, &srv.data_dir.to_string_lossy());
        drain_queue_once(&runner, &queue, QUEUE_CRITICAL).await;
        assert_eq!((mail_calls.load(Ordering::SeqCst), sms_calls.load(Ordering::SeqCst)), (1, 1));
        assert_eq!(count_where(&pool, "verify_codes WHERE id::text IN ($1, $2) AND dispatch_state = 'sent' AND dispatch_secret_enc IS NULL", &[&mail_vc_id, &sms_vc_id]).await, 2);

        for (jt, p) in [
            ("send_verify_mail", json!({ "verify_code_id": mail_vc_id, "channel": "mail", "event": "register" })),
            ("send_verify_mail", json!({ "target": "verify_user@example.com", "event": "register", "code": mail_code })),
            ("send_verify_sms", json!({ "verify_code_id": sms_vc_id, "channel": "sms", "event": "login" })),
            ("send_verify_sms", json!({ "target": "+15550001111", "event": "login", "code": sms_code })),
        ] { queue.enqueue(QUEUE_CRITICAL, jt, &p, None).await.unwrap(); }
        drain_queue_once(&runner, &queue, QUEUE_CRITICAL).await;
        assert_eq!((mail_calls.load(Ordering::SeqCst), sms_calls.load(Ordering::SeqCst)), (1, 1));

        let fail_p = json!({ "verify_code_id": mail_vc_id, "target": "leaked_pii@example.com", "code": "987654", "event": "register" });
        let fail_id = queue.enqueue(QUEUE_CRITICAL, "send_verify_mail", &fail_p, Some(&EnqueueOptions { max_attempts: 1, available_at: None, idempotency_key: None })).await.unwrap();
        let claimed = queue.claim_next(QUEUE_CRITICAL).await.unwrap().unwrap();
        assert_eq!(claimed.id, fail_id);
        assert!(queue.fail(&claimed, "provider_rejected").await.unwrap());
        let fj = serde_json::to_string(&svc.admin_queues.list_failed_jobs("", "", 1, 20).await.unwrap().0).unwrap();
        assert!(!fj.contains("leaked_pii@example.com") && !fj.contains("987654") && fj.contains(&mail_vc_id));

        assert_invariants_ok(&pool).await;
        comm_h.abort();
        srv.shutdown().await;
    }).await;
}

/// 6. `photo_scan` send-twice calls external scan API ONCE and inserts ONE `violations_hot` row.
#[tokio::test]
async fn photo_scan_job_send_twice() {
    with_temp_db("idem_scan", |pool, dsn| async move {
        let srv = setup_installed_server(pool.clone(), dsn, None).await;
        let svc = srv.state.services().unwrap();
        let (cipher, queue) = (svc.cipher.as_ref().unwrap(), Arc::new(QueueClient::new(pool.clone())));

        let scan_calls = Arc::new(AtomicUsize::new(0));
        let sc = Arc::clone(&scan_calls);
        let (scan_url, scan_h) = spawn_router(Router::new().route("/classify", post(move || {
            let sc = Arc::clone(&sc);
            async move { sc.fetch_add(1, Ordering::SeqCst); (StatusCode::OK, axum::Json(json!([{ "className": "Porn", "probability": 0.95 }, { "className": "Neutral", "probability": 0.05 }]))) }
        }))).await;

        let scan_id = insert_driver(&pool, cipher, DRIVER_CATEGORY_SCAN, "nsfwjs", "Mock NSFWJS", &json!({
            "endpoint": format!("{scan_url}/classify"), "mode": MODE_ASYNC, "blocked_action": BLOCKED_ACTION_QUARANTINE, "block_threshold": 0.75, "suspect_threshold": 0.45
        }), false).await;

        let mut alice = SessionClient::new(&srv.base_url);
        alice.register_and_login("scan_alice", "scan_alice@example.com", "AlicePass!123").await;
        assert_eq!(alice.upload_png("unbound.png", (10, 200, 10), &[]).await["data"]["scan_status"].as_str(), Some(SCAN_STATUS_PASSED));
        assert_eq!(scan_calls.load(Ordering::SeqCst), 0);

        exec_sql(&pool, "UPDATE groups SET options = jsonb_set(COALESCE(options, '{}'::jsonb), '{scan_driver_ids}', jsonb_build_array($1::text)) WHERE is_default = true", &[&scan_id]).await;
        svc.settings.invalidate("group:*");
        let up = alice.upload_png("sample.png", (200, 10, 10), &[]).await;
        let photo_id = jstr(&up, "/data/id");
        assert_eq!(up["data"]["scan_status"].as_str(), Some(SCAN_STATUS_PENDING));

        let payload = json!({ "photo_id": photo_id, "driver_id": scan_id });
        let _ = queue.enqueue(QUEUE_MEDIA, "photo_scan", &payload, Some(&EnqueueOptions::with_key(format!("photo_scan:{photo_id}")))).await.unwrap();
        assert_eq!(count_where(&pool, "jobs WHERE job_type = 'photo_scan'", &[]).await, 1);

        let runner = Arc::new(Runner::new(Arc::clone(&queue), vec![]));
        svc.register_worker_handlers(&runner, &srv.data_dir.to_string_lossy());
        drain_queue_once(&runner, &queue, QUEUE_MEDIA).await;
        drain_queue_once(&runner, &queue, QUEUE_DEFAULT).await;
        assert_eq!(scan_calls.load(Ordering::SeqCst), 1);

        queue.enqueue(QUEUE_MEDIA, "photo_scan", &payload, None).await.unwrap();
        drain_queue_once(&runner, &queue, QUEUE_MEDIA).await;
        assert_eq!(scan_calls.load(Ordering::SeqCst), 1);

        let pol = ScanPolicy { driver_id: scan_id, provider: "nsfwjs".into(), mode: MODE_ASYNC.into(), suspect_action: "review".into(), blocked_action: BLOCKED_ACTION_QUARANTINE.into(), ..Default::default() };
        let res = ScanResult { verdict: Verdict::Blocked, reason: "dup verdict".into(), confidence: 0.95, raw: None };
        assert_eq!(svc.moderation.apply_verdict(&photo_id, &pol, &res).await.unwrap(), SCAN_STATUS_BLOCKED);
        assert_eq!(count_where(&pool, "violations_hot WHERE photo_id = $1::text::uuid", &[&photo_id]).await, 1);

        assert_invariants_ok(&pool).await;
        scan_h.abort();
        srv.shutdown().await;
    }).await;
}

/// 7. `ai_task` (tags + enhance) send-twice + 409 conflict + crash-retry ledger fencing.
#[tokio::test]
async fn ai_task_tags_and_enhance_send_twice() {
    with_temp_db("idem_ai", |pool, dsn| async move {
        let eng: Arc<dyn MediaProcessor> = Arc::new(MediaEngine::new(MediaEngineConfig::default()));
        let srv = setup_installed_server(pool.clone(), dsn, Some(eng)).await;
        let svc = srv.state.services().unwrap();
        let (ai_svc, cipher) = (svc.ai_tasks.as_ref().unwrap(), svc.cipher.as_ref().unwrap());

        let (vision_calls, enhance_calls) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
        let (vc, ec) = (Arc::clone(&vision_calls), Arc::clone(&enhance_calls));
        let enh_b64 = data_uri(&build_test_png(30, 180, 240), "image/png").split_once(',').unwrap().1.to_string();
        let (ai_url, ai_h) = spawn_router(Router::new()
            .route("/v1/chat/completions", post(move || { let vc = Arc::clone(&vc); async move { vc.fetch_add(1, Ordering::SeqCst); (StatusCode::OK, axum::Json(json!({ "choices": [{ "message": { "content": "[\"sunset\", \"ocean\"]" } }] }))) } }))
            .route("/v1/images/edits", post(move || { let (ec, b64) = (Arc::clone(&ec), enh_b64.clone()); async move { ec.fetch_add(1, Ordering::SeqCst); (StatusCode::OK, axum::Json(json!({ "data": [{ "b64_json": b64 }] }))) } }))).await;

        let ai_id = insert_driver(&pool, cipher, DRIVER_CATEGORY_AI, "openai_compat", "Mock OpenAI", &json!({ "api_url": format!("{ai_url}/v1"), "api_key": "sk-mock-ai", "vision_model": "gpt-4o-mini", "enhance_model": "gpt-image-1" }), true).await;
        let mut alice = SessionClient::new(&srv.base_url);
        alice.register_and_login("ai_alice", "ai_alice@example.com", "AlicePass!123").await;
        let photo_id = jstr(&alice.upload_png("ai_src.png", (40, 80, 120), &[]).await, "/data/id");

        let tb = json!({ "photo_id": photo_id, "driver_id": ai_id });
        let tags_id = jstr(&alice.assert_idempotent_post_and_conflict("/api/v1/user/ai/tags", "ai-tags-k1", &tb, StatusCode::ACCEPTED, Some(("/api/v1/user/ai/description", &tb))).await, "/data/task/id");
        assert_eq!(jstr(&alice.req_json(Method::POST, "/api/v1/user/ai/tags", Some(tb), StatusCode::ACCEPTED).await, "/data/task/id"), tags_id);
        for _ in 0..2 { assert_eq!(ai_svc.process_task(&tags_id, "").await.unwrap().status, AI_TASK_STATUS_COMPLETED); }
        assert_eq!(vision_calls.load(Ordering::SeqCst), 1);

        let eb = json!({ "photo_id": photo_id, "driver_id": ai_id, "prompt": "make brighter" });
        let enh_id = jstr(&alice.assert_idempotent_post_and_conflict("/api/v1/user/ai/enhance", "ai-enh-k1", &eb, StatusCode::ACCEPTED, None).await, "/data/task/id");
        let d1 = ai_svc.process_task(&enh_id, "make brighter").await.unwrap();
        let enh_photo_id = d1.result["enhanced_photo_id"].as_str().unwrap().to_string();
        assert_eq!((d1.status.as_str(), enhance_calls.load(Ordering::SeqCst)), (AI_TASK_STATUS_COMPLETED, 1));

        exec_sql(&pool, "UPDATE ai_tasks_hot SET status = 'failed' WHERE id = $1::text::uuid", &[&enh_id]).await;
        let d2 = ai_svc.process_task(&enh_id, "make brighter").await.unwrap();
        assert_eq!((d2.status.as_str(), d2.result["enhanced_photo_id"].as_str(), enhance_calls.load(Ordering::SeqCst)), (AI_TASK_STATUS_COMPLETED, Some(enh_photo_id.as_str()), 1));
        assert_eq!(count_where(&pool, "photo_routes WHERE is_deleted = false", &[]).await, 2);

        assert_invariants_ok(&pool).await;
        ai_h.abort();
        srv.shutdown().await;
    }).await;
}

/// 8. `photo_rehandle` job send-twice: queue dedup + `job_effect_ledger` + `completed_photos`.
#[tokio::test]
async fn photo_rehandle_job_send_twice() {
    with_temp_db("idem_rehandle", |pool, dsn| async move {
        let eng: Arc<dyn MediaProcessor> = Arc::new(MediaEngine::new(MediaEngineConfig::default()));
        let srv = setup_installed_server(pool.clone(), dsn, Some(eng)).await;
        let svc = srv.state.services().unwrap();
        let (cipher, queue) = (
            svc.cipher.as_ref().unwrap(),
            Arc::new(QueueClient::new(pool.clone())),
        );

        let mut alice = SessionClient::new(&srv.base_url);
        alice
            .register_and_login("reh_alice", "reh_alice@example.com", "AlicePass!123")
            .await;
        let up = alice.upload_png("orig.png", (120, 60, 200), &[]).await;
        let (photo_id, orig_blob) = (jstr(&up, "/data/id"), jstr(&up, "/data/blob_id"));

        let h_id = insert_driver(
            &pool,
            cipher,
            DRIVER_CATEGORY_HANDLE,
            "local",
            "Rehandle WebP",
            &json!({ "target_format": "webp", "quality": 80, "strip_exif": true }),
            true,
        )
        .await;
        let batch = svc
            .rehandle
            .start_batch("", true, std::slice::from_ref(&photo_id), &h_id)
            .await
            .unwrap();
        let payload =
            json!({ "batch_id": batch.batch_id, "photo_id": photo_id, "handle_driver_id": h_id });
        let _ = queue
            .enqueue(
                QUEUE_MEDIA,
                "photo_rehandle",
                &payload,
                Some(&EnqueueOptions::with_key(format!(
                    "rehandle:{}:{photo_id}",
                    batch.batch_id
                ))),
            )
            .await
            .unwrap();
        assert_eq!(
            count_where(&pool, "jobs WHERE job_type = 'photo_rehandle'", &[]).await,
            1
        );

        let runner = Arc::new(Runner::new(Arc::clone(&queue), vec![]));
        svc.register_worker_handlers(&runner, &srv.data_dir.to_string_lossy());
        drain_queue_once(&runner, &queue, QUEUE_MEDIA).await;
        drain_queue_once(&runner, &queue, QUEUE_DEFAULT).await;

        let blob_sql = "SELECT blob_id::text FROM photo_routes WHERE id = $1::text::uuid";
        let blob1: String = scalar(&pool, blob_sql, &[&photo_id]).await;
        assert_ne!(blob1, orig_blob);
        let cnt1 = count_where(&pool, "file_blobs", &[]).await;
        let st1 = svc.rehandle.get_status(&batch.batch_id).await.unwrap();
        assert_eq!((st1.processed, st1.status.as_str()), (1, "completed"));

        queue
            .enqueue(QUEUE_MEDIA, "photo_rehandle", &payload, None)
            .await
            .unwrap();
        drain_queue_once(&runner, &queue, QUEUE_MEDIA).await;
        assert_eq!(
            (
                scalar::<String>(&pool, blob_sql, &[&photo_id]).await,
                count_where(&pool, "file_blobs", &[]).await,
                svc.rehandle
                    .get_status(&batch.batch_id)
                    .await
                    .unwrap()
                    .processed
            ),
            (blob1, cnt1, 1)
        );
        assert_invariants_ok(&pool).await;
        srv.shutdown().await;
    })
    .await;
}

/// 9. `admin_export` & `photo_export` send-twice + active reuse + 409 conflict.
#[tokio::test]
async fn admin_export_and_photo_export_send_twice() {
    with_temp_db("idem_exports", |pool, dsn| async move {
        let srv = setup_installed_server(pool.clone(), dsn, None).await;
        let svc = srv.state.services().unwrap();
        let photo_exp = svc.photo_exporter.as_ref().unwrap();

        let (mut admin, mut user) = (
            SessionClient::new(&srv.base_url),
            SessionClient::new(&srv.base_url),
        );
        admin.login("admin", "AdminPassword!123").await;
        user.register_and_login("exp_user", "exp_user@example.com", "UserPass!123")
            .await;
        user.upload_png("exp.png", (50, 90, 130), &[]).await;
        let target_uid: String = scalar(
            &pool,
            "SELECT id::text FROM users WHERE username = 'exp_user'",
            &[],
        )
        .await;

        let (ae_b, ae_c) = (
            json!({ "resource_type": "users", "format": "csv" }),
            json!({ "resource_type": "users", "format": "xlsx" }),
        );
        let ae_id = jstr(
            &admin
                .assert_idempotent_post_and_conflict(
                    "/api/v1/admin/exports",
                    "adm-exp-k1",
                    &ae_b,
                    StatusCode::CREATED,
                    Some(("/api/v1/admin/exports", &ae_c)),
                )
                .await,
            "/data/id",
        );
        assert_eq!(
            jstr(
                &admin.post_created("/api/v1/admin/exports", ae_b).await,
                "/data/id"
            ),
            ae_id
        );
        assert_eq!(
            count_where(&pool, "jobs WHERE job_type = 'admin_export'", &[]).await,
            1
        );

        svc.admin_exporter.run_export(&ae_id).await.unwrap();
        let path: String = scalar(
            &pool,
            "SELECT file_path FROM admin_exports_hot WHERE id = $1::text::uuid",
            &[&ae_id],
        )
        .await;
        let csv1 = std::fs::read(&path).unwrap();
        SessionClient::new(&srv.base_url)
            .register_and_login("late_user", "late_user@example.com", "UserPass!123")
            .await;
        svc.admin_exporter.run_export(&ae_id).await.unwrap();
        let csv2 = std::fs::read(&path).unwrap();
        assert!(csv1 == csv2 && !String::from_utf8_lossy(&csv2).contains("late_user"));

        let pe_b = json!({ "target_user_id": target_uid });
        let pe_id = jstr(
            &admin
                .assert_idempotent_post_and_conflict(
                    "/api/v1/admin/photo-exports",
                    "pho-exp-k1",
                    &pe_b,
                    StatusCode::CREATED,
                    None,
                )
                .await,
            "/data/id",
        );
        assert_eq!(
            jstr(
                &admin
                    .post_created("/api/v1/admin/photo-exports", pe_b)
                    .await,
                "/data/id"
            ),
            pe_id
        );
        assert_eq!(
            count_where(&pool, "jobs WHERE job_type = 'photo_export'", &[]).await,
            1
        );

        photo_exp.run_export(&pe_id).await.unwrap();
        let pe1 = photo_exp.get_export(&pe_id).await.unwrap();
        assert_eq!(
            (pe1.status.as_str(), pe1.processed_photos),
            (PHOTO_EXPORT_STATUS_COMPLETED, 1)
        );
        let zip1 = std::fs::read(&pe1.archive_object_key).unwrap();
        photo_exp.run_export(&pe_id).await.unwrap();
        let pe2 = photo_exp.get_export(&pe_id).await.unwrap();
        assert_eq!(
            (
                pe2.processed_photos,
                std::fs::read(&pe2.archive_object_key).unwrap()
            ),
            (1, zip1)
        );

        assert_invariants_ok(&pool).await;
        srv.shutdown().await;
    })
    .await;
}

/// 10. All Cron & Maintenance Jobs sent/run TWICE.
#[tokio::test]
async fn cron_and_maintenance_jobs_send_twice() {
    with_temp_db("idem_cron", |pool, dsn| async move {
        let srv = setup_installed_server(pool.clone(), dsn, None).await;
        let svc = srv.state.services().unwrap();
        let (orders, queue) = (svc.orders.as_ref().unwrap(), Arc::new(QueueClient::new(pool.clone())));

        for _ in 0..2 {
            for jt in ["cleanup_expired_subscriptions", "cleanup_expired_photos", "cleanup_expired_admin_exports", "expire_pending_orders", "cleanup_orphan_temp_files", "scan_orphan_blobs"] {
                let _ = queue.enqueue(QUEUE_DEFAULT, jt, &json!({}), Some(&EnqueueOptions::with_key(format!("cron:{jt}")))).await.unwrap();
            }
        }
        assert_eq!(count_where(&pool, "jobs WHERE idempotency_key LIKE 'cron:%'", &[]).await, 6);
        exec_sql(&pool, "DELETE FROM jobs WHERE idempotency_key LIKE 'cron:%'", &[]).await;

        let mut alice = SessionClient::new(&srv.base_url);
        alice.register_and_login("cron_alice", "cron_alice@example.com", "AlicePass!123").await;
        let alice_id: String = scalar(&pool, "SELECT id::text FROM users WHERE username = 'cron_alice'", &[]).await;

        let up1 = alice.upload_png("orphan.png", (11, 22, 33), &[]).await;
        let (orph_pid, orph_bid) = (jstr(&up1, "/data/id"), jstr(&up1, "/data/blob_id"));
        svc.photos.delete_photos(&[orph_pid], &alice_id, false).await.unwrap();
        for _ in 0..2 { let _ = svc.orphans.scan_and_enqueue_orphans(100).await.unwrap(); }
        assert_eq!(count_where(&pool, "jobs WHERE job_type = 'delete_orphan_blob'", &[]).await, 1);
        for _ in 0..2 { svc.orphans.delete_orphan_blob(&orph_bid).await.unwrap(); }
        assert_eq!(count_where(&pool, "file_blobs WHERE id = $1::text::uuid", &[&orph_bid]).await, 0);
        exec_sql(&pool, "DELETE FROM jobs WHERE job_type = 'delete_orphan_blob'", &[]).await;

        let plan = capacity_plan(&svc, "Expire Plan", 1, &[("Monthly", 30, 500, "CNY")]).await;
        let cpn = fixed_coupon(&svc, "EXPC1", 100, 5).await;
        let pending = orders.create_order(&alice_id, &plan.id, &plan.prices[0].id, "EXPC1").await.unwrap();
        exec_sql(&pool, "UPDATE orders_hot SET expires_at = now() - interval '5 minutes' WHERE id = $1::text::uuid", &[&pending.id]).await;
        assert_eq!((orders.expire_pending_orders().await.unwrap(), orders.expire_pending_orders().await.unwrap()), (1, 0));
        assert_eq!(scalar::<String>(&pool, "SELECT status FROM orders_hot WHERE id = $1::text::uuid", &[&pending.id]).await, ORDER_STATUS_EXPIRED);
        assert_eq!(scalar::<i32>(&pool, "SELECT used_count FROM coupons WHERE id = $1::text::uuid", &[&cpn.id]).await, 0);

        let exp_pid = jstr(&alice.upload_png("expiring.png", (44, 55, 66), &[]).await, "/data/id");
        exec_sql(&pool, "UPDATE photo_routes SET expires_at = now() - interval '1 minute' WHERE id = $1::text::uuid", &[&exp_pid]).await;
        assert_eq!((svc.photos.cleanup_expired_photos(100).await.unwrap(), svc.photos.cleanup_expired_photos(100).await.unwrap()), (1, 0));

        let g_opts = json!({ "max_file_size_bytes": 10_485_760_i64, "allowed_extensions": ["png", "jpg", "webp"], "delete_photos_on_expiry": true, "expiry_retention_hours": 1 });
        let exp_gid: String = scalar(&pool, "INSERT INTO groups (name, intro, options, is_default, is_guest) VALUES ('Temp VIP', 'expires', $1, false, false) RETURNING id::text", &[&g_opts]).await;
        let sid: String = scalar(&pool, "SELECT id::text FROM storages LIMIT 1", &[]).await;
        exec_sql(&pool, "INSERT INTO group_storages (group_id, storage_id) VALUES ($1::text::uuid, $2::text::uuid)", &[&exp_gid, &sid]).await;
        exec_sql(&pool, "INSERT INTO user_groups (user_id, group_id, started_at, expired_at) VALUES ($1::text::uuid, $2::text::uuid, now() - interval '10 hours', now() - interval '2 hours')", &[&alice_id, &exp_gid]).await;
        let sub_pid = jstr(&alice.upload_png("sub_exp.png", (77, 88, 99), &[]).await, "/data/id");
        exec_sql(&pool, "UPDATE photo_routes SET group_id = $2::text::uuid WHERE id = $1::text::uuid", &[&sub_pid, &exp_gid]).await;
        assert_eq!((svc.subscription_cleanup.run_once(Some(Utc::now())).await.unwrap().photos_deleted, svc.subscription_cleanup.run_once(Some(Utc::now())).await.unwrap().photos_deleted), (1, 0));

        let admin_id: String = scalar(&pool, "SELECT id::text FROM users WHERE username = 'admin'", &[]).await;
        let aexp = svc.admin_exporter.create_export(&admin_id, "users", "csv").await.unwrap();
        svc.admin_exporter.run_export(&aexp.id).await.unwrap();
        exec_sql(&pool, "UPDATE admin_exports_hot SET expires_at = now() - interval '1 hour' WHERE id = $1::text::uuid", &[&aexp.id]).await;
        assert_eq!((svc.admin_exporter.expire_old_exports().await.unwrap(), svc.admin_exporter.expire_old_exports().await.unwrap()), (1, 0));

        assert_invariants_ok(&pool).await;
        srv.shutdown().await;
    }).await;
}

/// 11. Per-group ordered multi-driver scan chain, `omi_rust` schema, and `rehandle_driver_ids` binding.
#[tokio::test]
async fn per_group_ordered_scan_chain_and_rehandle_driver_binding() {
    with_temp_db("group_scan_rehandle", |pool, dsn| async move {
        let eng: Arc<dyn MediaProcessor> = Arc::new(MediaEngine::new(MediaEngineConfig::default()));
        let srv = setup_installed_server(pool.clone(), dsn, Some(eng)).await;

        let call_log: Arc<Mutex<Vec<&'static str>>> = Arc::new(Mutex::new(Vec::new()));
        let mk_route = |tag: &'static str, cls: &'static str, prob: f64| {
            let log = Arc::clone(&call_log);
            post(move || {
                let log = Arc::clone(&log);
                async move { log.lock().await.push(tag); (StatusCode::OK, axum::Json(json!([{ "className": cls, "probability": prob }]))) }
            })
        };
        let (scan_url, scan_h) = spawn_router(Router::new()
            .route("/pass", mk_route("pass", "Neutral", 0.99))
            .route("/block", mk_route("block", "Porn", 0.96))
            .route("/suspect", mk_route("suspect", "Sexy", 0.62))).await;

        let (mut admin, mut alice) = (SessionClient::new(&srv.base_url), SessionClient::new(&srv.base_url));
        admin.login("admin", "AdminPassword!123").await;
        alice.register_and_login("chain_alice", "chain_alice@example.com", "AlicePass!123").await;

        let schemas = admin.get_json("/api/v1/admin/schemas/drivers").await;
        let handle_fields = schemas["data"]["handle"].as_array().unwrap().iter().find(|p| p["provider"] == "omi_rust").unwrap()["fields"].as_array().unwrap();
        assert!(handle_fields.iter().all(|f| f["key"] != "thumbnail_max_dim"));

        let mut scan_ids = Vec::new();
        for (name, path) in [("Scan Pass", "/pass"), ("Scan Block", "/block"), ("Scan Suspect", "/suspect")] {
            let d = admin.post_created("/api/v1/admin/drivers", json!({
                "category": DRIVER_CATEGORY_SCAN, "provider": "nsfwjs", "name": name, "is_enabled": true, "is_default": true,
                "options": { "endpoint": format!("{scan_url}{path}"), "mode": MODE_SYNC, "blocked_action": BLOCKED_ACTION_QUARANTINE, "block_threshold": 0.75, "suspect_threshold": 0.45 }
            })).await;
            assert_eq!(d["data"]["is_default"].as_bool(), Some(false));
            scan_ids.push(jstr(&d, "/data/id"));
        }
        let (id_pass, id_block, id_suspect) = (&scan_ids[0], &scan_ids[1], &scan_ids[2]);

        let def_group = admin.get_json("/api/v1/admin/groups").await["data"].as_array().unwrap().iter().find(|g| g["is_default"] == true).unwrap().clone();
        let def_gid = def_group["id"].as_str().unwrap().to_string();
        let storage_ids: Vec<String> = def_group["storage_ids"].as_array().unwrap().iter().filter_map(|v| v.as_str().map(str::to_string)).collect();

        assert_eq!(alice.upload_png("g0.png", (10, 20, 30), &[]).await["data"]["scan_status"].as_str(), Some(SCAN_STATUS_PASSED));
        assert!(call_log.lock().await.is_empty());

        let set_group = |sids: Vec<String>, allow_reh: bool, rids: Vec<String>| {
            let (admin_r, dg, gid, st_ids) = (&admin, &def_group, &def_gid, &storage_ids);
            async move {
                let mut opts = dg["options"].clone();
                (opts["scan_driver_ids"], opts["allow_rehandle"], opts["rehandle_driver_ids"]) = (json!(sids), json!(allow_reh), json!(rids));
                admin_r.put_ok(&format!("/api/v1/admin/groups/{gid}"), json!({ "name": dg["name"], "intro": dg["intro"], "is_default": true, "is_guest": false, "storage_ids": st_ids, "options": opts })).await;
            }
        };

        for (fname, rgb, chain, want_status, want_calls, want_drv) in [
            ("g1.png", (20, 30, 40), vec![id_pass.clone(), id_block.clone()], SCAN_STATUS_BLOCKED, vec!["pass", "block"], Some(id_block.as_str())),
            ("g2.png", (30, 40, 50), vec![id_block.clone(), id_pass.clone()], SCAN_STATUS_BLOCKED, vec!["block"], None),
            ("g3.png", (40, 50, 60), vec![id_suspect.clone(), id_pass.clone()], SCAN_STATUS_SUSPECT, vec!["suspect", "pass"], Some(id_suspect.as_str())),
            ("g4.png", (50, 60, 70), vec![id_suspect.clone(), id_block.clone()], SCAN_STATUS_BLOCKED, vec!["suspect", "block"], Some(id_block.as_str())),
        ] {
            call_log.lock().await.clear();
            set_group(chain, false, vec![]).await;
            let u = alice.upload_png(fname, rgb, &[]).await;
            assert_eq!((u["data"]["scan_status"].as_str(), call_log.lock().await.clone()), (Some(want_status), want_calls));
            if let Some(exp_drv) = want_drv {
                let got: String = scalar(&pool, "SELECT driver_id::text FROM violations_hot WHERE photo_id = $1::text::uuid", &[&jstr(&u, "/data/id")]).await;
                assert_eq!(got, exp_drv);
            }
        }

        let h1 = jstr(&admin.post_created("/api/v1/admin/drivers", json!({ "category": DRIVER_CATEGORY_HANDLE, "provider": "omi_rust", "name": "WebP Light", "is_enabled": true, "is_default": false, "options": { "convert_format": "webp", "quality": 82 } })).await, "/data/id");
        let h2 = jstr(&admin.post_created("/api/v1/admin/drivers", json!({ "category": DRIVER_CATEGORY_HANDLE, "provider": "omi_rust", "name": "JPEG Heavy", "is_enabled": true, "is_default": false, "options": { "convert_format": "jpeg", "quality": 70 } })).await, "/data/id");

        set_group(vec![], true, vec![h1.clone()]).await;
        let avail_ids: Vec<String> = alice.get_json("/api/v1/user/handle-drivers").await["data"].as_array().unwrap().iter().filter_map(|d| d["id"].as_str().map(str::to_string)).collect();
        assert_eq!(avail_ids, vec![h1.clone()]);

        let target_pid = jstr(&alice.upload_png("rehandle_me.png", (80, 90, 100), &[]).await, "/data/id");
        alice.req_json(Method::POST, "/api/v1/user/photos/rehandle", Some(json!({ "photo_ids": [&target_pid], "driver_id": &h2 })), StatusCode::FORBIDDEN).await;
        for did in ["", h1.as_str()] {
            alice.req_json(Method::POST, "/api/v1/user/photos/rehandle", Some(json!({ "photo_ids": [&target_pid], "driver_id": did })), StatusCode::ACCEPTED).await;
        }

        assert_invariants_ok(&pool).await;
        scan_h.abort();
        srv.shutdown().await;
    }).await;
}

/// 12. M03 (shared `Idempotency-Key` across precheck + upload) and H03 (honest logout revocation).
#[tokio::test]
async fn audit_m03_upload_precheck_idempotency_and_h03_logout_revocation() {
    with_temp_db("audit_m03_h03", |pool, dsn| async move {
        let eng: Arc<dyn MediaProcessor> = Arc::new(MediaEngine::new(MediaEngineConfig::default()));
        let srv = setup_installed_server(pool.clone(), dsn, Some(eng)).await;

        let mut alice = SessionClient::new(&srv.base_url);
        alice
            .register_and_login("m03_alice", "m03_alice@example.com", "AlicePass!123")
            .await;
        let alice_uid: String = scalar(
            &pool,
            "SELECT id::text FROM users WHERE username = 'm03_alice'",
            &[],
        )
        .await;

        let raw_png = build_test_png(33, 66, 99);
        let sha = omi_core::crypto::sha256_hex(&raw_png);
        let p0 = alice.upload_png("seed.png", (33, 66, 99), &[]).await;
        let p0_sz = p0["data"]["size_bytes"].as_i64().unwrap();
        let used_after_seed: i64 = scalar(
            &pool,
            "SELECT used_capacity FROM users WHERE id = $1::text::uuid",
            &[&alice_uid],
        )
        .await;
        assert_eq!(used_after_seed, p0_sz);

        // M03: 1) precheck hits and commits attach_existing with Idempotency-Key.
        let pre_body = json!({
            "sha256": sha,
            "size_bytes": raw_png.len() as i64,
            "original_name": "dup.png",
            "visibility": "public"
        });
        let r1 = alice
            .post_idempotent("/api/v1/upload/precheck", "idem-m03-op-1", &pre_body)
            .await;
        assert_eq!(r1.status(), StatusCode::OK);
        let pre1: Value = r1.json().await.unwrap();
        assert_eq!(pre1["data"]["hit"].as_bool(), Some(true));
        let hit_id = jstr(&pre1, "/data/photo/id");

        // 2) Simulate lost precheck response: retry precheck AND fallback multipart upload with SAME Idempotency-Key.
        let r2 = alice
            .post_idempotent("/api/v1/upload/precheck", "idem-m03-op-1", &pre_body)
            .await;
        assert_eq!(r2.status(), StatusCode::OK);
        let pre2: Value = r2.json().await.unwrap();
        assert_eq!(jstr(&pre2, "/data/photo/id"), hit_id);

        let up_fallback = alice
            .upload_png_idempotent(
                "dup.png",
                (33, 66, 99),
                &[("visibility", "public")],
                "idem-m03-op-1",
            )
            .await;
        assert_eq!(
            jstr(&up_fallback, "/data/id"),
            hit_id,
            "M03: fallback upload with same Idempotency-Key must replay precheck hit"
        );

        let route_cnt = count_where(
            &pool,
            "photo_routes WHERE user_id = $1::text::uuid AND is_deleted = false",
            &[&alice_uid],
        )
        .await;
        let used_after_m03: i64 = scalar(
            &pool,
            "SELECT used_capacity FROM users WHERE id = $1::text::uuid",
            &[&alice_uid],
        )
        .await;
        assert_eq!(
            route_cnt, 2,
            "M03: must create only 1 additional photo record"
        );
        assert_eq!(
            used_after_m03,
            p0_sz * 2,
            "M03: must debit user quota only once for the operation"
        );

        // H03: unauthenticated all_devices logout must fail 401 (never falsely report success).
        let mut anon = SessionClient::new(&srv.base_url);
        anon.fetch_csrf().await;
        anon.req_json(
            Method::POST,
            "/api/v1/logout",
            Some(json!({ "all_devices": true })),
            StatusCode::UNAUTHORIZED,
        )
        .await;

        // Authenticated all_devices logout succeeds and revokes session immediately.
        alice
            .req_json(
                Method::POST,
                "/api/v1/logout",
                Some(json!({ "all_devices": true })),
                StatusCode::OK,
            )
            .await;
        alice
            .req_json(
                Method::GET,
                "/api/v1/user/profile",
                None,
                StatusCode::UNAUTHORIZED,
            )
            .await;

        assert_invariants_ok(&pool).await;
        srv.shutdown().await;
    })
    .await;
}

/// 13. `PAY-04` / `F-04`: PayPal ambiguous capture error marks `capture_uncertain`, blocks cancel/expire,
/// sends `PayPal-Request-Id`, enforces monotonic `capture_state` trigger, handles `ORDER_ALREADY_CAPTURED`,
/// and skips re-calling gateway when `capture_state = 'captured'`.
#[tokio::test]
async fn idem_biz_01_pay04_paypal_capture_uncertain_monotonic_and_already_captured() {
    with_temp_db("idem_pay04", |pool, dsn| async move {
        let srv = setup_installed_server(pool.clone(), dsn, None).await;
        let svc = srv.state.services().unwrap();
        let (orders, cipher) = (svc.orders.as_ref().unwrap(), svc.cipher.as_ref().unwrap());

        let mode = Arc::new(AtomicUsize::new(0)); // 0=500, 1=422 ORDER_ALREADY_CAPTURED
        let cap_calls = Arc::new(AtomicUsize::new(0));
        let req_ids: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let ord_seq = Arc::new(AtomicUsize::new(0));
        let (m_c, cc, rids, oseq) = (
            Arc::clone(&mode),
            Arc::clone(&cap_calls),
            Arc::clone(&req_ids),
            Arc::clone(&ord_seq),
        );
        let mock_pp = Router::new()
            .route(
                "/v1/oauth2/token",
                post(|| async { (StatusCode::OK, axum::Json(json!({ "access_token": "tok" }))) }),
            )
            .route(
                "/v2/checkout/orders",
                post(move || {
                    let oseq = Arc::clone(&oseq);
                    async move {
                        let n = oseq.fetch_add(1, Ordering::SeqCst) + 1;
                        let id = format!("PP-P04-{n}");
                        (
                            StatusCode::OK,
                            axum::Json(json!({
                                "id": id,
                                "links": [{ "rel": "approve", "href": format!("https://paypal.test/approve/{id}") }]
                            })),
                        )
                    }
                }),
            )
            .route(
                "/v2/checkout/orders/{id}/capture",
                post(move |Path(_id): Path<String>, hdrs: HeaderMap| {
                    let (m, cc, rids) = (Arc::clone(&m_c), Arc::clone(&cc), Arc::clone(&rids));
                    async move {
                        cc.fetch_add(1, Ordering::SeqCst);
                        if let Some(v) = hdrs.get("paypal-request-id").and_then(|v| v.to_str().ok())
                        {
                            rids.lock().await.push(v.to_string());
                        }
                        if m.load(Ordering::SeqCst) == 0 {
                            (
                                StatusCode::INTERNAL_SERVER_ERROR,
                                axum::Json(json!({ "name": "INTERNAL_SERVER_ERROR" })),
                            )
                        } else {
                            (
                                StatusCode::UNPROCESSABLE_ENTITY,
                                axum::Json(json!({
                                    "name": "UNPROCESSABLE_ENTITY",
                                    "details": [{ "issue": "ORDER_ALREADY_CAPTURED" }]
                                })),
                            )
                        }
                    }
                }),
            );
        let (pp_url, pp_h) = spawn_router(mock_pp).await;
        let pp_id = insert_driver(
            &pool,
            cipher,
            DRIVER_CATEGORY_PAYMENT,
            "paypal_v2",
            "PP PAY04",
            &json!({ "api_url": pp_url, "client_id": "cid", "client_secret": "csec", "webhook_id": "WH1", "currency": "USD" }),
            true,
        )
        .await;
        let plan = capacity_plan(&svc, "PP04", 2, &[("Monthly", 30, 1000, "USD")]).await;
        let mut buyer = SessionClient::new(&srv.base_url);
        buyer
            .register_and_login("p04_buyer", "p04_buyer@example.com", "BuyerPass!123")
            .await;
        let uid: String = scalar(
            &pool,
            "SELECT id::text FROM users WHERE username = 'p04_buyer'",
            &[],
        )
        .await;

        let (oid1, tno1, pno1) = create_order_and_pay(&buyer, &plan, &pp_id).await;
        let q1 = BTreeMap::from([
            ("trade_no".into(), tno1.clone()),
            ("payment_no".into(), pno1.clone()),
            ("token".into(), "PP-P04-1".into()),
        ]);
        assert!(orders.handle_payment_return(&pp_id, &q1, &srv.base_url).await.is_err());
        assert_eq!(req_ids.lock().await.as_slice(), &["cap-PP-P04-1"]);

        let cs1: String = scalar(
            &pool,
            "SELECT capture_state FROM order_payments_hot WHERE payment_no = $1",
            &[&pno1],
        )
        .await;
        assert_eq!(cs1, "capture_uncertain");
        assert_eq!(
            orders.cancel_order(&uid, &tno1, false).await.unwrap_err().status,
            409
        );
        exec_sql(
            &pool,
            "UPDATE orders_hot SET expires_at = now() - interval '5 minutes' WHERE id = $1::text::uuid",
            &[&oid1],
        )
        .await;
        assert_eq!(orders.expire_pending_orders().await.unwrap(), 0);
        // Retry while `capture_uncertain` must NOT re-call gw.capture blindly.
        let before = cap_calls.load(Ordering::SeqCst);
        assert_eq!(
            orders.handle_payment_return(&pp_id, &q1, &srv.base_url).await.unwrap_err().status,
            409
        );
        assert_eq!(cap_calls.load(Ordering::SeqCst), before);

        // 0015 monotonic trigger: reject capture_uncertain -> capturing and -> NULL.
        assert!(
            pool.q_exec(
                "UPDATE order_payments_hot SET capture_state = 'capturing' WHERE payment_no = $1",
                &[&pno1],
            )
            .await
            .is_err()
        );
        assert!(
            pool.q_exec(
                "UPDATE order_payments_hot SET capture_state = NULL WHERE payment_no = $1",
                &[&pno1],
            )
            .await
            .is_err()
        );

        // Reconcile uncertain capture enqueues 1 deduplicated reconciliation row.
        exec_sql(
            &pool,
            "UPDATE order_payments_hot SET raw_callback = jsonb_set(COALESCE(raw_callback, '{}'::jsonb), '{capture_started_at}', to_jsonb((now() - interval '10 minutes')::text)) WHERE payment_no = $1",
            &[&pno1],
        )
        .await;
        let _ = orders.reconcile_uncertain_captures(60).await.unwrap();
        let _ = orders.reconcile_uncertain_captures(60).await.unwrap();
        assert_eq!(
            count_where(
                &pool,
                "payment_reconciliation_queue WHERE payment_no = $1 AND reason = 'capture_uncertain_timeout'",
                &[&pno1],
            )
            .await,
            1
        );

        // Transition to 'captured' -> monotonic trigger forbids regression; return settles without calling gw.capture.
        exec_sql(
            &pool,
            "UPDATE order_payments_hot SET capture_state = 'captured', raw_callback = jsonb_set(COALESCE(raw_callback, '{}'::jsonb), '{captured_cents}', '1000'::jsonb) WHERE payment_no = $1",
            &[&pno1],
        )
        .await;
        assert!(
            pool.q_exec(
                "UPDATE order_payments_hot SET capture_state = 'capture_failed' WHERE payment_no = $1",
                &[&pno1],
            )
            .await
            .is_err()
        );
        let calls_pre_settle = cap_calls.load(Ordering::SeqCst);
        let ret_ok = orders.handle_payment_return(&pp_id, &q1, &srv.base_url).await.unwrap();
        assert_eq!(ret_ok.order_status, ORDER_STATUS_PAID);
        assert_eq!(cap_calls.load(Ordering::SeqCst), calls_pre_settle);

        // ORDER_ALREADY_CAPTURED (422) -> transitions to capture_uncertain + enqueues reconciliation.
        mode.store(1, Ordering::SeqCst);
        let (oid2, tno2, pno2) = create_order_and_pay(&buyer, &plan, &pp_id).await;
        let q2 = BTreeMap::from([
            ("trade_no".into(), tno2),
            ("payment_no".into(), pno2.clone()),
            ("token".into(), "PP-P04-2".into()),
        ]);
        assert_eq!(
            orders.handle_payment_return(&pp_id, &q2, &srv.base_url).await.unwrap_err().status,
            409
        );
        let cs2: String = scalar(
            &pool,
            "SELECT capture_state FROM order_payments_hot WHERE payment_no = $1",
            &[&pno2],
        )
        .await;
        assert_eq!(cs2, "capture_uncertain");
        assert_eq!(
            count_where(
                &pool,
                "payment_reconciliation_queue WHERE order_id = $1::text::uuid AND reason = 'order_already_captured'",
                &[&oid2],
            )
            .await,
            1
        );

        assert_invariants_ok(&pool).await;
        pp_h.abort();
        srv.shutdown().await;
    })
    .await;
}

/// 14. `PAY-05` (`VERIFY_STATUS_IGNORED`) & `F-03` (late `V_PEND`): neither overwrites
/// `capture_state`, `gateway_trade_no`, or `raw_callback` on `succeeded` or active-capture rows.
#[tokio::test]
async fn idem_biz_02_pay05_ignored_and_f03_late_vpend_preserve_callback() {
    with_temp_db("idem_pay05", |pool, dsn| async move {
        let srv = setup_installed_server(pool.clone(), dsn, None).await;
        let svc = srv.state.services().unwrap();
        let cipher = svc.cipher.as_ref().unwrap();
        let (stripe_url, stripe_h) = spawn_mock_stripe(None).await;
        let stripe_id = insert_driver(
            &pool,
            cipher,
            DRIVER_CATEGORY_PAYMENT,
            "stripe",
            "Stripe P05",
            &json!({ "api_url": stripe_url, "secret_key": "sk_1", "webhook_secret": "whsec_p05", "currency": "USD" }),
            true,
        )
        .await;
        let plan = capacity_plan(&svc, "P05", 1, &[("Monthly", 30, 500, "USD")]).await;
        let mut buyer = SessionClient::new(&srv.base_url);
        buyer
            .register_and_login("p05_buyer", "p05_buyer@example.com", "BuyerPass!123")
            .await;

        let (_oid1, _tno1, pno1) = create_order_and_pay(&buyer, &plan, &stripe_id).await;
        let raw = plain_client();
        let paid_body = json!({
            "id": "evt_p05_paid",
            "type": "checkout.session.completed",
            "data": { "object": { "id": "cs_orig_1", "payment_status": "paid", "amount_total": 500, "currency": "usd", "metadata": { "payment_no": pno1 } } }
        })
        .to_string();
        let (sig, b) = sign_stripe_webhook("whsec_p05", &paid_body);
        assert_eq!(
            raw.post(format!("{}/api/v1/payments/notify/{stripe_id}", srv.base_url))
                .header("Content-Type", "application/json")
                .header("Stripe-Signature", &sig)
                .body(b)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::OK
        );

        let gw_before: String = scalar(
            &pool,
            "SELECT gateway_trade_no FROM order_payments_hot WHERE payment_no = $1",
            &[&pno1],
        )
        .await;
        let raw_before: Value = scalar(
            &pool,
            "SELECT raw_callback FROM order_payments_hot WHERE payment_no = $1",
            &[&pno1],
        )
        .await;

        // Send unmapped (ignored) events sequentially and concurrently -> 200, zero mutation.
        let ign = json!({
            "id": "evt_p05_ign",
            "type": "charge.updated",
            "data": { "object": { "id": "ch_evil", "amount": 500, "currency": "usd", "metadata": { "payment_no": pno1 }, "capture_state": "capture_failed" } }
        })
        .to_string();
        let (isig, ib) = sign_stripe_webhook("whsec_p05", &ign);
        let url = format!("{}/api/v1/payments/notify/{stripe_id}", srv.base_url);
        let (r1, r2) = tokio::join!(
            raw.post(&url).header("Content-Type", "application/json").header("Stripe-Signature", &isig).body(ib.clone()).send(),
            raw.post(&url).header("Content-Type", "application/json").header("Stripe-Signature", &isig).body(ib.clone()).send(),
        );
        assert_eq!((r1.unwrap().status(), r2.unwrap().status()), (StatusCode::OK, StatusCode::OK));
        let gw_after: String = scalar(
            &pool,
            "SELECT gateway_trade_no FROM order_payments_hot WHERE payment_no = $1",
            &[&pno1],
        )
        .await;
        let raw_after: Value = scalar(
            &pool,
            "SELECT raw_callback FROM order_payments_hot WHERE payment_no = $1",
            &[&pno1],
        )
        .await;
        assert_eq!((gw_after, raw_after), (gw_before, raw_before));

        // F-03: Active capture row ('capturing') receiving delayed V_PEND preserves capture_state & marker.
        let (_oid2, _tno2, pno2) = create_order_and_pay(&buyer, &plan, &stripe_id).await;
        exec_sql(
            &pool,
            "UPDATE order_payments_hot SET capture_state = 'capturing', gateway_trade_no = 'cs_keep_2', \
             raw_callback = '{\"marker\":\"keep\",\"capture_state\":\"capturing\"}'::jsonb WHERE payment_no = $1",
            &[&pno2],
        )
        .await;
        let pend = json!({
            "id": "evt_p05_pend",
            "type": "payment_intent.processing",
            "data": { "object": { "id": "pi_late_overwrite", "amount": 500, "currency": "usd", "metadata": { "payment_no": pno2 }, "capture_state": "capture_failed" } }
        })
        .to_string();
        let (psig, pb) = sign_stripe_webhook("whsec_p05", &pend);
        assert_eq!(
            raw.post(&url)
                .header("Content-Type", "application/json")
                .header("Stripe-Signature", &psig)
                .body(pb)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::OK
        );
        let (cs2, gw2, cb2): (String, String, Value) = pool
            .q_one(
                "SELECT capture_state, gateway_trade_no, raw_callback FROM order_payments_hot WHERE payment_no = $1",
                &[&pno2],
            )
            .await
            .map(|r| (r.get(0), r.get(1), r.get(2)))
            .unwrap();
        assert_eq!((cs2.as_str(), gw2.as_str()), ("capturing", "cs_keep_2"));
        assert_eq!(cb2.get("marker").and_then(Value::as_str), Some("keep"));

        assert_invariants_ok(&pool).await;
        stripe_h.abort();
        srv.shutdown().await;
    })
    .await;
}

/// 15. `PAY-02` & `IDEM-01`: `Idempotency-Key` required/validated on `/orders` and `/pay`,
/// ambiguous `initiate` keeps `initiating` & reuses deterministic `payment_no`, and switching
/// `driver_id` closes the prior `initiated` attempt.
#[tokio::test]
async fn idem_biz_03_pay02_initiating_fence_reuse_and_driver_switch() {
    with_temp_db("idem_pay02", |pool, dsn| async move {
        let srv = setup_installed_server(pool.clone(), dsn, None).await;
        let svc = srv.state.services().unwrap();
        let (orders, cipher) = (svc.orders.as_ref().unwrap(), svc.cipher.as_ref().unwrap());

        let fail_once = Arc::new(AtomicBool::new(true));
        let fc = Arc::clone(&fail_once);
        let mock_stripe = Router::new().route(
            "/v1/checkout/sessions",
            post(move || {
                let fc = Arc::clone(&fc);
                async move {
                    if fc.swap(false, Ordering::SeqCst) {
                        (StatusCode::INTERNAL_SERVER_ERROR, axum::Json(json!({ "error": "boom" })))
                    } else {
                        (StatusCode::OK, axum::Json(json!({ "id": "cs_p02_1", "url": "https://checkout.stripe.test/cs_p02_1" })))
                    }
                }
            }),
        );
        let (stripe_url, stripe_h) = spawn_router(mock_stripe).await;
        let stripe_id = insert_driver(&pool, cipher, DRIVER_CATEGORY_PAYMENT, "stripe", "S P02", &json!({ "api_url": stripe_url, "secret_key": "sk_1", "webhook_secret": "wh_1", "currency": "USD" }), true).await;
        let epay_id = insert_driver(&pool, cipher, DRIVER_CATEGORY_PAYMENT, "epay", "E P02", &json!({ "api_url": "https://epay.test", "pid": "1", "key": "k", "currency": "USD" }), false).await;

        let plan = capacity_plan(&svc, "P02", 2, &[("Monthly", 30, 800, "USD")]).await;
        let mut buyer = SessionClient::new(&srv.base_url);
        buyer.register_and_login("p02_buyer", "p02_buyer@example.com", "BuyerPass!123").await;
        let uid: String = scalar(&pool, "SELECT id::text FROM users WHERE username = 'p02_buyer'", &[]).await;

        // IDEM-01: missing header -> 400 IDEMPOTENCY_KEY_REQUIRED; whitespace -> 422 INVALID_IDEMPOTENCY_KEY.
        let ob = json!({ "plan_id": plan.id, "plan_price_id": plan.prices[0].id });
        let missing = buyer.req_json(Method::POST, "/api/v1/user/orders", Some(ob.clone()), StatusCode::BAD_REQUEST).await;
        assert_eq!(missing["code"].as_str(), Some("IDEMPOTENCY_KEY_REQUIRED"));
        let (_, bad) = post_idem_json(&buyer, "/api/v1/user/orders", "has space", &ob, StatusCode::UNPROCESSABLE_ENTITY).await;
        assert_eq!(bad["code"].as_str(), Some("INVALID_IDEMPOTENCY_KEY"));

        let (_, ord) = post_idem_json(&buyer, "/api/v1/user/orders", "p02-ord-1", &ob, StatusCode::CREATED).await;
        let (oid, tno) = (jstr(&ord, "/data/id"), jstr(&ord, "/data/trade_no"));
        let pay_path = format!("/api/v1/user/orders/{tno}/pay");
        let missing_p = buyer.req_json(Method::POST, &pay_path, Some(json!({ "driver_id": stripe_id })), StatusCode::BAD_REQUEST).await;
        assert_eq!(missing_p["code"].as_str(), Some("IDEMPOTENCY_KEY_REQUIRED"));

        // First initiate hits 500 -> stays 'initiating' (fences cancel/expire) with deterministic payment_no.
        let r_fail = buyer.post_idempotent(&pay_path, "p02-pay-1", &json!({ "driver_id": stripe_id })).await;
        assert!(r_fail.status().is_server_error() || r_fail.status() == StatusCode::BAD_GATEWAY, "status={}", r_fail.status());
        let (pno_init, st_init): (String, String) = pool
            .q_one("SELECT payment_no, status FROM order_payments_hot WHERE order_id = $1::text::uuid", &[&oid])
            .await
            .map(|r| (r.get(0), r.get(1)))
            .unwrap();
        assert_eq!(st_init, "initiating");
        assert_eq!(orders.cancel_order(&uid, &tno, false).await.unwrap_err().status, 409);

        // Retry with same/new key reuses the exact same deterministic payment_no.
        let (_, pj) = post_idem_json(&buyer, &pay_path, "p02-pay-2", &json!({ "driver_id": stripe_id }), StatusCode::OK).await;
        assert_eq!(jstr(&pj, "/data/payment_no"), pno_init);
        assert_eq!(count_where(&pool, "order_payments_hot WHERE order_id = $1::text::uuid", &[&oid]).await, 1);

        // Switching to epay closes prior Stripe 'initiated' attempt.
        let (_, pj2) = post_idem_json(&buyer, &pay_path, "p02-pay-3", &json!({ "driver_id": epay_id }), StatusCode::OK).await;
        let pno_epay = jstr(&pj2, "/data/payment_no");
        assert_ne!(pno_epay, pno_init);
        let st_old: String = scalar(&pool, "SELECT status FROM order_payments_hot WHERE payment_no = $1", &[&pno_init]).await;
        let st_new: String = scalar(&pool, "SELECT status FROM order_payments_hot WHERE payment_no = $1", &[&pno_epay]).await;
        assert_eq!((st_old.as_str(), st_new.as_str()), (PAYMENT_STATUS_CLOSED, "initiated"));

        assert_invariants_ok(&pool).await;
        stripe_h.abort();
        srv.shutdown().await;
    })
    .await;
}

/// 16. `PAY-01`: `coupon_code` normalized before idempotency hashing (replay, not 409),
/// `idx_coupons_code_upper` rejects case-variant duplicate coupons, and settlement closes
/// losing `initiated` payment attempts.
#[tokio::test]
async fn idem_biz_04_pay01_coupon_normalization_and_close_losing_payments() {
    with_temp_db("idem_pay01", |pool, dsn| async move {
        let srv = setup_installed_server(pool.clone(), dsn, None).await;
        let svc = srv.state.services().unwrap();
        let (orders, cipher) = (svc.orders.as_ref().unwrap(), svc.cipher.as_ref().unwrap());

        let plan = capacity_plan(&svc, "P01", 2, &[("Monthly", 30, 1000, "CNY")]).await;
        let cpn = fixed_coupon(&svc, "SAVE100", 100, 5).await;
        // Case-variant duplicate coupon must be rejected by idx_coupons_code_upper.
        assert!(
            pool.q_exec(
                "INSERT INTO coupons (code, discount_type, discount_value, is_enabled) VALUES ('save100', 'fixed', 100, true)",
                &[],
            )
            .await
            .is_err()
        );

        let mut buyer = SessionClient::new(&srv.base_url);
        buyer.register_and_login("p01_buyer", "p01_buyer@example.com", "BuyerPass!123").await;
        let b1 = json!({ "plan_id": plan.id, "plan_price_id": plan.prices[0].id, "coupon_code": "  save100 " });
        let b2 = json!({ "plan_id": plan.id, "plan_price_id": plan.prices[0].id, "coupon_code": "SAVE100" });
        let (_, o1) = post_idem_json(&buyer, "/api/v1/user/orders", "p01-norm-1", &b1, StatusCode::CREATED).await;
        let (_, o2) = post_idem_json(&buyer, "/api/v1/user/orders", "p01-norm-1", &b2, StatusCode::CREATED).await;
        assert_eq!(jstr(&o1, "/data/id"), jstr(&o2, "/data/id"));
        assert_eq!(scalar::<i32>(&pool, "SELECT used_count FROM coupons WHERE id = $1::text::uuid", &[&cpn.id]).await, 1);

        // Two initiated payments on one order: settling pay1 closes pay2.
        let epay_id = insert_driver(&pool, cipher, DRIVER_CATEGORY_PAYMENT, "epay", "E P01", &json!({ "api_url": "https://epay.test", "pid": "10", "key": "k10", "currency": "CNY" }), true).await;
        let (oid, tno) = (jstr(&o1, "/data/id"), jstr(&o1, "/data/trade_no"));
        let (_, p1) = post_idem_json(&buyer, &format!("/api/v1/user/orders/{tno}/pay"), "p01-pay-1", &json!({ "driver_id": epay_id }), StatusCode::OK).await;
        let pno1 = jstr(&p1, "/data/payment_no");
        exec_sql(
            &pool,
            "INSERT INTO order_payments_hot (order_id, trade_no, payment_no, driver_id, channel, expected_cents, actual_cents, status, created_at) \
             VALUES ($1::text::uuid, $2, 'PAY_LOSER_1', $3::text::uuid, 'epay', 900, 0, 'initiated', now())",
            &[&oid, &tno, &epay_id],
        )
        .await;
        let wh = sign_epay_webhook("10", &pno1, "GW-WIN-1", "9.00", "k10");
        let res = orders.handle_payment_webhook(&epay_id, &wh).await.unwrap();
        assert_eq!((res.order_status.as_str(), res.payment_status.as_str()), (ORDER_STATUS_PAID, PAYMENT_STATUS_SUCCEEDED));
        let loser_st: String = scalar(&pool, "SELECT status FROM order_payments_hot WHERE payment_no = 'PAY_LOSER_1'", &[]).await;
        assert_eq!(loser_st, PAYMENT_STATUS_CLOSED);

        assert_invariants_ok(&pool).await;
        srv.shutdown().await;
    })
    .await;
}

/// 17. `PAY-08`: late-paid webhook on expired order enqueues 1 deduplicated
/// `payment_reconciliation_queue` row and returns `Ok` (200 ack); replayed webhook on
/// `refunded` order also returns `Ok` (200 ack) without granting capacity.
#[tokio::test]
async fn idem_biz_05_pay08_late_paid_and_refunded_webhook_reconciliation() {
    with_temp_db("idem_pay08", |pool, dsn| async move {
        let srv = setup_installed_server(pool.clone(), dsn, None).await;
        let svc = srv.state.services().unwrap();
        let (orders, cipher) = (svc.orders.as_ref().unwrap(), svc.cipher.as_ref().unwrap());
        let epay_id = insert_driver(&pool, cipher, DRIVER_CATEGORY_PAYMENT, "epay", "E P08", &json!({ "api_url": "https://epay.test", "pid": "20", "key": "k20", "currency": "CNY" }), true).await;
        let plan = capacity_plan(&svc, "P08", 2, &[("Monthly", 30, 600, "CNY")]).await;
        let mut buyer = SessionClient::new(&srv.base_url);
        buyer.register_and_login("p08_buyer", "p08_buyer@example.com", "BuyerPass!123").await;

        let (oid, _tno, pno) = create_order_and_pay(&buyer, &plan, &epay_id).await;
        exec_sql(&pool, "UPDATE orders_hot SET expires_at = now() - interval '5 minutes' WHERE id = $1::text::uuid", &[&oid]).await;
        assert_eq!(orders.expire_pending_orders().await.unwrap(), 1);

        let wh = sign_epay_webhook("20", &pno, "GW-LATE-1", "6.00", "k20");
        let (r1, r2) = tokio::join!(
            orders.handle_payment_webhook(&epay_id, &wh),
            orders.handle_payment_webhook(&epay_id, &wh),
        );
        assert_eq!(r1.unwrap().order_status, ORDER_STATUS_EXPIRED);
        assert_eq!(r2.unwrap().order_status, ORDER_STATUS_EXPIRED);
        assert_eq!(count_where(&pool, "user_capacities WHERE source_order_id = $1::text::uuid", &[&oid]).await, 0);
        assert_eq!(count_where(&pool, "payment_reconciliation_queue WHERE order_id = $1::text::uuid AND reason = 'late_paid_expired'", &[&oid]).await, 1);

        // Refunded order webhook replay -> 200 ack, no new capacity.
        let (oid2, _tno2, pno2) = create_order_and_pay(&buyer, &plan, &epay_id).await;
        exec_sql(&pool, "UPDATE orders_hot SET status = 'refunded', paid_at = now() WHERE id = $1::text::uuid", &[&oid2]).await;
        let wh2 = sign_epay_webhook("20", &pno2, "GW-REF-1", "6.00", "k20");
        let r3 = orders.handle_payment_webhook(&epay_id, &wh2).await.unwrap();
        assert_eq!(r3.order_status, "refunded");
        assert_eq!(count_where(&pool, "user_capacities WHERE source_order_id = $1::text::uuid", &[&oid2]).await, 0);

        assert_invariants_ok(&pool).await;
        srv.shutdown().await;
    })
    .await;
}

/// 18. `PAY-12`: `POST /api/v1/admin/orders/{id}/refund` requires `Idempotency-Key`, calls
/// Stripe `/v1/refunds` ONCE on replay (`201` then `200` + `Idempotent-Replayed: true`),
/// records 1 `order_refunds` row, revokes `user_capacities`, and rejects a second key.
#[tokio::test]
async fn idem_biz_06_pay12_refund_idempotency_and_entitlement_revocation() {
    with_temp_db("idem_pay12", |pool, dsn| async move {
        let srv = setup_installed_server(pool.clone(), dsn, None).await;
        let svc = srv.state.services().unwrap();
        let cipher = svc.cipher.as_ref().unwrap();

        let ref_calls = Arc::new(AtomicUsize::new(0));
        let ref_keys: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let (rc, rks) = (Arc::clone(&ref_calls), Arc::clone(&ref_keys));
        let mock_stripe = Router::new()
            .route("/v1/checkout/sessions", post(|| async {
                (StatusCode::OK, axum::Json(json!({ "id": "cs_ref_1", "url": "https://checkout.stripe.test/cs_ref_1" })))
            }))
            .route("/v1/checkout/sessions/{id}", get(|Path(id): Path<String>| async move {
                (StatusCode::OK, axum::Json(json!({ "id": id, "payment_intent": "pi_ref_1" })))
            }))
            .route("/v1/refunds", post(move |hdrs: HeaderMap| {
                let (rc, rks) = (Arc::clone(&rc), Arc::clone(&rks));
                async move {
                    rc.fetch_add(1, Ordering::SeqCst);
                    if let Some(k) = hdrs.get("idempotency-key").and_then(|v| v.to_str().ok()) {
                        rks.lock().await.push(k.to_string());
                    }
                    (StatusCode::OK, axum::Json(json!({ "id": "re_test_1", "status": "succeeded", "amount": 1200, "currency": "usd" })))
                }
            }));
        let (stripe_url, stripe_h) = spawn_router(mock_stripe).await;
        let stripe_id = insert_driver(&pool, cipher, DRIVER_CATEGORY_PAYMENT, "stripe", "S P12", &json!({ "api_url": stripe_url, "secret_key": "sk_1", "webhook_secret": "whsec_p12", "currency": "USD" }), true).await;

        let plan = capacity_plan(&svc, "P12", 5, &[("Monthly", 30, 1200, "USD")]).await;
        let (mut admin, mut buyer) = (SessionClient::new(&srv.base_url), SessionClient::new(&srv.base_url));
        admin.login("admin", "AdminPassword!123").await;
        buyer.register_and_login("p12_buyer", "p12_buyer@example.com", "BuyerPass!123").await;
        let (oid, _tno, pno) = create_order_and_pay(&buyer, &plan, &stripe_id).await;

        let ev = json!({
            "id": "evt_p12_paid",
            "type": "checkout.session.completed",
            "data": { "object": { "id": "cs_ref_1", "payment_status": "paid", "amount_total": 1200, "currency": "usd", "metadata": { "payment_no": pno } } }
        })
        .to_string();
        let (sig, body_s) = sign_stripe_webhook("whsec_p12", &ev);
        assert_eq!(
            plain_client()
                .post(format!("{}/api/v1/payments/notify/{stripe_id}", srv.base_url))
                .header("Content-Type", "application/json")
                .header("Stripe-Signature", &sig)
                .body(body_s)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::OK
        );
        assert_eq!(count_where(&pool, "user_capacities WHERE source_order_id = $1::text::uuid AND (expired_at IS NULL OR expired_at > now())", &[&oid]).await, 1);

        let rpath = format!("/api/v1/admin/orders/{oid}/refund");
        let rbody = json!({ "reason": "requested_by_customer" });
        let missing = admin.req_json(Method::POST, &rpath, Some(rbody.clone()), StatusCode::BAD_REQUEST).await;
        assert_eq!(missing["code"].as_str(), Some("IDEMPOTENCY_KEY_REQUIRED"));

        let (_, rf1) = post_idem_json(&admin, &rpath, "ref-k1", &rbody, StatusCode::CREATED).await;
        let (h2, rf2) = post_idem_json(&admin, &rpath, "ref-k1", &rbody, StatusCode::OK).await;
        assert_eq!(h2.get("idempotent-replayed").and_then(|v| v.to_str().ok()), Some("true"));
        assert_eq!((jstr(&rf1, "/data/id"), jstr(&rf1, "/data/refund_no")), (jstr(&rf2, "/data/id"), jstr(&rf2, "/data/refund_no")));
        assert_eq!(ref_calls.load(Ordering::SeqCst), 1);
        assert!(ref_keys.lock().await.first().is_some_and(|k| k.starts_with("RF")));
        assert_eq!(count_where(&pool, "order_refunds WHERE order_id = $1::text::uuid", &[&oid]).await, 1);
        assert_eq!(scalar::<String>(&pool, "SELECT status FROM orders_hot WHERE id = $1::text::uuid", &[&oid]).await, "refunded");
        let uc_dbg: Vec<String> = pool
            .q_col(
                "SELECT format('uid=%s oid=%s exp=%s now=%s', user_id, source_order_id, expired_at, now()) FROM user_capacities WHERE source_order_id = $1::text::uuid",
                &[&oid],
            )
            .await
            .unwrap();
        let active_uc = count_where(&pool, "user_capacities WHERE source_order_id = $1::text::uuid AND (expired_at IS NULL OR expired_at > now())", &[&oid]).await;
        assert_eq!(active_uc, 0, "uc={uc_dbg:?}");

        let list = admin.get_json(&format!("/api/v1/admin/orders/{oid}/refunds")).await;
        assert_eq!(list["data"].as_array().map(Vec::len), Some(1));
        // Second distinct key against already-refunded order must not re-call Stripe.
        let r3 = admin.post_idempotent(&rpath, "ref-k2", &rbody).await;
        assert!(r3.status().is_client_error(), "status={}", r3.status());
        assert_eq!(ref_calls.load(Ordering::SeqCst), 1);

        assert_invariants_ok(&pool).await;
        stripe_h.abort();
        srv.shutdown().await;
    })
    .await;
}

/// 19. `PAY-13`: `cancel_order` is idempotent (200 on repeat & concurrent calls, coupon
/// released once), and `admin_update_order` `pending -> paid` is blocked by `CAP_BUSY`.
#[tokio::test]
async fn idem_biz_07_pay13_cancel_order_idempotent_and_manual_paid_cap_busy() {
    with_temp_db("idem_pay13", |pool, dsn| async move {
        let srv = setup_installed_server(pool.clone(), dsn, None).await;
        let svc = srv.state.services().unwrap();
        let (orders, cipher) = (svc.orders.as_ref().unwrap(), svc.cipher.as_ref().unwrap());
        let plan = capacity_plan(&svc, "P13", 1, &[("Monthly", 30, 500, "CNY")]).await;
        let cpn = fixed_coupon(&svc, "CANC50", 50, 5).await;
        let mut buyer = SessionClient::new(&srv.base_url);
        buyer.register_and_login("p13_buyer", "p13_buyer@example.com", "BuyerPass!123").await;

        let (_, o1) = post_idem_json(&buyer, "/api/v1/user/orders", "p13-ord-1", &json!({ "plan_id": plan.id, "plan_price_id": plan.prices[0].id, "coupon_code": "CANC50" }), StatusCode::CREATED).await;
        let tno = jstr(&o1, "/data/trade_no");
        let cpath = format!("/api/v1/user/orders/{tno}/cancel");
        buyer.put_ok(&cpath, json!({})).await;
        buyer.put_ok(&cpath, json!({})).await;
        let (r1, r2) = tokio::join!(
            buyer.json(Method::PUT, &cpath, "{}"),
            buyer.json(Method::PUT, &cpath, "{}"),
        );
        assert_eq!((r1.status(), r2.status()), (StatusCode::OK, StatusCode::OK));
        assert_eq!(scalar::<i32>(&pool, "SELECT used_count FROM coupons WHERE id = $1::text::uuid", &[&cpn.id]).await, 0);

        // CAP_BUSY blocks admin_update_order pending -> paid for both 'capturing' and 'capture_uncertain'.
        let pp_id = insert_driver(&pool, cipher, DRIVER_CATEGORY_PAYMENT, "paypal_v2", "PP13", &json!({}), false).await;
        for (idx, cs) in [(1, "capturing"), (2, "capture_uncertain")] {
            let (_, ox) = post_idem_json(&buyer, "/api/v1/user/orders", &format!("p13-busy-{idx}"), &json!({ "plan_id": plan.id, "plan_price_id": plan.prices[0].id }), StatusCode::CREATED).await;
            let (oidx, tnox) = (jstr(&ox, "/data/id"), jstr(&ox, "/data/trade_no"));
            exec_sql(
                &pool,
                "INSERT INTO order_payments_hot (order_id, trade_no, payment_no, driver_id, channel, expected_cents, actual_cents, status, capture_state, created_at) \
                 VALUES ($1::text::uuid, $2, $3, $4::text::uuid, 'paypal_v2', 500, 0, 'initiated', $5, now())",
                &[&oidx, &tnox, &format!("PAY_B13_{idx}"), &pp_id, &cs],
            )
            .await;
            assert_eq!(orders.admin_update_order(&oidx, ORDER_STATUS_PAID).await.unwrap_err().status, 409, "cs={cs}");
        }

        assert_invariants_ok(&pool).await;
        srv.shutdown().await;
    })
    .await;
}

/// 20. `F-06`: `PlanService::update_plan` rejects duplicate `pr.id` before `mutates_terms`.
#[tokio::test]
async fn idem_biz_08_f06_plan_update_rejects_duplicate_price_id() {
    with_temp_db("idem_f06", |pool, dsn| async move {
        let srv = setup_installed_server(pool.clone(), dsn, None).await;
        let svc = srv.state.services().unwrap();
        let plan = capacity_plan(&svc, "F06 Plan", 2, &[("Monthly", 30, 500, "CNY")]).await;
        let pid0 = plan.prices[0].id.clone();

        let err = svc
            .plans
            .update_plan(
                &plan.id,
                PlanUpsertInput {
                    plan_type: "capacity".into(),
                    name: "F06 Plan".into(),
                    intro: String::new(),
                    features: vec![],
                    is_renewable: Some(true),
                    is_enabled: Some(true),
                    sort_order: 1,
                    group_ids: vec![],
                    capacity_bytes: 2 << 30,
                    prices: vec![
                        PlanPriceInput {
                            id: pid0.clone(),
                            name: "A".into(),
                            duration_days: Some(30),
                            price_cents: 500,
                            currency: "CNY".into(),
                            ..Default::default()
                        },
                        PlanPriceInput {
                            id: format!(" {} ", pid0.to_ascii_uppercase()),
                            name: "B".into(),
                            duration_days: Some(30),
                            price_cents: 500,
                            currency: "CNY".into(),
                            ..Default::default()
                        },
                    ],
                },
            )
            .await
            .unwrap_err();
        assert_eq!(err.status, 422);
        assert!(
            err.message.to_ascii_lowercase().contains("duplicate"),
            "{}",
            err.message
        );
        assert_eq!(
            count_where(
                &pool,
                "plan_prices WHERE plan_id = $1::text::uuid",
                &[&plan.id]
            )
            .await,
            1
        );

        assert_invariants_ok(&pool).await;
        srv.shutdown().await;
    })
    .await;
}

/// 21. `ADM-02`: `POST /api/v1/admin/users/{id}/capacity-grants` requires `Idempotency-Key`,
/// replays cleanly (`201` -> `200` + `Idempotent-Replayed: true`), rejects payload mismatch `409`;
/// `update_user` same-group update succeeds without `23505` (sequential & concurrent);
/// negative `base_capacity` rejected `422`.
#[tokio::test]
async fn idem_biz_09_adm02_capacity_grants_and_same_group_update() {
    with_temp_db("idem_adm02", |pool, dsn| async move {
        let srv = setup_installed_server(pool.clone(), dsn, None).await;
        let svc = srv.state.services().unwrap();
        let (mut admin, mut user) = (
            SessionClient::new(&srv.base_url),
            SessionClient::new(&srv.base_url),
        );
        admin.login("admin", "AdminPassword!123").await;
        user.register_and_login("adm02_u", "adm02_u@example.com", "UserPass!123")
            .await;
        let uid: String = scalar(
            &pool,
            "SELECT id::text FROM users WHERE username = 'adm02_u'",
            &[],
        )
        .await;
        let gid: String = scalar(
            &pool,
            "SELECT id::text FROM groups WHERE is_default = true LIMIT 1",
            &[],
        )
        .await;

        let gpath = format!("/api/v1/admin/users/{uid}/capacity-grants");
        let gb = json!({ "capacity_bytes": 1_048_576_i64 });
        let missing = admin
            .req_json(
                Method::POST,
                &gpath,
                Some(gb.clone()),
                StatusCode::BAD_REQUEST,
            )
            .await;
        assert_eq!(missing["code"].as_str(), Some("IDEMPOTENCY_KEY_REQUIRED"));
        let (_, g1) = post_idem_json(&admin, &gpath, "cg-k1", &gb, StatusCode::CREATED).await;
        let (h2, g2) = post_idem_json(&admin, &gpath, "cg-k1", &gb, StatusCode::OK).await;
        assert_eq!(
            h2.get("idempotent-replayed").and_then(|v| v.to_str().ok()),
            Some("true")
        );
        assert_eq!(jstr(&g1, "/data/id"), jstr(&g2, "/data/id"));
        let (_, conf) = post_idem_json(
            &admin,
            &gpath,
            "cg-k1",
            &json!({ "capacity_bytes": 2_097_152_i64 }),
            StatusCode::CONFLICT,
        )
        .await;
        assert_eq!(conf["code"].as_str(), Some("IDEMPOTENCY_CONFLICT"));
        assert_eq!(
            count_where(
                &pool,
                "user_capacities WHERE user_id = $1::text::uuid",
                &[&uid]
            )
            .await,
            1
        );

        // Same-group update (sequential + concurrent) must NOT hit 23505 on idx_user_groups_manual_unique.
        let upd = || AdminUserUpdateInput {
            group_id: Some(gid.clone()),
            ..Default::default()
        };
        svc.admin_users.update_user(&uid, upd()).await.unwrap();
        let (u1, u2) = tokio::join!(
            svc.admin_users.update_user(&uid, upd()),
            svc.admin_users.update_user(&uid, upd()),
        );
        u1.unwrap();
        u2.unwrap();
        assert_eq!(
            count_where(
                &pool,
                "user_groups WHERE user_id = $1::text::uuid AND source_order_id IS NULL",
                &[&uid]
            )
            .await,
            1
        );

        let neg = svc
            .admin_users
            .update_user(
                &uid,
                AdminUserUpdateInput {
                    base_capacity: Some(-1),
                    ..Default::default()
                },
            )
            .await
            .unwrap_err();
        assert_eq!(neg.status, 422);

        assert_invariants_ok(&pool).await;
        srv.shutdown().await;
    })
    .await;
}

/// 22. `ADM-15`: Two concurrent `InstallerService` instances (distinct `data_dir`s, shared DB)
/// race via PG advisory lock + `omi_meta.install_state`; strictly 1 wins, re-install returns
/// `409 ALREADY_INSTALLED`, and `seed_initial_data` does not overwrite password/storage secrets.
#[tokio::test]
async fn idem_biz_10_adm15_installer_concurrent_and_reinstall_rejected() {
    with_empty_db("idem_adm15", |pool, dsn| async move {
        let parsed = Url::parse(&dsn).unwrap();
        let mk_inst = |dir: &std::path::Path| {
            InstallerService::new(InstallerConfig {
                data_dir: dir.to_path_buf(),
                env_file: dir.join(".env"),
                lakehouse_path: "/var/lib/lakehouse".into(),
                version: "0.3.0-test".into(),
                explicit_install_token: Some("tok-adm15".into()),
                require_install_token: true,
            })
        };
        let mk_params = |dir: &std::path::Path, pw: &str| ExecuteParams {
            host: parsed.host_str().unwrap_or("127.0.0.1").into(),
            port: parsed.port().unwrap_or(5432),
            user: parsed.username().into(),
            password: parsed.password().unwrap_or("").into(),
            database: parsed.path().trim_start_matches('/').into(),
            sslmode: "disable".into(),
            enable_ducklake: false,
            lakehouse_path: "/var/lib/lakehouse".into(),
            site_title: "ADM15".into(),
            site_url: "http://127.0.0.1".into(),
            admin_username: "admin".into(),
            admin_email: "admin@example.com".into(),
            admin_password: pw.into(),
            data_dir: dir.to_string_lossy().into_owned(),
            env_file: dir.join(".env").to_string_lossy().into_owned(),
            version: "0.3.0-test".into(),
            ..Default::default()
        };
        let (da, db, dc) = (
            tempfile::tempdir().unwrap(),
            tempfile::tempdir().unwrap(),
            tempfile::tempdir().unwrap(),
        );
        let (ia, ib, ic) = (mk_inst(da.path()), mk_inst(db.path()), mk_inst(dc.path()));
        let ctx = InstallRequestContext {
            remote_addr: "127.0.0.1:1234".into(),
            ..Default::default()
        };

        let (ra, rb) = tokio::join!(
            ia.execute(
                &ctx,
                Some("tok-adm15"),
                None,
                mk_params(da.path(), "WinnerPass!123"),
                None
            ),
            ib.execute(
                &ctx,
                Some("tok-adm15"),
                None,
                mk_params(db.path(), "WinnerPass!123"),
                None
            ),
        );
        let (winner, loser) = match (ra, rb) {
            (Ok(w), Err(l)) | (Err(l), Ok(w)) => (w, l),
            (Ok(_), Ok(_)) => panic!("ADM-15: both concurrent installers succeeded"),
            (Err(e1), Err(e2)) => panic!("ADM-15: both installers failed: {e1:?} / {e2:?}"),
        };
        assert_eq!(
            (loser.status, loser.code.as_str()),
            (409, "ALREADY_INSTALLED")
        );
        assert_eq!(count_where(&pool, "omi_meta.install_state", &[]).await, 1);

        // Fresh 3rd pod detects already-installed DB and returns 409 ALREADY_INSTALLED.
        let rc = ic
            .execute(
                &ctx,
                Some("tok-adm15"),
                None,
                mk_params(dc.path(), "OtherPass!999"),
                None,
            )
            .await
            .unwrap_err();
        assert_eq!((rc.status, rc.code.as_str()), (409, "ALREADY_INSTALLED"));
        assert!(ic.is_installed_in_db(&pool).await);

        // Re-running seed_initial_data leaves existing password_hash & storage options_encrypted intact.
        let pw_before: String = scalar(
            &pool,
            "SELECT password_hash FROM users WHERE username = 'admin'",
            &[],
        )
        .await;
        let st_before: Vec<u8> = scalar(
            &pool,
            "SELECT options_encrypted FROM storages ORDER BY created_at ASC LIMIT 1",
            &[],
        )
        .await;
        seed_initial_data(
            &pool,
            &winner.cipher,
            SeedParams {
                site_title: "OVERWRITE".into(),
                data_dir: dc.path().to_string_lossy().into_owned(),
                admin_username: "admin".into(),
                admin_email: "admin@example.com".into(),
                admin_password: "EvilOverwrite!999".into(),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(
            scalar::<String>(
                &pool,
                "SELECT password_hash FROM users WHERE username = 'admin'",
                &[]
            )
            .await,
            pw_before
        );
        assert_eq!(
            scalar::<Vec<u8>>(
                &pool,
                "SELECT options_encrypted FROM storages ORDER BY created_at ASC LIMIT 1",
                &[]
            )
            .await,
            st_before
        );
        winner.db_pool.close();
    })
    .await;
}

/// 23. `IDEM-02` / `IDEM-03`: active `in_flight` row returns `409 IDEMPOTENCY_IN_PROGRESS`
/// (with `Retry-After: 5`), and `completed` row with `NULL`/corrupt `response_json` fails
/// loud (`500 IDEMPOTENCY_REPLAY_UNSERIALIZABLE`) without re-executing.
#[tokio::test]
async fn idem_biz_11_idem02_03_in_flight_conflict_and_null_response_fails_loud() {
    with_temp_db("idem_0203", |pool, dsn| async move {
        let srv = setup_installed_server(pool.clone(), dsn, None).await;
        let svc = srv.state.services().unwrap();
        let plan = capacity_plan(&svc, "I02", 1, &[("Monthly", 30, 500, "CNY")]).await;
        let mut buyer = SessionClient::new(&srv.base_url);
        buyer.register_and_login("i02_buyer", "i02_buyer@example.com", "BuyerPass!123").await;
        let uid: String = scalar(&pool, "SELECT id::text FROM users WHERE username = 'i02_buyer'", &[]).await;

        let body = json!({ "plan_id": plan.id, "plan_price_id": plan.prices[0].id, "coupon_code": "" });
        let req_hash = crypto::sha256_hex(serde_json::to_string(&body).unwrap().as_bytes());
        exec_sql(
            &pool,
            "INSERT INTO idempotency_keys (scope, actor_key, idempotency_key, request_hash, status, http_status, lease_expires_at, expires_at) \
             VALUES ('create_order', $1, 'inflight-k1', $2, 'in_flight', 201, now() + interval '60 seconds', now() + interval '1 hour')",
            &[&uid, &req_hash],
        )
        .await;
        let (hdrs, infl) = post_idem_json(&buyer, "/api/v1/user/orders", "inflight-k1", &body, StatusCode::CONFLICT).await;
        assert_eq!(infl["code"].as_str(), Some("IDEMPOTENCY_IN_PROGRESS"));
        assert_eq!(hdrs.get("retry-after").and_then(|v| v.to_str().ok()), Some("5"));
        assert_eq!(count_where(&pool, "orders_hot", &[]).await, 0);

        // Completed row with NULL response_json must fail loud (not re-execute).
        exec_sql(
            &pool,
            "INSERT INTO idempotency_keys (scope, actor_key, idempotency_key, request_hash, response_json, status, http_status, expires_at) \
             VALUES ('create_order', $1, 'nullresp-k1', $2, NULL, 'completed', 201, now() + interval '1 hour')",
            &[&uid, &req_hash],
        )
        .await;
        let (_, bad_r) = post_idem_json(&buyer, "/api/v1/user/orders", "nullresp-k1", &body, StatusCode::INTERNAL_SERVER_ERROR).await;
        assert_eq!(bad_r["code"].as_str(), Some("IDEMPOTENCY_REPLAY_UNSERIALIZABLE"));
        assert_eq!(count_where(&pool, "orders_hot", &[]).await, 0);

        assert_invariants_ok(&pool).await;
        srv.shutdown().await;
    })
    .await;
}

/// 24. `AUTH-01`: unconfigured mail driver returns `503 MAIL_NOT_CONFIGURED`; repeat send
/// within cooldown is rejected; `500` marks `dispatch_state = 'uncertain'` after 1 call;
/// `400` marks terminal `dispatch_state = 'failed'` with wiped secret.
#[tokio::test]
async fn idem_biz_12_auth01_verify_code_not_configured_and_classification() {
    with_temp_db("idem_auth01", |pool, dsn| async move {
        let srv = setup_installed_server(pool.clone(), dsn, None).await;
        let svc = srv.state.services().unwrap();
        let (cipher, queue) = (svc.cipher.as_ref().unwrap(), Arc::new(QueueClient::new(pool.clone())));

        let nc_mail = svc.auth.send_verify_code_verified("mail", "nc@example.com", "register").await.unwrap_err();
        assert_eq!((nc_mail.status, nc_mail.code.as_str()), (503, "MAIL_NOT_CONFIGURED"));
        let nc_sms = svc.auth.send_verify_code_verified("sms", "+15550009999", "login").await.unwrap_err();
        assert_eq!((nc_sms.status, nc_sms.code.as_str()), (503, "SMS_NOT_CONFIGURED"));
        assert_eq!(count_where(&pool, "jobs WHERE job_type IN ('send_verify_mail', 'send_verify_sms')", &[]).await, 0);

        let status_code = Arc::new(AtomicUsize::new(200));
        let calls = Arc::new(AtomicUsize::new(0));
        let (sc, cc) = (Arc::clone(&status_code), Arc::clone(&calls));
        let (url, h) = spawn_router(Router::new().route("/email", post(move || {
            let (sc, cc) = (Arc::clone(&sc), Arc::clone(&cc));
            async move {
                cc.fetch_add(1, Ordering::SeqCst);
                let code = StatusCode::from_u16(sc.load(Ordering::SeqCst) as u16).unwrap();
                if code == StatusCode::OK {
                    (code, axum::Json(json!({ "MessageID": "m-ok" }))).into_response()
                } else {
                    (code, "err").into_response()
                }
            }
        }))).await;
        insert_driver(&pool, cipher, DRIVER_CATEGORY_MAIL, "postmark", "PM A01", &json!({ "endpoint": format!("{url}/email"), "server_token": "t", "from_address": "a@example.com", "from_name": "OMI" }), true).await;

        // Send twice sequentially -> second rejected by 60s cooldown, 1 call.
        svc.auth.send_verify_code_verified("mail", "cool@example.com", "register").await.unwrap();
        let dup = svc.auth.send_verify_code_verified("mail", "cool@example.com", "register").await.unwrap_err();
        assert_eq!(dup.status, 429);
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        // 500 -> 'uncertain' after 1 worker attempt (not retried 3x).
        calls.store(0, Ordering::SeqCst);
        status_code.store(500, Ordering::SeqCst);
        svc.auth.send_verify_code_verified("mail", "err500@example.com", "register").await.ok();
        let runner = Arc::new(Runner::new(Arc::clone(&queue), vec![]));
        svc.register_worker_handlers(&runner, &srv.data_dir.to_string_lossy());
        drain_queue_once(&runner, &queue, QUEUE_CRITICAL).await;
        let st500: String = scalar(&pool, "SELECT dispatch_state FROM verify_codes WHERE target = 'err500@example.com' LIMIT 1", &[]).await;
        assert_eq!((st500.as_str(), calls.load(Ordering::SeqCst)), ("uncertain", 1));

        // 400 -> terminal 'failed' + secret wiped after 1 call.
        calls.store(0, Ordering::SeqCst);
        status_code.store(400, Ordering::SeqCst);
        svc.auth.send_verify_code_verified("mail", "err400@example.com", "register").await.ok();
        drain_queue_once(&runner, &queue, QUEUE_CRITICAL).await;
        let (st400, wiped): (String, bool) = pool
            .q_one("SELECT dispatch_state, dispatch_secret_enc IS NULL FROM verify_codes WHERE target = 'err400@example.com' LIMIT 1", &[])
            .await
            .map(|r| (r.get(0), r.get(1)))
            .unwrap();
        assert_eq!((st400.as_str(), wiped, calls.load(Ordering::SeqCst)), ("failed", true, 1));

        assert_invariants_ok(&pool).await;
        h.abort();
        srv.shutdown().await;
    })
    .await;
}

/// 25. `F-05`: `SecurityService::try_begin_auth_attempt` reserves in-flight slots pre-Argon2id
/// so concurrent password-guessing bursts cannot exceed `max_att`, and `succeed()`/`release()`
/// clean up cleanly.
#[tokio::test]
async fn idem_biz_13_f05_in_flight_lockout_slot_reservation() {
    with_temp_db("idem_f05", |pool, _dsn| async move {
        let sec = omi_svc_admin::SecurityService::new(pool, None, "").with_lockout_policy(
            3,
            Duration::from_secs(60),
            Duration::from_secs(60),
        );
        let g1 = sec.try_begin_auth_attempt("victim@example.com").unwrap();
        let g2 = sec.try_begin_auth_attempt("victim@example.com").unwrap();
        let g3 = sec.try_begin_auth_attempt("victim@example.com").unwrap();
        // 4th concurrent attempt blocked while 3 are in flight.
        assert!(sec.try_begin_auth_attempt("victim@example.com").is_err());
        g1.release();
        let g4 = sec.try_begin_auth_attempt("victim@example.com").unwrap();
        assert!(sec.try_begin_auth_attempt("victim@example.com").is_err());
        g2.fail();
        g3.fail();
        assert!(g4.fail().locked);
        assert!(sec.try_begin_auth_attempt("victim@example.com").is_err());
    })
    .await;
}

/// 26. `D5-03` / `D5-04`: `scan_and_enqueue_orphans_older_than` honors the grace window;
/// an active `object_key_lease` prevents `delete_orphan_blob` from unlinking storage bytes;
/// concurrent `delete_orphan_blob` calls leave 0 rows and consistent invariants.
#[tokio::test]
async fn idem_media_01_d5_03_orphan_gc_grace_and_aba_protection() {
    with_temp_db("idem_d503", |pool, dsn| async move {
        let srv = setup_installed_server(pool.clone(), dsn, None).await;
        let svc = srv.state.services().unwrap();
        let sf = svc.storage_factory.as_ref().unwrap();
        let mut alice = SessionClient::new(&srv.base_url);
        alice.register_and_login("d503_a", "d503_a@example.com", "AlicePass!123").await;
        let uid: String = scalar(&pool, "SELECT id::text FROM users WHERE username = 'd503_a'", &[]).await;

        let up = alice.upload_png("aba.png", (71, 82, 93), &[]).await;
        let (pid, bid, sid, obj) = (
            jstr(&up, "/data/id"),
            jstr(&up, "/data/blob_id"),
            jstr(&up, "/data/storage_id"),
            jstr(&up, "/data/object_key"),
        );
        svc.photos.delete_photos(&[pid], &uid, false).await.unwrap();

        // D5-04: freshly orphaned blob is skipped under a 300s grace window.
        assert_eq!(
            svc.orphans.scan_and_enqueue_orphans_older_than(100, Some(Duration::from_secs(300))).await.unwrap(),
            0
        );

        // D5-03: active object_key_lease blocks GC from deleting the underlying object.
        let lkey = crypto::sha256_hex(obj.as_bytes());
        exec_sql(
            &pool,
            "INSERT INTO idempotency_keys (scope, actor_key, idempotency_key, request_hash, expires_at) \
             VALUES ('object_key_lease', $1, $2, repeat('a', 64), now() + interval '5 minutes')",
            &[&sid, &lkey],
        )
        .await;
        let err = svc.orphans.delete_orphan_blob(&bid).await.unwrap_err();
        assert_eq!((err.status, err.code.as_str()), (409, "ORPHAN_GC_IN_PROGRESS"));
        let (drv, _) = sf.for_storage_id_arc(&sid).await.unwrap();
        assert!(drv.exists(&obj).await.unwrap(), "D5-03: orphan GC deleted leased object!");

        // Once lease clears, concurrent delete_orphan_blob calls cleanly delete once.
        exec_sql(&pool, "DELETE FROM idempotency_keys WHERE scope = 'object_key_lease' AND actor_key = $1 AND idempotency_key = $2", &[&sid, &lkey]).await;
        let (r1, r2) = tokio::join!(
            svc.orphans.delete_orphan_blob(&bid),
            svc.orphans.delete_orphan_blob(&bid),
        );
        assert!(r1.is_ok() || r2.is_ok());
        for r in [r1, r2] {
            if let Err(e) = r {
                assert_eq!((e.status, e.code.as_str()), (409, "ORPHAN_GC_IN_PROGRESS"));
            }
        }
        svc.orphans.delete_orphan_blob(&bid).await.unwrap();
        assert_eq!(count_where(&pool, "file_blobs WHERE id = $1::text::uuid", &[&bid]).await, 0);
        assert!(!drv.exists(&obj).await.unwrap());

        assert_invariants_ok(&pool).await;
        srv.shutdown().await;
    })
    .await;
}

/// 27. `D7-09`: `PhotoExporter` crash mid-multipart followed by missing `local_zip_path`
/// resets stale `multipart_id`/`parts`/`uploaded_offset` and completes with a valid ZIP64 archive.
#[tokio::test]
async fn idem_media_02_d7_09_photo_exporter_missing_zip_resets_multipart() {
    with_temp_db("idem_d709", |pool, dsn| async move {
        let srv = setup_installed_server(pool.clone(), dsn, None).await;
        let svc = srv.state.services().unwrap();
        let sf = svc.storage_factory.as_ref().unwrap();
        let (mut admin, mut user) = (
            SessionClient::new(&srv.base_url),
            SessionClient::new(&srv.base_url),
        );
        admin.login("admin", "AdminPassword!123").await;
        user.register_and_login("d709_u", "d709_u@example.com", "UserPass!123")
            .await;
        let uid: String = scalar(
            &pool,
            "SELECT id::text FROM users WHERE username = 'd709_u'",
            &[],
        )
        .await;
        let sid: String = scalar(
            &pool,
            "SELECT id::text FROM storages ORDER BY created_at ASC LIMIT 1",
            &[],
        )
        .await;

        // Upload a noisy PNG so the resulting ZIP exceeds 512 bytes (multiple multipart parts).
        let noisy = image::RgbaImage::from_fn(48, 48, |x, y| {
            let v = (((x * 73) ^ (y * 151)) & 255) as u8;
            image::Rgba([v, v.wrapping_mul(3), v.wrapping_add(41), 255])
        });
        let mut png_bytes = Vec::new();
        noisy
            .write_to(&mut Cursor::new(&mut png_bytes), image::ImageFormat::Png)
            .unwrap();
        let (ust, _) = user
            .upload_multipart("/api/v1/upload", "noisy.png", png_bytes, &[])
            .await;
        assert_eq!(ust, StatusCode::CREATED);

        let pe_j = admin
            .post_created(
                "/api/v1/admin/photo-exports",
                json!({ "target_user_id": uid, "storage_id": sid }),
            )
            .await;
        let pe_id = jstr(&pe_j, "/data/id");

        let mut hooked = PhotoExporter::new(
            pool.clone(),
            Arc::clone(sf),
            Some(Arc::new(QueueClient::new(pool.clone()))),
            srv.data_dir.to_string_lossy().into_owned(),
        );
        hooked.part_size = 512;
        hooked.on_after_upload_part = Some(Arc::new(|pn| {
            if pn == 1 {
                Err("sim_crash".into())
            } else {
                Ok(())
            }
        }));
        assert!(hooked.run_export(&pe_id).await.is_err());

        let cp1: Value = scalar(
            &pool,
            "SELECT checkpoint FROM photo_exports_hot WHERE id = $1::text::uuid",
            &[&pe_id],
        )
        .await;
        let old_mp = cp1["multipart_id"].as_str().unwrap_or("").to_string();
        let zip_path = cp1["local_zip_path"].as_str().unwrap_or("").to_string();
        assert!(!old_mp.is_empty() && !zip_path.is_empty(), "cp1={cp1}");
        // Simulate failover to a different node where local_zip_path is absent.
        std::fs::remove_file(&zip_path).ok();

        let exporter = svc.photo_exporter.as_ref().unwrap();
        // Either single run recovers or returns once after clearing stale multipart state.
        if exporter.run_export(&pe_id).await.is_err() {
            let cp_mid: Value = scalar(
                &pool,
                "SELECT checkpoint FROM photo_exports_hot WHERE id = $1::text::uuid",
                &[&pe_id],
            )
            .await;
            assert!(
                cp_mid["multipart_id"].as_str().unwrap_or("").is_empty(),
                "stale multipart_id retained: {cp_mid}"
            );
            exporter.run_export(&pe_id).await.unwrap();
        }
        let done = exporter.get_export(&pe_id).await.unwrap();
        let cp2: Value = scalar(
            &pool,
            "SELECT checkpoint FROM photo_exports_hot WHERE id = $1::text::uuid",
            &[&pe_id],
        )
        .await;
        assert_eq!(
            (done.status.as_str(), done.processed_photos),
            (PHOTO_EXPORT_STATUS_COMPLETED, 1),
            "done={done:?} cp1={cp1} cp2={cp2}"
        );
        assert_ne!(cp2["multipart_id"].as_str().unwrap_or(""), old_mp);

        let (drv, _) = sf.for_storage_id_arc(&sid).await.unwrap();
        let (archive_bytes, _) = drv.get_bytes(&done.archive_object_key).await.unwrap();
        let mut za =
            zip::ZipArchive::new(Cursor::new(archive_bytes.as_ref())).expect("valid zip64");
        assert!(!za.is_empty());
        for i in 0..za.len() {
            let mut f = za.by_index(i).unwrap();
            let mut out = Vec::new();
            std::io::Read::read_to_end(&mut f, &mut out).expect("zip entry CRC ok");
        }
        // D7-09 remote archive probe: crash after upload+cleanup while still 'uploading' recovers to 'completed'.
        exec_sql(
            &pool,
            "UPDATE photo_exports_hot SET status = 'uploading' WHERE id = $1::text::uuid",
            &[&pe_id],
        )
        .await;
        exporter.run_export(&pe_id).await.unwrap();
        assert_eq!(
            exporter.get_export(&pe_id).await.unwrap().status,
            PHOTO_EXPORT_STATUS_COMPLETED
        );

        assert_invariants_ok(&pool).await;
        srv.shutdown().await;
    })
    .await;
}

/// 28. `D8-01` / `D8-02`: sync->async scan handoff keeps a single `photo_scan:{pid}` job
/// (no duplicate fallback re-scan of the sync driver), and finalized photos never regress
/// back to `pending` on stale `photo_scan` replay.
#[tokio::test]
async fn idem_media_03_d8_01_02_photo_scan_fallback_and_set_pend_guard() {
    with_temp_db("idem_d801", |pool, dsn| async move {
        let srv = setup_installed_server(pool.clone(), dsn, None).await;
        let svc = srv.state.services().unwrap();
        let (cipher, queue) = (svc.cipher.as_ref().unwrap(), Arc::new(QueueClient::new(pool.clone())));

        let (sync_calls, async_calls) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
        let (sc, ac) = (Arc::clone(&sync_calls), Arc::clone(&async_calls));
        let (url, h) = spawn_router(Router::new()
            .route("/sync", post(move || { let sc = Arc::clone(&sc); async move { sc.fetch_add(1, Ordering::SeqCst); (StatusCode::OK, axum::Json(json!([{ "className": "Neutral", "probability": 0.99 }]))) } }))
            .route("/async", post(move || { let ac = Arc::clone(&ac); async move { ac.fetch_add(1, Ordering::SeqCst); (StatusCode::OK, axum::Json(json!([{ "className": "Porn", "probability": 0.96 }]))) } }))).await;

        let sync_id = insert_driver(&pool, cipher, DRIVER_CATEGORY_SCAN, "nsfwjs", "SyncPass", &json!({ "endpoint": format!("{url}/sync"), "mode": MODE_SYNC, "blocked_action": BLOCKED_ACTION_QUARANTINE, "block_threshold": 0.75, "suspect_threshold": 0.45 }), false).await;
        let async_id = insert_driver(&pool, cipher, DRIVER_CATEGORY_SCAN, "nsfwjs", "AsyncBlock", &json!({ "endpoint": format!("{url}/async"), "mode": MODE_ASYNC, "blocked_action": BLOCKED_ACTION_QUARANTINE, "block_threshold": 0.75, "suspect_threshold": 0.45 }), false).await;
        exec_sql(&pool, "UPDATE groups SET options = jsonb_set(COALESCE(options, '{}'::jsonb), '{scan_driver_ids}', jsonb_build_array($1::text, $2::text)) WHERE is_default = true", &[&sync_id, &async_id]).await;
        svc.settings.invalidate("group:*");

        let mut alice = SessionClient::new(&srv.base_url);
        alice.register_and_login("d801_a", "d801_a@example.com", "AlicePass!123").await;
        let up = alice.upload_png("handoff.png", (190, 20, 30), &[]).await;
        let pid = jstr(&up, "/data/id");
        assert_eq!(up["data"]["scan_status"].as_str(), Some(SCAN_STATUS_PENDING));
        assert_eq!(count_where(&pool, "jobs WHERE job_type = 'photo_scan'", &[]).await, 1);
        assert_eq!(count_where(&pool, "jobs WHERE idempotency_key LIKE 'photo_scan_fallback:%'", &[]).await, 0);

        let runner = Arc::new(Runner::new(Arc::clone(&queue), vec![]));
        svc.register_worker_handlers(&runner, &srv.data_dir.to_string_lossy());
        drain_queue_once(&runner, &queue, QUEUE_MEDIA).await;
        drain_queue_once(&runner, &queue, QUEUE_DEFAULT).await;
        assert_eq!((sync_calls.load(Ordering::SeqCst), async_calls.load(Ordering::SeqCst)), (1, 1));
        assert_eq!(count_where(&pool, "violations_hot WHERE photo_id = $1::text::uuid", &[&pid]).await, 1);

        // D8-02: stale replay against already-finalized photo must NOT regress to pending or re-scan.
        queue.enqueue(QUEUE_MEDIA, "photo_scan", &json!({ "photo_id": pid, "driver_id": sync_id, "driver_ids": [sync_id, async_id] }), None).await.unwrap();
        drain_queue_once(&runner, &queue, QUEUE_MEDIA).await;
        let st: String = scalar(&pool, "SELECT scan_status FROM photo_routes WHERE id = $1::text::uuid", &[&pid]).await;
        assert_eq!((st.as_str(), sync_calls.load(Ordering::SeqCst), async_calls.load(Ordering::SeqCst)), (SCAN_STATUS_BLOCKED, 1, 1));

        assert_invariants_ok(&pool).await;
        h.abort();
        srv.shutdown().await;
    })
    .await;
}

/// 29. `D3-04`..`D3-06`: `POST /api/v1/user/photos/rehandle` honors `Idempotency-Key` (replay
/// same `batch_id`, conflict `409` on mismatch), empty `batch_id` job is rejected without
/// mutating `blob_id`, and concurrent `rehandle_photo` calls preserve refcount invariants.
#[tokio::test]
async fn idem_media_04_d3_04_06_rehandle_batch_idem_empty_bid_and_cas() {
    with_temp_db("idem_d304", |pool, dsn| async move {
        let eng: Arc<dyn MediaProcessor> = Arc::new(MediaEngine::new(MediaEngineConfig::default()));
        let srv = setup_installed_server(pool.clone(), dsn, Some(eng)).await;
        let svc = srv.state.services().unwrap();
        let (cipher, queue) = (svc.cipher.as_ref().unwrap(), Arc::new(QueueClient::new(pool.clone())));

        let h1 = insert_driver(&pool, cipher, DRIVER_CATEGORY_HANDLE, "omi_rust", "WebP", &json!({ "convert_format": "webp", "quality": 80 }), false).await;
        let h2 = insert_driver(&pool, cipher, DRIVER_CATEGORY_HANDLE, "omi_rust", "JPEG", &json!({ "convert_format": "jpeg", "quality": 75 }), false).await;
        exec_sql(&pool, "UPDATE groups SET options = COALESCE(options, '{}'::jsonb) || jsonb_build_object('allow_rehandle', true, 'rehandle_driver_ids', jsonb_build_array($1::text, $2::text)) WHERE is_default = true", &[&h1, &h2]).await;
        svc.settings.invalidate("group:*");

        let mut alice = SessionClient::new(&srv.base_url);
        alice.register_and_login("d304_a", "d304_a@example.com", "AlicePass!123").await;
        let up = alice.upload_png("r.png", (100, 140, 180), &[]).await;
        let (pid, orig_bid) = (jstr(&up, "/data/id"), jstr(&up, "/data/blob_id"));

        // D3-04: HTTP Idempotency-Key replays identical batch_id and rejects payload mismatch.
        let b1 = json!({ "photo_ids": [&pid], "driver_id": &h1 });
        let bc = json!({ "photo_ids": [&pid], "driver_id": &h2 });
        let (_, r1) = post_idem_json(&alice, "/api/v1/user/photos/rehandle", "reh-k1", &b1, StatusCode::ACCEPTED).await;
        let (_, r2) = post_idem_json(&alice, "/api/v1/user/photos/rehandle", "reh-k1", &b1, StatusCode::ACCEPTED).await;
        assert_eq!(jstr(&r1, "/data/batch_id"), jstr(&r2, "/data/batch_id"));
        assert_eq!(count_where(&pool, "jobs WHERE job_type = 'photo_rehandle'", &[]).await, 1);
        let (_, conf) = post_idem_json(&alice, "/api/v1/user/photos/rehandle", "reh-k1", &bc, StatusCode::CONFLICT).await;
        assert_eq!(conf["code"].as_str(), Some("IDEMPOTENCY_CONFLICT"));
        exec_sql(&pool, "DELETE FROM jobs WHERE job_type = 'photo_rehandle'", &[]).await;

        // D3-05: Empty batch_id is rejected by worker without mutating blob_id.
        queue.enqueue(QUEUE_MEDIA, "photo_rehandle", &json!({ "batch_id": "", "photo_id": &pid, "handle_driver_id": &h1 }), Some(&EnqueueOptions { max_attempts: 1, available_at: None, idempotency_key: None })).await.unwrap();
        let runner = Arc::new(Runner::new(Arc::clone(&queue), vec![]));
        svc.register_worker_handlers(&runner, &srv.data_dir.to_string_lossy());
        drain_queue_once(&runner, &queue, QUEUE_MEDIA).await;
        assert_eq!(scalar::<String>(&pool, "SELECT blob_id::text FROM photo_routes WHERE id = $1::text::uuid", &[&pid]).await, orig_bid);
        assert!(count_where(&pool, "failed_jobs WHERE job_type = 'photo_rehandle'", &[]).await >= 1);

        // D3-06: Concurrent rehandle_photo calls preserve refcounts and invariants (no deadlock).
        let (c1, c2) = tokio::join!(
            svc.rehandle.rehandle_photo(&pid, &h1),
            svc.rehandle.rehandle_photo(&pid, &h2),
        );
        assert!(c1.is_ok() || c2.is_ok(), "c1={c1:?} c2={c2:?}");
        drain_queue_once(&runner, &queue, QUEUE_DEFAULT).await;

        assert_invariants_ok(&pool).await;
        srv.shutdown().await;
    })
    .await;
}

/// 30. `D9-16`: `POST /api/v1/shares/{slug}/like` is idempotent (sending twice sequentially
/// and concurrently stays `liked: true`, `likes_count: 1`); `/unlike` stays `false`, `0`.
#[tokio::test]
async fn idem_media_05_d9_16_share_like_send_twice_stays_liked() {
    with_temp_db("idem_d916", |pool, dsn| async move {
        let srv = setup_installed_server(pool.clone(), dsn, None).await;
        let svc = srv.state.services().unwrap();
        let mut alice = SessionClient::new(&srv.base_url);
        alice
            .register_and_login("d916_a", "d916_a@example.com", "AlicePass!123")
            .await;
        let uid: String = scalar(
            &pool,
            "SELECT id::text FROM users WHERE username = 'd916_a'",
            &[],
        )
        .await;
        let pid = jstr(
            &alice.upload_png("s.png", (12, 34, 56), &[]).await,
            "/data/id",
        );
        let share = svc
            .shares
            .create_share(
                &uid,
                ShareUpsertRequest {
                    title: "D916".into(),
                    photo_ids: Some(vec![pid]),
                    ..Default::default()
                },
            )
            .await
            .unwrap();

        let like_p = format!("/api/v1/shares/{}/like", share.slug);
        let unlike_p = format!("/api/v1/shares/{}/unlike", share.slug);
        let l1 = alice.post_ok(&like_p, json!({})).await;
        let l2 = alice.post_ok(&like_p, json!({})).await;
        assert_eq!(
            (
                l1["data"]["liked"].as_bool(),
                l1["data"]["likes_count"].as_i64()
            ),
            (Some(true), Some(1))
        );
        assert_eq!(
            (
                l2["data"]["liked"].as_bool(),
                l2["data"]["likes_count"].as_i64()
            ),
            (Some(true), Some(1))
        );
        let (c1, c2, c3) = tokio::join!(
            alice.post_ok(&like_p, json!({})),
            alice.post_ok(&like_p, json!({})),
            alice.post_ok(&like_p, json!({})),
        );
        for v in [c1, c2, c3] {
            assert_eq!(
                (
                    v["data"]["liked"].as_bool(),
                    v["data"]["likes_count"].as_i64()
                ),
                (Some(true), Some(1))
            );
        }
        assert_eq!(
            count_where(
                &pool,
                "likes WHERE target_id = $1::text::uuid",
                &[&share.id]
            )
            .await,
            1
        );

        let u1 = alice.post_ok(&unlike_p, json!({})).await;
        let u2 = alice.post_ok(&unlike_p, json!({})).await;
        assert_eq!(
            (
                u1["data"]["liked"].as_bool(),
                u1["data"]["likes_count"].as_i64()
            ),
            (Some(false), Some(0))
        );
        assert_eq!(
            (
                u2["data"]["liked"].as_bool(),
                u2["data"]["likes_count"].as_i64()
            ),
            (Some(false), Some(0))
        );
        assert_eq!(
            count_where(
                &pool,
                "likes WHERE target_id = $1::text::uuid",
                &[&share.id]
            )
            .await,
            0
        );

        assert_invariants_ok(&pool).await;
        srv.shutdown().await;
    })
    .await;
}

/// 31. `D10-05`: `OpsService::mark_notification_read` on a cold (DuckLake) notification is
/// serialized by `omi:cold_notif:{uid}` and inserts strictly 1 `notifications_hot` row +
/// 1 tombstone across concurrent and repeated calls.
#[tokio::test]
async fn idem_media_06_d10_05_mark_cold_read_idempotent() {
    with_temp_db("idem_d1005", |pool, dsn| async move {
        let srv = setup_installed_server(pool.clone(), dsn, None).await;
        let svc = srv.state.services().unwrap();
        let mut alice = SessionClient::new(&srv.base_url);
        alice.register_and_login("d1005_a", "d1005_a@example.com", "AlicePass!123").await;
        let uid: Uuid = scalar(&pool, "SELECT id FROM users WHERE username = 'd1005_a'", &[]).await;
        let uid_s = uid.to_string();

        // Install lightweight mock cold table + v_notifications view in isolated DB
        // (avoids mutating pre-existing ducklake_cold.notifications when DuckLake extension is enabled).
        pool.get().await.unwrap().batch_execute(
            "CREATE SCHEMA IF NOT EXISTS ducklake_catalog; \
             CREATE TABLE IF NOT EXISTS ducklake_catalog.tombstones (table_name VARCHAR(64) NOT NULL, row_id UUID NOT NULL, superseded_before TIMESTAMPTZ NOT NULL, created_at TIMESTAMPTZ NOT NULL DEFAULT now(), PRIMARY KEY (table_name, row_id)); \
             CREATE TABLE IF NOT EXISTS public.mock_cold_notifications (LIKE notifications_hot); \
             CREATE OR REPLACE VIEW v_notifications AS \
               SELECT h.*, true AS is_hot FROM notifications_hot h \
               UNION ALL \
               SELECT c.*, false AS is_hot FROM public.mock_cold_notifications c \
               WHERE NOT EXISTS (SELECT 1 FROM ducklake_catalog.tombstones t WHERE t.table_name = 'notifications' AND t.row_id = c.id);",
        ).await.unwrap();
        let cold_nid = Uuid::now_v7();
        exec_sql(
            &pool,
            "INSERT INTO public.mock_cold_notifications (id, user_id, type, data, read_at, created_at) \
             VALUES ($1, $2, 'system', '{\"msg\":\"cold\"}'::jsonb, NULL, now() - interval '90 days')",
            &[&cold_nid, &uid],
        )
        .await;
        let nid_s = cold_nid.to_string();

        let (r1, r2, r3, r4) = tokio::join!(
            svc.ops.mark_notification_read(&uid_s, &nid_s),
            svc.ops.mark_notification_read(&uid_s, &nid_s),
            svc.ops.mark_notification_read(&uid_s, &nid_s),
            svc.ops.mark_notification_read(&uid_s, &nid_s),
        );
        r1.unwrap();
        r2.unwrap();
        r3.unwrap();
        r4.unwrap();
        svc.ops.mark_notification_read(&uid_s, &nid_s).await.unwrap();
        assert_eq!(count_where(&pool, "notifications_hot WHERE id = $1 AND read_at IS NOT NULL", &[&cold_nid]).await, 1);
        assert_eq!(count_where(&pool, "ducklake_catalog.tombstones WHERE table_name = 'notifications' AND row_id = $1", &[&cold_nid]).await, 1);
        assert_eq!(svc.ops.mark_all_notifications_read(&uid_s).await.unwrap(), 0);

        srv.shutdown().await;
    })
    .await;
}

/// 32. `D1-01`..`D1-04`: upload `Idempotency-Key` hashes `sha256` (two distinct PNGs of
/// identical byte length conflict with `409 IDEMPOTENCY_CONFLICT`), precheck rejects wrong
/// `size_bytes`, and guests behind a shared IP do NOT replay another guest's `PhotoDTO`.
#[tokio::test]
async fn idem_media_07_d1_01_04_upload_idem_sha256_mismatch_and_guest_isolation() {
    with_temp_db("idem_d101", |pool, dsn| async move {
        let srv = setup_installed_server(pool.clone(), dsn, None).await;
        let svc = srv.state.services().unwrap();
        let mut alice = SessionClient::new(&srv.base_url);
        alice.register_and_login("d101_a", "d101_a@example.com", "AlicePass!123").await;

        let png_a = build_test_png(10, 20, 30);
        let png_b = (1u8..=255)
            .flat_map(|x| (0u8..=15).map(move |y| build_test_png(10 ^ x, 20 ^ y, 30)))
            .find(|p| p.len() == png_a.len() && p != &png_a)
            .expect("equal-length distinct png");
        assert_eq!(png_a.len(), png_b.len());

        let (st1, u1) = upload_bytes_idempotent_raw(&alice, "same.png", png_a.clone(), &[("visibility", "public")], "up-sha-1").await;
        assert_eq!(st1, StatusCode::CREATED, "{u1}");
        let (st2, u2) = upload_bytes_idempotent_raw(&alice, "same.png", png_b.clone(), &[("visibility", "public")], "up-sha-1").await;
        assert_eq!(st2, StatusCode::CONFLICT, "{u2}");
        assert_eq!(u2["code"].as_str(), Some("IDEMPOTENCY_CONFLICT"));

        // Precheck with matching sha256 but mismatched size_bytes must NOT attach as a hit.
        let pre = alice.post_idempotent("/api/v1/upload/precheck", "pre-sz-1", &json!({
            "sha256": crypto::sha256_hex(&png_a),
            "size_bytes": (png_a.len() + 1) as i64,
            "original_name": "same.png",
            "visibility": "public"
        })).await;
        if pre.status().is_success() {
            let pv: Value = pre.json().await.unwrap();
            assert_ne!(pv["data"]["hit"].as_bool(), Some(true), "precheck hit with wrong size_bytes: {pv}");
        }

        // D1-04: enable guest upload and verify two guests sharing 127.0.0.1 + same Idempotency-Key do not cross-replay.
        let sid: String = scalar(&pool, "SELECT id::text FROM storages ORDER BY created_at ASC LIMIT 1", &[]).await;
        let guest_gid: Option<String> = pool.q_opt_val("SELECT id::text FROM groups WHERE is_guest = true LIMIT 1", &[]).await.unwrap();
        if let Some(ggid) = guest_gid {
            exec_sql(&pool, "INSERT INTO group_storages (group_id, storage_id) VALUES ($1::text::uuid, $2::text::uuid) ON CONFLICT DO NOTHING", &[&ggid, &sid]).await;
            exec_sql(&pool, "UPDATE groups SET options = COALESCE(options, '{}'::jsonb) || '{\"max_file_size_bytes\":10485760,\"allowed_extensions\":[\"png\"]}'::jsonb WHERE id = $1::text::uuid", &[&ggid]).await;
            svc.settings.invalidate("group:*");
            let (mut g1, mut g2) = (SessionClient::new(&srv.base_url), SessionClient::new(&srv.base_url));
            g1.fetch_csrf().await;
            g2.fetch_csrf().await;
            let (gs1, gv1) = upload_bytes_idempotent_raw(&g1, "g1.png", png_a, &[], "guest-nat-k1").await;
            let (gs2, gv2) = upload_bytes_idempotent_raw(&g2, "g2.png", png_b, &[], "guest-nat-k1").await;
            if gs1 == StatusCode::CREATED && gs2 == StatusCode::CREATED {
                assert_ne!(jstr(&gv1, "/data/id"), jstr(&gv2, "/data/id"), "D1-04: guest replay leaked across NAT IP");
            } else if gs1 == StatusCode::CREATED {
                assert_ne!(gv2.pointer("/data/id"), gv1.pointer("/data/id"));
            }
        }

        assert_invariants_ok(&pool).await;
        srv.shutdown().await;
    })
    .await;
}

/// 33. `D8-07` & `F-02`: `ai_task` `tags` uses `job_effect_ledger` (retry after `failed` does
/// not re-call vision API); `confirm_violation` sent twice / concurrently does not double-decrement
/// refcounts and blocks subsequent `restore_violation`.
#[tokio::test]
async fn idem_media_08_d8_07_ai_tags_ledger_and_f02_violation_guard() {
    with_temp_db("idem_d807", |pool, dsn| async move {
        let srv = setup_installed_server(pool.clone(), dsn, None).await;
        let svc = srv.state.services().unwrap();
        let (ai_svc, cipher) = (svc.ai_tasks.as_ref().unwrap(), svc.cipher.as_ref().unwrap());

        let calls = Arc::new(AtomicUsize::new(0));
        let cc = Arc::clone(&calls);
        let (ai_url, ai_h) = spawn_router(Router::new().route("/v1/chat/completions", post(move || {
            let cc = Arc::clone(&cc);
            async move { cc.fetch_add(1, Ordering::SeqCst); (StatusCode::OK, axum::Json(json!({ "choices": [{ "message": { "content": "[\"tree\"]" } }] }))) }
        }))).await;
        let ai_id = insert_driver(&pool, cipher, DRIVER_CATEGORY_AI, "openai_compat", "AI D807", &json!({ "api_url": format!("{ai_url}/v1"), "api_key": "k", "vision_model": "gpt-4o-mini" }), true).await;

        let mut alice = SessionClient::new(&srv.base_url);
        alice.register_and_login("d807_a", "d807_a@example.com", "AlicePass!123").await;
        let pid = jstr(&alice.upload_png("t.png", (20, 60, 100), &[]).await, "/data/id");
        let tid = jstr(&alice.req_json(Method::POST, "/api/v1/user/ai/tags", Some(json!({ "photo_id": &pid, "driver_id": &ai_id })), StatusCode::ACCEPTED).await, "/data/task/id");
        assert_eq!(ai_svc.process_task(&tid, "").await.unwrap().status, AI_TASK_STATUS_COMPLETED);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        exec_sql(&pool, "UPDATE ai_tasks_hot SET status = 'failed' WHERE id = $1::text::uuid", &[&tid]).await;
        assert_eq!(ai_svc.process_task(&tid, "").await.unwrap().status, AI_TASK_STATUS_COMPLETED);
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        // F-02: create a pending violation via apply_verdict, then confirm concurrently twice.
        let scan_id = insert_driver(&pool, cipher, DRIVER_CATEGORY_SCAN, "nsfwjs", "S F02", &json!({}), false).await;
        let pol = ScanPolicy { driver_id: scan_id, provider: "nsfwjs".into(), mode: MODE_ASYNC.into(), suspect_action: "review".into(), blocked_action: BLOCKED_ACTION_QUARANTINE.into(), ..Default::default() };
        let res = ScanResult { verdict: Verdict::Blocked, reason: "test".into(), confidence: 0.99, raw: None };
        assert_eq!(svc.moderation.apply_verdict(&pid, &pol, &res).await.unwrap(), SCAN_STATUS_BLOCKED);
        let vid: String = scalar(&pool, "SELECT id::text FROM violations_hot WHERE photo_id = $1::text::uuid LIMIT 1", &[&pid]).await;
        let (r1, r2) = tokio::join!(
            svc.moderation.confirm_violation(&vid),
            svc.moderation.confirm_violation(&vid),
        );
        assert!(r1.is_ok() || r2.is_ok(), "r1={r1:?} r2={r2:?}");
        svc.moderation.confirm_violation(&vid).await.unwrap();
        let rst_err = svc.moderation.restore_violation(&vid, false).await.unwrap_err();
        assert_eq!((rst_err.status, rst_err.code.as_str()), (409, "VIOLATION_ALREADY_REVIEWED"));

        assert_invariants_ok(&pool).await;
        ai_h.abort();
        srv.shutdown().await;
    })
    .await;
}

/// 34. `D10-06`: `flush_access_log_batch` deduplicates duplicate `batch_id` (both
/// sequentially and concurrently), keeping `photo_access_logs_hot` and
/// `billing_usage_rollups_hot` exact; `HEAD /i/{short_key}` records `bytes_sent == 0`.
#[tokio::test]
async fn idem_media_09_d10_06_access_log_batch_dedup_and_head_zero_bytes() {
    with_temp_db("idem_d1006", |pool, dsn| async move {
        let srv = setup_installed_server(pool.clone(), dsn, None).await;
        let svc = srv.state.services().unwrap();
        let mut alice = SessionClient::new(&srv.base_url);
        alice.register_and_login("d1006_a", "d1006_a@example.com", "AlicePass!123").await;
        let up = alice.upload_png("log.png", (55, 66, 77), &[("visibility", "public")]).await;
        let pid: Uuid = jstr(&up, "/data/id").parse().unwrap();
        let sid: Uuid = jstr(&up, "/data/storage_id").parse().unwrap();
        let uid: Uuid = scalar(&pool, "SELECT id FROM users WHERE username = 'd1006_a'", &[]).await;
        let gid: Uuid = scalar(&pool, "SELECT id FROM groups WHERE is_default = true LIMIT 1", &[]).await;
        let sk = jstr(&up, "/data/short_key");

        let batch_id = Uuid::now_v7();
        let entries = vec![
            omi_server::access_log::AccessLogEntry {
                accessed_at: Utc::now(),
                photo_id: pid,
                user_id: Some(uid),
                group_id: Some(gid),
                storage_id: sid,
                bytes_sent: 12_345,
                referer_domain: "example.com".into(),
                status_code: 200,
                client_ip: "203.0.113.10".into(),
                is_cloud_processed: false,
            },
            omi_server::access_log::AccessLogEntry {
                accessed_at: Utc::now(),
                photo_id: pid,
                user_id: Some(uid),
                group_id: Some(gid),
                storage_id: sid,
                bytes_sent: 655,
                referer_domain: "example.com".into(),
                status_code: 200,
                client_ip: "203.0.113.10".into(),
                is_cloud_processed: false,
            },
        ];

        // Concurrent replay of the exact same batch_id: strictly 1 returns Ok(true), others Ok(false).
        let (r1, r2, r3) = tokio::join!(
            omi_server::access_log::flush_access_log_batch(&pool, batch_id, &entries),
            omi_server::access_log::flush_access_log_batch(&pool, batch_id, &entries),
            omi_server::access_log::flush_access_log_batch(&pool, batch_id, &entries),
        );
        let applied = [r1.unwrap(), r2.unwrap(), r3.unwrap()]
            .into_iter()
            .filter(|b| *b)
            .count();
        assert_eq!(applied, 1, "D10-06: duplicate batch_id applied {applied} times");
        assert!(!omi_server::access_log::flush_access_log_batch(&pool, batch_id, &entries).await.unwrap());
        assert_eq!(count_where(&pool, "access_log_batches WHERE batch_id = $1", &[&batch_id]).await, 1);
        assert_eq!(count_where(&pool, "photo_access_logs_hot WHERE photo_id = $1", &[&pid]).await, 2);
        let (bytes_out, req_cnt): (i64, i64) = pool
            .q_one(
                "SELECT COALESCE(SUM(bytes_out), 0)::bigint, COALESCE(SUM(request_count), 0)::bigint \
                 FROM billing_usage_rollups_hot WHERE storage_id = $1 AND user_id = $2",
                &[&sid, &uid],
            )
            .await
            .map(|r| (r.get(0), r.get(1)))
            .unwrap();
        assert_eq!((bytes_out, req_cnt), (13_000, 2));

        // HEAD /i/{sk} must log bytes_sent == 0 (never full object size).
        let head_resp = plain_client()
            .head(format!("{}/i/{sk}.png", srv.base_url))
            .send()
            .await
            .unwrap();
        assert_eq!(head_resp.status(), StatusCode::OK);
        svc.access_log.flush().await;
        let head_bytes: i64 = scalar(
            &pool,
            "SELECT COALESCE(SUM(bytes_sent), 0)::bigint FROM photo_access_logs_hot WHERE photo_id = $1",
            &[&pid],
        )
        .await;
        assert_eq!(head_bytes, 13_000, "HEAD request must log 0 bytes_sent");

        assert_invariants_ok(&pool).await;
        srv.shutdown().await;
    })
    .await;
}
