// Shared across multiple integration test binaries; individual binaries only use a subset of helpers.
#![allow(dead_code)]

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static TMP_SEQ: AtomicU64 = AtomicU64::new(1);

pub fn temp_dir(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "omi-media-{label}-{}-{}",
        std::process::id(),
        TMP_SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

pub fn contract_fixture_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/contracts/media_ipc")
}

pub fn make_isobmff_box(box_type: &[u8; 4], parts: &[&[u8]]) -> Vec<u8> {
    let size = (8 + parts.iter().map(|p| p.len()).sum::<usize>()) as u32;
    let mut buf = Vec::with_capacity(size as usize);
    buf.extend_from_slice(&size.to_be_bytes());
    buf.extend_from_slice(box_type);
    for part in parts {
        buf.extend_from_slice(part);
    }
    buf
}

pub fn synthetic_png_header(width: u32, height: u32) -> Vec<u8> {
    let push = |out: &mut Vec<u8>, tag: &[u8; 4], body: &[u8]| {
        let crc = tag.iter().chain(body).fold(0xffff_ffffu32, |c, &b| {
            (0..8).fold(c ^ u32::from(b), |a, _| {
                (a >> 1) ^ (0xedb8_8320 & (a & 1).wrapping_neg())
            })
        });
        out.extend_from_slice(&(body.len() as u32).to_be_bytes());
        out.extend_from_slice(tag);
        out.extend_from_slice(body);
        out.extend_from_slice(&(!crc).to_be_bytes());
    };
    let mut out = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
    let mut ihdr = [0u8; 13];
    ihdr[..4].copy_from_slice(&width.to_be_bytes());
    ihdr[4..8].copy_from_slice(&height.to_be_bytes());
    ihdr[8..].copy_from_slice(&[8, 6, 0, 0, 0]);
    push(&mut out, b"IHDR", &ihdr);
    push(
        &mut out,
        b"IDAT",
        &[
            0x78, 0x01, 0x01, 0x00, 0x00, 0xff, 0xff, 0x00, 0x00, 0x00, 0x01,
        ],
    );
    push(&mut out, b"IEND", &[]);
    out
}
