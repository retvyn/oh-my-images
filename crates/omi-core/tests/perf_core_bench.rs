//! Repeatable microbenchmarks for `omi-core` hot paths (offline + live PG19).
//! Run with: `cargo test -p omi-core --release --test perf_core_bench -- --nocapture`
#![expect(clippy::unit_arg)]

use std::hint::black_box;
use std::time::Instant;

use chrono::{Duration, TimeZone, Utc};
use serde_json::json;

use omi_core::config::SettingsStore;
use omi_core::crypto::{
    self, Cipher, URLSigner, issue_session_jwt_with_version, needs_rehash, parse_session_jwt,
    random_hex, sha256_hex,
};
use omi_core::db::{DbExt, SeedParams, quote_ident, seed_initial_data, with_isolated_test_db};
use omi_core::model::{COUPON_TYPE_PERCENT, Coupon, Group, GroupOptions, RateLimits};
use omi_core::policy::{
    DEFAULT_NAMING_RULE, Evaluator, NamingContext, compute_coupon_discount, merge_group_options,
    render_naming_rule, sanitize_ext, sanitize_object_key, thumbnail_key,
};
use omi_core::worker::sanitize_failed_job_payload;

fn bench<F: FnMut()>(name: &str, iters: u64, mut f: F) {
    for _ in 0..(iters / 10).clamp(10, 5_000) {
        f();
    }
    let t0 = Instant::now();
    for _ in 0..iters {
        f();
    }
    let dt = t0.elapsed();
    let ns = dt.as_nanos() as f64 / iters as f64;
    let ops = iters as f64 / dt.as_secs_f64();
    println!("BENCH {name:<44} {ns:>10.1} ns/op  ({ops:>12.0} ops/s) [{iters} iters]");
}

async fn bench_async<F, Fut>(name: &str, iters: u64, mut f: F)
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = ()>,
{
    for _ in 0..(iters / 10).clamp(5, 500) {
        f().await;
    }
    let t0 = Instant::now();
    for _ in 0..iters {
        f().await;
    }
    let dt = t0.elapsed();
    let ns = dt.as_nanos() as f64 / iters as f64;
    let ops = iters as f64 / dt.as_secs_f64();
    println!("BENCH {name:<44} {ns:>10.1} ns/op  ({ops:>12.0} ops/s) [{iters} iters]");
}

#[test]
fn bench_offline_core_hot_paths() {
    let now = Utc
        .with_ymd_and_hms(2026, 12, 11, 14, 30, 45)
        .single()
        .unwrap();
    let ctx = NamingContext {
        now: Some(now),
        md5: "0123456789ABCDEF0123456789abcdef".into(),
        sha256: "deadbeef".repeat(8),
        original_name: "My Vacation Photo (2026) #1.PNG".into(),
        user_id: "user_12345".into(),
        ext: ".WEBP".into(),
    };
    bench("policy::render_naming_rule (default)", 50_000, || {
        black_box(render_naming_rule(DEFAULT_NAMING_RULE, black_box(&ctx)));
    });
    bench("policy::render_naming_rule (rich)", 50_000, || {
        black_box(render_naming_rule(
            "{Y}/{m}/{d}/{uid}/{md5-16}-{filename}.{ext}",
            black_box(&ctx),
        ));
    });
    bench("policy::sanitize_object_key", 100_000, || {
        black_box(sanitize_object_key(
            black_box("2026/12/../../foo..bar/photo_01.webp"),
            "webp",
        ));
    });
    bench("policy::sanitize_ext", 200_000, || {
        black_box(sanitize_ext(black_box(".JPEG")));
    });
    bench("policy::thumbnail_key", 100_000, || {
        black_box(thumbnail_key(
            black_box("2026/12/11/abc123def456.png"),
            "webp",
        ));
    });

    let mk_g = |mb: i64, conc: i32, pm: i32, exts: &[&str], rh: bool| Group {
        id: "g".into(),
        name: "G".into(),
        intro: String::new(),
        options: GroupOptions {
            max_file_size_bytes: mb << 20,
            concurrent_upload_limit: conc,
            allowed_extensions: exts.iter().map(|s| (*s).into()).collect(),
            rate_limits: RateLimits {
                per_minute: pm,
                per_hour: pm * 10,
                per_day: pm * 50,
            },
            allow_rehandle: rh,
            ..Default::default()
        },
        is_default: false,
        is_guest: false,
        storage_ids: Vec::new(),
        created_at: now,
        updated_at: now,
    };
    let groups = [
        mk_g(10, 3, 20, &["jpg", "png", "webp"], false),
        mk_g(50, 8, 60, &["png", "avif", "gif"], true),
        mk_g(25, 5, 40, &["jpeg", "webp"], false),
    ];
    bench("policy::merge_group_options (3 groups)", 50_000, || {
        black_box(merge_group_options(black_box(&groups)));
    });

    let coupon = Coupon {
        id: "c1".into(),
        code: "SAVE25".into(),
        discount_type: COUPON_TYPE_PERCENT.into(),
        discount_value: 25,
        max_uses: Some(100),
        used_count: 10,
        applicable_plans: vec!["p1".into(), "p2".into()],
        valid_from: Some(now - Duration::days(1)),
        valid_until: Some(now + Duration::days(30)),
        is_enabled: true,
        created_at: now,
    };
    bench("policy::compute_coupon_discount", 200_000, || {
        black_box(compute_coupon_discount(black_box(&coupon), "p2", 9900, now));
    });

    let cipher = Cipher::new(&[0x42u8; 32]).unwrap();
    let payload = br#"{"bucket":"omi-prod","region":"us-east-1","access_key":"AKIAEXAMPLE","secret":"super-secret-value-123"}"#;
    let encrypted = cipher.encrypt(payload).unwrap();
    bench("crypto::Cipher::encrypt+decrypt (105B)", 50_000, || {
        let ct = cipher.encrypt(black_box(payload)).unwrap();
        black_box(cipher.decrypt(&ct).unwrap());
    });
    bench("crypto::Cipher::decrypt (105B)", 100_000, || {
        black_box(cipher.decrypt(black_box(&encrypted)).unwrap());
    });

    let signer = URLSigner::new(b"0123456789abcdef0123456789abcdef").unwrap();
    let exp_at = now + Duration::hours(1);
    let (exp, sig) = signer.sign_private_url("ab12cd34", exp_at);
    bench("crypto::URLSigner::sign+verify", 100_000, || {
        let (e, s) = signer.sign_private_url(black_box("ab12cd34"), exp_at);
        black_box(signer.verify_private_url("ab12cd34", e, &s, now).unwrap());
    });
    bench("crypto::URLSigner::verify_private_url", 100_000, || {
        black_box(
            signer
                .verify_private_url(black_box("ab12cd34"), exp, black_box(&sig), now)
                .unwrap(),
        );
    });

    let jwt_sec = b"super-secret-jwt-signing-key-32b";
    let tok = issue_session_jwt_with_version(
        jwt_sec,
        "01950000-0000-7000-8000-000000000001",
        "alice",
        "user",
        3,
        Duration::hours(24),
    )
    .unwrap();
    bench("crypto::parse_session_jwt", 50_000, || {
        black_box(parse_session_jwt(black_box(jwt_sec), black_box(&tok)).unwrap());
    });
    bench("crypto::issue_session_jwt_with_version", 30_000, || {
        black_box(
            issue_session_jwt_with_version(
                jwt_sec,
                "01950000-0000-7000-8000-000000000001",
                "alice",
                "user",
                3,
                Duration::hours(24),
            )
            .unwrap(),
        );
    });

    let argon_h = "$argon2id$v=19$m=65536,t=3,p=2$AAAAAAAAAAAAAAAAAAAAAA$BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB";
    bench("crypto::needs_rehash", 200_000, || {
        black_box(needs_rehash(black_box(argon_h)));
    });
    bench("crypto::random_hex(16)", 100_000, || {
        black_box(random_hex(16).unwrap());
    });
    bench("crypto::sha256_hex(128B)", 100_000, || {
        black_box(sha256_hex(black_box(&[0x55u8; 128])));
    });

    let job_p = json!({
        "order_id": "01950000-0000-7000-8000-000000000001", "photo_id": "01950000-0000-7000-8000-000000000002",
        "short_key": "abc12345", "object_key": "2026/12/11/abc.webp", "idempotency_key": "idem-999",
        "driver": { "name": "s3", "secret_key": "AWS_SECRET", "tls_key_pem": "-----BEGIN PRIVATE KEY-----", "region": "us-east-1" },
        "meta": [{ "target": "user@example.com", "code": "123456", "attempt": 2 }]
    });
    bench("worker::sanitize_failed_job_payload", 50_000, || {
        black_box(sanitize_failed_job_payload(black_box(&job_p)));
    });
    bench("db::quote_ident (clean)", 200_000, || {
        black_box(quote_ident(black_box("photo_details_hot_2026_12")));
    });
}

#[tokio::test]
async fn live_pg19_bench_settings_and_policy_hot_paths() {
    with_isolated_test_db("perfcore", |pool, _| async move {
        let cipher = Cipher::from_hex(&crypto::generate_key_hex().unwrap()).unwrap();
        let tmp = tempfile::tempdir().unwrap();
        seed_initial_data(
            &pool,
            &cipher,
            SeedParams {
                site_title: "PerfTest".into(),
                site_url: "http://127.0.0.1:8080".into(),
                data_dir: tmp.path().to_string_lossy().into_owned(),
                lakehouse_path: "/var/lib/lakehouse".into(),
                admin_username: "perfadmin".into(),
                admin_email: "perf@example.com".into(),
                admin_password: "StrongPassword!123".into(),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        let store = SettingsStore::new(Some(pool.clone()));
        store
            .set(
                "security",
                "allowed_domains",
                &"a.com,b.com,c.com,d.com",
                false,
            )
            .await
            .unwrap();
        let _ = store.get_bool("auth", "allow_register", false).await;
        let _ = store.get_string("site", "title", "").await;
        let _ = store.get_string_slice("security", "allowed_domains").await;

        bench_async("SettingsStore::get_bool (hit)", 50_000, || async {
            black_box(store.get_bool("auth", "allow_register", false).await);
        })
        .await;
        bench_async("SettingsStore::get_string (hit)", 50_000, || async {
            black_box(store.get_string("site", "title", "").await);
        })
        .await;
        bench_async("SettingsStore::get_string_slice (hit)", 50_000, || async {
            black_box(store.get_string_slice("security", "allowed_domains").await);
        })
        .await;
        bench_async("SettingsStore::get_string (missing key)", 2_000, || async {
            black_box(store.get_string("site", "nonexistent_key", "fb").await);
        })
        .await;
        bench_async("SettingsStore::get_group (site)", 2_000, || async {
            black_box(store.get_group("site", false).await.unwrap());
        })
        .await;

        let uid: String = pool
            .q_val("SELECT id::text FROM users WHERE username='perfadmin'", &[])
            .await
            .unwrap();
        let eval = Evaluator::new(pool.clone());
        let _ = eval.resolve_for_user("").await.unwrap();
        let _ = eval.resolve_for_user(&uid).await.unwrap();
        bench_async("Evaluator::resolve_for_user (guest)", 1_000, || async {
            black_box(eval.resolve_for_user("").await.unwrap());
        })
        .await;
        bench_async("Evaluator::resolve_for_user (user)", 1_000, || async {
            black_box(eval.resolve_for_user(&uid).await.unwrap());
        })
        .await;
    })
    .await;
}
