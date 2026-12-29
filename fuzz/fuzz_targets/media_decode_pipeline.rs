#![no_main]

use std::num::NonZeroU32;

use libfuzzer_sys::fuzz_target;
use omi_media::{TransformOptions, exif, pipeline, sniff_image_format};

fuzz_target!(|data: &[u8]| {
    // Cap input size to bound per-iteration memory while covering all headers and pixel bombs.
    if data.len() > (4 << 20) {
        return;
    }
    if let Some(fmt) = sniff_image_format(data) {
        let _res = exif::inspect_container_meta(data, fmt, true);
    }
    let _exif = exif::extract_exif(data);

    let opts = TransformOptions {
        thumbnail_max_dim: NonZeroU32::new(64),
        ..Default::default()
    };
    const MAX_PIXELS: u64 = 4_000_000;
    if let Ok(out) = pipeline::process(data, &opts, MAX_PIXELS) {
        assert!(u64::from(out.width) * u64::from(out.height) <= MAX_PIXELS);
        assert!(out.width > 0 && out.height > 0);
    }
});
