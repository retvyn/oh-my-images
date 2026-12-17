mod common;

use std::fs;
use std::num::{NonZeroU8, NonZeroU32};

use common::contract_fixture_dir;
use omi_media::engine::{MediaEngine, MediaEngineConfig};
use omi_media::protocol::{
    FitMode, OutputFormat, TransformOptions, WatermarkConfig, WatermarkPosition,
};
use serde::Deserialize;
use serde_json::Value;

#[derive(Deserialize)]
struct InvalidCase {
    name: String,
    payload: Value,
}

fn json_eq(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => match (x.as_f64(), y.as_f64()) {
            (Some(fx), Some(fy)) => (fx - fy).abs() < 1e-6,
            _ => x == y,
        },
        (Value::Array(x), Value::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(u, v)| json_eq(u, v))
        }
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len()
                && x.iter()
                    .all(|(k, v)| y.get(k).is_some_and(|w| json_eq(v, w)))
        }
        _ => a == b,
    }
}

#[test]
fn golden_transform_options_roundtrip_and_invalid_rejection() {
    let dir = contract_fixture_dir();
    for file in [
        "default_options.json",
        "text_watermark_transform.json",
        "image_watermark_base64.json",
        "image_watermark_path.json",
    ] {
        let raw = fs::read_to_string(dir.join(file)).unwrap();
        let want: Value = serde_json::from_str(&raw).unwrap();
        let opts: TransformOptions = serde_json::from_str(&raw).unwrap();
        opts.validate().unwrap();
        let re = serde_json::to_string(&opts).unwrap();
        assert!(!re.contains("\"type\":"));
        assert!(
            json_eq(&serde_json::from_str(&re).unwrap(), &want),
            "mismatch for {file}"
        );
        assert_eq!(opts, serde_json::from_str::<TransformOptions>(&re).unwrap());
    }
    let cases: Vec<InvalidCase> =
        serde_json::from_str(&fs::read_to_string(dir.join("invalid_cases.json")).unwrap()).unwrap();
    assert!(!cases.is_empty());
    for c in cases {
        let res = serde_json::from_value::<TransformOptions>(c.payload)
            .map_err(|e| e.to_string())
            .and_then(|o| o.validate());
        assert!(res.is_err(), "invalid case '{}' succeeded", c.name);
    }
}

#[tokio::test]
async fn in_process_media_engine_contract_roundtrip() {
    let dir = contract_fixture_dir();
    let engine = MediaEngine::new(MediaEngineConfig {
        max_pixels: 50_000_000,
        concurrency: 2,
        allowed_dirs: vec![dir.clone()],
        watermark_allowed_dirs: Vec::new(),
    });
    let src = fs::canonicalize(dir.join("golden/scene_a_orig.png")).unwrap();
    let out = engine
        .process_local_file(
            &src,
            TransformOptions {
                width: NonZeroU32::new(160),
                height: NonZeroU32::new(120),
                fit: FitMode::Cover,
                format: Some(OutputFormat::WebP),
                quality: NonZeroU8::new(82),
                strip_exif: true,
                compute_hashes: true,
                thumbnail_max_dim: NonZeroU32::new(64),
                watermark: WatermarkConfig::new_text(
                    "OMI",
                    WatermarkPosition::BottomRight,
                    0.6,
                    -20.0,
                    18.0,
                ),
            },
        )
        .await
        .unwrap();
    assert_eq!(
        (out.width, out.height, out.ext.as_str()),
        (160, 120, "webp")
    );
    assert!(
        out.p_hash != 0
            && !out.thumb_hash.is_empty()
            && !out.output_bytes.is_empty()
            && !out.thumb_bytes.is_empty()
    );

    let b_out = engine
        .process_bytes(
            fs::read(&src).unwrap().into(),
            TransformOptions {
                format: Some(OutputFormat::Jpeg),
                compute_hashes: true,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(b_out.ext == "jpg" && b_out.p_hash != 0 && !b_out.output_bytes.is_empty());
}
