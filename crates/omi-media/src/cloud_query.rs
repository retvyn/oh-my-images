use std::borrow::Cow;
use std::num::{NonZeroU8, NonZeroU32};

use percent_encoding::percent_decode_str;
use serde::{Deserialize, Serialize};

use crate::protocol::{FitMode, OutputFormat, TransformOptions};

const KEYS: [&str; 5] = ["fit", "fmt", "h", "q", "w"];
const CHECK_ORDER: [usize; 5] = [4, 2, 0, 1, 3];

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CloudQueryError {
    #[error("media: dynamic cloud transform parameter not allowed{}", .0.as_ref().map_or(String::new(), |p| format!(": {p}")))]
    ParamNotAllowed(Option<String>),
    #[error("media: invalid dynamic cloud transform parameter: {0}")]
    InvalidParam(String),
}

impl CloudQueryError {
    pub fn is_param_not_allowed(&self) -> bool {
        matches!(self, Self::ParamNotAllowed(_))
    }
    pub fn is_invalid_param(&self) -> bool {
        matches!(self, Self::InvalidParam(_))
    }
}

crate::pub_dto!(
    #[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)] struct CloudProcessConfig;
        enabled: bool, allowed_params: Vec<String>, require_hmac_signature: bool,
        #[serde(rename = "cache_ttl")] cache_ttl_seconds: i64, max_cache_bytes: i64;
    #[derive(Debug, Clone, PartialEq)] struct CloudQuerySpec;
        canonical_query: String, options: TransformOptions;
);

impl Default for CloudProcessConfig {
    fn default() -> Self {
        default_cloud_process_config()
    }
}

pub fn default_cloud_process_config() -> CloudProcessConfig {
    CloudProcessConfig {
        enabled: true,
        allowed_params: ["w", "h", "fit", "fmt", "q"].map(str::to_string).into(),
        require_hmac_signature: false,
        cache_ttl_seconds: 86_400,
        max_cache_bytes: 1 << 30,
    }
}

#[inline]
fn parse_ci<T>(raw: &str, f: fn(&str) -> Option<T>) -> Option<T> {
    if raw.bytes().any(|b| b.is_ascii_uppercase()) {
        f(&raw.to_ascii_lowercase())
    } else {
        f(raw)
    }
}

impl CloudQuerySpec {
    pub fn apply_source_format_for_quality(&mut self, source_ext: &str) {
        if self.options.format.is_none()
            && self.canonical_query.split('&').any(|p| p.starts_with("q="))
        {
            self.options.format = parse_ci(source_ext.trim(), OutputFormat::parse_str)
                .filter(|&f| f != OutputFormat::Png);
        }
    }
}

#[inline]
fn key_slot(k: &str) -> Option<usize> {
    KEYS.iter().position(|&x| x == k)
}

pub fn parse_cloud_query<I: IntoIterator<Item = (K, V)>, K: AsRef<str>, V: AsRef<str>>(
    params: I,
    cfg: &CloudProcessConfig,
) -> Result<Option<CloudQuerySpec>, CloudQueryError> {
    let mut slots: [Option<V>; 5] = [const { None }; 5];
    for (k, v) in params {
        if let Some(i) = key_slot(k.as_ref()) {
            slots[i] = Some(v);
        }
    }
    parse_slots(
        std::array::from_fn(|i| slots[i].as_ref().map(V::as_ref)),
        cfg,
    )
}

#[inline]
fn dec_seg(s: &str, clean: bool) -> Cow<'_, str> {
    if clean || !s.bytes().any(|c| c == b'+' || c == b'%') {
        return Cow::Borrowed(s);
    }
    if s.contains('+') {
        Cow::Owned(
            percent_decode_str(&s.replace('+', " "))
                .decode_utf8_lossy()
                .into_owned(),
        )
    } else {
        percent_decode_str(s).decode_utf8_lossy()
    }
}

pub fn parse_cloud_query_str(
    raw: &str,
    cfg: &CloudProcessConfig,
) -> Result<Option<CloudQuerySpec>, CloudQueryError> {
    let trimmed = raw.strip_prefix('?').unwrap_or(raw);
    if trimmed.is_empty() {
        return Ok(None);
    }
    let clean = !trimmed.as_bytes().iter().any(|&c| c == b'%' || c == b'+');
    let mut slots: [Option<Cow<'_, str>>; 5] = [const { None }; 5];
    for seg in trimmed.split('&').filter(|s| !s.is_empty()) {
        let (rk, rv) = seg.split_once('=').unwrap_or((seg, ""));
        if let Some(i) = key_slot(&dec_seg(rk, clean)) {
            slots[i] = Some(dec_seg(rv, clean));
        }
    }
    parse_slots(std::array::from_fn(|i| slots[i].as_deref()), cfg)
}

fn parse_bound(k: &str, s: &str, hi: u32) -> Result<u32, CloudQueryError> {
    s.bytes()
        .all(|b| b.is_ascii_digit())
        .then(|| s.parse::<u32>().ok())
        .flatten()
        .filter(|v| (1..=hi).contains(v))
        .ok_or_else(|| CloudQueryError::InvalidParam(format!("{k} must be 1..{hi}")))
}

fn parse_slots(
    raw: [Option<&str>; 5],
    cfg: &CloudProcessConfig,
) -> Result<Option<CloudQuerySpec>, CloudQueryError> {
    let vals: [Option<&str>; 5] =
        std::array::from_fn(|i| raw[i].map(str::trim).filter(|s| !s.is_empty()));
    let present = (0..5).fold(0u8, |m, i| m | (u8::from(vals[i].is_some()) << i));
    if present == 0 {
        return Ok(None);
    }
    if !cfg.enabled {
        return Err(CloudQueryError::ParamNotAllowed(None));
    }
    let allowed = cfg.allowed_params.iter().fold(0u8, |m, p| {
        parse_ci(p.trim(), key_slot).map_or(m, |i| m | (1u8 << i))
    });
    for i in CHECK_ORDER {
        if (present & (1u8 << i)) != 0 && (allowed & (1u8 << i)) == 0 {
            return Err(CloudQueryError::ParamNotAllowed(Some(KEYS[i].into())));
        }
    }
    let mut opts = TransformOptions {
        quality: NonZeroU8::new(80),
        ..Default::default()
    };
    let mut cq = String::with_capacity(48);
    let mut push = |k: &str, v: &str| {
        if !cq.is_empty() {
            cq.push('&');
        }
        cq.push_str(k);
        cq.push('=');
        cq.push_str(v);
    };
    let inv = |k, s: &str| {
        CloudQueryError::InvalidParam(format!("unsupported {k} {:?}", s.to_ascii_lowercase()))
    };
    if let Some(s) = vals[0] {
        opts.fit = parse_ci(s, FitMode::parse_str).ok_or_else(|| inv("fit", s))?;
        push("fit", opts.fit.as_str());
    }
    if let Some(s) = vals[1] {
        let fmt = parse_ci(s, OutputFormat::parse_str).ok_or_else(|| inv("fmt", s))?;
        opts.format = Some(fmt);
        push("fmt", fmt.as_str());
    }
    for (idx, hi) in [(2, 8192u32), (3, 100), (4, 8192)] {
        if let Some(s) = vals[idx] {
            let v = parse_bound(KEYS[idx], s, hi)?;
            match idx {
                2 => opts.height = NonZeroU32::new(v),
                3 => opts.quality = NonZeroU8::new(v as u8),
                _ => opts.width = NonZeroU32::new(v),
            }
            push(KEYS[idx], s.trim_start_matches('0'));
        }
    }
    Ok(Some(CloudQuerySpec {
        canonical_query: cq,
        options: opts,
    }))
}
