use std::borrow::Cow;
use std::f64::consts::{FRAC_1_SQRT_2, PI};
use std::sync::LazyLock;

use fast_image_resize::FilterType;
use image::RgbaImage;

use crate::codecs::{self, FitMode};

const TH_MAX: u32 = 100;
const PHASH_N: usize = 32;
const PHASH_LO: usize = 8;

static DCT_COS: LazyLock<[[f32; PHASH_N]; PHASH_LO]> = LazyLock::new(|| {
    std::array::from_fn(|u| {
        let s = if u == 0 { FRAC_1_SQRT_2 } else { 1.0 };
        std::array::from_fn(|x| {
            (s * ((2 * x + 1) as f64 * u as f64 * PI / (2.0 * PHASH_N as f64)).cos()) as f32
        })
    })
});

fn downscale<'a>(rgba: &'a RgbaImage, tw: u32, th: u32, op: Option<bool>) -> Cow<'a, RgbaImage> {
    let (w, h) = rgba.dimensions();
    if (w, h) == (tw, th) {
        return Cow::Borrowed(rgba);
    }
    let f = if w > tw * 4 || h > th * 4 {
        FilterType::Box
    } else {
        FilterType::Bilinear
    };
    Cow::Owned(
        codecs::resize_rgba_simd(rgba, (tw, th), false, op, f).unwrap_or_else(|_| {
            image::imageops::resize(rgba, tw, th, image::imageops::FilterType::Triangle)
        }),
    )
}

fn thumbhash_small<'a>(
    rgba: &'a RgbaImage,
    op: Option<bool>,
) -> Option<(u32, u32, Cow<'a, RgbaImage>)> {
    let (w, h) = rgba.dimensions();
    if w == 0 || h == 0 {
        return None;
    }
    let p = codecs::compute_resize_plan(w, h, TH_MAX, TH_MAX, FitMode::ScaleDown);
    Some((p.width, p.height, downscale(rgba, p.width, p.height, op)))
}

pub fn compute_visual_hashes(rgba: &RgbaImage) -> (Vec<u8>, i64) {
    compute_visual_hashes_hint(rgba, None)
}
pub fn compute_phash(rgba: &RgbaImage) -> i64 {
    compute_phash_hint(rgba, None)
}
pub fn hamming_distance(a: i64, b: i64) -> u32 {
    ((a as u64) ^ (b as u64)).count_ones()
}
pub fn compute_thumbhash(rgba: &RgbaImage) -> Vec<u8> {
    thumbhash_small(rgba, None).map_or_else(Vec::new, |(w, h, s)| {
        thumbhash::rgba_to_thumb_hash(w as usize, h as usize, s.as_raw())
    })
}

pub(crate) fn compute_visual_hashes_hint(rgba: &RgbaImage, op: Option<bool>) -> (Vec<u8>, i64) {
    let Some((w, h, s)) = thumbhash_small(rgba, op) else {
        return (Vec::new(), 0);
    };
    (
        thumbhash::rgba_to_thumb_hash(w as usize, h as usize, s.as_raw()),
        compute_phash_hint(&s, op),
    )
}

/// Downscales to `<= 100px` *before* applying EXIF orientation so portrait uploads never
/// transpose the full decoded frame just to hash it.
pub(crate) fn compute_visual_hashes_oriented(
    rgba: &RgbaImage,
    orient: u32,
    op: Option<bool>,
) -> (Vec<u8>, i64) {
    if orient == 1 {
        return compute_visual_hashes_hint(rgba, op);
    }
    let Some((_, _, s)) = thumbhash_small(rgba, op) else {
        return (Vec::new(), 0);
    };
    let oriented = codecs::apply_exif_orientation(s.into_owned(), orient);
    let (w, h) = oriented.dimensions();
    (
        thumbhash::rgba_to_thumb_hash(w as usize, h as usize, oriented.as_raw()),
        compute_phash_hint(&oriented, op),
    )
}

fn compute_phash_hint(rgba: &RgbaImage, is_opaque: Option<bool>) -> i64 {
    if rgba.width() == 0 || rgba.height() == 0 {
        return 0;
    }
    let small = downscale(rgba, PHASH_N as u32, PHASH_N as u32, is_opaque);
    let opaque = is_opaque == Some(true);
    let mut gray = [[0.0f32; PHASH_N]; PHASH_N];
    for (row, src) in gray
        .iter_mut()
        .zip(small.as_raw().as_chunks::<{ PHASH_N * 4 }>().0)
    {
        for (cell, px) in row.iter_mut().zip(src.as_chunks::<4>().0) {
            let a = f32::from(px[3]);
            let [r, g, b] = [0, 1, 2].map(|i| {
                let c = f32::from(px[i]);
                if opaque || px[3] == 255 {
                    c
                } else {
                    c * (a / 255.0) + (255.0 - a)
                }
            });
            *cell = 0.299 * r + 0.587 * g + 0.114 * b;
        }
    }
    let cos = &*DCT_COS;
    let mut row_dct = [[0.0f32; PHASH_N]; PHASH_LO];
    for (col, cu) in row_dct.iter_mut().zip(cos) {
        for (slot, gr) in col.iter_mut().zip(&gray) {
            *slot = gr.iter().zip(cu).map(|(&g, &c)| g * c).sum();
        }
    }
    let (mut ac, mut idx) = ([0.0f32; PHASH_LO * PHASH_LO - 1], 0);
    for (v, cv) in cos.iter().enumerate() {
        for (u, col) in row_dct.iter().enumerate() {
            if v != 0 || u != 0 {
                ac[idx] = col.iter().zip(cv).map(|(&d, &c)| d * c).sum();
                idx += 1;
            }
        }
    }
    let mut sc = ac;
    let (_, &mut med, _) = sc.select_nth_unstable_by(ac.len() / 2, f32::total_cmp);
    ac.iter().enumerate().fold(
        0u64,
        |b, (i, &v)| if v > med { b | (1 << (63 - i)) } else { b },
    ) as i64
}
