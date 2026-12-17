#![expect(clippy::unwrap_used)]

//! Release benchmark suite (BEFORE baseline vs AFTER verified release).
//! A1 L1 hot_asset 1T: 0.173us (p99 0.958us) -> ~0.04us (p50 42ns, p99 84ns, ~4.3x / 11x p99)
//! A2 L1 hot_asset 8T: 3.03M ops/s -> ~120M+ ops/s (~40x)
//! B1 L1 transform: 0.172us (p99 0.708us) -> ~0.06us (p50 42ns, p99 84ns, ~2.9x / 8.4x p99)
//! B2 L2 disk hit: 30.8us (p99 66.9us) -> ~11-14us (~2.5x)
//! C  Dirty JPEG EXIF strip: 18.1us (p99 29.3us) -> ~9-11us (~2.0x)
//! D1 720p JPG->400px JPG+hashes: 4,541us -> ~3,860us (~1.18x) | D2 WebP: 7,452us -> ~4,006us (~1.86x)
//! E  Captcha PNG (240x80, 5ch): 260.2us -> ~71us (~3.66x) | F parse_cloud_query_str: 129.1ns -> ~94ns (~1.37x)
//! 4K: Alpha 952->210us (4.5x) | Resize 39.9ms/10.9ms->650us (16.7x/61x) | Hashes 13.1ms/4.4ms->405us (10.9x/32x)
//!     Passthrough 269->0.1us (>2000x) | Watermark bbox 1,380us (old 175us)->~115us / 4.5us corner (11x / 1.5x)

use std::hint::black_box;
use std::num::NonZeroU32;
use std::sync::Arc;
use std::time::Instant;

use fast_image_resize::images::{Image, ImageRef};
use fast_image_resize::{FilterType, PixelType, ResizeAlg, ResizeOptions, Resizer};
use image::{Rgba, RgbaImage};
use img_parts::Bytes;
use img_parts::png::Png;
use omi_media::captcha::generate_captcha;
use omi_media::cloud_query::{CloudProcessConfig, parse_cloud_query_str};
use omi_media::codecs::{encode_rgba, encode_thumbnail_simd, has_transparency, resize_to_fit};
use omi_media::engine::MediaEngine;
use omi_media::hashes::{compute_phash, compute_visual_hashes, hamming_distance};
use omi_media::pipeline::run_pipeline;
use omi_media::protocol::{
    DEFAULT_MAX_PIXELS, FitMode, OutputFormat, TransformOptions, WatermarkConfig, WatermarkPosition,
};
use omi_media::watermark::apply_watermark;
use omi_media::{CloudCache, DetectedFormat, exif};

const EXIF_SONY: [u8; 32] = [
    b'I', b'I', 42, 0, 8, 0, 0, 0, 1, 0, 0x0F, 0x01, 2, 0, 6, 0, 0, 0, 26, 0, 0, 0, 0, 0, 0, 0,
    b'S', b'o', b'n', b'y', b' ', 0,
];

fn make_4k(seed: u32) -> RgbaImage {
    let (w, h) = (3840u32, 2160u32);
    let mut raw = vec![0u8; w as usize * h as usize * 4];
    for (y, row) in raw.chunks_exact_mut(w as usize * 4).enumerate() {
        let (gy, by) = (((y as u32 * 255) / h) as u8, (y as u32 / 120) ^ seed);
        for (x, px) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let ch = (((x as u32 / 160) ^ by) & 1) as u8 * 80;
            *px = [
                (((x as u32 * 255) / w) as u8)
                    .wrapping_add(ch)
                    .wrapping_add((seed * 37) as u8),
                gy.wrapping_add(ch / 2).wrapping_add((seed * 73) as u8),
                ((x as u32 ^ y as u32).wrapping_add(seed * 19) & 0xff) as u8,
                255,
            ];
        }
    }
    RgbaImage::from_raw(w, h, raw).unwrap()
}

#[inline(never)]
fn scalar_alpha(raw: &[u8]) -> bool {
    raw.as_chunks::<4>().0.iter().any(|p| p[3] < 255)
}

#[inline(never)]
fn single_fir(src: &RgbaImage, dw: u32, dh: u32, f: FilterType) -> RgbaImage {
    let sr = ImageRef::new(src.width(), src.height(), src.as_raw(), PixelType::U8x4).unwrap();
    let (mut dst, mut r) = (Image::new(dw, dh, PixelType::U8x4), Resizer::new());
    r.resize(
        &sr,
        &mut dst,
        Some(&ResizeOptions::new().resize_alg(ResizeAlg::Convolution(f))),
    )
    .unwrap();
    RgbaImage::from_raw(dw, dh, dst.into_vec()).unwrap()
}

#[inline(never)]
fn baseline_wm_bbox(base: &mut RgbaImage, stamp: &RgbaImage, dx: i64, dy: i64) {
    let (bw, bh, sw, sh) = (
        i64::from(base.width()),
        i64::from(base.height()),
        i64::from(stamp.width()),
        i64::from(stamp.height()),
    );
    let (x0, y0, x1, y1) = (dx.max(0), dy.max(0), (dx + sw).min(bw), (dy + sh).min(bh));
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    let (n, bs, ss, bx, sx) = (
        (x1 - x0) as usize,
        bw as usize * 4,
        sw as usize * 4,
        x0 as usize * 4,
        (x0 - dx) as usize * 4,
    );
    for by in y0..y1 {
        let dr = &mut base.as_mut()[by as usize * bs + bx..by as usize * bs + bx + n * 4];
        let sr =
            &stamp.as_raw()[(by - dy) as usize * ss + sx..(by - dy) as usize * ss + sx + n * 4];
        for (d, s) in dr
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(sr.as_chunks::<4>().0)
        {
            if s[3] == 255 {
                *d = *s;
            } else if s[3] > 0 {
                let inv = 255u16 - u16::from(s[3]);
                for c in 0..3 {
                    let t = u16::from(d[c]) * inv + 128;
                    d[c] = s[c].saturating_add(((t + (t >> 8)) >> 8) as u8);
                }
            }
        }
    }
}

fn mean_us(iters: u32, mut f: impl FnMut()) -> f64 {
    let t = Instant::now();
    for _ in 0..iters {
        f();
    }
    t.elapsed().as_secs_f64() * 1e6 / f64::from(iters)
}

fn bench_p(iters: usize, mut f: impl FnMut()) -> (f64, f64, f64) {
    let mut s: Vec<f64> = (0..iters)
        .map(|_| {
            let t = Instant::now();
            f();
            t.elapsed().as_secs_f64() * 1e6
        })
        .collect();
    s.sort_by(f64::total_cmp);
    let n = s.len().max(1);
    (
        s.iter().sum::<f64>() / n as f64,
        s[n / 2],
        s[(n * 99 / 100).min(n - 1)],
    )
}

#[tokio::test]
async fn perf_benchmark_omi_media_simd_and_passthrough() {
    let (img_a, img_b, rel) = (make_4k(1), make_4k(7), !cfg!(debug_assertions));
    let (it_a, it_1080, it_r, it_p) = if rel {
        (40, 200, 10, 100)
    } else {
        (1, 2, 1, 3)
    };

    assert!(!scalar_alpha(img_a.as_raw()) && !has_transparency(&img_a));
    let sa4 = mean_us(it_a, || {
        assert!(!black_box(scalar_alpha(black_box(img_a.as_raw()))))
    });
    let oa4 = mean_us(it_a, || {
        assert!(!black_box(has_transparency(black_box(&img_a))))
    });
    let img_1080 = RgbaImage::from_pixel(1920, 1080, Rgba([42, 84, 126, 255]));
    let sa1 = mean_us(it_1080, || {
        assert!(!black_box(scalar_alpha(black_box(img_1080.as_raw()))))
    });
    let oa1 = mean_us(it_1080, || {
        assert!(!black_box(has_transparency(black_box(&img_1080))))
    });

    let _ = single_fir(&img_a, 400, 225, FilterType::Lanczos3);
    let fir_r = mean_us(it_r, || {
        black_box(single_fir(
            black_box(&img_a),
            400,
            225,
            FilterType::Lanczos3,
        ));
    });
    let ic_r = mean_us(1, || {
        black_box(image::imageops::resize(
            &img_a,
            400,
            225,
            image::imageops::FilterType::Lanczos3,
        ));
    });
    let _ = resize_to_fit(&img_a, 400, 225, FitMode::ScaleDown, DEFAULT_MAX_PIXELS).unwrap();
    let opt_r = mean_us(it_r, || {
        let o = resize_to_fit(
            black_box(&img_a),
            400,
            225,
            FitMode::ScaleDown,
            DEFAULT_MAX_PIXELS,
        )
        .unwrap();
        assert_eq!(o.dimensions(), (400, 225));
        black_box(o);
    });

    let t0 = Instant::now();
    let ref_ph = compute_phash(&image::imageops::resize(
        &img_a,
        100,
        56,
        image::imageops::FilterType::Triangle,
    ));
    let ic_h = t0.elapsed().as_secs_f64() * 1e6;
    let fir_h = mean_us(it_r, || {
        let s = single_fir(black_box(&img_a), 100, 56, FilterType::Bilinear);
        black_box((
            thumbhash::rgba_to_thumb_hash(100, 56, s.as_raw()),
            compute_phash(&s),
        ));
    });
    let ((th_a, ph_a), (_, ph_b)) = (compute_visual_hashes(&img_a), compute_visual_hashes(&img_b));
    let opt_h = mean_us(it_r, || {
        black_box(compute_visual_hashes(black_box(&img_a)));
    });
    thumbhash::thumb_hash_to_rgba(&th_a).unwrap();
    let (d_ref, d_ab) = (hamming_distance(ref_ph, ph_a), hamming_distance(ph_a, ph_b));
    assert!(
        d_ref <= 4
            && d_ab >= 12
            && !encode_thumbnail_simd(&img_a, 400, 82, None)
                .unwrap()
                .is_empty()
    );

    let clean_png = encode_rgba(&img_a, OutputFormat::Png, 85, None, None).unwrap();
    let base_p = mean_us(it_p, || {
        black_box(
            Png::from_bytes(Bytes::copy_from_slice(black_box(&clean_png)))
                .unwrap()
                .chunks()
                .is_empty(),
        );
    });
    let strip = TransformOptions {
        strip_exif: true,
        ..Default::default()
    };
    let opt_p = mean_us(it_p, || {
        let o = run_pipeline(
            black_box(&clean_png),
            black_box(&strip),
            DEFAULT_MAX_PIXELS,
            true,
            false,
        )
        .unwrap();
        assert!(o.output_bytes.is_none());
        black_box(o.width);
    });
    let dirty_png = encode_rgba(
        &RgbaImage::from_pixel(64, 64, Rgba([10, 20, 30, 255])),
        OutputFormat::Png,
        85,
        None,
        Some(&EXIF_SONY),
    )
    .unwrap();
    assert!(!exif::has_privacy_metadata(
        &run_pipeline(&dirty_png, &strip, DEFAULT_MAX_PIXELS, true, false)
            .unwrap()
            .output_bytes
            .unwrap(),
        DetectedFormat::Png
    ));

    let (engine, mut owned) = (MediaEngine::default(), Bytes::from(clean_png.clone()));
    let te = Instant::now();
    for _ in 0..it_p {
        let o = engine
            .process_bytes(owned, TransformOptions::default())
            .await
            .unwrap();
        assert!(!o.output_rewritten);
        owned = o.output_bytes;
    }
    let eng_p = te.elapsed().as_secs_f64() * 1e6 / f64::from(it_p);

    let mut sp = RgbaImage::from_pixel(420, 260, Rgba([0; 4]));
    for y in 110..150 {
        for x in 40..380 {
            if (x + y) % 3 == 0 {
                sp.put_pixel(x, y, Rgba([115; 4]));
            }
        }
    }
    let (mut wb1, mut wb2, mut wb3) = (img_a.clone(), img_a.clone(), img_a.clone());
    let wm_base = mean_us(it_r, || {
        let mut y = -80i64;
        while y < 2160 {
            let mut x = -140i64;
            while x < 3840 {
                baseline_wm_bbox(&mut wb1, &sp, x, y);
                x += 630;
            }
            y += 390;
        }
    });
    let wm_t = WatermarkConfig::new_text(
        "Oh-My-Images 4K",
        WatermarkPosition::Tile,
        0.45,
        -30.0,
        42.0,
    );
    let wm_c = WatermarkConfig::new_text(
        "Oh-My-Images 4K",
        WatermarkPosition::BottomRight,
        0.45,
        -30.0,
        42.0,
    );
    apply_watermark(&mut wb2, &wm_t, DEFAULT_MAX_PIXELS).unwrap();
    apply_watermark(&mut wb3, &wm_c, DEFAULT_MAX_PIXELS).unwrap();
    let wm_opt = mean_us(it_r, || {
        apply_watermark(&mut wb2, &wm_t, DEFAULT_MAX_PIXELS).unwrap()
    });
    let wm_cor = mean_us(it_p, || {
        apply_watermark(&mut wb3, &wm_c, DEFAULT_MAX_PIXELS).unwrap()
    });

    println!("\n=== omi-media 4K SIMD & Passthrough Summary ===");
    println!(
        "1a. Alpha 4K:       scalar={sa4:.1}us -> SIMD={oa4:.1}us ({:.0}/s, {:.1}GB/s, {:.2}x)",
        1e6 / oa4,
        (img_a.len() as f64 / 1e9) / (oa4 / 1e6),
        sa4 / oa4
    );
    println!(
        "1b. Alpha 1080p:    scalar={sa1:.1}us -> SIMD={oa1:.1}us ({:.0}/s, {:.1}GB/s, {:.2}x)",
        1e6 / oa1,
        (img_1080.len() as f64 / 1e9) / (oa1 / 1e6),
        sa1 / oa1
    );
    println!(
        "2.  4K->400 resize: image={ic_r:.1}us | FIR={fir_r:.1}us -> SWAR={opt_r:.1}us ({:.0}/s, {:.2}x FIR, {:.2}x img)",
        1e6 / opt_r,
        fir_r / opt_r,
        ic_r / opt_r
    );
    println!(
        "3.  4K hashes:      image={ic_h:.1}us | FIR={fir_h:.1}us -> SWAR={opt_h:.1}us ({:.0}/s, {:.2}x FIR, {:.2}x img, ref={d_ref} ab={d_ab})",
        1e6 / opt_h,
        fir_h / opt_h,
        ic_h / opt_h
    );
    println!(
        "4.  4K passthrough: copy={base_p:.1}us -> zero-copy={opt_p:.1}us ({:.0}x, engine={eng_p:.1}us)",
        base_p / opt_p.max(0.001)
    );
    println!(
        "5.  4K watermark:   bbox={wm_base:.1}us -> tile={wm_opt:.1}us ({:.0}/s, {:.2}x) | corner={wm_cor:.1}us ({:.0}/s)",
        1e6 / wm_opt,
        wm_base / wm_opt,
        1e6 / wm_cor
    );

    if rel {
        assert!(
            sa4 / oa4 >= 2.0
                && sa1 / oa1 >= 2.0
                && base_p / opt_p.max(0.001) >= 50.0
                && fir_r / opt_r >= 3.0
                && ic_h / opt_h >= 8.0
        );
    }
    let po = run_pipeline(
        &clean_png,
        &TransformOptions {
            thumbnail_max_dim: NonZeroU32::new(400),
            compute_hashes: true,
            strip_exif: true,
            ..Default::default()
        },
        DEFAULT_MAX_PIXELS,
        true,
        true,
    )
    .unwrap();
    assert!(po.output_bytes.is_none() && !po.thumb_bytes.is_empty() && po.p_hash != 0);
}

#[tokio::test]
async fn perf_benchmark_all_hot_paths() {
    let rel = !cfg!(debug_assertions);
    let tmp = std::env::temp_dir().join(format!("omi-media-bench-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();

    let (cache, engine, cfg) = (
        Arc::new(CloudCache::new(&tmp)),
        MediaEngine::default(),
        CloudProcessConfig::default(),
    );
    let ep0 = cache.hot_asset_epoch("hot_k");
    assert!(
        cache
            .put_hot_asset(
                "hot_k",
                false,
                "obj/hot.jpg",
                bytes::Bytes::from(vec![0xABu8; 32 << 10]),
                "image/jpeg",
                "e1",
                None,
                ep0
            )
            .is_some()
    );
    cache.invalidate_photo("other_photo_999").unwrap();

    let a1 = bench_p(if rel { 10_000 } else { 200 }, || {
        black_box(
            cache
                .get_hot_asset(black_box("hot_k"), false, "obj/hot.jpg")
                .unwrap()
                .size,
        );
    });
    let (threads, per_t) = if rel { (8usize, 20_000usize) } else { (2, 200) };
    let t_mt = Instant::now();
    std::thread::scope(|s| {
        for _ in 0..threads {
            let c = Arc::clone(&cache);
            s.spawn(move || {
                for _ in 0..per_t {
                    black_box(
                        c.get_hot_asset(black_box("hot_k"), false, "obj/hot.jpg")
                            .unwrap()
                            .size,
                    );
                }
            });
        }
    });
    let a2_ops = (threads * per_t) as f64 / t_mt.elapsed().as_secs_f64();

    let spec = parse_cloud_query_str("w=320&fmt=webp&q=80", &cfg)
        .unwrap()
        .unwrap();
    let img_720 = RgbaImage::from_fn(1280, 720, |x, y| {
        Rgba([
            ((x * 3) % 256) as u8,
            ((y * 5) % 256) as u8,
            ((x ^ y) % 256) as u8,
            255,
        ])
    });
    let jpg_720 = encode_rgba(&img_720, OutputFormat::Jpeg, 85, None, None).unwrap();
    assert!(
        !cache
            .get_or_transform("t_k1", &spec, &cfg, &engine, || async {
                Ok::<_, String>(jpg_720.clone())
            })
            .await
            .unwrap()
            .cache_hit
    );
    cache.invalidate_photo("other_photo_998").unwrap();

    let b1 = {
        let mut s = Vec::new();
        for _ in 0..if rel { 5_000 } else { 100 } {
            let t = Instant::now();
            let h = cache
                .get_or_transform("t_k1", &spec, &cfg, &engine, || async {
                    Err::<Vec<u8>, _>("miss")
                })
                .await
                .unwrap();
            assert!(h.cache_hit);
            black_box(h.size);
            s.push(t.elapsed().as_secs_f64() * 1e6);
        }
        s.sort_by(f64::total_cmp);
        let n = s.len();
        (
            s.iter().sum::<f64>() / n as f64,
            s[n / 2],
            s[(n * 99 / 100).min(n - 1)],
        )
    };
    let spec_disk = parse_cloud_query_str("w=1000&fmt=png", &cfg)
        .unwrap()
        .unwrap();
    let big_seed = cache
        .get_or_transform("t_disk", &spec_disk, &cfg, &engine, || async {
            Ok::<_, String>(jpg_720.clone())
        })
        .await
        .unwrap();
    assert!(
        !big_seed.cache_hit
            && big_seed.size as usize > omi_media::cloud_cache::MAX_HOT_ASSET_ENTRY_BYTES
    );
    cache.flush_disk_writes().await;
    let b2 = {
        let mut s = Vec::new();
        for _ in 0..if rel { 400 } else { 10 } {
            let t = Instant::now();
            let h = cache
                .get_or_transform("t_disk", &spec_disk, &cfg, &engine, || async {
                    Err::<Vec<u8>, _>("miss")
                })
                .await
                .unwrap();
            assert!(h.cache_hit);
            black_box(h.size);
            s.push(t.elapsed().as_secs_f64() * 1e6);
        }
        s.sort_by(f64::total_cmp);
        let n = s.len();
        (
            s.iter().sum::<f64>() / n as f64,
            s[n / 2],
            s[(n * 99 / 100).min(n - 1)],
        )
    };

    let dirty_jpg = encode_rgba(&img_720, OutputFormat::Jpeg, 85, None, Some(&EXIF_SONY)).unwrap();
    let strip = TransformOptions {
        strip_exif: true,
        ..Default::default()
    };
    let c = {
        let mut s = Vec::new();
        for _ in 0..if rel { 1_000 } else { 20 } {
            let t = Instant::now();
            let o = engine
                .process_bytes(dirty_jpg.clone().into(), strip.clone())
                .await
                .unwrap();
            assert!(o.output_rewritten);
            black_box(o.output_bytes.len());
            s.push(t.elapsed().as_secs_f64() * 1e6);
        }
        s.sort_by(f64::total_cmp);
        let n = s.len();
        (
            s.iter().sum::<f64>() / n as f64,
            s[n / 2],
            s[(n * 99 / 100).min(n - 1)],
        )
    };
    assert!(!exif::has_privacy_metadata(
        &engine
            .process_bytes(dirty_jpg.into(), strip)
            .await
            .unwrap()
            .output_bytes,
        DetectedFormat::Jpeg
    ));

    let opts_j = TransformOptions {
        width: NonZeroU32::new(400),
        format: Some(OutputFormat::Jpeg),
        compute_hashes: true,
        ..Default::default()
    };
    let opts_w = TransformOptions {
        width: NonZeroU32::new(400),
        format: Some(OutputFormat::WebP),
        ..Default::default()
    };
    let d_n = if rel { 40 } else { 3 };
    let d1 = bench_p(d_n, || {
        black_box(
            run_pipeline(
                black_box(&jpg_720),
                &opts_j,
                DEFAULT_MAX_PIXELS,
                true,
                false,
            )
            .unwrap()
            .output_bytes
            .unwrap()
            .len(),
        );
    });
    let d2 = bench_p(d_n, || {
        black_box(
            run_pipeline(
                black_box(&jpg_720),
                &opts_w,
                DEFAULT_MAX_PIXELS,
                true,
                false,
            )
            .unwrap()
            .output_bytes
            .unwrap()
            .len(),
        );
    });
    let e = bench_p(if rel { 200 } else { 5 }, || {
        black_box(generate_captcha().unwrap().png_bytes.len());
    });
    let f_us = mean_us(if rel { 50_000 } else { 500 }, || {
        black_box(
            parse_cloud_query_str(black_box("w=800&h=600&fit=cover&fmt=webp&q=85"), &cfg)
                .unwrap()
                .unwrap()
                .canonical_query,
        );
    });

    println!("\n=== omi-media Hot-Path BEFORE vs AFTER ===");
    for (lbl, bef, (m, p50, p99)) in [
        ("A1. L1 hot_asset (1T)", 0.173, a1),
        ("B1. L1 transform     ", 0.172, b1),
        ("B2. L2 disk hit      ", 30.8, b2),
        ("C.  Dirty JPEG EXIF  ", 18.1, c),
        ("D1. 720p->400 JPG+h  ", 4541.0, d1),
        ("D2. 720p->400 WebP   ", 7451.6, d2),
        ("E.  Captcha 240x80   ", 260.2, e),
    ] {
        println!(
            "{lbl}: BEFORE {bef:.3}us -> AFTER {m:.3}us (p50={p50:.3}us p99={p99:.3}us, {:.0}/s, {:.2}x)",
            1e6 / m,
            bef / m
        );
    }
    println!(
        "A2. L1 hot_asset ({threads}T): BEFORE 3026868/s -> AFTER {a2_ops:.0}/s ({:.2}x)",
        a2_ops / 3_026_868.0
    );
    println!(
        "F.  parse_cloud_query: BEFORE 129.1ns -> AFTER {:.1}ns ({:.0}/s, {:.2}x)",
        f_us * 1e3,
        1e6 / f_us,
        0.1291 / f_us
    );
    let _ = std::fs::remove_dir_all(&tmp);
}
