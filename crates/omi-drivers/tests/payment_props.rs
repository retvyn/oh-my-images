mod common;

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64_STD;
use chrono::{TimeDelta, Utc};
use omi_drivers::error::DriverError;
use omi_drivers::http::{
    is_metadata_hostname, is_metadata_or_link_local_ip, is_private_or_special_ip,
    validate_target_url,
};
use omi_drivers::oauth::{extract_dot_path, generate_pkce, verify_pkce_s256};
use omi_drivers::payment::{
    PayInitRequest, PaymentGateway, VERIFY_STATUS_CLOSED, VERIFY_STATUS_FAILED,
    VERIFY_STATUS_IGNORED, VERIFY_STATUS_PAID, VERIFY_STATUS_PENDING, WebhookRequest,
    alipay_sign_string, build as build_payment, convert_cents_with_exchange_rate, epay_md5_sign,
    format_cents_yuan, parse_decimal_amount_to_cents, unionpay_sign_string,
    verify_unix_timestamp_window_at,
};
use omi_drivers::util::{
    SECRET_MASK_SENTINEL, hmac_sha256, is_driver_secret_key, mask_driver_options,
    merge_driver_secrets, rsa_sha256_sign_b64, sha256_hex,
};
use proptest::prelude::*;
use rsa::PrivateKey as RsaPrivateKey;
use rsa::pkcs1::EncodeRsaPrivateKey;
use rsa::pkcs8::EncodePublicKey;
use serde_json::{Map, json};
use url::Url;

use crate::common::{
    MockResponse, MockServer, generate_test_x509_cert_pem, kv, opts, test_rsa_keys,
};

fn prop_cfg(local_cases: u32) -> ProptestConfig {
    let cases = std::env::var("PROPTEST_CASES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(local_cases);
    ProptestConfig {
        cases,
        failure_persistence: None,
        ..ProptestConfig::default()
    }
}

async fn sig_err_contains(gw: &dyn PaymentGateway, req: &WebhookRequest, needle: &str) {
    match gw.verify_webhook(req).await {
        Err(DriverError::InvalidSignature(msg)) => {
            assert!(msg.contains(needle), "expected {needle:?} in {msg:?}");
        }
        other => panic!("expected InvalidSignature containing {needle:?}, got {other:?}"),
    }
}

async fn sig_err(gw: &dyn PaymentGateway, req: &WebhookRequest) {
    assert!(matches!(
        gw.verify_webhook(req).await,
        Err(DriverError::InvalidSignature(_))
    ));
}

fn priv_pem(k: &RsaPrivateKey) -> String {
    k.to_pkcs1_pem(rsa::pkcs1::LineEnding::LF)
        .expect("p")
        .to_string()
}

fn mk_cert(
    s: u64,
    sub: &str,
    iss: &str,
    pk: &RsaPrivateKey,
    sk: &RsaPrivateKey,
    ca: bool,
) -> String {
    generate_test_x509_cert_pem(s, sub, iss, &pk.to_public_key(), sk, ca)
}

fn pay_req(pno: &str, cents: i64, cur: &str) -> PayInitRequest {
    PayInitRequest {
        payment_no: pno.into(),
        subject: "Pro".into(),
        amount_cents: cents,
        currency: cur.into(),
        notify_url: "https://omi.example/n".into(),
        return_url: "https://omi.example/r".into(),
        ..Default::default()
    }
}

proptest! {
    #![proptest_config(prop_cfg(96))]

    #[test]
    fn prop_payment_decimal_and_exchange_rate_rounding_safety(
        cents in 0i64..=1_000_000_000i64,
        cents_hi in 0i64..=1_000_000_000i64,
        pad in "[ \t]{0,2}",
        mode in 0u8..=2u8,
        rate_bps in 1u32..=100_000u32,
    ) {
        let fmt = format_cents_yuan(cents);
        prop_assert_eq!(parse_decimal_amount_to_cents(&fmt).expect("rt"), cents);
        let (s, exp) = if mode == 1 && cents % 10 == 0 {
            (format!("{pad}{}.{}{pad}", cents / 100, (cents % 100) / 10), cents)
        } else if mode == 2 {
            (format!("{pad}{}{pad}", cents / 100), (cents / 100) * 100)
        } else {
            (format!("{pad}{fmt}{pad}"), cents)
        };
        prop_assert_eq!(parse_decimal_amount_to_cents(&s).expect("dec"), exp);

        let rate = f64::from(rate_bps) / 10_000.0;
        let ro = opts(json!({"exchange_rate": rate}));
        let (lo, hi) = (cents.min(cents_hi), cents.max(cents_hi));
        let (c_lo, c_hi) = (convert_cents_with_exchange_rate(lo, &ro), convert_cents_with_exchange_rate(hi, &ro));
        prop_assert!(c_lo <= c_hi, "monotonicity: {lo}->{c_lo}, {hi}->{c_hi} rate={rate}");
        if lo > 0 { prop_assert!(c_lo >= 1); } else { prop_assert_eq!(c_lo, 0); }
        prop_assert_eq!(convert_cents_with_exchange_rate(-lo, &ro), 0);
        for fb in [json!(0.0), json!(-2.5), json!("NaN"), json!("inf"), json!(1.0)] {
            prop_assert_eq!(convert_cents_with_exchange_rate(lo, &opts(json!({"exchange_rate": fb}))), lo.max(0));
        }
        if lo > 0 {
            prop_assert_eq!(convert_cents_with_exchange_rate(lo, &opts(json!({"exchange_rate": 1e300}))), i64::MAX);
            prop_assert_eq!(convert_cents_with_exchange_rate(lo, &opts(json!({"exchange_rate": 1e-12}))), 1);
        }
    }

    #[test]
    fn prop_ssrf_blocks_mapped_cgnat_metadata_and_redirect_pivots(
        a in any::<u8>(), b in any::<u8>(), sub in "[a-z0-9]{1,8}", port in 1024u16..65000u16,
    ) {
        let (ab, ll) = (u16::from_be_bytes([a, b]), u16::from_be_bytes([169, 254]));
        let (cgnat, meta4, lo4) = (Ipv4Addr::new(100, 64 + (a % 64), b, 1), Ipv4Addr::new(169, 254, a, b), Ipv4Addr::new(127, a, b, 1));
        let v6 = |s: [u16; 8]| IpAddr::V6(Ipv6Addr::from(s));
        let (a16, b16) = (u16::from(a), u16::from(b).max(1));
        let priv_ips = [
            IpAddr::V4(lo4), IpAddr::V4(Ipv4Addr::new(10, a, b, 1)),
            IpAddr::V4(Ipv4Addr::new(172, 16 + (a % 16), b, 1)), IpAddr::V4(Ipv4Addr::new(192, 168, a, b)),
            IpAddr::V4(cgnat), IpAddr::V4(meta4), IpAddr::V6(Ipv6Addr::LOCALHOST),
            IpAddr::V6(lo4.to_ipv6_mapped()), IpAddr::V6(meta4.to_ipv6_mapped()), IpAddr::V6(cgnat.to_ipv6_mapped()),
            v6([0xfe80, 0, 0, 0, 0, 0, a16, b16]), v6([0xfc00, 0, 0, 0, 0, 0, a16, b16]),
            v6([0x0064, 0xff9b, 0, 0, 0, 0, ll, ab]), v6([0x2002, ll, ab, 0, 0, 0, 0, 1]),
            v6([0x2001, 0, 0, 0, 0, 0, ab, 1]),
        ];
        for ip in priv_ips { prop_assert!(is_private_or_special_ip(ip), "{ip}"); }
        for ip in [IpAddr::V4(meta4), IpAddr::V4(cgnat), IpAddr::V6(meta4.to_ipv6_mapped()), v6([0xfd00, 0x0ec2, 0, 0, 0, 0, 0, 0x0254])] {
            prop_assert!(is_metadata_or_link_local_ip(ip));
        }
        for host in [format!("{sub}.metadata.google.internal"), format!("{sub}.metadata.goog"), format!("{sub}.instance-data"), "metadata.azure.internal".into()] {
            prop_assert!(is_metadata_hostname(&host));
            let u = Url::parse(&format!("http://{host}/")).expect("u");
            prop_assert!(validate_target_url(&u, false, &[]).is_err());
        }
        let allow = vec![format!("127.0.0.1:{port}"), format!("api.example.com:{port}")];
        let p2 = if port == 65000 { 1024 } else { port + 1 };
        for bad in [format!("http://127.0.0.1:{p2}/"), format!("https://api.example.com:{p2}/"), format!("http://[::ffff:127.0.0.1]:{port}/")] {
            let u = Url::parse(&bad).expect("u");
            prop_assert!(validate_target_url(&u, true, &allow).is_err());
        }
        // CE-H1 regression: metadata/link-local IPs & metadata hostnames MUST be blocked even when
        // explicitly present in `allow_hosts` (previously bypassed via `SafeHttpClient::for_endpoints`).
        for meta_url in [
            format!("http://{meta4}:{port}/latest/meta-data/"),
            format!("http://[{}]:{port}/", meta4.to_ipv6_mapped()),
            format!("http://[fd00:ec2::254]:{port}/latest/meta-data/"),
            format!("http://{sub}.metadata.google.internal:{port}/"),
        ] {
            let u = Url::parse(&meta_url).expect("meta url");
            let self_allow = vec![format!("{}:{port}", u.host_str().expect("host"))];
            prop_assert!(
                validate_target_url(&u, true, &self_allow).is_err()
                    && validate_target_url(&u, false, &self_allow).is_err(),
                "CE-H1 bypass: allow_hosts permitted metadata target {meta_url}"
            );
        }
        let ok = Url::parse(&format!("http://127.0.0.1:{port}/ok")).expect("u");
        prop_assert!(validate_target_url(&ok, true, &allow).is_ok());
        // Decimal IP (2130706433 = 127.0.0.1), userinfo confusion, and non-http schemes must fail.
        for evil_url in [
            format!("http://2130706433:{port}/"),
            format!("http://public.example.com@127.0.0.1:{p2}/"),
            format!("http://{sub}.example.com@169.254.169.254/latest"),
            "file:///etc/passwd".into(),
            "gopher://127.0.0.1:6379/_INFO".into(),
        ] {
            let u = Url::parse(&evil_url).expect("evil url");
            prop_assert!(validate_target_url(&u, true, &[]).is_err(), "{evil_url}");
        }
    }

    #[test]
    fn prop_payment_tamper_timestamp_window_and_pkce(
        amt in 1i64..=9_999_999i64, sfx in "[A-Z0-9]{4,12}", sec in "[a-zA-Z0-9]{8,24}", skew in -1000i64..=1000i64,
    ) {
        let (ord, gw, money) = (format!("ORD_{sfx}"), format!("GW_{sfx}"), format_cents_yuan(amt));
        let mut p = kv(&[("pid", "1001"), ("out_trade_no", &ord), ("trade_no", &gw), ("trade_status", "TRADE_SUCCESS"), ("money", &money)]);
        p.insert("sign".into(), epay_md5_sign(&p, &sec));
        let mut t = p.clone();
        t.insert("money".into(), format_cents_yuan(amt + 1));
        prop_assert_ne!(&t["sign"], &epay_md5_sign(&t, &sec));

        // Alipay & UnionPay canonical sign strings ignore signature keys and mutate on any value tamper.
        let mut ali_a = kv(&[("out_trade_no", &ord), ("total_amount", &money), ("sign", "ignored"), ("sign_type", "RSA2")]);
        let mut ali_b = ali_a.clone();
        ali_b.insert("sign".into(), "different".into());
        prop_assert_eq!(alipay_sign_string(&ali_a, true), alipay_sign_string(&ali_b, true));
        ali_a.insert("total_amount".into(), format_cents_yuan(amt + 1));
        prop_assert_ne!(alipay_sign_string(&ali_a, true), alipay_sign_string(&ali_b, true));

        let mut up_a = kv(&[("orderId", &ord), ("txnAmt", &amt.to_string()), ("signature", "ignored")]);
        let mut up_b = up_a.clone();
        up_b.insert("signature".into(), "other".into());
        prop_assert_eq!(unionpay_sign_string(&up_a), unionpay_sign_string(&up_b));
        up_a.insert("txnAmt".into(), (amt + 1).to_string());
        prop_assert_ne!(unionpay_sign_string(&up_a), unionpay_sign_string(&up_b));

        // Stripe HMAC-SHA256 signature tamper detection.
        let now = 1_750_000_000i64;
        let payload = format!("{{\"id\":\"{ord}\",\"amount\":{amt}}}");
        let sig_good = hex::encode(hmac_sha256(sec.as_bytes(), format!("{now}.{payload}").as_bytes()));
        let sig_tampered = hex::encode(hmac_sha256(sec.as_bytes(), format!("{now}.{payload} ").as_bytes()));
        prop_assert_ne!(sig_good, sig_tampered);

        prop_assert_eq!(verify_unix_timestamp_window_at(&(now + skew).to_string(), now, 300).is_ok(), skew.abs() <= 300);
        let (v, c) = generate_pkce();
        let bad_v = format!("{v}x");
        prop_assert!(verify_pkce_s256(&v, &c) && !verify_pkce_s256(&bad_v, &c));
    }

    /// B15 & B24: Malformed decimals rejected + OAuth `extract_dot_path` preserves `0` and 64-bit integer precision.
    #[test]
    fn prop_invalid_decimal_amounts_and_oauth_dotpath_exact(
        whole in 0u64..=999_999u64,
        extra_frac in "[0-9]{3,6}",
        sign in prop::sample::select(vec!["-", "+"]),
        uid_i64 in any::<i64>(),
        uid_u64 in prop_oneof![Just(0u64), Just(9_007_199_254_740_993u64), any::<u64>()],
        k1 in "[a-z]{1,8}",
        k2 in "[a-z]{1,8}",
    ) {
        for bad in [
            format!("{sign}{whole}.00"),
            format!("{whole}.{extra_frac}"),
            format!("{whole}."),
            format!("{whole}.1.2"),
            format!("{whole}e2"),
            "99999999999999999999.99".into(),
            String::new(),
        ] {
            prop_assert!(parse_decimal_amount_to_cents(&bad).is_err(), "{bad:?}");
        }
        let path = format!("{k1}.{k2}");
        let obj_u = json!({ k1.clone(): { k2.clone(): uid_u64 } });
        prop_assert_eq!(extract_dot_path(&obj_u, &path), Some(uid_u64.to_string()));
        let obj_i = json!({ k1.clone(): { k2.clone(): uid_i64 } });
        prop_assert_eq!(extract_dot_path(&obj_i, &path), Some(uid_i64.to_string()));
        let obj_zero = json!({ k1: { k2: 0 } });
        prop_assert_eq!(extract_dot_path(&obj_zero, &path), Some("0".to_string()));
    }

    /// B11: Driver option masking hides all secret keys and `merge_driver_secrets` preserves or rotates safely.
    #[test]
    fn prop_driver_secret_mask_and_merge_safety(
        old_sec in "[A-Za-z0-9_]{1,24}",
        new_sec in "[A-Za-z0-9_]{1,24}",
        pub_val in "[a-z0-9.-]{1,20}",
        sec_key in prop::sample::select(vec![
            "api_key", "secret_key", "access_key_secret", "password",
            "server_token", "private_key_pem", "webhook_secret", "sign_key_pem", "app_key", "key",
        ]),
        pub_key in prop::sample::select(vec![
            "access_key_id", "access_key", "secret_id", "api_url", "token_endpoint", "alipay_public_key_pem",
        ]),
    ) {
        prop_assert!(is_driver_secret_key(sec_key) && !is_driver_secret_key(pub_key));
        let mut ex = Map::new();
        ex.insert(sec_key.into(), json!(old_sec));
        ex.insert(pub_key.into(), json!("orig-pub"));

        let masked = mask_driver_options(&ex);
        prop_assert_eq!(masked[sec_key].as_str(), Some(SECRET_MASK_SENTINEL));
        prop_assert_eq!(masked[pub_key].as_str(), Some("orig-pub"));

        let mut keep_sentinel = Map::new();
        keep_sentinel.insert(sec_key.into(), json!(SECRET_MASK_SENTINEL));
        keep_sentinel.insert(pub_key.into(), json!(pub_val));
        let merged = merge_driver_secrets(&ex, &keep_sentinel);
        prop_assert_eq!(merged[sec_key].as_str(), Some(old_sec.as_str()));
        prop_assert_eq!(merged[pub_key].as_str(), Some(pub_val.as_str()));

        let mut keep_empty = Map::new();
        keep_empty.insert(sec_key.into(), json!(""));
        let merged_empty = merge_driver_secrets(&ex, &keep_empty);
        prop_assert_eq!(merged_empty[sec_key].as_str(), Some(old_sec.as_str()));

        if new_sec != SECRET_MASK_SENTINEL {
            let mut rot = Map::new();
            rot.insert(sec_key.into(), json!(new_sec));
            let merged_rot = merge_driver_secrets(&ex, &rot);
            prop_assert_eq!(merged_rot[sec_key].as_str(), Some(new_sec.as_str()));
        }
    }
}

#[tokio::test]
async fn payment_webhooks_binding_mismatch_and_anti_tamper_all_six_gateways() {
    let now = Utc::now();
    let ts_now = now.timestamp().to_string();
    let ts_old = (now.timestamp() - 600).to_string();
    let cst_now = now + TimeDelta::seconds(8 * 3600);
    let cst_old = cst_now - TimeDelta::seconds(3600);
    let ali_ts_now = cst_now.format("%Y-%m-%d %H:%M:%S").to_string();
    let ali_ts_old = cst_old.format("%Y-%m-%d %H:%M:%S").to_string();
    let up_ts_now = cst_now.format("%Y%m%d%H%M%S").to_string();
    let up_ts_old = cst_old.format("%Y%m%d%H%M%S").to_string();
    let [rk, mk, lk, rogue] = test_rsa_keys();
    let (priv_key, bad_key) = (rk, mk);
    let (ppem, pub_pem) = (
        priv_pem(priv_key),
        priv_key
            .to_public_key()
            .to_public_key_pem(rsa::pkcs8::LineEnding::LF)
            .expect("pub"),
    );

    // 1. Alipay RSA2
    let ali = build_payment(
        "alipay",
        &opts(
            json!({"app_id": "ali-1", "private_key_pem": ppem, "alipay_public_key_pem": pub_pem}),
        ),
    )
    .expect("ali");
    let ai = ali.initiate(&pay_req("P1", 1990, "")).await.expect("init");
    assert!(
        ai.pay_url.contains("openapi.alipay.com/gateway.do?")
            && ai.pay_url.contains("sign_type=RSA2")
    );
    let mk_ali = |app: &str, st: &str, amt: &str, ntime: Option<&str>, k: &RsaPrivateKey| {
        let mut p = kv(&[
            ("app_id", app),
            ("out_trade_no", "P1"),
            ("trade_no", "G1"),
            ("trade_status", st),
        ]);
        if let Some(nt) = ntime {
            p.insert("notify_time".into(), nt.into());
        }
        if !amt.is_empty() {
            p.insert("total_amount".into(), amt.into());
        }
        let s = alipay_sign_string(&p, true);
        p.insert(
            "sign".into(),
            rsa_sha256_sign_b64(k, s.as_bytes()).expect("s"),
        );
        p.insert("sign_type".into(), "RSA2".into());
        WebhookRequest::from_form_params(&p)
    };
    let v = ali
        .verify_webhook(&mk_ali(
            "ali-1",
            "TRADE_SUCCESS",
            "19.90",
            Some(&ali_ts_now),
            priv_key,
        ))
        .await
        .expect("paid");
    assert!(v.status == VERIFY_STATUS_PAID && v.actual_cents == 1990 && v.ack_body == "success");
    let vc = ali
        .verify_webhook(&mk_ali(
            "ali-1",
            "TRADE_CLOSED",
            "",
            Some(&ali_ts_now),
            priv_key,
        ))
        .await
        .expect("closed");
    assert!(vc.status == VERIFY_STATUS_CLOSED && vc.actual_cents == 0);
    let vp = ali
        .verify_webhook(&mk_ali(
            "ali-1",
            "WAIT_BUYER_PAY",
            "",
            Some(&ali_ts_now),
            priv_key,
        ))
        .await
        .expect("pending");
    assert_eq!(vp.status, VERIFY_STATUS_PENDING);
    sig_err(
        &*ali,
        &mk_ali(
            "wrong",
            "TRADE_SUCCESS",
            "1.00",
            Some(&ali_ts_now),
            priv_key,
        ),
    )
    .await;
    sig_err(
        &*ali,
        &mk_ali("ali-1", "TRADE_SUCCESS", "1.00", Some(&ali_ts_now), bad_key),
    )
    .await;
    sig_err_contains(
        &*ali,
        &mk_ali(
            "ali-1",
            "TRADE_SUCCESS",
            "1.00",
            Some(&ali_ts_old),
            priv_key,
        ),
        "outside tolerance window",
    )
    .await;
    sig_err_contains(
        &*ali,
        &mk_ali("ali-1", "TRADE_SUCCESS", "1.00", None, priv_key),
        "missing webhook timestamp",
    )
    .await;

    // 2. WeChat Pay v3
    let api_v3 = "0123456789abcdef0123456789abcdef";
    let wx = build_payment("wechat_v3", &opts(json!({"mch_id": "m1", "app_id": "wx1", "api_v3_key": api_v3, "cert_serial_no": "S1", "private_key_pem": ppem, "platform_cert_pem": pub_pem}))).expect("wx");
    let mk_wx = |pt: &[u8], ts: &str| {
        let pay = Payload {
            msg: pt,
            aad: b"transaction",
        };
        let ct = Aes256Gcm::new_from_slice(api_v3.as_bytes())
            .expect("key")
            .encrypt(&Nonce::from(*b"123456789012"), pay)
            .expect("enc");
        let body = serde_json::to_vec(&json!({"id": "EV-WX-123", "event_type": "TRANSACTION.SUCCESS", "resource": {"algorithm": "AEAD_AES_256_GCM", "nonce": "123456789012", "associated_data": "transaction", "ciphertext": B64_STD.encode(ct)}})).expect("b");
        let msg = format!("{ts}\nN1\n{}\n", String::from_utf8_lossy(&body));
        let sig = rsa_sha256_sign_b64(priv_key, msg.as_bytes()).expect("s");
        let headers = kv(&[
            ("Wechatpay-Timestamp", ts),
            ("Wechatpay-Nonce", "N1"),
            ("Wechatpay-Signature", &sig),
        ]);
        WebhookRequest {
            headers,
            query: String::new(),
            body,
        }
    };
    let wx_req = mk_wx(br#"{"mchid":"m1","appid":"wx1","out_trade_no":"WP1","transaction_id":"WT1","trade_state":"SUCCESS","amount":{"total":990,"currency":"CNY"}}"#, &ts_now);
    let wv = wx.verify_webhook(&wx_req).await.expect("wx");
    assert!(
        wv.status == VERIFY_STATUS_PAID
            && wv.payment_no == "WP1"
            && wv.gateway_trade_no == "WT1"
            && wv.actual_cents == 990
            && wv.raw.get("event_id").and_then(|v| v.as_str()) == Some("EV-WX-123")
    );
    let wv_ign = wx
        .verify_webhook(&mk_wx(br#"{"mchid":"m1","appid":"wx1","out_trade_no":"WP1","transaction_id":"WT1","trade_state":"REFUND","amount":{"total":990,"currency":"CNY"}}"#, &ts_now))
        .await
        .expect("wx ign");
    assert_eq!(wv_ign.status, VERIFY_STATUS_IGNORED);
    let wv_pend = wx
        .verify_webhook(&mk_wx(br#"{"mchid":"m1","appid":"wx1","out_trade_no":"WP1","transaction_id":"WT1","trade_state":"USERPAYING","amount":{"total":990,"currency":"CNY"}}"#, &ts_now))
        .await
        .expect("wx pend");
    assert_eq!(wv_pend.status, VERIFY_STATUS_PENDING);
    // X10: WeChat must reject missing headers and bad signatures before parsing malformed JSON.
    sig_err_contains(
        &*wx,
        &WebhookRequest {
            body: b"{not json".to_vec(),
            ..Default::default()
        },
        "missing Wechatpay headers",
    )
    .await;
    sig_err_contains(
        &*wx,
        &WebhookRequest {
            headers: kv(&[
                ("wechatpay-timestamp", &ts_now),
                ("wechatpay-nonce", "N1"),
                ("wechatpay-signature", "AAAA"),
            ]),
            query: String::new(),
            body: b"{not json".to_vec(),
        },
        "wechat_v3:",
    )
    .await;
    let mut bad_wx = wx_req.clone();
    bad_wx.body.push(b' ');
    sig_err(&*wx, &bad_wx).await;
    sig_err(&*wx, &mk_wx(br#"{"mchid":"m1","out_trade_no":"WP1","trade_state":"SUCCESS","amount":{"total":990}}"#, &ts_old)).await;
    sig_err(&*wx, &mk_wx(br#"{"mchid":"evil","appid":"wx1","out_trade_no":"WP1","trade_state":"SUCCESS","amount":{"total":990}}"#, &ts_now)).await;
    sig_err(&*wx, &mk_wx(br#"{"mchid":"m1","appid":"evil","out_trade_no":"WP1","trade_state":"SUCCESS","amount":{"total":990}}"#, &ts_now)).await;

    // 3. Stripe
    let stripe = build_payment(
        "stripe",
        &opts(json!({"secret_key": "sk_test", "webhook_secret": "whsec_test"})),
    )
    .expect("st");
    let sign_st = |ts: &str, body: &[u8]| {
        let mac = hmac_sha256(b"whsec_test", &[ts.as_bytes(), b".", body].concat());
        let hdr = format!("t={ts},v1=deadbeef,v1={}", hex::encode(mac));
        WebhookRequest {
            headers: kv(&[("Stripe-Signature", &hdr)]),
            query: String::new(),
            body: body.to_vec(),
        }
    };
    let st_body = br#"{"type":"checkout.session.completed","data":{"object":{"id":"cs_1","client_reference_id":"SP1","payment_status":"paid","amount_total":2500,"currency":"usd"}}}"#;
    let sv = stripe
        .verify_webhook(&sign_st(&ts_now, st_body))
        .await
        .expect("st");
    assert!(sv.status == VERIFY_STATUS_PAID && sv.actual_cents == 2500 && sv.payment_no == "SP1");
    sig_err(&*stripe, &sign_st(&ts_old, st_body)).await;
    for (evt, exp) in [
        (
            "checkout.session.async_payment_succeeded",
            VERIFY_STATUS_PAID,
        ),
        (
            "checkout.session.async_payment_failed",
            VERIFY_STATUS_FAILED,
        ),
        ("charge.refunded", VERIFY_STATUS_IGNORED),
    ] {
        let b = serde_json::to_vec(&json!({"type": evt, "data": {"object": {"id": "cs_a", "client_reference_id": "PA1", "amount_total": 1200, "currency": "usd"}}})).expect("j");
        assert_eq!(
            stripe
                .verify_webhook(&sign_st(&ts_now, &b))
                .await
                .expect("async")
                .status,
            exp
        );
    }
    let st_unpaid = br#"{"type":"checkout.session.completed","data":{"object":{"id":"cs_u","client_reference_id":"SPU","payment_status":"unpaid","amount_total":500,"currency":"usd"}}}"#;
    let mut st_low_req = sign_st(&ts_now, st_unpaid);
    let sig_val = st_low_req
        .headers
        .remove("Stripe-Signature")
        .expect("sig hdr");
    st_low_req
        .headers
        .insert("stripe-signature".into(), sig_val);
    assert_eq!(
        stripe
            .verify_webhook(&st_low_req)
            .await
            .expect("unpaid")
            .status,
        VERIFY_STATUS_PENDING
    );

    // 4. Epay
    let epay = build_payment(
        "epay",
        &opts(json!({"api_url": "https://epay.example", "pid": "1001", "key": "ekey"})),
    )
    .expect("ep");
    let mut ep = kv(&[
        ("pid", "1001"),
        ("out_trade_no", "EP1"),
        ("trade_no", "EG1"),
        ("trade_status", "TRADE_SUCCESS"),
        ("money", "5.50"),
    ]);
    ep.insert("sign".into(), epay_md5_sign(&ep, "ekey"));
    let ev = epay
        .verify_webhook(&WebhookRequest::from_form_params(&ep))
        .await
        .expect("ep");
    assert!(ev.status == VERIFY_STATUS_PAID && ev.actual_cents == 550);
    ep.insert("money".into(), "0.01".into());
    sig_err(&*epay, &WebhookRequest::from_form_params(&ep)).await;
    let mut no_pid = kv(&[
        ("out_trade_no", "EP2"),
        ("trade_no", "EG2"),
        ("trade_status", "TRADE_SUCCESS"),
        ("money", "5.50"),
    ]);
    no_pid.insert("sign".into(), epay_md5_sign(&no_pid, "ekey"));
    sig_err(&*epay, &WebhookRequest::from_form_params(&no_pid)).await;

    // 5. PayPal v2 (also verifies OAuth token caching across initiate + verify + capture)
    let verify_ok = Arc::new(AtomicBool::new(true));
    let vok = Arc::clone(&verify_ok);
    let pp_tok_hits = Arc::new(AtomicUsize::new(0));
    let pp_tok_hits_c = Arc::clone(&pp_tok_hits);
    let pp_verify_hits = Arc::new(AtomicUsize::new(0));
    let pp_verify_hits_c = Arc::clone(&pp_verify_hits);
    let pp_cap_req_id: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let pp_cap_req_id_c = Arc::clone(&pp_cap_req_id);
    let pp_srv = MockServer::start(move |r| match r.path.as_str() {
        "/v1/oauth2/token" => {
            pp_tok_hits_c.fetch_add(1, Ordering::SeqCst);
            MockResponse::ok_json(r#"{"access_token":"tok_1","expires_in":3600}"#)
        }
        "/v2/checkout/orders" => MockResponse::ok_json(r#"{"id":"ORD1","links":[{"href":"https://www.sandbox.paypal.com/checkoutnow?token=ORD1","rel":"approve"}]}"#),
        "/v1/notifications/verify-webhook-signature" => {
            pp_verify_hits_c.fetch_add(1, Ordering::SeqCst);
            let raw_s = String::from_utf8_lossy(&r.body);
            if !raw_s.contains(r#""webhook_event":{"#) {
                return MockResponse::status_text(400, "missing raw webhook_event object");
            }
            MockResponse::ok_json(format!(r#"{{"verification_status":"{}"}}"#, if vok.load(Ordering::SeqCst) { "SUCCESS" } else { "FAILURE" }))
        }
        "/v2/checkout/orders/ORD1/capture" => {
            if let Ok(mut g) = pp_cap_req_id_c.lock() {
                *g = r.header("paypal-request-id").map(str::to_owned);
            }
            MockResponse::ok_json(r#"{"id":"ORD1","status":"COMPLETED","purchase_units":[{"custom_id":"PP1","payments":{"captures":[{"id":"CAP1","status":"COMPLETED","amount":{"value":"12.34","currency_code":"USD"}}]}}]}"#)
        }
        _ => MockResponse::status_text(404, "nf"),
    })
    .await;
    let pp = build_payment("paypal_v2", &opts(json!({"client_id": "cid", "client_secret": "csec", "webhook_id": "wh1", "api_url": pp_srv.url()}))).expect("pp");
    let pi = pp.initiate(&pay_req("PP1", 1234, "USD")).await.expect("pi");
    assert!(pi.gateway_trade_no == "ORD1" && pi.pay_url.contains("token=ORD1"));
    let pp_time_now = now.to_rfc3339();
    let pp_time_old = (now - TimeDelta::seconds(600)).to_rfc3339();
    let pp_hdrs = |tx_time: &str| {
        kv(&[
            ("PAYPAL-AUTH-ALGO", "SHA256withRSA"),
            ("PAYPAL-CERT-URL", "https://api.paypal.com/cert.pem"),
            ("PAYPAL-TRANSMISSION-ID", "TX-1"),
            ("PAYPAL-TRANSMISSION-SIG", "SIG-1"),
            ("PAYPAL-TRANSMISSION-TIME", tx_time),
        ])
    };
    let pp_hook = WebhookRequest {
        headers: pp_hdrs(&pp_time_now),
        query: String::new(),
        body: br#"{"event_type":"CHECKOUT.ORDER.APPROVED","resource":{"id":"ORD1","purchase_units":[{"custom_id":"PP1","amount":{"value":"12.34","currency_code":"USD"}}]}}"#.to_vec(),
    };
    let pv = pp.verify_webhook(&pp_hook).await.expect("pv");
    assert!(pv.needs_capture && pv.status == VERIFY_STATUS_PENDING && pv.payment_no == "PP1");
    let pp_ign = WebhookRequest {
        headers: pp_hdrs(&pp_time_now),
        query: String::new(),
        body: br#"{"event_type":"PAYMENT.CAPTURE.REFUNDED","resource":{"id":"CAP1","custom_id":"PP1"}}"#.to_vec(),
    };
    assert_eq!(
        pp.verify_webhook(&pp_ign).await.expect("pp ign").status,
        VERIFY_STATUS_IGNORED
    );
    // X10 & PAY-07: missing headers or stale timestamp fail locally before JSON parse / remote API call.
    let hits_before = pp_verify_hits.load(Ordering::SeqCst);
    sig_err_contains(
        &*pp,
        &WebhookRequest {
            body: b"{not json".to_vec(),
            ..Default::default()
        },
        "missing PayPal webhook headers",
    )
    .await;
    sig_err_contains(
        &*pp,
        &WebhookRequest {
            headers: pp_hdrs(&pp_time_old),
            query: String::new(),
            body: b"{not json".to_vec(),
        },
        "outside tolerance window",
    )
    .await;
    assert_eq!(pp_verify_hits.load(Ordering::SeqCst), hits_before);
    let cap = pp.capture("ORD1").await.expect("cap");
    assert!(
        cap.succeeded
            && cap.actual_cents == 1234
            && cap.gateway_trade_no == "CAP1"
            && cap.payment_no == "PP1"
    );
    assert_eq!(
        pp_cap_req_id.lock().expect("lock").as_deref(),
        Some("cap-ORD1"),
        "PAY-04: PayPal::capture must send deterministic PayPal-Request-Id"
    );
    verify_ok.store(false, Ordering::SeqCst);
    sig_err(&*pp, &pp_hook).await;
    assert_eq!(
        pp_tok_hits.load(Ordering::SeqCst),
        1,
        "PayPal OAuth token must be cached across initiate, verify, and capture"
    );

    // 6. UnionPay (3-tier X.509 cert chain + merId/currencyCode/txnAmt binding)
    let root_pem = mk_cert(1, "UP Root", "UP Root", rk, rk, true);
    let mid_pem = mk_cert(2, "UP Mid", "UP Root", mk, rk, true);
    let leaf_pem = mk_cert(123456789, "UP Leaf", "UP Mid", lk, mk, false);
    let rogue_pem = mk_cert(999, "Rogue", "UP Mid", rogue, rogue, false);
    let lk_pem = priv_pem(lk);

    let nm_cfg = opts(json!({"mer_id": "M888", "sign_cert_pem": leaf_pem, "sign_key_pem": lk_pem}));
    let no_mid = build_payment("unionpay", &nm_cfg).expect("nm");
    assert!(matches!(
        no_mid.verify_webhook(&WebhookRequest::default()).await,
        Err(DriverError::MissingCertificates(_))
    ));

    let up = build_payment("unionpay", &opts(json!({"mer_id": "M888", "sign_cert_pem": leaf_pem, "sign_key_pem": lk_pem, "middle_cert_pem": mid_pem, "root_cert_pem": root_pem}))).expect("up");
    let mut up_init_req = pay_req("UP1", 888, "");
    up_init_req.return_url = "https://omi.example/r?a=1&b=<\"'>".into();
    let ui = up.initiate(&up_init_req).await.expect("ui");
    assert!(
        ui.form_html.contains(r#"name="certId" value="123456789""#)
            && ui.form_html.contains(r#"name="signature""#)
            && ui.form_html.contains("a=1&amp;b=&lt;&#34;&#39;&gt;")
    );

    let sign_up =
        |mer: &str, cur: &str, amt: &str, ttime: Option<&str>, cert: &str, k: &RsaPrivateKey| {
            let mut p = kv(&[
                ("merId", mer),
                ("orderId", "UP1"),
                ("queryId", "UQ1"),
                ("respCode", "00"),
                ("txnAmt", amt),
                ("signPubKeyCert", cert),
            ]);
            if let Some(tt) = ttime {
                p.insert("txnTime".into(), tt.into());
            }
            if !cur.is_empty() {
                p.insert("currencyCode".into(), cur.into());
            }
            let d = sha256_hex(unionpay_sign_string(&p).as_bytes());
            p.insert(
                "signature".into(),
                rsa_sha256_sign_b64(k, d.as_bytes()).expect("s"),
            );
            WebhookRequest::from_form_params(&p)
        };
    let uv = up
        .verify_webhook(&sign_up(
            "M888",
            "156",
            "888",
            Some(&up_ts_now),
            &leaf_pem,
            lk,
        ))
        .await
        .expect("uv");
    assert!(
        uv.status == VERIFY_STATUS_PAID
            && uv.actual_cents == 888
            && uv.payment_no == "UP1"
            && uv.ack_body == "ok"
    );
    sig_err(
        &*up,
        &sign_up("M888", "", "888", Some(&up_ts_now), &rogue_pem, rogue),
    )
    .await;
    sig_err(
        &*up,
        &sign_up("WRONG", "", "888", Some(&up_ts_now), &leaf_pem, lk),
    )
    .await;
    sig_err(
        &*up,
        &sign_up("M888", "840", "888", Some(&up_ts_now), &leaf_pem, lk),
    )
    .await;
    sig_err(
        &*up,
        &sign_up("M888", "", "0", Some(&up_ts_now), &leaf_pem, lk),
    )
    .await;
    sig_err_contains(
        &*up,
        &sign_up("M888", "", "888", Some(&up_ts_old), &leaf_pem, lk),
        "outside tolerance window",
    )
    .await;
    sig_err_contains(
        &*up,
        &sign_up("M888", "", "888", None, &leaf_pem, lk),
        "missing webhook timestamp",
    )
    .await;
    let rogue_root_pem = mk_cert(7, "Other Root", "Other Root", rogue, rogue, true);
    let up_bad_root = build_payment("unionpay", &opts(json!({"mer_id": "M888", "sign_cert_pem": leaf_pem, "sign_key_pem": lk_pem, "middle_cert_pem": mid_pem, "root_cert_pem": rogue_root_pem}))).expect("up_bad_root");
    sig_err(
        &*up_bad_root,
        &sign_up("M888", "156", "888", Some(&up_ts_now), &leaf_pem, lk),
    )
    .await;

    // F4: Gateways MUST reject 200 responses that omit required checkout action payloads.
    let bad_gw_srv = MockServer::start(|r| match r.path.as_str() {
        "/v1/oauth2/token" => MockResponse::ok_json(r#"{"access_token":"tok_1"}"#),
        "/v2/checkout/orders" => MockResponse::ok_json(
            r#"{"id":"ORD_NO_LINK","links":[{"rel":"self","href":"https://api.paypal.com/self"}]}"#,
        ),
        "/v1/checkout/sessions" => MockResponse::ok_json(r#"{"id":"cs_no_url","url":""}"#),
        "/v3/pay/transactions/native" => MockResponse::ok_json(r#"{"code_url":""}"#),
        _ => MockResponse::status_text(404, "nf"),
    })
    .await;

    let bu = bad_gw_srv.url();
    for (prov, cfg, pno, cur, want) in [
        (
            "paypal_v2",
            json!({"client_id": "cid", "client_secret": "csec", "webhook_id": "wh1", "api_url": bu}),
            "PP_BAD",
            "USD",
            "missing approve link",
        ),
        (
            "stripe",
            json!({"secret_key": "sk_test", "webhook_secret": "whsec_test", "api_url": bu}),
            "ST_BAD",
            "USD",
            "missing checkout session url",
        ),
        (
            "wechat_v3",
            json!({"app_id": "wx1", "mch_id": "m1", "api_v3_key": api_v3, "cert_serial_no": "S1", "private_key_pem": ppem, "platform_cert_pem": pub_pem, "api_url": bu}),
            "WX_BAD",
            "CNY",
            "missing native code_url",
        ),
    ] {
        let err = build_payment(prov, &opts(cfg))
            .expect(prov)
            .initiate(&pay_req(pno, 1234, cur))
            .await
            .expect_err(prov);
        assert!(err.to_string().contains(want), "{prov}: {err}");
    }
}
