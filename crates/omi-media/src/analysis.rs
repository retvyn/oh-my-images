use std::collections::HashMap;

use image::RgbaImage;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::codecs::{self, FitMode, OutputFormat};
use crate::exif;
use crate::protocol::DetectedFormat;

const HIST_BINS: usize = 32;
pub const MODERATION_PREVIEW_MAX_DIM: u32 = 1536;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RgbHistogram {
    pub r: [u32; HIST_BINS],
    pub g: [u32; HIST_BINS],
    pub b: [u32; HIST_BINS],
    pub luma: [u32; HIST_BINS],
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct AigcMetadata {
    pub label: String,
    pub content_producer: String,
    pub produce_id: String,
    pub raw_json: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct ImageVisualAnalysis {
    pub dominant_colors: Vec<String>,
    pub rgb_histogram: Option<RgbHistogram>,
    pub has_gps: bool,
    pub taken_at: Option<String>,
    pub aigc_metadata: Option<AigcMetadata>,
}

/// Computes a normalized (0..=1000) 32-bin RGB + luminance histogram from an RGBA image.
pub fn compute_rgb_histogram(rgba: &RgbaImage) -> RgbHistogram {
    let mut r = [0u64; HIST_BINS];
    let mut g = [0u64; HIST_BINS];
    let mut b = [0u64; HIST_BINS];
    let mut luma = [0u64; HIST_BINS];

    let raw = rgba.as_raw();
    let total_px = (raw.len() / 4).max(1);
    // Stride sampling for huge images keeps analysis sub-millisecond while preserving distribution.
    let step = (total_px / 65_536).max(1);
    for px in raw.as_chunks::<4>().0.iter().step_by(step) {
        if px[3] < 16 {
            continue;
        }
        r[usize::from(px[0] >> 3)] += 1;
        g[usize::from(px[1] >> 3)] += 1;
        b[usize::from(px[2] >> 3)] += 1;
        let y = ((77 * u32::from(px[0]) + 150 * u32::from(px[1]) + 29 * u32::from(px[2])) >> 8)
            .min(255) as u8;
        luma[usize::from(y >> 3)] += 1;
    }

    let norm = |arr: [u64; HIST_BINS]| -> [u32; HIST_BINS] {
        let max = arr.iter().copied().max().unwrap_or(0).max(1);
        std::array::from_fn(|i| ((arr[i] * 1000) / max) as u32)
    };
    RgbHistogram {
        r: norm(r),
        g: norm(g),
        b: norm(b),
        luma: norm(luma),
    }
}

/// Extracts up to `max_colors` visually distinct dominant hex colors (e.g. `#1a3b5c`).
pub fn extract_dominant_colors(rgba: &RgbaImage, max_colors: usize) -> Vec<String> {
    let lim = max_colors.clamp(1, 8);
    let raw = rgba.as_raw();
    let total_px = (raw.len() / 4).max(1);
    let step = (total_px / 16_384).max(1);

    // 4-bit per channel quantization (4096 buckets) with weighted centroid accumulation.
    let mut buckets: HashMap<u16, (u64, u64, u64, u64)> = HashMap::new();
    for px in raw.as_chunks::<4>().0.iter().step_by(step) {
        if px[3] < 32 {
            continue;
        }
        let key =
            (u16::from(px[0] >> 4) << 8) | (u16::from(px[1] >> 4) << 4) | u16::from(px[2] >> 4);
        let e = buckets.entry(key).or_insert((0, 0, 0, 0));
        e.0 += 1;
        e.1 += u64::from(px[0]);
        e.2 += u64::from(px[1]);
        e.3 += u64::from(px[2]);
    }

    let mut ranked: Vec<(u64, (u8, u8, u8))> = buckets
        .into_values()
        .filter(|(c, ..)| *c > 0)
        .map(|(c, sr, sg, sb)| (c, ((sr / c) as u8, (sg / c) as u8, (sb / c) as u8)))
        .collect();
    ranked.sort_unstable_by_key(|a| std::cmp::Reverse(a.0));

    let mut chosen: Vec<(u8, u8, u8)> = Vec::with_capacity(lim);
    for (_, rgb) in ranked {
        let too_close = chosen.iter().any(|&c| {
            let dr = i32::from(c.0) - i32::from(rgb.0);
            let dg = i32::from(c.1) - i32::from(rgb.1);
            let db = i32::from(c.2) - i32::from(rgb.2);
            dr * dr + dg * dg + db * db < 38 * 38
        });
        if !too_close {
            chosen.push(rgb);
            if chosen.len() >= lim {
                break;
            }
        }
    }
    chosen
        .into_iter()
        .map(|(r, g, b)| format!("#{r:02x}{g:02x}{b:02x}"))
        .collect()
}

/// Checks whether parsed EXIF metadata contains GPS coordinates.
pub fn extract_exif_has_gps(raw_exif: &Map<String, Value>) -> bool {
    raw_exif.keys().any(|k| {
        let lo = k.to_ascii_lowercase();
        lo.starts_with("gps") || lo.contains("latitude") || lo.contains("longitude")
    })
}

/// Parses EXIF `DateTimeOriginal` / `CreateDate` / `DateTimeDigitized` (`YYYY:MM:DD HH:MM:SS`)
/// into an RFC 3339 UTC timestamp string.
pub fn extract_exif_taken_at(raw_exif: &Map<String, Value>) -> Option<String> {
    for key in [
        "DateTimeOriginal",
        "CreateDate",
        "DateTimeDigitized",
        "DateTime",
    ] {
        let Some(raw) = raw_exif.get(key).and_then(Value::as_str).map(str::trim) else {
            continue;
        };
        if raw.len() >= 19 {
            let b = raw.as_bytes();
            if b[4] == b':'
                && b[7] == b':'
                && (b[10] == b' ' || b[10] == b'T')
                && b[13] == b':'
                && b[16] == b':'
            {
                let iso = format!(
                    "{}-{}-{}T{}Z",
                    &raw[0..4],
                    &raw[5..7],
                    &raw[8..10],
                    &raw[11..19]
                );
                if iso[0..4].bytes().all(|c| c.is_ascii_digit()) {
                    return Some(iso);
                }
            }
        }
    }
    None
}

fn parse_aigc_json_str(raw: &str) -> Option<AigcMetadata> {
    let trimmed = raw.trim().trim_start_matches("AIGC:").trim();
    let start = trimmed.find('{')?;
    let end = trimmed.rfind('}')?;
    if end <= start {
        return None;
    }
    let slice = &trimmed[start..=end];
    let val: Value = serde_json::from_str(slice).ok()?;
    let obj = val.get("AIGC").and_then(Value::as_object).or_else(|| {
        let m = val.as_object()?;
        (m.contains_key("ContentProducer")
            || m.contains_key("ProduceID")
            || m.contains_key("Label"))
        .then_some(m)
    })?;
    let get_s = |k: &str| {
        obj.get(k)
            .and_then(|v| {
                v.as_str()
                    .map(str::to_string)
                    .or_else(|| Some(v.to_string()))
            })
            .unwrap_or_default()
    };
    let label = get_s("Label");
    let content_producer = get_s("ContentProducer");
    let produce_id = get_s("ProduceID");
    if label.is_empty() && content_producer.is_empty() && produce_id.is_empty() {
        return None;
    }
    Some(AigcMetadata {
        label,
        content_producer,
        produce_id,
        raw_json: slice.to_string(),
    })
}

/// Detects China GB 45438-2025 implicit AIGC metadata in PNG `tEXt`/`iTXt`, JPEG `COM`/`APP1`, or WebP `XMP `.
pub fn extract_aigc_metadata(bytes: &[u8], fmt: DetectedFormat) -> Option<AigcMetadata> {
    match fmt {
        DetectedFormat::Png if bytes.len() > 8 => {
            let mut found = None;
            exif::walk_chunks(&bytes[8..], 8, true, &mut |_, _, tag, payload| {
                if matches!(tag, b"tEXt" | b"iTXt")
                    && let Some(nul) = payload.iter().position(|&b| b == 0)
                {
                    let kw = std::str::from_utf8(&payload[..nul]).unwrap_or("");
                    if kw.eq_ignore_ascii_case("AIGC") || kw.to_ascii_lowercase().contains("xmp") {
                        let txt = String::from_utf8_lossy(&payload[nul + 1..]);
                        if let Some(meta) = parse_aigc_json_str(&txt) {
                            found = Some(meta);
                            return false;
                        }
                    }
                }
                true
            })
            .ok();
            found
        }
        DetectedFormat::Jpeg => {
            let mut found = None;
            exif::walk_jpeg(bytes, |_, _, marker, payload| {
                if found.is_none() && (marker == 0xFE || marker == 0xE1) {
                    let txt = String::from_utf8_lossy(payload);
                    if txt.contains("AIGC") || txt.contains("ContentProducer") {
                        found = parse_aigc_json_str(&txt);
                    }
                }
            })
            .ok();
            found
        }
        DetectedFormat::WebP if bytes.len() > 12 => {
            let mut found = None;
            exif::walk_chunks(&bytes[12..], 12, false, &mut |_, _, tag, payload| {
                if tag == b"XMP " {
                    let txt = String::from_utf8_lossy(payload);
                    if let Some(meta) = parse_aigc_json_str(&txt) {
                        found = Some(meta);
                        return false;
                    }
                }
                true
            })
            .ok();
            found
        }
        _ => None,
    }
}

/// Re-embeds China AIGC implicit metadata into PNG (`tEXt` chunk `AIGC`) or JPEG (`COM` segment)
/// so privacy EXIF can be stripped without losing regulatory AIGC provenance tags.
pub fn embed_aigc_metadata(bytes: Vec<u8>, fmt: DetectedFormat, meta: &AigcMetadata) -> Vec<u8> {
    if meta.raw_json.is_empty() || meta.raw_json.len() > 16_384 {
        return bytes;
    }
    match fmt {
        DetectedFormat::Jpeg if bytes.len() >= 4 && bytes[0..2] == [0xFF, 0xD8] => {
            let payload = meta.raw_json.as_bytes();
            let seg_len = payload.len() + 2;
            if seg_len > usize::from(u16::MAX) {
                return bytes;
            }
            let mut out = Vec::with_capacity(bytes.len() + 2 + seg_len);
            out.extend_from_slice(&bytes[0..2]);
            out.push(0xFF);
            out.push(0xFE); // COM marker
            out.extend_from_slice(&(seg_len as u16).to_be_bytes());
            out.extend_from_slice(payload);
            out.extend_from_slice(&bytes[2..]);
            out
        }
        DetectedFormat::Png
            if bytes.len() > 24
                && bytes
                    .ends_with(&[0, 0, 0, 0, b'I', b'E', b'N', b'D', 0xAE, 0x42, 0x60, 0x82]) =>
        {
            let mut data = Vec::with_capacity(5 + meta.raw_json.len());
            data.extend_from_slice(b"AIGC\0");
            data.extend_from_slice(meta.raw_json.as_bytes());
            let mut crc_h = crc32fast::Hasher::new();
            crc_h.update(b"tEXt");
            crc_h.update(&data);
            let crc = crc_h.finalize();
            let split = bytes.len() - 12;
            let mut out = Vec::with_capacity(bytes.len() + 12 + data.len());
            out.extend_from_slice(&bytes[..split]);
            out.extend_from_slice(&(data.len() as u32).to_be_bytes());
            out.extend_from_slice(b"tEXt");
            out.extend_from_slice(&data);
            out.extend_from_slice(&crc.to_be_bytes());
            out.extend_from_slice(&bytes[split..]);
            out
        }
        _ => bytes,
    }
}

/// Decodes image bytes across all supported codecs and computes the 64-bit perceptual hash.
pub fn compute_phash_from_bytes(bytes: &[u8], fmt: DetectedFormat, max_pixels: u64) -> Option<i64> {
    let rgba = codecs::decode_rgba_simd(bytes, fmt, max_pixels).ok()?;
    Some(crate::hashes::compute_phash(&rgba))
}

/// Resizes an image to max 1536px JPEG (quality 82) for fast, low-cost cloud & LLM moderation.
pub fn encode_moderation_preview(
    bytes: &[u8],
    fmt: DetectedFormat,
    max_px: u64,
) -> Result<Vec<u8>, String> {
    let rgba = codecs::decode_rgba_simd(bytes, fmt, max_px)?;
    let resized = codecs::resize_to_fit(
        &rgba,
        MODERATION_PREVIEW_MAX_DIM,
        MODERATION_PREVIEW_MAX_DIM,
        FitMode::ScaleDown,
        max_px,
    )
    .map_err(|e| format!("{e:?}"))?;
    codecs::encode_rgba(&resized, OutputFormat::Jpeg, 82, None, None)
}

/// Runs visual analysis (dominant colors, RGB histogram, GPS flag, taken_at, AIGC metadata).
pub fn analyze_image_bytes(
    bytes: &[u8],
    fmt: DetectedFormat,
    raw_exif: Option<&Map<String, Value>>,
    max_px: u64,
) -> ImageVisualAnalysis {
    let has_gps = raw_exif.is_some_and(extract_exif_has_gps);
    let taken_at = raw_exif.and_then(extract_exif_taken_at);
    let aigc_metadata = extract_aigc_metadata(bytes, fmt);
    let (dominant_colors, rgb_histogram) = match codecs::decode_rgba_simd(bytes, fmt, max_px) {
        Ok(rgba) => (
            extract_dominant_colors(&rgba, 5),
            Some(compute_rgb_histogram(&rgba)),
        ),
        Err(_) => (Vec::new(), None),
    };
    ImageVisualAnalysis {
        dominant_colors,
        rgb_histogram,
        has_gps,
        taken_at,
        aigc_metadata,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;

    #[test]
    fn dominant_colors_and_histogram_work_on_solid_image() {
        let img = RgbaImage::from_pixel(32, 32, Rgba([20, 100, 200, 255]));
        let colors = extract_dominant_colors(&img, 5);
        assert_eq!(colors, vec!["#1464c8".to_string()]);
        let hist = compute_rgb_histogram(&img);
        assert_eq!(hist.r[20 >> 3], 1000);
        assert_eq!(hist.g[100 >> 3], 1000);
        assert_eq!(hist.b[200 >> 3], 1000);
    }

    #[test]
    fn aigc_metadata_survives_png_and_jpeg_embedding() {
        let img = RgbaImage::from_pixel(8, 8, Rgba([10, 20, 30, 255]));
        let meta = AigcMetadata {
            label: "1".into(),
            content_producer: "omi-test".into(),
            produce_id: "prod-123".into(),
            raw_json:
                r#"{"AIGC":{"Label":"1","ContentProducer":"omi-test","ProduceID":"prod-123"}}"#
                    .into(),
        };
        let png = codecs::encode_rgba(&img, OutputFormat::Png, 80, None, None).expect("png");
        let png_emb = embed_aigc_metadata(png, DetectedFormat::Png, &meta);
        let got_png = extract_aigc_metadata(&png_emb, DetectedFormat::Png).expect("aigc png");
        assert_eq!(got_png.content_producer, "omi-test");

        let jpg = codecs::encode_rgba(&img, OutputFormat::Jpeg, 80, None, None).expect("jpg");
        let jpg_emb = embed_aigc_metadata(jpg, DetectedFormat::Jpeg, &meta);
        let got_jpg = extract_aigc_metadata(&jpg_emb, DetectedFormat::Jpeg).expect("aigc jpg");
        assert_eq!(got_jpg.produce_id, "prod-123");
    }

    #[test]
    fn exif_taken_at_and_gps_detection() {
        let mut m = Map::new();
        m.insert(
            "DateTimeOriginal".into(),
            Value::String("2026:05:18 14:30:22".into()),
        );
        m.insert("GPSLatitude".into(), Value::from(31.2304));
        assert!(extract_exif_has_gps(&m));
        assert_eq!(
            extract_exif_taken_at(&m).as_deref(),
            Some("2026-05-18T14:30:22Z")
        );
    }
}
