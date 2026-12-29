//! Shrinking property & live PG19 regression tests for `omi-svc-media`
//! (B09, B12, B22, B31, CE-A2, CE-A3, CE-A4, CE-B1..B3, CE-B8..B9, CE-I2.1, CE-I2.3, CE-I4.2,
//! CE-I4.3, CE-S1, F-01, F-02, F-08, F-09, F1, F5, M02, S19).
//! `live_pg19_*` tests run when `OMI_TEST_DATABASE_URL` (or `OMI_TEST_DSN` / `TEST_DATABASE_URL`)
//! is set and skip cleanly in offline/DB-free targets.

use omi_core::config::SettingsStore;
use omi_core::crypto::{self, Cipher};
use omi_core::db::{
    DbExt, IsolatedTestDb, SeedParams, check_invariants, seed_initial_data, with_isolated_test_db,
};
use omi_core::model::{AI_TASK_STATUS_COMPLETED, VISIBILITY_PUBLIC};
use omi_core::policy::Evaluator as PolicyEvaluator;
use omi_core::worker::{QUEUE_MEDIA, QueueClient, Runner, default_queue_configs};
use omi_media::{CloudCache, MediaEngine, MediaEngineConfig, MediaProcessor};
use omi_svc_media::auth::normalize_target;
use omi_svc_media::common::{
    JOB_TYPE_AI_TASK, build_delivery_url, normalize_visibility, parse_bool_filter,
    password_hash_prefix, quarantine_key, sanitize_public_exif, sniff_image_bytes,
    strip_short_key_ext,
};
use omi_svc_media::photo_exporter::sanitize_csv_cell;
use omi_svc_media::{
    AITaskService, AuthService, DriverFactory, OrphanService, PhotoRehandleJobPayload,
    PhotoService, PrecheckRequest, RegisterRequest, StorageFactory, TokenService, UploadRequest,
    UploadService, fnv1a_64, parse_handle_driver_options,
};
use proptest::prelude::*;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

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

proptest! {
    #![proptest_config(prop_cfg(96))]

    /// B12 (S05): Public EXIF sanitizer strips GPS/serial/owner/artist/unknown keys across mixed case
    /// and nested payloads while preserving whitelisted camera optics fields.
    #[test]
    fn prop_sanitize_public_exif_strips_sensitive_mixed_case_and_unknown_keys(
        gps_lat in "[0-9.]{1,12}",
        serial in "[A-Z0-9]{4,16}",
        owner in "[a-zA-Z ]{3,20}",
        make in "[A-Za-z0-9]{2,16}",
        model in "[A-Za-z0-9 -]{2,16}",
        extra_key in "[a-z_]{4,12}",
    ) {
        let mut map = json!({
            "GPSLatitude": gps_lat,
            "gPsLoNgItUdE": "-122.4194",
            "BodySerialNumber": serial,
            "CameraOwnerName": owner,
            "Artist": "secret-artist",
            "nested_gps": { "lat": 37.7 },
            "Make": make,
            "Model": model,
        })
        .as_object()
        .unwrap()
        .clone();
        map.insert(format!("custom_{extra_key}"), Value::String("secret".into()));

        let cleaned = sanitize_public_exif(Some(Value::Object(map)));
        let obj = cleaned.as_object().unwrap();
        for k in obj.keys() {
            let low = k.to_ascii_lowercase();
            prop_assert!(
                !["gps", "serial", "owner", "artist", "nested", "custom_"]
                    .iter()
                    .any(|b| low.contains(b)),
                "sensitive/unknown key survived: {k}"
            );
        }
        prop_assert_eq!((&obj["Make"], &obj["Model"]), (&Value::String(make), &Value::String(model)));
    }

    /// B22 (S01): PAT ability isolation rejects cross-namespace, prefix-confusion, and empty-ability grants.
    #[test]
    fn prop_token_ability_isolation_and_prefix_confusion(
        ns1 in "[a-z]{3,8}",
        ns2 in "[a-z]{3,8}",
        act1 in "[a-z]{3,8}",
        act2 in "[a-z]{3,8}",
    ) {
        prop_assume!(ns1 != ns2 && act1 != act2 && ns1 != "admin" && ns2 != "admin");
        let (a11, a12, a21, a22) = (
            format!("{ns1}:{act1}"),
            format!("{ns1}:{act2}"),
            format!("{ns2}:{act1}"),
            format!("{ns2}:{act2}"),
        );
        let exact = vec![a11.clone()];
        prop_assert!(
            TokenService::has_ability(&exact, &a11)
                && !TokenService::has_ability(&exact, &a12)
                && !TokenService::has_ability(&exact, &a21)
        );
        // Prefix confusion: `{ns1}:*` must NOT grant `{ns1}s:{act1}`.
        let prefixed = vec![format!("{ns1}:*")];
        let confused = format!("{ns1}s:{act1}");
        prop_assert!(
            TokenService::has_ability(&prefixed, &a11)
                && TokenService::has_ability(&prefixed, &a12)
                && !TokenService::has_ability(&prefixed, &a21)
                && !TokenService::has_ability(&prefixed, &confused)
        );
        prop_assert!(TokenService::has_ability(&["*".into()], &a22));
        for admin_req in ["admin", "ADMIN", "admin:users", "Admin:users", "ADMIN:roles"] {
            prop_assert!(!TokenService::has_ability(&["*".into()], admin_req));
        }
        prop_assert!(!TokenService::has_ability(&[], &a11));
        prop_assert!(!TokenService::has_ability(&[":".into(), "".into()], &a11));
        prop_assert!(!TokenService::has_ability(&[], ""));
        prop_assert!(!TokenService::has_ability(&["*".into()], ""));
        prop_assert!(!TokenService::has_ability(&["*".into()], "   "));
    }

    /// B09 (S17): Photo exporter CSV formula neutralization blocks leading whitespace/controls/triggers.
    #[test]
    fn prop_photo_exporter_csv_formula_neutralization(
        sp in " {0,3}",
        tr in prop::sample::select(vec!['=', '+', '-', '@', '|', '\t', '\r', '\n']),
        rest in "[A-Za-z_/+=(][A-Za-z0-9_()\"/.,:]{0,20}",
        safe in "[A-Za-z][A-Za-z0-9_.-]{0,24}",
    ) {
        let bad = format!("{sp}{tr}{rest}");
        prop_assert_eq!(sanitize_csv_cell(&bad), format!("'{bad}"));
        prop_assert_eq!(sanitize_csv_cell(&safe), safe);
    }

    /// B31: `quarantine_key`, `strip_short_key_ext`, `normalize_visibility`, and `build_delivery_url` invariants.
    #[test]
    fn prop_quarantine_key_visibility_and_short_key_invariants(
        s1 in "[a-z0-9]{1,8}",
        s2 in "[a-z0-9]{1,8}",
        sk in "[a-zA-Z0-9]{4,12}",
        ext in prop::sample::select(vec!["png", "jpg", "webp", "avif"]),
        vis in "[a-zA-Z0-9_-]{0,16}",
        thumb in any::<bool>(),
    ) {
        let q1 = quarantine_key(&format!("{s1}/{s2}.{ext}"));
        prop_assert!(q1.starts_with("quarantine/") && q1 == quarantine_key(&q1));
        let sk_ext = format!("{sk}.{ext}");
        prop_assert_eq!(strip_short_key_ext(&sk_ext), sk.as_str());
        prop_assert_eq!(strip_short_key_ext(&sk), sk.as_str());
        let nv = normalize_visibility(&vis);
        prop_assert!(nv == "public" || nv == "private");
        let url = build_delivery_url("https://img.example.com", &sk, ext, thumb);
        let want_prefix = format!("https://img.example.com/i/{sk}.{ext}");
        prop_assert!(url.starts_with(&want_prefix));
        prop_assert_eq!(url.ends_with("?thumb=1"), thumb);
    }

    /// Magic-byte sniffer recognizes all 5 canonical formats regardless of payload tail and never panics on garbage.
    #[test]
    fn prop_sniff_image_bytes_magic_and_corrupt_never_panics(
        tail in prop::collection::vec(any::<u8>(), 0..64),
        garbage in prop::collection::vec(any::<u8>(), 0..64),
    ) {
        let _ = sniff_image_bytes(&garbage);
        let cases: &[(&[u8], (&str, &str))] = &[
            (b"\x89PNG\r\n\x1a\n", ("image/png", "png")),
            (b"\xff\xd8\xff\xe0", ("image/jpeg", "jpg")),
            (b"RIFF\0\0\0\0WEBP", ("image/webp", "webp")),
            (b"\0\0\0\x18ftypavif", ("image/avif", "avif")),
            (b"GIF89a", ("image/gif", "gif")),
        ];
        for &(hdr, want) in cases {
            let mut buf = hdr.to_vec();
            buf.extend_from_slice(&tail);
            prop_assert_eq!(sniff_image_bytes(&buf), Some(want));
        }
        let mut html = b"<html><body>".to_vec();
        html.extend_from_slice(&tail);
        prop_assert_eq!(sniff_image_bytes(&html), None);
    }

    /// Handle driver option parsing clamps quality to 1..=100, rejects negative/zero dimensions
    /// without underflow/panic, and preserves hash computation & EXIF stripping invariants.
    #[test]
    fn prop_parse_handle_driver_options_bounds_and_defaults(
        raw_quality in -100i64..=500i64,
        raw_w in -50i64..=4096i64,
        raw_h in -50i64..=4096i64,
        raw_thumb in -10i64..=1024i64,
        strip_exif in any::<bool>(),
        wm_type in prop::sample::select(vec!["none", "text", "image", "unknown"]),
        target_fmt in prop::sample::select(vec!["", "webp", "jpg", "png", "avif", "bogus"]),
    ) {
        let raw = json!({
            "quality": raw_quality,
            "max_width": raw_w,
            "max_height": raw_h,
            "thumbnail_max_dim": raw_thumb,
            "strip_exif": strip_exif,
            "watermark_type": wm_type,
            "watermark_text": "OMI",
            "target_format": target_fmt,
        })
        .as_object()
        .unwrap()
        .clone();
        let opts = parse_handle_driver_options(&raw);
        let q = opts.quality.unwrap().get();
        prop_assert!((1..=100).contains(&q));
        prop_assert_eq!(q, raw_quality.clamp(1, 100) as u8);
        prop_assert_eq!(opts.width.map(|v| v.get()), (raw_w > 0).then_some(raw_w as u32));
        prop_assert_eq!(opts.height.map(|v| v.get()), (raw_h > 0).then_some(raw_h as u32));
        prop_assert_eq!(opts.thumbnail_max_dim.map(|v| v.get()), (raw_thumb > 0).then_some(raw_thumb as u32));
        prop_assert_eq!(opts.strip_exif, strip_exif);
        prop_assert!(opts.compute_hashes);
    }

    /// Advisory lock hash stability: `fnv1a_64` produces deterministic advisory lock keys, and
    /// `PhotoRehandleJobPayload` preserves backwards-compatible `#[serde(default)]` deserialization
    /// when `batch_id` or `handle_driver_id` are omitted (e.g., CLI enqueue payloads).
    #[test]
    fn prop_fnv1a_determinism_and_rehandle_payload_defaults(
        a in "[a-z0-9:_-]{1,32}",
        b in "[a-z0-9:_-]{1,32}",
    ) {
        prop_assert_eq!(fnv1a_64(&a), fnv1a_64(&a));
        if a != b {
            prop_assert_ne!(fnv1a_64(&a), fnv1a_64(&b));
        }
        let minimal: PhotoRehandleJobPayload =
            serde_json::from_value(json!({ "photo_id": a })).unwrap();
        prop_assert_eq!(minimal.photo_id, a);
        prop_assert!(minimal.batch_id.is_empty() && minimal.handle_driver_id.is_empty());
    }

    /// M02 & S19: `parse_handle_driver_options` + `TransformOptions::requires_mandatory_transform`
    /// parity — precheck/upload treat a handle policy as mandatory iff `strip_exif`, a positive
    /// resize dimension, a valid target format, or an active watermark (positive opacity + non-blank
    /// text/image) is configured; `thumbnail_max_dim` and `quality` alone are NOT mandatory.
    #[test]
    fn prop_m02_s19_handle_driver_options_mandatory_transform_parity(
        raw_w in -10i64..=2048i64,
        raw_h in -10i64..=2048i64,
        raw_thumb in 0i64..=1024i64,
        raw_quality in 1i64..=100i64,
        strip_exif in any::<bool>(),
        wm_type in prop::sample::select(vec!["none", "text", "image", "unknown"]),
        wm_text in prop::sample::select(vec!["", "   ", "OMI"]),
        wm_b64 in prop::sample::select(vec!["", "  ", "AAAA"]),
        wm_opacity in prop::sample::select(vec![-0.5f64, 0.0, 0.25, 1.0]),
        target_fmt in prop::sample::select(vec!["", "webp", "jpg", "jpeg", "png", "avif", "bogus"]),
    ) {
        let raw = json!({
            "max_width": raw_w,
            "max_height": raw_h,
            "thumbnail_max_dim": raw_thumb,
            "quality": raw_quality,
            "strip_exif": strip_exif,
            "watermark_type": wm_type,
            "watermark_text": wm_text,
            "watermark_image_base64": wm_b64,
            "watermark_opacity": wm_opacity,
            "target_format": target_fmt,
        })
        .as_object()
        .unwrap()
        .clone();
        let opts = parse_handle_driver_options(&raw);
        let op_pos = (wm_opacity as f32).clamp(0.0, 1.0) > 0.0;
        let wm_active = match wm_type {
            "text" => op_pos && !wm_text.trim().is_empty(),
            "image" => op_pos && !wm_b64.trim().is_empty(),
            _ => false,
        };
        let valid_fmt = matches!(target_fmt, "webp" | "jpg" | "jpeg" | "png" | "avif");
        let expected = strip_exif || raw_w > 0 || raw_h > 0 || valid_fmt || wm_active;
        prop_assert_eq!(opts.requires_mandatory_transform(), expected);
    }

    /// CE-S1 & CE-A4: `password_hash_prefix` binds unlock checks deterministically to a 16-hex SHA-256
    /// prefix without echoing raw hashes (empty on `None`/`""`), `normalize_target` is idempotent and
    /// collapses casing/whitespace, and `parse_bool_filter` strictly parses `{true,1,false,0}`.
    #[test]
    fn prop_ce_s1_ce_a4_password_hash_prefix_and_normalize_target(
        h1 in "[A-Za-z0-9$/+=._-]{8,64}",
        h2 in "[A-Za-z0-9$/+=._-]{8,64}",
        user in "[a-zA-Z0-9._+-]{1,16}",
        dom in "[a-zA-Z0-9-]{2,12}",
        pad in "[ \t]{0,3}",
        raw_bool in "[a-zA-Z0-9 ]{0,10}",
    ) {
        prop_assert_eq!(password_hash_prefix(None), "");
        prop_assert_eq!(password_hash_prefix(Some("")), "");
        let p1 = password_hash_prefix(Some(&h1));
        prop_assert_eq!(p1.len(), 16);
        prop_assert!(p1.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')));
        prop_assert_eq!(p1.as_str(), password_hash_prefix(Some(&h1)));
        if h1 != h2 {
            prop_assert_ne!(p1, password_hash_prefix(Some(&h2)));
        }

        let email_mixed = format!("{pad}{user}@{dom}.COM{pad}");
        let email_lower = format!("{}@{}.com", user.to_lowercase(), dom.to_lowercase());
        let norm = normalize_target(&email_mixed);
        prop_assert_eq!(&norm, &email_lower);
        prop_assert_eq!(normalize_target(&norm), norm);

        let want_bool = match raw_bool.trim().to_ascii_lowercase().as_str() {
            "true" | "1" => Some(true),
            "false" | "0" => Some(false),
            _ => None,
        };
        prop_assert_eq!(parse_bool_filter(&raw_bool), want_bool);
    }

    /// F5, CE-A2, CE-A3 & F1 (shrinking `proptest!` model mirroring `specs/verify_code_dispatch.tla`,
    /// paired with `live_pg19_f5_ce_a2_*` below):
    /// - F5 `NeverMarkedSentWithoutAccept`: `dispatch_state == Sent` iff `provider_accepts >= 1`.
    /// - F5 `Uncertain` suppresses blind resend (terminal, secret wiped, never re-claimed).
    /// - CE-A2 `NoClobberActiveOrTerminal`: stalled worker write-back with mismatched fence leaves
    ///   row state, fence, secret, and `dispatched_at` untouched.
    /// - CE-A3 / F1 `SecretWipedOnTerminal`: terminal/consumed/expired rows hold no secret and reject
    ///   late `SET_SEC_Q` write-backs.
    #[test]
    fn prop_f5_ce_a2_ce_a3_verify_code_dispatch_state_machine(
        max_attempts in 1u8..=5u8,
        ops in prop::collection::vec((0u8..8u8, 0usize..3usize), 1..60),
    ) {
        #[derive(Clone, Copy, PartialEq, Eq, Debug)]
        enum DState { Pending, Claimed, Sent, Uncertain, Failed }
        #[derive(Clone, Copy, PartialEq, Eq, Debug)]
        enum WPhase { Idle, Claimed, Accepted, Retryable, Uncertain }

        let mut st = DState::Pending;
        let mut claim_fence = 0u64;
        let mut claim_expiry_set = false;
        let mut claim_expired = false;
        let mut secret = true;
        let mut consumed = false;
        let mut expired = false;
        let mut dispatched = false;
        let mut attempts = 0u8;
        let mut accepts = 0u32;
        let mut w_phase = [WPhase::Idle; 3];
        let mut w_fence = [0u64; 3];

        let wipe_if_inactive = |st: &mut DState, secret: &mut bool, exp_set: &mut bool, cexp: &mut bool| {
            *secret = false;
            *exp_set = false;
            *cexp = false;
            if matches!(*st, DState::Pending | DState::Claimed) {
                *st = DState::Failed;
            }
        };

        for (op, w) in ops {
            match op {
                // ClaimDispatch(w) (`CLAIM_VERIFY_Q`)
                0 if w_phase[w] == WPhase::Idle
                    && secret
                    && !consumed
                    && !expired
                    && attempts < max_attempts
                    && (st == DState::Pending || (st == DState::Claimed && claim_expired)) =>
                {
                    claim_fence += 1;
                    st = DState::Claimed;
                    claim_expiry_set = true;
                    claim_expired = false;
                    attempts += 1;
                    w_phase[w] = WPhase::Claimed;
                    w_fence[w] = claim_fence;
                }
                // CrashAfterClaimBeforeSend(w)
                1 if w_phase[w] == WPhase::Claimed => {
                    w_phase[w] = WPhase::Idle;
                    w_fence[w] = 0;
                }
                // ExpireClaim
                2 if st == DState::Claimed && !claim_expired => {
                    claim_expired = true;
                }
                // Provider outcome (Accepted / Retryable / UncertainTimeout)
                3 if w_phase[w] == WPhase::Claimed => {
                    accepts += 1;
                    w_phase[w] = WPhase::Accepted;
                }
                4 if w_phase[w] == WPhase::Claimed => {
                    w_phase[w] = WPhase::Retryable;
                }
                5 if w_phase[w] == WPhase::Claimed => {
                    w_phase[w] = WPhase::Uncertain;
                }
                // Fenced write-back (`set_verify_state`)
                6 if matches!(w_phase[w], WPhase::Accepted | WPhase::Retryable | WPhase::Uncertain) => {
                    let before = (st, claim_fence, claim_expiry_set, secret, dispatched);
                    let fence_ok = st == DState::Claimed && claim_expiry_set && w_fence[w] == claim_fence;
                    if fence_ok {
                        match w_phase[w] {
                            WPhase::Accepted => {
                                st = DState::Sent;
                                secret = false;
                                dispatched = true;
                            }
                            WPhase::Uncertain => {
                                st = DState::Uncertain;
                                secret = false;
                                dispatched = true;
                            }
                            WPhase::Retryable => {
                                if attempts >= max_attempts {
                                    st = DState::Failed;
                                    secret = false;
                                } else {
                                    st = DState::Pending;
                                }
                            }
                            _ => {}
                        }
                        claim_expiry_set = false;
                        claim_expired = false;
                    } else {
                        prop_assert_eq!((st, claim_fence, claim_expiry_set, secret, dispatched), before);
                    }
                    w_phase[w] = WPhase::Idle;
                    w_fence[w] = 0;
                }
                // Consume / ExpireRow / late SET_SEC_Q (`CE-A3`)
                _ => match w {
                    0 => {
                        consumed = true;
                        wipe_if_inactive(&mut st, &mut secret, &mut claim_expiry_set, &mut claim_expired);
                    }
                    1 => {
                        expired = true;
                        wipe_if_inactive(&mut st, &mut secret, &mut claim_expiry_set, &mut claim_expired);
                    }
                    _ => {
                        // `SET_SEC_Q` guard: only allowed when pending, unconsumed, unexpired, undispatched.
                        if st == DState::Pending && !consumed && !expired && !dispatched {
                            secret = true;
                        }
                    }
                },
            }

            if st == DState::Sent {
                prop_assert!(accepts >= 1, "F5: marked sent without provider accept");
            }
            if st == DState::Uncertain {
                prop_assert!(!secret && dispatched && !claim_expiry_set, "F5: uncertain must wipe secret & clear claim");
            }
            prop_assert_eq!(st == DState::Claimed, claim_expiry_set, "0015 chk_verify_codes_claimed_expiry");
            if consumed || expired || matches!(st, DState::Sent | DState::Uncertain | DState::Failed) {
                prop_assert!(!secret, "CE-A3/F1: secret present on terminal/consumed row ({st:?})");
            }
            prop_assert!(attempts <= max_attempts);
        }
    }

    /// CE-I2.3, CE-I2.1, CE-B1..B3, CE-B8..B9 & F-02 (shrinking `proptest!` state machine mirroring
    /// `specs/quota_blob_lifecycle.tla`, complementing the fixed-seed 30-step LCG in `service_suite.rs`
    /// and paired with `live_pg19_ce_i2_3_*` below).
    #[test]
    fn prop_ce_i2_3_blob_refcount_quota_and_moderation_state_machine(
        sizes in prop::collection::vec(100i64..=10_000i64, 4..=4),
        ops in prop::collection::vec((0u8..10u8, 0usize..3usize, 0usize..4usize, 0usize..12usize), 1..64),
    ) {
        #[derive(Clone, Copy, PartialEq, Eq, Debug)]
        enum BStatus { Active, Quarantined, Orphan, Reclaimed }
        #[derive(Clone, Copy, PartialEq, Eq, Debug)]
        enum Scan { Approved, Pending, Blocked }
        struct Blob { hash: usize, size: i64, refs: i64, status: BStatus, orphan_age: u8 }
        struct Route { user: usize, blob: usize, deleted: bool, scan: Scan, pending_viol: bool }

        let mut used = [0i64; 3];
        let mut frozen = [false; 3];
        let mut blobs: Vec<Blob> = Vec::new();
        let mut routes: Vec<Route> = Vec::new();

        let recompute_orphan = |b: &mut Blob| {
            if b.refs == 0 && b.status != BStatus::Reclaimed {
                b.status = BStatus::Orphan;
                b.orphan_age = 0;
            }
        };

        for (op, u, h, r_idx) in ops {
            match op {
                // Upload (fresh blob; op 0 = Approved, op 1 = Pending to exercise CE-B8b dedup skip)
                0 | 1 if !frozen[u] && routes.len() < 12 => {
                    let bid = blobs.len();
                    let scan = if op == 0 { Scan::Approved } else { Scan::Pending };
                    blobs.push(Blob { hash: h, size: sizes[h], refs: 1, status: BStatus::Active, orphan_age: 0 });
                    routes.push(Route { user: u, blob: bid, deleted: false, scan, pending_viol: false });
                    used[u] += sizes[h];
                }
                // DedupAttach (CE-B8b: only active blobs with no pending/blocked non-deleted route)
                2 if !frozen[u] && routes.len() < 12 => {
                    let cand = (0..blobs.len()).find(|&bid| {
                        blobs[bid].hash == h
                            && blobs[bid].status == BStatus::Active
                            && routes.iter().any(|r| !r.deleted && r.blob == bid && r.user == u)
                            && !routes.iter().any(|r| !r.deleted && r.blob == bid && r.scan != Scan::Approved)
                    });
                    if let Some(bid) = cand {
                        blobs[bid].refs += 1;
                        used[u] += blobs[bid].size;
                        routes.push(Route { user: u, blob: bid, deleted: false, scan: Scan::Approved, pending_viol: false });
                    }
                }
                // SoftDelete (permanent; CE-B1)
                3 if !routes.is_empty() => {
                    let ri = r_idx % routes.len();
                    let r = &mut routes[ri];
                    if !r.deleted {
                        r.deleted = true;
                        let b = &mut blobs[r.blob];
                        b.refs -= 1;
                        used[r.user] -= b.size;
                        recompute_orphan(b);
                    }
                }
                // Quarantine via locked route's CURRENT blob_id (F-02, CE-B9)
                4 if !routes.is_empty() => {
                    let ri = r_idx % routes.len();
                    let bid = routes[ri].blob;
                    if !routes[ri].deleted && blobs[bid].status == BStatus::Active {
                        routes[ri].scan = Scan::Blocked;
                        routes[ri].pending_viol = true; // at most one pending violation per photo
                        blobs[bid].status = BStatus::Quarantined;
                    }
                }
                // Restore violation (CE-B1 / CE-I2.1: must NOT resurrect deleted route's orphan blob)
                5 if !routes.is_empty() => {
                    let ri = r_idx % routes.len();
                    let bid = routes[ri].blob;
                    if routes[ri].pending_viol {
                        routes[ri].pending_viol = false;
                        if !routes[ri].deleted && blobs[bid].status == BStatus::Quarantined {
                            routes[ri].scan = Scan::Approved;
                            let any_blocked = routes.iter().any(|r| !r.deleted && r.blob == bid && r.scan == Scan::Blocked);
                            if !any_blocked {
                                blobs[bid].status = BStatus::Active;
                            }
                        }
                    }
                }
                // Rehandle (CE-B3: rejects blocked/quarantined routes & frozen users)
                6 if !routes.is_empty() => {
                    let ri = r_idx % routes.len();
                    let (ru, old_bid, del, sc) = (routes[ri].user, routes[ri].blob, routes[ri].deleted, routes[ri].scan);
                    if !del && !frozen[ru] && sc == Scan::Approved && blobs[old_bid].status == BStatus::Active {
                        let new_size = sizes[(h + 1) % 4];
                        let new_bid = blobs.len();
                        blobs.push(Blob { hash: (h + 1) % 4, size: new_size, refs: 1, status: BStatus::Active, orphan_age: 0 });
                        let old_size = blobs[old_bid].size;
                        blobs[old_bid].refs -= 1;
                        recompute_orphan(&mut blobs[old_bid]);
                        routes[ri].blob = new_bid;
                        used[ru] = used[ru] - old_size + new_size;
                    }
                }
                // FreezeUser (CE-B8a)
                7 => {
                    frozen[u] = true;
                }
                // TickGrace (0010 orphaned_at grace window)
                8 => {
                    for b in &mut blobs {
                        if b.status == BStatus::Orphan {
                            b.orphan_age = b.orphan_age.saturating_add(1);
                        }
                    }
                }
                // SweepOrphan
                _ => {
                    for b in &mut blobs {
                        if b.status == BStatus::Orphan && b.orphan_age >= 2 {
                            b.status = BStatus::Reclaimed;
                        }
                    }
                }
            }

            // Verify invariants after every step.
            let mut ref_counts: BTreeMap<usize, i64> = BTreeMap::new();
            let mut user_sums = [0i64; 3];
            for r in &routes {
                if !r.deleted {
                    let b = &blobs[r.blob];
                    prop_assert_ne!(b.status, BStatus::Reclaimed, "CE-I2.1 use-after-free");
                    prop_assert_ne!(b.status, BStatus::Orphan, "CE-I2.3 live route on orphan blob");
                    *ref_counts.entry(r.blob).or_default() += 1;
                    user_sums[r.user] += b.size;
                }
            }
            for (bid, b) in blobs.iter().enumerate() {
                let live = ref_counts.get(&bid).copied().unwrap_or(0);
                prop_assert_eq!(b.refs, live, "CE-I2.3 refcount parity on blob {}", bid);
                if b.status == BStatus::Reclaimed {
                    prop_assert!(live == 0 && b.orphan_age >= 2, "0010 premature reclaim");
                } else {
                    prop_assert_eq!(live == 0, b.status == BStatus::Orphan, "CE-I2.3 status parity");
                }
            }
            prop_assert_eq!(used, user_sums, "CE-I2.3 quota ledger drift");
        }
    }

    /// CE-I4.2, CE-I4.3 & F-01 (shrinking `proptest!` model mirroring `ai_task.rs:243-282` and
    /// `worker_lease_fencing.tla`, paired with `live_pg19_ce_i4_2_*` below):
    /// `process_task` (`reenter = false`) claims `pending | failed`; worker handler (`reenter = true`)
    /// claims `pending | failed | running` when advisory lock is free; `completed` is strictly absorbing.
    #[test]
    fn prop_ce_i4_2_ce_i4_3_ai_task_reentry_state_machine(
        ops in prop::collection::vec((0u8..5u8, any::<bool>()), 1..48),
    ) {
        #[derive(Clone, Copy, PartialEq, Eq, Debug)]
        enum TState { Pending, Running, Failed, Completed }

        let mut st = TState::Pending;
        let mut lock_held = false;
        let mut completed_ever = false;
        for (op, reenter) in ops {
            match op {
                // Claim (`process_locked`)
                0 => {
                    if !reenter {
                        if matches!(st, TState::Pending | TState::Failed) {
                            st = TState::Running;
                        }
                    } else if !lock_held && matches!(st, TState::Pending | TState::Failed | TState::Running) {
                        lock_held = true;
                        st = TState::Running;
                    }
                }
                // Complete (`AI_DONE_Q`: WHERE status <> 'completed')
                1 if st != TState::Completed && st == TState::Running => {
                    st = TState::Completed;
                    lock_held = false;
                    completed_ever = true;
                }
                // Fail (`AI_FAIL_Q`: WHERE status <> 'completed')
                2 if st != TState::Completed && st == TState::Running => {
                    st = TState::Failed;
                    lock_held = false;
                }
                // Worker crash drops session advisory lock while leaving row `Running`
                3 => {
                    lock_held = false;
                }
                // Dead-letter (`F-01`)
                _ if st != TState::Completed => {
                    st = TState::Failed;
                    lock_held = false;
                }
                _ => {}
            }
            if completed_ever {
                prop_assert_eq!(st, TState::Completed, "CE-I4.3 completed AI task reverted");
            }
        }
    }

    /// F-08 & F-09 (fail-closed contract model; live service fixes land in Wave 2.1 #114):
    /// - F-08: dirty `jti_dirty_gen > jti_synced_gen` + DB sync failure MUST fail closed (never `Ok(false)`).
    /// - F-09: DB/decrypt failure in `load_process_cfg` MUST fail closed (never cache default `require_hmac = false`).
    #[test]
    fn prop_f08_f09_fail_closed_auth_jti_and_process_cfg_model(
        dirty_gen in 0u64..16u64,
        synced_gen in 0u64..16u64,
        in_local_revoked in any::<bool>(),
        db_sync_ok in any::<bool>(),
        db_has_jti in any::<bool>(),
        cached_hmac in prop::option::of(any::<bool>()),
        db_load_ok in any::<bool>(),
        decrypt_ok in any::<bool>(),
        db_hmac in any::<bool>(),
    ) {
        let mut local_revoked = BTreeSet::new();
        if in_local_revoked {
            local_revoked.insert("jti-1");
        }
        let jti_res: Result<bool, ()> = if local_revoked.contains("jti-1") {
            Ok(true)
        } else if dirty_gen > synced_gen {
            if db_sync_ok {
                Ok(db_has_jti)
            } else {
                Err(()) // fail closed!
            }
        } else {
            Ok(false)
        };
        if !in_local_revoked && dirty_gen > synced_gen && !db_sync_ok {
            prop_assert!(jti_res.is_err(), "F-08 failed open on JTI sync error");
        }

        let mut cache = cached_hmac;
        let cfg_res: Result<bool, ()> = if let Some(v) = cache {
            Ok(v)
        } else if db_load_ok && decrypt_ok {
            cache = Some(db_hmac);
            Ok(db_hmac)
        } else {
            Err(()) // fail closed; do NOT cache default false!
        };
        if cached_hmac.is_none() && (!db_load_ok || !decrypt_ok) {
            prop_assert!(cfg_res.is_err() && cache.is_none(), "F-09 cached insecure default on error");
        }
    }
}

/// F5, CE-A2, CE-A3 & AUTH-01 (live PG19, `TLA-ONLY` gap):
/// 1. Exercises real `AuthService::send_verify_code_verified` -> `dispatch_channel` -> `classify_err`
///    -> `set_verify_state` against `0015` PG19 and a local mock Postmark `TcpListener`:
///    - No driver configured -> `503 MAIL_NOT_CONFIGURED` (`AUTH-01`).
///    - HTTP `504` / `408` -> `dispatch_state = 'uncertain'` (never `'sent'`), secret wiped, no retry job (`F5`).
///    - HTTP `400` -> `dispatch_state = 'failed'`, secret wiped, no retry job.
///    - HTTP `200` -> `dispatch_state = 'sent'`, secret wiped, `dispatched_at` set.
/// 2. Verifies `0015` `verify_codes` `CHECK`s (`claimed` requires expiry, consumed wipes secret).
/// 3. Verifies `CLAIM_VERIFY_Q` monotonic lease fencing (`fence2 > fence1`), stalled worker CAS
///    write-back rejection (0 rows affected for `pending`/`sent`/`uncertain`/`failed`), `uncertain`
///    terminal handling (never re-claimed), and `SET_SEC_Q` refusing terminal/consumed rows (`CE-A3`).
/// Skips cleanly when `OMI_TEST_DATABASE_URL` (or `OMI_TEST_DSN` / `TEST_DATABASE_URL`) is unset.
#[tokio::test]
async fn live_pg19_f5_ce_a2_verify_code_dispatch_cas_fence_and_uncertain() {
    if !has_test_db_env() {
        return;
    }
    const CLAIM_VERIFY_Q: &str = "UPDATE verify_codes SET dispatch_state = 'claimed', \
        dispatch_claim_expires_at = GREATEST(clock_timestamp() + ($2::bigint * interval '1 second'), COALESCE(dispatch_claim_expires_at + interval '1 microsecond', clock_timestamp())) + (floor(random() * 999999)::bigint * interval '1 microsecond') \
        WHERE id = $1 AND consumed_at IS NULL AND expires_at > now() AND dispatch_secret_enc IS NOT NULL \
        AND (dispatch_state = 'pending' OR (dispatch_state = 'claimed' AND dispatch_claim_expires_at IS NOT NULL AND dispatch_claim_expires_at <= clock_timestamp())) \
        RETURNING dispatch_claim_expires_at";
    const SET_SEC_Q: &str = "UPDATE verify_codes SET dispatch_secret_enc = $2, dispatch_state = 'pending' \
        WHERE id = $1 AND consumed_at IS NULL AND expires_at > now() AND dispatch_state = 'pending' AND dispatched_at IS NULL";

    with_isolated_test_db("svcm_f5a2", |pool, _| async move {
        let hash = crypto::sha256_hex(b"123456");
        let secret = b"\xde\xad\xbe\xef".to_vec();

        // 0015 CHECK: claimed without expiry is rejected.
        assert!(
            pool.q_exec(
                "INSERT INTO verify_codes (target, event, code_hash, expires_at, dispatch_state) \
                 VALUES ('bad@example.com', 'login', $1, now() + interval '10m', 'claimed')",
                &[&hash],
            )
            .await
            .is_err()
        );
        // 0015 CHECK: consumed row with non-null secret is rejected.
        assert!(
            pool.q_exec(
                "INSERT INTO verify_codes (target, event, code_hash, expires_at, consumed_at, dispatch_state, dispatch_secret_enc) \
                 VALUES ('bad2@example.com', 'login', $1, now() + interval '10m', now(), 'failed', $2)",
                &[&hash, &secret],
            )
            .await
            .is_err()
        );

        let vid: Uuid = pool
            .q_val(
                "INSERT INTO verify_codes (target, event, code_hash, expires_at, dispatch_state, dispatch_secret_enc) \
                 VALUES ('race@example.com', 'login', $1, now() + interval '10m', 'pending', $2) RETURNING id",
                &[&hash, &secret],
            )
            .await
            .unwrap();

        // Worker 1 claims -> gets fence1 (360s matching auth.rs:339).
        let fence1: chrono::DateTime<chrono::Utc> =
            pool.q_val(CLAIM_VERIFY_Q, &[&vid, &360i64]).await.unwrap();
        // While fence1 is unexpired, Worker 2 cannot claim.
        assert!(pool.q_opt(CLAIM_VERIFY_Q, &[&vid, &360i64]).await.unwrap().is_none());

        // Expire Worker 1's lease; Worker 2 claims -> gets strictly newer fence2 > fence1.
        pool.q_exec(
            "UPDATE verify_codes SET dispatch_claim_expires_at = clock_timestamp() - interval '2 seconds' WHERE id = $1",
            &[&vid],
        )
        .await
        .unwrap();
        // Synthetic backdate skips the 360s TTL; +2s avoids colliding with fence1's [0,1s) jitter.
        let fence2: chrono::DateTime<chrono::Utc> =
            pool.q_val(CLAIM_VERIFY_Q, &[&vid, &362i64]).await.unwrap();
        assert!(fence2 > fence1, "CE-A2 fence must advance monotonically");

        // CE-A2: Worker 1's stale write-back (with expired fence1) affects 0 rows for ALL 4 states.
        for target_st in ["pending", "sent", "uncertain", "failed"] {
            let n = pool
                .q_exec(
                    "UPDATE verify_codes SET dispatch_state = $2, dispatch_claim_expires_at = NULL, dispatch_secret_enc = NULL \
                     WHERE id = $1 AND dispatch_state = 'claimed' AND dispatch_claim_expires_at = $3",
                    &[&vid, &target_st, &fence1],
                )
                .await
                .unwrap();
            assert_eq!(n, 0, "CE-A2 stale worker clobbered row to {target_st}");
        }
        let (cur_st, cur_fence, has_sec): (String, Option<chrono::DateTime<chrono::Utc>>, bool) = {
            let r = pool
                .q_one(
                    "SELECT dispatch_state, dispatch_claim_expires_at, dispatch_secret_enc IS NOT NULL FROM verify_codes WHERE id = $1",
                    &[&vid],
                )
                .await
                .unwrap();
            (r.get(0), r.get(1), r.get(2))
        };
        assert_eq!((cur_st.as_str(), cur_fence, has_sec), ("claimed", Some(fence2), true));

        // F5: Worker 2 times out -> marks `uncertain` with fence2, wipes secret, sets dispatched_at.
        let n = pool
            .q_exec(
                "UPDATE verify_codes SET dispatch_state = 'uncertain', dispatch_claim_expires_at = NULL, \
                 dispatch_secret_enc = NULL, dispatched_at = COALESCE(dispatched_at, now()) \
                 WHERE id = $1 AND dispatch_state = 'claimed' AND dispatch_claim_expires_at = $2",
                &[&vid, &fence2],
            )
            .await
            .unwrap();
        assert_eq!(n, 1);

        // Once `uncertain`, row is NOT `sent`, secret is wiped, re-claim returns None, SET_SEC_Q affects 0 rows.
        assert!(pool.q_opt(CLAIM_VERIFY_Q, &[&vid, &60i64]).await.unwrap().is_none());
        assert_eq!(pool.q_exec(SET_SEC_Q, &[&vid, &secret]).await.unwrap(), 0);
        let r = pool
            .q_one(
                "SELECT dispatch_state, dispatch_secret_enc IS NULL, dispatched_at IS NOT NULL, dispatch_claim_expires_at IS NULL FROM verify_codes WHERE id = $1",
                &[&vid],
            )
            .await
            .unwrap();
        let (st, wiped, disp, cleared): (String, bool, bool, bool) =
            (r.get(0), r.get(1), r.get(2), r.get(3));
        assert_eq!((st.as_str(), wiped, disp, cleared), ("uncertain", true, true, true));

        // End-to-end AuthService::send_verify_code_verified against real Postmark HTTP driver mock.
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let cipher = Cipher::from_hex(&crypto::generate_key_hex().unwrap()).unwrap();
        let settings = Arc::new(SettingsStore::new(Some(pool.clone())));
        let df = Arc::new(DriverFactory::new(pool.clone(), cipher.clone()));
        df.bind_settings(&settings);
        let qc = Arc::new(QueueClient::new(pool.clone()));
        let auth = AuthService::with_driver_factory(
            pool.clone(),
            Some(Arc::clone(&settings)),
            Some(Arc::clone(&df)),
            Some(Arc::clone(&qc)),
        );

        // AUTH-01: unconfigured mail driver returns 503 MAIL_NOT_CONFIGURED.
        let err_nc = auth
            .send_verify_code_verified("mail", "nodrv@example.com", "login")
            .await
            .unwrap_err();
        assert_eq!((err_nc.status, err_nc.code.as_str()), (503, "MAIL_NOT_CONFIGURED"));

        let next_status = Arc::new(std::sync::Mutex::new("504 Gateway Timeout"));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let srv_status = Arc::clone(&next_status);
        let srv = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let status_line = *srv_status.lock().unwrap();
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    let _n = sock.read(&mut buf).await.unwrap_or(0);
                    let body = if status_line.starts_with("200") {
                        r#"{"MessageID":"m1"}"#
                    } else {
                        r#"{"ErrorCode":1,"Message":"err"}"#
                    };
                    let resp = format!(
                        "HTTP/1.1 {status_line}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    sock.write_all(resp.as_bytes()).await.ok();
                });
            }
        });

        let enc_opts = cipher
            .encrypt_json(&json!({
                "endpoint": format!("http://{addr}/email"),
                "server_token": "tok_pm",
                "from_address": "noreply@example.com",
            }))
            .unwrap();
        pool.q_exec(
            "INSERT INTO drivers (category, name, provider, options_encrypted, is_enabled, is_default) \
             VALUES ('mail', 'Mock PM', 'postmark', $1, true, true)",
            &[&enc_opts],
        )
        .await
        .unwrap();
        df.invalidate_all();

        for (status_line, email, want_state, want_disp, want_err) in [
            ("504 Gateway Timeout", "f5-504@example.com", "uncertain", true, None),
            ("408 Request Timeout", "f5-408@example.com", "uncertain", true, None),
            ("400 Bad Request", "f5-400@example.com", "failed", false, Some((502u16, "VERIFY_DISPATCH_FAILED"))),
            ("200 OK", "f5-200@example.com", "sent", true, None),
        ] {
            *next_status.lock().unwrap() = status_line;
            let res = auth.send_verify_code_verified("mail", email, "login").await;
            match want_err {
                None => assert!(res.is_ok(), "unexpected err for HTTP {status_line}: {res:?}"),
                Some((st_code, err_code)) => {
                    let err = res.unwrap_err();
                    assert_eq!((err.status, err.code.as_str()), (st_code, err_code), "HTTP {status_line}");
                }
            }
            let row = pool
                .q_one(
                    "SELECT dispatch_state, dispatch_secret_enc IS NULL, dispatched_at IS NOT NULL, dispatch_claim_expires_at IS NULL \
                     FROM verify_codes WHERE target = $1 ORDER BY created_at DESC LIMIT 1",
                    &[&email],
                )
                .await
                .unwrap();
            let (ds, sw, da, cc): (String, bool, bool, bool) =
                (row.get(0), row.get(1), row.get(2), row.get(3));
            assert_eq!(
                (ds.as_str(), sw, da, cc),
                (want_state, true, want_disp, true),
                "F5 mismatch for HTTP {status_line}"
            );
        }
        let queued: i64 = pool
            .q_val("SELECT COUNT(*) FROM jobs WHERE job_type = 'send_verify_mail'", &[])
            .await
            .unwrap();
        assert_eq!(queued, 0, "F5/AUTH-01 terminal/uncertain outcomes must not enqueue retries");
        srv.abort();
    })
    .await;
}

/// CE-I4.2 & CE-I4.3 (live PG19, `INDIRECT-ONLY` gap): verifies real `AITaskService::process_task`
/// re-enters a `'failed'` row and leaves `'completed'` strictly untouched, while the worker handler
/// (`reenter = true`) re-claims a crashed `'running'` row. Skips cleanly when DB env is unset.
#[tokio::test]
async fn live_pg19_ce_i4_2_ce_i4_3_ai_task_failed_reentry_and_completed_guard() {
    if !has_test_db_env() {
        return;
    }
    with_isolated_test_db("svcm_i42", |pool, _| async move {
        let cipher = Cipher::from_hex(&crypto::generate_key_hex().unwrap()).unwrap();
        let tmp = tempfile::tempdir().unwrap();
        seed_initial_data(
            &pool,
            &cipher,
            SeedParams {
                data_dir: tmp.path().to_string_lossy().into_owned(),
                admin_username: "admin".into(),
                admin_email: "admin@example.com".into(),
                admin_password: "AdminPassword!123".into(),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        let admin_id: Uuid = pool
            .q_val("SELECT id FROM users WHERE username = 'admin'", &[])
            .await
            .unwrap();
        let dummy_photo = Uuid::now_v7();
        let dummy_drv = Uuid::now_v7();

        let insert_task = |status: &'static str, err_msg: &'static str, result: Value| {
            let pool = pool.clone();
            async move {
                pool.q_val::<Uuid>(
                    "INSERT INTO ai_tasks_hot (user_id, photo_id, driver_id, task_type, status, error_msg, result) \
                     VALUES ($1, $2, $3, 'tags', $4, $5, $6) RETURNING id",
                    &[&admin_id, &dummy_photo, &dummy_drv, &status, &err_msg, &result],
                )
                .await
                .unwrap()
            }
        };

        let failed_id = insert_task("failed", "prior_transient_error", json!({})).await;
        let done_id = insert_task("completed", "", json!({ "tags": ["keep"] })).await;
        let stuck_id = insert_task("running", "prior_crash_marker", json!({})).await;

        let sf = Arc::new(StorageFactory::new(pool.clone(), cipher.clone()));
        let df = Arc::new(DriverFactory::new(pool.clone(), cipher.clone()));
        let qc = Arc::new(QueueClient::new(pool.clone()));
        let ai = Arc::new(
            AITaskService::new(
                pool.clone(),
                None,
                cipher,
                sf,
                None,
                None,
                Some(Arc::clone(&qc)),
                "https://img.example.com",
            )
            .with_driver_factory(df),
        );

        // CE-I4.2: `process_task` re-enters `failed` row (claims it & replaces prior error_msg).
        let _ = ai.process_task(&failed_id.to_string(), "").await.unwrap_err();
        let new_err: String = pool
            .q_val("SELECT error_msg FROM ai_tasks_hot WHERE id = $1", &[&failed_id])
            .await
            .unwrap();
        assert_ne!(new_err, "prior_transient_error");
        assert!(!new_err.is_empty());

        // CE-I4.3: `process_task` never reverts `completed` row.
        let done = ai.process_task(&done_id.to_string(), "").await.unwrap();
        assert_eq!(done.status, AI_TASK_STATUS_COMPLETED);
        assert_eq!(done.result, json!({ "tags": ["keep"] }));

        // Non-reenter `process_task` returns `running` row untouched; worker handler re-claims it.
        let untouched = ai.process_task(&stuck_id.to_string(), "").await.unwrap();
        assert_eq!(untouched.error_msg, "prior_crash_marker");

        let runner = Arc::new(Runner::new(Arc::clone(&qc), default_queue_configs()));
        ai.register_worker_handler(&runner);
        qc.enqueue(
            QUEUE_MEDIA,
            JOB_TYPE_AI_TASK,
            &json!({ "task_id": stuck_id.to_string(), "prompt": "" }),
            None,
        )
        .await
        .unwrap();
        let cancel = CancellationToken::new();
        let r_task = tokio::spawn({
            let r = Arc::clone(&runner);
            let c = cancel.clone();
            async move { r.run(c).await }
        });
        let mut reclaimed = false;
        for _ in 0..60 {
            let (st, em): (String, String) = {
                let row = pool
                    .q_one(
                        "SELECT status, error_msg FROM ai_tasks_hot WHERE id = $1",
                        &[&stuck_id],
                    )
                    .await
                    .unwrap();
                (row.get(0), row.get(1))
            };
            if st == "failed" && em != "prior_crash_marker" {
                reclaimed = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        cancel.cancel();
        r_task.await.ok();
        assert!(reclaimed, "CE-I4.2/CE-E1 worker handler did not reclaim running AI task");
    })
    .await;
}

/// CE-I2.3 (live PG19, shrinking `proptest::test_runner::TestRunner`): complements the pure model
/// above and replaces the fixed-seed 30-step LCG with shrinking randomized sequences against real
/// `UploadService`, `PhotoService`, `OrphanService`, and `check_invariants`. Capped at `<= 8` live
/// DB cases (default `4`) to stay fast; skips cleanly when `OMI_TEST_DATABASE_URL` is unset.
#[test]
fn live_pg19_ce_i2_3_blob_refcount_quota_shrinking_proptest() {
    use proptest::test_runner::{Config, TestRunner};
    if !has_test_db_env() {
        return;
    }
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let db = rt.block_on(IsolatedTestDb::create("svcm_i23")).unwrap();
    let pool = db.pool.clone();
    let cipher = Cipher::from_hex(&crypto::generate_key_hex().unwrap()).unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let data_dir = tmp.path().to_string_lossy().into_owned();

    let (up, ps, orph, users) = rt.block_on(async {
        seed_initial_data(
            &pool,
            &cipher,
            SeedParams {
                data_dir: data_dir.clone(),
                admin_username: "admin".into(),
                admin_email: "admin@example.com".into(),
                admin_password: "AdminPassword!123".into(),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        let settings = Arc::new(SettingsStore::new(Some(pool.clone())));
        settings
            .set("auth", "captcha_enabled", &false, false)
            .await
            .unwrap();
        let sf = Arc::new(StorageFactory::new(pool.clone(), cipher.clone()));
        let eval = PolicyEvaluator::new(pool.clone());
        let mp: Arc<dyn MediaProcessor> = Arc::new(MediaEngine::new(MediaEngineConfig {
            allowed_dirs: vec![tmp.path().to_path_buf()],
            ..Default::default()
        }));
        let cc = Arc::new(CloudCache::new(tmp.path().join("cc")));
        let auth = AuthService::new(pool.clone(), Some(Arc::clone(&settings)), None, None);
        let mut uids = Vec::new();
        for i in 0..2 {
            let u = auth
                .register(RegisterRequest {
                    username: format!("i23u{i}"),
                    email: format!("i23u{i}@example.com"),
                    password: "Password!123".into(),
                    ..Default::default()
                })
                .await
                .unwrap();
            uids.push(u.id);
        }
        let up = UploadService::new(
            pool.clone(),
            Some(Arc::clone(&settings)),
            eval,
            Arc::clone(&sf),
            Some(mp),
            &data_dir,
            "https://img.example.com",
        );
        let ps = PhotoService::new(
            pool.clone(),
            Some(settings),
            Some(Arc::clone(&sf)),
            Some(cc),
            None,
            None,
            "https://img.example.com",
        );
        let orph = OrphanService::new(pool.clone(), Some(sf), None);
        (up, ps, orph, uids)
    });

    let make_png = |r: u8, g: u8, b: u8| {
        let mut buf = Vec::new();
        let img = image::RgbaImage::from_pixel(4, 4, image::Rgba([r, g, b, 255]));
        img.write_to(&mut std::io::Cursor::new(&mut buf), image::ImageFormat::Png)
            .unwrap();
        buf
    };
    let corpus = [make_png(10, 20, 30), make_png(200, 100, 50)];
    let cases = prop_cfg(4).cases.min(8);
    let mut runner = TestRunner::new(Config {
        cases,
        failure_persistence: None,
        ..Config::default()
    });
    let seq = std::sync::atomic::AtomicU64::new(0);
    let strat = prop::collection::vec(
        (0u8..5u8, 0usize..2usize, 0usize..2usize, any::<usize>()),
        1..=12,
    );
    let run_res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        runner
            .run(&strat, |ops| {
                rt.block_on(async {
                    let mut created: Vec<(String, String)> = Vec::new();
                    for (op, ui, ci, pick) in ops {
                        let step = seq.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        let uid = &users[ui];
                        let img = &corpus[ci];
                        match op {
                            0 | 1 => {
                                let dto = up
                                    .upload_bytes(
                                        UploadRequest {
                                            user_id: uid.clone(),
                                            original_name: format!("p_{step}.png"),
                                            visibility: VISIBILITY_PUBLIC.into(),
                                            ..Default::default()
                                        },
                                        img.clone(),
                                    )
                                    .await
                                    .map_err(|e| TestCaseError::fail(e.to_string()))?;
                                created.push((dto.id, uid.clone()));
                            }
                            2 if !created.is_empty() => {
                                let (pid, owner) = created[pick % created.len()].clone();
                                ps.delete_photos(&[pid], &owner, false)
                                    .await
                                    .map_err(|e| TestCaseError::fail(e.to_string()))?;
                            }
                            3 => {
                                let res = up
                                    .precheck(PrecheckRequest {
                                        user_id: uid.clone(),
                                        sha256: crypto::sha256_hex(img),
                                        original_name: format!("pre_{step}.png"),
                                        size_bytes: img.len() as i64,
                                        ..Default::default()
                                    })
                                    .await
                                    .map_err(|e| TestCaseError::fail(e.to_string()))?;
                                if let Some(dto) = res.photo {
                                    created.push((dto.id, uid.clone()));
                                }
                            }
                            _ => {
                                let _ = orph
                                    .sweep_orphans(100)
                                    .await
                                    .map_err(|e| TestCaseError::fail(e.to_string()))?;
                            }
                        }
                    }
                    let rep = check_invariants(&pool)
                        .await
                        .map_err(|e| TestCaseError::fail(e.to_string()))?;
                    prop_assert_eq!(rep.total_violations, 0, "CE-I2.3 invariants: {:?}", rep);
                    Ok(())
                })
            })
            .unwrap();
    }));
    rt.block_on(db.cleanup());
    run_res.unwrap();
}
