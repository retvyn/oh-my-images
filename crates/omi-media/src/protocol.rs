use std::io::Cursor;
use std::num::{NonZeroU8, NonZeroU32};

use image::{ImageFormat, ImageReader, Limits};
use serde::{Deserialize, Deserializer, Serialize};

use crate::{codecs, exif};

pub const DEFAULT_MAX_PIXELS: u64 = 100_000_000;
pub const DEFAULT_QUALITY: u8 = 75;
pub(crate) const PNG_SIG: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
const DEF_Q: NonZeroU8 = NonZeroU8::new(DEFAULT_QUALITY).expect("non-zero");
type Wp = WatermarkPosition;

macro_rules! def_fn {
    ($( $n:ident -> $t:ty = $v:expr; )*) => { $( fn $n() -> $t { $v } )* };
}
def_fn! { def_q -> Option<NonZeroU8> = Some(DEF_Q); def_op -> f32 = 0.5; def_ang -> f32 = -30.0; def_fs -> f32 = 24.0; }

crate::pub_dto!(
    #[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
    struct HealthResponse; status: String, version: String, max_pixels: u64;
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    struct ImageProbe; format: DetectedFormat, width: u32, height: u32;
    #[derive(Debug, Clone, Serialize, Deserialize, PartialEq)] #[serde(default)]
    struct TransformOptions;
        #[serde(skip_serializing_if = "Option::is_none")] width: Option<NonZeroU32>,
        #[serde(skip_serializing_if = "Option::is_none")] height: Option<NonZeroU32>,
        fit: FitMode,
        #[serde(skip_serializing_if = "Option::is_none")] format: Option<OutputFormat>,
        #[serde(default = "def_q", deserialize_with = "de_opt_quality")] quality: Option<NonZeroU8>,
        strip_exif: bool, compute_hashes: bool,
        #[serde(skip_serializing_if = "Option::is_none")] thumbnail_max_dim: Option<NonZeroU32>,
        watermark: WatermarkConfig;
);

crate::err_enum!(
    #[derive(Clone, PartialEq, Eq)] enum ProbeError;
        #[error("invalid image: {0}")] InvalidImage(String),
        #[error("image dimensions {width}x{height} exceed max_pixels limit ({max_pixels})")]
        PixelLimitExceeded { width: u32, height: u32, max_pixels: u64 };
);

macro_rules! pub_enum {
    ($( $(#[$m:meta])* enum $n:ident; $( $(#[$vm:meta])* $v:ident $( { $( $(#[$fm:meta])* $f:ident : $ft:ty ),+ $(,)? } )? ),+ $(,)? );+ $(;)?) => {
        $( $(#[$m])* pub enum $n { $( $(#[$vm])* $v $( { $( $(#[$fm])* $f: $ft ),+ } )?, )+ } )+
    };
}
pub_enum!(
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)] #[serde(rename_all = "kebab-case")]
    enum FitMode; #[default] ScaleDown, Contain, Cover, Fill;
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
    enum OutputFormat; #[serde(rename = "jpeg", alias = "jpg")] Jpeg, #[serde(rename = "png")] Png, #[serde(rename = "webp")] WebP, #[serde(rename = "avif")] Avif;
    #[repr(u8)]
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)] #[serde(rename_all = "kebab-case")]
    enum WatermarkPosition; TopLeft, TopCenter, TopRight, CenterLeft, Center, CenterRight, BottomLeft, BottomCenter, #[default] BottomRight, Tile;
    #[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)] #[serde(tag = "kind", rename_all = "snake_case")]
    enum WatermarkConfig; #[default] None,
        Text { text: String, #[serde(default)] position: Wp, #[serde(default = "def_op")] opacity: f32, #[serde(default = "def_ang")] angle: f32, #[serde(default = "def_fs")] font_size: f32 },
        Image { #[serde(default, skip_serializing_if = "String::is_empty")] image_base64: String, #[serde(default, skip_serializing_if = "String::is_empty")] image_path: String, #[serde(default)] position: Wp, #[serde(default = "def_op")] opacity: f32, #[serde(default = "def_ang")] angle: f32 };
);

impl WatermarkPosition {
    pub fn parse_loose(raw: &str) -> Option<Self> {
        let bytes = raw.trim().as_bytes();
        if bytes.is_empty() || bytes.len() > 16 {
            return None;
        }
        let mut buf = [0u8; 16];
        for (dst, &b) in buf.iter_mut().zip(bytes) {
            *dst = if b == b'_' {
                b'-'
            } else {
                b.to_ascii_lowercase()
            };
        }
        match &buf[..bytes.len()] {
            b"top-left" => Some(Self::TopLeft),
            b"top-center" => Some(Self::TopCenter),
            b"top-right" => Some(Self::TopRight),
            b"center-left" => Some(Self::CenterLeft),
            b"center" => Some(Self::Center),
            b"center-right" => Some(Self::CenterRight),
            b"bottom-left" => Some(Self::BottomLeft),
            b"bottom-center" => Some(Self::BottomCenter),
            b"bottom-right" => Some(Self::BottomRight),
            b"tile" => Some(Self::Tile),
            _ => None,
        }
    }
}

macro_rules! str_enum {
    ($ty:ty; $( $v:ident => $s:literal $(| $a:literal)* ),+ $(,)?) => {
        impl $ty {
            pub fn as_str(self) -> &'static str { match self { $( Self::$v => $s, )+ } }
            pub fn parse_str(raw: &str) -> Option<Self> { match raw { $( $s $(| $a)* => Some(Self::$v), )+ _ => None } }
        }
    };
}
str_enum!(FitMode; ScaleDown => "scale-down", Contain => "contain", Cover => "cover", Fill => "fill");
str_enum!(OutputFormat; Jpeg => "jpeg" | "jpg", Png => "png", WebP => "webp", Avif => "avif");

macro_rules! detected_formats {
    ($( $v:ident => ($m:literal, $e:literal $(, $img:ident)?) ),+ $(,)?) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum DetectedFormat { $( $v, )+ }
        impl DetectedFormat {
            pub fn mime(self) -> &'static str { match self { $( Self::$v => $m, )+ } }
            pub fn ext(self) -> &'static str { match self { $( Self::$v => $e, )+ } }
            pub(crate) fn is_fast(self) -> bool { matches!(self, Self::Jpeg | Self::Png | Self::WebP) }
            pub(crate) fn to_img(self) -> Option<ImageFormat> { match self { $( $( Self::$v => Some(ImageFormat::$img), )? )+ _ => None } }
            fn from_img(f: ImageFormat) -> Option<Self> { match f { $( $( ImageFormat::$img => Some(Self::$v), )? )+ _ => None } }
        }
        impl OutputFormat {
            pub fn from_detected(src: DetectedFormat) -> Self {
                match src { DetectedFormat::Jpeg => Self::Jpeg, DetectedFormat::WebP => Self::WebP, DetectedFormat::Avif => Self::Avif, _ => Self::Png }
            }
            pub fn detected_format(self) -> DetectedFormat {
                match self { Self::Jpeg => DetectedFormat::Jpeg, Self::Png => DetectedFormat::Png, Self::WebP => DetectedFormat::WebP, Self::Avif => DetectedFormat::Avif }
            }
            pub fn mime(self) -> &'static str { self.detected_format().mime() }
            pub fn ext(self) -> &'static str { self.detected_format().ext() }
        }
    };
}
detected_formats!(
    Jpeg => ("image/jpeg", "jpg", Jpeg), Png => ("image/png", "png", Png),
    Gif => ("image/gif", "gif", Gif), WebP => ("image/webp", "webp", WebP),
    Avif => ("image/avif", "avif"), Bmp => ("image/bmp", "bmp", Bmp),
    Tiff => ("image/tiff", "tiff", Tiff), Ico => ("image/x-icon", "ico", Ico),
);

impl WatermarkConfig {
    pub fn new_text(t: impl Into<String>, pos: Wp, op: f32, ang: f32, fs: f32) -> Self {
        Self::Text {
            text: t.into(),
            position: pos,
            opacity: op,
            angle: ang,
            font_size: fs,
        }
    }
    pub fn new_image(
        b: impl Into<String>,
        p: impl Into<String>,
        pos: Wp,
        op: f32,
        ang: f32,
    ) -> Self {
        Self::Image {
            image_base64: b.into(),
            image_path: p.into(),
            position: pos,
            opacity: op,
            angle: ang,
        }
    }
    pub fn validate(&self) -> Result<(), String> {
        let fin = |xs: &[f32]| xs.iter().all(|x| x.is_finite());
        let err = match self {
            Self::None => None,
            Self::Text {
                text: t,
                opacity: o,
                angle: a,
                font_size: f,
                ..
            } => {
                if t.len() > 2048 || t.chars().count() > 512 {
                    Some("text watermark exceeds 512-character limit")
                } else {
                    (!fin(&[*o, *a, *f])).then_some("text watermark numeric fields must be finite")
                }
            }
            Self::Image {
                image_base64: b,
                image_path: p,
                opacity: o,
                angle: a,
                ..
            } => {
                if b.trim().is_empty() && p.trim().is_empty() {
                    Some("image watermark requires non-empty image_base64 or image_path")
                } else {
                    (!fin(&[*o, *a])).then_some("image watermark numeric fields must be finite")
                }
            }
        };
        err.map_or(Ok(()), |m| Err(m.into()))
    }
    pub fn image_path(&self) -> Option<&str> {
        match self {
            Self::Image { image_path, .. } => Some(image_path.trim()).filter(|s| !s.is_empty()),
            _ => None,
        }
    }
}

impl Default for TransformOptions {
    fn default() -> Self {
        Self {
            width: None,
            height: None,
            fit: FitMode::ScaleDown,
            format: None,
            quality: def_q(),
            strip_exif: false,
            compute_hashes: false,
            thumbnail_max_dim: None,
            watermark: WatermarkConfig::None,
        }
    }
}

impl TransformOptions {
    pub fn effective_quality(&self) -> u8 {
        self.quality
            .map_or(DEFAULT_QUALITY, NonZeroU8::get)
            .clamp(1, 100)
    }
    pub fn requires_mandatory_transform(&self) -> bool {
        self.strip_exif
            || crate::watermark::is_active(&self.watermark)
            || self.width.is_some()
            || self.height.is_some()
            || self.format.is_some()
    }
    pub fn validate(&self) -> Result<(), String> {
        if let Some(q) = self.quality
            && q.get() > 100
        {
            return Err(format!("quality must be 1..=100, got {}", q.get()));
        }
        self.watermark.validate()
    }
}

#[inline]
fn be32(b: &[u8], i: usize) -> u32 {
    u32::from_be_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]])
}

/// Fast magic-byte format sniffer matching all 8 `DetectedFormat` variants.
#[inline]
pub fn sniff_image_format(h: &[u8]) -> Option<DetectedFormat> {
    let w = h.len() >= 12;
    match h {
        _ if w && &h[0..4] == b"RIFF" && &h[8..12] == b"WEBP" => Some(DetectedFormat::WebP),
        _ if w && &h[4..8] == b"ftyp" && matches!(&h[8..12], b"avif" | b"avis" | b"mif1") => {
            Some(DetectedFormat::Avif)
        }
        [0xFF, 0xD8, 0xFF, ..] => Some(DetectedFormat::Jpeg),
        b if b.starts_with(&PNG_SIG) => Some(DetectedFormat::Png),
        _ if h.len() >= 6 && matches!(&h[0..6], b"GIF87a" | b"GIF89a") => Some(DetectedFormat::Gif),
        [b'B', b'M', ..] => Some(DetectedFormat::Bmp),
        [0x00, 0x00, 0x01, 0x00, ..] => Some(DetectedFormat::Ico),
        [b'I', b'I', 0x2A, 0x00, ..] | [b'M', b'M', 0x00, 0x2A, ..] => Some(DetectedFormat::Tiff),
        _ => None,
    }
}

pub fn probe_and_guard_image(b: &[u8], max_pixels: u64) -> Result<ImageProbe, ProbeError> {
    if b.is_empty() {
        return Err(ProbeError::InvalidImage("input image is empty".into()));
    }
    let (format, width, height) = if let Some(res) = probe_avif(b) {
        res?
    } else if let Some((w, h)) = peek_png_ihdr(b) {
        (DetectedFormat::Png, w, h)
    } else if let Some((w, h)) = peek_jpeg_sof(b) {
        (DetectedFormat::Jpeg, w, h)
    } else if let Some((w, h)) = peek_webp_dims(b) {
        (DetectedFormat::WebP, w, h)
    } else {
        probe_standard(b)?
    };
    guard_dims(format, width, height, max_pixels)
}

pub(crate) fn probe_and_guard_with_scan<'a>(
    b: &'a [u8],
    max_pixels: u64,
    pre: Option<(DetectedFormat, exif::ContainerScan<'a>)>,
) -> Result<(ImageProbe, exif::ContainerScan<'a>), ProbeError> {
    if b.is_empty() {
        return Err(ProbeError::InvalidImage("input image is empty".into()));
    }
    if let Some((fmt, scan)) = pre {
        let (w, h) = match fmt {
            DetectedFormat::Jpeg => match scan.dims {
                Some(d) => d,
                None => {
                    let (sf, sw, sh) = probe_standard(b)?;
                    return Ok((guard_dims(sf, sw, sh, max_pixels)?, scan));
                }
            },
            DetectedFormat::Png => match peek_png_ihdr(b) {
                Some(d) => d,
                None => {
                    let (sf, sw, sh) = probe_standard(b)?;
                    return Ok((guard_dims(sf, sw, sh, max_pixels)?, scan));
                }
            },
            DetectedFormat::WebP => match peek_webp_dims(b) {
                Some(d) => d,
                None => {
                    let (sf, sw, sh) = probe_standard(b)?;
                    return Ok((guard_dims(sf, sw, sh, max_pixels)?, scan));
                }
            },
            _ => {
                let p = probe_and_guard_image(b, max_pixels)?;
                return Ok((p, scan));
            }
        };
        return Ok((guard_dims(fmt, w, h, max_pixels)?, scan));
    }
    if exif::sniff_fast(b) == Some(DetectedFormat::Jpeg) {
        let scan = exif::scan_container(b, DetectedFormat::Jpeg);
        if let Some((w, h)) = scan.dims {
            return Ok((guard_dims(DetectedFormat::Jpeg, w, h, max_pixels)?, scan));
        }
    }
    let probe = probe_and_guard_image(b, max_pixels)?;
    let scan = exif::scan_container(b, probe.format);
    Ok((probe, scan))
}

#[inline]
fn guard_dims(
    format: DetectedFormat,
    width: u32,
    height: u32,
    max_pixels: u64,
) -> Result<ImageProbe, ProbeError> {
    if width == 0 || height == 0 {
        return Err(ProbeError::InvalidImage("zero width or height".into()));
    }
    if u64::from(width).saturating_mul(u64::from(height)) > max_pixels {
        return Err(ProbeError::PixelLimitExceeded {
            width,
            height,
            max_pixels,
        });
    }
    Ok(ImageProbe {
        format,
        width,
        height,
    })
}

#[inline]
pub(crate) fn peek_webp_dims(b: &[u8]) -> Option<(u32, u32)> {
    (b.len() >= 26 && exif::sniff_fast(b) == Some(DetectedFormat::WebP))
        .then(|| {
            let k = b[12..16].try_into().ok()?;
            codecs::webp_chunk_dims(&k, &b[20..])
        })
        .flatten()
}

fn probe_standard(b: &[u8]) -> Result<(DetectedFormat, u32, u32), ProbeError> {
    let err = ProbeError::InvalidImage;
    let mut r = ImageReader::new(Cursor::new(b))
        .with_guessed_format()
        .map_err(|e| err(format!("hdr: {e}")))?;
    let raw = r
        .format()
        .ok_or_else(|| err("unrecognized format".into()))?;
    let fmt = DetectedFormat::from_img(raw).ok_or_else(|| err(format!("unsupported: {raw:?}")))?;
    let mut lim = Limits::no_limits();
    lim.max_alloc = Some(16 << 20);
    r.limits(lim);
    let (w, h) = r
        .into_dimensions()
        .map_err(|e| err(format!("corrupted header: {e}")))?;
    Ok((fmt, w, h))
}

pub(crate) fn peek_png_ihdr(b: &[u8]) -> Option<(u32, u32)> {
    let ok = b.len() >= 33
        && b[..8] == PNG_SIG
        && &b[12..16] == b"IHDR"
        && be32(b, 8) == 13
        && matches!(b[24], 1 | 2 | 4 | 8 | 16)
        && matches!(b[25], 0 | 2 | 3 | 4 | 6);
    if !ok {
        return None;
    }
    (crc32fast::hash(&b[12..29]) == be32(b, 29)).then(|| (be32(b, 16), be32(b, 20)))
}

fn peek_jpeg_sof(b: &[u8]) -> Option<(u32, u32)> {
    let mut dims = None;
    exif::walk_jpeg(b, |_, _, m, c| {
        if dims.is_none() {
            dims = exif::jpeg_sof_dims(m, c);
        }
    })
    .ok();
    dims
}

fn probe_avif(b: &[u8]) -> Option<Result<(DetectedFormat, u32, u32), ProbeError>> {
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Ctx {
        Root,
        Meta,
        Iprp,
        Ipco,
        Iinf,
    }
    let is_avif_brand = |x: &[u8]| x == b"avif" || x == b"avis";
    let Some((bt, p, ftyp_end)) = read_box_strict(b, 0) else {
        if b.len() >= 12 && &b[4..8] == b"ftyp" && is_avif_brand(&b[8..12]) {
            return Some(Err(ProbeError::InvalidImage(
                "invalid AVIF ftyp box size".into(),
            )));
        }
        return None;
    };
    if &bt != b"ftyp"
        || p.len() < 8
        || !(is_avif_brand(&p[..4]) || p[8..].as_chunks::<4>().0.iter().any(|x| is_avif_brand(x)))
    {
        return None;
    }
    let bad = |m: &str| Some(Err(ProbeError::InvalidImage(m.into())));
    let mut best = (0u32, 0u32, 0u64);
    let (mut has_pitm, mut has_media, mut has_av1) = (false, false, false);
    let mut stack = vec![(&b[ftyp_end..], Ctx::Root)];
    while let Some((s, ctx)) = stack.pop() {
        let mut off = 0;
        while off < s.len() {
            let Some((bt, p, next)) = read_box_strict(s, off) else {
                return bad("malformed or overflowed AVIF box");
            };
            match (ctx, &bt) {
                (Ctx::Root, b"meta") => {
                    if p.len() < 4 {
                        return bad("truncated AVIF meta box");
                    }
                    stack.push((&p[4..], Ctx::Meta));
                }
                (Ctx::Root, b"mdat") => has_media = true,
                (Ctx::Meta, b"iprp") => stack.push((p, Ctx::Iprp)),
                (Ctx::Meta, b"pitm") => {
                    if p.len() < 6 {
                        return bad("truncated AVIF pitm box");
                    }
                    has_pitm = true;
                }
                (Ctx::Meta, b"idat") => has_media = true,
                (Ctx::Meta, b"iinf") => {
                    if p.len() >= 6 {
                        let hdr = if p[0] == 0 { 6 } else { 8 };
                        if p.len() >= hdr {
                            stack.push((&p[hdr..], Ctx::Iinf));
                        }
                    }
                }
                (Ctx::Iinf, b"infe") => {
                    if let Some(&ver) = p.first() {
                        let ty_off = match ver {
                            2 => Some(8),
                            3 => Some(10),
                            _ => None,
                        };
                        if let Some(o) = ty_off
                            && p.get(o..o + 4) == Some(b"av01".as_slice())
                        {
                            has_av1 = true;
                        }
                    }
                }
                (Ctx::Iprp, b"ipco") => stack.push((p, Ctx::Ipco)),
                (Ctx::Ipco, b"ispe") => {
                    if p.len() < 12 {
                        return bad("truncated AVIF ispe box");
                    }
                    let (w, h) = (be32(p, 4), be32(p, 8));
                    let px = u64::from(w).saturating_mul(u64::from(h));
                    if px == 0 {
                        return bad("AVIF ispe zero dims");
                    }
                    if px > best.2 {
                        best = (w, h, px);
                    }
                }
                (Ctx::Ipco, b"av1C") if !p.is_empty() => has_av1 = true,
                (Ctx::Ipco, b"av01") => has_av1 = true,
                _ => {}
            }
            if next <= off {
                return bad("zero-progress AVIF box");
            }
            off = next;
        }
    }
    if best.2 == 0 || !has_pitm || !has_media || !has_av1 {
        return bad("failed to parse AVIF header");
    }
    Some(Ok((DetectedFormat::Avif, best.0, best.1)))
}

fn read_box_strict(d: &[u8], off: usize) -> Option<([u8; 4], &[u8], usize)> {
    let h = d.get(off..off.checked_add(8)?)?;
    let (sz, bt) = (be32(h, 0), h[4..8].try_into().ok()?);
    let (ps, end) = match sz {
        0 => return None,
        1 => {
            let b8 = d.get(off + 8..off.checked_add(16)?)?.try_into().ok()?;
            let n = usize::try_from(u64::from_be_bytes(b8))
                .ok()
                .filter(|&n| n >= 16)?;
            (off + 16, off.checked_add(n)?)
        }
        n if n >= 8 => (off + 8, off.checked_add(n as usize)?),
        _ => return None,
    };
    (end <= d.len() && ps <= end).then(|| (bt, &d[ps..end], end))
}

fn de_opt_quality<'de, D: Deserializer<'de>>(d: D) -> Result<Option<NonZeroU8>, D::Error> {
    let opt = Option::<NonZeroU8>::deserialize(d)?;
    if opt.is_some_and(|q| q.get() > 100) {
        return Err(serde::de::Error::custom("quality must be 1..=100"));
    }
    Ok(opt)
}
