use image::codecs::png::{CompressionType, FilterType as PngFilterType, PngEncoder};
use image::{ColorType, ImageEncoder};
use qrcodegen::{QrCode, QrCodeEcc};

const MAX_QR_BYTES: usize = 134;

pub fn render_qr_png(text: &str, size_px: u32) -> Result<Vec<u8>, String> {
    let payload = text.trim().as_bytes();
    if payload.is_empty() || payload.len() > MAX_QR_BYTES {
        return Err("QR text must be 1..=134 UTF-8 bytes".to_string());
    }
    let qr = QrCode::encode_binary(payload, QrCodeEcc::Low)
        .map_err(|_| "QR text must be 1..=134 UTF-8 bytes".to_string())?;
    let n = qr.size() as usize;
    let quiet = 2usize;
    let total_mods = n + quiet * 2;
    let scale = (size_px.clamp(64, 1024) as usize / total_mods).max(2);
    let dim = total_mods * scale;
    let mut luma = vec![255u8; dim * dim];
    let mut scan = vec![255u8; dim];
    for r in 0..n {
        scan.fill(255);
        for c in 0..n {
            if qr.get_module(c as i32, r as i32) {
                let x0 = (c + quiet) * scale;
                scan[x0..x0 + scale].fill(10);
            }
        }
        let y0 = (r + quiet) * scale;
        for py in y0..y0 + scale {
            luma[py * dim..(py + 1) * dim].copy_from_slice(&scan);
        }
    }
    let mut out = Vec::with_capacity((dim * dim) / 8 + 64);
    PngEncoder::new_with_quality(&mut out, CompressionType::Fast, PngFilterType::Sub)
        .write_image(&luma, dim as u32, dim as u32, ColorType::L8.into())
        .map_err(|e| format!("QR PNG encode: {e}"))?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{DetectedFormat, sniff_image_format};

    #[test]
    fn qr_png_rasterizer_validates_and_renders() {
        assert!(render_qr_png("", 256).is_err());
        assert!(render_qr_png(&"a".repeat(140), 256).is_err());

        let png = render_qr_png("https://img.example.com", 256).expect("qr png");
        assert_eq!(sniff_image_format(&png), Some(DetectedFormat::Png));
        let img = image::load_from_memory(&png).expect("decode qr").to_rgb8();
        assert!(img.width() >= 100 && img.width() == img.height());
    }
}
