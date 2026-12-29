//! Deterministic structure-aware fuzzing & mutation corpus suite for untrusted media inputs.
//! Verifies zero panics, zero OOMs, and bounded rejection on mutated golden images,
//! crafted decompression-bomb headers, malformed EXIF blobs, and adversarial cloud query strings.

use std::num::NonZeroU32;
use std::path::PathBuf;

use omi_media::{
    TransformOptions, default_cloud_process_config, exif, parse_cloud_query_str, pipeline,
    sniff_image_format,
};

struct SplitMix64(u64);
impl SplitMix64 {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }
    fn byte(&mut self) -> u8 {
        self.next() as u8
    }
    fn range(&mut self, hi: usize) -> usize {
        if hi == 0 {
            0
        } else {
            (self.next() as usize) % hi
        }
    }
}

fn mutate_bytes(seed: &[u8], rng: &mut SplitMix64) -> Vec<u8> {
    if seed.is_empty() {
        return vec![rng.byte(); rng.range(64)];
    }
    let mut out = seed.to_vec();
    match rng.range(5) {
        // 0: single/multi bit-flip in header/body
        0 => {
            let flips = 1 + rng.range(4);
            for _ in 0..flips {
                let idx = rng.range(out.len());
                out[idx] ^= 1u8 << (rng.next() & 7);
            }
        }
        // 1: truncate at arbitrary boundary
        1 => {
            let keep = rng.range(out.len().clamp(1, 256));
            out.truncate(keep);
        }
        // 2: overwrite 4-byte dimension-like word with extreme integers
        2 => {
            let extrema: [u32; 5] = [0, 1, 65_535, 1_000_000, u32::MAX];
            let val = extrema[rng.range(extrema.len())].to_be_bytes();
            if out.len() >= 24 {
                let off = 8 + rng.range(out.len().min(64) - 12);
                out[off..off + 4].copy_from_slice(&val);
            }
        }
        // 3: splice random bytes into container
        3 => {
            let pos = rng.range(out.len());
            let junk: Vec<u8> = (0..1 + rng.range(32)).map(|_| rng.byte()).collect();
            out.splice(pos..pos, junk);
        }
        // 4: splice prefix of one header with garbage tail
        _ => {
            out.truncate(out.len().min(32));
            for _ in 0..rng.range(64) {
                out.push(rng.byte());
            }
        }
    }
    out
}

#[test]
fn fuzz_corpus_mutated_golden_images_and_bombs_never_panic() {
    let golden_dir =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../testdata/contracts/media_ipc/golden");
    let mut seeds: Vec<Vec<u8>> = vec![
        Vec::new(),
        b"\x89PNG\r\n\x1a\n".to_vec(),
        // Crafted PNG IHDR claiming 100_000 x 100_000 pixels (decompression bomb guard test)
        b"\x89PNG\r\n\x1a\n\x00\x00\x00\x0dIHDR\x00\x01\x86\xa0\x00\x01\x86\xa0\x08\x06\x00\x00\x00\x00\x00\x00\x00".to_vec(),
        // Crafted JPEG SOF0 claiming 65535 x 65535 pixels
        b"\xff\xd8\xff\xc0\x00\x0b\x08\xff\xff\xff\xff\x03\x01\x11\x00".to_vec(),
        // Crafted GIF claiming 65535 x 65535 pixels
        b"GIF89a\xff\xff\xff\xff\x80\x00\x00".to_vec(),
        // Crafted WebP VP8X claiming 16M x 16M pixels
        b"RIFF\x1e\x00\x00\x00WEBPVP8X\x0a\x00\x00\x00\x00\x00\x00\x00\xff\xff\xff\xff\xff\xff".to_vec(),
        // Minimal malformed AVIF / HEIF ftyp box
        b"\x00\x00\x00\x14ftypavif\x00\x00\x00\x00mif1".to_vec(),
        // Raw TIFF / EXIF headers
        b"MM\x00*\x00\x00\x00\x08\x00\x01\x01\x12\x00\x03\x00\x00\x00\x01\x00\x06\x00\x00".to_vec(),
    ];

    for name in [
        "scene_a_orig.png",
        "scene_a_recompressed.jpg",
        "scene_c_distinct.webp",
    ] {
        let bytes = std::fs::read(golden_dir.join(name))
            .unwrap_or_else(|e| panic!("read golden seed {name}: {e}"));
        seeds.push(bytes);
    }

    let opts = TransformOptions {
        thumbnail_max_dim: NonZeroU32::new(64),
        ..Default::default()
    };
    let max_px = 4_000_000u64;
    let mut rng = SplitMix64(0xdead_beef_f00d_cafe);

    // Every crafted bomb must be rejected without panicking.
    for bomb in &seeds[2..6] {
        assert!(
            pipeline::process(bomb, &opts, max_px).is_err(),
            "decompression bomb header must fail cleanly"
        );
    }

    // 240 deterministic mutated payloads across sniff, EXIF parser, and full pipeline.
    for i in 0..240usize {
        let base = &seeds[i % seeds.len()];
        let mutated = mutate_bytes(base, &mut rng);
        if let Some(fmt) = sniff_image_format(&mutated) {
            let _ = exif::inspect_container_meta(&mutated, fmt, true);
        }
        let _ = exif::extract_exif(&mutated);
        if let Ok(out) = pipeline::process(&mutated, &opts, max_px) {
            assert!(u64::from(out.width) * u64::from(out.height) <= max_px);
            assert!(out.width > 0 && out.height > 0);
        }
    }
}

#[test]
fn fuzz_corpus_cloud_query_parser_handles_adversarial_inputs_without_panic() {
    let cfg = default_cloud_process_config();
    let adversarial = [
        "",
        "&&&===",
        "w=0&h=0",
        "w=-1&h=999999999999999999999999",
        "w=100&h=100&fit=../../../../etc/passwd",
        "fmt=%00%ff%fe&q=999999",
        "w=NaN&h=Infinity&q=-5",
        "w=100&w=200&h=300&fit=cover&fmt=WEBP&q=85",
        "evil=1&w=100",
        "%ZZ=%YY&w=%31%32%38",
    ];
    for q in adversarial {
        parse_cloud_query_str(q, &cfg).ok();
    }

    let mut rng = SplitMix64(0x1337_c0de_cafe_babe);
    let alphabet =
        b"whfqit=0123456789&%-._/ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz\0\n";
    let mut buf = String::with_capacity(128);
    for _ in 0..500 {
        buf.clear();
        let len = rng.range(96);
        for _ in 0..len {
            buf.push(alphabet[rng.range(alphabet.len())] as char);
        }
        if let Ok(Some(spec)) = parse_cloud_query_str(&buf, &cfg) {
            // Canonical query must always round-trip idempotently.
            let reparsed = parse_cloud_query_str(&spec.canonical_query, &cfg)
                .expect("canonical query must re-parse")
                .expect("canonical query must be Some");
            assert_eq!(reparsed.canonical_query, spec.canonical_query);
        }
    }
}
