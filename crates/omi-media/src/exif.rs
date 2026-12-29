use std::io::Cursor;

use exif::{In, Reader as ExifReader, Tag, Value as ExifValue};
use img_parts::jpeg::markers;
use img_parts::{Bytes, DynImage, ImageEXIF, ImageICC};
use serde_json::{Map, Number, Value};
use zune_png::PngDecoder;
use zune_png::zune_core::bytestream::ZCursor;

use crate::protocol::{DetectedFormat, PNG_SIG};

const SAFE_EXIF: &[&str] = &[
    "make",
    "model",
    "lensmake",
    "lensmodel",
    "focallength",
    "focallengthin35mmfilm",
    "fnumber",
    "aperturevalue",
    "exposuretime",
    "shutterspeedvalue",
    "photographicsensitivity",
    "isospeedratings",
    "iso",
    "exposurebiasvalue",
    "whitebalance",
    "flash",
    "meteringmode",
    "exposureprogram",
    "colorspace",
    "pixelxdimension",
    "pixelydimension",
    "datetimeoriginal",
    "createdate",
    "orientation",
];

crate::pub_dto!(struct ContainerMeta; icc: Option<Vec<u8>>, raw_exif: Option<Vec<u8>>);

#[derive(Default)]
pub(crate) struct ContainerScan<'a> {
    pub has_privacy: bool,
    pub has_icc: bool,
    pub malformed: bool,
    pub raw_exif: Option<&'a [u8]>,
    pub dims: Option<(u32, u32)>,
    pub priv_ranges: Vec<(usize, usize)>,
    pub icc_chunks: Vec<(u8, &'a [u8])>,
    pub icc_total: u8,
    pub parsed_exif: Option<Map<String, Value>>,
}

pub fn sanitize_public_exif(src: &Map<String, Value>) -> Map<String, Value> {
    src.iter()
        .filter(|(k, _)| SAFE_EXIF.contains(&k.trim().to_ascii_lowercase().as_str()))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect()
}

#[inline]
pub(crate) fn strip_prefix(b: &[u8]) -> &[u8] {
    b.strip_prefix(b"Exif\0\0").unwrap_or(b)
}

#[inline]
pub(crate) fn sniff_fast(b: &[u8]) -> Option<DetectedFormat> {
    if b.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some(DetectedFormat::Jpeg)
    } else if b.starts_with(&[0x89, b'P', b'N', b'G']) {
        Some(DetectedFormat::Png)
    } else if b.len() >= 12 && &b[..4] == b"RIFF" && &b[8..12] == b"WEBP" {
        Some(DetectedFormat::WebP)
    } else {
        None
    }
}

#[inline]
pub(crate) fn jpeg_sof_dims(m: u8, c: &[u8]) -> Option<(u32, u32)> {
    (c.len() >= 5 && matches!(m, 0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF))
        .then(|| {
            (
                u32::from(u16::from_be_bytes([c[3], c[4]])),
                u32::from(u16::from_be_bytes([c[1], c[2]])),
            )
        })
        .filter(|&(w, h)| w > 0 && h > 0)
}

fn walk_jpeg_impl<'a>(
    b: &'a [u8],
    limit: Option<(usize, usize)>,
    mut on: impl FnMut(usize, usize, u8, &'a [u8]) -> bool,
) -> Result<(), ()> {
    if b.len() < 2 || b[..2] != [0xFF, 0xD8] {
        return Err(());
    }
    let (mut i, mut steps) = (2usize, 0usize);
    while i + 3 < b.len() {
        if b[i] != 0xFF || limit.is_some_and(|(_, max_b)| i > max_b) {
            return Err(());
        }
        let start = i;
        while b.get(i) == Some(&0xFF) {
            if let Some((max_s, _)) = limit {
                steps += 1;
                if steps > max_s {
                    return Err(());
                }
            }
            i += 1;
        }
        let Some(&m) = b.get(i) else { break };
        i += 1;
        if m == 0xDA || m == 0xD9 {
            return Ok(());
        }
        if (0xD0..=0xD8).contains(&m) || m == 0x01 {
            continue;
        }
        let len = u16::from_be_bytes([*b.get(i).ok_or(())?, *b.get(i + 1).ok_or(())?]) as usize;
        let end = i.saturating_add(len);
        if len < 2 || end > b.len() || limit.is_some_and(|(_, max_b)| end > max_b) {
            return Err(());
        }
        if !on(start, end, m, &b[i + 2..end]) {
            return Err(());
        }
        i = end;
    }
    Ok(())
}

pub(crate) fn walk_jpeg<'a>(
    b: &'a [u8],
    mut on: impl FnMut(usize, usize, u8, &'a [u8]),
) -> Result<(), ()> {
    walk_jpeg_impl(b, None, |st, en, m, c| {
        on(st, en, m, c);
        true
    })
}

pub(crate) fn walk_chunks<'a>(
    s: &'a [u8],
    base: usize,
    png: bool,
    on: &mut impl FnMut(usize, usize, &'a [u8; 4], &'a [u8]) -> bool,
) -> Result<(), ()> {
    let (mut i, hdr) = (0, if png { 12 } else { 8 });
    while i + hdr <= s.len() {
        let (a, b): (&[u8; 4], &[u8; 4]) = (
            s[i..i + 4].try_into().map_err(|_| ())?,
            s[i + 4..i + 8].try_into().map_err(|_| ())?,
        );
        let (tag, n) = if png {
            (b, u32::from_be_bytes(*a) as usize)
        } else {
            (a, u32::from_le_bytes(*b) as usize)
        };
        let end = i
            .checked_add(hdr)
            .and_then(|v| v.checked_add(n))
            .and_then(|v| v.checked_add(if png { 0 } else { n & 1 }))
            .ok_or(())?;
        if (png && end > s.len()) || (!png && i + 8 + n > s.len()) {
            return Err(());
        }
        if !on(base + i, base + end.min(s.len()), tag, &s[i + 8..i + 8 + n]) {
            return Ok(());
        }
        i = end;
    }
    if png { Err(()) } else { Ok(()) }
}

fn skip_gif_subblocks(b: &[u8], mut i: usize) -> Result<usize, ()> {
    loop {
        let sz = usize::from(*b.get(i).ok_or(())?);
        i += 1;
        if sz == 0 {
            return Ok(i);
        }
        i = i.checked_add(sz).filter(|&end| end <= b.len()).ok_or(())?;
    }
}

/// Structural GIF87a/GIF89a block walker detecting Comment (`0x21 0xFE`) and XMP Application
/// (`0x21 0xFF "XMP DataXMP"`) extensions without scanning raw LZW image sub-block bytes.
fn walk_gif_privacy(b: &[u8]) -> Result<bool, ()> {
    if b.len() < 13 || !(b.starts_with(b"GIF87a") || b.starts_with(b"GIF89a")) {
        return Err(());
    }
    let mut i = 13usize;
    if b[10] & 0x80 != 0 {
        let gct = 3usize << ((b[10] & 0x07) + 1);
        i = i.checked_add(gct).filter(|&end| end <= b.len()).ok_or(())?;
    }
    while let Some(&intro) = b.get(i) {
        i += 1;
        match intro {
            0x3B => return Ok(false),
            0x21 => {
                let label = *b.get(i).ok_or(())?;
                i += 1;
                if label == 0xFE {
                    return Ok(true);
                }
                if label == 0xFF
                    && b.get(i) == Some(&11)
                    && b.get(i + 1..i + 12) == Some(b"XMP DataXMP")
                {
                    return Ok(true);
                }
                i = skip_gif_subblocks(b, i)?;
            }
            0x2C => {
                let packed = *b.get(i + 8).ok_or(())?;
                i = i.checked_add(9).ok_or(())?;
                if packed & 0x80 != 0 {
                    let lct = 3usize << ((packed & 0x07) + 1);
                    i = i.checked_add(lct).filter(|&end| end <= b.len()).ok_or(())?;
                }
                i = i.checked_add(1).filter(|&end| end <= b.len()).ok_or(())?;
                i = skip_gif_subblocks(b, i)?;
            }
            _ => return Err(()),
        }
    }
    Err(())
}

pub(crate) fn scan_container<'a>(b: &'a [u8], fmt: DetectedFormat) -> ContainerScan<'a> {
    scan_container_impl(b, fmt, true)
}

/// Strictly bounded, zero-allocation header scan for `strip_exif = false` passthrough on payloads
/// larger than `INLINE_MAX_BYTES`. Returns `None` (caller offloads to `spawn_blocking`) on
/// malformed framing, step/header budget overflow (including JPEG `0xFF` fill floods), missing
/// dimensions, or any embedded EXIF (so `kamadak-exif` never runs on the async reactor thread).
pub(crate) fn scan_passthrough_bounded<'a>(
    b: &'a [u8],
    fmt: DetectedFormat,
    max_steps: usize,
    max_jpeg_hdr_bytes: usize,
) -> Option<ContainerScan<'a>> {
    match fmt {
        DetectedFormat::Png | DetectedFormat::WebP => {
            let png = fmt == DetectedFormat::Png;
            let (ok_hdr, off) = if png {
                (b.starts_with(&PNG_SIG), 8)
            } else {
                (sniff_fast(b) == Some(fmt), 12)
            };
            if !ok_hdr {
                return None;
            }
            let (mut steps, mut bail) = (0usize, false);
            let res = walk_chunks(&b[off..], off, png, &mut |_, _, k, p| {
                steps += 1;
                if steps > max_steps
                    || (((png && k == b"eXIf") || (!png && k == b"EXIF")) && !p.is_empty())
                {
                    bail = true;
                    return false;
                }
                !(png && k == b"IEND")
            });
            (res.is_ok() && !bail).then(ContainerScan::default)
        }
        DetectedFormat::Jpeg => {
            let mut s = ContainerScan::default();
            let res = walk_jpeg_impl(b, Some((max_steps, max_jpeg_hdr_bytes)), |_, _, m, c| {
                if m == markers::APP1 && c.starts_with(b"Exif\0\0") {
                    return false;
                }
                if s.dims.is_none() {
                    s.dims = jpeg_sof_dims(m, c);
                }
                true
            });
            (res.is_ok() && s.dims.is_some()).then_some(s)
        }
        _ => None,
    }
}

fn scan_container_impl<'a>(b: &'a [u8], fmt: DetectedFormat, collect: bool) -> ContainerScan<'a> {
    let mut s = ContainerScan::default();
    match fmt {
        DetectedFormat::Jpeg => {
            let res = walk_jpeg(b, |st, en, m, c| {
                let xmp = c.starts_with(b"http://ns.adobe.com/xap/")
                    || c.starts_with(b"http://ns.adobe.com/xmp/");
                let ex = (m == markers::APP1)
                    .then(|| c.strip_prefix(b"Exif\0\0"))
                    .flatten();
                if m == markers::COM
                    || m == markers::APP13
                    || ex.is_some()
                    || (m == markers::APP1 && xmp)
                {
                    s.has_privacy = true;
                    s.raw_exif = s.raw_exif.or(ex);
                    if collect {
                        s.priv_ranges.push((st, en));
                    }
                } else if m == markers::APP2
                    && let Some(rest) = c.strip_prefix(b"ICC_PROFILE\0")
                {
                    s.has_icc = true;
                    if collect && rest.len() >= 2 {
                        let (seq, cnt) = (rest[0], rest[1]);
                        if seq >= 1 && cnt >= seq {
                            s.icc_total = s.icc_total.max(cnt);
                            s.icc_chunks.push((seq, &rest[2..]));
                        }
                    }
                } else if collect && s.dims.is_none() {
                    s.dims = jpeg_sof_dims(m, c);
                }
            });
            if res.is_err() {
                s.malformed = true;
                s.has_privacy = true;
            }
        }
        DetectedFormat::Png | DetectedFormat::WebP => {
            let png = fmt == DetectedFormat::Png;
            let ok_hdr = if png {
                b.starts_with(&PNG_SIG)
            } else {
                sniff_fast(b) == Some(fmt)
            };
            if !ok_hdr {
                s.malformed = true;
                s.has_privacy = true;
                return s;
            }
            let off = if png { 8 } else { 12 };
            let res = walk_chunks(&b[off..], off, png, &mut |st, en, k, p| {
                match (png, k) {
                    (true, b"eXIf") | (false, b"EXIF") => {
                        s.has_privacy = true;
                        let ex = (!p.is_empty()).then(|| strip_prefix(p));
                        s.raw_exif = s.raw_exif.or(ex);
                        if collect {
                            s.priv_ranges.push((st, en));
                        }
                    }
                    (true, b"tEXt" | b"zTXt" | b"iTXt" | b"tIME") | (false, b"XMP ") => {
                        s.has_privacy = true;
                        if collect {
                            s.priv_ranges.push((st, en));
                        }
                    }
                    (true, b"iCCP") => s.has_icc = true,
                    (false, b"ICCP") => {
                        s.has_icc = true;
                        if collect && s.icc_chunks.is_empty() {
                            s.icc_total = 1;
                            s.icc_chunks.push((1, p));
                        }
                    }
                    (true, b"IEND") => return false,
                    _ => {}
                }
                true
            });
            if res.is_err() {
                s.malformed = true;
                s.has_privacy = true;
            }
        }
        DetectedFormat::Gif => {
            s.has_privacy = walk_gif_privacy(b).unwrap_or(true);
        }
        DetectedFormat::Avif | DetectedFormat::Tiff => {
            if let Ok(parsed) = ExifReader::new().read_from_container(&mut Cursor::new(b))
                && parsed.fields().next().is_some()
            {
                s.has_privacy = true;
                if collect {
                    s.parsed_exif = Some(map_exif_fields(&parsed));
                }
            }
            if !s.has_privacy {
                const NS: [&[u8]; 4] = [
                    b"Exif\0\0",
                    b"http://ns.adobe.com/xap/",
                    b"http://ns.adobe.com/xmp/",
                    b"adobe:ns:meta",
                ];
                s.has_privacy = NS.iter().any(|n| b.windows(n.len()).any(|w| w == *n));
            }
        }
        _ => {}
    }
    s
}

pub(crate) fn assemble_icc(scan: &ContainerScan<'_>) -> Option<Vec<u8>> {
    if scan.icc_chunks.is_empty() {
        return None;
    }
    if scan.icc_chunks.len() == 1 && scan.icc_total == 1 {
        return Some(scan.icc_chunks[0].1.to_vec());
    }
    let mut chunks = scan.icc_chunks.clone();
    chunks.sort_by_key(|(seq, _)| *seq);
    let cap: usize = chunks.iter().map(|(_, s)| s.len()).sum();
    let mut out = Vec::with_capacity(cap);
    for (_, s) in chunks {
        out.extend_from_slice(s);
    }
    Some(out)
}

pub(crate) fn extract_icc_direct(b: &[u8], fmt: DetectedFormat) -> Option<Vec<u8>> {
    match fmt {
        DetectedFormat::Jpeg | DetectedFormat::WebP => assemble_icc(&scan_container(b, fmt)),
        DetectedFormat::Png => {
            let mut dec = PngDecoder::new(ZCursor::new(b));
            if dec.decode_headers().is_ok() {
                return dec.info().and_then(|i| i.icc_profile.clone());
            }
            DynImage::from_bytes(Bytes::copy_from_slice(b))
                .ok()
                .flatten()?
                .icc_profile()
                .map(|p| p.to_vec())
        }
        _ => DynImage::from_bytes(Bytes::copy_from_slice(b))
            .ok()
            .flatten()?
            .icc_profile()
            .map(|p| p.to_vec()),
    }
}

pub fn inspect_container_meta(b: &[u8], fmt: DetectedFormat, want_exif: bool) -> ContainerMeta {
    let scan = scan_container(b, fmt);
    let icc = scan.has_icc.then(|| {
        assemble_icc(&scan).or_else(|| {
            (fmt != DetectedFormat::Jpeg && fmt != DetectedFormat::WebP)
                .then(|| extract_icc_direct(b, fmt))
                .flatten()
        })
    });
    let raw_exif = want_exif
        .then(|| scan.raw_exif.map(<[u8]>::to_vec))
        .flatten();
    ContainerMeta {
        icc: icc.flatten(),
        raw_exif,
    }
}

pub fn has_privacy_metadata(b: &[u8], fmt: DetectedFormat) -> bool {
    scan_container_impl(b, fmt, false).has_privacy
}

pub(crate) fn extract_exif_from_raw(raw: &[u8]) -> Map<String, Value> {
    ExifReader::new()
        .read_raw(raw.to_vec())
        .map(|p| map_exif_fields(&p))
        .unwrap_or_default()
}

pub fn extract_exif(b: &[u8]) -> Map<String, Value> {
    if let Some(fmt) = sniff_fast(b) {
        return scan_container_impl(b, fmt, false)
            .raw_exif
            .map(extract_exif_from_raw)
            .unwrap_or_default();
    }
    let res = ExifReader::new().read_from_container(&mut Cursor::new(b));
    res.map(|p| map_exif_fields(&p)).unwrap_or_default()
}

fn u16_at(t: &[u8], o: usize, le: bool) -> u16 {
    let b = [t[o], t[o + 1]];
    if le {
        u16::from_le_bytes(b)
    } else {
        u16::from_be_bytes(b)
    }
}

fn find_tiff_orient(t: &[u8]) -> Option<(bool, usize)> {
    let le = match t.get(..2)? {
        b"II" => true,
        b"MM" => false,
        _ => return None,
    };
    if t.len() < 8 || u16_at(t, 2, le) != 42 {
        return None;
    }
    let u32_at = |o| {
        let b = [t[o], t[o + 1], t[o + 2], t[o + 3]];
        if le {
            u32::from_le_bytes(b)
        } else {
            u32::from_be_bytes(b)
        }
    };
    let ifd0 = u32_at(4) as usize;
    let start = ifd0.checked_add(2).filter(|&s| s <= t.len())?;
    (0..u16_at(t, ifd0, le) as usize).find_map(|i| {
        let o = i
            .checked_mul(12)?
            .checked_add(start)
            .filter(|&o| o + 12 <= t.len())?;
        let ok = u16_at(t, o, le) == 0x0112 && u16_at(t, o + 2, le) == 3 && u32_at(o + 4) == 1;
        ok.then_some((le, o + 8))
    })
}

pub(crate) fn quick_orientation_from_raw(raw: &[u8]) -> u32 {
    let t = strip_prefix(raw);
    let v = find_tiff_orient(t).map(|(le, o)| u32::from(u16_at(t, o, le)));
    v.filter(|v| (1..=8).contains(v)).unwrap_or(1)
}

pub fn orientation_from_exif(exif: &Map<String, Value>) -> u32 {
    let v = exif
        .get("Orientation")
        .and_then(Value::as_u64)
        .and_then(|v| u32::try_from(v).ok());
    v.filter(|v| (1..=8).contains(v)).unwrap_or(1)
}

pub fn reset_raw_exif_orientation(raw: &mut [u8]) {
    let t = if raw.starts_with(b"Exif\0\0") {
        &mut raw[6..]
    } else {
        raw
    };
    if let Some((le, o)) = find_tiff_orient(t) {
        let [a, b] = if le {
            1u16.to_le_bytes()
        } else {
            1u16.to_be_bytes()
        };
        t[o..o + 4].copy_from_slice(&[a, b, 0, 0]);
    }
}

pub(crate) fn strip_from_scan(
    b: &[u8],
    fmt: DetectedFormat,
    scan: &ContainerScan<'_>,
) -> Result<Option<Vec<u8>>, String> {
    if scan.malformed {
        return Err(format!("parse {fmt:?}"));
    }
    if scan.priv_ranges.is_empty() {
        return Ok(None);
    }
    let cut: usize = scan.priv_ranges.iter().map(|(s, e)| e - s).sum();
    let (mut out, mut cur) = (Vec::with_capacity(b.len().saturating_sub(cut)), 0);
    for &(s, e) in &scan.priv_ranges {
        out.extend_from_slice(&b[cur..s]);
        cur = e;
    }
    out.extend_from_slice(&b[cur..]);
    if fmt == DetectedFormat::WebP {
        if out.len() >= 8 {
            let n = (out.len() - 8) as u32;
            out[4..8].copy_from_slice(&n.to_le_bytes());
        }
        if out.len() >= 21 && &out[12..16] == b"VP8X" {
            out[20] &= !0x0C;
        }
    }
    Ok(Some(out))
}

pub fn embed_metadata(
    b: Vec<u8>,
    fmt: DetectedFormat,
    icc: Option<&[u8]>,
    exif: Option<&[u8]>,
) -> Result<Vec<u8>, String> {
    let icc = icc.filter(|x| !x.is_empty());
    let exif = exif.map(strip_prefix).filter(|x| !x.is_empty());
    if icc.is_none() && exif.is_none() {
        return Ok(b);
    }
    let extra = icc.map_or(0, <[u8]>::len) + exif.map_or(0, <[u8]>::len) + 256;
    let orig_len = b.len();
    let raw = Bytes::from(b);
    let Some(mut img) =
        DynImage::from_bytes(raw.clone()).map_err(|e| format!("{fmt:?} meta: {e}"))?
    else {
        return Ok(Vec::from(raw));
    };
    if let Some(p) = icc {
        img.set_icc_profile(Some(Bytes::copy_from_slice(p)));
    }
    if let Some(e) = exif {
        img.set_exif(Some(Bytes::copy_from_slice(e)));
    }
    let mut out = Vec::with_capacity(orig_len + extra);
    img.encoder()
        .write_to(&mut out)
        .map_err(|e| format!("{fmt:?} meta: {e}"))?;
    Ok(out)
}

fn field_str(f: &exif::Field) -> Option<String> {
    let s = match &f.value {
        ExifValue::Ascii(es) => es
            .iter()
            .filter_map(|r| {
                std::str::from_utf8(r.split(|&b| b == 0).next()?)
                    .ok()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            })
            .collect::<Vec<_>>()
            .join(", "),
        _ => f
            .display_value()
            .to_string()
            .trim()
            .trim_matches('"')
            .trim()
            .to_owned(),
    };
    (!s.is_empty()).then_some(s)
}

fn map_exif_fields(p: &exif::Exif) -> Map<String, Value> {
    let (mut out, mut gps, mut neg) = (Map::new(), [None; 3], [false; 3]);
    let ins_f = |m: &mut Map<String, Value>, k: &str, v: f64, d: i32| {
        let f = 10f64.powi(d);
        if let Some(n) = Number::from_f64((v * f).round() / f) {
            m.insert(k.into(), Value::Number(n));
        }
    };
    let rat = |v: &ExifValue| match v {
        ExifValue::Rational(vs) => vs.first().filter(|r| r.denom != 0).map(|r| r.to_f64()),
        ExifValue::SRational(vs) => vs.first().filter(|r| r.denom != 0).map(|r| r.to_f64()),
        _ => None,
    };
    for f in p.fields().filter(|f| f.ifd_num == In::PRIMARY) {
        let val = &f.value;
        match f.tag {
            Tag::Make
            | Tag::Model
            | Tag::LensMake
            | Tag::LensModel
            | Tag::Software
            | Tag::Artist
            | Tag::Copyright
            | Tag::DateTime
            | Tag::DateTimeOriginal
            | Tag::DateTimeDigitized
            | Tag::MeteringMode
            | Tag::Flash
            | Tag::WhiteBalance
            | Tag::ColorSpace
                if let Some(v) = field_str(f) =>
            {
                out.insert(f.tag.to_string(), Value::String(v));
            }
            Tag::FNumber if let Some(v) = rat(val) => ins_f(&mut out, "FNumber", v, 2),
            Tag::FocalLength if let Some(v) = rat(val) => ins_f(&mut out, "FocalLength", v, 2),
            Tag::ExposureBiasValue if let Some(v) = rat(val) => {
                ins_f(&mut out, "ExposureBiasValue", v, 2);
            }
            Tag::PhotographicSensitivity if let Some(v) = val.get_uint(0) => {
                out.insert("ISOSpeedRatings".into(), Value::from(v));
            }
            Tag::FocalLengthIn35mmFilm if let Some(v) = val.get_uint(0) => {
                out.insert("FocalLengthIn35mmFilm".into(), Value::from(v));
            }
            Tag::Orientation if let Some(v) = val.get_uint(0) => {
                out.insert("Orientation".into(), Value::from(v));
            }
            Tag::PixelXDimension if let Some(v) = val.get_uint(0) => {
                out.insert("PixelXDimension".into(), Value::from(v));
            }
            Tag::PixelYDimension if let Some(v) = val.get_uint(0) => {
                out.insert("PixelYDimension".into(), Value::from(v));
            }
            Tag::ExposureTime
                if let ExifValue::Rational(vs) = val
                    && let Some(r) = vs.first().filter(|r| r.denom != 0) =>
            {
                let (n, d) = (r.num, r.denom);
                let s = if n == 0 {
                    "0".into()
                } else if n >= d && n % d == 0 {
                    (n / d).to_string()
                } else if n >= d {
                    format!("{:.2}", f64::from(n) / f64::from(d))
                } else if d % n == 0 {
                    format!("1/{}", d / n)
                } else {
                    format!("{n}/{d}")
                };
                out.insert("ExposureTime".into(), Value::String(s));
            }
            Tag::GPSLatitude | Tag::GPSLongitude
                if let ExifValue::Rational(d) = val
                    && d.len() >= 3
                    && d[..3].iter().all(|r| r.denom != 0) =>
            {
                gps[usize::from(f.tag == Tag::GPSLongitude)] =
                    Some(d[0].to_f64() + d[1].to_f64() / 60.0 + d[2].to_f64() / 3600.0);
            }
            Tag::GPSLatitudeRef => {
                neg[0] = field_str(f).is_some_and(|r| r.eq_ignore_ascii_case("S"));
            }
            Tag::GPSLongitudeRef => {
                neg[1] = field_str(f).is_some_and(|r| r.eq_ignore_ascii_case("W"));
            }
            Tag::GPSAltitude => gps[2] = rat(val),
            Tag::GPSAltitudeRef => neg[2] = val.get_uint(0) == Some(1),
            _ => {}
        }
    }
    for (i, (k, d)) in [("GPSLatitude", 6), ("GPSLongitude", 6), ("GPSAltitude", 2)]
        .into_iter()
        .enumerate()
    {
        if let Some(v) = gps[i] {
            ins_f(&mut out, k, if neg[i] { -v } else { v }, d);
        }
    }
    out
}
