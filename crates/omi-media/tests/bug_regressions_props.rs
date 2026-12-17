//! Shrinking property & concurrency regression suite for `omi-media`
//! (A4 bounded 4,096-slot epoch fence, CE-G2 disk epoch fence, CE-G7a stale singleflight leader
//! fan-out, CE-G7b cross-restart `invalidate_all()` disk staleness, D3-02 `disk_bytes` overwrite
//! delta, F-07 strict epoch monotonicity, X9 EXIF orientation resize-before-rotate parity,
//! `guard_webp` ANMF bomb, GIF LZW structural walker, cloud query allowlist/last-wins, and captcha
//! DoS bounds).

mod common;

use std::fs;
use std::future::Future;
use std::num::NonZeroU32;
use std::path::Path;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use bytes::Bytes;
use common::temp_dir;
use image::codecs::png::PngEncoder;
use image::{ColorType, ImageEncoder, Rgba, RgbaImage};
use omi_media::captcha::{CaptchaCharset, CaptchaConfig};
use omi_media::codecs::{
    apply_exif_orientation, compute_resize_plan, decode_rgba_simd, encode_rgba,
};
use omi_media::exif::{
    embed_metadata, extract_exif, has_privacy_metadata, inspect_container_meta,
    orientation_from_exif,
};
use omi_media::pipeline::run_pipeline;
use omi_media::{
    CloudCache, CloudProcessConfig, CloudQueryError, DEFAULT_MAX_PIXELS, DetectedFormat, FitMode,
    HealthResponse, MediaError, MediaProcessor, OutputFormat, ProcessOutput, TransformOptions,
    WatermarkPosition, generate_captcha_with_config, parse_cloud_query, parse_cloud_query_str,
    sniff_image_format,
};
use proptest::prelude::*;
use serde_json::Map;
use tokio::sync::Notify;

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

fn fnv1a_slot(sk: &str) -> usize {
    let h = sk.bytes().fold(0xcbf2_9ce4_8422_2325u64, |a, b| {
        (a ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01B3)
    });
    (h as usize) & 4_095
}

fn sum_bin_bytes(dir: &Path) -> u64 {
    let mut total = 0u64;
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = entry.path();
        if p.is_dir() {
            total += sum_bin_bytes(&p);
        } else if p.extension().is_some_and(|e| e == "bin") {
            total += entry.metadata().map_or(0, |m| m.len());
        }
    }
    total
}

fn tiff_with_orientation(orient: u16) -> [u8; 26] {
    let mut t = [0u8; 26];
    t[0..4].copy_from_slice(&[b'I', b'I', 42, 0]);
    t[4..8].copy_from_slice(&8u32.to_le_bytes()); // IFD0 offset
    t[8..10].copy_from_slice(&1u16.to_le_bytes()); // 1 entry
    t[10..12].copy_from_slice(&0x0112u16.to_le_bytes()); // Orientation tag
    t[12..14].copy_from_slice(&3u16.to_le_bytes()); // SHORT
    t[14..18].copy_from_slice(&1u32.to_le_bytes()); // count = 1
    t[18..20].copy_from_slice(&orient.to_le_bytes());
    t
}

struct EchoProcessor {
    calls: AtomicUsize,
}

impl EchoProcessor {
    fn new() -> Self {
        Self {
            calls: AtomicUsize::new(0),
        }
    }
}

impl MediaProcessor for EchoProcessor {
    fn process_bytes(
        &self,
        input: Bytes,
        _opts: TransformOptions,
    ) -> Pin<Box<dyn Future<Output = Result<ProcessOutput, MediaError>> + Send + '_>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Box::pin(async move {
            let output_size = input.len() as u64;
            Ok(ProcessOutput {
                output_bytes: input,
                thumb_bytes: Bytes::new(),
                output_size,
                thumb_size: 0,
                output_rewritten: true,
                width: 1,
                height: 1,
                mime: "image/png".into(),
                ext: "png".into(),
                thumb_hash: Vec::new(),
                p_hash: 0,
                exif: Map::new(),
            })
        })
    }

    fn process_local_file(
        &self,
        path: &Path,
        opts: TransformOptions,
    ) -> Pin<Box<dyn Future<Output = Result<ProcessOutput, MediaError>> + Send + '_>> {
        let data = fs::read(path).unwrap_or_default();
        self.process_bytes(data.into(), opts)
    }

    fn health(&self) -> HealthResponse {
        HealthResponse {
            status: "ok".into(),
            version: "test".into(),
            max_pixels: omi_media::DEFAULT_MAX_PIXELS,
        }
    }
}

/// CE-G7a (`delivery_cache_coherence.tla`): A stale pre-invalidation caller (`start_epoch < min_ep`)
/// MUST NEVER register as singleflight leader under `min_ep` and fan out stale `v1` bytes to a
/// fresh post-invalidation follower, nor write stale `v1` into RAM or disk cache.
#[tokio::test]
async fn ce_g7a_stale_singleflight_leader_never_fans_out_to_fresh_follower() {
    let dir = temp_dir("ce-g7a-sf");
    let cache = Arc::new(CloudCache::new(&dir));
    let proc = Arc::new(EchoProcessor::new());
    let cfg = CloudProcessConfig::default();
    let spec = parse_cloud_query_str("w=120&fmt=png", &cfg)
        .unwrap()
        .unwrap();
    let sk = "photo_sf_race";

    // Case 1: Stale caller enters AFTER `invalidate_photo` bumped epoch (`start_epoch < disk_min_ep`).
    let stale_ep = cache.hot_asset_epoch(sk);
    cache.invalidate_photo(sk).unwrap();
    let fresh_ep = cache.hot_asset_epoch(sk);
    assert!(fresh_ep > stale_ep);

    let leader_entered = Arc::new(Notify::new());
    let release_stale = Arc::new(Notify::new());

    let (c1, p1, s1, cfg1, ent1, rel1) = (
        Arc::clone(&cache),
        Arc::clone(&proc),
        spec.clone(),
        cfg.clone(),
        Arc::clone(&leader_entered),
        Arc::clone(&release_stale),
    );
    let stale_task = tokio::spawn(async move {
        c1.get_or_transform_local_fenced(
            sk,
            &s1,
            &cfg1,
            p1.as_ref(),
            None,
            Some(stale_ep),
            || async move {
                ent1.notify_one();
                rel1.notified().await;
                Ok::<_, &str>(b"STALE_V1_BYTES".to_vec())
            },
        )
        .await
    });

    leader_entered.notified().await;

    // Fresh post-invalidation caller arrives while stale caller is in flight.
    let fresh_res = tokio::time::timeout(
        Duration::from_secs(3),
        cache.get_or_transform_local_fenced(
            sk,
            &spec,
            &cfg,
            proc.as_ref(),
            None,
            Some(fresh_ep),
            || async { Ok::<_, &str>(b"FRESH_V2_BYTES".to_vec()) },
        ),
    )
    .await
    .expect("fresh caller must not block behind stale pre-invalidation caller")
    .unwrap();
    assert_eq!(fresh_res.data.as_ref(), b"FRESH_V2_BYTES");

    release_stale.notify_one();
    let _ = stale_task.await.unwrap();

    // Subsequent lookup MUST serve cached FRESH_V2_BYTES, never STALE_V1_BYTES.
    let after = cache
        .get_or_transform_local_fenced(sk, &spec, &cfg, proc.as_ref(), None, None, || async {
            Ok::<_, &str>(b"SHOULD_NOT_FETCH".to_vec())
        })
        .await
        .unwrap();
    assert!(after.cache_hit);
    assert_eq!(after.data.as_ref(), b"FRESH_V2_BYTES");

    // Case 2: Leader starts BEFORE invalidation (`e_pre`), invalidation happens mid-flight (`e_post`),
    // fresh caller arrives at `e_post` while `e_pre` leader is still blocked -> fresh caller MUST get `v3`!
    let sk2 = "photo_sf_mid_inv";
    let e_pre = cache.hot_asset_epoch(sk2);
    let entered2 = Arc::new(Notify::new());
    let release2 = Arc::new(Notify::new());
    let (c2, p2, s2, cfg2, ent2, rel2) = (
        Arc::clone(&cache),
        Arc::clone(&proc),
        spec.clone(),
        cfg.clone(),
        Arc::clone(&entered2),
        Arc::clone(&release2),
    );
    let pre_leader = tokio::spawn(async move {
        c2.get_or_transform_local_fenced(
            sk2,
            &s2,
            &cfg2,
            p2.as_ref(),
            None,
            Some(e_pre),
            || async move {
                ent2.notify_one();
                rel2.notified().await;
                Ok::<_, &str>(b"PRE_INV_V1".to_vec())
            },
        )
        .await
    });
    entered2.notified().await;

    cache.invalidate_photo(sk2).unwrap();
    let e_post = cache.hot_asset_epoch(sk2);
    assert!(e_post > e_pre);

    let fresh2 = tokio::time::timeout(
        Duration::from_secs(3),
        cache.get_or_transform_local_fenced(
            sk2,
            &spec,
            &cfg,
            proc.as_ref(),
            None,
            Some(e_post),
            || async { Ok::<_, &str>(b"POST_INV_V3".to_vec()) },
        ),
    )
    .await
    .expect("post-invalidation caller must use new sf_key epoch")
    .unwrap();
    assert_eq!(fresh2.data.as_ref(), b"POST_INV_V3");

    release2.notify_one();
    let _ = pre_leader.await.unwrap();

    let after2 = cache
        .get_or_transform_local_fenced(sk2, &spec, &cfg, proc.as_ref(), None, None, || async {
            Ok::<_, &str>(b"SHOULD_NOT_FETCH".to_vec())
        })
        .await
        .unwrap();
    assert!(after2.cache_hit);
    assert_eq!(after2.data.as_ref(), b"POST_INV_V3");

    let _ = fs::remove_dir_all(&dir);
}

proptest! {
    #![proptest_config(prop_cfg(64))]

    /// CE-G2, CE-G7b & F-07 (`delivery_cache_coherence.tla`): Same-boot `invalidate_photo` AND
    /// any cross-restart `CloudCache` (`boot_nonce_2 != boot_nonce_1`, with or without
    /// `invalidate_all()`) MUST reject stale prior-boot disk `.bin` files.
    #[test]
    fn prop_ce_g2_and_ce_g7b_disk_epoch_and_cross_restart_invalidation(
        sk in "[a-zA-Z0-9]{4,14}",
        w in 16u32..=1024u32,
        v1_tag in "[a-z0-9]{4,12}",
        v2_tag in "[a-z0-9]{4,12}",
        do_invalidate_all_on_restart in any::<bool>(),
    ) {
        prop_assume!(v1_tag != v2_tag);
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let dir = temp_dir("ce-g2-g7b");
        let cfg = CloudProcessConfig::default();
        let spec = parse_cloud_query_str(&format!("w={w}&fmt=png"), &cfg).unwrap().unwrap();
        let proc = EchoProcessor::new();
        let v1_bytes = format!("v1:{v1_tag}").into_bytes();
        let v2_bytes = format!("v2:{v2_tag}").into_bytes();

        rt.block_on(async {
            // Boot 1: populate disk + RAM with v1 and wait for async disk write-back.
            let c1 = CloudCache::new(&dir);
            let e1 = c1
                .get_or_transform_local_fenced(&sk, &spec, &cfg, &proc, None, None, || {
                    let b = v1_bytes.clone();
                    async move { Ok::<_, &str>(b) }
                })
                .await
                .unwrap();
            prop_assert!(!e1.cache_hit);
            prop_assert_eq!(e1.data.as_ref(), v1_bytes.as_slice());
            c1.flush_disk_writes().await;

            // Boot 2: fresh CloudCache pointing at the SAME disk directory (distinct boot_nonce).
            // F-07 / CE-G7b: prior-boot disk files MUST always be rejected on boot.
            let c2 = CloudCache::new(&dir);
            if do_invalidate_all_on_restart {
                c2.invalidate_all();
            }
            let e2 = c2
                .get_or_transform_local_fenced(&sk, &spec, &cfg, &proc, None, None, || {
                    let b = v2_bytes.clone();
                    async move { Ok::<_, &str>(b) }
                })
                .await
                .unwrap();
            prop_assert!(!e2.cache_hit, "F-07/CE-G7b: stale prior-boot disk entry served");
            prop_assert_eq!(e2.data.as_ref(), v2_bytes.as_slice());
            c2.flush_disk_writes().await;

            // CE-G2: same-boot `invalidate_photo` MUST reject pre-invalidation RAM + disk.
            c2.invalidate_photo(&sk).unwrap();
            let e3 = c2
                .get_or_transform_local_fenced(&sk, &spec, &cfg, &proc, None, None, || {
                    let b = v1_bytes.clone();
                    async move { Ok::<_, &str>(b) }
                })
                .await
                .unwrap();
            prop_assert!(!e3.cache_hit);
            prop_assert_eq!(e3.data.as_ref(), v1_bytes.as_slice());
            Ok::<_, TestCaseError>(())
        })?;
        let _ = fs::remove_dir_all(&dir);
    }

    /// Thread-local L0 cache isolation across distinct `CloudCache` instances on the same OS thread,
    /// plus `write_gen` overwrite coherence and `invalidate_photo` / `invalidate_all` linearizability.
    #[test]
    fn prop_cloud_cache_l0_multi_instance_and_overwrite_coherence(
        sk in "[a-zA-Z0-9]{4,12}",
        is_thumb in any::<bool>(),
        a_bytes in prop::collection::vec(any::<u8>(), 1..64),
        b_bytes in prop::collection::vec(any::<u8>(), 1..64),
        c_bytes in prop::collection::vec(any::<u8>(), 1..64),
    ) {
        prop_assume!(a_bytes != b_bytes && b_bytes != c_bytes);
        let dir1 = temp_dir("l0-iso-a");
        let dir2 = temp_dir("l0-iso-b");
        let cache_a = CloudCache::new(&dir1);
        let cache_b = CloudCache::new(&dir2);

        let ep_a = cache_a.hot_asset_epoch(&sk);
        let ep_b = cache_b.hot_asset_epoch(&sk);
        let put_a1 = cache_a.put_hot_asset(&sk, is_thumb, "obj/1", Bytes::from(a_bytes.clone()), "image/png", "e1", None, ep_a);
        prop_assert!(put_a1.is_some());
        prop_assert!(cache_b.put_hot_asset(&sk, is_thumb, "obj/1", Bytes::from(b_bytes.clone()), "image/png", "e2", None, ep_b).is_some());

        // Populate thread-local L0 on both instances with identical (sk, is_thumb, object_key).
        let got_a1 = cache_a.get_hot_asset(&sk, is_thumb, "obj/1").unwrap();
        let got_b1 = cache_b.get_hot_asset(&sk, is_thumb, "obj/1").unwrap();
        let got_a2 = cache_a.get_hot_asset(&sk, is_thumb, "obj/1").unwrap();
        // Verify lookup_tiered shares the exact Arc<HotAssetEntry> without cloning.
        prop_assert!(Arc::ptr_eq(&put_a1.unwrap(), &got_a1));
        prop_assert!(Arc::ptr_eq(&got_a1, &got_a2));
        prop_assert_eq!(got_a1.data.as_ref(), a_bytes.as_slice());
        prop_assert_eq!(got_b1.data.as_ref(), b_bytes.as_slice());
        prop_assert_eq!(got_a2.data.as_ref(), a_bytes.as_slice());

        // Overwrite same key at same epoch -> write_gen bump must invalidate thread-local L0 immediately.
        prop_assert!(cache_a.put_hot_asset(&sk, is_thumb, "obj/1", Bytes::from(c_bytes.clone()), "image/png", "e3", None, ep_a).is_some());
        let got_a3 = cache_a.get_hot_asset(&sk, is_thumb, "obj/1").unwrap();
        prop_assert_eq!(got_a3.data.as_ref(), c_bytes.as_slice());

        // Invalidate cache_a must clear cache_a's L0 without affecting cache_b.
        cache_a.invalidate_photo(&sk).unwrap();
        prop_assert!(cache_a.get_hot_asset(&sk, is_thumb, "obj/1").is_none());
        let got_b2 = cache_b.get_hot_asset(&sk, is_thumb, "obj/1").unwrap();
        prop_assert_eq!(got_b2.data.as_ref(), b_bytes.as_slice());

        // Stale epoch put after invalidate must be rejected.
        prop_assert!(cache_a.put_hot_asset(&sk, is_thumb, "obj/1", Bytes::from(a_bytes), "image/png", "stale", None, ep_a).is_none());
        prop_assert!(cache_a.get_hot_asset(&sk, is_thumb, "obj/1").is_none());

        cache_b.invalidate_all();
        prop_assert!(cache_b.get_hot_asset(&sk, is_thumb, "obj/1").is_none());

        let _ = fs::remove_dir_all(&dir1);
        let _ = fs::remove_dir_all(&dir2);
    }

    /// `parse_cloud_query` & `parse_cloud_query_str`: allowlist enforcement, permutation-invariant
    /// canonicalization, idempotent re-parse, disabled rejection, and out-of-range bounds rejection.
    #[test]
    fn prop_cloud_query_allowlist_canonical_idempotency_and_bounds(
        w in 1u32..=8192u32,
        h in 1u32..=8192u32,
        q in 1u32..=100u32,
        fit in prop::sample::select(vec!["scale-down", "contain", "cover", "fill"]),
        fmt in prop::sample::select(vec!["jpg", "png", "webp", "avif"]),
        allow_mask in 0u8..32u8,
        enabled in any::<bool>(),
        bad_dim in prop_oneof![Just(0u32), 8193u32..=100_000u32],
        bad_q in prop_oneof![Just(0u32), 101u32..=1000u32],
    ) {
        let all_keys = ["fit", "fmt", "h", "q", "w"];
        let allowed_params: Vec<String> = all_keys
            .iter()
            .enumerate()
            .filter(|&(i, _)| (allow_mask & (1u8 << i)) != 0)
            .map(|(_, k)| (*k).to_string())
            .collect();
        let cfg = CloudProcessConfig {
            enabled,
            allowed_params,
            ..CloudProcessConfig::default()
        };

        let kvs_fwd = [
            ("w", w.to_string()),
            ("h", h.to_string()),
            ("q", q.to_string()),
            ("fit", fit.to_string()),
            ("fmt", fmt.to_string()),
        ];
        let kvs_rev: Vec<(&str, String)> = kvs_fwd.iter().rev().cloned().collect();
        let raw_fwd = format!("w={w}&h={h}&q={q}&fit={fit}&fmt={fmt}");
        let raw_rev = format!("fmt={fmt}&fit={fit}&q={q}&h={h}&w={w}");

        let res_fwd = parse_cloud_query(kvs_fwd.iter().map(|(k, v)| (*k, v.as_str())), &cfg);
        let res_rev = parse_cloud_query(kvs_rev.iter().map(|(k, v)| (*k, v.as_str())), &cfg);
        let str_fwd = parse_cloud_query_str(&raw_fwd, &cfg);
        let str_rev = parse_cloud_query_str(&raw_rev, &cfg);

        if !enabled {
            prop_assert!(matches!(res_fwd, Err(CloudQueryError::ParamNotAllowed(None))));
            prop_assert!(matches!(str_fwd, Err(CloudQueryError::ParamNotAllowed(None))));
        } else if allow_mask != 0b1_1111 {
            prop_assert!(matches!(res_fwd, Err(CloudQueryError::ParamNotAllowed(Some(_)))));
            prop_assert!(matches!(str_fwd, Err(CloudQueryError::ParamNotAllowed(Some(_)))));
        } else {
            let s1 = res_fwd.unwrap().unwrap();
            let s2 = res_rev.unwrap().unwrap();
            let s3 = str_fwd.unwrap().unwrap();
            let s4 = str_rev.unwrap().unwrap();
            prop_assert_eq!(&s1.canonical_query, &s2.canonical_query);
            prop_assert_eq!(&s1.canonical_query, &s3.canonical_query);
            prop_assert_eq!(&s1.canonical_query, &s4.canonical_query);
            // Idempotent canonical re-parse.
            let reparsed = parse_cloud_query_str(&s1.canonical_query, &cfg).unwrap().unwrap();
            prop_assert_eq!(reparsed, s1);
        }

        // Out-of-range bounds MUST always be rejected when enabled & allowed.
        let full_cfg = CloudProcessConfig::default();
        let bad_w_q = format!("w={bad_dim}");
        let bad_h_q = format!("h={bad_dim}");
        let bad_q_q = format!("q={bad_q}");
        prop_assert!(matches!(
            parse_cloud_query_str(&bad_w_q, &full_cfg),
            Err(CloudQueryError::InvalidParam(_))
        ));
        prop_assert!(matches!(
            parse_cloud_query_str(&bad_h_q, &full_cfg),
            Err(CloudQueryError::InvalidParam(_))
        ));
        prop_assert!(matches!(
            parse_cloud_query_str(&bad_q_q, &full_cfg),
            Err(CloudQueryError::InvalidParam(_))
        ));
        prop_assert!(matches!(
            parse_cloud_query_str("fit=crop", &full_cfg),
            Err(CloudQueryError::InvalidParam(_))
        ));
        prop_assert!(matches!(
            parse_cloud_query_str("fit=pad", &full_cfg),
            Err(CloudQueryError::InvalidParam(_))
        ));
    }

    /// Captcha dimension/pixel/length DoS bounds & generated PNG / charset validity.
    #[test]
    fn prop_captcha_config_dos_caps_and_valid_png(
        small_w in 0u32..60u32,
        small_h in 0u32..24u32,
        huge_w in 2001u32..=10_000u32,
        huge_h in 2001u32..=10_000u32,
        bad_len in prop_oneof![Just(0usize), 17usize..=64usize],
        ok_w in 60u32..=240u32,
        ok_h in 24u32..=80u32,
        ok_len in 1usize..=8usize,
        alnum in any::<bool>(),
    ) {
        for bad in [
            CaptchaConfig { width: small_w, height: 40, ..Default::default() },
            CaptchaConfig { width: 120, height: small_h, ..Default::default() },
            CaptchaConfig { width: huge_w, height: huge_h, ..Default::default() },
            CaptchaConfig { length: bad_len, ..Default::default() },
        ] {
            prop_assert!(generate_captcha_with_config(&bad).is_err());
        }
        let cfg = CaptchaConfig {
            width: ok_w,
            height: ok_h,
            length: ok_len,
            charset: if alnum { CaptchaCharset::Alphanumeric } else { CaptchaCharset::Digits },
            noise_lines: 2,
            noise_dots: 10,
        };
        let cap = generate_captcha_with_config(&cfg).unwrap();
        prop_assert_eq!(cap.code.len(), ok_len);
        prop_assert!(cap.png_bytes.starts_with(b"\x89PNG\r\n\x1a\n"));
        prop_assert!(cap.to_data_uri().starts_with("data:image/png;base64,"));
        if !alnum {
            prop_assert!(cap.code.bytes().all(|b| b.is_ascii_digit()));
        } else {
            prop_assert!(cap.code.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit()));
        }
    }

    /// A4 (`delivery_cache_coherence.tla`): `CloudCache` bounded `Fence` (`EPOCH_SLOTS = 4,096`)
    /// preserves strict monotonicity across `> 4,096` distinct keys and colliding slots — slot
    /// aliasing may conservatively evict/reject a stale write, and NEVER leaks pre-invalidation bytes
    /// or regresses `global_floor` after `invalidate_all()`.
    #[test]
    fn prop_a4_cloud_cache_bounded_epoch_slots_alias_and_floor_monotonicity(
        prefix in "[a-z]{2,6}",
        n_keys in 4_100usize..=4_300usize,
        victim_seed in any::<usize>(),
        ops in prop::collection::vec((0u8..4u8, any::<usize>()), 4..24),
    ) {
        let dir = temp_dir("a4-fence");
        let cache = CloudCache::new(&dir);

        // Find a guaranteed same-slot alias pair (k_a != k_b) beyond 4,096 keys.
        let mut seen_slot: Vec<Option<usize>> = vec![None; 4_096];
        let mut alias_pair = None;
        let mut keys = Vec::with_capacity(n_keys);
        let mut pre_epochs = Vec::with_capacity(n_keys);
        for i in 0..n_keys {
            let k = format!("{prefix}{i}");
            let s = fnv1a_slot(&k);
            if alias_pair.is_none()
                && let Some(prev) = seen_slot[s]
            {
                alias_pair = Some((prev, i));
            } else {
                seen_slot[s] = Some(i);
            }
            let ep = cache.hot_asset_epoch(&k);
            pre_epochs.push(ep);
            keys.push(k);
        }
        let (ia, ib) = alias_pair.expect("pigeonhole guarantees collision for n_keys > 4096");
        let (ka, kb) = (&keys[ia], &keys[ib]);
        let ep_pair = cache.hot_asset_epoch(ka);
        prop_assert!(cache.put_hot_asset(ka, false, "o", Bytes::from_static(b"A0"), "image/png", "a0", None, ep_pair).is_some());
        prop_assert!(cache.put_hot_asset(kb, false, "o", Bytes::from_static(b"B0"), "image/png", "b0", None, ep_pair).is_some());

        // Invalidating `ka` bumps their shared slot: `ka` MUST miss, `kb` MUST be conservatively
        // evicted (never stale), and writing at `ep_pair` to either colliding key MUST fail.
        cache.invalidate_photo(ka).unwrap();
        let ep_after = cache.hot_asset_epoch(ka);
        prop_assert!(ep_after > ep_pair);
        prop_assert!(cache.get_hot_asset(ka, false, "o").is_none());
        prop_assert!(cache.get_hot_asset(kb, false, "o").is_none());
        prop_assert!(cache.put_hot_asset(ka, false, "o", Bytes::from_static(b"AS"), "image/png", "as", None, ep_pair).is_none());
        prop_assert!(cache.put_hot_asset(kb, false, "o", Bytes::from_static(b"BS"), "image/png", "bs", None, ep_pair).is_none());
        // Fresh write on `kb` at `ep_after` succeeds without disturbing `ka`.
        prop_assert!(cache.put_hot_asset(kb, false, "o", Bytes::from_static(b"B1"), "image/png", "b1", None, ep_after).is_some());
        prop_assert!(cache.get_hot_asset(ka, false, "o").is_none());

        // Track monotonic global epoch & randomized per-key invalidations on a sample subset.
        let mut last_ep = ep_after;
        let sample_base = victim_seed % (n_keys - 32);
        let mut invalidated_before = vec![0u64; 32];
        for (op, idx) in ops {
            let slot_i = idx % 32;
            let k = &keys[sample_base + slot_i];
            match op {
                0 => {
                    let ep = cache.hot_asset_epoch(k);
                    let tag = format!("v{ep}");
                    let _ = cache.put_hot_asset(k, false, "o", Bytes::from(tag.clone()), "image/png", &tag, None, ep);
                }
                1 => {
                    cache.invalidate_photo(k).unwrap();
                    let ep = cache.hot_asset_epoch(k);
                    prop_assert!(ep > last_ep);
                    last_ep = ep;
                    invalidated_before[slot_i] = ep;
                    prop_assert!(cache.get_hot_asset(k, false, "o").is_none());
                }
                2 => {
                    // Attempt stale insert at epoch captured before any invalidation.
                    let stale = pre_epochs[sample_base + slot_i];
                    if stale < invalidated_before[slot_i] {
                        prop_assert!(cache.put_hot_asset(k, false, "o", Bytes::from_static(b"STALE"), "image/png", "s", None, stale).is_none());
                    }
                }
                _ => {
                    if let Some(hit) = cache.get_hot_asset(k, false, "o") {
                        let ver: u64 = hit.etag.strip_prefix('v').and_then(|s| s.parse().ok()).unwrap_or(0);
                        prop_assert!(ver >= invalidated_before[slot_i], "A4 stale hit {ver} < {}", invalidated_before[slot_i]);
                    }
                }
            }
        }

        // `invalidate_all()` strictly dominates every prior epoch across the entire keyspace.
        let before_all = cache.hot_asset_epoch(ka);
        cache.invalidate_all();
        let after_all = cache.hot_asset_epoch(ka);
        prop_assert!(after_all > before_all);
        for i in (sample_base..sample_base + 32).chain([ia, ib]) {
            let k = &keys[i];
            prop_assert!(cache.get_hot_asset(k, false, "o").is_none());
            prop_assert!(cache.put_hot_asset(k, false, "o", Bytes::from_static(b"OLD"), "image/png", "o", None, before_all).is_none());
        }
        let _ = fs::remove_dir_all(&dir);
    }

    /// CE-G7a (`delivery_cache_coherence.tla`: `LinearizableDelivery`): upgraded shrinking property
    /// over arbitrary `(sk, w, v1, v2, mid_flight)` — stale pre-invalidation or mid-flight-invalidated
    /// singleflight leaders NEVER block or fan out stale `v1` to fresh callers or poison the cache.
    #[test]
    fn prop_ce_g7a_stale_singleflight_leader_never_fans_out(
        sk in "[a-zA-Z0-9]{4,14}",
        w in 16u32..=1024u32,
        stale_tag in "[a-z0-9]{3,12}",
        fresh_tag in "[a-z0-9]{3,12}",
        mid_flight in any::<bool>(),
    ) {
        prop_assume!(stale_tag != fresh_tag);
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let dir = temp_dir("ce-g7a-prop");
        let cache = Arc::new(CloudCache::new(&dir));
        let proc = Arc::new(EchoProcessor::new());
        let cfg = CloudProcessConfig::default();
        let spec = parse_cloud_query_str(&format!("w={w}&fmt=png"), &cfg).unwrap().unwrap();
        let stale_b = format!("S:{stale_tag}").into_bytes();
        let fresh_b = format!("F:{fresh_tag}").into_bytes();

        rt.block_on(async {
            let stale_ep = cache.hot_asset_epoch(&sk);
            if !mid_flight {
                cache.invalidate_photo(&sk).unwrap();
            }
            let entered = Arc::new(Notify::new());
            let release = Arc::new(Notify::new());
            let (c1, p1, s1, cfg1, ent1, rel1, sk1, sb1) = (
                Arc::clone(&cache),
                Arc::clone(&proc),
                spec.clone(),
                cfg.clone(),
                Arc::clone(&entered),
                Arc::clone(&release),
                sk.clone(),
                stale_b.clone(),
            );
            let stale_task = tokio::spawn(async move {
                c1.get_or_transform_local_fenced(&sk1, &s1, &cfg1, p1.as_ref(), None, Some(stale_ep), || async move {
                    ent1.notify_one();
                    rel1.notified().await;
                    Ok::<_, &str>(sb1)
                })
                .await
            });
            entered.notified().await;
            if mid_flight {
                cache.invalidate_photo(&sk).unwrap();
            }
            let fresh_ep = cache.hot_asset_epoch(&sk);
            prop_assert!(fresh_ep > stale_ep);

            let fb = fresh_b.clone();
            let fresh_res = tokio::time::timeout(
                Duration::from_secs(3),
                cache.get_or_transform_local_fenced(&sk, &spec, &cfg, proc.as_ref(), None, Some(fresh_ep), || async move {
                    Ok::<_, &str>(fb)
                }),
            )
            .await
            .map_err(|_| TestCaseError::fail("CE-G7a fresh caller blocked behind stale leader"))?
            .unwrap();
            prop_assert_eq!(fresh_res.data.as_ref(), fresh_b.as_slice());

            release.notify_one();
            let _ = stale_task.await;

            let after = cache
                .get_or_transform_local_fenced(&sk, &spec, &cfg, proc.as_ref(), None, None, || async {
                    Ok::<_, &str>(b"UNEXPECTED_REFETCH".to_vec())
                })
                .await
                .unwrap();
            prop_assert!(after.cache_hit);
            prop_assert_eq!(after.data.as_ref(), fresh_b.as_slice());
            Ok::<_, TestCaseError>(())
        })?;
        let _ = fs::remove_dir_all(&dir);
    }

    /// F-07 & D3-02: (a) strictly older `expected_epoch < cur_ep` MUST NOT overwrite a newer cached
    /// `CloudCache` entry even when `sk`'s own slot was NOT invalidated; (b) `disk_bytes()` tracks
    /// exact on-disk `.bin` size across writes, overwrites, and `invalidate_photo_async`, and stays
    /// non-negative across `enforce_quota`.
    #[test]
    fn prop_f07_d3_02_cloud_cache_strict_epoch_overwrite_and_disk_bytes(
        sk in "[a-z0-9]{4,10}",
        len1 in 8usize..=512usize,
        len2 in 8usize..=512usize,
        quota in 0u64..=1024u64,
    ) {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let dir = temp_dir("f07-d302");
        let cache = CloudCache::new(&dir);

        // Pick an unrelated key in a DIFFERENT Fence slot to bump global epoch without touching sk's slot.
        let sk_slot = fnv1a_slot(&sk);
        let other = (0u32..)
            .map(|i| format!("other_{sk}_{i}"))
            .find(|o| fnv1a_slot(o) != sk_slot)
            .unwrap();
        let ep1 = cache.hot_asset_epoch(&sk);
        cache.invalidate_photo(&other).unwrap();
        let ep2 = cache.hot_asset_epoch(&sk);
        prop_assert!(ep2 > ep1);

        // Install v2 at ep2, then attempt stale install v1 at ep1 -> F-07 must reject.
        prop_assert!(cache.put_hot_asset(&sk, false, "o", Bytes::from_static(b"V2"), "image/png", "e2", None, ep2).is_some());
        prop_assert!(cache.put_hot_asset(&sk, false, "o", Bytes::from_static(b"V1"), "image/png", "e1", None, ep1).is_none());
        let got_v2 = cache.get_hot_asset(&sk, false, "o").unwrap();
        prop_assert_eq!(got_v2.data.as_ref(), b"V2");

        // D3-02: disk_bytes matches exact on-disk bytes after write, invalidate+overwrite, and quota.
        let cfg = CloudProcessConfig::default();
        let spec = parse_cloud_query_str("w=64&fmt=png", &cfg).unwrap().unwrap();
        let proc = EchoProcessor::new();
        let b1 = vec![0x11u8; len1];
        let b2 = vec![0x22u8; len2];
        rt.block_on(async {
            let _ = cache
                .get_or_transform_local_fenced(&sk, &spec, &cfg, &proc, None, None, || {
                    let b = b1.clone();
                    async move { Ok::<_, &str>(b) }
                })
                .await
                .unwrap();
            cache.flush_disk_writes().await;
            prop_assert_eq!(cache.disk_bytes() as u64, sum_bin_bytes(cache.root_dir()));

            cache.invalidate_photo_async(&sk).await.unwrap();
            let _ = cache
                .get_or_transform_local_fenced(&sk, &spec, &cfg, &proc, None, None, || {
                    let b = b2.clone();
                    async move { Ok::<_, &str>(b) }
                })
                .await
                .unwrap();
            cache.flush_disk_writes().await;
            prop_assert_eq!(cache.disk_bytes() as u64, sum_bin_bytes(cache.root_dir()));

            cache.enforce_quota(quota);
            prop_assert!(cache.disk_bytes() >= 0);
            prop_assert_eq!(cache.disk_bytes() as u64, sum_bin_bytes(cache.root_dir()));
            Ok::<_, TestCaseError>(())
        })?;
        let _ = fs::remove_dir_all(&dir);
    }

    /// X9: EXIF orientation `1..=8` with resize-before-rotate preserves exact target dimensions across
    /// all `FitMode`s, preserves 4-quadrant orientation against `apply_exif_orientation`, strips
    /// privacy metadata when `strip_exif = true`, and resets saved EXIF orientation to `1` when
    /// `strip_exif = false`.
    #[test]
    fn prop_x9_exif_orientation_resize_parity_and_dimensions(
        raw_w in 16u32..=48u32,
        raw_h in 16u32..=48u32,
        tw in 8u32..=64u32,
        th in 8u32..=64u32,
        orient in 1u16..=8u16,
        fit in prop::sample::select(vec![FitMode::ScaleDown, FitMode::Contain, FitMode::Cover, FitMode::Fill]),
        strip_exif in any::<bool>(),
    ) {
        // 4 distinct solid quadrants in raw sensor space (R, G, B, W).
        let raw = RgbaImage::from_fn(raw_w, raw_h, |x, y| {
            match (x < raw_w / 2, y < raw_h / 2) {
                (true, true) => Rgba([220, 30, 30, 255]),
                (false, true) => Rgba([30, 200, 30, 255]),
                (true, false) => Rgba([30, 30, 220, 255]),
                (false, false) => Rgba([230, 230, 230, 255]),
            }
        });
        let tiff = tiff_with_orientation(orient);
        let jpg = encode_rgba(&raw, OutputFormat::Jpeg, 96, None, Some(&tiff)).unwrap();
        let opts = TransformOptions {
            width: NonZeroU32::new(tw),
            height: NonZeroU32::new(th),
            fit,
            format: Some(OutputFormat::Png),
            strip_exif,
            ..Default::default()
        };
        let out = run_pipeline(&jpg, &opts, DEFAULT_MAX_PIXELS, true, false).unwrap();
        let (vw, vh) = if orient >= 5 { (raw_h, raw_w) } else { (raw_w, raw_h) };
        let plan = compute_resize_plan(vw, vh, tw, th, fit);
        prop_assert_eq!((out.width, out.height), (plan.width, plan.height));
        let bytes = out.output_bytes.unwrap();
        let dec = decode_rgba_simd(&bytes, DetectedFormat::Png, DEFAULT_MAX_PIXELS).unwrap();
        prop_assert_eq!(dec.dimensions(), (plan.width, plan.height));

        // Compare top-left / bottom-right corner orientation against rotated raw image when no cover crop.
        if !plan.cover_crop && plan.width >= 6 && plan.height >= 6 {
            let ref_rot = apply_exif_orientation(raw, u32::from(orient));
            let (rw, rh) = ref_rot.dimensions();
            for ((gx, gy), (rx, ry)) in [
                ((1, 1), (1, 1)),
                ((plan.width - 2, 1), (rw - 2, 1)),
                ((1, plan.height - 2), (1, rh - 2)),
                ((plan.width - 2, plan.height - 2), (rw - 2, rh - 2)),
            ] {
                let got = dec.get_pixel(gx, gy).0;
                let want = ref_rot.get_pixel(rx, ry).0;
                let max_ch = (0..3).map(|c| got[c].abs_diff(want[c])).max().unwrap();
                prop_assert!(max_ch <= 40, "X9 orient={orient} fit={fit:?} ({raw_w}x{raw_h}->{tw}x{th}) corner mismatch got={got:?} want={want:?}");
            }
        }

        if strip_exif {
            prop_assert!(!has_privacy_metadata(&bytes, DetectedFormat::Png));
        } else if orient != 1 {
            let ex = extract_exif(&bytes);
            prop_assert_eq!(orientation_from_exif(&ex), 1);
        }
    }

    /// `guard_webp` nested `ANMF` bomb rejection and GIF LZW structural walker (ignores arbitrary
    /// `0x21 0xFE` / `XMP DataXMP` sequences inside LZW sub-blocks; flags genuine top-level comments).
    #[test]
    fn prop_guard_webp_anmf_bomb_and_gif_lzw_structural_walker(
        outer_w in 1u32..=64u32,
        outer_h in 1u32..=64u32,
        inner_w in 1024u16..=16_383u16,
        inner_h in 1024u16..=16_383u16,
        lzw_tail in prop::collection::vec(any::<u8>(), 0..32),
        comment_bytes in prop::collection::vec(any::<u8>(), 1..32),
    ) {
        let mut vp8x = [0u8; 10];
        vp8x[4..7].copy_from_slice(&(outer_w - 1).to_le_bytes()[..3]);
        vp8x[7..10].copy_from_slice(&(outer_h - 1).to_le_bytes()[..3]);
        let mut inner_vp8 = [0u8; 10];
        inner_vp8[3..6].copy_from_slice(&[0x9d, 0x01, 0x2a]);
        inner_vp8[6..8].copy_from_slice(&inner_w.to_le_bytes());
        inner_vp8[8..10].copy_from_slice(&inner_h.to_le_bytes());
        let mut anmf = vec![0u8; 16];
        anmf[6..9].copy_from_slice(&(outer_w - 1).to_le_bytes()[..3]);
        anmf[9..12].copy_from_slice(&(outer_h - 1).to_le_bytes()[..3]);
        anmf.extend_from_slice(b"VP8 ");
        anmf.extend_from_slice(&(inner_vp8.len() as u32).to_le_bytes());
        anmf.extend_from_slice(&inner_vp8);
        let mut body = Vec::new();
        body.extend_from_slice(b"WEBP");
        body.extend_from_slice(b"VP8X");
        body.extend_from_slice(&10u32.to_le_bytes());
        body.extend_from_slice(&vp8x);
        body.extend_from_slice(b"ANMF");
        body.extend_from_slice(&(anmf.len() as u32).to_le_bytes());
        body.extend_from_slice(&anmf);
        let mut webp = b"RIFF".to_vec();
        webp.extend_from_slice(&(body.len() as u32).to_le_bytes());
        webp.extend_from_slice(&body);
        let max_px = u64::from(inner_w) * u64::from(inner_h) - 1;
        let err = decode_rgba_simd(&webp, DetectedFormat::WebP, max_px).unwrap_err();
        prop_assert!(err.contains("exceeds"), "expected guard_webp error, got {err}");

        // GIF LZW sub-block carrying fake 0x21 0xFE and XMP DataXMP bytes + arbitrary tail.
        let mut payload = b"\x21\xFE\x21\xFF\x0bXMP DataXMP".to_vec();
        payload.extend_from_slice(&lzw_tail);
        let mut gif_clean = b"GIF89a".to_vec();
        gif_clean.extend_from_slice(&[1, 0, 1, 0, 0x00, 0, 0]);
        gif_clean.extend_from_slice(&[0x2C, 0, 0, 0, 0, 1, 0, 1, 0, 0x00, 2]);
        for chunk in payload.chunks(17) {
            gif_clean.push(chunk.len() as u8);
            gif_clean.extend_from_slice(chunk);
        }
        gif_clean.extend_from_slice(&[0, 0x3B]);
        prop_assert!(!has_privacy_metadata(&gif_clean, DetectedFormat::Gif));

        let mut gif_comment = b"GIF89a".to_vec();
        gif_comment.extend_from_slice(&[1, 0, 1, 0, 0x00, 0, 0, 0x21, 0xFE]);
        gif_comment.push(comment_bytes.len() as u8);
        gif_comment.extend_from_slice(&comment_bytes);
        gif_comment.extend_from_slice(&[0, 0x3B]);
        prop_assert!(has_privacy_metadata(&gif_comment, DetectedFormat::Gif));
    }

    /// Cloud query last-wins semantics, `WatermarkPosition::parse_loose` case/separator invariance,
    /// and `sniff_image_format` total/non-panicking classification across arbitrary bytes & brands.
    #[test]
    fn prop_cloud_query_last_wins_watermark_pos_and_sniff_safety(
        w1 in 1u32..=8192u32,
        w2 in 1u32..=8192u32,
        pad_l in " {0,3}",
        pad_r in " {0,3}",
        use_under in any::<bool>(),
        upper in any::<bool>(),
        pos_idx in 0usize..9usize,
        bad_brand in prop::sample::select(vec![*b"mp42", *b"isom", *b"heic", *b"heix", *b"M4A "]),
        garbage in prop::collection::vec(any::<u8>(), 0..48),
    ) {
        let cfg = CloudProcessConfig::default();
        let q = format!("w={w1}&w={w2}&fit=cover");
        let spec = parse_cloud_query_str(&q, &cfg).unwrap().unwrap();
        prop_assert_eq!(spec.options.width.map(NonZeroU32::get), Some(w2));
        let spec_empty = parse_cloud_query([("w", ""), ("w", &w2.to_string())], &cfg).unwrap().unwrap();
        prop_assert_eq!(spec_empty.options.width.map(NonZeroU32::get), Some(w2));

        let positions = [
            ("top-left", WatermarkPosition::TopLeft),
            ("top-center", WatermarkPosition::TopCenter),
            ("top-right", WatermarkPosition::TopRight),
            ("center-left", WatermarkPosition::CenterLeft),
            ("center", WatermarkPosition::Center),
            ("center-right", WatermarkPosition::CenterRight),
            ("bottom-left", WatermarkPosition::BottomLeft),
            ("bottom-center", WatermarkPosition::BottomCenter),
            ("bottom-right", WatermarkPosition::BottomRight),
        ];
        let (raw_name, want) = positions[pos_idx];
        let mut rendered = if use_under { raw_name.replace('-', "_") } else { raw_name.to_string() };
        if upper {
            rendered.make_ascii_uppercase();
        }
        let padded = format!("{pad_l}{rendered}{pad_r}");
        prop_assert_eq!(WatermarkPosition::parse_loose(&padded), Some(want));

        let mut ftyp = b"\x00\x00\x00\x1cftyp".to_vec();
        ftyp.extend_from_slice(&bad_brand);
        ftyp.extend_from_slice(&garbage);
        prop_assert_eq!(sniff_image_format(&ftyp), None);
        let _ = sniff_image_format(&garbage);
    }
}

#[test]
fn png_single_decode_all_color_types_and_icc_roundtrip() {
    // Verify RGB8, RGBA8, L8, and LA8 PNGs decode cleanly in one pass.
    let rgb = [10u8, 20, 30, 40, 50, 60, 70, 80, 90, 100, 110, 120];
    let mut rgb_png = Vec::new();
    PngEncoder::new(&mut rgb_png)
        .write_image(&rgb, 2, 2, ColorType::Rgb8.into())
        .unwrap();
    let dec_rgb = decode_rgba_simd(&rgb_png, DetectedFormat::Png, DEFAULT_MAX_PIXELS).unwrap();
    assert_eq!(dec_rgb.get_pixel(0, 0), &Rgba([10, 20, 30, 255]));
    assert_eq!(dec_rgb.get_pixel(1, 1), &Rgba([100, 110, 120, 255]));

    let luma = [12u8, 34, 56, 78];
    let mut l_png = Vec::new();
    PngEncoder::new(&mut l_png)
        .write_image(&luma, 2, 2, ColorType::L8.into())
        .unwrap();
    let dec_l = decode_rgba_simd(&l_png, DetectedFormat::Png, DEFAULT_MAX_PIXELS).unwrap();
    assert_eq!(dec_l.get_pixel(0, 0), &Rgba([12, 12, 12, 255]));
    assert_eq!(dec_l.get_pixel(1, 1), &Rgba([78, 78, 78, 255]));

    let lumaa = [12u8, 200, 34, 100, 56, 50, 78, 255];
    let mut la_png = Vec::new();
    PngEncoder::new(&mut la_png)
        .write_image(&lumaa, 2, 2, ColorType::La8.into())
        .unwrap();
    let dec_la = decode_rgba_simd(&la_png, DetectedFormat::Png, DEFAULT_MAX_PIXELS).unwrap();
    assert_eq!(dec_la.get_pixel(0, 0), &Rgba([12, 12, 12, 200]));
    assert_eq!(dec_la.get_pixel(1, 0), &Rgba([34, 34, 34, 100]));

    // Verify owned embed_metadata + zero-copy extract_icc_direct for JPEG and WebP.
    let img = RgbaImage::from_pixel(16, 16, Rgba([40, 80, 120, 255]));
    let fake_icc = b"FAKE_ICC_PROFILE_BYTES_1234567890";
    for (out_fmt, det_fmt) in [
        (OutputFormat::Jpeg, DetectedFormat::Jpeg),
        (OutputFormat::WebP, DetectedFormat::WebP),
    ] {
        let raw = encode_rgba(&img, out_fmt, 85, None, None).unwrap();
        let with_icc = embed_metadata(raw, det_fmt, Some(fake_icc), None).unwrap();
        let meta = inspect_container_meta(&with_icc, det_fmt, false);
        assert_eq!(
            meta.icc.as_deref(),
            Some(fake_icc.as_slice()),
            "{det_fmt:?}"
        );
    }
}

#[test]
fn sniff_image_format_covers_all_eight_variants_and_rejects_invalid() {
    use omi_media::sniff_image_format;

    assert_eq!(
        sniff_image_format(b"RIFF\x24\x00\x00\x00WEBP"),
        Some(DetectedFormat::WebP)
    );
    assert_eq!(
        sniff_image_format(b"\x00\x00\x00\x1cftypavif"),
        Some(DetectedFormat::Avif)
    );
    assert_eq!(
        sniff_image_format(b"\x00\x00\x00\x1cftypavis"),
        Some(DetectedFormat::Avif)
    );
    assert_eq!(
        sniff_image_format(b"\x00\x00\x00\x1cftypmif1"),
        Some(DetectedFormat::Avif)
    );
    assert_eq!(
        sniff_image_format(&[0xFF, 0xD8, 0xFF, 0xE0]),
        Some(DetectedFormat::Jpeg)
    );
    assert_eq!(
        sniff_image_format(b"\x89PNG\r\n\x1a\nxxxx"),
        Some(DetectedFormat::Png)
    );
    assert_eq!(sniff_image_format(b"GIF87a"), Some(DetectedFormat::Gif));
    assert_eq!(sniff_image_format(b"GIF89a"), Some(DetectedFormat::Gif));
    assert_eq!(sniff_image_format(b"BM\x00\x00"), Some(DetectedFormat::Bmp));
    assert_eq!(
        sniff_image_format(&[0x00, 0x00, 0x01, 0x00, 0x01]),
        Some(DetectedFormat::Ico)
    );
    assert_eq!(
        sniff_image_format(&[b'I', b'I', 0x2A, 0x00]),
        Some(DetectedFormat::Tiff)
    );
    assert_eq!(
        sniff_image_format(&[b'M', b'M', 0x00, 0x2A]),
        Some(DetectedFormat::Tiff)
    );
    // Truncated / non-image headers return None.
    assert_eq!(sniff_image_format(b""), None);
    assert_eq!(sniff_image_format(b"RIFF1234AVI "), None);
    assert_eq!(sniff_image_format(b"\x00\x00\x00\x1cftypmp42"), None);
    assert_eq!(sniff_image_format(b"\x89PNG\r\n"), None);
    assert_eq!(sniff_image_format(b"<svg/>"), None);
}

#[test]
fn security_regressions_webp_anmf_gif_lzw_and_query_last_wins() {
    use omi_media::WatermarkPosition;
    use omi_media::exif::has_privacy_metadata;

    // 1. Nested ANMF bomb: 16x16 VP8X + 16x16 ANMF wrapping a 16000x16000 VP8 chunk.
    let mut vp8x = [0u8; 10];
    vp8x[4..7].copy_from_slice(&15u32.to_le_bytes()[..3]);
    vp8x[7..10].copy_from_slice(&15u32.to_le_bytes()[..3]);
    let mut inner_vp8 = [0u8; 10];
    inner_vp8[3..6].copy_from_slice(&[0x9d, 0x01, 0x2a]);
    inner_vp8[6..8].copy_from_slice(&16_000u16.to_le_bytes());
    inner_vp8[8..10].copy_from_slice(&16_000u16.to_le_bytes());
    let mut anmf = vec![0u8; 16];
    anmf[6..9].copy_from_slice(&15u32.to_le_bytes()[..3]);
    anmf[9..12].copy_from_slice(&15u32.to_le_bytes()[..3]);
    anmf.extend_from_slice(b"VP8 ");
    anmf.extend_from_slice(&(inner_vp8.len() as u32).to_le_bytes());
    anmf.extend_from_slice(&inner_vp8);
    let mut body = Vec::new();
    body.extend_from_slice(b"WEBP");
    body.extend_from_slice(b"VP8X");
    body.extend_from_slice(&10u32.to_le_bytes());
    body.extend_from_slice(&vp8x);
    body.extend_from_slice(b"ANMF");
    body.extend_from_slice(&(anmf.len() as u32).to_le_bytes());
    body.extend_from_slice(&anmf);
    let mut webp = b"RIFF".to_vec();
    webp.extend_from_slice(&(body.len() as u32).to_le_bytes());
    webp.extend_from_slice(&body);
    let err = decode_rgba_simd(&webp, DetectedFormat::WebP, 64_000).unwrap_err();
    assert!(
        err.contains("exceeds"),
        "expected guard_webp error, got: {err}"
    );

    // 2. GIF structural walker ignores 0x21 0xFE inside LZW image sub-block, flags real comment ext.
    let mut gif_lzw = b"GIF89a".to_vec();
    gif_lzw.extend_from_slice(&[1, 0, 1, 0, 0x00, 0, 0]); // LSD without GCT
    gif_lzw.extend_from_slice(&[0x2C, 0, 0, 0, 0, 1, 0, 1, 0, 0x00]); // Image descriptor
    gif_lzw.push(2); // LZW min code size
    gif_lzw.extend_from_slice(&[2, 0x21, 0xFE, 0]); // sub-block containing 0x21 0xFE + terminator
    gif_lzw.push(0x3B); // trailer
    assert!(!has_privacy_metadata(&gif_lzw, DetectedFormat::Gif));

    let mut gif_comment = b"GIF89a".to_vec();
    gif_comment.extend_from_slice(&[1, 0, 1, 0, 0x00, 0, 0]);
    gif_comment.extend_from_slice(&[0x21, 0xFE, 2, b'h', b'i', 0, 0x3B]);
    assert!(has_privacy_metadata(&gif_comment, DetectedFormat::Gif));

    // 3. cloud_query last-wins aligns with delivery.rs qget.
    let cfg = CloudProcessConfig::default();
    let s = parse_cloud_query_str("w=100&w=200&fit=cover", &cfg)
        .unwrap()
        .unwrap();
    assert_eq!(s.options.width.map(|n| n.get()), Some(200));
    let s2 = parse_cloud_query([("w", ""), ("w", "150")], &cfg)
        .unwrap()
        .unwrap();
    assert_eq!(s2.options.width.map(|n| n.get()), Some(150));

    // 4. WatermarkPosition::parse_loose zero-alloc matching.
    assert_eq!(
        WatermarkPosition::parse_loose(" TOP_LEFT "),
        Some(WatermarkPosition::TopLeft)
    );
    assert_eq!(
        WatermarkPosition::parse_loose("bottom-right"),
        Some(WatermarkPosition::BottomRight)
    );
    assert_eq!(WatermarkPosition::parse_loose("diagonal"), None);

    // 5. PNG opaque header opacity preserved and native JPEG/PNG EXIF+ICC embed works.
    let fake_icc = b"FAKE_ICC_PROFILE_BYTES_1234567890";
    let raw_tiff = [
        b'I', b'I', 42, 0, 8, 0, 0, 0, 1, 0, 0x0F, 0x01, 2, 0, 5, 0, 0, 0, 26, 0, 0, 0, 0, 0, 0, 0,
        b'T', b'e', b's', b't', 0,
    ];
    let img = RgbaImage::from_pixel(16, 16, Rgba([40, 80, 120, 255]));
    for (of, df) in [
        (OutputFormat::Jpeg, DetectedFormat::Jpeg),
        (OutputFormat::Png, DetectedFormat::Png),
    ] {
        let enc = encode_rgba(&img, of, 82, Some(fake_icc), Some(&raw_tiff)).unwrap();
        let meta = inspect_container_meta(&enc, df, true);
        assert_eq!(meta.icc.as_deref(), Some(fake_icc.as_slice()), "{df:?}");
        assert!(meta.raw_exif.is_some(), "{df:?}");
    }
}

#[tokio::test]
async fn engine_large_passthrough_bounded_inline_and_offload_parity() {
    use omi_media::{MediaEngine, MediaEngineConfig};

    let splice_png_before_iend = |png: &[u8], extra: &[u8]| {
        let mut out = Vec::with_capacity(png.len() + extra.len());
        out.extend_from_slice(&png[..png.len() - 12]);
        out.extend_from_slice(extra);
        out.extend_from_slice(&png[png.len() - 12..]);
        out
    };
    let mut big_chunk = Vec::with_capacity(12 + 600_000);
    big_chunk.extend_from_slice(&600_000u32.to_be_bytes());
    big_chunk.extend_from_slice(b"zPad"); // ancillary chunk; skipped in O(1)
    big_chunk.resize(big_chunk.len() + 600_000 + 4, 0);

    let img = RgbaImage::from_pixel(16, 12, Rgba([10, 20, 30, 255]));
    let small_png = encode_rgba(&img, OutputFormat::Png, 85, None, None).unwrap();
    let engine = MediaEngine::default();
    let opts = TransformOptions::default();

    // 1. Clean >512 KiB PNG -> inline zero-copy passthrough.
    let big_png = splice_png_before_iend(&small_png, &big_chunk);
    assert!(big_png.len() > (512 << 10));
    let o1 = engine
        .process_bytes(Bytes::from(big_png.clone()), opts.clone())
        .await
        .unwrap();
    assert!(!o1.output_rewritten && (o1.width, o1.height) == (16, 12) && o1.exif.is_empty());

    // 2. >512 KiB PNG with >1,024 chunks -> safely offloads to spawn_blocking with identical result.
    let mut many_chunks = Vec::with_capacity(1_200 * 12);
    for _ in 0..1_200 {
        many_chunks.extend_from_slice(&0u32.to_be_bytes());
        many_chunks.extend_from_slice(b"zPad");
        many_chunks.extend_from_slice(&0u32.to_be_bytes());
    }
    let flood_png = splice_png_before_iend(&big_png, &many_chunks);
    let o2 = engine
        .process_bytes(Bytes::from(flood_png), opts.clone())
        .await
        .unwrap();
    assert!(!o2.output_rewritten && (o2.width, o2.height) == (16, 12));

    // 3. >512 KiB PNG with EXIF orient=6 -> offloads & returns swapped dims + parsed EXIF.
    let tiff = tiff_with_orientation(6);
    let exif_png = encode_rgba(&img, OutputFormat::Png, 85, None, Some(&tiff)).unwrap();
    let big_exif_png = splice_png_before_iend(&exif_png, &big_chunk);
    let o3 = engine
        .process_bytes(Bytes::from(big_exif_png), opts.clone())
        .await
        .unwrap();
    assert!(
        !o3.output_rewritten
            && (o3.width, o3.height) == (12, 16)
            && o3.exif.get("Orientation").and_then(|v| v.as_u64()) == Some(6)
    );

    // 4. Clean >512 KiB JPEG -> inline passthrough; 0xFF-fill flood & EXIF -> offload with parity.
    let small_jpg = encode_rgba(&img, OutputFormat::Jpeg, 90, None, None).unwrap();
    let mut big_jpg = small_jpg.clone();
    big_jpg.resize(600_000, 0);
    let o4 = engine
        .process_bytes(Bytes::from(big_jpg), opts.clone())
        .await
        .unwrap();
    assert!(!o4.output_rewritten && (o4.width, o4.height) == (16, 12) && o4.exif.is_empty());

    let mut fill_jpg = Vec::with_capacity(small_jpg.len() + 601_500);
    fill_jpg.extend_from_slice(&small_jpg[..2]);
    fill_jpg.resize(2 + 1_500, 0xFF);
    fill_jpg.extend_from_slice(&small_jpg[2..]);
    fill_jpg.resize(602_000, 0);
    let o5 = engine
        .process_bytes(Bytes::from(fill_jpg), opts.clone())
        .await
        .unwrap();
    assert!(!o5.output_rewritten && (o5.width, o5.height) == (16, 12));

    let mut big_exif_jpg = encode_rgba(&img, OutputFormat::Jpeg, 90, None, Some(&tiff)).unwrap();
    big_exif_jpg.resize(600_000, 0);
    let o6 = engine
        .process_bytes(Bytes::from(big_exif_jpg), opts.clone())
        .await
        .unwrap();
    assert!(
        !o6.output_rewritten
            && (o6.width, o6.height) == (12, 16)
            && o6.exif.get("Orientation").and_then(|v| v.as_u64()) == Some(6)
    );

    // 5. >512 KiB PNG exceeding max_pixels is rejected immediately with PixelLimitExceeded.
    let tiny = MediaEngine::new(MediaEngineConfig {
        max_pixels: 100,
        ..Default::default()
    });
    let err = tiny
        .process_bytes(Bytes::from(big_png), opts)
        .await
        .unwrap_err();
    assert!(err.is_pixel_limit_exceeded(), "unexpected err: {err:?}");
}
