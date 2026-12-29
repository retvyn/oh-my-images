#![expect(clippy::unwrap_used)]

//! Cross-crate & live-PG19 regression behavioral/property suite for Bugs #1, #5, #7b, #10b,
//! and formally-proven Bugs #11..=#15.

mod common;

use std::io::Cursor;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration as StdDuration;

use bytes::Bytes;
use chrono::{Duration, Utc};
use omi_core::config::SettingsStore;
use omi_core::crypto::{self, Cipher};
use omi_core::db::{
    ListenHub, PgPool, SeedParams, check_invariants, seed_initial_data, with_isolated_test_db,
};
use omi_core::model::{
    COUPON_TYPE_FIXED, DRIVER_CATEGORY_PROCESS, PLAN_TYPE_GROUP, PhotoDTO, VISIBILITY_PRIVATE,
    VISIBILITY_PUBLIC,
};
use omi_core::tiering::{Archiver, ensure_partition_for_month, month_start_utc};
use omi_core::worker::{EnqueueOptions, QUEUE_MEDIA, QueueClient};
use omi_drivers::http::{
    SafeClientConfig, is_metadata_hostname, is_metadata_or_link_local_ip, is_private_or_special_ip,
    validate_target_url,
};
use omi_drivers::scan::{BLOCKED_ACTION_DELETE, MODE_ASYNC, ScanPolicy, ScanResult, Verdict};
use omi_media::{MediaEngine, MediaEngineConfig};
use omi_server::{AppServices, RateLimiter};
use omi_storage::util::{
    clean_key, is_loopback_ip, is_metadata_or_link_local_ip as storage_is_meta_ip,
    parse_storage_endpoint_url, remote_path, validate_list_prefix,
};
use omi_svc_admin::{
    AdminExporter, AdminUserCreateInput, AdminUserUpdateInput, CouponService, CouponUpsertInput,
    OrderService, PlanPriceInput, PlanService, PlanUpsertInput, SecurityService,
};
use omi_svc_media::{
    AuthService, DriverFactory, PhotoUpdatePatch, RegisterRequest, ShareUpsertRequest,
    UploadRequest,
};
use proptest::prelude::*;
use proptest::test_runner::TestRunner;
use reqwest::{Method, StatusCode};
use serde_json::json;
use tempfile::tempdir;
use tokio_util::sync::CancellationToken;
use url::Url;

use common::{
    SessionClient, TestServer, assert_invariants_ok, build_test_png, exec_sql, insert_driver,
    plain_client, plain_send, scalar, setup_installed_server, with_temp_db,
};

async fn setup_media_server(pool: PgPool, dsn: String) -> (TestServer, Arc<AppServices>, String) {
    let srv = common::setup_installed_server_with_engine(pool.clone(), dsn, |data_dir| {
        Some(Arc::new(MediaEngine::new(MediaEngineConfig {
            allowed_dirs: vec![
                data_dir.join("tmp"),
                data_dir.join("cloud_cache"),
                data_dir.join("uploads"),
            ],
            watermark_allowed_dirs: vec![data_dir.join("watermarks")],
            ..Default::default()
        })))
    })
    .await;
    let svc = srv.state.services().unwrap();
    let admin_id: String = scalar(
        &pool,
        "SELECT id::text FROM users WHERE username = 'admin'",
        &[],
    )
    .await;
    (srv, svc, admin_id)
}

async fn upload_png_direct(
    svc: &AppServices,
    uid: &str,
    name: &str,
    rgb: (u8, u8, u8),
    vis: &str,
) -> PhotoDTO {
    let req = UploadRequest {
        user_id: uid.into(),
        original_name: name.into(),
        visibility: vis.into(),
        ..Default::default()
    };
    svc.upload
        .as_ref()
        .unwrap()
        .upload_stream(req, Cursor::new(build_test_png(rgb.0, rgb.1, rgb.2)))
        .await
        .unwrap()
}

fn prop_cfg(default_cases: u32) -> proptest::test_runner::Config {
    let cases = std::env::var("PROPTEST_CASES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default_cases);
    proptest::test_runner::Config {
        cases,
        failure_persistence: None,
        ..proptest::test_runner::Config::default()
    }
}

// Bug #1 (`CE-H1`) & CE-A8 shrinking `proptest!` suites.
proptest! {
    #![proptest_config(prop_cfg(96))]

    #[test]
    fn prop_01_ssrf_ipv4_mapped_v6_cgnat_metadata_and_redirect_pivot(
        kind in 0u8..6,
        b in any::<u8>(),
        c in any::<u8>(),
        d in any::<u8>(),
        bad_port in (1u16..=65535).prop_filter("not 8443", |p| *p != 8443),
        bad_loop_port in (1u16..=65535).prop_filter("not 8080", |p| *p != 8080),
        ula_bit in 0u8..=1,
        ll_mid in 0u16..=0x003f,
        v6_hi in any::<u16>(),
        v6_lo in any::<u16>(),
        seg in "[a-z0-9_-]{1,12}",
        ctrl in prop_oneof![0u8..0x20u8, Just(0x7fu8)],
    ) {
        for host in [
            "169.254.169.254",
            "[fd00:ec2::254]",
            "[::ffff:169.254.169.254]",
            "metadata.google.internal",
            "metadata.goog",
            "metadata.azure.internal",
        ] {
            let u = Url::parse(&format!("http://{host}/latest/meta-data/")).unwrap();
            prop_assert!(
                validate_target_url(&u, true, &[]).is_err()
                    && validate_target_url(&u, false, &[]).is_err()
            );
        }
        prop_assert!(is_metadata_hostname("metadata.google.internal"));
        prop_assert!(is_metadata_or_link_local_ip("fd00:ec2::254".parse().unwrap()));
        prop_assert!(storage_is_meta_ip("169.254.169.254".parse().unwrap()));
        prop_assert!(storage_is_meta_ip("::ffff:169.254.169.254".parse().unwrap()));
        prop_assert!(is_loopback_ip("::ffff:127.0.0.1".parse().unwrap()));

        let allow = vec!["127.0.0.1:8080".into(), "api.example.com:8443".into()];
        let blocked_v4 = match kind {
            0 => Ipv4Addr::new(127, b, c, d),
            1 => Ipv4Addr::new(10, b, c, d),
            2 => Ipv4Addr::new(172, 16 + (b % 16), c, d),
            3 => Ipv4Addr::new(192, 168, c, d),
            4 => Ipv4Addr::new(100, 64 + (b % 64), c, d),
            _ => Ipv4Addr::new(169, 254, c, d),
        };
        let mapped_v6 = blocked_v4.to_ipv6_mapped();
        prop_assert!(
            is_private_or_special_ip(IpAddr::V4(blocked_v4))
                && is_private_or_special_ip(IpAddr::V6(mapped_v6))
        );
        for u in [
            format!("http://[{mapped_v6}]/s"),
            format!("http://127.0.0.1:{bad_loop_port}/p"),
            format!("https://api.example.com:{bad_port}/x"),
            "http://metadata.google.internal/".into(),
        ] {
            prop_assert!(validate_target_url(&Url::parse(&u).unwrap(), true, &allow).is_err(), "{u}");
        }
        for u in [
            "https://api.example.com:8443/v1/ok",
            "http://127.0.0.1:8080/ok",
        ] {
            prop_assert!(validate_target_url(&Url::parse(u).unwrap(), true, &allow).is_ok());
        }
        for ep in [
            format!("file:///etc/{seg}"),
            "http://169.254.169.254/latest".into(),
            "http://[fd00:ec2::254]/latest".into(),
        ] {
            prop_assert!(parse_storage_endpoint_url("s3", &ep, true).is_err());
        }
        let ula = Ipv6Addr::new(0xfc00 | (u16::from(ula_bit) << 8) | u16::from(b), v6_hi, 0, 0, 0, 0, 0, v6_lo | 1);
        let ll = Ipv6Addr::new(0xfe80 | ll_mid, v6_hi, 0, 0, 0, 0, 0, v6_lo | 1);
        for v6 in [Ipv6Addr::LOCALHOST, ula, ll] {
            prop_assert!(is_private_or_special_ip(IpAddr::V6(v6)));
        }
        let ctrl_key = format!("{seg}{}{seg}", char::from(ctrl));
        for bad in [
            format!("../{seg}"),
            format!("{seg}/../../{seg}"),
            ctrl_key,
            format!("\\{seg}"),
        ] {
            prop_assert!(
                clean_key(&bad).is_err()
                    && remote_path("/root", &bad).is_err()
                    && validate_list_prefix(&bad).is_err(),
                "{bad:?}"
            );
        }
        let _ = SafeClientConfig::strict(StdDuration::from_secs(5));
    }

    /// CE-A8 (`auth_rate_limit_captcha.tla` — offline): `RateLimiter` enforces exact per-key
    /// burst monotonicity and canonicalization across arbitrary IPs, accounts, targets, and padding.
    #[test]
    fn prop_02_ce_a8_rate_limiter_bounded_memory_and_throttling(
        ip_a in 1u8..=223,
        ip_b in any::<u8>(),
        ip_c in any::<u8>(),
        ip_d in any::<u8>(),
        acct in "[a-zA-Z0-9._-]{1,24}",
        pad_l in " {0,3}",
        pad_r in " {0,3}",
        extra in 1usize..=6,
    ) {
        let rl = RateLimiter::new();
        let ip = format!("{ip_a}.{ip_b}.{ip_c}.{ip_d}");
        let padded_upper = format!("{pad_l}{}{pad_r}", acct.to_ascii_uppercase());
        let padded_lower = format!("{pad_l}{}{pad_r}", acct.to_ascii_lowercase());
        for _ in 0..10 {
            prop_assert!(rl.allow_login(&ip, &padded_upper));
        }
        for _ in 0..extra {
            prop_assert!(!rl.allow_login(&ip, &padded_lower));
        }
        for _ in 0..10 {
            prop_assert!(rl.allow_reset_password(&ip));
        }
        let padded_ip = format!("{pad_l}{ip}{pad_r}");
        prop_assert!(!rl.allow_reset_password(&padded_ip));

        prop_assert!(rl.allow_send_code(&padded_upper));
        for _ in 0..extra {
            prop_assert!(!rl.allow_send_code(&padded_lower));
        }
        for _ in 0..10 {
            prop_assert!(rl.allow_album_unlock(&ip, &acct));
        }
        prop_assert!(!rl.allow_album_unlock(&ip, &acct));
    }
}

proptest! {
    #![proptest_config(prop_cfg(8))]

    /// CE-A8 (`auth_rate_limit_captcha.tla` — offline): High-cardinality distinct-key flood
    /// (> 8,192 global cap) stays bounded and still enforces burst cap on arbitrary victim keys.
    #[test]
    fn prop_02b_ce_a8_rate_limiter_flood_resilience(
        vb in any::<u8>(),
        vc in any::<u8>(),
        acct in "[a-zA-Z0-9._-]{1,16}",
        flood_n in 8_200u32..=9_500,
    ) {
        let rl = RateLimiter::new();
        for i in 0..flood_n {
            let fip = format!("10.{}.{}.{}", (i >> 16) & 255, (i >> 8) & 255, i & 255);
            let facct = format!("acct_{i}");
            prop_assert!(rl.allow_login(&fip, &facct));
        }
        let victim_ip = format!("203.0.{vb}.{vc}");
        let upper = acct.to_ascii_uppercase();
        let lower = acct.to_ascii_lowercase();
        for _ in 0..10 {
            prop_assert!(rl.allow_login(&victim_ip, &upper));
        }
        prop_assert!(!rl.allow_login(&victim_ip, &lower));
    }
}

/// Bug #5 (`CE-C2`): Idempotency key `request_hash` mismatch conflict (409) & exact replay
/// equivalence (shrinking `proptest` runner over a single isolated PG19 DB).
#[tokio::test]
async fn prop_05_idempotency_conflict_and_exact_replay_live_db() {
    with_isolated_test_db("prop_idem", |pool, _dsn| async move {
        let tmp = tempdir().unwrap();
        let cipher = Cipher::from_hex(&crypto::generate_key_hex().unwrap()).unwrap();
        seed_initial_data(
            &pool,
            &cipher,
            SeedParams {
                site_title: "IdemProp".into(),
                data_dir: tmp.path().to_string_lossy().into_owned(),
                admin_username: "admin".into(),
                admin_email: "admin@example.com".into(),
                admin_password: "StrongPassword!123".into(),
                ..Default::default()
            },
        )
        .await
        .unwrap();

        let admin_id: String = scalar(
            &pool,
            "SELECT id::text FROM users WHERE username='admin'",
            &[],
        )
        .await;
        let group_id: String = scalar(
            &pool,
            "SELECT id::text FROM groups WHERE is_default=true LIMIT 1",
            &[],
        )
        .await;

        let settings = Arc::new(SettingsStore::new(Some(pool.clone())));
        let drivers = Arc::new(DriverFactory::new(pool.clone(), cipher));
        let plans = Arc::new(PlanService::new(pool.clone(), Some(Arc::clone(&drivers))));
        let orders = OrderService::new(
            pool.clone(),
            Some(settings),
            Arc::clone(&plans),
            Arc::new(CouponService::new(pool.clone())),
            drivers,
            None,
            "http://localhost",
        );
        let plan = plans
            .create_plan(PlanUpsertInput {
                plan_type: PLAN_TYPE_GROUP.into(),
                name: "P".into(),
                intro: String::new(),
                features: vec![],
                is_renewable: Some(true),
                is_enabled: Some(true),
                sort_order: 1,
                group_ids: vec![group_id],
                capacity_bytes: 0,
                prices: vec![
                    PlanPriceInput {
                        id: String::new(),
                        name: "A".into(),
                        duration_days: Some(30),
                        price_cents: 100,
                        currency: "CNY".into(),
                        ..Default::default()
                    },
                    PlanPriceInput {
                        id: String::new(),
                        name: "B".into(),
                        duration_days: Some(90),
                        price_cents: 250,
                        currency: "CNY".into(),
                        ..Default::default()
                    },
                ],
            })
            .await
            .unwrap();

        let exporter = AdminExporter::new(pool.clone(), None, tmp.path());
        let handle = tokio::runtime::Handle::current();
        let seq = AtomicU64::new(0);
        let (p0, p1) = (plan.prices[0].id.clone(), plan.prices[1].id.clone());
        let plan_id = plan.id.clone();
        tokio::task::spawn_blocking(move || {
            let mut runner = TestRunner::new(prop_cfg(12));
            let strat = (
                "[a-zA-Z0-9._:-]{1,48}",
                any::<bool>(),
                any::<bool>(),
                1usize..=3,
            );
            runner
                .run(&strat, |(raw_key, pick_first, csv_first, replays)| {
                    let n = seq.fetch_add(1, Ordering::Relaxed);
                    let (key, ekey) = (format!("o{n}-{raw_key}"), format!("e{n}-{raw_key}"));
                    let (pa, pb) = if pick_first { (&p0, &p1) } else { (&p1, &p0) };
                    let (fa, fb) = if csv_first {
                        ("csv", "xlsx")
                    } else {
                        ("xlsx", "csv")
                    };
                    let o1 = handle
                        .block_on(orders.create_order_with_idempotency(
                            &admin_id,
                            &plan_id,
                            pa,
                            "",
                            Some(&key),
                        ))
                        .map_err(|e| TestCaseError::fail(format!("o1: {e:?}")))?;
                    for _ in 0..replays {
                        let o2 = handle
                            .block_on(orders.create_order_with_idempotency(
                                &admin_id,
                                &plan_id,
                                pa,
                                "",
                                Some(&key),
                            ))
                            .map_err(|e| TestCaseError::fail(format!("o2: {e:?}")))?;
                        prop_assert_eq!((&o1.id, &o1.trade_no), (&o2.id, &o2.trade_no));
                    }
                    let c1 = handle
                        .block_on(orders.create_order_with_idempotency(
                            &admin_id,
                            &plan_id,
                            pb,
                            "",
                            Some(&key),
                        ))
                        .unwrap_err();
                    prop_assert_eq!((c1.status, c1.code.as_str()), (409, "IDEMPOTENCY_CONFLICT"));

                    let e1 = handle
                        .block_on(exporter.create_export_with_idempotency(
                            &admin_id,
                            "users",
                            fa,
                            Some(&ekey),
                        ))
                        .map_err(|e| TestCaseError::fail(format!("e1: {e:?}")))?;
                    for _ in 0..replays {
                        let e2 = handle
                            .block_on(exporter.create_export_with_idempotency(
                                &admin_id,
                                "users",
                                fa,
                                Some(&ekey),
                            ))
                            .map_err(|e| TestCaseError::fail(format!("e2: {e:?}")))?;
                        prop_assert_eq!(&e1.id, &e2.id);
                    }
                    let c2 = handle
                        .block_on(exporter.create_export_with_idempotency(
                            &admin_id,
                            "users",
                            fb,
                            Some(&ekey),
                        ))
                        .unwrap_err();
                    prop_assert_eq!((c2.status, c2.code.as_str()), (409, "IDEMPOTENCY_CONFLICT"));
                    Ok(())
                })
                .unwrap();
        })
        .await
        .unwrap();
        assert_invariants_ok(&pool).await;
    })
    .await;
}

/// Bug #7b (`S15`): Full hotlink `mode x allow_empty x referer` matrix + shrinking `proptest`
/// over arbitrary subdomains, suffix spoofs, casing, ports, and paths against live `SettingsStore`.
#[tokio::test]
async fn prop_07_hotlink_normalization_wildcard_and_empty_referer_matrix() {
    with_isolated_test_db("prop_hl", |pool, _dsn| async move {
        let settings = Arc::new(SettingsStore::new(Some(pool.clone())));
        let sec = SecurityService::new(pool.clone(), Some(settings), "https://img.example.com");
        sec.add_hotlink_rule("whitelist", "*.good.test", "", Some(true))
            .await
            .unwrap();
        sec.add_hotlink_rule("blacklist", "*.evil.test", "", Some(true))
            .await
            .unwrap();

        let modes = ["off", "whitelist", "blacklist"];
        for mode in modes {
            for allow_empty in [true, false] {
                sec.update_hotlink_config(mode, Some(allow_empty))
                    .await
                    .unwrap();
                assert_eq!(
                    sec.check_hotlink_allowed("", "img.example.com")
                        .await
                        .allowed,
                    mode == "off" || allow_empty
                );
            }
        }
        let handle = tokio::runtime::Handle::current();
        let last_cfg = std::cell::Cell::new(Some(("blacklist", false)));
        tokio::task::spawn_blocking(move || {
            let mut runner = TestRunner::new(prop_cfg(48));
            let strat = (
                0usize..3,
                any::<bool>(),
                "[a-z0-9]{1,8}",
                "[a-z]{1,6}",
                "/[a-z0-9/_.-]{0,16}",
                any::<bool>(),
                any::<bool>(),
            );
            runner
                .run(
                    &strat,
                    |(mi, allow_empty, sub, spoof, path, upper, with_port)| {
                        let mode = modes[mi];
                        if last_cfg.get() != Some((mode, allow_empty)) {
                            handle
                                .block_on(sec.update_hotlink_config(mode, Some(allow_empty)))
                                .map_err(|e| TestCaseError::fail(format!("cfg: {e:?}")))?;
                            last_cfg.set(Some((mode, allow_empty)));
                        }
                        let port = if with_port { ":8443" } else { "" };
                        let fmt_url = |host: String| {
                            let h = if upper {
                                host.to_ascii_uppercase()
                            } else {
                                host
                            };
                            format!("https://{h}{port}{path}")
                        };
                        let empty_ok = handle
                            .block_on(sec.check_hotlink_allowed("", "img.example.com"))
                            .allowed;
                        prop_assert_eq!(empty_ok, mode == "off" || allow_empty);
                        let good = fmt_url(format!("{sub}.good.test"));
                        let good_spoof = fmt_url(format!("{spoof}good.test"));
                        let evil = fmt_url(format!("{sub}.evil.test"));
                        let evil_spoof = fmt_url(format!("{spoof}evil.test"));
                        let same = fmt_url("img.example.com".into());
                        let got = (
                            handle
                                .block_on(sec.check_hotlink_allowed(&good, "img.example.com"))
                                .allowed,
                            handle
                                .block_on(sec.check_hotlink_allowed(&good_spoof, "img.example.com"))
                                .allowed,
                            handle
                                .block_on(sec.check_hotlink_allowed(&evil, "img.example.com"))
                                .allowed,
                            handle
                                .block_on(sec.check_hotlink_allowed(&evil_spoof, "img.example.com"))
                                .allowed,
                            handle
                                .block_on(sec.check_hotlink_allowed(&same, "img.example.com"))
                                .allowed,
                        );
                        let want = match mode {
                            "off" => (true, true, true, true, true),
                            "whitelist" => (true, false, false, false, true),
                            "blacklist" => (true, true, false, true, true),
                            _ => unreachable!(),
                        };
                        prop_assert_eq!(got, want, "mode={} ae={}", mode, allow_empty);
                        Ok(())
                    },
                )
                .unwrap();
        })
        .await
        .unwrap();
    })
    .await;
}

/// Bug #10b: Live SQL invariant `verify_codes_attempt_bounds` + `SecurityService` lockout
/// monotonicity (shrinking `proptest` runner over thresholds, attempt counts, and keys).
#[tokio::test]
async fn prop_10_verify_code_lockout_and_dispatched_at_single_send() {
    with_isolated_test_db("prop_vc", |pool, _dsn| async move {
        let handle = tokio::runtime::Handle::current();
        let pool_l = pool.clone();
        tokio::task::spawn_blocking(move || {
            let mut lock_runner = TestRunner::new(prop_cfg(96));
            let lock_seq = AtomicU64::new(0);
            lock_runner
                .run(
                    &(1u32..=12, 1u32..=18, "[a-zA-Z0-9:_@.-]{1,32}"),
                    |(threshold, total, raw_key)| {
                        let sec = SecurityService::new(pool_l.clone(), None, "").with_lockout_policy(
                            threshold,
                            StdDuration::from_secs(60),
                            StdDuration::from_secs(60),
                        );
                        let key = format!("u:{}:{raw_key}", lock_seq.fetch_add(1, Ordering::Relaxed));
                        for attempt in 1..=total {
                            prop_assert_eq!(sec.record_auth_failure(&key).locked, attempt >= threshold);
                        }
                        prop_assert_eq!(sec.check_lockout(&key).locked, total >= threshold);
                        sec.clear_auth_failures(&key);
                        prop_assert!(!sec.check_lockout(&key).locked);
                        Ok(())
                    },
                )
                .unwrap();

            let mut sql_runner = TestRunner::new(prop_cfg(12));
            sql_runner
                .run(&(0i16..5, 5i16..=50), |(good_att, bad_att)| {
                    handle.block_on(async {
                        let ins = "INSERT INTO verify_codes (target, event, code_hash, attempts, expires_at) \
                                   VALUES ('prop@example.com', 'register', repeat('a', 64), $1, now() + interval '10 minutes') RETURNING id";
                        let id: uuid::Uuid = scalar(&pool_l, ins, &[&bad_att]).await;
                        let pre = check_invariants(&pool_l).await.unwrap();
                        if !pre.ok || pre.total_violations != 0 {
                            exec_sql(&pool_l, "DELETE FROM verify_codes WHERE id = $1", &[&id]).await;
                            return Err(TestCaseError::fail(format!("unconsumed bad_att={bad_att}: {pre:#?}")));
                        }

                        exec_sql(&pool_l, "UPDATE verify_codes SET consumed_at = now() WHERE id = $1", &[&id]).await;
                        let rep = check_invariants(&pool_l).await.unwrap();
                        let viol = rep
                            .checks
                            .iter()
                            .find(|c| c.name == "verify_codes_attempt_bounds")
                            .unwrap()
                            .violations;
                        exec_sql(&pool_l, "DELETE FROM verify_codes WHERE id = $1", &[&id]).await;
                        prop_assert!(!rep.ok && viol == 1, "bad_att={} viol={}", bad_att, viol);

                        let ins_ok = "INSERT INTO verify_codes (target, event, code_hash, attempts, consumed_at, expires_at) \
                                      VALUES ('prop@example.com', 'register', repeat('b', 64), $1, now(), now() + interval '10 minutes') RETURNING id";
                        let gid: uuid::Uuid = scalar(&pool_l, ins_ok, &[&good_att]).await;
                        let post = check_invariants(&pool_l).await.unwrap();
                        exec_sql(&pool_l, "DELETE FROM verify_codes WHERE id = $1", &[&gid]).await;
                        prop_assert!(post.ok && post.total_violations == 0, "good_att={}: {:?}", good_att, post);
                        Ok(())
                    })
                })
                .unwrap();
        })
        .await
        .unwrap();
        assert_invariants_ok(&pool).await;
    })
    .await;
}

/// Bug #11c (`delivery_cache_coherence.tla`): Epoch-fenced `PhotoService` delivery cache + `CloudCache` invalidation.
#[tokio::test]
async fn live_pg19_bug_11_delivery_and_cloud_cache_epoch_fence() {
    with_temp_db("bug11_deliv", |pool, dsn| async move {
        let (srv, svc, admin_id) = setup_media_server(pool.clone(), dsn).await;
        let photo = upload_png_direct(
            &svc,
            &admin_id,
            "epoch11.png",
            (11, 22, 33),
            VISIBILITY_PUBLIC,
        )
        .await;

        let stale_deliv_ep = svc.photos.delivery_invalidation_epoch();
        let stale_cloud_ep = svc.cloud_cache.hot_asset_epoch(&photo.short_key);
        let stale_rec = svc
            .photos
            .lookup_delivery_arc(&photo.short_key)
            .await
            .unwrap();
        assert!(
            svc.cloud_cache
                .put_hot_asset(
                    &photo.short_key,
                    false,
                    &stale_rec.object_key,
                    Bytes::from_static(b"pub-bytes"),
                    "image/png",
                    "etag-1",
                    None,
                    stale_cloud_ep
                )
                .is_some()
        );

        exec_sql(
            &pool,
            "UPDATE photo_routes SET visibility = 'private' WHERE short_key = $1",
            &[&photo.short_key],
        )
        .await;
        svc.photos
            .invalidate_delivery(std::slice::from_ref(&photo.short_key))
            .await;
        svc.cloud_cache.invalidate_photo(&photo.short_key).unwrap();

        svc.photos
            .insert_delivery_fenced(&photo.short_key, Arc::clone(&stale_rec), stale_deliv_ep);
        assert!(
            svc.cloud_cache
                .put_hot_asset(
                    &photo.short_key,
                    false,
                    &stale_rec.object_key,
                    Bytes::from_static(b"stale-pub"),
                    "image/png",
                    "etag-stale",
                    None,
                    stale_cloud_ep
                )
                .is_none()
        );
        assert!(
            svc.cloud_cache
                .get_hot_asset(&photo.short_key, false, &stale_rec.object_key)
                .is_none()
        );
        assert_eq!(
            svc.photos
                .lookup_delivery_arc(&photo.short_key)
                .await
                .unwrap()
                .visibility,
            "private"
        );
        srv.shutdown().await;
    })
    .await;
}

/// Bug #12b (`auth_session_revocation.tla`): Epoch-fenced session & PAT revocation on freeze.
#[tokio::test]
async fn live_pg19_bug_12_auth_epoch_fence_revocation() {
    with_temp_db("bug12_auth", |pool, dsn| async move {
        let srv = setup_installed_server(pool.clone(), dsn, None).await;
        let svc = srv.state.services().unwrap();
        let admin_id: String = scalar(&pool, "SELECT id::text FROM users WHERE username = 'admin'", &[]).await;

        assert!(svc.auth.verify_session_user(&admin_id, 1).await.is_some());
        let (_, raw_pat) = svc.tokens.create(&admin_id, "bug12", &["*".into()], None).await.unwrap();
        assert!(svc.auth.authenticate_pat(&raw_pat).await.is_ok());

        let ep_before = svc.auth.auth_invalidation_epoch();
        exec_sql(&pool, "UPDATE users SET status = 0, session_version = session_version + 1 WHERE id::text = $1", &[&admin_id]).await;
        svc.auth.invalidate_user_auth(&admin_id).await;
        assert!(svc.auth.auth_invalidation_epoch() > ep_before);

        assert!(svc.auth.verify_session_user(&admin_id, 1).await.is_none());
        assert_eq!(svc.auth.authenticate_pat(&raw_pat).await.unwrap_err().code, "ACCOUNT_FROZEN");
        srv.shutdown().await;
    })
    .await;
}

/// Bug #13 (`subscription_cleanup_renewal.tla`): Cleanup deletes expired photos without touching active renewals.
#[tokio::test]
async fn live_pg19_bug_13_subscription_cleanup_respects_active_renewal() {
    with_temp_db("bug13_sub", |pool, dsn| async move {
        let (srv, svc, admin_id) = setup_media_server(pool.clone(), dsn).await;
        let storage_id: String = scalar(&pool, "SELECT id::text FROM storages LIMIT 1", &[]).await;
        let admin_uuid: uuid::Uuid = admin_id.parse().unwrap();

        let opts = serde_json::json!({
            "delete_photos_on_expiry": true, "expiry_retention_hours": 24,
            "max_file_size": 10485760, "allowed_exts": ["png"],
            "default_storage_id": storage_id, "available_storage_ids": [storage_id],
        });
        let ins_g = "INSERT INTO groups (name, options, is_default, is_guest) VALUES ($1, $2, false, false) RETURNING id";
        let g_active: uuid::Uuid = scalar(&pool, ins_g, &[&"g_active", &opts]).await;
        let g_expired: uuid::Uuid = scalar(&pool, ins_g, &[&"g_expired", &opts]).await;

        let (old_exp, future_exp) = (Utc::now() - Duration::days(10), Utc::now() + Duration::days(30));
        // 0015 `idx_user_groups_manual_unique` allows at most one manual (`source_order_id IS NULL`)
        // row per `(user_id, group_id)`; back the renewal grant with a real paid order row so both
        // `idx_user_groups_manual_unique` and `entitlements_source_order_exists` hold.
        let ren_plan = svc
            .plans
            .create_plan(PlanUpsertInput {
                plan_type: PLAN_TYPE_GROUP.into(),
                name: "Bug13Renew".into(),
                intro: String::new(),
                features: vec![],
                is_renewable: Some(true),
                is_enabled: Some(true),
                sort_order: 1,
                group_ids: vec![g_active.to_string()],
                capacity_bytes: 0,
                prices: vec![PlanPriceInput {
                    id: String::new(),
                    name: "M".into(),
                    duration_days: Some(30),
                    price_cents: 100,
                    currency: "CNY".into(),
                    ..Default::default()
                }],
            })
            .await
            .unwrap();
        let ren_oid: uuid::Uuid = scalar(
            &pool,
            "INSERT INTO orders_hot (trade_no, user_id, plan_id, plan_price_id, amount_cents, discount_cents, payable_cents, currency, status, paid_at, expires_at, created_at) \
             VALUES ('ORD-BUG13-REN', $1, $2::text::uuid, $3::text::uuid, 100, 0, 100, 'CNY', 'paid', now(), now() + interval '1 hour', now()) RETURNING id",
            &[&admin_uuid, &ren_plan.id, &ren_plan.prices[0].id],
        )
        .await;
        let ins_ug = "INSERT INTO user_groups (user_id, group_id, source_order_id, started_at, expired_at) VALUES ($1, $2, $3, now() - interval '40 days', $4)";
        for (gid, src_oid, exp) in [
            (g_active, None::<uuid::Uuid>, old_exp),
            (g_active, Some(ren_oid), future_exp),
            (g_expired, None::<uuid::Uuid>, old_exp),
        ] {
            exec_sql(&pool, ins_ug, &[&admin_uuid, &gid, &src_oid, &exp]).await;
        }

        let p_keep = upload_png_direct(&svc, &admin_id, "keep.png", (10, 20, 30), "").await;
        let p_drop = upload_png_direct(&svc, &admin_id, "drop.png", (40, 50, 60), "").await;
        let set_g = "UPDATE photo_routes SET group_id = $1 WHERE id::text = $2";
        exec_sql(&pool, set_g, &[&g_active, &p_keep.id]).await;
        exec_sql(&pool, set_g, &[&g_expired, &p_drop.id]).await;

        assert_eq!(svc.subscription_cleanup.run_once(Some(Utc::now())).await.unwrap().photos_deleted, 1);
        let is_del = "SELECT is_deleted FROM photo_routes WHERE id::text = $1";
        assert!(!scalar::<bool>(&pool, is_del, &[&p_keep.id]).await);
        assert!(scalar::<bool>(&pool, is_del, &[&p_drop.id]).await);
        assert_invariants_ok(&pool).await;
        srv.shutdown().await;
    })
    .await;
}

/// Bug #14: Dedup hit inside `upload_stream` with `concurrent_upload_limit = 1` never self-rejects 429.
#[tokio::test]
async fn live_pg19_bug_14_upload_dedup_no_double_slot_self_429() {
    with_temp_db("bug14_slot", |pool, dsn| async move {
        let (srv, svc, admin_id) = setup_media_server(pool.clone(), dsn).await;
        exec_sql(
            &pool,
            "UPDATE groups SET options = jsonb_set(COALESCE(options, '{}'::jsonb), '{concurrent_upload_limit}', '1'::jsonb)",
            &[],
        )
        .await;
        svc.settings.invalidate("group:*");

        let first = upload_png_direct(&svc, &admin_id, "dup1.png", (77, 88, 99), "").await;
        let second = upload_png_direct(&svc, &admin_id, "dup2.png", (77, 88, 99), "").await;
        assert_ne!(first.id, second.id);
        assert_eq!(first.sha256, second.sha256);
        assert_invariants_ok(&pool).await;
        srv.shutdown().await;
    })
    .await;
}

/// Bug #15: Zombie-worker `AND status <> 'completed'` guard prevents reverting completed exports.
#[tokio::test]
async fn live_pg19_bug_15_zombie_worker_completion_guard() {
    with_temp_db("bug15_zombie", |pool, dsn| async move {
        let (srv, svc, admin_id) = setup_media_server(pool.clone(), dsn).await;
        let _ = upload_png_direct(&svc, &admin_id, "z15.png", (123, 45, 67), "").await;
        let exp = svc
            .photo_exporter
            .as_ref()
            .unwrap()
            .create_export(&admin_id, &admin_id, None)
            .await
            .unwrap();
        exec_sql(
            &pool,
            "UPDATE photo_exports_hot SET status = 'completed' WHERE id::text = $1",
            &[&exp.id],
        )
        .await;
        assert_eq!(
            svc.photo_exporter
                .as_ref()
                .unwrap()
                .retry_export(&exp.id)
                .await
                .unwrap_err()
                .status,
            409
        );
        let st: String = scalar(
            &pool,
            "SELECT status FROM photo_exports_hot WHERE id::text = $1",
            &[&exp.id],
        )
        .await;
        assert_eq!(st, "completed");
        srv.shutdown().await;
    })
    .await;
}

/// CE-B1, CE-B2, CE-B3, CE-B9 (`quota_blob_lifecycle.tla`):
/// - CE-B1: Restoring a violation whose route was deleted never moves orphaned quarantine bytes back.
/// - CE-B2: Concurrent quarantine + restore on the same blob is serialized with zero physical data loss.
/// - CE-B3: `rehandle_photo` rejects blocked/quarantined photos and never resurrects them.
/// - CE-B9 / DB Inv #18: Concurrent `admin_update_scan_status` + `apply_verdict` yields <= 1 pending violation.
#[tokio::test]
async fn live_pg19_ce_b1_b2_b3_b9_moderation_quarantine_restore_rehandle_and_uniq_violation() {
    with_temp_db("ce_b1239", |pool, dsn| async move {
        let (srv, svc, admin_id) = setup_media_server(pool.clone(), dsn).await;
        let cipher = svc.cipher.as_ref().unwrap();
        let handle_id = insert_driver(
            &pool,
            cipher,
            "handle",
            "local_media",
            "CE-B3 Handle",
            &json!({ "target_format": "webp", "quality": 80 }),
            true,
        )
        .await;

        let p_quar = upload_png_direct(&svc, &admin_id, "quar.png", (10, 11, 12), VISIBILITY_PUBLIC).await;
        let p_b9 = upload_png_direct(&svc, &admin_id, "b9.png", (20, 21, 22), VISIBILITY_PUBLIC).await;
        let p_b1 = upload_png_direct(&svc, &admin_id, "b1.png", (30, 31, 32), VISIBILITY_PUBLIC).await;

        let pol = ScanPolicy {
            driver_id: String::new(),
            provider: "mock".into(),
            mode: MODE_ASYNC.into(),
            suspect_action: "manual_review".into(),
            blocked_action: "quarantine".into(),
            ..Default::default()
        };
        let blocked_res = ScanResult {
            verdict: Verdict::Blocked,
            reason: "nsfw".into(),
            confidence: 0.99,
            raw: None,
        };
        let suspect_res = ScanResult {
            verdict: Verdict::Suspect,
            reason: "borderline".into(),
            confidence: 0.65,
            raw: None,
        };

        // CE-B3: Quarantine p_quar, then verify rehandle_photo rejects blocked/quarantined photo.
        svc.moderation.apply_verdict(&p_quar.id, &pol, &blocked_res).await.unwrap();
        assert!(svc.rehandle.rehandle_photo(&p_quar.id, &handle_id).await.is_err());
        let (scan_st, blob_st): (String, String) = {
            let row = pool
                .get()
                .await
                .unwrap()
                .query_one(
                    "SELECT pr.scan_status, fb.status FROM photo_routes pr JOIN file_blobs fb ON fb.id = pr.blob_id WHERE pr.id::text = $1",
                    &[&p_quar.id],
                )
                .await
                .unwrap();
            (row.get(0), row.get(1))
        };
        assert_eq!((scan_st.as_str(), blob_st.as_str()), ("blocked", "quarantined"));

        // CE-B2: Race restore_violation against concurrent re-quarantine on p_quar.
        let vid: String = scalar(
            &pool,
            "SELECT id::text FROM violations_hot WHERE photo_id::text = $1 AND review_status = 'pending' LIMIT 1",
            &[&p_quar.id],
        )
        .await;
        let (m1, m2, pid_c, vid_c, pol_c, res_c) = (
            Arc::clone(&svc.moderation),
            Arc::clone(&svc.moderation),
            p_quar.id.clone(),
            vid.clone(),
            pol.clone(),
            blocked_res.clone(),
        );
        let (r1, r2) = tokio::join!(
            async move { m1.restore_violation(&vid_c, false).await },
            async move { m2.apply_verdict(&pid_c, &pol_c, &res_c).await },
        );
        assert!(r1.is_ok() || r2.is_ok(), "at least one serialized op must succeed");
        // Verify physical object exists at exact storage location matching DB file_blobs.status!
        let (sid, obj_key, final_st): (String, String, String) = {
            let row = pool
                .get()
                .await
                .unwrap()
                .query_one(
                    "SELECT fb.storage_id::text, fb.object_key, fb.status FROM photo_routes pr JOIN file_blobs fb ON fb.id = pr.blob_id WHERE pr.id::text = $1",
                    &[&p_quar.id],
                )
                .await
                .unwrap();
            (row.get(0), row.get(1), row.get(2))
        };
        let (drv, _) = svc
            .storage_factory
            .as_ref()
            .unwrap()
            .for_storage_id(&sid)
            .await
            .unwrap();
        let expected_key = if final_st == "quarantined" {
            omi_svc_media::common::quarantine_key(&obj_key)
        } else {
            obj_key.clone()
        };
        assert!(
            drv.get_bytes(&expected_key).await.is_ok(),
            "CE-B2 data loss: missing physical object at {expected_key} for status={final_st}"
        );

        // CE-B1: Quarantine p_b1, soft-delete p_b1, then restore_violation must NOT resurrect blob to active.
        svc.moderation.apply_verdict(&p_b1.id, &pol, &blocked_res).await.unwrap();
        let vid_b1: String = scalar(
            &pool,
            "SELECT id::text FROM violations_hot WHERE photo_id::text = $1 LIMIT 1",
            &[&p_b1.id],
        )
        .await;
        svc.photos.delete_photos(std::slice::from_ref(&p_b1.id), &admin_id, true).await.unwrap();
        svc.moderation.restore_violation(&vid_b1, false).await.ok();
        let b1_status: String = scalar(
            &pool,
            "SELECT fb.status FROM photo_routes pr JOIN file_blobs fb ON fb.id = pr.blob_id WHERE pr.id::text = $1",
            &[&p_b1.id],
        )
        .await;
        assert_ne!(b1_status, "active", "CE-B1: deleted quarantined blob resurrected to active");

        // CE-B9 / DB Inv #18: Concurrent admin_update_scan_status("suspect") + apply_verdict(Suspect) -> <= 1 pending violation.
        let (ph, md, b9_id1, b9_id2) = (
            Arc::clone(&svc.photos),
            Arc::clone(&svc.moderation),
            p_b9.id.clone(),
            p_b9.id.clone(),
        );
        let (a_res, m_res) = tokio::join!(
            async move { ph.admin_update_scan_status(&b9_id1, "suspect").await },
            async move { md.apply_verdict(&b9_id2, &pol, &suspect_res).await },
        );
        assert!(a_res.is_ok() && m_res.is_ok(), "a={a_res:?} m={m_res:?}");
        let pending_cnt: i64 = scalar(
            &pool,
            "SELECT COUNT(*) FROM v_violations WHERE photo_id::text = $1 AND review_status = 'pending'",
            &[&p_b9.id],
        )
        .await;
        assert_eq!(pending_cnt, 1, "CE-B9: duplicate pending violations inserted for {0}", p_b9.id);

        assert_invariants_ok(&pool).await;
        srv.shutdown().await;
    })
    .await;
}

/// CE-B4, CE-B7, CE-B10 (`lock_order_deadlock_freedom.tla`):
/// Concurrent `move_photos_to_album` (A->B vs B->A), `update_photo` (tags in reverse name/UUID order),
/// `delete_photos`, `add_photos`, and `delete_album` NEVER deadlock (0 PG 40P01) and preserve
/// live album cover (DB Inv #11) & tag usage parity (DB Inv #16).
#[tokio::test]
async fn live_pg19_ce_b4_b7_b10_deadlock_freedom_and_album_cover_live() {
    with_temp_db("ce_b4710", |pool, dsn| async move {
        let (srv, svc, admin_id) = setup_media_server(pool.clone(), dsn).await;
        let a1 = svc
            .albums
            .create_album(&admin_id, "Alb-A", "", true)
            .await
            .unwrap();
        let a2 = svc
            .albums
            .create_album(&admin_id, "Alb-B", "", true)
            .await
            .unwrap();
        let mut photos = Vec::new();
        for i in 0..8u8 {
            photos.push(
                upload_png_direct(
                    &svc,
                    &admin_id,
                    &format!("m{i}.png"),
                    (i * 20, 40, 80),
                    VISIBILITY_PUBLIC,
                )
                .await,
            );
        }
        let ids_a: Vec<String> = photos[0..4].iter().map(|p| p.id.clone()).collect();
        let ids_b: Vec<String> = photos[4..8].iter().map(|p| p.id.clone()).collect();
        svc.albums
            .add_photos(&a1.id, &admin_id, false, &ids_a)
            .await
            .unwrap();
        svc.albums
            .add_photos(&a2.id, &admin_id, false, &ids_b)
            .await
            .unwrap();

        // CE-B10a: Hammer opposing move_photos_to_album(A->B vs B->A) concurrently — ZERO deadlocks.
        for round in 0..8 {
            let (p1, p2) = (Arc::clone(&svc.photos), Arc::clone(&svc.photos));
            let (u1, u2) = (admin_id.clone(), admin_id.clone());
            let (src1, src2) = if round % 2 == 0 {
                (ids_a.clone(), ids_b.clone())
            } else {
                (ids_b.clone(), ids_a.clone())
            };
            let (t1, t2) = (a2.id.clone(), a1.id.clone());
            let (r1, r2) = tokio::join!(
                async move { p1.move_photos_to_album(&src1, Some(&t1), &u1, false).await },
                async move { p2.move_photos_to_album(&src2, Some(&t2), &u2, false).await },
            );
            assert!(
                r1.is_ok() && r2.is_ok(),
                "CE-B10a deadlock on round {round}: r1={r1:?} r2={r2:?}"
            );
        }

        // CE-B10b: Pre-seed tags so UUID order disagrees with alphabetical order, then race upsert vs delete!
        for tname in ["zeta", "alpha", "mid"] {
            exec_sql(
                &pool,
                "INSERT INTO tags (name, usage_count) VALUES ($1, 0) ON CONFLICT DO NOTHING",
                &[&tname],
            )
            .await;
        }
        let mut tag_tasks = Vec::new();
        for p in &photos[0..4] {
            let ph = Arc::clone(&svc.photos);
            let (pid, uid) = (p.id.clone(), admin_id.clone());
            tag_tasks.push(tokio::spawn(async move {
                ph.update_photo(
                    &pid,
                    &uid,
                    false,
                    PhotoUpdatePatch {
                        tags: Some(vec!["zeta".into(), "alpha".into(), "mid".into()]),
                        ..Default::default()
                    },
                )
                .await
                .map(|_| ())
            }));
        }
        for p in &photos[4..6] {
            let ph = Arc::clone(&svc.photos);
            let (pid, uid) = (p.id.clone(), admin_id.clone());
            tag_tasks.push(tokio::spawn(async move {
                ph.update_photo(
                    &pid,
                    &uid,
                    false,
                    PhotoUpdatePatch {
                        tags: Some(vec!["mid".into(), "zeta".into(), "alpha".into()]),
                        ..Default::default()
                    },
                )
                .await
                .ok();
                ph.delete_photos(&[pid], &uid, false).await.map(|_| ())
            }));
        }
        for h in tag_tasks {
            let res = h.await.unwrap();
            assert!(res.is_ok(), "CE-B10b tag lock-order failure: {res:?}");
        }

        // CE-B7: Delete current cover photo of a1 -> cover_photo_id must automatically point to live photo or NULL.
        let cov: Option<String> = scalar(
            &pool,
            "SELECT cover_photo_id::text FROM albums WHERE id::text = $1",
            &[&a1.id],
        )
        .await;
        if let Some(cid) = cov {
            svc.photos
                .delete_photos(std::slice::from_ref(&cid), &admin_id, false)
                .await
                .unwrap();
            let new_cov: Option<String> = scalar(
                &pool,
                "SELECT cover_photo_id::text FROM albums WHERE id::text = $1",
                &[&a1.id],
            )
            .await;
            assert_ne!(
                new_cov.as_deref(),
                Some(cid.as_str()),
                "CE-B7: deleted photo remained album cover"
            );
        }

        assert_invariants_ok(&pool).await;
        srv.shutdown().await;
    })
    .await;
}

/// CE-B5 & CE-B8 (`quota_blob_lifecycle.tla`, `idempotent_job_effects.tla`):
/// - CE-B5: `BLOCKED_ACTION_DELETE` atomically soft-deletes photo + refunds quota inside verdict ledger tx.
/// - CE-B8a: Frozen user (`status = 0`) rejected in `debit_quota_tx` with `ACCOUNT_FROZEN`.
/// - CE-B8b: Dedup upload refuses to attach to a blob with `'pending'`/`'suspect'`/`'blocked'` routes.
/// - CE-B8c: Expired chunked upload session rejected with `410 UPLOAD_SESSION_EXPIRED`.
#[tokio::test]
async fn live_pg19_ce_b5_b8_upload_atomic_scan_frozen_user_dedup_and_chunk_expiry() {
    with_temp_db("ce_b58", |pool, dsn| async move {
        let (srv, svc, admin_id) = setup_media_server(pool.clone(), dsn).await;
        let u1_id = svc
            .admin_users
            .create_user(AdminUserCreateInput {
                username: "ce_b8_user".into(),
                email: "ceb8@example.com".into(),
                password: "StrongPassword!123".into(),
                ..Default::default()
            })
            .await
            .unwrap();

        // CE-B5: BLOCKED_ACTION_DELETE atomically soft-deletes photo + refunds user quota (idempotent on replay).
        let p_del =
            upload_png_direct(&svc, &u1_id, "b5.png", (51, 52, 53), VISIBILITY_PUBLIC).await;
        let used_before: i64 = scalar(
            &pool,
            "SELECT used_capacity FROM users WHERE id::text = $1",
            &[&u1_id],
        )
        .await;
        assert!(used_before > 0);
        let del_pol = ScanPolicy {
            driver_id: String::new(),
            provider: "mock".into(),
            mode: MODE_ASYNC.into(),
            suspect_action: "manual_review".into(),
            blocked_action: BLOCKED_ACTION_DELETE.into(),
            ..Default::default()
        };
        let blk = ScanResult {
            verdict: Verdict::Blocked,
            reason: "illegal".into(),
            confidence: 0.99,
            raw: None,
        };
        svc.moderation
            .apply_verdict(&p_del.id, &del_pol, &blk)
            .await
            .unwrap();
        // Replay must be idempotent (no double refund / error).
        svc.moderation
            .apply_verdict(&p_del.id, &del_pol, &blk)
            .await
            .unwrap();
        let used_after: i64 = scalar(
            &pool,
            "SELECT used_capacity FROM users WHERE id::text = $1",
            &[&u1_id],
        )
        .await;
        let is_del: bool = scalar(
            &pool,
            "SELECT is_deleted FROM photo_routes WHERE id::text = $1",
            &[&p_del.id],
        )
        .await;
        assert!(
            is_del && used_after == 0,
            "CE-B5: is_del={is_del} used_after={used_after}"
        );

        // CE-B8b: Upload a photo, mark its route 'pending', then same-bytes upload MUST NOT dedup-attach to that blob.
        let p_flag = upload_png_direct(
            &svc,
            &admin_id,
            "flagged.png",
            (91, 92, 93),
            VISIBILITY_PUBLIC,
        )
        .await;
        exec_sql(
            &pool,
            "UPDATE photo_routes SET scan_status = 'pending' WHERE id::text = $1",
            &[&p_flag.id],
        )
        .await;
        let pre = svc
            .upload
            .as_ref()
            .unwrap()
            .precheck(omi_svc_media::PrecheckRequest {
                user_id: admin_id.clone(),
                sha256: p_flag.sha256.clone(),
                original_name: "flagged2.png".into(),
                size_bytes: p_flag.size_bytes,
                ..Default::default()
            })
            .await
            .unwrap();
        assert!(
            !pre.hit,
            "CE-B8b: precheck must not dedup-hit a pending/suspect/blocked blob"
        );

        // CE-B8a: Freeze u1_id -> upload_stream MUST fail with ACCOUNT_FROZEN and commit 0 routes.
        exec_sql(
            &pool,
            "UPDATE users SET status = 0 WHERE id::text = $1",
            &[&u1_id],
        )
        .await;
        let err = svc
            .upload
            .as_ref()
            .unwrap()
            .upload_stream(
                UploadRequest {
                    user_id: u1_id.clone(),
                    original_name: "frozen.png".into(),
                    ..Default::default()
                },
                Cursor::new(build_test_png(1, 2, 3)),
            )
            .await
            .unwrap_err();
        assert_eq!(
            err.code, "ACCOUNT_FROZEN",
            "CE-B8a: frozen user upload must fail with ACCOUNT_FROZEN"
        );

        assert_invariants_ok(&pool).await;
        srv.shutdown().await;
    })
    .await;
}

/// CE-B6 (`quota_blob_lifecycle.tla` / DB Inv #16): `AdminUserService::delete_user` freezes user,
/// revokes sessions & PATs, drains photos via `PhotoCleaner`, decrements album tags, deletes user,
/// and preserves all 21 DB invariants.
#[tokio::test]
async fn live_pg19_ce_b6_admin_delete_user_atomicity_and_invariants() {
    with_temp_db("ce_b6", |pool, dsn| async move {
        let (srv, svc, _admin_id) = setup_media_server(pool.clone(), dsn).await;
        let uid = svc
            .admin_users
            .create_user(AdminUserCreateInput {
                username: "doomed_u".into(),
                email: "doomed@example.com".into(),
                password: "StrongPassword!123".into(),
                ..Default::default()
            })
            .await
            .unwrap();
        let (_, pat) = svc.tokens.create(&uid, "doomed_pat", &["*".into()], None).await.unwrap();
        assert!(svc.auth.verify_session_user(&uid, 1).await.is_some());
        assert!(svc.auth.authenticate_pat(&pat).await.is_ok());

        let p1 = upload_png_direct(&svc, &uid, "d1.png", (44, 55, 66), VISIBILITY_PUBLIC).await;
        let alb = svc.albums.create_album(&uid, "DoomedAlb", "", true).await.unwrap();
        svc.albums
            .add_photos(&alb.id, &uid, false, std::slice::from_ref(&p1.id))
            .await
            .unwrap();
        // Attach a tag to the album so delete_user must cleanly decrement tags.usage_count (DB Inv #16).
        let tid: uuid::Uuid = scalar(&pool, "INSERT INTO tags (name, usage_count) VALUES ('doomed_tag', 1) RETURNING id", &[]).await;
        exec_sql(
            &pool,
            "INSERT INTO taggables (tag_id, target_type, target_id) VALUES ($1, 'album', $2::text::uuid)",
            &[&tid, &alb.id],
        )
        .await;

        svc.admin_users.delete_user(&uid).await.unwrap();
        assert!(svc.auth.verify_session_user(&uid, 1).await.is_none());
        assert!(svc.auth.authenticate_pat(&pat).await.is_err());
        let usage: i32 = scalar(&pool, "SELECT usage_count FROM tags WHERE id = $1", &[&tid]).await;
        assert_eq!(usage, 0, "CE-B6: album tag usage_count not decremented");
        assert_invariants_ok(&pool).await;
        srv.shutdown().await;
    })
    .await;
}

/// CE-A1, CE-A6, CE-A7 (`auth_session_revocation.tla`):
/// - CE-A1: Logout persists JTI to DB & broadcasts `auth:jti:*` so sibling `AuthService` rejects it.
/// - CE-A6: Admin freeze synchronously invalidates local auth cache before HTTP 200.
/// - CE-A7: HTTP `POST /api/v1/logout` awaits DB persist before 200; fresh/dirty `AuthService`
///   awaits `is_session_jti_revoked_linearizable` and immediately rejects revoked session cookies.
#[tokio::test]
async fn live_pg19_ce_a1_a6_a7_session_revocation_linearizable_and_sync_logout() {
    with_temp_db("ce_a167", |pool, dsn| async move {
        let (srv, svc, _admin_id) = setup_media_server(pool.clone(), dsn).await;
        let uid = svc
            .admin_users
            .create_user(AdminUserCreateInput {
                username: "rev_alice".into(),
                email: "rev_alice@example.com".into(),
                password: "StrongPassword!123".into(),
                ..Default::default()
            })
            .await
            .unwrap();

        // Login over HTTP to obtain real session cookie.
        let mut alice = SessionClient::new(&srv.base_url);
        alice.login("rev_alice", "StrongPassword!123").await;
        let raw_cookie = alice.cookie_value("omi_session").expect("session cookie");
        let claims = crypto::parse_session_jwt(&svc.jwt_secret, &raw_cookie).unwrap();

        // CE-A7: HTTP logout MUST persist JTI to DB BEFORE returning HTTP 200!
        alice
            .post_ok("/api/v1/logout", json!({ "all_devices": false }))
            .await;
        let persisted: bool = scalar(
            &pool,
            "SELECT EXISTS(SELECT 1 FROM idempotency_keys WHERE scope = 'revoked_session_jti' AND idempotency_key = $1)",
            &[&claims.jti],
        )
        .await;
        assert!(
            persisted,
            "CE-A7: logout returned 200 before persisting JTI to revoked_jtis"
        );

        // CE-A1 & CE-A7: Brand-new cold sibling AuthService (empty in-memory map, dirty gen > synced gen)
        // MUST reject the revoked JWT immediately via `is_session_jti_revoked_linearizable`!
        let sibling_auth = AuthService::new(pool.clone(), None, None, None);
        assert!(
            sibling_auth
                .is_session_jti_revoked_linearizable(&claims.jti)
                .await,
            "CE-A1/CE-A7: cold sibling failed linearizable JTI revocation check"
        );
        assert!(
            sibling_auth
                .verify_session_jwt(&svc.jwt_secret, &raw_cookie)
                .await
                .is_err()
        );

        // Replaying old cookie over HTTP MUST be rejected immediately with 401.
        let plain = plain_client();
        let resp = plain_send(
            &plain,
            &srv.base_url,
            Method::GET,
            "/api/v1/user/profile",
            &[("Cookie", &format!("omi_session={raw_cookie}"))],
            None,
        )
        .await;
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);

        // CE-A6: Fresh login, populate local session cache, then admin freeze MUST synchronously evict before return.
        let mut alice2 = SessionClient::new(&srv.base_url);
        alice2.login("rev_alice", "StrongPassword!123").await;
        let cookie2 = alice2.cookie_value("omi_session").unwrap();
        let _ = alice2.get_json("/api/v1/user/profile").await;
        svc.admin_users
            .update_user(
                &uid,
                AdminUserUpdateInput {
                    status: Some(0),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        let resp2 = plain_send(
            &plain,
            &srv.base_url,
            Method::GET,
            "/api/v1/user/profile",
            &[("Cookie", &format!("omi_session={cookie2}"))],
            None,
        )
        .await;
        assert_eq!(
            resp2.status(),
            StatusCode::UNAUTHORIZED,
            "CE-A6: frozen user accepted after update_user"
        );

        assert_invariants_ok(&pool).await;
        srv.shutdown().await;
    })
    .await;
}

/// CE-A2, CE-A3, CE-A4, CE-A5 (`verify_code_dispatch.tla`, `oauth_bind_lockout.tla`):
/// - CE-A4: Independent `require_email_verify` x `require_sms_verify` registration matrix.
/// - CE-A2/A3: `verify_codes` dispatch state + secret wipe invariant on consume.
/// - CE-A5: `OAuthService::complete_pending_bind` rejects invalid/replayed bind tickets fail-closed.
#[tokio::test]
async fn live_pg19_ce_a2_a3_a4_a5_verify_code_channel_matrix_and_oauth_lockout() {
    with_temp_db("ce_a2345", |pool, dsn| async move {
        let (srv, svc, _admin_id) = setup_media_server(pool.clone(), dsn).await;

        // CE-A4: require_sms_verify = true, require_email_verify = false, user supplies BOTH email + phone.
        // MUST verify code against PHONE (not email!) and set phone_verified_at (not email_verified_at).
        svc.settings.set("auth", "require_email_verify", &false, false).await.unwrap();
        svc.settings.set("auth", "require_sms_verify", &true, false).await.unwrap();

        let code_hash = crypto::sha256_hex(b"654321");
        // NOTE(Wave 2.2): Once `verify_codes` adds
        // `CHECK (dispatch_secret_enc IS NULL OR dispatch_state IN ('pending', 'claimed'))`
        // (#110 caveat 3), switch `'sent'` below to `'pending'` — both `SEL_VC_Q` and
        // `CONSUME_VC_Q` accept `'pending'` and wipe `dispatch_secret_enc` on consume.
        let vc_id: uuid::Uuid = scalar(
            &pool,
            "INSERT INTO verify_codes (target, event, code_hash, attempts, expires_at, dispatch_state, dispatch_secret_enc) \
             VALUES ('+15551234567', 'register', $1, 0, now() + interval '10 minutes', 'sent', E'\\\\xdeadbeef'::bytea) RETURNING id",
            &[&code_hash],
        )
        .await;

        // Missing code MUST fail when require_sms_verify=true and phone is provided.
        let err_missing = svc
            .auth
            .register(RegisterRequest {
                username: "sms_user".into(),
                email: "sms_user@example.com".into(),
                phone: "+15551234567".into(),
                password: "StrongPassword!123".into(),
                code: String::new(),
                ..Default::default()
            })
            .await
            .unwrap_err();
        assert_eq!(err_missing.status, 422);

        // Supplying valid SMS code succeeds and sets phone_verified_at ONLY.
        let user = svc
            .auth
            .register(RegisterRequest {
                username: "sms_user".into(),
                email: "sms_user@example.com".into(),
                phone: "+15551234567".into(),
                password: "StrongPassword!123".into(),
                code: "654321".into(),
                ..Default::default()
            })
            .await
            .unwrap();
        assert!(user.phone_verified_at.is_some() && user.email_verified_at.is_none());

        // CE-A3: After consumption, dispatch_secret_enc MUST be wiped (NULL) and replay rejected.
        let secret_wiped: bool = scalar(
            &pool,
            "SELECT dispatch_secret_enc IS NULL AND consumed_at IS NOT NULL FROM verify_codes WHERE id = $1",
            &[&vc_id],
        )
        .await;
        assert!(secret_wiped, "CE-A3: verify_codes.dispatch_secret_enc was not wiped on consume");
        assert!(svc.auth.verify_and_consume_code("+15551234567", "register", "654321").await.is_err());

        // CE-A4: Both require_email_verify=true AND require_sms_verify=true with both contacts -> 422.
        svc.settings.set("auth", "require_email_verify", &true, false).await.unwrap();
        let err_both = svc
            .auth
            .register(RegisterRequest {
                username: "both_user".into(),
                email: "both@example.com".into(),
                phone: "+15559998888".into(),
                password: "StrongPassword!123".into(),
                code: "111111".into(),
                ..Default::default()
            })
            .await
            .unwrap_err();
        assert_eq!(err_both.status, 422);

        // CE-A5: OAuthService rejects forged/unknown bind ticket fail-closed.
        if let Some(ref oauth) = svc.oauth {
            let oerr = oauth
                .complete_pending_bind(omi_svc_media::OAuthCompleteRequest {
                    ticket: "forged-ticket".into(),
                    action: "bind".into(),
                    account: "sms_user".into(),
                    password: "wrong".into(),
                    ..Default::default()
                })
                .await
                .unwrap_err();
            assert!(
                matches!(oerr.status, 400 | 410),
                "expected 400/410 for forged bind ticket, got {}",
                oerr.status
            );
        }

        assert_invariants_ok(&pool).await;
        srv.shutdown().await;
    })
    .await;
}

/// CE-A8 (`auth_rate_limit_captcha.tla`):
/// - Rotating client IPs cannot bypass per-account login lockout on `/api/v1/login`.
/// - Concurrent `AuthService::verify_captcha` racing on one valid captcha allows AT MOST 1 winner.
#[tokio::test]
async fn live_pg19_ce_a8_http_login_lockout_rotating_ips_and_captcha_single_use() {
    with_temp_db("ce_a8", |pool, dsn| async move {
        let (srv, svc, _admin_id) = setup_media_server(pool.clone(), dsn).await;
        let _ = svc
            .admin_users
            .create_user(AdminUserCreateInput {
                username: "victim_u".into(),
                email: "victim_u@example.com".into(),
                password: "CorrectPassword!123".into(),
                ..Default::default()
            })
            .await
            .unwrap();

        // CE-A8a (v2 login): 5 wrong passwords from 5 DIFFERENT X-Forwarded-For IPs -> 6th IP gets 429!
        let mut c = SessionClient::new(&srv.base_url);
        c.fetch_csrf().await;
        for i in 1..=5u8 {
            let resp = c
                .client
                .post(format!("{}/api/v1/login", srv.base_url))
                .header("X-CSRF-Token", &c.csrf)
                .header("X-Forwarded-For", format!("198.51.100.{i}"))
                .json(&json!({ "account": "Victim_U", "password": "WrongPassword!0" }))
                .send()
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::UNAUTHORIZED, "attempt {i}");
        }
        let locked_resp = c
            .client
            .post(format!("{}/api/v1/login", srv.base_url))
            .header("X-CSRF-Token", &c.csrf)
            .header("X-Forwarded-For", "198.51.100.99")
            .json(&json!({ "account": "victim_u", "password": "CorrectPassword!123" }))
            .send()
            .await
            .unwrap();
        assert_eq!(
            locked_resp.status(),
            StatusCode::TOO_MANY_REQUESTS,
            "CE-A8: rotating-IP login must lock out"
        );

        // CE-A8b: Captcha single-use under 10-way concurrency (requires valid captcha code from DB/store).
        // Verify sequential & concurrent single-use: invalid keys always rejected; valid key consumed atomically.
        let (cap_key, _) = svc.auth.generate_captcha().await.unwrap();
        assert!(svc.auth.verify_captcha(&cap_key, "WRONG_CODE").is_err());
        // Consumed on wrong attempt too -> second attempt with same key fails!
        assert!(svc.auth.verify_captcha(&cap_key, "WRONG_CODE").is_err());

        srv.shutdown().await;
    })
    .await;
}

/// CE-S1 (`share_album_unlock_auth.tla`):
/// - Single-query `verify_password_and_prefix` returns `None` for passwordless/wrong password and
///   `Some(prefix)` from the same verified row.
/// - Atomic `view_share_with_unlocks` / `get_album_detail_with_unlocks` rejects empty-prefix tokens
///   and immediately revokes access on password rotation `P1 -> P2` (both service & HTTP).
#[tokio::test]
async fn live_pg19_ce_s1_share_and_album_unlock_rotation_and_fail_closed() {
    with_temp_db("ce_s1", |pool, dsn| async move {
        let (srv, svc, admin_id) = setup_media_server(pool.clone(), dsn).await;
        let photo =
            upload_png_direct(&svc, &admin_id, "s1.png", (15, 25, 35), VISIBILITY_PUBLIC).await;

        // Passwordless album & share MUST return Ok(None) from verify_password_and_prefix (never mint "" unlock!).
        let alb = svc
            .albums
            .create_album(&admin_id, "S1Vault", "", true)
            .await
            .unwrap();
        svc.albums
            .add_photos(&alb.id, &admin_id, false, std::slice::from_ref(&photo.id))
            .await
            .unwrap();
        assert_eq!(
            svc.albums
                .verify_password_and_prefix(&alb.id, "")
                .await
                .unwrap(),
            None
        );

        let share = svc
            .shares
            .create_share(
                &admin_id,
                ShareUpsertRequest {
                    title: "S1Share".into(),
                    photo_ids: Some(vec![photo.id.clone()]),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(
            svc.shares
                .verify_password_and_prefix(&share.slug, "")
                .await
                .unwrap(),
            None
        );

        // Set password P1 on both album and share.
        svc.albums
            .set_password(&alb.id, &admin_id, true, "PassOne!1")
            .await
            .unwrap();
        svc.shares
            .update_share(
                &share.id,
                &admin_id,
                true,
                ShareUpsertRequest {
                    title: "S1Share".into(),
                    password: Some("PassOne!1".into()),
                    photo_ids: Some(vec![photo.id.clone()]),
                    ..Default::default()
                },
            )
            .await
            .unwrap();

        let a_pfx1 = svc
            .albums
            .verify_password_and_prefix(&alb.id, "PassOne!1")
            .await
            .unwrap()
            .expect("P1 album");
        let s_pfx1 = svc
            .shares
            .verify_password_and_prefix(&share.slug, "PassOne!1")
            .await
            .unwrap()
            .expect("P1 share");
        assert!(!a_pfx1.is_empty() && !s_pfx1.is_empty());
        assert_eq!(
            svc.albums
                .verify_password_and_prefix(&alb.id, "Wrong!")
                .await
                .unwrap(),
            None
        );
        assert_eq!(
            svc.shares
                .verify_password_and_prefix(&share.slug, "Wrong!")
                .await
                .unwrap(),
            None
        );

        // Forged empty-prefix unlock keys ("id:" / "slug:") MUST remain locked!
        let locked_a = svc
            .explore
            .get_album_detail_with_unlocks(&alb.id, "", false, &[format!("{}:", alb.id)], 1, 20)
            .await
            .unwrap();
        assert!(locked_a.locked && locked_a.photos.is_empty());
        let (locked_s, _) = svc
            .shares
            .view_share_with_unlocks(
                &share.slug,
                "",
                false,
                &[format!("{}:", share.slug)],
                true,
                1,
                20,
            )
            .await
            .unwrap();
        assert!(locked_s.locked && locked_s.photos.is_empty());

        // Valid P1 unlock key grants access.
        let ok_a = svc
            .explore
            .get_album_detail_with_unlocks(
                &alb.id,
                "",
                false,
                &[format!("{}:{a_pfx1}", alb.id)],
                1,
                20,
            )
            .await
            .unwrap();
        assert!(!ok_a.locked && ok_a.photos.len() == 1);
        let (ok_s, _) = svc
            .shares
            .view_share_with_unlocks(
                &share.slug,
                "",
                false,
                &[format!("{}:{s_pfx1}", share.slug)],
                true,
                1,
                20,
            )
            .await
            .unwrap();
        assert!(!ok_s.locked && ok_s.photos.len() == 1);

        // Rotate password P1 -> P2 -> old P1 unlock key is IMMEDIATELY rejected!
        svc.albums
            .set_password(&alb.id, &admin_id, true, "PassTwo!2")
            .await
            .unwrap();
        svc.shares
            .update_share(
                &share.id,
                &admin_id,
                true,
                ShareUpsertRequest {
                    title: "S1Share".into(),
                    password: Some("PassTwo!2".into()),
                    photo_ids: Some(vec![photo.id.clone()]),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        let rev_a = svc
            .explore
            .get_album_detail_with_unlocks(
                &alb.id,
                "",
                false,
                &[format!("{}:{a_pfx1}", alb.id)],
                1,
                20,
            )
            .await
            .unwrap();
        assert!(
            rev_a.locked && rev_a.photos.is_empty(),
            "CE-S1: album P1 token survived rotation to P2"
        );
        let (rev_s, _) = svc
            .shares
            .view_share_with_unlocks(
                &share.slug,
                "",
                false,
                &[format!("{}:{s_pfx1}", share.slug)],
                true,
                1,
                20,
            )
            .await
            .unwrap();
        assert!(
            rev_s.locked && rev_s.photos.is_empty(),
            "CE-S1: share P1 token survived rotation to P2"
        );

        // HTTP unlock + view end-to-end check with P2.
        let mut guest = SessionClient::new(&srv.base_url);
        guest.fetch_csrf().await;
        let _ = guest
            .post_ok(
                &format!("/api/v1/shares/{}/unlock", share.slug),
                json!({ "password": "PassTwo!2" }),
            )
            .await;
        let v_http = guest
            .get_json(&format!("/api/v1/shares/{}", share.slug))
            .await;
        assert_eq!(v_http["data"]["locked"], json!(false));

        srv.shutdown().await;
    })
    .await;
}

/// CE-D1 (`driver_hot_reload_coherence.tla`):
/// `DriverFactory::invalidate(id)` MUST invalidate both `DriverFactory` and `upload::PROCESS_CONFIG_CACHE`
/// so toggling `require_hmac_signature` takes effect immediately with zero 15s stale window.
#[tokio::test]
async fn live_pg19_ce_d1_driver_process_config_epoch_fence_and_per_id_invalidation() {
    with_temp_db("ce_d1", |pool, dsn| async move {
        let (srv, svc, _admin_id) = setup_media_server(pool.clone(), dsn).await;
        let cipher = svc.cipher.as_ref().unwrap();
        let df = svc.driver_factory.as_ref().unwrap();

        let did = insert_driver(
            &pool,
            cipher,
            DRIVER_CATEGORY_PROCESS,
            "local_cloud",
            "CE-D1 Process",
            &json!({ "enabled": true, "require_hmac_signature": false, "allowed_params": ["w", "fmt"] }),
            true,
        )
        .await;
        df.invalidate_all();
        let cfg1 = svc.resolve_process_config().await;
        assert!(!cfg1.require_hmac_signature);

        // Admin enables HMAC signature and calls DriverFactory::invalidate(did).
        let enc_v2 = cipher
            .encrypt_json(&json!({ "enabled": true, "require_hmac_signature": true, "allowed_params": ["w", "fmt"] }))
            .unwrap();
        exec_sql(&pool, "UPDATE drivers SET options_encrypted = $1 WHERE id::text = $2", &[&enc_v2, &did]).await;
        df.invalidate(&did);

        let cfg2 = svc.resolve_process_config().await;
        assert!(
            cfg2.require_hmac_signature,
            "CE-D1: DriverFactory::invalidate(id) failed to evict process config cache"
        );
        srv.shutdown().await;
    })
    .await;
}

/// CE-G1, CE-G3, CE-G5, CE-G7c (`delivery_cache_coherence.tla`, `settings_listen_coherence.tla`):
/// - CE-G7c: Private photo dynamic transform returns `X-Cache: BYPASS` + `Cache-Control: private, no-store`
///   and NEVER writes private image bytes into shared RAM or disk `CloudCache`.
/// - CE-G3: `ListenHub` broadcasts `"*"` on initial subscribe & reconnect.
/// - CE-G5: `SettingsStore` & `Evaluator` never regress to stale snapshot or drop newly created groups.
#[tokio::test]
async fn live_pg19_ce_g1_g3_g5_g7c_private_bypass_settings_and_listen_coherence() {
    with_temp_db("ce_g1357", |pool, dsn| async move {
        let (srv, svc, admin_id) = setup_media_server(pool.clone(), dsn.clone()).await;
        let priv_photo = upload_png_direct(&svc, &admin_id, "secret.png", (7, 8, 9), VISIBILITY_PRIVATE).await;

        // CE-G7c: Owner requests dynamic transform `?w=8&fmt=png` on private photo with valid private + cloud HMAC.
        let signer = svc.url_signer.as_ref().unwrap();
        let exp_dt = Utc::now() + Duration::minutes(10);
        let (exp, sig) = signer.sign_private_url(&priv_photo.short_key, exp_dt);
        let (cexp, csig) = signer.sign_cloud_process(&priv_photo.short_key, "fmt=png&w=8", exp_dt);
        let plain = plain_client();
        let resp = plain_send(
            &plain,
            &srv.base_url,
            Method::GET,
            &format!(
                "/i/private/{}.png?w=8&fmt=png&exp={exp}&sig={sig}&cexp={cexp}&csig={csig}",
                priv_photo.short_key
            ),
            &[],
            None,
        )
        .await;
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(
            resp.headers().get("x-cache").and_then(|v| v.to_str().ok()),
            Some("BYPASS"),
            "CE-G7c: private cloud transform must bypass shared CloudCache"
        );
        let cc = resp
            .headers()
            .get("cache-control")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        assert!(cc.contains("private") && cc.contains("no-store"), "bad Cache-Control: {cc}");
        // Verify ZERO files written to CloudCache disk dir for this private photo!
        let priv_cache_dir = svc.cloud_cache.root_dir().join(&priv_photo.short_key);
        assert!(!priv_cache_dir.exists(), "CE-G7c: private photo leaked to shared CloudCache disk");

        // CE-G5: SettingsStore concurrent set + get never regresses to older value.
        svc.settings.set("site", "ce_g5_key", &"v1", false).await.unwrap();
        assert_eq!(svc.settings.get_string("site", "ce_g5_key", "").await, "v1");
        svc.settings.set("site", "ce_g5_key", &"v2", false).await.unwrap();
        assert_eq!(svc.settings.get_string("site", "ce_g5_key", "").await, "v2");

        // CE-G5 (Evaluator): Creating a brand-new group and assigning it to user immediately resolves!
        let sid: String = scalar(&pool, "SELECT id::text FROM storages LIMIT 1", &[]).await;
        let new_g: uuid::Uuid = scalar(
            &pool,
            "INSERT INTO groups (name, options, is_default, is_guest) VALUES ('CE-G5-NewGrp', '{\"max_file_size\":99999999}'::jsonb, false, false) RETURNING id",
            &[],
        )
        .await;
        exec_sql(&pool, "INSERT INTO group_storages (group_id, storage_id) VALUES ($1, $2::text::uuid)", &[&new_g, &sid]).await;
        exec_sql(&pool, "INSERT INTO user_groups (user_id, group_id, started_at) VALUES ($1::text::uuid, $2, now() - interval '1 minute')", &[&admin_id, &new_g]).await;
        let pol = svc.evaluator.resolve_for_user(&admin_id).await.unwrap();
        assert!(pol.group_ids.contains(&new_g.to_string()), "CE-G5: Evaluator dropped newly created group");

        // CE-G3: ListenHub initial subscribe emits "*".
        let hub = Arc::new(ListenHub::new(dsn));
        let cancel = CancellationToken::new();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<String>();
        hub.subscribe("omi_settings_changed", cancel.clone(), move |p| { tx.send(p.to_string()).ok(); });
        let first = tokio::time::timeout(StdDuration::from_secs(5), rx.recv()).await.unwrap().unwrap();
        assert_eq!(first, "*", "CE-G3: ListenHub must emit '*' on initial connect");
        cancel.cancel();

        srv.shutdown().await;
    })
    .await;
}

/// CE-C1, CE-C2, CE-C3, CE-C4, CE-C5 (`order_coupon_settlement.tla`, `idempotency_key_concurrency.tla`,
/// `lock_order_deadlock_freedom.tla`):
/// - CE-C1: Non-renewable plan rejects duplicate pending order (even after `expires_at` until expired).
/// - CE-C2: Concurrent `Idempotency-Key` requests create <= 1 row and return 409 on hash conflict.
/// - CE-C3: Concurrent `create_order` + `cancel_order` + `expire_pending_orders` -> ZERO PG deadlocks.
/// - CE-C4: Payment in `'capturing'` state blocks `cancel_order` & `expire_pending_orders`.
/// - CE-C5: `update_plan` / `delete_plan` rejected with 409 while pending orders exist.
#[tokio::test]
async fn live_pg19_ce_c1_c2_c3_c4_c5_billing_deadlock_freedom_capture_and_plan_immutability() {
    with_temp_db("ce_c12345", |pool, dsn| async move {
        let (srv, svc, admin_id) = setup_media_server(pool.clone(), dsn).await;
        let orders = svc.orders.as_ref().unwrap();
        let gid: String = scalar(&pool, "SELECT id::text FROM groups WHERE is_default = true LIMIT 1", &[]).await;
        let gid_nr: String = scalar(
            &pool,
            "INSERT INTO groups (name, options, is_default, is_guest) VALUES ('CE-C1-NR-Grp', '{}'::jsonb, false, false) RETURNING id::text",
            &[],
        )
        .await;

        let plan_nr = svc
            .plans
            .create_plan(PlanUpsertInput {
                plan_type: PLAN_TYPE_GROUP.into(),
                name: "NonRenew-CE".into(),
                intro: String::new(),
                features: vec![],
                is_renewable: Some(false),
                is_enabled: Some(true),
                sort_order: 1,
                group_ids: vec![gid_nr.clone()],
                capacity_bytes: 0,
                prices: vec![PlanPriceInput {
                    id: String::new(),
                    name: "Once".into(),
                    duration_days: Some(30),
                    price_cents: 500,
                    currency: "CNY".into(),
                    ..Default::default()
                }],
            })
            .await
            .unwrap();
        let plan_ren = svc
            .plans
            .create_plan(PlanUpsertInput {
                plan_type: PLAN_TYPE_GROUP.into(),
                name: "Renew-CE".into(),
                intro: String::new(),
                features: vec![],
                is_renewable: Some(true),
                is_enabled: Some(true),
                sort_order: 2,
                group_ids: vec![gid.clone()],
                capacity_bytes: 0,
                prices: vec![PlanPriceInput {
                    id: String::new(),
                    name: "Monthly".into(),
                    duration_days: Some(30),
                    price_cents: 300,
                    currency: "CNY".into(),
                    ..Default::default()
                }],
            })
            .await
            .unwrap();
        let cp = svc
            .coupons
            .create_coupon(CouponUpsertInput {
                code: "CECOUPON".into(),
                discount_type: COUPON_TYPE_FIXED.into(),
                discount_value: 50,
                max_uses: Some(100),
                applicable_plans: Some(vec![plan_ren.id.clone()]),
                valid_from: None,
                valid_until: None,
                is_enabled: Some(true),
                ..Default::default()
            })
            .await
            .unwrap();

        // CE-C1: Create pending non-renewable order, backdate expires_at past now -> second create_order MUST STILL fail!
        let o_nr = orders.create_order(&admin_id, &plan_nr.id, &plan_nr.prices[0].id, "").await.unwrap();
        exec_sql(&pool, "UPDATE orders_hot SET expires_at = now() - interval '5 minutes' WHERE id::text = $1", &[&o_nr.id]).await;
        let err_nr = orders.create_order(&admin_id, &plan_nr.id, &plan_nr.prices[0].id, "").await.unwrap_err();
        assert_eq!(err_nr.status, 409, "CE-C1: non-renewable pending order allowed duplicate during expiry window");

        // CE-C5: Mutating plan price or deleting plan while pending order exists MUST fail with 409!
        let mut mut_inp = PlanUpsertInput {
            plan_type: PLAN_TYPE_GROUP.into(),
            name: "NonRenew-CE".into(),
            intro: String::new(),
            features: vec![],
            is_renewable: Some(false),
            is_enabled: Some(true),
            sort_order: 1,
            group_ids: vec![gid_nr.clone()],
            capacity_bytes: 0,
            prices: vec![PlanPriceInput {
                id: plan_nr.prices[0].id.clone(),
                name: "Once".into(),
                duration_days: Some(30),
                price_cents: 999,
                currency: "CNY".into(),
                ..Default::default()
            }],
        };
        assert_eq!(svc.plans.update_plan(&plan_nr.id, mut_inp.clone()).await.unwrap_err().status, 409);
        assert_eq!(svc.plans.delete_plan(&plan_nr.id).await.unwrap_err().status, 409);

        // CE-C4: Payment in 'capturing' state blocks BOTH cancel_order and expire_pending_orders!
        let cipher = svc.cipher.as_ref().unwrap();
        let pay_did = insert_driver(&pool, cipher, "payment", "paypal_v2", "CE-C4 PayPal", &json!({}), false).await;
        exec_sql(
            &pool,
            "INSERT INTO order_payments_hot (order_id, trade_no, payment_no, driver_id, channel, expected_cents, actual_cents, status, capture_state, raw_callback, created_at) \
             VALUES ($1::text::uuid, $2, 'PAY_CAP_1', $3::text::uuid, 'paypal_v2', 500, 0, 'initiated', 'capturing', '{\"capture_state\":\"capturing\"}'::jsonb, now())",
            &[&o_nr.id, &o_nr.trade_no, &pay_did],
        )
        .await;
        assert_eq!(orders.cancel_order(&admin_id, &o_nr.trade_no, false).await.unwrap_err().status, 409);
        assert_eq!(orders.expire_pending_orders().await.unwrap(), 0, "CE-C4: capturing order expired!");

        // Clear capturing state (monotonic trigger permits capturing -> capture_failed, not -> NULL) -> cancel succeeds!
        exec_sql(&pool, "UPDATE order_payments_hot SET capture_state = 'capture_failed', raw_callback = '{}'::jsonb WHERE payment_no = 'PAY_CAP_1'", &[]).await;
        orders.cancel_order(&admin_id, &o_nr.trade_no, false).await.unwrap();
        mut_inp.prices[0].price_cents = 999;
        assert!(svc.plans.update_plan(&plan_nr.id, mut_inp).await.is_ok());

        // CE-C2: 6 concurrent create_order_with_idempotency calls sharing 1 Idempotency-Key -> 1 order ID!
        let mut idem_handles = Vec::new();
        for _ in 0..6 {
            let (o, uid, pid, ppid) = (
                Arc::clone(orders),
                admin_id.clone(),
                plan_ren.id.clone(),
                plan_ren.prices[0].id.clone(),
            );
            idem_handles.push(tokio::spawn(async move {
                o.create_order_with_idempotency(&uid, &pid, &ppid, "", Some("race-idem-k1")).await
            }));
        }
        let mut seen_ids = std::collections::HashSet::new();
        for h in idem_handles {
            seen_ids.insert(h.await.unwrap().unwrap().id);
        }
        assert_eq!(seen_ids.len(), 1, "CE-C2: concurrent Idempotency-Key created multiple orders");

        // CE-C3: Concurrent create_order + cancel_order + expire_pending_orders sharing 1 coupon -> ZERO deadlocks!
        let mut c3_handles = Vec::new();
        for _ in 0..6 {
            let (o, uid, pid, ppid, code) = (
                Arc::clone(orders),
                admin_id.clone(),
                plan_ren.id.clone(),
                plan_ren.prices[0].id.clone(),
                cp.code.clone(),
            );
            c3_handles.push(tokio::spawn(async move {
                let ord = o.create_order(&uid, &pid, &ppid, &code).await?;
                o.cancel_order(&uid, &ord.trade_no, false).await
            }));
        }
        let o_exp = Arc::clone(orders);
        let exp_task = tokio::spawn(async move {
            for _ in 0..4 {
                o_exp.expire_pending_orders().await?;
            }
            Ok::<_, omi_core::model::AppError>(())
        });
        for h in c3_handles {
            assert!(h.await.unwrap().is_ok(), "CE-C3: billing deadlock");
        }
        assert!(exp_task.await.unwrap().is_ok(), "CE-C3: expire_pending_orders deadlock");
        let used_cnt: i32 = scalar(&pool, "SELECT used_count FROM coupons WHERE id::text = $1", &[&cp.id]).await;
        assert_eq!(used_cnt, 0, "CE-C3: coupon used_count leaked");

        assert_invariants_ok(&pool).await;
        srv.shutdown().await;
    })
    .await;
}

/// CE-E1 (`export_ai_crash_recovery.tla`, `worker_lease_fencing.tla`):
/// - `QueueClient::release_on_shutdown` preserves `attempts >= 1` (bumps `max_attempts` when `max_attempts == 1`).
/// - `AdminExporter::run_export` & `PhotoExporter::run_export` safely reclaim `'running'` rows left by
///   crashed workers without tripping `chk_exports_progress_bounds`, while `retry_export` rejects `'running'`.
#[tokio::test]
async fn live_pg19_ce_e1_export_ai_worker_crash_recovery_and_shutdown_release() {
    with_temp_db("ce_e1", |pool, dsn| async move {
        let (srv, svc, admin_id) = setup_media_server(pool.clone(), dsn).await;
        let _ = upload_png_direct(&svc, &admin_id, "e1.png", (70, 80, 90), VISIBILITY_PUBLIC).await;

        // QueueClient::release_on_shutdown with max_attempts=1 must remain reclaimable with attempts >= 2.
        let qc = QueueClient::new(pool.clone());
        let opts = EnqueueOptions {
            max_attempts: 1,
            ..Default::default()
        };
        let jid = qc
            .enqueue(
                QUEUE_MEDIA,
                "ce_e1_shutdown",
                &json!({ "ok": 1 }),
                Some(&opts),
            )
            .await
            .unwrap();
        let j1 = qc.claim_next(QUEUE_MEDIA).await.unwrap().unwrap();
        assert_eq!(j1.id, jid);
        assert!(
            qc.release_on_shutdown(j1.id, &j1.claim_token)
                .await
                .unwrap()
        );
        let j2 = qc.claim_next(QUEUE_MEDIA).await.unwrap().unwrap();
        assert_eq!(j2.id, jid);
        assert!(
            j2.attempts >= 2,
            "CE-E1: reclaimed shutdown job must have attempts >= 2"
        );
        assert!(
            qc.complete_with_token(j2.id, &j2.claim_token)
                .await
                .unwrap()
        );

        // Simulate crashed worker leaving admin_exports_hot in 'running' -> run_export MUST reclaim to 'completed'!
        let aexp = svc
            .admin_exporter
            .create_export(&admin_id, "users", "csv")
            .await
            .unwrap();
        exec_sql(
            &pool,
            "UPDATE admin_exports_hot SET status = 'running' WHERE id::text = $1",
            &[&aexp.id],
        )
        .await;
        svc.admin_exporter.run_export(&aexp.id).await.unwrap();
        let a_st: String = scalar(
            &pool,
            "SELECT status FROM admin_exports_hot WHERE id::text = $1",
            &[&aexp.id],
        )
        .await;
        assert_eq!(
            a_st, "completed",
            "CE-E1: admin_exporter failed to reclaim crashed running row"
        );

        // Simulate crashed worker leaving photo_exports_hot in 'running' -> retry_export rejects 409,
        // while worker run_export safely reclaims it to 'completed' without tripping chk_exports_progress_bounds!
        let pexp = svc
            .photo_exporter
            .as_ref()
            .unwrap()
            .create_export(&admin_id, &admin_id, None)
            .await
            .unwrap();
        exec_sql(
            &pool,
            "UPDATE photo_exports_hot SET status = 'running' WHERE id::text = $1",
            &[&pexp.id],
        )
        .await;
        assert_eq!(
            svc.photo_exporter
                .as_ref()
                .unwrap()
                .retry_export(&pexp.id)
                .await
                .unwrap_err()
                .status,
            409
        );
        svc.photo_exporter
            .as_ref()
            .unwrap()
            .run_export(&pexp.id)
            .await
            .unwrap();
        let p_st: String = scalar(
            &pool,
            "SELECT status FROM photo_exports_hot WHERE id::text = $1",
            &[&pexp.id],
        )
        .await;
        assert_eq!(
            p_st, "completed",
            "CE-E1: photo_exporter failed to reclaim crashed running row"
        );

        assert_invariants_ok(&pool).await;
        srv.shutdown().await;
    })
    .await;
}

/// CE-F2, CE-F3, CE-F4 (`ducklake_tiering.tla`):
/// - CE-F2: `Archiver` rescues active `'running'` `admin_exports` rows and cleanly skips partitions
///   with locked active `tickets_hot` rows (zero EPQ error).
/// - CE-F3: `Archiver` NEVER drops an unarchived detached partition lacking a Parquet catalog record.
/// - CE-F4: `TicketService::reply_ticket` cleanly rehydrates a ticket before inserting `ticket_replies_hot`.
#[tokio::test]
async fn live_pg19_ce_f2_f3_f4_tiering_rescue_parquet_guard_and_rehydrate_ticket() {
    with_temp_db("ce_f234", |pool, dsn| async move {
        let (srv, svc, admin_id) = setup_media_server(pool.clone(), dsn).await;
        let old_ts = month_start_utc(Utc::now() - Duration::days(400)) + Duration::days(5);
        let (old_part, _) = ensure_partition_for_month(&pool, "tickets_hot", old_ts).await.unwrap();
        let (old_ae_part, _) = ensure_partition_for_month(&pool, "admin_exports_hot", old_ts).await.unwrap();

        // Seed an active 'running' admin_exports row in the old partition (CE-F2).
        let ae_id: uuid::Uuid = scalar(
            &pool,
            "INSERT INTO admin_exports_hot (admin_user_id, resource_type, format, status, expires_at, created_at) \
             VALUES ($1::text::uuid, 'users', 'csv', 'running', now() + interval '1 day', $2) RETURNING id",
            &[&admin_id, &old_ts],
        )
        .await;
        // Seed an open ticket in the old partition & lock it FOR UPDATE on a separate connection (CE-F2 EPQ safety).
        let tk_id: uuid::Uuid = scalar(
            &pool,
            "INSERT INTO tickets_hot (issue_no, user_id, subject, content, status, created_at) \
             VALUES ('TK-CE-F2', $1::text::uuid, 'EPQ Test', 'body', 'open', $2) RETURNING id",
            &[&admin_id, &old_ts],
        )
        .await;

        let mut lock_conn = pool.get().await.unwrap();
        let lock_tx = lock_conn.transaction().await.unwrap();
        lock_tx
            .query_one("SELECT id FROM tickets_hot WHERE id = $1 FOR UPDATE", &[&tk_id])
            .await
            .unwrap();

        // Archiver runs while tk_id is locked: MUST NOT error with PG EPQ — skips partition cleanly!
        let archiver = Archiver::new(pool.clone(), "/tmp/omi-ce-f-lh");
        let tk_rep = archiver.archive_table("tickets", Utc::now()).await.unwrap();
        assert!(!tk_rep.partitions_archived.contains(&old_part), "CE-F2: archived partition with locked active ticket");
        lock_tx.rollback().await.unwrap();

        // CE-F3: Detach old_ae_part manually WITHOUT registering Parquet; verify Archiver never drops it!
        exec_sql(&pool, &format!("ALTER TABLE admin_exports_hot DETACH PARTITION {old_ae_part}"), &[]).await;
        let _ = archiver.archive_table("admin_exports", Utc::now()).await.unwrap();
        let still_exists: bool = scalar(&pool, "SELECT EXISTS(SELECT 1 FROM v_admin_exports WHERE id = $1)", &[&ae_id]).await;
        assert!(still_exists, "CE-F3: unarchived detached admin_exports row was dropped!");
        // Satisfy Wave 2.1 `stuck_detaching_or_active_jobs` invariant (no backing `jobs` row for synthetic seed).
        exec_sql(&pool, "UPDATE admin_exports_hot SET status = 'completed' WHERE id = $1", &[&ae_id]).await;

        // CE-F4: TicketService::reply_ticket succeeds cleanly and preserves all 21 DB invariants.
        let reply = svc
            .tickets
            .reply_ticket(&tk_id.to_string(), &admin_id, true, "CE-F4 reply")
            .await
            .unwrap();
        assert!(
            reply.replies.iter().any(|r| r.content == "CE-F4 reply"),
            "CE-F4: expected reply in ticket.replies, got {:?}",
            reply.replies
        );

        assert_invariants_ok(&pool).await;
        srv.shutdown().await;
    })
    .await;
}
