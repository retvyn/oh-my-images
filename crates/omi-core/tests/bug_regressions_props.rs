//! Shrinking property-based regression suite for `omi-core` (B07, B10, B11, B13, B14, B18, B19,
//! B25, B35, B40, B42, CE-A8, CE-E1, CE-F1, CE-F2, CE-F5, CE-G3, CE-G5, CE-I4.1, CE-I6.1..4,
//! F-01, F-07, L01, M04, M10). Pure properties exercise real production functions or the exact
//! SQL predicates/TLA+ state machine; `live_pg19_*` tests run when `OMI_TEST_DATABASE_URL` (or
//! `OMI_TEST_DSN` / `TEST_DATABASE_URL`) is set and skip cleanly in offline/DB-free targets.

use std::collections::HashMap;
use std::str::FromStr;

use base64::Engine;
use chrono::{Datelike, Duration, TimeZone, Timelike, Utc};
use hmac::{Hmac, KeyInit, Mac};
use omi_core::config::{
    EnvConfig, SettingsStore, SnapCache, build_postgres_dsn, load_env_file, write_env_file,
    write_secret_file_atomic,
};
use omi_core::crypto::{
    AES_GCM_NONCE_SIZE, AES_GCM_TAG_SIZE, AES256_KEY_SIZE, Cipher, CryptoError, JWT_ISSUER,
    JwtCodec, URLSigner, hash_password, hash_password_async, issue_session_jwt_with_version,
    issue_unlock_jwt, needs_rehash, parse_session_jwt, parse_unlock_jwt, verify_password,
    verify_password_async,
};
use omi_core::db::{
    DbError, DbExt, MIGRATIONS, MIN_SUPPORTED_PG_VERSION_NUM, clamp_page, parse_pg_version_num,
    quote_ident, truncate_utf8, validate_pg_version_num, with_isolated_test_db,
};
use omi_core::model::{
    AiTaskStatus, AlbumDetailResult, BlobStatus, COUPON_TYPE_FIXED, COUPON_TYPE_PERCENT, Coupon,
    CouponDiscountType, DetailTier, FileChangeState, FooterConfig, Group, GroupOptions, HomeConfig,
    OrderStatus, PageType, PayInitResult, PaymentStatus, PhotoVisibility, RateLimits, ScanStatus,
    ShareViewResult, StorageMigrationStatus, ThemeLoginMethods, UserRole, default_group_options,
};
use omi_core::net_util::{IpNet, ShardedTokenBucket, canonical_ip, strip_host_port};
use omi_core::policy::{
    EffectivePolicy, NamingContext, PolicyError, compute_coupon_discount, merge_group_options,
    render_naming_rule, sanitize_ext, sanitize_filename, sanitize_object_key, thumbnail_key,
};
use omi_core::tiering::{
    MANAGED_TABLES, add_months_utc, ensure_partition_for_month, lookup_table, month_start_utc,
    parse_partition_month_bounds, partition_name,
};
use omi_core::worker::{EnqueueOptions, QUEUE_DEFAULT, QueueClient, sanitize_failed_job_payload};
use proptest::prelude::*;
use serde_json::{Map, Value, json};
use sha2::Sha256;
use tempfile::tempdir;

type HmacSha256 = Hmac<Sha256>;

fn prop_cfg(local_cases: u32) -> ProptestConfig {
    let cases = std::env::var("PROPTEST_CASES")
        .ok()
        .and_then(|v| v.parse().ok())
        .filter(|&n| n > 0)
        .unwrap_or(local_cases);
    ProptestConfig {
        cases,
        failure_persistence: None,
        ..ProptestConfig::default()
    }
}

fn has_test_db_env() -> bool {
    ["OMI_TEST_DATABASE_URL", "OMI_TEST_DSN", "TEST_DATABASE_URL"]
        .iter()
        .any(|k| std::env::var(k).ok().is_some_and(|v| !v.trim().is_empty()))
}

const ALL_ORDER_STATUSES: [OrderStatus; 5] = [
    OrderStatus::Pending,
    OrderStatus::Paid,
    OrderStatus::Cancelled,
    OrderStatus::Expired,
    OrderStatus::Refunded,
];

const ALL_PAYMENT_STATUSES: [PaymentStatus; 4] = [
    PaymentStatus::Initiated,
    PaymentStatus::Succeeded,
    PaymentStatus::Closed,
    PaymentStatus::Failed,
];

fn arb_order_status() -> impl Strategy<Value = OrderStatus> {
    prop::sample::select(ALL_ORDER_STATUSES.to_vec())
}

fn arb_payment_status() -> impl Strategy<Value = PaymentStatus> {
    prop::sample::select(ALL_PAYMENT_STATUSES.to_vec())
}

proptest! {
    #![proptest_config(prop_cfg(96))]

    /// B13 (Bug #2 / CE-I3.1): Coupon fixed/percent math, plan eligibility, validity window, and usage cap.
    #[test]
    fn prop_coupon_math_and_cap_bounds(
        is_percent in any::<bool>(),
        raw_value in -500i64..=200_000i64,
        max_uses in 1i32..=12i32,
        is_enabled in any::<bool>(),
        plan_match in any::<bool>(),
        time_state in 0u8..3u8, // 0=valid, 1=not_yet_valid, 2=expired
        amounts in prop::collection::vec(-100i64..=500_000i64, 1..16),
    ) {
        let now = Utc.with_ymd_and_hms(2026, 12, 12, 0, 0, 0).single().unwrap();
        let (valid_from, valid_until) = match time_state {
            1 => (Some(now + Duration::seconds(1)), None),
            2 => (None, Some(now - Duration::seconds(1))),
            _ => (Some(now - Duration::hours(1)), Some(now + Duration::hours(1))),
        };
        let mut coupon = Coupon {
            id: "c-prop".into(),
            code: "SAVE".into(),
            discount_type: if is_percent { COUPON_TYPE_PERCENT } else { COUPON_TYPE_FIXED }.into(),
            discount_value: if is_percent { raw_value.rem_euclid(120) - 10 } else { raw_value },
            max_uses: Some(max_uses),
            used_count: 0,
            applicable_plans: if plan_match { vec!["plan-a".into()] } else { vec!["plan-other".into()] },
            valid_from,
            valid_until,
            is_enabled,
            created_at: now,
        };
        for amt in amounts {
            let (disc, err) = compute_coupon_discount(&coupon, "plan-a", amt, now);
            if !is_enabled || !plan_match || time_state != 0 {
                prop_assert!(err.is_some() && disc == 0, "ineligible coupon accepted: disc={disc} err={err:?}");
                continue;
            }
            if amt <= 0 {
                prop_assert_eq!(disc, 0);
            } else {
                prop_assert!(disc >= 0 && disc <= amt, "discount {disc} out of [0, {amt}]");
                let payable = amt - disc;
                prop_assert!(payable >= 0 && payable <= amt && payable + disc == amt);
            }
            if err.is_none() {
                if is_percent && amt > 0 {
                    prop_assert!((1..=99).contains(&coupon.discount_value));
                }
                coupon.used_count += 1;
            }
            prop_assert!(coupon.used_count <= max_uses);
        }
    }

    /// B14 (Bug #3 / CE-I3.3): OrderStatus & PaymentStatus never resurrect terminal states.
    #[test]
    fn prop_order_and_payment_status_never_resurrect_terminal(
        o_start in arb_order_status(),
        o_steps in prop::collection::vec(arb_order_status(), 1..24),
        p_start in arb_payment_status(),
        p_steps in prop::collection::vec(arb_payment_status(), 1..24),
    ) {
        let mut cur = o_start;
        let mut entered_terminal = cur.is_terminal();
        for next in o_steps {
            if cur.can_transition_to(next) {
                prop_assert!(!entered_terminal, "terminal OrderStatus {cur} transitioned to {next}");
                if cur == OrderStatus::Paid {
                    prop_assert_eq!(next, OrderStatus::Refunded);
                }
                cur = next;
                entered_terminal |= cur.is_terminal();
            }
        }
        prop_assert_eq!(OrderStatus::from_str(cur.as_str()).unwrap(), cur);

        let mut pcur = p_start;
        let mut pterm = pcur.is_terminal();
        for next in p_steps {
            if pcur.can_transition_to(next) {
                prop_assert!(!pterm, "terminal PaymentStatus {pcur} transitioned to {next}");
                prop_assert_eq!(pcur, PaymentStatus::Initiated);
                pcur = next;
                pterm |= pcur.is_terminal();
            }
        }
        prop_assert_eq!(PaymentStatus::from_str(pcur.as_str()).unwrap(), pcur);
    }

    #[test]
    fn prop_0016_and_core_domain_enums_roundtrip_and_respect_terminals(
        m_steps in prop::collection::vec(0usize..6, 1..24),
        c_steps in prop::collection::vec(0usize..4, 1..16),
        a_steps in prop::collection::vec(0usize..5, 1..20),
    ) {
        let m_all = [
            StorageMigrationStatus::Pending,
            StorageMigrationStatus::Running,
            StorageMigrationStatus::Paused,
            StorageMigrationStatus::Completed,
            StorageMigrationStatus::Failed,
            StorageMigrationStatus::Cancelled,
        ];
        let mut mcur = m_all[m_steps[0]];
        let mut mterm = mcur.is_terminal();
        for idx in &m_steps[1..] {
            let nxt = m_all[*idx];
            if mcur.can_transition_to(nxt) {
                prop_assert!(!mterm, "terminal StorageMigrationStatus {mcur} transitioned to {nxt}");
                mcur = nxt;
                mterm |= mcur.is_terminal();
            }
        }
        prop_assert_eq!(StorageMigrationStatus::from_str(mcur.as_str()).unwrap(), mcur);

        let c_all = [
            FileChangeState::Staged,
            FileChangeState::Committed,
            FileChangeState::Cleaned,
            FileChangeState::RolledBack,
        ];
        let mut ccur = c_all[c_steps[0]];
        let mut cterm = ccur.is_terminal();
        for idx in &c_steps[1..] {
            let nxt = c_all[*idx];
            if ccur.can_transition_to(nxt) {
                prop_assert!(!cterm, "terminal FileChangeState {ccur} transitioned to {nxt}");
                ccur = nxt;
                cterm |= ccur.is_terminal();
            }
        }
        prop_assert_eq!(FileChangeState::from_str(ccur.as_str()).unwrap(), ccur);

        let a_all = [
            AiTaskStatus::Pending,
            AiTaskStatus::Running,
            AiTaskStatus::Completed,
            AiTaskStatus::Failed,
            AiTaskStatus::Stale,
        ];
        let mut acur = a_all[a_steps[0]];
        let mut aterm = acur.is_terminal();
        for idx in &a_steps[1..] {
            let nxt = a_all[*idx];
            if acur.can_transition_to(nxt) {
                prop_assert!(!aterm, "terminal AiTaskStatus {acur} transitioned to {nxt}");
                acur = nxt;
                aterm |= acur.is_terminal();
            }
        }
        prop_assert_eq!(AiTaskStatus::from_str(acur.as_str()).unwrap(), acur);

        for r in [UserRole::User, UserRole::Admin] {
            prop_assert_eq!(UserRole::from_str(r.as_str()).unwrap(), r);
        }
        for v in [PhotoVisibility::Public, PhotoVisibility::Private] {
            prop_assert_eq!(PhotoVisibility::from_str(v.as_str()).unwrap(), v);
        }
        for d in [DetailTier::Hot, DetailTier::Cold] {
            prop_assert_eq!(DetailTier::from_str(d.as_str()).unwrap(), d);
        }
        for cp in [CouponDiscountType::Fixed, CouponDiscountType::Percent] {
            prop_assert_eq!(CouponDiscountType::from_str(cp.as_str()).unwrap(), cp);
        }
        for pt in [PageType::Internal, PageType::External] {
            prop_assert_eq!(PageType::from_str(pt.as_str()).unwrap(), pt);
        }
        for bs in [BlobStatus::Active, BlobStatus::Quarantined, BlobStatus::Orphan] {
            prop_assert_eq!(BlobStatus::from_str(bs.as_str()).unwrap(), bs);
            prop_assert!(!bs.is_terminal());
        }
        for ss in [ScanStatus::Pending, ScanStatus::Passed, ScanStatus::Suspect, ScanStatus::Blocked] {
            prop_assert_eq!(ScanStatus::from_str(ss.as_str()).unwrap(), ss);
            prop_assert!(!ss.is_terminal());
        }
    }

    /// B07 (Bug #6a): Naming-rule, object-key, filename & thumbnail-key sanitization blocks traversal/NUL/backslash/abs.
    #[test]
    fn prop_naming_rule_sanitization_safety(
        raw_rule in "[a-zA-Z0-9_{}./\\\\\\x00% -]{0,48}",
        orig_name in "([a-zA-Z0-9_./\\\\:\\x00% -]|[\u{4e00}-\u{4e20}]){0,40}",
        user_id in "[a-zA-Z0-9_./\\\\-]{0,20}",
        ext in "[a-zA-Z0-9./\\\\\\x00-]{0,12}",
    ) {
        let now = Utc.with_ymd_and_hms(2026, 6, 15, 8, 30, 0).single().unwrap();
        let key = render_naming_rule(&raw_rule, &NamingContext {
            now: Some(now),
            md5: "0123456789abcdef0123456789abcdef".into(),
            sha256: "a".repeat(64),
            original_name: orig_name.clone(),
            user_id,
            ext,
        });
        for k in [&key, &sanitize_object_key(&orig_name, "png"), &thumbnail_key(&key, "webp")] {
            prop_assert!(!k.is_empty() && !k.starts_with('/') && !k.contains('\\') && !k.contains('\0'));
            prop_assert!(k.split('/').all(|seg| !seg.is_empty() && seg != "." && seg != ".."));
        }
        let fname = sanitize_filename(&orig_name);
        prop_assert!(!fname.is_empty() && fname != "." && fname != ".." && !fname.contains('/') && !fname.contains('\\') && !fname.contains('\0'));
    }

    /// B40 (Bug #8 / CE-I6.1..4): DuckLake partition parser, disjoint `[cold, detaching, hot)` coverage & malformed rejection.
    #[test]
    fn prop_ducklake_partition_bounds_and_malformed_rejection(
        base_year in 2020i32..=2032i32,
        base_month in 1u32..=12u32,
        span_months in 2i32..=14i32,
        cold_idx in 0usize..14usize,
        has_detaching in any::<bool>(),
        probe_day_offset in -35i64..=500i64,
        bad_month in prop_oneof![Just(0u32), 13u32..=99u32],
        bad_suffix in "[a-zA-Z0-9_]{1,8}",
    ) {
        let start = Utc.with_ymd_and_hms(base_year, base_month, 1, 0, 0, 0).single().unwrap();
        let mut bounds = Vec::with_capacity(span_months as usize);
        for i in 0..span_months {
            let ms = add_months_utc(start, i);
            let pname = partition_name("orders_hot", ms);
            let (from, to) = parse_partition_month_bounds("orders_hot", &pname).unwrap();
            prop_assert_eq!((from, to), (ms, add_months_utc(ms, 1)));
            prop_assert_eq!((from.day(), from.hour()), (1, 0));
            if let Some(&(_, prev_to)) = bounds.last() {
                prop_assert_eq!(prev_to, from);
            }
            bounds.push((from, to));
        }
        let ci = cold_idx % (bounds.len() - 1);
        let cold_before = bounds[ci].0;
        let (det_from, det_to) = if has_detaching { (Some(bounds[ci].0), Some(bounds[ci].1)) } else { (None, None) };
        let hot_start = det_to.unwrap_or(cold_before);
        let ts = start + Duration::days(probe_day_offset);
        let count = usize::from(ts < cold_before)
            + usize::from(det_from.zip(det_to).is_some_and(|(f, t)| ts >= f && ts < t))
            + usize::from(ts >= hot_start);
        prop_assert_eq!(count, 1);

        let ms_ts = month_start_utc(ts);
        prop_assert!(month_start_utc(ms_ts) == ms_ts && ms_ts <= ts && ts < add_months_utc(ms_ts, 1));

        for bad in [
            format!("orders_hot_{base_year}_{bad_month:02}"),
            format!("orders_hot_{base_year}_{}", (base_month % 9) + 1),
            format!("orders_hot_{base_year}_{base_month:02}_{bad_suffix}"),
            format!("other_hot_{base_year}_{base_month:02}"),
            format!("orders_hot_{bad_suffix}"),
        ] {
            prop_assert!(parse_partition_month_bounds("orders_hot", &bad).is_none(), "must reject {bad}");
        }
    }

    /// B19 (Bug #9 / S08 / S11): URLSigner delimiter-collision/cross-purpose/tamper/expiry & locked DTO invariants.
    #[test]
    fn prop_signed_url_hmac_and_locked_visibility(
        secret in prop::collection::vec(any::<u8>(), 16..48),
        key in "[ab01|:?&/_-]{1,24}",
        query in "[ab01|:?&=/_-]{0,24}",
        ttl_secs in 1i64..=86_400i64,
        flip_idx in 0usize..64usize,
        summary_total in 0i64..=500i64,
    ) {
        let signer = URLSigner::new(&secret).unwrap();
        let now = Utc.with_ymd_and_hms(2026, 12, 12, 12, 0, 0).single().unwrap();
        let exp_dt = now + Duration::seconds(ttl_secs);

        let (p_exp, p_sig) = signer.sign_private_url(&key, exp_dt);
        let (c_exp, c_sig) = signer.sign_cloud_process(&key, &query, exp_dt);
        prop_assert!(signer.verify_private_url(&key, p_exp, &p_sig, now).is_ok());
        prop_assert!(signer.verify_cloud_process(&key, &query, c_exp, &c_sig, now).is_ok());
        prop_assert!(matches!(signer.verify_private_url(&key, p_exp, &p_sig, exp_dt), Err(CryptoError::UrlExpired)));
        prop_assert!(matches!(signer.verify_cloud_process(&key, &query, c_exp, &c_sig, exp_dt), Err(CryptoError::UrlExpired)));

        // Cross-purpose replay & delimiter shift collision MUST fail.
        prop_assert!(signer.verify_cloud_process(&key, "", p_exp, &p_sig, now).is_err());
        prop_assert!(signer.verify_private_url(&key, c_exp, &c_sig, now).is_err());
        if let Some(split_at) = key.char_indices().last().map(|(i, _)| i) {
            let shifted_q = format!("{}{query}", &key[split_at..]);
            prop_assert!(signer.verify_cloud_process(&key[..split_at], &shifted_q, c_exp, &c_sig, now).is_err());
        }

        // Single hex-nibble flip MUST fail.
        let mut tampered = p_sig.into_bytes();
        let pos = flip_idx % tampered.len();
        tampered[pos] = if tampered[pos] == b'0' { b'1' } else { b'0' };
        let tampered_str = String::from_utf8(tampered).unwrap();
        prop_assert!(matches!(signer.verify_private_url(&key, p_exp, &tampered_str, now), Err(CryptoError::InvalidSignature)));

        let alb = AlbumDetailResult::locked_with_total(None, summary_total, 7, false);
        prop_assert!(alb.locked && alb.photos.is_empty() && alb.validate_invariants().is_ok());
        let sh = ShareViewResult::locked_with_total(None, summary_total, 3, true);
        prop_assert!(sh.locked && sh.photos.is_empty() && sh.albums.is_empty() && sh.validate_invariants().is_ok());
    }

    /// B25: AES-256-GCM nonce uniqueness + 1-bit tamper rejection; Session/Unlock JWT roundtrip, tamper & alg:none rejection.
    #[test]
    fn prop_aes256_gcm_and_jwt_tamper_safety(
        key in prop::collection::vec(any::<u8>(), AES256_KEY_SIZE..=AES256_KEY_SIZE),
        plain in prop::collection::vec(any::<u8>(), 0..256),
        bit_idx in 0usize..8usize,
        byte_sel in any::<usize>(),
        uname in "[a-z0-9_]{1,16}",
        ver in 1i64..=10_000i64,
    ) {
        let cipher = Cipher::new(&key).unwrap();
        let (ct1, ct2) = (cipher.encrypt(&plain).unwrap(), cipher.encrypt(&plain).unwrap());
        prop_assert_ne!(&ct1, &ct2);
        prop_assert_eq!(ct1.len(), AES_GCM_NONCE_SIZE + plain.len() + AES_GCM_TAG_SIZE);
        prop_assert_eq!(&cipher.decrypt(&ct1).unwrap(), &plain);
        let mut tampered = ct1;
        let pos = byte_sel % tampered.len();
        tampered[pos] ^= 1u8 << bit_idx;
        prop_assert!(cipher.decrypt(&tampered).is_err());

        let tok = issue_session_jwt_with_version(&key, "u-id", &uname, "user", ver, Duration::hours(1)).unwrap();
        let c = parse_session_jwt(&key, &tok).unwrap();
        prop_assert_eq!((c.username.as_str(), c.session_version, c.iss.as_str()), (uname.as_str(), ver, JWT_ISSUER));
        let mut wrong_key = key.clone();
        wrong_key[0] ^= 0xff;
        prop_assert!(parse_session_jwt(&wrong_key, &tok).is_err());
        let b64 = |s: &str| base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(s);
        let alg_none = format!(
            "{}.{}.",
            b64(r#"{"alg":"none","typ":"JWT"}"#),
            b64(&format!(r#"{{"sub":"u-id","username":"{uname}","role":"admin","iat":1700000000,"exp":9999999999}}"#)),
        );
        prop_assert!(parse_session_jwt(&key, &alg_none).is_err());

        let ul = issue_unlock_jwt(&key, vec![uname.clone()], vec![], Duration::hours(1)).unwrap();
        prop_assert_eq!(parse_unlock_jwt(&key, &ul).unwrap().albums, vec![uname]);
    }

    /// B11: `EnvConfig` percent-encodes arbitrary PG passwords and `Debug` redacts all secrets.
    #[test]
    fn prop_env_config_dsn_encoding_and_secret_redaction(
        pw in "[a-zA-Z0-9!@#$%^&*()_+=:/?-]{6,20}",
        app_key in "[a-f0-9]{16,32}",
        jwt_sec in "[a-zA-Z0-9]{12,24}",
        hmac_sec in "[a-zA-Z0-9]{12,24}",
    ) {
        let dsn = build_postgres_dsn("db.internal", 55432, "omi", &pw, "omi_prod", "disable");
        prop_assert!(dsn.starts_with("postgres://omi:") && dsn.ends_with("@db.internal:55432/omi_prod?sslmode=disable"));
        let env = HashMap::from([
            ("PG_HOST".into(), "db.internal".into()),
            ("PG_PORT".into(), "55432".into()),
            ("PG_USER".into(), "omi".into()),
            ("PG_PASSWORD".into(), pw.clone()),
            ("PG_DATABASE".into(), "omi_prod".into()),
            ("OMI_APP_KEY".into(), app_key.clone()),
            ("OMI_JWT_SECRET".into(), jwt_sec.clone()),
            ("OMI_HMAC_SECRET".into(), hmac_sec.clone()),
            ("OMI_METRICS_TOKEN".into(), format!("mt_{jwt_sec}")),
        ]);
        let cfg = EnvConfig::load_from_maps(".env", &env, &HashMap::new());
        prop_assert_eq!(cfg.metrics_token.as_str(), format!("mt_{jwt_sec}"));
        let rendered = format!("{cfg:?}");
        prop_assert!(rendered.contains("[REDACTED]"));
        for secret in [&pw, &app_key, &jwt_sec, &hmac_sec] {
            prop_assert!(!rendered.contains(secret.as_str()), "Debug leaked secret {secret:?}");
        }
    }

    /// B11/F1/CE-F5: `sanitize_failed_job_payload` recursively strips all PII/secret/payment/PEM
    /// keys (case- and hyphen-insensitively) at arbitrary nesting depth while keeping diagnostics.
    #[test]
    fn prop_sanitize_failed_job_payload_recursive_redaction(
        sec_key in prop::sample::select(vec![
            "target", "code", "email", "phone", "password", "api_key", "api_v3_key",
            "client_secret", "webhook_secret", "token", "private_key", "private_key_pem",
            "sign_key", "sign_key_pem", "secret_key", "mch_key", "app_key", "passphrase",
            "access_key_secret", "authorization", "cookie", "set-cookie", "dispatch_secret_enc",
            "Secret_Key", "PRIVATE-KEY-PEM", "Api-V3-Key", "X-Authorization",
        ]),
        secret_val in "[A-Za-z0-9@._-]{8,24}",
        diag_id in "[a-z0-9-]{6,18}",
        depth in 0usize..=4usize,
    ) {
        prop_assume!(secret_val != diag_id && !diag_id.contains(&secret_val));
        let mut inner = Map::new();
        inner.insert(sec_key.into(), json!(secret_val));
        inner.insert("order_id".into(), json!(diag_id));
        inner.insert("short_key".into(), json!(format!("sk_{diag_id}")));
        inner.insert("object_key".into(), json!(format!("2026/12/{diag_id}.png")));
        inner.insert("idempotency_key".into(), json!(format!("idem_{diag_id}")));
        let mut payload = Value::Object(inner);
        for d in 0..depth {
            payload = if d % 2 == 0 {
                json!({ "nested": payload, "channel": "mail" })
            } else {
                json!({ "items": [payload], "_trace": { "request_id": diag_id } })
            };
        }
        let safe = sanitize_failed_job_payload(&payload);
        let serialized = safe.to_string();
        prop_assert!(!serialized.contains(&secret_val), "CE-F5 leaked {sec_key}={secret_val} in {serialized}");
        prop_assert!(serialized.contains(&diag_id), "dropped diagnostic id {diag_id}");
        prop_assert!(serialized.contains(&format!("sk_{diag_id}")), "dropped non-secret short_key");
        prop_assert!(serialized.contains(&format!("idem_{diag_id}")), "dropped non-secret idempotency_key");
    }

    /// CE-F2: Every stateful Tier-2 managed table (`orders`, `order_payments`, `tickets`, `violations`,
    /// `reports`, `ai_tasks`, `photo_exports`, `admin_exports`) MUST declare a non-empty `pk_column`
    /// and `active_predicate` so `Archiver` rescues active rows before detaching old partitions.
    #[test]
    fn prop_tiering_managed_tables_active_predicates_and_metadata(
        idx in 0usize..MANAGED_TABLES.len(),
        missing_name in "unknown_[a-z0-9_]{1,12}",
    ) {
        let tbl = MANAGED_TABLES[idx];
        prop_assert_eq!(lookup_table(tbl.name).map(|t| t.hot_table), Some(tbl.hot_table));
        prop_assert!(lookup_table(&missing_name).is_none());
        prop_assert!(tbl.hot_table.ends_with("_hot"));
        prop_assert!(!tbl.time_column.is_empty() && !tbl.export_select_sql.is_empty());

        let stateful = matches!(
            tbl.name,
            "orders"
                | "order_payments"
                | "tickets"
                | "violations"
                | "reports"
                | "ai_tasks"
                | "photo_exports"
                | "admin_exports"
        );
        if stateful {
            prop_assert!(!tbl.pk_column.is_empty(), "stateful table {} missing pk_column", tbl.name);
            prop_assert!(!tbl.active_predicate.is_empty(), "CE-F2: stateful table {} missing active_predicate", tbl.name);
        }
        if tbl.name == "admin_exports" {
            prop_assert!(tbl.active_predicate.contains("pending") && tbl.active_predicate.contains("running"));
        }
        if tbl.name == "order_payments" {
            prop_assert!(tbl.active_predicate.contains("initiated") && !tbl.active_predicate.contains("capturing"));
        }
        if tbl.name == "notifications" {
            prop_assert!(tbl.active_predicate.contains("read_at IS NULL"));
        }
        if tbl.name == "photo_exports" {
            prop_assert!(tbl.active_predicate.contains("uploading"));
        }
    }

    /// CE-G3/CE-G5 (offline): `SettingsStore::invalidate` normalizes keys and notifies every
    /// registered listener (including wildcard `*` / empty reconnect flushes); `close()` is idempotent.
    #[test]
    fn prop_settings_store_offline_invalidation_and_listeners(
        keys in prop::collection::vec(
            prop_oneof![
                Just("*".to_string()),
                Just("  *  ".to_string()),
                Just("".to_string()),
                "[a-z]{2,8}:[a-z_]{2,12}",
                "photo:[a-z0-9]{4,10}",
                "group:[a-z0-9-]{4,10}",
            ],
            1..16,
        ),
    ) {
        use std::sync::{Arc, Mutex};
        let store = SettingsStore::new(None);
        let seen_a = Arc::new(Mutex::new(Vec::<String>::new()));
        let seen_b = Arc::new(Mutex::new(Vec::<String>::new()));
        let (ca, cb) = (Arc::clone(&seen_a), Arc::clone(&seen_b));
        store.on_invalidate(move |k| ca.lock().unwrap().push(k.to_string()));
        store.on_invalidate(move |k| cb.lock().unwrap().push(k.to_string()));

        for k in &keys {
            store.invalidate(k);
        }
        let expected: Vec<String> = keys.iter().map(|k| k.trim().to_string()).collect();
        let (got_a, got_b) = (seen_a.lock().unwrap(), seen_b.lock().unwrap());
        prop_assert_eq!(got_a.as_slice(), expected.as_slice());
        prop_assert_eq!(got_b.as_slice(), expected.as_slice());
        drop((got_a, got_b));
        store.close();
        store.close();
    }

    /// B42: PG version gate, `quote_ident`, `clamp_page`, and UTF-8 char-boundary-safe `truncate_utf8`.
    #[test]
    fn prop_db_version_gate_quote_ident_clamp_page_and_truncate_utf8(
        num in 90_000i32..=250_000i32,
        ident in "[a-zA-Z0-9_\"$. -]{0,32}",
        page in -10i64..=100i64,
        per_page in -10i64..=500i64,
        max_per in 1i64..=200i64,
        utf8_str in "([a-zA-Z0-9 ]|[\u{4e00}-\u{4e40}]|[\u{1f600}-\u{1f610}]){0,32}",
        max_bytes in 0usize..=96usize,
    ) {
        let res = validate_pg_version_num(num);
        if num < MIN_SUPPORTED_PG_VERSION_NUM {
            let unsupported = matches!(res, Err(DbError::UnsupportedPgVersion { .. }));
            prop_assert!(unsupported);
        } else {
            prop_assert!(res.is_ok());
        }
        let q = quote_ident(&ident);
        prop_assert!(q.starts_with('"') && q.ends_with('"'));
        let inner = &q[1..q.len() - 1];
        prop_assert_eq!(inner.replace("\"\"", "\""), ident);

        let (cp, cpp) = clamp_page(page, per_page, 20.min(max_per), max_per);
        prop_assert!(cp >= 1 && (1..=max_per).contains(&cpp));

        let trunc = truncate_utf8(&utf8_str, max_bytes);
        if max_bytes == 0 {
            prop_assert_eq!(trunc, utf8_str.as_str());
        } else {
            prop_assert!(trunc.len() <= max_bytes && utf8_str.starts_with(trunc));
            if trunc.len() < utf8_str.len() {
                let next_ch = utf8_str[trunc.len()..].chars().next().unwrap();
                prop_assert!(trunc.len() + next_ch.len_utf8() > max_bytes);
            }
        }
    }

    /// B10 & B18 (F4): `PayInitResult` rejects empty checkout payloads and dangerous URL schemes across case/padding.
    #[test]
    fn prop_pay_init_result_xss_and_f4_action_completeness(
        scheme in prop::sample::select(vec!["javascript:", "JaVaScRiPt:", "data:", "vbscript:", "file:", "//", "  javascript:"]),
        tail in "[a-zA-Z0-9._/()]{1,20}",
        host in "[a-z0-9]{2,12}",
    ) {
        let now = Utc.with_ymd_and_hms(2026, 12, 12, 0, 0, 0).single().unwrap();
        let evil = format!("{scheme}{tail}");
        prop_assert!(PayInitResult::try_from_gateway("P0", "paypal_v2", "", "", "", now).is_err());
        prop_assert!(PayInitResult::try_from_gateway("P1", "stripe", &evil, "", "", now).is_err());
        prop_assert!(PayInitResult::redirect("P2", "epay", &evil, now).validate_invariants().is_err());
        prop_assert!(PayInitResult::paid("P3", "balance", now).validate_invariants().is_ok());
        let ok_url = format!("https://{host}.example.com/pay/{tail}");
        prop_assert!(PayInitResult::try_from_gateway("P4", "stripe", &ok_url, "", "", now).is_ok());
        let qr_url = format!("weixin://wxpay/{tail}");
        prop_assert!(PayInitResult::try_from_gateway("P5", "wechat_v3", "", &qr_url, "", now).is_ok());
        prop_assert!(PayInitResult::try_from_gateway("P6", "unionpay", "", "", "<form></form>", now).is_ok());
    }

    /// B35: `merge_group_options` is commutative, idempotent, and monotonic across arbitrary N groups (1..=6).
    #[test]
    fn prop_group_options_lattice_n_group_algebra(
        specs in prop::collection::vec(
            (1i64..=(100i64 << 20), 1i32..=20i32, any::<bool>(), any::<bool>(), 1i32..=60i32, 0usize..4usize),
            1..=6,
        ),
    ) {
        let exts = ["png", "jpg", "webp", "avif"];
        let now = Utc.with_ymd_and_hms(2026, 12, 11, 12, 0, 0).single().unwrap();
        let groups: Vec<Group> = specs
            .iter()
            .map(|&(m, c, r, ap, pm, ei)| Group {
                id: String::new(),
                name: String::new(),
                intro: String::new(),
                options: GroupOptions {
                    max_file_size_bytes: m,
                    concurrent_upload_limit: c,
                    allowed_extensions: vec![exts[ei].into()],
                    allow_rehandle: r,
                    allow_album_password: ap,
                    rate_limits: RateLimits { per_minute: pm, ..Default::default() },
                    ..Default::default()
                },
                is_default: false,
                is_guest: false,
                storage_ids: Vec::new(),
                created_at: now,
                updated_at: now,
            })
            .collect();
        let fwd = merge_group_options(&groups);
        let rev = merge_group_options(&groups.iter().cloned().rev().collect::<Vec<_>>());
        let dup = merge_group_options(&[groups.as_slice(), groups.as_slice()].concat());
        prop_assert_eq!(
            (fwd.max_file_size_bytes, fwd.concurrent_upload_limit, fwd.allow_rehandle, fwd.allow_album_password, &fwd.allowed_extensions, fwd.rate_limits.per_minute),
            (rev.max_file_size_bytes, rev.concurrent_upload_limit, rev.allow_rehandle, rev.allow_album_password, &rev.allowed_extensions, rev.rate_limits.per_minute),
        );
        prop_assert_eq!(
            (fwd.max_file_size_bytes, fwd.concurrent_upload_limit, fwd.allow_rehandle, &fwd.allowed_extensions),
            (dup.max_file_size_bytes, dup.concurrent_upload_limit, dup.allow_rehandle, &dup.allowed_extensions),
        );
        for g in &groups {
            prop_assert!(fwd.max_file_size_bytes >= g.options.max_file_size_bytes);
            prop_assert!(fwd.concurrent_upload_limit >= g.options.concurrent_upload_limit);
            prop_assert!(fwd.rate_limits.per_minute >= g.options.rate_limits.per_minute);
            if g.options.allow_rehandle { prop_assert!(fwd.allow_rehandle); }
            if g.options.allow_album_password { prop_assert!(fwd.allow_album_password); }
        }
    }

    /// CE-F1 & CE-I6.4 (`ducklake_tiering.tla`: `NoDuplicateRows`; `migrations/0008` + `0015`):
    /// The 3 `UNION ALL` branch predicates in `v_*` views partition `(-inf, +inf)` strictly from
    /// the atomic MVCC snapshot of `tiering_watermarks` even under arbitrary skewed/unaligned
    /// `(cold_before, detaching_from, detaching_to)` bounds (including `det_from < cold_before < det_to`).
    #[test]
    fn prop_ce_f1_ce_i6_4_mvcc_disjoint_view_partitioning(
        cold_before in -1_000_000i64..=1_000_000i64,
        det_active in any::<bool>(),
        det_from in -1_000_000i64..=1_000_000i64,
        det_len in 1i64..=500_000i64,
        extra_probes in prop::collection::vec(-1_500_000i64..=1_500_000i64, 1..24),
    ) {
        let det_to = det_from + det_len; // matches 0015 CHECK: detaching_from < detaching_to
        let mig_0008 = MIGRATIONS
            .iter()
            .find(|(n, _)| n.contains("0008_ducklake_vectorized_readers"))
            .map(|(_, sql)| *sql)
            .unwrap();
        // Pin exact SQL predicates from 0008 so view drift is caught immediately offline.
        prop_assert!(mig_0008.contains("WHERE h.%4$I >= w.cold_before"));
        prop_assert!(mig_0008.contains("OR h.%4$I < w.detaching_from OR h.%4$I >= w.detaching_to"));
        prop_assert!(mig_0008.contains("WHERE t.%5$I >= $1 AND t.%5$I >= $2 AND t.%5$I < $3"));
        prop_assert!(mig_0008.contains("WHERE c.%4$I < w.cold_before"));

        let mig_0015 = MIGRATIONS
            .iter()
            .find(|(n, _)| n.contains("0015_integrity_and_idempotency"))
            .map(|(_, sql)| *sql)
            .unwrap();
        prop_assert!(mig_0015.contains("tiering_watermarks"));

        let mut probes = extra_probes;
        for b in [cold_before, det_from, det_to] {
            probes.extend([b.saturating_sub(1), b, b.saturating_add(1)]);
        }
        probes.extend([i64::MIN, i64::MAX]);
        for ts in probes {
            let in_hot = ts >= cold_before && (!det_active || ts < det_from || ts >= det_to);
            let in_det = det_active && ts >= cold_before && ts >= det_from && ts < det_to;
            let in_cold = ts < cold_before;
            let branches = usize::from(in_hot) + usize::from(in_det) + usize::from(in_cold);
            prop_assert_eq!(
                branches,
                1,
                "CE-F1/CE-I6.4 partition skew for ts={} cb={} det=({},{},{}) hot={} det={} cold={}",
                ts,
                cold_before,
                det_active,
                det_from,
                det_to,
                in_hot,
                in_det,
                in_cold
            );
        }
    }

    /// M04: Same-stem, different-extension originals produce distinct, traversal-safe `thumbnail_key`s.
    #[test]
    fn prop_m04_thumbnail_key_distinct_for_same_stem_different_ext(
        dir in "[a-z0-9]{1,8}",
        stem in "[a-zA-Z0-9][a-zA-Z0-9_-]{0,18}[a-zA-Z0-9]",
        ext1 in "[a-zA-Z0-9]{1,8}",
        ext2 in "[a-zA-Z0-9]{1,8}",
        thumb_ext in prop::sample::select(vec!["webp", "jpg", "png", "avif", ""]),
    ) {
        let (e1, e2) = (sanitize_ext(&ext1), sanitize_ext(&ext2));
        prop_assume!(!e1.is_empty() && !e2.is_empty() && e1 != e2);
        let mk = |orig_ext: &str, ext: &str| {
            render_naming_rule(
                &format!("{dir}/{{filename}}.{{ext}}"),
                &NamingContext {
                    now: None,
                    md5: "0123456789abcdef0123456789abcdef".into(),
                    sha256: "b".repeat(64),
                    original_name: format!("{stem}.{orig_ext}"),
                    user_id: "u1".into(),
                    ext: ext.into(),
                },
            )
        };
        let k1 = mk(&ext1, &ext1);
        let k2 = mk(&ext2, &ext2);
        prop_assert_ne!(&k1, &k2);
        let (t1, t2) = (thumbnail_key(&k1, thumb_ext), thumbnail_key(&k2, thumb_ext));
        prop_assert_ne!(&t1, &t2, "M04 thumbnail collision for {} vs {}", k1, k2);
        for t in [&t1, &t2] {
            prop_assert!(t.starts_with("thumbs/") && !t.contains("..") && !t.contains('\\'));
        }
    }

    /// L01: `EnvConfig::validate` rejects explicit malformed numeric/bool/IP/addr/key env values
    /// (never silently falling back) and flags deprecated media CLI flags while rejecting blank/NUL.
    #[test]
    fn prop_l01_env_config_rejects_invalid_and_warns_deprecated_media_flags(
        bad_port_hi in 65_536u32..=999_999u32,
        bad_word in "[a-z]{2,10}",
        neg_conc in -10_000i64..=-1i64,
        bad_cidr_pfx in 33u8..=128u8,
        bad_octet in 256u16..=999u16,
        short_hex in "[0-9a-f]{1,62}",
        ok_port in 1u16..=65_535u16,
        ok_bool in prop::sample::select(vec!["1", "0", "true", "false", "TRUE", "Yes", "off"]),
        dep_mask in 0u8..16u8,
        dep_val in "[a-zA-Z0-9/_.:-]{1,24}",
    ) {
        prop_assume!(!matches!(bad_word.as_str(), "true" | "false" | "yes" | "no" | "on" | "off"));
        let empty = HashMap::new();
        let valid_env = HashMap::from([
            ("PG_PORT".into(), ok_port.to_string()),
            ("OMI_ALLOW_THEME_IMPORT".into(), ok_bool.into()),
            ("OMI_APP_KEY".into(), "a".repeat(64)),
            ("OMI_MEDIA_CONCURRENCY".into(), "0".into()),
            ("OMI_MAX_PIXELS".into(), "1024".into()),
        ]);
        prop_assert!(EnvConfig::load_from_maps(".env", &valid_env, &empty).validate().is_ok());

        for (k, v) in [
            ("PG_PORT", "0".to_string()),
            ("PG_PORT", bad_port_hi.to_string()),
            ("PG_PORT", bad_word.clone()),
            ("OMI_MAX_PIXELS", "0".to_string()),
            ("OMI_MAX_PIXELS", bad_word.clone()),
            ("OMI_MEDIA_CONCURRENCY", neg_conc.to_string()),
            ("OMI_MEDIA_CONCURRENCY", bad_word.clone()),
            ("OMI_ALLOW_THEME_IMPORT", bad_word.clone()),
            ("OMI_TRUSTED_PROXIES", format!("10.0.0.1/{bad_cidr_pfx}")),
            ("OMI_TRUSTED_PROXIES", format!("{bad_octet}.0.0.1")),
            ("OMI_ADDR", bad_word),
            ("OMI_ADDR", format!("127.0.0.1:{bad_port_hi}")),
            ("OMI_APP_KEY", short_hex),
        ] {
            let env = HashMap::from([(k.to_string(), v.clone())]);
            let res = EnvConfig::load_from_maps(".env", &env, &empty).validate();
            prop_assert!(res.is_err(), "L01: {k}={v:?} must be rejected");
        }

        let mut cfg = EnvConfig::load_from_maps(".env", &empty, &empty);
        let flag_names = ["--media-bin", "--media-socket", "--media-endpoint", "--media-auth-token"];
        let opt = |bit: u8| ((dep_mask & (1 << bit)) != 0).then_some(dep_val.as_str());
        let warned = cfg.accept_deprecated_media_flags(opt(0), opt(1), opt(2), opt(3));
        let want: Vec<&str> = flag_names
            .iter()
            .enumerate()
            .filter(|&(i, _)| (dep_mask & (1 << i)) != 0)
            .map(|(_, f)| *f)
            .collect();
        prop_assert_eq!(warned, want);
        prop_assert!(cfg.validate().is_ok());

        let mut bad_cfg = EnvConfig::load_from_maps(".env", &empty, &empty);
        bad_cfg.accept_deprecated_media_flags(Some("   "), None, None, None);
        prop_assert!(bad_cfg.validate().is_err());

        let mut nul_cfg = EnvConfig::load_from_maps(".env", &empty, &empty);
        let with_nul = format!("{dep_val}\0x");
        nul_cfg.accept_deprecated_media_flags(None, Some(&with_nul), None, None);
        prop_assert!(nul_cfg.validate().is_err());
    }

    /// CE-A8: `ShardedTokenBucket` enforces its hard sharded cap (`ceil(max/16)*16`) under arbitrary
    /// key floods, admits exactly `burst` requests with zero refill, and `canonical_ip` unifies IPv4
    /// with IPv4-mapped IPv6.
    #[test]
    fn prop_ce_a8_sharded_token_bucket_cap_and_monotonic_throttle(
        max_entries in 1usize..=256usize,
        burst in 1u32..=12u32,
        flood_len in 1usize..=400usize,
        octets in (1u8..=223u8, any::<u8>(), any::<u8>(), any::<u8>()),
    ) {
        use std::net::{IpAddr, Ipv4Addr};
        let hard_cap = max_entries.div_ceil(16).max(1) * 16;
        let tb = ShardedTokenBucket::<Box<str>>::new(max_entries, std::time::Duration::from_secs(60));
        for i in 0..flood_len {
            let _ = tb.allow_str(&format!("flood-{i}"), f64::from(burst), 0.0);
            prop_assert!(tb.len() <= hard_cap, "CE-A8 cap exceeded: {} > {hard_cap}", tb.len());
        }
        let fresh = format!("victim-{flood_len}");
        let mut admitted = 0u32;
        for _ in 0..(burst + 4) {
            if tb.allow_str(&fresh, f64::from(burst), 0.0) {
                admitted += 1;
            }
        }
        prop_assert_eq!(admitted, burst);
        prop_assert!(tb.len() <= hard_cap);

        let v4 = Ipv4Addr::new(octets.0, octets.1, octets.2, octets.3);
        prop_assert_eq!(canonical_ip(IpAddr::V4(v4)), canonical_ip(IpAddr::V6(v4.to_ipv6_mapped())));
    }

    /// CE-I4.1, CE-E1, CE-I4.3 & F-01 (TLA+ transition model of `worker_lease_fencing.tla` and
    /// `export_ai_crash_recovery.tla`, paired with `live_pg19_ce_i4_1_*` below):
    /// `ClaimNext` enforces `attempts < max_attempts`, stale lease tokens never complete/fail/release
    /// a newer lease, `RecoverStale` / final `FailWithToken` atomically dead-letter exhausted jobs and
    /// fail stuck domain rows (`F-01`), `ReleaseOnShutdown` keeps `attempts >= 1` and caps
    /// `max_attempts <= 32767` (`CE-E1`), and `completed` domain rows are strictly absorbing.
    #[test]
    fn prop_ce_i4_1_ce_e1_f01_worker_claim_dead_letter_and_shutdown_model(
        init_max in prop_oneof![1i16..=6i16, 32_765i16..=32_767i16],
        ops in prop::collection::vec((0u8..7u8, 0u64..8u64), 1..48),
    ) {
        #[derive(Clone, Copy, PartialEq, Eq, Debug)]
        enum JobState { Pending, Reserved(u64), Completed, DeadLetter }
        #[derive(Clone, Copy, PartialEq, Eq, Debug)]
        enum RowState { Pending, Running, Uploading, Completed, Failed }

        let mut max_attempts = init_max;
        let mut attempts: i16 = 0;
        let mut next_tok: u64 = 1;
        let mut job = JobState::Pending;
        let mut row = RowState::Pending;
        let mut row_completed_ever = false;
        let mut released_ever = false;
        let mut had_claim = false;

        for (op, tok_guess) in ops {
            match op {
                // ClaimNext (worker.rs:332)
                0 if job == JobState::Pending && attempts < max_attempts => {
                    let t = next_tok;
                    next_tok += 1;
                    attempts += 1;
                    had_claim = true;
                    job = JobState::Reserved(t);
                    if matches!(row, RowState::Pending | RowState::Running | RowState::Failed) {
                        row = RowState::Running;
                    }
                }
                // DomainBeginUpload
                1 if matches!(job, JobState::Reserved(_)) && row == RowState::Running => {
                    row = RowState::Uploading;
                }
                // DomainComplete (fenced to active token)
                2 => {
                    if job == JobState::Reserved(tok_guess) && row != RowState::Completed {
                        row = RowState::Completed;
                        row_completed_ever = true;
                    }
                }
                // CompleteWithToken (worker.rs:348)
                3 => {
                    if job == JobState::Reserved(tok_guess) && tok_guess != 0 {
                        job = JobState::Completed;
                    }
                }
                // FailWithToken (worker.rs:401 + F-01 atomic domain-row fail on dead-letter)
                4 => {
                    if job == JobState::Reserved(tok_guess) && tok_guess != 0 {
                        if attempts >= max_attempts {
                            job = JobState::DeadLetter;
                            if row != RowState::Completed {
                                row = RowState::Failed;
                            }
                        } else {
                            job = JobState::Pending;
                        }
                    }
                }
                // ReleaseOnShutdown (worker.rs:421 / CE-E1: bump capped at 10, preserves >= 10)
                5 => {
                    if job == JobState::Reserved(tok_guess) && tok_guess != 0 {
                        released_ever = true;
                        if attempts >= max_attempts && max_attempts < 10 {
                            max_attempts += 1;
                        }
                        job = JobState::Pending;
                    }
                }
                // ExpireAndRecoverStale (worker.rs:436 + F-01 atomic domain-row fail)
                _ => {
                    if matches!(job, JobState::Reserved(_)) {
                        if attempts >= max_attempts {
                            job = JobState::DeadLetter;
                            if row != RowState::Completed {
                                row = RowState::Failed;
                            }
                        } else {
                            job = JobState::Pending;
                        }
                    }
                }
            }

            prop_assert!(attempts >= 0 && attempts <= max_attempts, "CE-I4.1 attempts={attempts} > max={max_attempts}");
            prop_assert!(max_attempts >= init_max);
            if released_ever || had_claim {
                prop_assert!(attempts >= 1, "CE-E1 attempts reset to 0 after claim/release");
            }
            if row_completed_ever {
                prop_assert_eq!(row, RowState::Completed, "CE-I4.3 completed row reverted");
            }
            if job == JobState::DeadLetter {
                prop_assert!(
                    !matches!(row, RowState::Running | RowState::Uploading),
                    "F-01 dead-letter left domain row stuck in {row:?}"
                );
            }
        }
    }
}

proptest! {
    #![proptest_config(prop_cfg(64))]

    /// M10: `write_secret_file_atomic` enforces `0o600` on initial creation and supports in-place
    /// overwrite fallback when the parent directory is read-only (`0o555`).
    #[test]
    fn prop_m10_write_secret_file_atomic_overwrite_and_readonly_parent(
        initial in prop::collection::vec(any::<u8>(), 0..512),
        updated in prop::collection::vec(any::<u8>(), 0..512),
    ) {
        let dir = tempdir().unwrap();
        let target = dir.path().join("secret.env");
        write_secret_file_atomic(&target, &initial).unwrap();
        prop_assert_eq!(std::fs::read(&target).unwrap(), initial);

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            struct RestoreMode(std::path::PathBuf);
            impl Drop for RestoreMode {
                fn drop(&mut self) {
                    std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o755)).ok();
                }
            }
            let mode = std::fs::metadata(&target).unwrap().permissions().mode() & 0o777;
            prop_assert_eq!(mode, 0o600);
            std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o555)).unwrap();
            let _guard = RestoreMode(dir.path().to_path_buf());
            let res = write_secret_file_atomic(&target, &updated);
            drop(_guard);
            prop_assert!(res.is_ok(), "M10 readonly-parent overwrite failed: {res:?}");
            prop_assert_eq!(std::fs::read(&target).unwrap(), updated);
        }
        #[cfg(not(unix))]
        {
            write_secret_file_atomic(&target, &updated).unwrap();
            prop_assert_eq!(std::fs::read(&target).unwrap(), updated);
        }
    }

    /// F-07 & CE-G5: `SnapCache` never regresses a read to an older snapshot version across
    /// arbitrary interleaved `load`, `force`, `invalidate`, mid-flight invalidation, and `close`.
    #[test]
    fn prop_f07_snap_cache_monotonic_invalidation_and_close(
        ops in prop::collection::vec(0u8..5u8, 1..24),
    ) {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicU64, Ordering};

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let cache = Arc::new(SnapCache::<u64>::new(std::time::Duration::from_secs(60)));
            let source_ver = Arc::new(AtomicU64::new(1));
            let mut last_seen = 0u64;
            let mut closed = false;
            for op in ops {
                match op {
                    0 => {
                        let sv = Arc::clone(&source_ver);
                        let v = *cache
                            .get_or_load(false, || async { Ok::<_, ()>(sv.load(Ordering::SeqCst)) })
                            .await
                            .unwrap();
                        prop_assert!(v >= last_seen, "F-07 regression: {v} < {last_seen}");
                        last_seen = v;
                    }
                    1 => {
                        source_ver.fetch_add(1, Ordering::SeqCst);
                        cache.invalidate();
                    }
                    2 => {
                        let bumped = source_ver.fetch_add(1, Ordering::SeqCst) + 1;
                        let sv = Arc::clone(&source_ver);
                        let v = *cache
                            .get_or_load(true, || async { Ok::<_, ()>(sv.load(Ordering::SeqCst)) })
                            .await
                            .unwrap();
                        prop_assert!(v >= bumped && v >= last_seen);
                        last_seen = v;
                    }
                    3 => {
                        // Invalidate while a load is in flight: cache must never store stale snapshot.
                        cache.invalidate();
                        let c2 = Arc::clone(&cache);
                        let sv = Arc::clone(&source_ver);
                        let mut first = true;
                        let v = *cache
                            .get_or_load(false, || {
                                let do_inv = std::mem::take(&mut first);
                                let c = Arc::clone(&c2);
                                let s = Arc::clone(&sv);
                                async move {
                                    let snap = s.load(Ordering::SeqCst);
                                    if do_inv {
                                        s.fetch_add(1, Ordering::SeqCst);
                                        c.invalidate();
                                    }
                                    Ok::<_, ()>(snap)
                                }
                            })
                            .await
                            .unwrap();
                        prop_assert!(v >= last_seen, "F-07 mid-flight regression: {v} < {last_seen}");
                        last_seen = v;
                        if !closed {
                            let cur = source_ver.load(Ordering::SeqCst);
                            prop_assert_eq!(v, cur);
                        }
                    }
                    _ => {
                        source_ver.fetch_add(1, Ordering::SeqCst);
                        cache.close();
                        closed = true;
                    }
                }
            }
            Ok::<_, TestCaseError>(())
        })?;
    }
}

#[test]
fn crypto_password_wire_vector_env_file_and_login_methods_contract() {
    // Argon2id + legacy PHP $2y$ bcrypt + Go URLSigner wire vector (run once to keep fast).
    let h = hash_password("CorrectHorse!2026").unwrap();
    assert!(
        h.starts_with("$argon2id$v=19$m=65536,t=3,p=2$")
            && verify_password("CorrectHorse!2026", &h).unwrap()
            && !verify_password("Wrong", &h).unwrap()
            && !needs_rehash(&h)
    );
    let bc = bcrypt::hash("LegacyPass!9", 4).unwrap();
    assert!(
        verify_password("LegacyPass!9", &bc).unwrap()
            && verify_password("LegacyPass!9", &bc.replacen("$2b$", "$2y$", 1)).unwrap()
            && needs_rehash(&bc)
            && matches!(hash_password(""), Err(CryptoError::EmptyPassword))
            && matches!(
                verify_password("a", "$bad"),
                Err(CryptoError::InvalidPasswordHash)
            )
    );

    let signer = URLSigner::new(b"test-secret").unwrap();
    let mut mac = <HmacSha256 as KeyInit>::new_from_slice(b"test-secret").unwrap();
    mac.update(b"private\0ab12\0\x001700000000");
    let ts = Utc.timestamp_opt(1_700_000_000, 0).single().unwrap();
    assert_eq!(
        signer.sign_private_url("ab12", ts),
        (1_700_000_000, hex::encode(mac.finalize().into_bytes()))
    );

    // Env file roundtrip + PG version string parser + ThemeLoginMethods array/map/null compatibility.
    let dir = tempdir().unwrap();
    let path = dir.path().join("sub/.env");
    let vals = HashMap::from([
        ("APP_ENV".into(), "production".into()),
        ("SITE_TITLE".into(), "Oh My #Images $1".into()),
        ("ESCAPED".into(), "a\"b\\c".into()),
    ]);
    write_env_file(&path, &vals).unwrap();
    assert_eq!(load_env_file(&path).unwrap(), vals);
    assert_eq!(parse_pg_version_num("190001").unwrap(), (19, 1, 190_001));
    assert!(parse_pg_version_num("0").is_err());

    let parse_m = |s| serde_json::from_str::<ThemeLoginMethods>(s).unwrap().0;
    assert_eq!(
        parse_m(r#"["password","oauth"]"#),
        vec!["password", "oauth"]
    );
    assert_eq!(
        parse_m(r#"{"sms":false,"oauth":true,"password":true}"#),
        vec!["oauth", "password"]
    );
    assert!(parse_m("null").is_empty());

    // Atomic secret file creation enforces 0o600 permissions on Unix.
    let sec_path = dir.path().join("install.token");
    write_secret_file_atomic(&sec_path, b"secret-token-value").unwrap();
    assert_eq!(std::fs::read(&sec_path).unwrap(), b"secret-token-value");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&sec_path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }
}

#[tokio::test]
async fn async_password_hash_verify_and_settings_snapshot_offline() {
    let h = hash_password_async("AsyncPass!2026").await.unwrap();
    assert!(verify_password_async("AsyncPass!2026", &h).await.unwrap());
    assert!(!verify_password_async("WrongPass", &h).await.unwrap());
    assert!(matches!(
        hash_password_async("").await,
        Err(CryptoError::EmptyPassword)
    ));
    assert!(!verify_password_async("", &h).await.unwrap());

    let store = SettingsStore::new(None);
    let snap = store.snapshot().await;
    assert_eq!(snap.get_string("site", "title", "fb"), "fb");
    assert!(snap.get_bool("auth", "allow_register", true));
    assert!(snap.get_string_slice("security", "domains").is_empty());
    // set_many: empty batch is a no-op; non-empty without pool errors cleanly.
    store.set_many(&[], "site").await.unwrap();
    assert!(
        store
            .set_many(&[("site", "title", json!("x"), false)], "site")
            .await
            .is_err()
    );

    // EffectivePolicy::check_upload_limits validates storage, extension, max size, and quota in-memory.
    let mut opts = default_group_options();
    opts.allowed_extensions = vec!["jpg".into(), "png".into()];
    opts.max_file_size_bytes = 1024;
    let pol = EffectivePolicy {
        primary_group_id: "g1".into(),
        group_ids: vec!["g1".into()],
        group_names: vec!["Default".into()],
        is_guest: false,
        options: opts,
        allowed_storage_ids: vec!["s1".into()],
        base_capacity: 2048,
        bonus_capacity: 0,
        total_capacity: 2048,
        used_capacity: 1500,
        remaining_capacity: 548,
    };
    assert!(pol.check_upload_limits("u1", "s1", ".JPG", 500).is_ok());
    assert!(matches!(
        pol.check_upload_limits("u1", "s2", "jpg", 500),
        Err(PolicyError::StorageNotAllowed)
    ));
    assert!(matches!(
        pol.check_upload_limits("u1", "s1", "gif", 500),
        Err(PolicyError::ExtensionNotAllowed(ref e)) if e == "gif"
    ));
    assert!(matches!(
        pol.check_upload_limits("u1", "s1", "jpg", 1025),
        Err(PolicyError::FileTooLarge {
            size: 1025,
            max: 1024
        })
    ));
    assert!(matches!(
        pol.check_upload_limits("u1", "s1", "jpg", 600),
        Err(PolicyError::QuotaExceeded)
    ));
    // Guest skips user quota check even when total_capacity == 0.
    let guest_pol = EffectivePolicy {
        is_guest: true,
        total_capacity: 0,
        used_capacity: 0,
        remaining_capacity: 0,
        ..pol
    };
    assert!(guest_pol.check_upload_limits("", "s1", "png", 512).is_ok());

    // P1-core: SnapCache singleflight coalesces concurrent misses & F-07 epoch fences stale loads.
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    let cache = Arc::new(SnapCache::<usize>::new(std::time::Duration::from_secs(60)));
    let loads = Arc::new(AtomicUsize::new(0));
    let mut futs = Vec::new();
    for _ in 0..32 {
        let (c, l) = (Arc::clone(&cache), Arc::clone(&loads));
        futs.push(tokio::spawn(async move {
            *c.get_or_load(false, || {
                let l = Arc::clone(&l);
                async move {
                    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                    Ok::<_, ()>(l.fetch_add(1, Ordering::SeqCst) + 1)
                }
            })
            .await
            .unwrap()
        }));
    }
    for f in futs {
        assert_eq!(f.await.unwrap(), 1);
    }
    assert_eq!(loads.load(Ordering::SeqCst), 1);

    let (started_tx, started_rx) = tokio::sync::oneshot::channel::<()>();
    let (go_tx, go_rx) = tokio::sync::oneshot::channel::<()>();
    let c2 = Arc::new(SnapCache::<&'static str>::new(
        std::time::Duration::from_secs(60),
    ));
    let c2_bg = Arc::clone(&c2);
    let bg = tokio::spawn(async move {
        let mut st = Some(started_tx);
        let mut gr = Some(go_rx);
        let mut n = 0;
        *c2_bg
            .get_or_load(false, || {
                n += 1;
                let s = st.take();
                let g = gr.take();
                async move {
                    if let Some(s) = s {
                        s.send(()).ok();
                    }
                    if let Some(g) = g {
                        g.await.ok();
                    }
                    Ok::<_, ()>(if n == 1 { "v1" } else { "v2" })
                }
            })
            .await
            .unwrap()
    });
    started_rx.await.unwrap();
    c2.invalidate();
    go_tx.send(()).ok();
    assert_eq!(bg.await.unwrap(), "v2");

    // P1-core: ShardedTokenBucket CLOCK eviction stays bounded without clearing throttled entries.
    let tb = ShardedTokenBucket::<Box<str>>::new(64, std::time::Duration::from_secs(60));
    for _ in 0..2 {
        assert!(tb.allow_str("hot-victim", 2.0, 0.0));
    }
    assert!(!tb.allow_str("hot-victim", 2.0, 0.0));
    for i in 0..500u32 {
        let _ = tb.allow_str(&format!("probe-{i}"), 5.0, 0.0);
    }
    assert!(tb.len() <= 64);
    assert_eq!(strip_host_port("[::1]:8080"), "::1");
    assert_eq!(strip_host_port("10.0.0.1:443"), "10.0.0.1");
    assert!(
        IpNet::parse("10.0.0.0/8")
            .unwrap()
            .contains("10.1.2.3".parse().unwrap())
    );

    // P1-core: JWT iss enforcement, JwtCodec roundtrip, Cipher::encrypt_json, Home/Footer is_empty.
    let sec = b"0123456789abcdef0123456789abcdef";
    let b64 = |s: &[u8]| base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(s);
    let body = format!(
        "{}.{}",
        b64(br#"{"typ":"JWT","alg":"HS256"}"#),
        b64(br#"{"sub":"u1","username":"a","role":"user","iss":"evil","iat":1,"exp":9999999999}"#),
    );
    let mut mac = <HmacSha256 as KeyInit>::new_from_slice(sec).unwrap();
    mac.update(body.as_bytes());
    let bad_iss = format!("{body}.{}", b64(&mac.finalize().into_bytes()));
    assert!(parse_session_jwt(sec, &bad_iss).is_err());
    let codec = JwtCodec::new(sec).unwrap();
    let tok = codec
        .issue_session_with_version("u1", "a", "user", 2, Duration::hours(1))
        .unwrap();
    assert_eq!(parse_session_jwt(sec, &tok).unwrap().iss, JWT_ISSUER);
    assert_eq!(codec.parse_session(&tok).unwrap().session_version, 2);

    let cipher = Cipher::new(sec).unwrap();
    let ct = cipher.encrypt_json(&json!({"k": [1, 2, 3]})).unwrap();
    assert_eq!(
        cipher.decrypt_json::<Value>(&ct).unwrap(),
        json!({"k": [1, 2, 3]})
    );
    assert!(HomeConfig::default().is_empty() && FooterConfig::default().is_empty());
    let hc = HomeConfig {
        hero_title: "hi".into(),
        ..Default::default()
    };
    assert!(!hc.is_empty());
}

/// CE-I4.1, CE-E1 & CE-F5 (live PG19): exercises real `QueueClient::enqueue`, `claim_next`,
/// `complete_with_token` (stale token fenced), `release_on_shutdown` (keeps `attempts >= 1` and
/// caps `max_attempts <= 32767`), and `recover_stale` dead-lettering exhausted jobs with secret
/// payload redaction. Skips cleanly when no `OMI_TEST_DATABASE_URL` env var is set.
#[tokio::test]
async fn live_pg19_ce_i4_1_claim_next_and_recover_stale_dead_letter() {
    if !has_test_db_env() {
        return;
    }
    with_isolated_test_db("core_cei41", |pool, _| async move {
        let qc = QueueClient::new(pool.clone()).with_timings(
            std::time::Duration::from_millis(0),
            std::time::Duration::from_secs(30),
        );

        for max_att in [1i16, 2, 3] {
            let secret = format!("top-secret-{max_att}");
            let opts = EnqueueOptions {
                max_attempts: max_att,
                ..Default::default()
            };
            let jid = qc
                .enqueue(
                    QUEUE_DEFAULT,
                    "ce_i4_1_probe",
                    &json!({ "api_key": secret, "case": max_att }),
                    Some(&opts),
                )
                .await
                .unwrap();

            let mut last_tok = String::new();
            for expected_att in 1..=max_att {
                let job = qc.claim_next(QUEUE_DEFAULT).await.unwrap().unwrap();
                assert_eq!((job.id, job.attempts, job.max_attempts), (jid, expected_att, max_att));
                if !last_tok.is_empty() {
                    assert!(!qc.complete_with_token(jid, &last_tok).await.unwrap());
                    assert!(!qc.renew_lease(jid, &last_tok).await.unwrap());
                }
                last_tok = job.claim_token;
                // Expire the lease and recover stale.
                pool.q_exec(
                    "UPDATE jobs SET lease_expires_at = now() - interval '5 seconds' WHERE id = $1",
                    &[&jid],
                )
                .await
                .unwrap();
                let _ = qc.recover_stale(std::time::Duration::from_secs(1)).await.unwrap();
            }

            // Once exhausted, claim_next must NOT return the job again; it must live in failed_jobs.
            assert!(qc.claim_next(QUEUE_DEFAULT).await.unwrap().is_none());
            let still_live: i64 = pool
                .q_val("SELECT COUNT(*) FROM jobs WHERE id = $1", &[&jid])
                .await
                .unwrap();
            assert_eq!(still_live, 0);
            let dead_payload: Value = pool
                .q_val(
                    "SELECT payload FROM failed_jobs WHERE job_type = 'ce_i4_1_probe' ORDER BY id DESC LIMIT 1",
                    &[],
                )
                .await
                .unwrap();
            assert!(!dead_payload.to_string().contains(&secret), "CE-F5 leaked secret");
        }

        // CE-E1 (#129): release_on_shutdown keeps attempts >= 1, bumps max_attempts when < 10,
        // and caps the bump at 10 (preserving values already >= 10 such as 32767).
        for (start_max, want_max) in [(3i16, 4i16), (10, 10), (i16::MAX, i16::MAX)] {
            let jid = qc
                .enqueue(
                    QUEUE_DEFAULT,
                    "ce_e1_cap",
                    &json!({ "k": start_max }),
                    Some(&EnqueueOptions {
                        max_attempts: start_max,
                        ..Default::default()
                    }),
                )
                .await
                .unwrap();
            let job = qc.claim_next(QUEUE_DEFAULT).await.unwrap().unwrap();
            pool.q_exec(
                "UPDATE jobs SET attempts = $2 WHERE id = $1",
                &[&jid, &start_max],
            )
            .await
            .unwrap();
            assert!(qc.release_on_shutdown(jid, &job.claim_token).await.unwrap());
            let row = pool
                .q_one(
                    "SELECT attempts, max_attempts FROM jobs WHERE id = $1",
                    &[&jid],
                )
                .await
                .unwrap();
            let (att, max_a): (i16, i16) = (row.get(0), row.get(1));
            assert_eq!((att, max_a), (start_max, want_max));
            pool.q_exec("DELETE FROM jobs WHERE id = $1", &[&jid])
                .await
                .unwrap();
        }

        // F-01 (#129): dead-lettering via recover_stale atomically marks non-completed
        // photo_exports_hot / admin_exports_hot / ai_tasks_hot rows 'failed' (never reverting completed).
        let ms = month_start_utc(Utc::now());
        for tbl in ["photo_exports_hot", "admin_exports_hot", "ai_tasks_hot"] {
            ensure_partition_for_month(&pool, tbl, ms).await.unwrap();
        }
        let u = uuid::Uuid::now_v7();
        let pe_id: uuid::Uuid = pool
            .q_val(
                "INSERT INTO photo_exports_hot (admin_user_id, target_user_id, status) \
                 VALUES ($1, $1, 'uploading') RETURNING id",
                &[&u],
            )
            .await
            .unwrap();
        let ae_id: uuid::Uuid = pool
            .q_val(
                "INSERT INTO admin_exports_hot (admin_user_id, resource_type, format, status, expires_at) \
                 VALUES ($1, 'users', 'csv', 'running', now() + interval '1d') RETURNING id",
                &[&u],
            )
            .await
            .unwrap();
        let ai_run: uuid::Uuid = pool
            .q_val(
                "INSERT INTO ai_tasks_hot (user_id, photo_id, driver_id, task_type, status) \
                 VALUES ($1, $1, $1, 'tags', 'running') RETURNING id",
                &[&u],
            )
            .await
            .unwrap();
        let ai_done: uuid::Uuid = pool
            .q_val(
                "INSERT INTO ai_tasks_hot (user_id, photo_id, driver_id, task_type, status) \
                 VALUES ($1, $1, $1, 'tags', 'completed') RETURNING id",
                &[&u],
            )
            .await
            .unwrap();
        let one = EnqueueOptions {
            max_attempts: 1,
            ..Default::default()
        };
        let mut f01_jobs = Vec::new();
        for (jt, payload) in [
            ("photo_export", json!({ "export_id": pe_id.to_string() })),
            ("admin_export", json!({ "export_id": ae_id.to_string() })),
            ("ai_task", json!({ "task_id": ai_run.to_string() })),
            ("ai_task", json!({ "task_id": ai_done.to_string() })),
        ] {
            f01_jobs.push(qc.enqueue(QUEUE_DEFAULT, jt, &payload, Some(&one)).await.unwrap());
        }
        for _ in 0..f01_jobs.len() {
            assert!(qc.claim_next(QUEUE_DEFAULT).await.unwrap().is_some());
        }
        pool.q_exec(
            "UPDATE jobs SET lease_expires_at = now() - interval '5 seconds' WHERE id = ANY($1)",
            &[&f01_jobs],
        )
        .await
        .unwrap();
        let _ = qc.recover_stale(std::time::Duration::from_secs(1)).await.unwrap();
        let pe_st: String = pool.q_val("SELECT status FROM photo_exports_hot WHERE id = $1", &[&pe_id]).await.unwrap();
        let ae_st: String = pool.q_val("SELECT status FROM admin_exports_hot WHERE id = $1", &[&ae_id]).await.unwrap();
        let air_st: String = pool.q_val("SELECT status FROM ai_tasks_hot WHERE id = $1", &[&ai_run]).await.unwrap();
        let aid_st: String = pool.q_val("SELECT status FROM ai_tasks_hot WHERE id = $1", &[&ai_done]).await.unwrap();
        assert_eq!((pe_st.as_str(), ae_st.as_str(), air_st.as_str(), aid_st.as_str()), ("failed", "failed", "failed", "completed"));
    })
    .await;
}
