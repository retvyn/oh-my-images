use std::collections::BTreeMap;
use std::hint::black_box;
use std::net::{IpAddr, Ipv4Addr};
use std::time::{Duration, Instant};

use chrono::{TimeZone, Utc};
use omi_drivers::http::{
    SafeHttpClient, is_metadata_hostname, is_private_or_special_ip, validate_target_url,
};
use omi_drivers::payment::{WebhookRequest, build as build_payment, epay_md5_sign};
use omi_drivers::registry::driver_schemas;
use omi_drivers::util::{
    SigV4Opts, hmac_sha256, is_driver_secret_key, sign_tencent_tc3_headers_at, sign_v4_headers_at,
};
use serde_json::{Map, json};
use url::Url;

fn report(name: &str, iters: u64, elapsed: Duration) {
    let ns = elapsed.as_nanos() as f64 / iters as f64;
    println!(
        "BENCH drivers/{name:<34} {ns:10.1} ns/op  ({:11.0} ops/s)",
        1e9 / ns.max(0.01)
    );
}

fn bench(name: &str, iters: u64, mut f: impl FnMut()) {
    for _ in 0..iters.min(20) {
        f();
    }
    let t0 = Instant::now();
    for _ in 0..iters {
        f();
    }
    report(name, iters, t0.elapsed());
}

#[tokio::test]
async fn perf_drivers_microbench() {
    bench("client_strict_new", 2_000, || {
        let d = black_box(Duration::from_secs(15));
        black_box(SafeHttpClient::strict(d).expect("strict"));
    });
    bench("client_for_endpoint_new", 2_000, || {
        let ep = black_box("https://api.openai.com/v1");
        black_box(SafeHttpClient::for_endpoint(Duration::from_secs(15), ep).expect("ep"));
    });
    let urls = [
        Url::parse("https://api.openai.com/v1/chat/completions").expect("u"),
        Url::parse("http://169.254.169.254/latest/meta-data/").expect("u"),
        Url::parse("http://sub.metadata.google.internal/v1").expect("u"),
    ];
    let allow = vec!["api.openai.com".to_string()];
    let ip = IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34));
    bench("ssrf_host_ip_url_checks", 100_000, || {
        black_box(is_metadata_hostname(black_box("api.openai.com")));
        black_box(is_metadata_hostname(black_box(
            "sub.metadata.google.internal.",
        )));
        black_box(is_private_or_special_ip(black_box(ip)));
        for u in &urls {
            let _ = black_box(validate_target_url(black_box(u), true, black_box(&allow)));
        }
    });

    let now = Utc
        .with_ymd_and_hms(2026, 6, 1, 12, 0, 0)
        .single()
        .expect("ts");
    bench("sign_v4_headers_at", 20_000, || {
        black_box(
            sign_v4_headers_at(
                "POST",
                black_box("https://email.us-east-1.amazonaws.com/v2/email/outbound-emails"),
                "application/json",
                black_box(br#"{"hello":"world"}"#),
                "AKIAIOSFODNN7EXAMPLE",
                "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY",
                "us-east-1",
                "ses",
                SigV4Opts::AWS,
                black_box(now),
            )
            .expect("v4"),
        );
    });
    bench("sign_tencent_tc3_headers_at", 20_000, || {
        black_box(
            sign_tencent_tc3_headers_at(
                black_box("https://sms.tencentcloudapi.com/"),
                black_box(br#"{"PhoneNumberSet":["+8613800138000"]}"#),
                "SID123456",
                "SKEY1234567890",
                "sms",
                "SendSms",
                "2021-01-11",
                "ap-guangzhou",
                "application/json; charset=utf-8",
                true,
                black_box(now),
            )
            .expect("tc3"),
        );
    });

    let opts: Map<String, serde_json::Value> =
        serde_json::from_value(json!({"secret_key": "sk_test", "webhook_secret": "whsec_bench"}))
            .expect("o");
    let stripe = build_payment("stripe", &opts).expect("stripe");
    let ts = Utc::now().timestamp().to_string();
    for (lbl, pad_len, n) in [
        ("webhook_stripe_2kb", 1_800, 10_000u64),
        ("webhook_stripe_64kb", 60_000, 1_000u64),
    ] {
        let pad = "x".repeat(pad_len);
        let body = format!(
            r#"{{"type":"checkout.session.completed","pad":"{pad}","data":{{"object":{{"id":"cs_1","client_reference_id":"P1","payment_status":"paid","amount_total":1000,"currency":"usd"}}}}}}"#
        )
        .into_bytes();
        let mac = hmac_sha256(b"whsec_bench", &[ts.as_bytes(), b".", &body].concat());
        let hdr = format!("t={ts},v1=0000000000000000,v1={}", hex::encode(mac));
        let req = WebhookRequest {
            headers: BTreeMap::from([("Stripe-Signature".into(), hdr)]),
            query: String::new(),
            body,
        };
        let t0 = Instant::now();
        for _ in 0..n {
            black_box(stripe.verify_webhook(black_box(&req)).await.expect("ok"));
        }
        report(lbl, n, t0.elapsed());
    }

    let epay_opts: Map<String, serde_json::Value> = serde_json::from_value(
        json!({"api_url": "https://epay.example", "pid": "1001", "key": "ekey_bench"}),
    )
    .expect("e");
    let epay = build_payment("epay", &epay_opts).expect("epay");
    let mut ep = BTreeMap::from([
        ("pid".into(), "1001".into()),
        ("out_trade_no".into(), "EP1".into()),
        ("trade_no".into(), "EG1".into()),
        ("trade_status".into(), "TRADE_SUCCESS".into()),
        ("money".into(), "19.90".into()),
    ]);
    ep.insert("sign".into(), epay_md5_sign(&ep, "ekey_bench"));
    let ereq = WebhookRequest::from_form_params(&ep);
    let t0 = Instant::now();
    for _ in 0..20_000u64 {
        black_box(epay.verify_webhook(black_box(&ereq)).await.expect("ep"));
    }
    report("webhook_epay_md5", 20_000, t0.elapsed());

    bench("is_driver_secret_key_x4", 100_000, || {
        for k in [
            "api_key",
            "access_key_id",
            "alipay_public_key_pem",
            "private_key_pem",
        ] {
            black_box(is_driver_secret_key(black_box(k)));
        }
    });
    bench("driver_schemas_fetch", 5_000, || {
        black_box(driver_schemas());
    });
}
