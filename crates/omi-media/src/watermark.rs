use std::fs;
use std::io::Read;
use std::sync::{Arc, LazyLock};
use std::time::UNIX_EPOCH;

use ab_glyph::{FontRef, PxScale};
use base64::{Engine, engine::general_purpose::STANDARD as B64};
use image::{Rgba, RgbaImage, imageops};
use imageproc::drawing::{draw_text_mut, text_size};
use imageproc::geometric_transformations::{Border, Interpolation, rotate_about_center};
use moka::ops::compute::Op;
use moka::sync::Cache;
use rayon::prelude::*;
use sha2::{Digest, Sha256};

use crate::codecs::{self, check_px, div255};
use crate::protocol::{WatermarkConfig, WatermarkPosition, probe_and_guard_image};

const STAMP_CACHE_MAX_BYTES: u64 = 16 << 20;
const MAX_WATERMARK_BYTES: u64 = 16 << 20;

static FONT: LazyLock<FontRef<'static>> = LazyLock::new(|| {
    FontRef::try_from_slice(include_bytes!("assets/Roboto-Regular.ttf")).expect("Roboto font")
});
pub(crate) fn embedded_font() -> &'static FontRef<'static> {
    &FONT
}

struct Stamp(u32, u32, Vec<(u32, u32, u32, u32)>, Vec<[u8; 4]>);

#[derive(Hash, PartialEq, Eq)]
enum StampKey {
    Text {
        text: String,
        fs: u32,
        op: u32,
        ang: u32,
    },
    Image {
        b64_hash: [u8; 32],
        path: String,
        op: u32,
        ang: u32,
        len: u64,
        mtime_ns: u128,
    },
}

static STAMP_CACHE: LazyLock<Cache<StampKey, Arc<Stamp>>> = LazyLock::new(|| {
    Cache::builder()
        .max_capacity(STAMP_CACHE_MAX_BYTES)
        .weigher(|_: &StampKey, s: &Arc<Stamp>| {
            (s.3.len() * 4 + s.2.len() * 16 + 128).min(u32::MAX as usize) as u32
        })
        .build()
});

#[inline]
fn fin(v: f32, d: f32) -> f32 {
    if v.is_finite() { v } else { d }
}
#[inline]
fn norm_op(op: f32) -> f32 {
    fin(op, 0.5).clamp(0.0, 1.0)
}

pub fn is_active(cfg: &WatermarkConfig) -> bool {
    match cfg {
        WatermarkConfig::None => false,
        WatermarkConfig::Text { text, opacity, .. } => {
            norm_op(*opacity) > 0.0 && !text.trim().is_empty()
        }
        WatermarkConfig::Image {
            image_base64: b,
            image_path: p,
            opacity,
            ..
        } => norm_op(*opacity) > 0.0 && (!b.trim().is_empty() || !p.trim().is_empty()),
    }
}

pub fn apply_watermark(
    base: &mut RgbaImage,
    cfg: &WatermarkConfig,
    max_px: u64,
) -> Result<(), String> {
    cfg.validate()?;
    apply_watermark_hint(base, cfg, max_px, None)
}

pub(crate) fn apply_watermark_hint(
    base: &mut RgbaImage,
    cfg: &WatermarkConfig,
    max_px: u64,
    base_opaque: Option<bool>,
) -> Result<(), String> {
    if !is_active(cfg) {
        return Ok(());
    }
    let (pos, stamp) = match cfg {
        WatermarkConfig::None => return Ok(()),
        WatermarkConfig::Text {
            text,
            position,
            opacity,
            angle,
            font_size: f,
        } => {
            let (op, ang, t) = (norm_op(*opacity), fin(*angle, 0.0), text.trim());
            let fs = if f.is_finite() && *f > 0.0 {
                f.clamp(8.0, 512.0)
            } else {
                24.0
            };
            let key = StampKey::Text {
                text: t.to_owned(),
                fs: fs.to_bits(),
                op: op.to_bits(),
                ang: ang.to_bits(),
            };
            let s = cached_stamp(key, ang, max_px, || render_text(t, fs, op, max_px))?;
            (*position, s)
        }
        WatermarkConfig::Image {
            image_base64: b,
            image_path: p,
            position,
            opacity,
            angle,
        } => {
            let (op, ang, b64, path) = (norm_op(*opacity), fin(*angle, 0.0), b.trim(), p.trim());
            let b64_hash = if b64.is_empty() {
                [0u8; 32]
            } else {
                Sha256::digest(b64.as_bytes()).into()
            };
            let (len, mtime_ns) = if !path.is_empty()
                && let Ok(m) = fs::metadata(path)
            {
                let mt = m
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map_or(0, |d| d.as_nanos());
                (m.len(), mt)
            } else {
                (0, 0)
            };
            let key = StampKey::Image {
                b64_hash,
                path: path.to_owned(),
                op: op.to_bits(),
                ang: ang.to_bits(),
                len,
                mtime_ns,
            };
            let s = cached_stamp(key, ang, max_px, || load_image(b64, path, op, max_px))?;
            (*position, s)
        }
    };
    if !stamp.2.is_empty() {
        place_stamp(base, &stamp, pos, base_opaque == Some(true));
    }
    Ok(())
}

fn cached_stamp(
    key: StampKey,
    ang: f32,
    max_px: u64,
    build: impl FnOnce() -> Result<RgbaImage, String>,
) -> Result<Arc<Stamp>, String> {
    if let Some(arc) = STAMP_CACHE.get(&key) {
        return Ok(arc);
    }
    let mut uncached = None;
    let res =
        STAMP_CACHE
            .entry(key)
            .and_try_compute_with(|entry| -> Result<Op<Arc<Stamp>>, String> {
                if entry.is_some() {
                    return Ok(Op::Nop);
                }
                let img = rotate_stamp(build()?, ang, max_px)?;
                let (w, h) = img.dimensions();
                let (mut rows, mut px) = (Vec::with_capacity(h as usize), Vec::new());
                for (y, row) in img.as_raw().chunks_exact(w as usize * 4).enumerate() {
                    let sl = row.as_chunks::<4>().0;
                    let Some(x0) = sl.iter().position(|p| p[3] != 0) else {
                        continue;
                    };
                    let x1 = sl.iter().rposition(|p| p[3] != 0).expect("x0") + 1;
                    let off = px.len() as u32;
                    for &p in &sl[x0..x1] {
                        let a = u16::from(p[3]);
                        let pm = |c| div255(u16::from(c) * a);
                        px.push([pm(p[0]), pm(p[1]), pm(p[2]), p[3]]);
                    }
                    rows.push((y as u32, x0 as u32, (x1 - x0) as u32, off));
                }
                let built = Arc::new(Stamp(w, h, rows, px));
                if (built.3.len() * 4 + built.2.len() * 16) as u64 <= STAMP_CACHE_MAX_BYTES {
                    Ok(Op::Put(built))
                } else {
                    uncached = Some(built);
                    Ok(Op::Nop)
                }
            })?;
    Ok(match res.into_entry() {
        Some(e) => e.into_value(),
        None => uncached.expect("stamp populated on uncached miss"),
    })
}

fn render_text(text: &str, fs: f32, op: f32, max_px: u64) -> Result<RgbaImage, String> {
    let (font, scale) = (embedded_font(), PxScale::from(fs));
    let (tw, th) = text_size(scale, font, text);
    let pad = ((fs * 0.35).ceil() as u32).max(4);
    let sh = ((fs * 0.06).round() as i32).clamp(1, 3);
    let extra = pad * 2 + sh as u32;
    let cw = tw.max(1).checked_add(extra).ok_or("wm w overflow")?;
    let ch = th
        .max(fs.ceil() as u32)
        .max(1)
        .checked_add(extra)
        .ok_or("wm h overflow")?;
    check_px(cw, ch, max_px)?;
    let mut c = RgbaImage::from_pixel(cw, ch, Rgba([0; 4]));
    let sa = (op * 114.75).round().clamp(1.0, 255.0) as u8;
    let ma = (op * 255.0).round().clamp(1.0, 255.0) as u8;
    for (o, col) in [(sh, Rgba([0, 0, 0, sa])), (0, Rgba([255, 255, 255, ma]))] {
        draw_text_mut(
            &mut c,
            col,
            pad as i32 + o,
            pad as i32 + o,
            scale,
            font,
            text,
        );
    }
    Ok(c)
}

fn load_image(b64: &str, path: &str, op: f32, max_px: u64) -> Result<RgbaImage, String> {
    let raw = if !b64.is_empty() {
        let s = b64
            .strip_prefix("data:")
            .and_then(|s| s.split_once("base64,"))
            .map_or(b64, |(_, v)| v)
            .trim();
        if s.len() as u64 > (MAX_WATERMARK_BYTES * 4) / 3 + 64 {
            return Err("watermark image_base64 exceeds size limit".into());
        }
        let dec = B64
            .decode(s)
            .map_err(|e| format!("invalid image_base64: {e}"))?;
        if dec.len() as u64 > MAX_WATERMARK_BYTES {
            return Err("watermark image_base64 exceeds size limit".into());
        }
        dec
    } else {
        let f = fs::File::open(path).map_err(|e| format!("read watermark image_path: {e}"))?;
        let meta = f
            .metadata()
            .map_err(|e| format!("stat watermark image_path: {e}"))?;
        if !meta.is_file() {
            return Err("watermark image_path must be a regular file".into());
        }
        if meta.len() > MAX_WATERMARK_BYTES {
            return Err("watermark image_path exceeds size limit".into());
        }
        let mut buf = Vec::new();
        f.take(MAX_WATERMARK_BYTES + 1)
            .read_to_end(&mut buf)
            .map_err(|e| format!("read watermark image_path: {e}"))?;
        if buf.len() as u64 > MAX_WATERMARK_BYTES {
            return Err("watermark image_path exceeds size limit".into());
        }
        buf
    };
    let probe =
        probe_and_guard_image(&raw, max_px).map_err(|e| format!("invalid watermark: {e:?}"))?;
    let mut stamp = codecs::decode_rgba_simd(&raw, probe.format, max_px)?;
    if (op - 1.0).abs() > f32::EPSILON {
        for px in stamp.as_mut().as_chunks_mut::<4>().0 {
            px[3] = (f32::from(px[3]) * op).round().clamp(0.0, 255.0) as u8;
        }
    }
    Ok(stamp)
}

fn rotate_stamp(stamp: RgbaImage, angle_deg: f32, max_px: u64) -> Result<RgbaImage, String> {
    let norm = angle_deg % 360.0;
    if norm.abs() < 0.01 {
        return Ok(stamp);
    }
    let rad = norm.to_radians();
    let ((sin, cos), (w, h)) = (rad.sin_cos(), stamp.dimensions());
    let (ca, sa) = (cos.abs(), sin.abs());
    let rw = (w as f32 * ca + h as f32 * sa).ceil().max(1.0) as u32;
    let rh = (w as f32 * sa + h as f32 * ca).ceil().max(1.0) as u32;
    let (ww, wh) = (w.max(rw), h.max(rh));
    check_px(ww, wh, max_px)?;
    let mut pad = RgbaImage::from_pixel(ww, wh, Rgba([0; 4]));
    imageops::replace(
        &mut pad,
        &stamp,
        i64::from((ww - w) / 2),
        i64::from((wh - h) / 2),
    );
    let bg = Border::Constant(Rgba([0; 4]));
    let rot = rotate_about_center(&pad, rad, Interpolation::Bilinear, bg);
    if (ww, wh) == (rw, rh) {
        return Ok(rot);
    }
    Ok(imageops::crop_imm(&rot, (ww - rw) / 2, (wh - rh) / 2, rw, rh).to_image())
}

#[inline(always)]
fn blend_over_opaque(d: &mut [u8; 4], s: [u8; 4]) {
    let inv = 255u16.wrapping_sub(u16::from(s[3]));
    d[0] = s[0].saturating_add(div255(u16::from(d[0]).wrapping_mul(inv)));
    d[1] = s[1].saturating_add(div255(u16::from(d[1]).wrapping_mul(inv)));
    d[2] = s[2].saturating_add(div255(u16::from(d[2]).wrapping_mul(inv)));
}

fn blend_alpha(d: &mut [u8; 4], s: [u8; 4]) {
    match s[3] {
        0 => {}
        255 => *d = s,
        _ if d[3] == 255 => blend_over_opaque(d, s),
        sa => {
            let da = u32::from(div255(u16::from(d[3]) * (255 - u16::from(sa))));
            let oa = (u32::from(sa) + da).min(255);
            if oa == 0 {
                *d = [0; 4];
                return;
            }
            let ch =
                |sc, dc| ((u32::from(sc) * 255 + u32::from(dc) * da + oa / 2) / oa).min(255) as u8;
            *d = [ch(s[0], d[0]), ch(s[1], d[1]), ch(s[2], d[2]), oa as u8];
        }
    }
}

fn blend_band(
    band: &mut [u8],
    bw_u32: u32,
    (y0, y1): (i64, i64),
    st: &Stamp,
    (dx, dy): (i64, i64),
    op: bool,
) {
    let (bw, rb) = (i64::from(bw_u32), bw_u32 as usize * 4);
    if dx >= bw || dx + i64::from(st.0) <= 0 || dy >= y1 || dy + i64::from(st.1) <= y0 {
        return;
    }
    for &(sy, xs, len, off) in &st.2 {
        let by = dy + i64::from(sy);
        if by < y0 || by >= y1 {
            continue;
        }
        let (x0, x1) = (
            (dx + i64::from(xs)).max(0),
            (dx + i64::from(xs + len)).min(bw),
        );
        if x0 >= x1 {
            continue;
        }
        let n = (x1 - x0) as usize;
        let s0 = off as usize + (x0 - (dx + i64::from(xs))) as usize;
        let ry = (by - y0) as usize;
        let row = band[ry * rb..(ry + 1) * rb].as_chunks_mut::<4>().0;
        let (dst, src) = (&mut row[x0 as usize..x0 as usize + n], &st.3[s0..s0 + n]);
        if op || dst.iter().all(|p| p[3] == 255) {
            dst.iter_mut()
                .zip(src)
                .for_each(|(d, &s)| blend_over_opaque(d, s));
        } else {
            dst.iter_mut()
                .zip(src)
                .for_each(|(d, &s)| blend_alpha(d, s));
        }
    }
}

fn place_stamp(base: &mut RgbaImage, st: &Stamp, pos: WatermarkPosition, op: bool) {
    let ((bw, bh), (sw, sh)) = (base.dimensions(), (st.0, st.1));
    if bw == 0 || bh == 0 || sw == 0 || sh == 0 {
        return;
    }
    if pos == WatermarkPosition::Tile {
        let sx = i64::from(sw + (sw / 2).max(24));
        let sy = i64::from(sh + (sh / 2).max(24));
        let rb = bw as usize * 4;
        let run = |by0: i64, band: &mut [u8]| {
            let (by1, mut row, mut y) =
                (by0 + (band.len() / rb) as i64, 0i64, -(i64::from(sh) / 3));
            while y < by1 {
                if y + i64::from(sh) > by0 {
                    let mut x = -(i64::from(sw) / 3) - if row & 1 == 0 { 0 } else { sx / 2 };
                    while x < i64::from(bw) {
                        blend_band(band, bw, (by0, by1), st, (x, y), op);
                        x += sx;
                    }
                }
                y += sy;
                row += 1;
            }
        };
        if codecs::allow_parallel() && u64::from(bw) * u64::from(bh) >= 2_000_000 && bh >= 128 {
            let th = rayon::current_num_threads().max(1);
            let rpb = (bh as usize).div_ceil(th);
            base.as_mut()
                .par_chunks_mut(rpb * rb)
                .enumerate()
                .for_each(|(bi, b)| run((bi * rpb) as i64, b));
        } else {
            run(0, base.as_mut());
        }
        return;
    }
    let m = ((bw.min(bh) as f32) * 0.03).round().clamp(8.0, 48.0) as i64;
    let idx = pos as u8;
    let ax = |mode, b: u32, s: u32| match mode {
        0 => m,
        1 => (i64::from(b) - i64::from(s)) / 2,
        _ => i64::from(b) - i64::from(s) - m,
    };
    let dxy = (ax(idx % 3, bw, sw), ax(idx / 3, bh, sh));
    blend_band(base.as_mut(), bw, (0, i64::from(bh)), st, dxy, op);
}
