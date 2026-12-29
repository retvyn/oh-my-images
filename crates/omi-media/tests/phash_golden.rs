mod common;

use std::fs;

use omi_media::engine::{MediaEngine, MediaEngineConfig};
use omi_media::hashes::hamming_distance;
use omi_media::pipeline::run_pipeline;
use omi_media::protocol::{DEFAULT_MAX_PIXELS, TransformOptions};

const GOLDEN: [&str; 5] = [
    "scene_a_orig.png",
    "scene_a_recompressed.jpg",
    "scene_a_watermarked_cropped.png",
    "scene_b_distinct.png",
    "scene_c_distinct.webp",
];

#[tokio::test]
async fn phash_golden_separation_pipeline_and_engine_parity() {
    let dir = fs::canonicalize(common::contract_fixture_dir().join("golden")).unwrap();
    let engine = MediaEngine::new(MediaEngineConfig {
        max_pixels: 50_000_000,
        concurrency: 2,
        allowed_dirs: vec![dir.clone()],
        watermark_allowed_dirs: Vec::new(),
    });
    let opts = TransformOptions {
        compute_hashes: true,
        ..Default::default()
    };

    let mut hashes = [0i64; 5];
    for (i, name) in GOLDEN.iter().enumerate() {
        let path = dir.join(name);
        let p = run_pipeline(
            &fs::read(&path).unwrap(),
            &opts,
            DEFAULT_MAX_PIXELS,
            false,
            false,
        )
        .unwrap();
        let e = engine
            .process_local_file(&path, opts.clone())
            .await
            .unwrap();
        assert_eq!(p.p_hash, e.p_hash, "pipeline/engine mismatch on {name}");
        assert!(p.p_hash != 0 && !p.thumb_hash.is_empty() && !e.thumb_hash.is_empty());
        hashes[i] = p.p_hash;
    }

    assert!(hamming_distance(hashes[0], hashes[1]) <= 5);
    assert!(hamming_distance(hashes[0], hashes[2]) <= 12);
    for (a, b) in [(0, 3), (0, 4), (3, 4)] {
        assert!(hamming_distance(hashes[a], hashes[b]) >= 18);
    }
}
