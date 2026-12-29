mod common;

use std::collections::BTreeMap;
use std::net::IpAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use chrono::{TimeZone, Utc};
use omi_drivers::error::DriverError;
use omi_drivers::http::{SafeClientConfig, SafeHttpClient};
use omi_drivers::registry::{driver_schemas, get_provider_schema};
use omi_drivers::util::{
    SigV4Opts, aliyun_percent_encode, data_uri, is_driver_secret_key, sign_aliyun_acs3_headers_at,
    sign_aliyun_roa_v1_headers_at, sign_aliyun_rpc, sign_tencent_tc3_headers_at,
    sign_v4_headers_at, validate_required_fields,
};
use omi_drivers::validate_driver_config;
use reqwest::Method;
use serde_json::{Value, json};

use crate::common::{MockResponse, MockServer, kv, opts};

#[test]
fn driver_schemas_matches_golden_contract_exact() {
    let golden: Value = serde_json::from_str(include_str!(
        "../../../testdata/contracts/api/driver_schemas.json"
    ))
    .expect("golden");
    let actual = driver_schemas();
    assert_eq!(serde_json::to_value(actual).expect("ser"), golden);
    for (cat, n) in [
        ("ai", 3),
        ("handle", 1),
        ("mail", 4),
        ("oauth", 4),
        ("payment", 6),
        ("process", 1),
        ("scan", 8),
        ("sms", 6),
    ] {
        assert_eq!(actual[cat].len(), n, "category {cat}");
    }
    for (cat, providers) in actual {
        for p in providers {
            for f in &p.fields {
                assert_eq!(
                    f.is_secret(),
                    is_driver_secret_key(&f.name),
                    "secret parity mismatch on {cat}.{}.{}",
                    p.provider,
                    f.name,
                );
            }
        }
    }
    let pm = get_provider_schema("mail", "postmark").expect("pm");
    assert!(validate_required_fields(&pm, &opts(json!({"from_name": "OMI"}))).is_err());
    let v = |c, p, j| validate_driver_config(c, p, &opts(j));
    assert!(v("handle", "omi_rust", json!({"target_format": "bmp"})).is_err());
    assert!(
        v(
            "process",
            "omi_cloud",
            json!({"allowed_params": ["w", "evil"]})
        )
        .is_err()
    );
    assert!(
        v(
            "process",
            "omi_cloud",
            json!({"allowed_params": ["w", "h", "fit", "fmt", "q"]})
        )
        .is_ok()
    );
}

#[tokio::test]
async fn ssrf_blocks_direct_ip_literals_metadata_hosts_schemes_and_dns() {
    let client = SafeHttpClient::strict(Duration::from_secs(5)).expect("strict");
    let emp = BTreeMap::new();
    let bads = "http://127.0.0.1:8080/secret http://169.254.169.254/latest/meta-data/ \
        http://10.0.0.1/internal http://172.16.0.1/internal http://192.168.1.1/admin \
        http://100.64.0.1/cgnat http://[::1]:8080/ http://[::ffff:127.0.0.1]/ \
        http://[::ffff:169.254.169.254]/latest/meta-data/ http://[fd00:ec2::254]/ \
        http://2130706433/ http://metadata.google.internal/computeMetadata/v1/ \
        https://metadata.goog/ http://instance-data/ file:///etc/passwd ftp://example.com/file";
    for bad in bads.split_whitespace() {
        let res = client.do_req(Method::GET, bad, None, &emp, 1024, "t").await;
        assert!(
            matches!(res, Err(DriverError::SsrfBlocked(_))),
            "{bad}: {res:?}"
        );
    }
    for group in "127.0.0.1 169.254.169.254 ::ffff:127.0.0.1 fe80::1 fc00::1 93.184.216.34,10.0.0.5"
        .split_whitespace()
    {
        let list: Vec<IpAddr> = group.split(',').map(|s| s.parse().expect("ip")).collect();
        let cfg =
            SafeClientConfig::strict(Duration::from_secs(5)).with_lookup_fn(Arc::new(move |_| {
                let l = list.clone();
                Box::pin(async move { Ok(l) })
            }));
        let c = SafeHttpClient::new(cfg).expect("c");
        let res = c
            .do_req(
                Method::GET,
                "http://rebind.evil.example/a",
                None,
                &emp,
                1024,
                "d",
            )
            .await;
        assert!(
            matches!(res, Err(DriverError::SsrfBlocked(_))),
            "{group}: {res:?}"
        );
    }
}

#[tokio::test]
async fn ssrf_redirect_policy_and_client_pool_ce_h1_isolation() {
    let hits = Arc::new(AtomicUsize::new(0));
    let hc = Arc::clone(&hits);
    let victim = MockServer::start(move |_| {
        hc.fetch_add(1, Ordering::SeqCst);
        MockResponse::ok_text("SECRET")
    })
    .await;
    let vu = victim.url();
    let srv = MockServer::start(move |req| match req.path.as_str() {
        "/to-metadata" => MockResponse::redirect("http://169.254.169.254/latest/meta-data/"),
        "/to-meta-host" => MockResponse::redirect("http://metadata.google.internal/"),
        "/to-mapped" => MockResponse::redirect("http://[::ffff:127.0.0.1]:80/"),
        "/to-victim" => MockResponse::redirect(format!("{vu}/secret")),
        "/to-file" => MockResponse::redirect("file:///etc/passwd"),
        "/loop" => MockResponse::redirect("/loop"),
        "/ok-hop" => MockResponse::redirect("/final"),
        "/final" => MockResponse::ok_text("ALLOWED_OK"),
        "/huge" => MockResponse::ok_bytes("application/octet-stream", vec![b'A'; 4096]),
        _ => MockResponse::status_text(404, "nf"),
    })
    .await;
    let (c, emp, base) = (
        SafeHttpClient::for_endpoint(Duration::from_secs(5), &srv.url()).expect("c"),
        BTreeMap::new(),
        srv.url(),
    );
    for p in "/to-metadata /to-meta-host /to-mapped /to-victim /to-file /loop".split_whitespace() {
        let res = c
            .do_req(Method::GET, &format!("{base}{p}"), None, &emp, 1024, "r")
            .await;
        assert!(matches!(res, Err(DriverError::SsrfBlocked(_))), "{p}");
    }
    assert_eq!(hits.load(Ordering::SeqCst), 0);
    let ok = c
        .do_req(
            Method::GET,
            &format!("{base}/ok-hop"),
            None,
            &emp,
            1024,
            "r",
        )
        .await;
    assert_eq!(ok.expect("ok"), b"ALLOWED_OK");
    let big = c
        .do_req(Method::GET, &format!("{base}/huge"), None, &emp, 128, "r")
        .await;
    assert_eq!(big.expect("cap").len(), 128);

    // Pooled client isolation + CE-H1 enforcement even when metadata URLs are passed to for_endpoint.
    let c_victim = SafeHttpClient::for_endpoint(Duration::from_secs(5), &victim.url()).expect("cv");
    assert!(matches!(
        c_victim
            .do_req(
                Method::GET,
                &format!("{base}/final"),
                None,
                &emp,
                1024,
                "iso"
            )
            .await,
        Err(DriverError::SsrfBlocked(_))
    ));
    let c_meta = SafeHttpClient::for_endpoint(
        Duration::from_secs(5),
        "http://169.254.169.254/latest/meta-data/",
    )
    .expect("cm");
    assert!(matches!(
        c_meta
            .do_req(
                Method::GET,
                "http://169.254.169.254/latest/meta-data/",
                None,
                &emp,
                1024,
                "m"
            )
            .await,
        Err(DriverError::SsrfBlocked(_))
    ));
}

#[test]
fn cloud_signers_are_deterministic_and_rotate_signing_key_cache() {
    let now = Utc
        .with_ymd_and_hms(2026, 1, 2, 3, 4, 5)
        .single()
        .expect("utc");
    let next_day = Utc
        .with_ymd_and_hms(2026, 1, 3, 3, 4, 5)
        .single()
        .expect("utc2");
    let mk_aws = |sk: &str, reg: &str, t| {
        sign_v4_headers_at(
            "POST",
            "https://email.us-east-1.amazonaws.com/v2/email/outbound-emails",
            "application/json",
            br#"{"hello":"world"}"#,
            "AKIA",
            sk,
            reg,
            "ses",
            SigV4Opts::AWS,
            t,
        )
        .expect("aws")
    };
    let aws = mk_aws("SEC", "us-east-1", now);
    assert_eq!(aws["X-Amz-Date"], "20260102T030405Z");
    assert!(aws["Authorization"].starts_with("AWS4-HMAC-SHA256 Credential=AKIA/20260102/us-east-1/ses/aws4_request, SignedHeaders=content-type;host;x-amz-date, Signature="));
    assert_eq!(aws, mk_aws("SEC", "us-east-1", now));
    // Verify daily derived-key cache isolates distinct days, regions, and secrets.
    assert_ne!(
        aws["Authorization"],
        mk_aws("SEC", "us-east-1", next_day)["Authorization"]
    );
    assert_ne!(
        aws["Authorization"],
        mk_aws("SEC", "eu-west-1", now)["Authorization"]
    );
    assert_ne!(
        aws["Authorization"],
        mk_aws("SEC2", "us-east-1", now)["Authorization"]
    );

    let volc = sign_v4_headers_at(
        "POST",
        "https://sms.volcengineapi.com/?Action=SendSms&Version=2020-01-01",
        "application/json",
        b"{}",
        "VAK",
        "VSK",
        "cn-north-1",
        "volcSMS",
        SigV4Opts::VOLCENGINE,
        now,
    )
    .expect("v");
    assert!(
        volc["Authorization"].contains("SignedHeaders=content-type;host;x-content-sha256;x-date")
    );

    let mk_tc3 = |sk: &str, t| {
        sign_tencent_tc3_headers_at(
            "https://sms.tencentcloudapi.com/",
            b"{}",
            "SID",
            sk,
            "sms",
            "SendSms",
            "2021-01-11",
            "ap-guangzhou",
            "application/json; charset=utf-8",
            true,
            t,
        )
        .expect("tc3")
    };
    let tc3 = mk_tc3("SKEY", now);
    assert!(tc3["Authorization"].contains("TC3-HMAC-SHA256 Credential=SID/2026-01-02/sms/tc3_request, SignedHeaders=content-type;host;x-tc-action, Signature="));
    assert_ne!(
        tc3["Authorization"],
        mk_tc3("SKEY", next_day)["Authorization"]
    );
    assert_ne!(tc3["Authorization"], mk_tc3("SKEY2", now)["Authorization"]);

    assert_eq!(aliyun_percent_encode("a b+c*d~e"), "a%20b%2Bc%2Ad~e");
    let rpc = sign_aliyun_rpc(
        &kv(&[("Action", "SendSms"), ("PhoneNumbers", "+8613800138000")]),
        "sec",
    );
    assert!(rpc.contains("Action=SendSms&PhoneNumbers=%2B8613800138000&Signature="));

    let acs3 = sign_aliyun_acs3_headers_at(
        "POST",
        "https://green-cip.cn-shanghai.aliyuncs.com/",
        b"Service=baselineCheck",
        "AKID",
        "AKSEC",
        "ImageModeration",
        "2022-03-02",
        now,
        "omi123",
    )
    .expect("acs3");
    assert!(acs3["Authorization"].starts_with("ACS3-HMAC-SHA256 Credential=AKID,SignedHeaders=host;x-acs-action;x-acs-content-sha256;x-acs-date;x-acs-signature-nonce;x-acs-version,Signature="));

    let roa = sign_aliyun_roa_v1_headers_at(
        "https://green.cn-shanghai.aliyuncs.com/green/image/scan",
        b"{}",
        "AKID",
        "AKSEC",
        now,
        "999",
    )
    .expect("roa");
    assert!(
        roa["Authorization"].starts_with("acs AKID:")
            && roa["x-acs-signature-method"] == "HMAC-SHA1"
    );
    assert_eq!(data_uri(b"", "image/png"), "data:image/png;base64,");
    assert_eq!(
        data_uri(b"abc", "image/webp"),
        "data:image/webp;base64,YWJj"
    );
    assert_eq!(
        data_uri(b"\x89PNG\r\n\x1a\n", ""),
        "data:image/png;base64,iVBORw0KGgo="
    );
}
