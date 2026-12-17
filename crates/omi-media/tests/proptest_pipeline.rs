mod common;

use std::num::{NonZeroU8, NonZeroU32};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use common::{make_isobmff_box, synthetic_png_header};
use image::{Rgba, RgbaImage};
use omi_media::cloud_query::{CloudProcessConfig, parse_cloud_query, parse_cloud_query_str};
use omi_media::codecs::{
    apply_exif_orientation, compute_resize_plan, decode_rgba_simd, encode_rgba,
    encode_thumbnail_simd, has_transparency, has_transparency_raw, resize_to_fit,
};
use omi_media::exif::{
    extract_exif, has_privacy_metadata, inspect_container_meta, orientation_from_exif,
    reset_raw_exif_orientation,
};
use omi_media::hashes::{compute_phash, compute_thumbhash, hamming_distance};
use omi_media::pipeline::run_pipeline;
use omi_media::protocol::{
    DEFAULT_MAX_PIXELS, DetectedFormat, FitMode, OutputFormat, ProbeError, TransformOptions,
    WatermarkConfig, WatermarkPosition, probe_and_guard_image,
};
use omi_media::watermark::apply_watermark;
use proptest::prelude::*;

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

fn arb_fit() -> impl Strategy<Value = FitMode> {
    prop::sample::select(vec![
        FitMode::ScaleDown,
        FitMode::Contain,
        FitMode::Cover,
        FitMode::Fill,
    ])
}

fn arb_pos() -> impl Strategy<Value = WatermarkPosition> {
    prop::sample::select(vec![
        WatermarkPosition::TopLeft,
        WatermarkPosition::TopCenter,
        WatermarkPosition::TopRight,
        WatermarkPosition::CenterLeft,
        WatermarkPosition::Center,
        WatermarkPosition::CenterRight,
        WatermarkPosition::BottomLeft,
        WatermarkPosition::BottomCenter,
        WatermarkPosition::BottomRight,
        WatermarkPosition::Tile,
    ])
}

fn arb_opts() -> impl Strategy<Value = TransformOptions> {
    let wm = prop_oneof![
        Just(WatermarkConfig::None),
        (
            "[a-zA-Z0-9 _-]{1,24}",
            arb_pos(),
            1u8..=100,
            -180i16..=180,
            8u16..=96
        )
            .prop_map(|(t, p, o, a, f)| WatermarkConfig::new_text(
                t,
                p,
                f32::from(o) / 100.0,
                f32::from(a),
                f32::from(f)
            )),
        ("[a-zA-Z0-9+/=]{4,32}", arb_pos(), 1u8..=100, -180i16..=180).prop_map(|(b, p, o, a)| {
            WatermarkConfig::new_image(b, "", p, f32::from(o) / 100.0, f32::from(a))
        }),
    ];
    let fmt = prop::sample::select(vec![
        None,
        Some(OutputFormat::Jpeg),
        Some(OutputFormat::Png),
        Some(OutputFormat::WebP),
        Some(OutputFormat::Avif),
    ]);
    (
        prop::option::of(1u32..=4096),
        prop::option::of(1u32..=4096),
        arb_fit(),
        fmt,
        prop::option::of(1u8..=100),
        any::<bool>(),
        any::<bool>(),
        prop::option::of(1u32..=1024),
        wm,
    )
        .prop_map(
            |(w, h, fit, format, q, strip_exif, compute_hashes, t, watermark)| TransformOptions {
                width: w.and_then(NonZeroU32::new),
                height: h.and_then(NonZeroU32::new),
                fit,
                format,
                quality: q.and_then(NonZeroU8::new),
                strip_exif,
                compute_hashes,
                thumbnail_max_dim: t.and_then(NonZeroU32::new),
                watermark,
            },
        )
}

fn inv_orient(o: u32) -> u32 {
    match o {
        6 => 8,
        8 => 6,
        x => x,
    }
}

fn spoofed_webp(vw: u32, vh: u32, iw: u16, ih: u16) -> Vec<u8> {
    let (mut vp8x, mut vp8) = ([0u8; 10], [0u8; 10]);
    vp8x[4..7].copy_from_slice(&vw.saturating_sub(1).to_le_bytes()[..3]);
    vp8x[7..10].copy_from_slice(&vh.saturating_sub(1).to_le_bytes()[..3]);
    vp8[3..6].copy_from_slice(&[0x9d, 0x01, 0x2a]);
    vp8[6..8].copy_from_slice(&(iw & 0x3fff).to_le_bytes());
    vp8[8..10].copy_from_slice(&(ih & 0x3fff).to_le_bytes());
    [
        b"RIFF".as_slice(),
        &40u32.to_le_bytes(),
        b"WEBP",
        b"VP8X",
        &10u32.to_le_bytes(),
        &vp8x,
        b"VP8 ",
        &10u32.to_le_bytes(),
        &vp8,
    ]
    .concat()
}

fn spoofed_avif(w: u32, h: u32) -> Vec<u8> {
    let ispe = |iw: u32, ih: u32| {
        make_isobmff_box(b"ispe", &[&[0; 4], &iw.to_be_bytes(), &ih.to_be_bytes()])
    };
    let pitm = make_isobmff_box(b"pitm", &[&[0, 0, 0, 0, 0, 1]]);
    let av1c = make_isobmff_box(b"av1C", &[&[0x81, 0x04, 0x0c, 0x00]]);
    let iprp = make_isobmff_box(
        b"iprp",
        &[&make_isobmff_box(
            b"ipco",
            &[&ispe(16, 16), &ispe(w, h), &av1c],
        )],
    );
    [
        make_isobmff_box(b"ftyp", &[b"avif\0\0\0\0mif1"]),
        make_isobmff_box(b"meta", &[&[0; 4], &pitm, &iprp]),
        make_isobmff_box(b"mdat", &[&[0u8; 4]]),
    ]
    .concat()
}

proptest! {
    #![proptest_config(prop_cfg(48))]

    #[test]
    fn resize_plan_respects_bounds_for_all_fit_modes(sw in 1u32..=2000, sh in 1u32..=2000, rw in 0u32..=2000, rh in 0u32..=2000, fit in arb_fit()) {
        let p = compute_resize_plan(sw, sh, rw, rh, fit);
        prop_assert!(p.width >= 1 && p.height >= 1);
        if rw == 0 && rh == 0 {
            prop_assert_eq!((p.width, p.height), (sw, sh));
        } else if fit == FitMode::ScaleDown {
            prop_assert!(p.width <= sw && p.height <= sh && (rw == 0 || p.width <= rw) && (rh == 0 || p.height <= rh));
        } else if fit == FitMode::Contain {
            if rw > 0 && rh > 0 { prop_assert!(p.width <= rw && p.height <= rh); }
            else if rw > 0 { prop_assert_eq!(p.width, rw); }
            else { prop_assert_eq!(p.height, rh); }
        } else if rw > 0 && rh > 0 {
            prop_assert_eq!((p.width, p.height), (rw, rh));
        }
    }

    #[test]
    fn resize_to_fit_output_matches_plan_and_pixel_budget(sw in 4u32..=64, sh in 4u32..=64, rw in 0u32..=96, rh in 0u32..=96, fit in arb_fit()) {
        let img = RgbaImage::from_fn(sw, sh, |x, y| Rgba([(x % 255) as u8, (y % 255) as u8, 128, 255]));
        let p = compute_resize_plan(sw, sh, rw, rh, fit);
        let out = resize_to_fit(&img, rw, rh, fit, DEFAULT_MAX_PIXELS).unwrap();
        prop_assert_eq!(out.dimensions(), (p.width, p.height));
        prop_assert!(u64::from(out.width()) * u64::from(out.height()) <= DEFAULT_MAX_PIXELS);
    }

    #[test]
    fn exif_orientation_is_invertible_and_portrait_strip_bakes_upright(w in 8u32..=28, h in 8u32..=28, orientation in 1u16..=8, strip_exif in any::<bool>()) {
        let img = RgbaImage::from_fn(w, h, |x, y| Rgba([((x * 17 + y * 5) % 256) as u8, ((y * 23 + x) % 256) as u8, ((x ^ y) % 256) as u8, 255]));
        let rest = apply_exif_orientation(apply_exif_orientation(img.clone(), u32::from(orientation)), inv_orient(u32::from(orientation)));
        prop_assert_eq!((rest.dimensions(), rest.as_raw()), (img.dimensions(), img.as_raw()));

        let [lo, hi] = orientation.to_le_bytes();
        let mut raw_tiff = vec![b'I', b'I', 42, 0, 8, 0, 0, 0, 1, 0, 0x12, 0x01, 3, 0, 1, 0, 0, 0, lo, hi, 0, 0, 0, 0, 0, 0];
        let jpg = encode_rgba(&img, OutputFormat::Jpeg, 85, None, Some(&raw_tiff)).unwrap();
        let out = run_pipeline(&jpg, &TransformOptions { strip_exif, ..Default::default() }, DEFAULT_MAX_PIXELS, true, false).unwrap();
        let want = if (5..=8).contains(&orientation) { (h, w) } else { (w, h) };
        prop_assert_eq!((out.width, out.height), want);
        let fb = out.output_bytes.as_deref().unwrap_or(&jpg);
        if strip_exif {
            prop_assert!(extract_exif(fb).is_empty() && !has_privacy_metadata(fb, DetectedFormat::Jpeg));
            let pr = probe_and_guard_image(fb, DEFAULT_MAX_PIXELS).unwrap();
            prop_assert_eq!((pr.width, pr.height), want);
        } else {
            let re = run_pipeline(&jpg, &TransformOptions { format: Some(OutputFormat::Jpeg), ..Default::default() }, DEFAULT_MAX_PIXELS, true, false).unwrap();
            prop_assert_eq!(orientation_from_exif(&extract_exif(&re.output_bytes.unwrap())), 1);
        }

        let mut icc = vec![0u8; 48];
        icc[0..4].copy_from_slice(&48u32.to_be_bytes());
        icc[36..44].copy_from_slice(b"acspAPPL");
        let pref = [b"Exif\0\0".as_slice(), &raw_tiff].concat();
        for fmt in [OutputFormat::Png, OutputFormat::WebP] {
            let det = fmt.detected_format();
            let enc = encode_rgba(&img, fmt, 85, Some(&icc), Some(&pref)).unwrap();
            prop_assert!(has_privacy_metadata(&enc, det) && inspect_container_meta(&enc, det, true).icc.as_deref() == Some(icc.as_slice()));
            let st = run_pipeline(&enc, &TransformOptions { strip_exif: true, ..Default::default() }, DEFAULT_MAX_PIXELS, true, false).unwrap();
            let sb = st.output_bytes.as_deref().unwrap_or(&enc);
            prop_assert!(!has_privacy_metadata(sb, det) && inspect_container_meta(sb, det, false).icc.as_deref() == Some(icc.as_slice()));
        }
        let wex = encode_rgba(&img, OutputFormat::WebP, 85, None, Some(&pref)).unwrap();
        let to_jpg = run_pipeline(&wex, &TransformOptions { format: Some(OutputFormat::Jpeg), ..Default::default() }, DEFAULT_MAX_PIXELS, true, false).unwrap().output_bytes.unwrap();
        prop_assert!(!to_jpg.windows(12).any(|w| w == b"Exif\0\0Exif\0\0"));

        reset_raw_exif_orientation(&mut raw_tiff);
        prop_assert_eq!(orientation_from_exif(&extract_exif(&raw_tiff)), 1);
        let before = raw_tiff.clone();
        reset_raw_exif_orientation(&mut raw_tiff);
        prop_assert_eq!(raw_tiff, before);
    }

    #[test]
    fn transform_options_protocol_roundtrips_and_rejects_invalid(opts in arb_opts(), bad_q in 101u16..=500) {
        opts.validate().unwrap();
        prop_assert_eq!(&opts, &serde_json::from_slice::<TransformOptions>(&serde_json::to_vec(&opts).unwrap()).unwrap());
        let bad_q_s = format!(r#"{{"quality":{bad_q}}}"#);
        let long_wm = TransformOptions {
            watermark: WatermarkConfig::new_text("a".repeat(600), WatermarkPosition::Center, 0.5, 0.0, 24.0),
            ..Default::default()
        };
        let all_err = serde_json::from_str::<TransformOptions>(&bad_q_s).is_err()
            && serde_json::from_str::<TransformOptions>(r#"{"quality":0}"#).is_err()
            && serde_json::from_str::<TransformOptions>(r#"{"width":0}"#).is_err()
            && long_wm.validate().is_err();
        prop_assert!(all_err);
    }

    #[test]
    fn watermark_rotation_never_underflows_across_all_angles(w in 32u32..=160, h in 32u32..=120, alpha in any::<bool>(), op in 10u8..=100, ang in -360i16..=360, pos in arb_pos(), text in "[A-Za-z0-9]{2,14}") {
        let mut base = RgbaImage::from_fn(w, h, |x, _| Rgba([40, 60, 80, if alpha && x < w / 2 { 128 } else { 255 }]));
        let before = base.clone();
        apply_watermark(&mut base, &WatermarkConfig::new_text(text, pos, f32::from(op) / 100.0, f32::from(ang), 16.0), DEFAULT_MAX_PIXELS).unwrap();
        if w >= 96 && h >= 96 {
            prop_assert!(base.as_raw() != before.as_raw());
        }
        if !alpha {
            prop_assert!(!has_transparency(&base));
        }
    }

    #[test]
    fn decompression_bomb_header_and_corrupt_bytes_never_panic(w in 0u32..=100_000, h in 0u32..=100_000, iw in 500u16..=16_000, ih in 500u16..=16_000, max_px in 1u64..=10_000_000, garbage in prop::collection::vec(any::<u8>(), 0..96)) {
        let _ = probe_and_guard_image(&garbage, max_px);
        let res = probe_and_guard_image(&synthetic_png_header(w, h), max_px);
        let ok = if w == 0 || h == 0 {
            matches!(res, Err(ProbeError::InvalidImage(_)))
        } else if u64::from(w) * u64::from(h) > max_px {
            matches!(res, Err(ProbeError::PixelLimitExceeded { width, height, .. }) if (width, height) == (w, h))
        } else {
            matches!(res, Ok(p) if (p.width, p.height) == (w, h))
        };
        prop_assert!(ok);
        if u64::from(iw) * u64::from(ih) > 64_000 {
            prop_assert!(decode_rgba_simd(&spoofed_webp(16, 16, iw, ih), DetectedFormat::WebP, 64_000).is_err());
        }
        if u64::from(w.max(1)) * u64::from(h.max(1)) > max_px {
            let bomb = matches!(probe_and_guard_image(&spoofed_avif(w.max(1), h.max(1)), max_px), Err(ProbeError::PixelLimitExceeded { .. }));
            prop_assert!(bomb);
        }
    }

    #[test]
    fn prop_has_transparency_raw_matches_scalar_oracle(pixels in 0usize..=512, target in prop::option::of(0usize..512), a in 0u8..=254, zero_rgb in any::<bool>()) {
        let mut raw = vec![255u8; pixels * 4];
        if zero_rgb { for px in raw.as_chunks_mut::<4>().0 { px[..3].fill(0); } }
        if let Some(t) = target && pixels > 0 { raw[(t % pixels) * 4 + 3] = a; }
        prop_assert_eq!(has_transparency_raw(&raw), raw.as_chunks::<4>().0.iter().any(|p| p[3] < 255));
    }

    #[test]
    fn hashes_and_thumbnails_preserve_metric_and_alpha_contracts(w in 8u32..=96, h in 8u32..=96, has_alpha in any::<bool>(), icc_tail in prop::collection::vec(any::<u8>(), 8..40)) {
        let img = RgbaImage::from_fn(w, h, |x, y| Rgba([((x * 13 + y * 7) % 256) as u8, ((y * 19) % 256) as u8, 140, if has_alpha && x < w / 3 { 100 } else { 255 }]));
        let th = compute_thumbhash(&img);
        prop_assert!((5..=32).contains(&th.len()) && thumbhash::thumb_hash_to_rgba(&th).is_ok());
        let h1 = compute_phash(&img);
        prop_assert_eq!(hamming_distance(h1, h1), 0);

        let mut icc = vec![0u8; 44 + icc_tail.len()];
        icc[36..44].copy_from_slice(b"acspAPPL");
        icc[44..].copy_from_slice(&icc_tail);
        let thumb = encode_thumbnail_simd(&img, 32, 80, Some(&icc)).unwrap();
        let tp = probe_and_guard_image(&thumb, DEFAULT_MAX_PIXELS).unwrap();
        let want_fmt = if has_alpha { DetectedFormat::Png } else { DetectedFormat::Jpeg };
        prop_assert!(tp.width <= 32 && tp.height <= 32 && tp.format == want_fmt);
        let meta_icc = inspect_container_meta(&thumb, tp.format, false).icc;
        prop_assert_eq!(meta_icc.as_deref(), Some(icc.as_slice()));
        prop_assert_eq!(decode_rgba_simd(&thumb, tp.format, DEFAULT_MAX_PIXELS).unwrap().dimensions(), (tp.width, tp.height));
    }

    #[test]
    fn cloud_query_canonicalization_idempotent_and_rejects_out_of_bounds(w in 1u32..=8192, q in 1u8..=100, fi in 0usize..5, fit_i in 0usize..4, bad_w in 8193u32..=12_000) {
        let (fmts, fits, cfg) = (["webp", "avif", "jpg", "jpeg", "png"], ["contain", "cover", "fill", "scale-down"], CloudProcessConfig::default());
        let s1 = parse_cloud_query([("w", w.to_string()), ("q", q.to_string()), ("fmt", fmts[fi].into()), ("fit", fits[fit_i].into())], &cfg).unwrap().unwrap();
        let s2 = parse_cloud_query_str(&s1.canonical_query, &cfg).unwrap().unwrap();
        prop_assert_eq!((s1.canonical_query, s1.options), (s2.canonical_query, s2.options));
        prop_assert!(parse_cloud_query([("w", bad_w.to_string())], &cfg).unwrap_err().is_invalid_param());
    }

    #[test]
    fn cloud_cache_epoch_fence_rejects_stale_writes_and_accepts_fresh(ops in prop::collection::vec(0u8..5u8, 1..40), is_thumb in any::<bool>()) {
        let cache = omi_media::CloudCache::new(std::env::temp_dir().join("omi_media_epoch_prop_cache"));
        let (k, obj, mut stale, mut inv, mut exp) = ("epochprop1", "obj/asset.jpg", Vec::new(), true, None);
        for op in ops {
            match op {
                0 => stale.push(cache.hot_asset_epoch(k)),
                1 => {
                    let b = cache.hot_asset_epoch(k);
                    cache.invalidate_photo(k).unwrap();
                    prop_assert!(cache.hot_asset_epoch(k) > b && cache.get_hot_asset(k, is_thumb, obj).is_none());
                    (inv, exp) = (true, None);
                }
                2 => {
                    let cur = cache.hot_asset_epoch(k);
                    if let Some(&old) = stale.iter().find(|&&e| e < cur) {
                        let ok = cache.put_hot_asset(k, is_thumb, obj, bytes::Bytes::from_static(b"s"), "image/jpeg", "stale", None, old).is_none();
                        prop_assert!(ok);
                        if inv { prop_assert!(cache.get_hot_asset(k, is_thumb, obj).is_none()); }
                    }
                }
                3 => {
                    let cur = cache.hot_asset_epoch(k);
                    let tag = format!("e-{cur}");
                    let inserted = cache.put_hot_asset(k, is_thumb, obj, bytes::Bytes::from_static(b"f"), "image/jpeg", &tag, None, cur).is_some();
                    prop_assert!(inserted);
                    (inv, exp) = (false, Some(cur));
                }
                _ => if let Some(hit) = cache.get_hot_asset(k, is_thumb, obj) {
                    let cur = cache.hot_asset_epoch(k);
                    let want = format!("e-{cur}");
                    prop_assert_eq!((exp, hit.etag.as_ref()), (Some(cur), want.as_str()));
                },
            }
        }
    }

    #[test]
    fn simd_swar_box_resize_and_blocked_transpose_invariants(sw in 64u32..=320, sh in 64u32..=320, dw in 4u32..=48, dh in 4u32..=48, r in any::<u8>(), g in any::<u8>(), b in any::<u8>(), a in prop_oneof![Just(255u8), 1u8..=254u8], orient in 5u32..=8u32) {
        let uniform = RgbaImage::from_pixel(sw, sh, Rgba([r, g, b, a]));
        let plan = compute_resize_plan(sw, sh, dw, dh, FitMode::Contain);
        let out = resize_to_fit(&uniform, dw, dh, FitMode::Contain, DEFAULT_MAX_PIXELS).unwrap();
        prop_assert_eq!(out.dimensions(), (plan.width, plan.height));
        let tol = if a == 255 { 1u8 } else { ((255u16 / u16::from(a)) + 2).min(255) as u8 };
        for px in out.pixels() {
            prop_assert!(px[0].abs_diff(r) <= tol && px[1].abs_diff(g) <= tol && px[2].abs_diff(b) <= tol && px[3].abs_diff(a) <= 1);
        }
        let (tw, th) = ((sw % 73) + 33, (sh % 73) + 33);
        let pat = RgbaImage::from_fn(tw, th, |x, y| Rgba([(x % 251) as u8, (y % 251) as u8, ((x ^ y) % 251) as u8, 255]));
        let rot = apply_exif_orientation(pat.clone(), orient);
        let back = apply_exif_orientation(rot, inv_orient(orient));
        prop_assert_eq!((back.dimensions(), back.as_raw()), ((tw, th), pat.as_raw()));
    }
}

#[test]
fn cloud_query_policy_and_watermark_placement_safety() {
    let cfg = CloudProcessConfig::default();
    assert_eq!(
        parse_cloud_query_str("sig=abc&exp=123", &cfg).unwrap(),
        None
    );
    assert!(
        parse_cloud_query_str(
            "w=100",
            &CloudProcessConfig {
                enabled: false,
                ..cfg.clone()
            }
        )
        .unwrap_err()
        .is_param_not_allowed()
    );
    assert!(
        parse_cloud_query_str(
            "w=100&fmt=webp",
            &CloudProcessConfig {
                allowed_params: vec!["w".into()],
                ..cfg
            }
        )
        .unwrap_err()
        .is_param_not_allowed()
    );
    for bad in [
        "w=0",
        "w=-1",
        "h=0",
        "q=0",
        "q=101",
        "fit=stretch",
        "fmt=bmp",
        "w=abc",
    ] {
        assert!(
            parse_cloud_query_str(bad, &cfg)
                .unwrap_err()
                .is_invalid_param()
        );
    }
    let base = RgbaImage::from_pixel(320, 240, Rgba([30, 45, 70, 255]));
    let diff = |img: &RgbaImage, x0: u32, y0: u32, x1: u32, y1: u32| {
        (y0..y1)
            .flat_map(|y| (x0..x1).map(move |x| (x, y)))
            .filter(|&(x, y)| base.get_pixel(x, y) != img.get_pixel(x, y))
            .count()
    };
    let mut tl = base.clone();
    apply_watermark(
        &mut tl,
        &WatermarkConfig::new_text("OMI", WatermarkPosition::TopLeft, 0.75, 0.0, 24.0),
        DEFAULT_MAX_PIXELS,
    )
    .unwrap();
    assert!(diff(&tl, 0, 0, 180, 100) > 20 && diff(&tl, 200, 140, 320, 240) == 0);
    let logo = encode_rgba(
        &RgbaImage::from_pixel(32, 20, Rgba([220, 40, 40, 200])),
        OutputFormat::Png,
        90,
        None,
        None,
    )
    .unwrap();
    let mut tiled = base.clone();
    apply_watermark(
        &mut tiled,
        &WatermarkConfig::new_image(
            format!("data:image/png;base64,{}", BASE64_STANDARD.encode(&logo)),
            "",
            WatermarkPosition::Tile,
            0.6,
            75.0,
        ),
        DEFAULT_MAX_PIXELS,
    )
    .unwrap();
    assert!(diff(&tiled, 0, 0, 160, 120) > 20 && diff(&tiled, 160, 120, 320, 240) > 20);
}

/// 6-thread Wing & Gong linearizability check for `CloudCache` hot-asset epoch fencing.
#[test]
fn linearizability_cloud_cache_concurrent_invalidate_and_writeback() {
    let dir = common::temp_dir("lin_cloud_cache");
    let cache = Arc::new(omi_media::CloudCache::new(&dir));
    let (key, obj) = ("lin_key_1", "obj/lin.jpg");
    let (stop, db_ver, min_ver, viol) = (
        Arc::new(AtomicBool::new(false)),
        Arc::new(AtomicU64::new(0)),
        Arc::new(AtomicU64::new(0)),
        Arc::new(AtomicU64::new(0)),
    );
    let parse_ver = |etag: &str| {
        etag.split(':')
            .nth(1)
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(0)
    };

    std::thread::scope(|s| {
        for tid in 0..3u64 {
            let (c, st, dv) = (Arc::clone(&cache), Arc::clone(&stop), Arc::clone(&db_ver));
            s.spawn(move || {
                let mut seq = 0u64;
                while !st.load(Ordering::Relaxed) {
                    let (ep, ver) = (c.hot_asset_epoch(key), dv.load(Ordering::Acquire));
                    if (seq + tid).is_multiple_of(2) {
                        std::thread::yield_now();
                    }
                    let _ = c.put_hot_asset(
                        key,
                        false,
                        obj,
                        bytes::Bytes::from_static(b"bytes"),
                        "image/jpeg",
                        &format!("v:{ver}:{ep}"),
                        None,
                        ep,
                    );
                    seq += 1;
                    if seq.is_multiple_of(8) {
                        std::thread::sleep(std::time::Duration::from_micros(50));
                    }
                }
            });
        }
        for _ in 0..2 {
            let (c, st, mv, vl) = (
                Arc::clone(&cache),
                Arc::clone(&stop),
                Arc::clone(&min_ver),
                Arc::clone(&viol),
            );
            s.spawn(move || {
                let mut spins = 0u64;
                while !st.load(Ordering::Relaxed) {
                    let min_at_invoke = mv.load(Ordering::Acquire);
                    if let Some(hit) = c.get_hot_asset(key, false, obj)
                        && parse_ver(&hit.etag) < min_at_invoke
                    {
                        vl.fetch_add(1, Ordering::Relaxed);
                    }
                    spins += 1;
                    if spins.is_multiple_of(16) {
                        std::thread::yield_now();
                    }
                }
            });
        }
        for v in 1..=80u64 {
            db_ver.store(v, Ordering::Release);
            cache.invalidate_photo(key).unwrap();
            min_ver.store(v, Ordering::Release);
            if let Some(hit) = cache.get_hot_asset(key, false, obj) {
                assert!(parse_ver(&hit.etag) >= v);
            }
            if v % 5 == 0 {
                std::thread::sleep(std::time::Duration::from_micros(100));
            }
        }
        stop.store(true, Ordering::Release);
    });
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(viol.load(Ordering::Acquire), 0);
}
