use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::io::Cursor;

use fast_image_resize::images::{Image, ImageRef};
use fast_image_resize::{FilterType, PixelType, ResizeAlg, ResizeOptions, Resizer};
use image::codecs::png::{CompressionType, FilterType as PngFilterType, PngEncoder};
use image::{ColorType, ImageEncoder, ImageFormat, ImageReader, Limits, RgbaImage, imageops};
use jpeg_encoder::{ColorType as JColor, Encoder as JpegEncoder, SamplingFactor};
use rayon::prelude::*;
use rgb::FromSlice;
use zune_jpeg::JpegDecoder;
use zune_jpeg::zune_core::{
    bytestream::ZCursor as JC, colorspace::ColorSpace as JCs, options::DecoderOptions as JOpt,
};
use zune_png::PngDecoder;
use zune_png::zune_core::{
    bit_depth::BitDepth as PDepth, bytestream::ZCursor as PC, colorspace::ColorSpace as PCs,
    options::DecoderOptions as POpt, result::DecodingResult,
};

use crate::exif;
use crate::protocol::DetectedFormat;
pub use crate::protocol::{FitMode, OutputFormat};

const ALPHA_MASK: u64 = 0xff00_0000_ff00_0000;

thread_local! {
    static ALLOW_PAR: Cell<bool> = const { Cell::new(true) };
    static SIMD_RESIZER: RefCell<Resizer> = RefCell::new(Resizer::new());
    static RGB_SCRATCH: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
}

#[inline]
pub(crate) fn allow_parallel() -> bool {
    ALLOW_PAR.get()
}

pub(crate) fn with_par_budget<R>(allow: bool, f: impl FnOnce() -> R) -> R {
    let _g = std::mem::DropGuard::new(ALLOW_PAR.replace(allow), |prev| ALLOW_PAR.set(prev));
    f()
}

crate::pub_dto!(#[derive(Debug, Clone, Copy, PartialEq, Eq)] struct ResizePlan; width: u32, height: u32, cover_crop: bool);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResizeError {
    PixelLimitExceeded {
        width: u32,
        height: u32,
        max_pixels: u64,
    },
    Failed(String),
}

#[inline(always)]
pub(crate) fn div255(v: u16) -> u8 {
    let t = v.wrapping_add(128);
    (t.wrapping_add(t >> 8) >> 8) as u8
}

pub fn compute_resize_plan(sw: u32, sh: u32, rw: u32, rh: u32, fit: FitMode) -> ResizePlan {
    let (mut width, mut height, mut cover_crop) = (sw, sh, false);
    if sw > 0 && sh > 0 && (rw > 0 || rh > 0) {
        let sc = |a, b, c| {
            (f64::from(a) * f64::from(b) / f64::from(c))
                .round()
                .max(1.0) as u32
        };
        let sd = fit == FitMode::ScaleDown;
        match (rw > 0, rh > 0, fit) {
            (true, false, _) if !sd || sw > rw => (width, height) = (rw, sc(sh, rw, sw)),
            (false, true, _) if !sd || sh > rh => (width, height) = (sc(sw, rh, sh), rh),
            (true, true, FitMode::Fill) => (width, height) = (rw, rh),
            (true, true, FitMode::Cover) => (width, height, cover_crop) = (rw, rh, true),
            (true, true, _) if !sd || sw > rw || sh > rh => {
                let s = (f64::from(rw) / f64::from(sw)).min(f64::from(rh) / f64::from(sh));
                width = ((f64::from(sw) * s).round() as u32).clamp(1, rw);
                height = ((f64::from(sh) * s).round() as u32).clamp(1, rh);
            }
            _ => {}
        }
    }
    ResizePlan {
        width,
        height,
        cover_crop,
    }
}

pub(crate) fn check_px(w: u32, h: u32, max_px: u64) -> Result<(), String> {
    let px = u64::from(w).saturating_mul(u64::from(h));
    (w > 0 && h > 0 && px <= max_px)
        .then_some(())
        .ok_or_else(|| format!("dims {w}x{h} ({px} px) exceeds {max_px}"))
}

pub(crate) fn webp_chunk_dims(kind: &[u8; 4], p: &[u8]) -> Option<(u32, u32)> {
    let u24 = |s: &[u8]| (u32::from(s[0]) | (u32::from(s[1]) << 8) | (u32::from(s[2]) << 16)) + 1;
    let u14 = |a, b| (u16::from_le_bytes([a, b]) & 0x3fff) as u32;
    match kind {
        b"VP8 " if p.len() >= 10 && p[3..6] == [0x9d, 0x01, 0x2a] => {
            Some((u14(p[6], p[7]), u14(p[8], p[9])))
        }
        b"VP8L" if p.len() >= 5 && p[0] == 0x2f => {
            let b = u32::from_le_bytes([p[1], p[2], p[3], p[4]]);
            Some(((b & 0x3fff) + 1, ((b >> 14) & 0x3fff) + 1))
        }
        b"VP8X" if p.len() >= 10 => Some((u24(&p[4..7]), u24(&p[7..10]))),
        b"ANMF" if p.len() >= 12 => Some((u24(&p[6..9]), u24(&p[9..12]))),
        _ => None,
    }
}

pub fn decode_rgba_simd(b: &[u8], fmt: DetectedFormat, max_px: u64) -> Result<RgbaImage, String> {
    decode_with_meta(b, fmt, max_px, false).map(|(img, _, _)| img)
}

pub(crate) fn decode_with_meta(
    b: &[u8],
    fmt: DetectedFormat,
    max_px: u64,
    want_icc: bool,
) -> Result<(RgbaImage, bool, Option<Vec<u8>>), String> {
    let (img, opaque, icc) = match fmt {
        DetectedFormat::Jpeg => {
            let (i, op) = decode_jpeg(b, max_px)?;
            (i, op, None)
        }
        DetectedFormat::Png => decode_png(b, max_px, want_icc).or_else(|_| {
            decode_fallback(b, ImageFormat::Png, max_px).map(|(i, op)| (i, op, None))
        })?,
        DetectedFormat::Avif => decode_external_tool(b, "avif", max_px)
            .map(|i| (i, false, None))
            .map_err(|_| "AVIF pixel decoding unavailable without dav1d/avifdec".to_string())?,
        other => {
            if other == DetectedFormat::WebP && exif::sniff_fast(b) == Some(DetectedFormat::WebP) {
                guard_webp(&b[12..], max_px, 0)?;
            }
            let (i, op) = decode_fallback(b, other.to_img().ok_or("unsupported")?, max_px)?;
            (i, op, None)
        }
    };
    check_px(img.width(), img.height(), max_px)?;
    Ok((img, opaque, icc))
}

fn guard_webp(s: &[u8], max_px: u64, d: usize) -> Result<(), String> {
    if d > 2 {
        return Ok(());
    }
    let mut err = None;
    exif::walk_chunks(s, 0, false, &mut |_, _, k, p| {
        if let Some((w, h)) = webp_chunk_dims(k, p) {
            err = check_px(w, h, max_px).err();
        }
        if err.is_none() && k == b"ANMF" && p.len() >= 16 {
            err = guard_webp(&p[16..], max_px, d + 1).err();
        }
        err.is_none()
    })
    .ok();
    err.map_or(Ok(()), Err)
}

fn decode_jpeg(b: &[u8], max_px: u64) -> Result<(RgbaImage, bool), String> {
    let lim = max_px.min(1_000_000) as usize;
    let opt = JOpt::default()
        .jpeg_set_out_colorspace(JCs::RGBA)
        .set_max_width(lim)
        .set_max_height(lim);
    let mut dec = JpegDecoder::new_with_options(JC::new(b), opt);
    dec.decode_headers().map_err(|e| format!("jpeg: {e:?}"))?;
    let i = dec.info().ok_or("jpeg info")?;
    let (w, h) = (u32::from(i.width), u32::from(i.height));
    check_px(w, h, max_px)?;
    let raw = dec.decode().map_err(|e| format!("jpeg: {e:?}"))?;
    Ok((RgbaImage::from_raw(w, h, raw).ok_or("jpeg size")?, true))
}

fn decode_png(
    b: &[u8],
    max_px: u64,
    want_icc: bool,
) -> Result<(RgbaImage, bool, Option<Vec<u8>>), String> {
    let lim = max_px.min(1_000_000) as usize;
    let opt = POpt::default().set_max_width(lim).set_max_height(lim);
    let mut dec = PngDecoder::new_with_options(PC::new(b), opt);
    dec.decode_headers().map_err(|e| format!("png: {e:?}"))?;
    let (w, h) = dec.dimensions().ok_or("png dims")?;
    check_px(w as u32, h as u32, max_px)?;
    if dec.depth() != Some(PDepth::Eight) {
        return Err("png fallback".into());
    }
    let orig_cs = dec.colorspace();
    if !matches!(orig_cs, Some(PCs::RGBA | PCs::RGB | PCs::LumaA | PCs::Luma)) {
        return Err("png fallback".into());
    }
    let is_opaque = matches!(orig_cs, Some(PCs::RGB | PCs::Luma));
    let icc = want_icc
        .then(|| dec.info().and_then(|i| i.icc_profile.clone()))
        .flatten();
    dec.set_options(opt.png_set_add_alpha_channel(true));
    let DecodingResult::U8(raw) = dec.decode().map_err(|e| format!("{e:?}"))? else {
        return Err("png fallback".into());
    };
    let rgba = match dec.colorspace() {
        Some(PCs::RGBA) => raw,
        Some(PCs::LumaA) => {
            let mut out = Vec::with_capacity(w * h * 4);
            for &[y, a] in raw.as_chunks::<2>().0 {
                out.extend_from_slice(&[y, y, y, a]);
            }
            out
        }
        _ => return Err("png fallback".into()),
    };
    Ok((
        RgbaImage::from_raw(w as u32, h as u32, rgba).ok_or("png size")?,
        is_opaque,
        icc,
    ))
}

/// Detects Apple HEIC/HEIF (`ftyp` major brands `heic`, `heix`, `hevc`, `hevx`, `heim`, `heis`).
#[inline]
pub fn sniff_heic_header(h: &[u8]) -> bool {
    h.len() >= 12
        && &h[4..8] == b"ftyp"
        && matches!(
            &h[8..12],
            b"heic" | b"heix" | b"hevc" | b"hevx" | b"heim" | b"heis"
        )
}

/// Decodes a HEIC image via available external tool (`heif-convert`, `sips`, `magick`) into PNG bytes.
pub fn decode_heic_to_png(b: &[u8], max_px: u64) -> Result<Vec<u8>, String> {
    let rgba = decode_external_tool(b, "heic", max_px)?;
    encode_rgba(&rgba, OutputFormat::Png, 90, None, None)
}

fn decode_external_tool(b: &[u8], kind: &str, max_px: u64) -> Result<RgbaImage, String> {
    use std::process::Command;
    use std::sync::atomic::{AtomicU64, Ordering};

    static SEQ: AtomicU64 = AtomicU64::new(1);
    let tmp = std::env::temp_dir().join(format!(
        "omi-dec-{}-{}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&tmp).map_err(|e| format!("tempdir: {e}"))?;
    let in_path = tmp.join(format!("in.{kind}"));
    let out_path = tmp.join("out.png");
    let cleanup = || {
        std::fs::remove_file(&in_path).ok();
        std::fs::remove_file(&out_path).ok();
        std::fs::remove_dir(&tmp).ok();
    };
    if let Err(e) = std::fs::write(&in_path, b) {
        cleanup();
        return Err(format!("write temp {kind}: {e}"));
    }

    let in_s = in_path.to_string_lossy().into_owned();
    let out_s = out_path.to_string_lossy().into_owned();
    let candidates: Vec<(&str, Vec<&str>)> = if kind == "avif" {
        vec![
            ("avifdec", vec![in_s.as_str(), out_s.as_str()]),
            (
                "ffmpeg",
                vec![
                    "-y",
                    "-v",
                    "error",
                    "-i",
                    in_s.as_str(),
                    "-frames:v",
                    "1",
                    out_s.as_str(),
                ],
            ),
        ]
    } else {
        vec![
            ("heif-convert", vec![in_s.as_str(), out_s.as_str()]),
            (
                "sips",
                vec![
                    "-s",
                    "format",
                    "png",
                    in_s.as_str(),
                    "--out",
                    out_s.as_str(),
                ],
            ),
            ("magick", vec![in_s.as_str(), out_s.as_str()]),
        ]
    };

    let mut converted = false;
    for (bin, args) in candidates {
        if let Ok(st) = Command::new(bin)
            .args(args)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            && st.success()
            && out_path.is_file()
        {
            converted = true;
            break;
        }
    }
    if !converted {
        cleanup();
        return Err(format!("no external {kind} decoder binary found"));
    }
    let png_bytes = std::fs::read(&out_path).map_err(|e| format!("read decoded png: {e}"));
    cleanup();
    let png_bytes = png_bytes?;
    decode_png(&png_bytes, max_px, false)
        .map(|(i, _, _)| i)
        .or_else(|_| decode_fallback(&png_bytes, ImageFormat::Png, max_px).map(|(i, _)| i))
}

fn decode_fallback(b: &[u8], fmt: ImageFormat, max_px: u64) -> Result<(RgbaImage, bool), String> {
    let mut lim = Limits::no_limits();
    lim.max_alloc = Some(max_px.saturating_mul(8).max(64 << 20));
    let mk = || {
        let mut r = ImageReader::with_format(Cursor::new(b), fmt);
        r.limits(lim.clone());
        r
    };
    let (w, h) = mk().into_dimensions().map_err(|e| format!("dims: {e}"))?;
    check_px(w, h, max_px)?;
    let dec = mk().decode().map_err(|e| format!("decode: {e}"))?;
    Ok((dec.to_rgba8(), !dec.color().has_alpha()))
}

pub fn apply_exif_orientation(mut r: RgbaImage, orient: u32) -> RgbaImage {
    match orient {
        2 => imageops::flip_horizontal_in_place(&mut r),
        3 => imageops::rotate180_in_place(&mut r),
        4 => imageops::flip_vertical_in_place(&mut r),
        5 | 6 => r = imageops::rotate90(&r),
        7 | 8 => r = imageops::rotate270(&r),
        _ => {}
    }
    if matches!(orient, 5 | 7) {
        imageops::flip_horizontal_in_place(&mut r);
    }
    r
}

#[inline]
fn has_transparency_slice(raw: &[u8]) -> bool {
    let (c256, t256) = raw.as_chunks::<256>();
    for chunk in c256 {
        let (w, mut a) = (chunk.as_chunks::<8>().0, [u64::MAX; 4]);
        for i in 0..8 {
            for l in 0..4 {
                a[l] &= u64::from_le_bytes(w[i + l * 8]);
            }
        }
        if ((a[0] & a[1] & a[2] & a[3]) & ALPHA_MASK) != ALPHA_MASK {
            return true;
        }
    }
    let (c8, t8) = t256.as_chunks::<8>();
    c8.iter()
        .any(|c| (u64::from_le_bytes(*c) & ALPHA_MASK) != ALPHA_MASK)
        || t8.as_chunks::<4>().0.iter().any(|p| p[3] < 255)
}

#[inline]
pub fn has_transparency_raw(raw: &[u8]) -> bool {
    if !allow_parallel() || raw.len() < (16 << 20) {
        return has_transparency_slice(raw);
    }
    let th = rayon::current_num_threads().max(1);
    let chunk = (raw.len() / th).next_multiple_of(256).max(256);
    raw.par_chunks(chunk).any(has_transparency_slice)
}

pub fn has_transparency(rgba: &RgbaImage) -> bool {
    has_transparency_raw(rgba.as_raw())
}

fn fir_buf(
    (sw, sh): (u32, u32),
    src: &[u8],
    (dw, dh): (u32, u32),
    dst: &mut [u8],
    opts: &ResizeOptions,
) -> Result<(), String> {
    let sref = ImageRef::new(sw, sh, src, PixelType::U8x4).map_err(|e| format!("{e}"))?;
    let mut di = Image::from_slice_u8(dw, dh, dst, PixelType::U8x4).map_err(|e| format!("{e}"))?;
    SIMD_RESIZER.with(|c| {
        let mut r = c.borrow_mut();
        r.resize(&sref, &mut di, Some(opts))
            .map_err(|e| format!("resize: {e}"))?;
        if r.size_of_internal_buffers() > (16 << 20) {
            r.reset_internal_buffers();
        }
        Ok(())
    })
}

pub fn resize_to_fit(
    src: &RgbaImage,
    rw: u32,
    rh: u32,
    fit: FitMode,
    max_px: u64,
) -> Result<RgbaImage, ResizeError> {
    let (sw, sh) = src.dimensions();
    let p = compute_resize_plan(sw, sh, rw, rh, fit);
    let (width, height) = (p.width, p.height);
    if (width, height) == (sw, sh) {
        return Ok(src.clone());
    }
    if u64::from(width).saturating_mul(u64::from(height)) > max_px {
        return Err(ResizeError::PixelLimitExceeded {
            width,
            height,
            max_pixels: max_px,
        });
    }
    resize_rgba_simd(
        src,
        (width, height),
        p.cover_crop,
        None,
        FilterType::Lanczos3,
    )
    .map_err(ResizeError::Failed)
}

pub(crate) fn resize_rgba_simd(
    src: &RgbaImage,
    (dw, dh): (u32, u32),
    cover: bool,
    op: Option<bool>,
    filter: FilterType,
) -> Result<RgbaImage, String> {
    let (sw, sh) = src.dimensions();
    if (sw, sh) == (dw, dh) {
        return Ok(src.clone());
    }
    if sw == 0 || sh == 0 || dw == 0 || dh == 0 {
        return Err("cannot resize zero dims".into());
    }
    let alg = if filter == FilterType::Box {
        ResizeAlg::Convolution(FilterType::Box)
    } else {
        ResizeAlg::SuperSampling(filter, 2)
    };
    let alpha = op.map_or_else(|| has_transparency(src), |o| !o);
    let mut opts = ResizeOptions::new().resize_alg(alg).use_alpha(alpha);
    if cover {
        opts = opts.fit_into_destination(Some((0.5, 0.5)));
    }
    let mut out = vec![0u8; dw as usize * dh as usize * 4];
    fir_buf((sw, sh), src.as_raw(), (dw, dh), &mut out, &opts)?;
    RgbaImage::from_raw(dw, dh, out).ok_or("resized size".into())
}

pub fn encode_rgba(
    rgba: &RgbaImage,
    fmt: OutputFormat,
    q: u8,
    icc: Option<&[u8]>,
    exif: Option<&[u8]>,
) -> Result<Vec<u8>, String> {
    encode_rgba_hint(rgba, fmt, q, icc, exif, None)
}

pub(crate) fn encode_rgba_hint(
    rgba: &RgbaImage,
    fmt: OutputFormat,
    q: u8,
    icc: Option<&[u8]>,
    exif: Option<&[u8]>,
    is_opaque: Option<bool>,
) -> Result<Vec<u8>, String> {
    let (q, (w, h)) = (q.clamp(1, 100), rgba.dimensions());
    let icc = icc.filter(|x| !x.is_empty());
    let raw_exif = exif.map(exif::strip_prefix).filter(|x| !x.is_empty());
    let (op, cap) = (
        || is_opaque.unwrap_or_else(|| !has_transparency(rgba)),
        w as usize * h as usize,
    );
    let mut meta_embedded = false;
    let encoded = match fmt {
        OutputFormat::Jpeg => {
            let (w16, h16) = (
                u16::try_from(w).map_err(|_| "JPEG width exceeds 65535")?,
                u16::try_from(h).map_err(|_| "JPEG height exceeds 65535")?,
            );
            let mut out = Vec::with_capacity((cap / 4).clamp(4096, 2 << 20));
            let mut enc = JpegEncoder::new(&mut out, q);
            enc.set_sampling_factor(SamplingFactor::F_2_2);
            if let Some(p) = icc {
                enc.add_icc_profile(p)
                    .map_err(|e| format!("JPEG ICC: {e}"))?;
            }
            if let Some(e) = raw_exif {
                let mut seg = Vec::with_capacity(6 + e.len());
                seg.extend_from_slice(b"Exif\0\0");
                seg.extend_from_slice(e);
                enc.add_app_segment(1, seg)
                    .map_err(|e| format!("JPEG EXIF: {e}"))?;
            }
            if op() {
                enc.encode(rgba.as_raw(), w16, h16, JColor::Rgba)
                    .map_err(|e| format!("JPEG: {e}"))?;
            } else {
                with_rgb_scratch(rgba, false, |rgb| {
                    enc.encode(rgb, w16, h16, JColor::Rgb)
                        .map_err(|e| format!("JPEG: {e}"))
                })?;
            }
            meta_embedded = true;
            out
        }
        OutputFormat::Png => {
            let mut out = Vec::with_capacity(cap.clamp(4096, 4 << 20));
            let mut enc =
                PngEncoder::new_with_quality(&mut out, CompressionType::Fast, PngFilterType::Sub);
            if let Some(p) = icc {
                enc.set_icc_profile(p.to_vec())
                    .map_err(|e| format!("PNG ICC: {e}"))?;
            }
            if let Some(e) = raw_exif {
                enc.set_exif_metadata(e.to_vec())
                    .map_err(|e| format!("PNG EXIF: {e}"))?;
            }
            let res = if is_opaque == Some(true) {
                with_rgb_scratch(rgba, true, |rgb| {
                    enc.write_image(rgb, w, h, ColorType::Rgb8.into())
                })
            } else {
                enc.write_image(rgba.as_raw(), w, h, ColorType::Rgba8.into())
            };
            res.map_err(|e| format!("PNG: {e}"))?;
            meta_embedded = true;
            out
        }
        OutputFormat::WebP => {
            let mut c = webp::WebPConfig::new().map_err(|_| "WebPConfig".to_string())?;
            c.lossless = i32::from(q >= 100);
            c.quality = if q >= 100 { 75.0 } else { f32::from(q) };
            c.alpha_compression = i32::from(q < 100);
            (c.method, c.thread_level) = (0, 1);
            let mem = if op() {
                with_rgb_scratch(rgba, true, |rgb| {
                    webp::Encoder::from_rgb(rgb, w, h).encode_advanced(&c)
                })
            } else {
                webp::Encoder::from_rgba(rgba.as_raw(), w, h).encode_advanced(&c)
            };
            mem.map_err(|e| format!("WebP: {e:?}"))?.to_vec()
        }
        OutputFormat::Avif => {
            let enc = ravif::Encoder::new()
                .with_quality(f32::from(q))
                .with_speed(8);
            meta_embedded = true;
            if op() {
                with_rgb_scratch(rgba, true, |rgb| {
                    enc.encode_rgb(ravif::Img::new(rgb.as_rgb(), w as usize, h as usize))
                })
            } else {
                enc.encode_rgba(ravif::Img::new(
                    rgba.as_raw().as_rgba(),
                    w as usize,
                    h as usize,
                ))
            }
            .map_err(|e| format!("AVIF: {e}"))?
            .avif_file
        }
    };
    if !meta_embedded && (icc.is_some() || raw_exif.is_some()) {
        exif::embed_metadata(encoded, fmt.detected_format(), icc, raw_exif)
    } else {
        Ok(encoded)
    }
}

pub(crate) fn scale_thumb<'a>(
    rgba: &'a RgbaImage,
    max_dim: u32,
    op: Option<bool>,
) -> Result<Cow<'a, RgbaImage>, String> {
    let (w, h) = rgba.dimensions();
    let p = compute_resize_plan(w, h, max_dim, max_dim, FitMode::ScaleDown);
    if (p.width, p.height) == (w, h) {
        return Ok(Cow::Borrowed(rgba));
    }
    resize_rgba_simd(rgba, (p.width, p.height), false, op, FilterType::CatmullRom).map(Cow::Owned)
}

pub(crate) fn encode_thumb(
    thumb: &RgbaImage,
    op: bool,
    q: u8,
    icc: Option<&[u8]>,
) -> Result<Vec<u8>, String> {
    let f = if op {
        OutputFormat::Jpeg
    } else {
        OutputFormat::Png
    };
    encode_rgba_hint(thumb, f, q, icc, None, Some(op))
}

pub fn encode_thumbnail_simd(
    rgba: &RgbaImage,
    max_dim: u32,
    q: u8,
    icc: Option<&[u8]>,
) -> Result<Vec<u8>, String> {
    if rgba.width() == 0 || rgba.height() == 0 || max_dim == 0 {
        return Ok(Vec::new());
    }
    let thumb = scale_thumb(rgba, max_dim, None)?;
    encode_thumb(&thumb, !has_transparency(&thumb), q, icc)
}

fn with_rgb_scratch<R>(rgba: &RgbaImage, opaque: bool, f: impl FnOnce(&[u8]) -> R) -> R {
    RGB_SCRATCH.with(|cell| {
        let mut rgb = cell.borrow_mut();
        rgb.resize(rgba.width() as usize * rgba.height() as usize * 3, 0);
        let (dst, src) = (rgb.as_chunks_mut::<3>().0, rgba.as_raw().as_chunks::<4>().0);
        if opaque {
            for (d, s) in dst.iter_mut().zip(src) {
                *d = [s[0], s[1], s[2]];
            }
        } else {
            for (d, p) in dst.iter_mut().zip(src) {
                let (au, inv) = (u16::from(p[3]), 255 * (255 - u16::from(p[3])));
                *d = [0, 1, 2].map(|i| div255(u16::from(p[i]) * au + inv));
            }
        }
        let res = f(&rgb);
        if rgb.capacity() > (8 << 20) {
            *rgb = Vec::new();
        }
        res
    })
}
