#![expect(clippy::unwrap_used)]

mod common;

use std::collections::HashSet;
use std::fs;
use std::future::Future;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::time::Duration;

use bytes::Bytes;
use common::{contract_fixture_dir, make_isobmff_box, synthetic_png_header, temp_dir};
use image::{ImageFormat, Rgba, RgbaImage};
use omi_media::captcha::{CaptchaCharset, CaptchaConfig};
use omi_media::codecs::encode_rgba;
use omi_media::exif;
use omi_media::protocol::probe_and_guard_image;
use omi_media::{
    CloudCache, CloudCacheEntry, CloudProcessConfig, CloudQuerySpec, DEFAULT_MAX_PIXELS,
    DetectedFormat, HealthResponse, MediaEngine, MediaEngineConfig, MediaError, MediaProcessor,
    OutputFormat, ProbeError, ProcessOutput, TransformOptions, WatermarkConfig, WatermarkPosition,
    generate_captcha, generate_captcha_with_config, parse_cloud_query_str,
};
use serde_json::Map;

type ProcFut<'a> = Pin<Box<dyn Future<Output = Result<ProcessOutput, MediaError>> + Send + 'a>>;

const TIFF_EXIF_MAKE: &[u8] = &[
    b'I', b'I', 42, 0, 8, 0, 0, 0, 1, 0, 0x0F, 0x01, 2, 0, 6, 0, 0, 0, 26, 0, 0, 0, 0, 0, 0, 0,
    b'L', b'e', b'i', b'c', b'a', 0,
];

struct SpyProcessor {
    calls: AtomicU32,
    delay: Duration,
    out: Vec<u8>,
}

impl SpyProcessor {
    fn new(delay: Duration, byte: u8) -> Self {
        Self {
            calls: AtomicU32::new(0),
            delay,
            out: vec![byte; 1024],
        }
    }
}

impl MediaProcessor for SpyProcessor {
    fn process_bytes(&self, _: Bytes, _: TransformOptions) -> ProcFut<'_> {
        Box::pin(async move {
            self.calls.fetch_add(1, Ordering::SeqCst);
            if !self.delay.is_zero() {
                tokio::time::sleep(self.delay).await;
            }
            let out = Bytes::from(self.out.clone());
            Ok(ProcessOutput {
                output_size: out.len() as u64,
                output_bytes: out,
                thumb_bytes: Bytes::new(),
                thumb_size: 0,
                output_rewritten: true,
                width: 200,
                height: 150,
                mime: "image/webp".into(),
                ext: "webp".into(),
                thumb_hash: Vec::new(),
                p_hash: 0,
                exif: Map::new(),
            })
        })
    }
    fn process_local_file(&self, _: &Path, opts: TransformOptions) -> ProcFut<'_> {
        self.process_bytes(Bytes::new(), opts)
    }
    fn health(&self) -> HealthResponse {
        HealthResponse {
            status: "ok".into(),
            version: "spy".into(),
            max_pixels: DEFAULT_MAX_PIXELS,
        }
    }
}

fn synthetic_avif_with_exif(w: u32, h: u32) -> Vec<u8> {
    let ftyp = make_isobmff_box(b"ftyp", &[b"avif\0\0\0\0mif1avif"]);
    let pitm = make_isobmff_box(b"pitm", &[&[0, 0, 0, 0, 0, 1]]);
    let ispe = make_isobmff_box(b"ispe", &[&[0; 4], &w.to_be_bytes(), &h.to_be_bytes()]);
    let av1c = make_isobmff_box(b"av1C", &[&[0x81, 0x04, 0x0c, 0x00]]);
    let iprp = make_isobmff_box(b"iprp", &[&make_isobmff_box(b"ipco", &[&ispe, &av1c])]);
    let iinf = make_isobmff_box(
        b"iinf",
        &[
            &[0, 0, 0, 0, 0, 1],
            &make_isobmff_box(b"infe", &[&[2, 0, 0, 0, 0, 1, 0, 0], b"Exif\0"]),
        ],
    );
    let idat = make_isobmff_box(b"idat", &[&[0; 4], TIFF_EXIF_MAKE]);
    let iloc = make_isobmff_box(
        b"iloc",
        &[
            &[
                1, 0, 0, 0, 0x44, 0, 0, 1, 0, 1, 0, 1, 0, 0, 0, 1, 0, 0, 0, 0,
            ],
            &((4 + TIFF_EXIF_MAKE.len()) as u32).to_be_bytes(),
        ],
    );
    [
        ftyp,
        make_isobmff_box(b"meta", &[&[0; 4], &pitm, &iprp, &iinf, &iloc, &idat]),
    ]
    .concat()
}

struct Req<'a>(
    &'a CloudCache,
    &'a CloudQuerySpec,
    &'a CloudProcessConfig,
    &'a dyn MediaProcessor,
);
impl Req<'_> {
    async fn get(
        &self,
        key: &str,
        src: Result<&[u8], &str>,
        cnt: Option<&AtomicU32>,
    ) -> CloudCacheEntry {
        self.0
            .get_or_transform(key, self.1, self.2, self.3, || async move {
                if let Some(c) = cnt {
                    c.fetch_add(1, Ordering::SeqCst);
                }
                src.map(<[u8]>::to_vec).map_err(str::to_owned)
            })
            .await
            .unwrap()
    }
}

fn confined(label: &str, max_pixels: u64) -> (PathBuf, PathBuf, PathBuf, MediaEngine) {
    let dir = temp_dir(label);
    let (allowed, outside) = (dir.join("allowed"), dir.join("outside"));
    fs::create_dir_all(&allowed).unwrap();
    fs::create_dir_all(&outside).unwrap();
    let engine = MediaEngine::new(MediaEngineConfig {
        max_pixels,
        concurrency: 2,
        allowed_dirs: vec![allowed.clone()],
        watermark_allowed_dirs: vec![allowed.clone()],
    });
    (dir, allowed, outside, engine)
}

#[tokio::test]
async fn cloud_cache_singleflight_hot_hit_and_invalidation() {
    let (dir, cfg) = (temp_dir("sf-cache"), CloudProcessConfig::default());
    let (cache, proc) = (
        Arc::new(CloudCache::new(&dir)),
        Arc::new(SpyProcessor::new(Duration::from_millis(30), b'W')),
    );
    let spec = parse_cloud_query_str("w=200&fmt=webp", &cfg)
        .unwrap()
        .unwrap();
    let fetches = Arc::new(AtomicU32::new(0));
    let counts = || {
        (
            fetches.load(Ordering::SeqCst),
            proc.calls.load(Ordering::SeqCst),
        )
    };

    let hs: Vec<_> = (0..10)
        .map(|_| {
            let (c, p, s, cfg, f) = (
                Arc::clone(&cache),
                Arc::clone(&proc),
                spec.clone(),
                cfg.clone(),
                Arc::clone(&fetches),
            );
            tokio::spawn(async move {
                Req(&c, &s, &cfg, p.as_ref())
                    .get("k1", Ok(b"src"), Some(&f))
                    .await
            })
        })
        .collect();
    for h in hs {
        let e = h.await.unwrap();
        assert_eq!((e.size, e.ext.as_ref()), (1024, "webp"));
    }
    assert_eq!(counts(), (1, 1));
    let req = Req(&cache, &spec, &cfg, proc.as_ref());
    assert!(req.get("k1", Ok(b"src"), Some(&fetches)).await.cache_hit);
    assert_eq!(counts(), (1, 1));
    cache.invalidate_photo("k1").unwrap();
    assert!(!req.get("k1", Ok(b"src"), Some(&fetches)).await.cache_hit);
    assert_eq!(counts(), (2, 2));
    let _ = fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn cloud_cache_disk_hit_and_quota_eviction() {
    let dir = temp_dir("quota-cache");
    let cfg = CloudProcessConfig {
        max_cache_bytes: 2500,
        ..Default::default()
    };
    let (proc, c1, s1) = (
        SpyProcessor::new(Duration::ZERO, b'A'),
        CloudCache::new(&dir),
        parse_cloud_query_str("w=100&fmt=webp", &cfg)
            .unwrap()
            .unwrap(),
    );
    let r1 = Req(&c1, &s1, &cfg, &proc);
    assert!(!r1.get("p1", Ok(b"src"), None).await.cache_hit);
    c1.flush_disk_writes().await;
    // F-07: a fresh CloudCache instance (distinct boot nonce) treats prior-boot disk files as stale.
    let c2 = CloudCache::new(&dir);
    let miss = Req(&c2, &s1, &cfg, &proc).get("p1", Ok(b"src"), None).await;
    assert!(!miss.cache_hit && miss.data.len() == 1024);
    c2.flush_disk_writes().await;

    // Same-instance disk hit for an entry exceeding MAX_HOT_ASSET_ENTRY_BYTES (bypasses RAM L1).
    let big_len = omi_media::cloud_cache::MAX_HOT_ASSET_ENTRY_BYTES + 1;
    let big_proc = SpyProcessor {
        calls: AtomicU32::new(0),
        delay: Duration::ZERO,
        out: vec![b'B'; big_len],
    };
    let big_cfg = CloudProcessConfig {
        max_cache_bytes: (big_len as i64) * 4,
        ..Default::default()
    };
    let rb = Req(&c1, &s1, &big_cfg, &big_proc);
    assert!(!rb.get("big1", Ok(b"src"), None).await.cache_hit);
    c1.flush_disk_writes().await;
    let d_hit = rb.get("big1", Err("must hit disk"), None).await;
    assert!(d_hit.cache_hit && d_hit.data.len() == big_len);
    c1.invalidate_photo_async("big1").await.unwrap();

    // D3-02: overwriting an existing key subtracts the replaced file's size instead of double-counting.
    let before_ov = c1.disk_bytes();
    assert!(!r1.get("ov", Ok(b"src"), None).await.cache_hit);
    c1.flush_disk_writes().await;
    let after_first = c1.disk_bytes();
    assert!(after_first > before_ov);
    c1.invalidate_photo_async("ov").await.unwrap();
    assert!(!r1.get("ov", Ok(b"src"), None).await.cache_hit);
    c1.flush_disk_writes().await;
    assert_eq!(c1.disk_bytes(), after_first);
    // Temp staging lives in `_tmp`, never leaving stray `.tmp` files in `<short_key>/`.
    assert!(dir.join("_tmp").is_dir());

    for k in ["p2", "p3", "p4"] {
        tokio::time::sleep(Duration::from_millis(15)).await;
        r1.get(k, Ok(b"src"), None).await;
    }
    c1.flush_disk_writes().await;
    c1.enforce_quota(2500);
    assert!(c1.disk_bytes() <= 2500);
    let _ = fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn cloud_cache_ttl_expiration_and_real_media_engine() {
    let (dir, engine) = (temp_dir("ttl-real"), MediaEngine::default());
    let (cache, orig) = (
        CloudCache::new(&dir),
        fs::read(contract_fixture_dir().join("golden/scene_a_orig.png")).unwrap(),
    );
    let cfg = CloudProcessConfig {
        cache_ttl_seconds: 1,
        ..Default::default()
    };
    let spec = parse_cloud_query_str("w=120&fmt=webp&q=80", &cfg)
        .unwrap()
        .unwrap();
    let req = Req(&cache, &spec, &cfg, &engine);
    let first = req.get("real1", Ok(&orig), None).await;
    assert!(!first.cache_hit && &*first.mime == "image/webp" && &*first.ext == "webp");
    let p = probe_and_guard_image(&first.data, DEFAULT_MAX_PIXELS).unwrap();
    assert_eq!((p.format, p.width), (DetectedFormat::WebP, 120));
    let second = req.get("real1", Err("must hit before ttl"), None).await;
    assert!(second.cache_hit && second.etag == first.etag);
    tokio::time::sleep(Duration::from_millis(1150)).await;
    assert!(!req.get("real1", Ok(&orig), None).await.cache_hit);
    let _ = fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn media_engine_fail_closed_exif_and_watermark_semantics() {
    let (dir, _, outside, engine) = confined("fail-closed", 50_000_000);
    let avif = synthetic_avif_with_exif(120, 80);
    assert!(!exif::extract_exif(&avif).is_empty());
    let sample = RgbaImage::from_fn(24, 24, |x, y| {
        Rgba([(x * 8) as u8, (y * 8) as u8, 120, 255])
    });
    let png = encode_rgba(&sample, OutputFormat::Png, 90, None, None).unwrap();
    let outside_wm = outside.join("logo.png");
    fs::write(&outside_wm, &png).unwrap();

    let strip = TransformOptions {
        strip_exif: true,
        ..Default::default()
    };
    let wm = |watermark| TransformOptions {
        watermark,
        ..Default::default()
    };
    for (label, bytes, opts, want) in [
        (
            "AVIF strip",
            avif.clone(),
            strip.clone(),
            "processing_failed",
        ),
        (
            "AVIF wm",
            avif,
            wm(WatermarkConfig::new_text(
                "X",
                WatermarkPosition::Center,
                0.7,
                0.0,
                24.0,
            )),
            "invalid_image",
        ),
        (
            "bad b64",
            png.clone(),
            wm(WatermarkConfig::new_image(
                "bad!!!",
                "",
                WatermarkPosition::BottomRight,
                0.5,
                0.0,
            )),
            "invalid_options",
        ),
        (
            "outside wm",
            png,
            wm(WatermarkConfig::new_image(
                "",
                outside_wm.to_string_lossy(),
                WatermarkPosition::BottomRight,
                0.5,
                0.0,
            )),
            "forbidden_path",
        ),
    ] {
        assert_eq!(
            engine
                .process_bytes(bytes.into(), opts)
                .await
                .expect_err(label)
                .code(),
            want,
            "{label}"
        );
    }
    let mut tiff = Cursor::new(Vec::new());
    sample.write_to(&mut tiff, ImageFormat::Tiff).unwrap();
    let t_out = engine
        .process_bytes(tiff.into_inner().into(), strip)
        .await
        .unwrap();
    assert!(exif::extract_exif(&t_out.output_bytes).is_empty());
    let _ = fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn media_engine_bomb_guard_allowed_dirs_and_concurrency() {
    let (dir, allowed, outside, engine) = confined("engine-guards", 10_000_000);
    assert_eq!(
        (
            engine.health().status.as_str(),
            engine.concurrency(),
            engine.available_permits()
        ),
        ("ok", 2, 2)
    );
    let err = engine
        .process_bytes(
            synthetic_png_header(16_384, 16_384).into(),
            Default::default(),
        )
        .await
        .unwrap_err();
    assert!(err.is_pixel_limit_exceeded() && err.code() == "pixel_limit_exceeded");

    let png = encode_rgba(
        &RgbaImage::from_pixel(32, 32, Rgba([20, 80, 140, 255])),
        OutputFormat::Png,
        90,
        None,
        None,
    )
    .unwrap();
    let outside_file = outside.join("secret.png");
    fs::write(&outside_file, &png).unwrap();
    let mut bad = vec![
        PathBuf::from("relative.png"),
        allowed.join("../outside/secret.png"),
        outside_file.clone(),
    ];
    #[cfg(unix)]
    {
        let link = allowed.join("escape.png");
        std::os::unix::fs::symlink(&outside_file, &link).unwrap();
        bad.push(link);
    }
    for p in bad {
        assert_eq!(
            engine
                .process_local_file(&p, Default::default())
                .await
                .unwrap_err()
                .code(),
            "forbidden_path"
        );
    }

    let (done, opts) = (
        Arc::new(AtomicUsize::new(0)),
        TransformOptions {
            format: Some(OutputFormat::WebP),
            compute_hashes: true,
            ..Default::default()
        },
    );
    let jobs: Vec<_> = (0..6)
        .map(|_| {
            let (e, b, o, d) = (engine.clone(), png.clone(), opts.clone(), Arc::clone(&done));
            tokio::spawn(async move {
                assert_eq!(e.process_bytes(b.into(), o).await.unwrap().ext, "webp");
                d.fetch_add(1, Ordering::SeqCst);
            })
        })
        .collect();
    for j in jobs {
        j.await.unwrap();
    }
    assert_eq!(
        (done.load(Ordering::SeqCst), engine.available_permits()),
        (6, 2)
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn captcha_pure_rust_png_variety_and_decoding() {
    let mut codes = HashSet::new();
    for _ in 0..8 {
        let cap = generate_captcha().unwrap();
        assert!(cap.code.len() == 5 && cap.code.bytes().all(|b| b.is_ascii_digit()));
        let p = probe_and_guard_image(&cap.png_bytes, DEFAULT_MAX_PIXELS).unwrap();
        assert_eq!(
            (p.format, p.width, p.height),
            (DetectedFormat::Png, 240, 80)
        );
        codes.insert(cap.code);
    }
    assert!(codes.len() >= 4);
    let cap = generate_captcha_with_config(&CaptchaConfig {
        width: 200,
        height: 70,
        length: 6,
        charset: CaptchaCharset::Alphanumeric,
        noise_lines: 6,
        noise_dots: 60,
    })
    .unwrap();
    assert!(cap.code.len() == 6 && cap.to_data_uri().starts_with("data:image/png;base64,"));
    let dec = image::load_from_memory(&cap.png_bytes).unwrap();
    assert_eq!((dec.width(), dec.height()), (200, 70));
    assert!(
        dec.to_rgba8()
            .pixels()
            .filter(|p| p.0[0] < 160 && p.0[1] < 160 && p.0[2] < 160)
            .count()
            > 100
    );
    for bad in [
        CaptchaConfig {
            width: 10,
            ..Default::default()
        },
        CaptchaConfig {
            length: 0,
            ..Default::default()
        },
    ] {
        assert!(generate_captcha_with_config(&bad).is_err());
    }
    assert!(matches!(
        probe_and_guard_image(
            &synthetic_avif_with_exif(20_000, 10_000),
            DEFAULT_MAX_PIXELS
        ),
        Err(ProbeError::PixelLimitExceeded {
            width: 20_000,
            height: 10_000,
            ..
        })
    ));
}

#[tokio::test]
async fn probe_avif_and_png_spoofing_and_engine_fail_closed() {
    // Fake PNG: signature followed by HTML/script instead of valid IHDR.
    let mut fake_png = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
    fake_png.extend_from_slice(b"<script>alert(1)</script>");
    assert!(matches!(
        probe_and_guard_image(&fake_png, DEFAULT_MAX_PIXELS),
        Err(ProbeError::InvalidImage(_))
    ));

    let ispe =
        |w: u32, h: u32| make_isobmff_box(b"ispe", &[&[0; 4], &w.to_be_bytes(), &h.to_be_bytes()]);
    let ftyp = make_isobmff_box(b"ftyp", &[b"avif\0\0\0\0mif1avif"]);
    let pitm = make_isobmff_box(b"pitm", &[&[0, 0, 0, 0, 0, 1]]);
    let av1c = make_isobmff_box(b"av1C", &[&[0x81, 0x04, 0x0c, 0x00]]);
    let mdat = make_isobmff_box(b"mdat", &[&[0u8; 4]]);

    // Root-level ispe outside meta->iprp->ipco must be rejected.
    let root_ispe = [ftyp.clone(), ispe(16, 16), b"<script>x</script>".to_vec()].concat();
    assert!(matches!(
        probe_and_guard_image(&root_ispe, DEFAULT_MAX_PIXELS),
        Err(ProbeError::InvalidImage(_))
    ));

    // Missing pitm.
    let iprp_ok = make_isobmff_box(
        b"iprp",
        &[&make_isobmff_box(b"ipco", &[&ispe(16, 16), &av1c])],
    );
    let no_pitm = [
        ftyp.clone(),
        make_isobmff_box(b"meta", &[&[0; 4], &iprp_ok]),
        mdat.clone(),
    ]
    .concat();
    assert!(matches!(
        probe_and_guard_image(&no_pitm, DEFAULT_MAX_PIXELS),
        Err(ProbeError::InvalidImage(_))
    ));

    // Missing av01/av1C.
    let iprp_no_av1 = make_isobmff_box(b"iprp", &[&make_isobmff_box(b"ipco", &[&ispe(16, 16)])]);
    let no_av1 = [
        ftyp.clone(),
        make_isobmff_box(b"meta", &[&[0; 4], &pitm, &iprp_no_av1]),
        mdat.clone(),
    ]
    .concat();
    assert!(matches!(
        probe_and_guard_image(&no_av1, DEFAULT_MAX_PIXELS),
        Err(ProbeError::InvalidImage(_))
    ));

    // Missing mdat/idat.
    let no_mdat = [
        ftyp.clone(),
        make_isobmff_box(b"meta", &[&[0; 4], &pitm, &iprp_ok]),
    ]
    .concat();
    assert!(matches!(
        probe_and_guard_image(&no_mdat, DEFAULT_MAX_PIXELS),
        Err(ProbeError::InvalidImage(_))
    ));

    // Zero-sized box must be rejected.
    let mut zero_box = [ftyp, make_isobmff_box(b"meta", &[&[0; 4], &pitm, &iprp_ok])].concat();
    zero_box.extend_from_slice(&0u32.to_be_bytes());
    zero_box.extend_from_slice(b"mdat");
    assert!(matches!(
        probe_and_guard_image(&zero_box, DEFAULT_MAX_PIXELS),
        Err(ProbeError::InvalidImage(_))
    ));

    // MediaEngine fails closed when allowed_dirs or watermark_allowed_dirs is empty,
    // and rejects a directory passed as watermark image.
    let dir = temp_dir("fail-closed");
    let img_path = dir.join("in.png");
    let png = encode_rgba(
        &RgbaImage::from_pixel(4, 4, Rgba([1, 2, 3, 255])),
        OutputFormat::Png,
        80,
        None,
        None,
    )
    .unwrap();
    fs::write(&img_path, &png).unwrap();

    let empty_eng = MediaEngine::new(MediaEngineConfig {
        allowed_dirs: Vec::new(),
        watermark_allowed_dirs: Vec::new(),
        ..Default::default()
    });
    assert!(
        empty_eng
            .process_local_file(&img_path, TransformOptions::default())
            .await
            .is_err()
    );

    let wm_dir_sub = dir.join("wm_sub");
    fs::create_dir_all(&wm_dir_sub).unwrap();
    let wm_eng = MediaEngine::new(MediaEngineConfig {
        allowed_dirs: vec![dir.clone()],
        watermark_allowed_dirs: vec![dir.clone()],
        ..Default::default()
    });
    let wm_opts = TransformOptions {
        watermark: WatermarkConfig::Image {
            image_base64: String::new(),
            image_path: wm_dir_sub.to_string_lossy().into_owned(),
            opacity: 0.5,
            position: WatermarkPosition::BottomRight,
            angle: 0.0,
        },
        ..Default::default()
    };
    assert!(
        wm_eng
            .process_bytes(Bytes::from(png.clone()), wm_opts)
            .await
            .is_err()
    );
    assert!(
        empty_eng
            .process_bytes(
                Bytes::from(png),
                TransformOptions {
                    watermark: WatermarkConfig::Image {
                        image_base64: String::new(),
                        image_path: img_path.to_string_lossy().into_owned(),
                        opacity: 0.5,
                        position: WatermarkPosition::BottomRight,
                        angle: 0.0,
                    },
                    ..Default::default()
                }
            )
            .await
            .is_err()
    );
    let _ = fs::remove_dir_all(&dir);
}
