use std::cell::RefCell;

use ab_glyph::{Font, PxScale};
use base64::{Engine, engine::general_purpose::STANDARD as B64};
use image::codecs::png::{CompressionType, FilterType as PngFilterType, PngEncoder};
use image::{ColorType, ImageEncoder};
use rand::{Rng, RngExt};

use crate::codecs::div255;
use crate::watermark::embedded_font;

thread_local! {
    static SCRATCH: RefCell<(Vec<u8>, Vec<u8>)> = const { RefCell::new((Vec::new(), Vec::new())) };
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CaptchaCharset {
    #[default]
    Digits,
    Alphanumeric,
}

crate::pub_dto!(
    #[derive(Debug, Clone, PartialEq, Eq)] struct CaptchaConfig;
        width: u32, height: u32, length: usize, charset: CaptchaCharset, noise_lines: usize, noise_dots: usize;
    #[derive(Debug, Clone, PartialEq, Eq)] struct GeneratedCaptcha;
        code: String, png_bytes: Vec<u8>, width: u32, height: u32;
);

impl Default for CaptchaConfig {
    fn default() -> Self {
        Self {
            width: 240,
            height: 80,
            length: 5,
            charset: CaptchaCharset::Digits,
            noise_lines: 5,
            noise_dots: 80,
        }
    }
}

impl GeneratedCaptcha {
    pub fn to_data_uri(&self) -> String {
        format!("data:image/png;base64,{}", B64.encode(&self.png_bytes))
    }
}

pub fn generate_captcha() -> Result<GeneratedCaptcha, String> {
    generate_captcha_with_config(&CaptchaConfig::default())
}

pub fn generate_captcha_with_config(cfg: &CaptchaConfig) -> Result<GeneratedCaptcha, String> {
    if cfg.width < 60 || cfg.height < 24 {
        return Err("captcha dimensions must be at least 60x24".into());
    }
    if u64::from(cfg.width).saturating_mul(u64::from(cfg.height)) > 4_000_000 {
        return Err("captcha exceeds max pixels".into());
    }
    if cfg.length == 0 || cfg.length > 16 {
        return Err("captcha length must be 1..=16".into());
    }
    let mut rng = rand::rng();
    let alpha: &[u8] = if cfg.charset == CaptchaCharset::Digits {
        b"0123456789"
    } else {
        b"23456789ABCDEFGHJKLMNPQRSTUVWXYZ"
    };
    let code: String = (0..cfg.length)
        .map(|_| alpha[rng.random_range(0..alpha.len())] as char)
        .collect();
    let png_bytes = SCRATCH.with(|c| render_into(&mut c.borrow_mut(), &code, cfg, &mut rng))?;
    Ok(GeneratedCaptcha {
        code,
        png_bytes,
        width: cfg.width,
        height: cfg.height,
    })
}

fn render_into<R: Rng>(
    (rgb, mask): &mut (Vec<u8>, Vec<u8>),
    code: &str,
    cfg: &CaptchaConfig,
    rng: &mut R,
) -> Result<Vec<u8>, String> {
    const PAL: [u32; 6] = [0x1c3f84, 0x882438, 0x186a4a, 0x622c80, 0x924a16, 0x204860];
    let (w, h) = (cfg.width as usize, cfg.height as usize);
    let bg = [0u8; 3].map(|_| rng.random_range(240..=250));
    rgb.resize(w * h * 3, 0);
    let (sx, sy) = ((w / 8).max(1), (h / 8).max(1));
    for (y, row) in rgb.chunks_exact_mut(w * 3).enumerate() {
        let dy = (y / sy).min(7) as u8;
        for (b, ch) in row.chunks_mut(sx * 3).enumerate() {
            let dx = b.min(7) as u8;
            ch.as_chunks_mut::<3>()
                .0
                .fill([bg[0] - dx, bg[1] - dy, bg[2] - ((dx + dy) >> 1)]);
        }
    }
    let put = |buf: &mut [u8], x: usize, y: usize, col: [u8; 3]| {
        buf[(y * w + x) * 3..(y * w + x) * 3 + 3].copy_from_slice(&col);
    };
    for _ in 0..cfg.noise_dots {
        let col = [0u8; 3].map(|_| rng.random_range(155..=215));
        let (cx, cy, r) = (
            rng.random_range(0..w),
            rng.random_range(0..h),
            rng.random_range(1..=2),
        );
        for y in cy.saturating_sub(r)..=(cy + r).min(h - 1) {
            for x in cx.saturating_sub(r)..=(cx + r).min(w - 1) {
                put(rgb, x, y, col);
            }
        }
    }
    let (font, mx) = (embedded_font(), (w as f32 * 0.08).max(8.0));
    let slot = (w as f32 - mx * 2.0).max(1.0) / code.chars().count().max(1) as f32;
    let lo_fs = (h as f32 * 0.56).max(16.0);
    let hi_fs = (h as f32 * 0.72).max(lo_fs + 1.0);
    for (idx, ch) in code.chars().enumerate() {
        let sc = PxScale::from(rng.random_range(lo_fs..=hi_fs));
        let Some(outl) = font.outline_glyph(font.glyph_id(ch).with_scale(sc)) else {
            continue;
        };
        let bb = outl.px_bounds();
        let (gw, gh) = (
            bb.width().ceil().max(1.0) as usize,
            bb.height().ceil().max(1.0) as usize,
        );
        mask.clear();
        mask.resize(gw * gh, 0);
        outl.draw(|x, y, c| {
            if (x as usize) < gw && (y as usize) < gh {
                mask[y as usize * gw + x as usize] = (c * 255.0).round().clamp(0.0, 255.0) as u8;
            }
        });
        let [_, r, g, b] = PAL[rng.random_range(0..6)].to_be_bytes();
        let (sa, ca) = rng.random_range(-22.0f32..=22.0f32).to_radians().sin_cos();
        let (gwf, ghf) = (gw as f32, gh as f32);
        let (rw, rh) = (
            (gwf * ca.abs() + ghf * sa.abs()).ceil(),
            (gwf * sa.abs() + ghf * ca.abs()).ceil(),
        );
        let cx = mx + slot * (idx as f32 + 0.5) + rng.random_range(-slot * 0.12..=slot * 0.12);
        let cy = rng.random_range(0.0..=(h as f32 - rh).max(0.0)) + rh * 0.5;
        let x0 = (cx - rw * 0.5).floor().max(0.0) as usize;
        let x1 = (cx + rw * 0.5).ceil().min(w as f32) as usize;
        let y0 = (cy - rh * 0.5).floor().max(0.0) as usize;
        let y1 = (cy + rh * 0.5).ceil().min(h as f32) as usize;
        for dy in y0..y1 {
            let (ry, rx0) = (dy as f32 + 0.5 - cy, x0 as f32 + 0.5 - cx);
            let (mut gx, mut gy) = (
                rx0 * ca + ry * sa + gwf * 0.5,
                -rx0 * sa + ry * ca + ghf * 0.5,
            );
            for px in &mut rgb[dy * w * 3..(dy + 1) * w * 3].as_chunks_mut::<3>().0[x0..x1] {
                if gx >= 0.0 && gy >= 0.0 && gx < gwf && gy < ghf {
                    let a = mask[gy as usize * gw + gx as usize];
                    if a > 0 {
                        let (au, inv) = (u16::from(a), 255 - u16::from(a));
                        for (d, c) in px.iter_mut().zip([r, g, b]) {
                            *d = div255(u16::from(c) * au + u16::from(*d) * inv);
                        }
                    }
                }
                gx += ca;
                gy -= sa;
            }
        }
    }
    for _ in 0..cfg.noise_lines {
        let col = [0u8; 3].map(|_| rng.random_range(135..=205));
        let (x0, y0) = (
            rng.random_range(0..=(w * 35 / 100) as i32),
            rng.random_range(0..h as i32),
        );
        let (x1, y1) = (
            rng.random_range((w * 65 / 100) as i32..w as i32),
            rng.random_range(0..h as i32),
        );
        let steps = (x1 - x0).abs().max((y1 - y0).abs()).max(1);
        for i in 0..=steps {
            put(
                rgb,
                (x0 + (x1 - x0) * i / steps) as usize,
                (y0 + (y1 - y0) * i / steps) as usize,
                col,
            );
        }
    }
    let mut out = Vec::with_capacity((w * h) / 2);
    PngEncoder::new_with_quality(&mut out, CompressionType::Fast, PngFilterType::Sub)
        .write_image(rgb, cfg.width, cfg.height, ColorType::Rgb8.into())
        .map_err(|e| format!("captcha PNG: {e}"))?;
    if rgb.capacity() > 1 << 20 {
        *rgb = Vec::new();
    }
    if mask.capacity() > 256 << 10 {
        *mask = Vec::new();
    }
    Ok(out)
}
