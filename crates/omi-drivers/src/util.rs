use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use base64::Engine;
use base64::engine::general_purpose::{STANDARD as B64_STD, URL_SAFE as B64_URL};
use chrono::{DateTime, Utc};
use hmac::{Hmac, KeyInit, Mac};
use md5::Md5;
pub use omi_net::schema::{SECRET_MASK_SENTINEL, is_driver_secret_key};
pub use omi_net::sigv4::{SigV4Opts, sha256_hex, sign_v4_headers_at};
use omi_net::sigv4::{fmt_iso8601_utc, hmac_auth, sha256_hex_buf, write_uri_encode};
use rsa::pkcs1::{DecodeRsaPrivateKey, DecodeRsaPublicKey};
use rsa::pkcs8::{DecodePrivateKey, DecodePublicKey};
use rsa::sha2::{
    Digest as RsaDigest, Sha256 as RsaSha256, Sha384 as RsaSha384, Sha512 as RsaSha512,
};
use rsa::{Pkcs1v15Sign, PrivateKey as RsaPrivateKey, PublicKey as RsaPublicKey};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha1::Sha1;
use sha2::Sha256;
use subtle::ConstantTimeEq;
use tokio::sync::Mutex;
use url::Url;
use x509_parser::oid_registry as oids;
use x509_parser::pem::parse_x509_pem;
use x509_parser::prelude::{FromDer, X509Certificate};

use crate::error::{DriverError, Result};
use crate::registry::ProviderSchema;

pub type DriverOptions = Map<String, Value>;

macro_rules! ensure {
    ($c:expr, $e:expr) => {
        if !($c) {
            return Err($e);
        }
    };
}
macro_rules! bail_cfg { ($c:expr, $($t:tt)+) => { if !($c) { return Err($crate::util::inv_cfg(format!($($t)+))); } }; }
macro_rules! bail_sig { ($c:expr, $($t:tt)+) => { if !($c) { return Err($crate::util::inv_sig(format!($($t)+))); } }; }
macro_rules! bail_ssrf { ($c:expr, $($t:tt)+) => { if !($c) { return Err($crate::error::DriverError::SsrfBlocked(format!($($t)+))); } }; }
macro_rules! str_consts { ($($n:ident = $v:literal),+ $(,)?) => { $(pub const $n: &str = $v;)+ }; }
macro_rules! kv { ($($k:expr => $v:expr),* $(,)?) => { [$(($k, $v)),*] }; }
macro_rules! hmap { ($($k:expr => $v:expr),* $(,)?) => { ::std::collections::BTreeMap::from([$(($k.to_string(), $v.to_string())),*]) }; }
macro_rules! pub_dto {
    ($(#[$m:meta])* $n:ident => $($body:tt)*) => { pub_dto!(@a $(#[$m])* $n {} $($body)*); };
    (@a $(#[$m:meta])* $n:ident { $($o:tt)* }) => { $(#[$m])* pub struct $n { $($o)* } };
    (@a $(#[$m:meta])* $n:ident { $($o:tt)* } @s $f:ident : $t:ty $(, $($r:tt)*)?) => {
        pub_dto!(@a $(#[$m])* $n { $($o)* #[serde(skip_serializing_if = "String::is_empty", default)] pub $f: $t, } $($($r)*)?);
    };
    (@a $(#[$m:meta])* $n:ident { $($o:tt)* } @o $f:ident : $t:ty $(, $($r:tt)*)?) => {
        pub_dto!(@a $(#[$m])* $n { $($o)* #[serde(skip_serializing_if = "Option::is_none", default)] pub $f: $t, } $($($r)*)?);
    };
    (@a $(#[$m:meta])* $n:ident { $($o:tt)* } @n $f:ident : $t:ty $(, $($r:tt)*)?) => {
        pub_dto!(@a $(#[$m])* $n { $($o)* #[serde(skip_serializing_if = "Option::is_none")] pub $f: $t, } $($($r)*)?);
    };
    (@a $(#[$m:meta])* $n:ident { $($o:tt)* } $(#[$fm:meta])* $f:ident : $t:ty $(, $($r:tt)*)?) => {
        pub_dto!(@a $(#[$m])* $n { $($o)* $(#[$fm])* pub $f: $t, } $($($r)*)?);
    };
}
pub(crate) use {bail_cfg, bail_sig, bail_ssrf, ensure, hmap, kv, pub_dto, str_consts};

#[derive(Clone)]
pub(crate) struct Cfg(BTreeMap<String, String>);

impl Cfg {
    pub fn from_opts(opts: &DriverOptions) -> Self {
        let mut m = BTreeMap::new();
        for (k, v) in opts {
            if matches!(v, Value::Null | Value::Array(_) | Value::Object(_)) {
                continue;
            }
            let s = val_trimmed(v);
            if !s.is_empty() {
                m.insert(k.clone(), s);
            }
        }
        Self(m)
    }
    pub fn g(&self, k: &str) -> &str {
        self.0.get(k).map_or("", String::as_str)
    }
    pub fn d<'a>(&'a self, k: &str, fb: &'a str) -> &'a str {
        self.0.get(k).map_or(fb, String::as_str)
    }
    pub fn ep(&self, k: &str, fb: &str) -> String {
        self.d(k, fb).trim_end_matches('/').into()
    }
    pub fn sb_url(&self, sb: bool, k: &str, s: &str, p: &str) -> String {
        self.ep(k, if sb { s } else { p })
    }
    pub fn set(&mut self, k: &str, v: impl Into<String>) {
        self.0.insert(k.into(), v.into());
    }
    pub fn defs(&mut self, pairs: &[(&str, &str)]) {
        for &(k, v) in pairs {
            self.0.entry(k.into()).or_insert_with(|| v.into());
        }
    }
    pub fn req(&self, prov: &str, keys: &str) -> Result<()> {
        for k in keys.split(',').filter(|k| !k.is_empty()) {
            bail_cfg!(!self.g(k).is_empty(), "{prov}: {k} is required");
        }
        Ok(())
    }
}

pub(crate) trait ValExt {
    fn path(&self, p: &str) -> Option<&Value>;
    fn str_opt(&self, p: &str) -> Option<&str> {
        self.path(p)?.as_str()
    }
    fn s(&self, p: &str) -> &str {
        self.str_opt(p).unwrap_or("")
    }
    fn trim(&self, p: &str) -> &str {
        self.s(p).trim()
    }
    fn any(&self, ks: &[&str]) -> &str {
        ks.iter()
            .filter_map(|k| self.str_opt(k))
            .map(str::trim)
            .find(|s| !s.is_empty())
            .unwrap_or("")
    }
    fn i64(&self, p: &str) -> i64 {
        self.path(p).and_then(Value::as_i64).unwrap_or(0)
    }
    fn f32(&self, p: &str) -> f32 {
        self.path(p).and_then(Value::as_f64).unwrap_or(0.0) as f32
    }
    fn arr(&self, p: &str) -> &[Value] {
        self.path(p)
            .and_then(Value::as_array)
            .map_or(&[], Vec::as_slice)
    }
}
impl ValExt for Value {
    fn path(&self, p: &str) -> Option<&Value> {
        p.split('.').try_fold(self, |c, s| c.get(s))
    }
}

pub(crate) fn into_obj(v: Value) -> Map<String, Value> {
    if let Value::Object(m) = v {
        m
    } else {
        Map::new()
    }
}
pub(crate) fn basic_auth(u: &str, p: &str) -> String {
    format!("Basic {}", B64_STD.encode(format!("{u}:{p}")))
}
pub(crate) fn inv_cfg(m: impl Into<String>) -> DriverError {
    DriverError::InvalidConfig(m.into())
}
pub(crate) fn inv_sig(m: impl Into<String>) -> DriverError {
    DriverError::InvalidSignature(m.into())
}
pub(crate) fn dec_err(c: impl Into<String>, m: impl Into<String>) -> DriverError {
    DriverError::Decode {
        context: c.into(),
        message: m.into(),
    }
}
pub(crate) fn perr(c: impl Into<String>, m: impl Into<String>) -> DriverError {
    DriverError::Provider {
        context: c.into(),
        message: m.into(),
    }
}
pub(crate) fn unknown_provider(category: &'static str, p: &str) -> DriverError {
    DriverError::UnknownProvider {
        category,
        provider: p.into(),
    }
}
pub(crate) fn from_json<T: DeserializeOwned>(c: &str, raw: &[u8]) -> Result<T> {
    serde_json::from_slice(raw).map_err(|e| dec_err(c, e.to_string()))
}
pub(crate) fn validate_http_url(raw: &str) -> Option<Url> {
    let p = Url::parse(raw.trim()).ok()?;
    (matches!(p.scheme(), "http" | "https") && p.host_str().is_some()).then_some(p)
}
pub(crate) struct TokenCache(Mutex<Option<(String, Instant)>>);

impl TokenCache {
    pub fn new() -> Self {
        Self(Mutex::new(None))
    }

    pub async fn get_or_refresh<F, Fut>(&self, fetch: F) -> Result<String>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = Result<(String, Duration)>>,
    {
        let mut guard = self.0.lock().await;
        if let Some((ref tok, exp)) = *guard
            && Instant::now() < exp
        {
            return Ok(tok.clone());
        }
        let (tok, ttl) = fetch().await?;
        *guard = Some((tok.clone(), Instant::now() + ttl));
        Ok(tok)
    }
}

pub fn normalize_openai_base_url(api_url: &str) -> String {
    let u = api_url.trim().trim_end_matches('/');
    if u.is_empty() {
        return "https://api.openai.com/v1".into();
    }
    let ver = u
        .rsplit_once("/v")
        .is_some_and(|(_, t)| !t.is_empty() && t.bytes().all(|b| b.is_ascii_digit()));
    if ver { u.into() } else { format!("{u}/v1") }
}

pub(crate) fn url_host_header(p: &Url) -> String {
    let h = p.host_str().unwrap_or_default();
    p.port()
        .map_or_else(|| h.into(), |port| format!("{h}:{port}"))
}

#[derive(Serialize)]
struct OpenAiImageUrl<'a> {
    url: &'a str,
}
#[derive(Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum OpenAiContentPart<'a> {
    Text { text: &'a str },
    ImageUrl { image_url: OpenAiImageUrl<'a> },
}
#[derive(Serialize)]
struct OpenAiMessage<'a> {
    role: &'static str,
    content: [OpenAiContentPart<'a>; 2],
}
#[derive(Serialize)]
pub(crate) struct OpenAiVisionReq<'a> {
    model: &'a str,
    max_tokens: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    temperature: Option<u8>,
    messages: [OpenAiMessage<'a>; 1],
}
pub(crate) fn openai_vision_payload<'a>(
    model: &'a str,
    prompt: &'a str,
    url: &'a str,
    max_tokens: u32,
    temperature: Option<u8>,
) -> OpenAiVisionReq<'a> {
    OpenAiVisionReq {
        model,
        max_tokens,
        temperature,
        messages: [OpenAiMessage {
            role: "user",
            content: [
                OpenAiContentPart::Text { text: prompt },
                OpenAiContentPart::ImageUrl {
                    image_url: OpenAiImageUrl { url },
                },
            ],
        }],
    }
}

#[derive(Deserialize)]
pub(crate) struct OpenAiChatResp {
    #[serde(default)]
    pub choices: Vec<OpenAiChoice>,
}
#[derive(Deserialize)]
pub(crate) struct OpenAiChoice {
    #[serde(default)]
    pub message: OpenAiRespMsg,
}
#[derive(Deserialize, Default)]
pub(crate) struct OpenAiRespMsg {
    #[serde(default)]
    pub content: Option<String>,
}

fn val_trimmed(v: &Value) -> String {
    match v {
        Value::String(s) => s.trim().into(),
        Value::Null => String::new(),
        o => o.to_string().trim().into(),
    }
}
pub fn opt_string(opts: &DriverOptions, key: &str, fb: &str) -> String {
    let s = opts.get(key).map(val_trimmed).unwrap_or_default();
    if s.is_empty() { fb.into() } else { s }
}
pub fn opt_string_allow_empty(opts: &DriverOptions, key: &str, fb: &str) -> String {
    opts.get(key).map_or_else(|| fb.into(), val_trimmed)
}
pub fn opt_i64(opts: &DriverOptions, key: &str, fb: i64) -> i64 {
    match opts.get(key) {
        Some(Value::Number(n)) => n
            .as_i64()
            .or_else(|| n.as_f64().map(|f| f as i64))
            .unwrap_or(fb),
        Some(Value::String(s)) => s.trim().parse().unwrap_or(fb),
        _ => fb,
    }
}
pub fn opt_f64(opts: &DriverOptions, key: &str, fb: f64) -> f64 {
    match opts.get(key) {
        Some(Value::Number(n)) => n.as_f64().unwrap_or(fb),
        Some(Value::String(s)) => s.trim().parse().unwrap_or(fb),
        _ => fb,
    }
}
pub fn opt_bool(opts: &DriverOptions, key: &str, fb: bool) -> bool {
    match opts.get(key) {
        Some(Value::Bool(b)) => *b,
        Some(Value::String(s)) => match s.trim().to_ascii_lowercase().as_str() {
            "true" | "1" | "yes" | "on" => true,
            "false" | "0" | "no" | "off" => false,
            _ => fb,
        },
        _ => fb,
    }
}
pub fn opt_string_slice(opts: &DriverOptions, key: &str, fb: &[&str]) -> Vec<String> {
    let out: Vec<String> = match opts.get(key) {
        Some(Value::Array(a)) => a
            .iter()
            .map(val_trimmed)
            .filter(|s| !s.is_empty())
            .collect(),
        Some(Value::String(s)) => s
            .split(|c: char| c == ',' || c.is_whitespace())
            .filter(|x| !x.is_empty())
            .map(str::to_string)
            .collect(),
        _ => Vec::new(),
    };
    if out.is_empty() {
        fb.iter().map(|s| (*s).into()).collect()
    } else {
        out
    }
}
pub fn opt_string_map(
    opts: &DriverOptions,
    key: &str,
    lower: bool,
) -> Result<BTreeMap<String, String>> {
    let owned: Map<String, Value>;
    let map = match opts.get(key) {
        Some(Value::Object(m)) => m,
        Some(Value::String(s)) if !s.trim().is_empty() => {
            owned = serde_json::from_str(s.trim()).map_err(|e| inv_cfg(e.to_string()))?;
            &owned
        }
        _ => return Ok(BTreeMap::new()),
    };
    let mut out = BTreeMap::new();
    for (k, v) in map {
        let kt = k.trim();
        let ks = if lower {
            kt.to_ascii_lowercase()
        } else {
            kt.into()
        };
        let vs = val_trimmed(v);
        if !ks.is_empty() && !vs.is_empty() {
            out.insert(ks, vs);
        }
    }
    Ok(out)
}
pub fn first_non_empty<'a>(vals: &[&'a str]) -> &'a str {
    vals.iter()
        .map(|v| v.trim())
        .find(|t| !t.is_empty())
        .unwrap_or("")
}
pub(crate) fn strip_markdown_fence(raw: &str) -> String {
    let mut s = raw.trim();
    if s.starts_with("```") {
        s = s.split_once('\n').map_or(s, |(_, r)| r);
        s = s.rsplit_once("```").map_or(s, |(l, _)| l);
    }
    s.trim().into()
}
pub(crate) fn sorted_kv(
    p: &BTreeMap<String, String>,
    skip: impl Fn(&str, &str) -> bool,
    enc: bool,
) -> String {
    let cap: usize = p.iter().map(|(k, v)| k.len() + v.len() + 2).sum();
    let mut out = String::with_capacity(cap);
    for (k, v) in p.iter().filter(|(k, v)| !skip(k, v)) {
        if !out.is_empty() {
            out.push('&');
        }
        if enc {
            write_uri_encode(&mut out, k, true);
            out.push('=');
            write_uri_encode(&mut out, v, true);
        } else {
            out.push_str(k);
            out.push('=');
            out.push_str(v);
        }
    }
    out
}
/// Detects raster image MIME type and canonical extension from magic bytes, returning `None`
/// for unrecognized inputs (never defaulting unknown data to `image/png`).
pub fn detect_image_mime_ext(d: &[u8]) -> Option<(&'static str, &'static str)> {
    if d.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some(("image/png", "png"))
    } else if d.starts_with(&[0xff, 0xd8, 0xff]) {
        Some(("image/jpeg", "jpg"))
    } else if d.len() >= 12 && &d[..4] == b"RIFF" && &d[8..12] == b"WEBP" {
        Some(("image/webp", "webp"))
    } else if d.starts_with(b"GIF87a") || d.starts_with(b"GIF89a") {
        Some(("image/gif", "gif"))
    } else if d.len() >= 12 && &d[4..8] == b"ftyp" && matches!(&d[8..12], b"avif" | b"avis") {
        Some(("image/avif", "avif"))
    } else {
        None
    }
}
pub fn data_uri(data: &[u8], mime: &str) -> String {
    let r = if !mime.is_empty() {
        mime
    } else if data.starts_with(b"BM") {
        "image/bmp"
    } else {
        detect_image_mime_ext(data).map_or("application/octet-stream", |(m, _)| m)
    };
    let b64_len = data.len().div_ceil(3).saturating_mul(4);
    let mut out = String::with_capacity("data:".len() + r.len() + ";base64,".len() + b64_len);
    out.push_str("data:");
    out.push_str(r);
    out.push_str(";base64,");
    B64_STD.encode_string(data, &mut out);
    out
}
pub fn aliyun_percent_encode(s: &str) -> String {
    omi_net::sigv4::percent_encode(s, true)
}
pub(crate) fn query_escape(s: &str) -> String {
    url::form_urlencoded::byte_serialize(s.as_bytes()).collect()
}
#[inline]
pub(crate) fn sha256_parts(parts: &[&[u8]]) -> [u8; 32] {
    let mut h = Sha256::new();
    for p in parts {
        h.update(p);
    }
    h.finalize().into()
}
pub fn hmac_sha256(key: &[u8], data: &[u8]) -> Vec<u8> {
    omi_net::sigv4::hmac_sha256(key, data).to_vec()
}
pub(crate) fn hmac_sha1_b64_parts(key: &[u8], parts: &[&[u8]], url_safe: bool) -> String {
    let mut mac = <Hmac<Sha1> as KeyInit>::new_from_slice(key).unwrap_or_else(|_| unreachable!());
    for p in parts {
        mac.update(p);
    }
    let b = mac.finalize().into_bytes();
    if url_safe {
        B64_URL.encode(b)
    } else {
        B64_STD.encode(b)
    }
}
fn hmac_sha1_b64(key: &[u8], data: &[u8], url_safe: bool) -> String {
    hmac_sha1_b64_parts(key, &[data], url_safe)
}
#[inline]
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && bool::from(a.ct_eq(b))
}

fn sign_url_parts(u: &str, lbl: &str) -> Result<(String, String, String)> {
    let p = Url::parse(u).map_err(|e| inv_cfg(format!("invalid URL for {lbl}: {e}")))?;
    let path = if p.path().is_empty() { "/" } else { p.path() };
    Ok((
        url_host_header(&p),
        path.into(),
        p.query().unwrap_or("").into(),
    ))
}

#[expect(clippy::too_many_arguments)]
pub fn sign_tencent_tc3_headers_at(
    target_url: &str,
    body: &[u8],
    sid: &str,
    sk: &str,
    svc: &str,
    action: &str,
    version: &str,
    region: &str,
    ct: &str,
    sign_action: bool,
    now: DateTime<Utc>,
) -> Result<BTreeMap<String, String>> {
    let host = sign_url_parts(target_url, "TC3")?.0.to_ascii_lowercase();
    let ts = now.timestamp().to_string();
    let iso = fmt_iso8601_utc(now);
    let pb = sha256_hex_buf(body);
    let date = std::str::from_utf8(&iso[..10]).unwrap_or("");
    let ph = std::str::from_utf8(&pb).unwrap_or("");
    let act_l = if sign_action {
        action.to_ascii_lowercase()
    } else {
        String::new()
    };
    let ch = [
        ("content-type", ct),
        ("host", &host),
        ("x-tc-action", &act_l),
    ];
    let sc = format!("{date}/{svc}/tc3_request");
    let chain = [date, svc, "tc3_request"];
    let hd = format!("TC3-HMAC-SHA256\n{ts}\n{sc}");
    let cr = format!("{sid}/{sc}");
    let auth = hmac_auth(
        ("POST", "/", ""),
        &ch[..2 + usize::from(sign_action)],
        ph,
        ("TC3-HMAC-SHA256", &hd, &cr, ", "),
        (b"TC3", sk.as_bytes(), &chain),
    );
    Ok(
        hmap! { "Content-Type" => ct, "X-TC-Action" => action, "X-TC-Version" => version, "X-TC-Timestamp" => ts, "X-TC-Region" => region, "Authorization" => auth },
    )
}
pub fn sign_aliyun_rpc(params: &BTreeMap<String, String>, secret: &str) -> String {
    let q = sorted_kv(params, |_, _| false, true);
    let sts = format!("POST&%2F&{}", aliyun_percent_encode(&q));
    let sig = hmac_sha1_b64(format!("{secret}&").as_bytes(), sts.as_bytes(), false);
    format!("{q}&Signature={}", aliyun_percent_encode(&sig))
}
#[expect(clippy::too_many_arguments)]
pub fn sign_aliyun_acs3_headers_at(
    method: &str,
    target_url: &str,
    body: &[u8],
    ak: &str,
    sk: &str,
    action: &str,
    version: &str,
    now: DateTime<Utc>,
    nonce: &str,
) -> Result<BTreeMap<String, String>> {
    let (host, uri, query) = sign_url_parts(target_url, "ACS3")?;
    let iso = fmt_iso8601_utc(now);
    let pb = sha256_hex_buf(body);
    let date = std::str::from_utf8(&iso).unwrap_or("");
    let ph = std::str::from_utf8(&pb).unwrap_or("");
    let ch = kv! { "host" => host.as_str(), "x-acs-action" => action, "x-acs-content-sha256" => ph, "x-acs-date" => date, "x-acs-signature-nonce" => nonce, "x-acs-version" => version };
    let auth = hmac_auth(
        (method, &uri, &query),
        &ch,
        ph,
        ("ACS3-HMAC-SHA256", "ACS3-HMAC-SHA256", ak, ","),
        (b"", sk.as_bytes(), &[]),
    );
    Ok(
        hmap! { "x-acs-action" => action, "x-acs-version" => version, "x-acs-date" => date, "x-acs-signature-nonce" => nonce, "x-acs-content-sha256" => ph, "Authorization" => auth },
    )
}
pub fn sign_aliyun_roa_v1_headers_at(
    target_url: &str,
    body: &[u8],
    ak: &str,
    sk: &str,
    now: DateTime<Utc>,
    nonce: &str,
) -> Result<BTreeMap<String, String>> {
    let p = Url::parse(target_url).map_err(|e| inv_cfg(format!("invalid ROA v1 URL: {e}")))?;
    let md5 = B64_STD.encode(Md5::digest(body));
    let date = now.format("%a, %d %b %Y %H:%M:%S GMT").to_string();
    let path = if p.path().is_empty() {
        "/green/image/scan"
    } else {
        p.path()
    };
    let uri = p
        .query()
        .filter(|q| !q.is_empty())
        .map_or_else(|| path.into(), |q| format!("{path}?{q}"));
    let sts = format!(
        "POST\napplication/json\n{md5}\napplication/json\n{date}\nx-acs-signature-method:HMAC-SHA1\nx-acs-signature-nonce:{nonce}\nx-acs-signature-version:1.0\nx-acs-version:2018-05-09\n{uri}"
    );
    let sig = hmac_sha1_b64(sk.as_bytes(), sts.as_bytes(), false);
    Ok(
        hmap! { "Accept" => "application/json", "Content-Type" => "application/json", "Content-MD5" => md5, "Date" => date, "x-acs-version" => "2018-05-09", "x-acs-signature-nonce" => nonce, "x-acs-signature-version" => "1.0", "x-acs-signature-method" => "HMAC-SHA1", "Authorization" => format!("acs {ak}:{sig}") },
    )
}

fn rsa_pub_der(spki: &[u8], pkcs1: &[u8], lbl: &str) -> Result<RsaPublicKey> {
    RsaPublicKey::from_public_key_der(spki)
        .or_else(|_| RsaPublicKey::from_pkcs1_der(pkcs1))
        .map_err(|e| DriverError::Crypto(format!("{lbl}: {e}")))
}
fn cert_rsa(c: &X509Certificate<'_>) -> Result<RsaPublicKey> {
    rsa_pub_der(
        c.public_key().raw,
        c.public_key().subject_public_key.data.as_ref(),
        "cert RSA",
    )
}
pub(crate) fn parse_rsa_priv(pem: &str) -> Result<RsaPrivateKey> {
    let t = pem.trim();
    RsaPrivateKey::from_pkcs8_pem(t)
        .or_else(|_| RsaPrivateKey::from_pkcs1_pem(t))
        .map_err(|e| DriverError::Crypto(format!("RSA priv: {e}")))
}
pub(crate) fn parse_rsa_pub(pem: &str) -> Result<RsaPublicKey> {
    let t = pem.trim();
    if let Ok(pk) =
        RsaPublicKey::from_public_key_pem(t).or_else(|_| RsaPublicKey::from_pkcs1_pem(t))
    {
        return Ok(pk);
    }
    let (_, p) =
        parse_x509_pem(t.as_bytes()).map_err(|e| DriverError::Crypto(format!("RSA pub: {e}")))?;
    let c = p
        .parse_x509()
        .map_err(|e| DriverError::Crypto(format!("RSA pub cert: {e}")))?;
    cert_rsa(&c)
}
pub(crate) struct ParsedCaCert {
    pub is_ca: bool,
    pub not_before: i64,
    pub not_after: i64,
    pub subject_der: Vec<u8>,
    pub pub_key: RsaPublicKey,
}
pub(crate) fn parse_x509_ca(pem: &str) -> Result<(Vec<u8>, String, ParsedCaCert)> {
    let (_, p) = parse_x509_pem(pem.trim().as_bytes())
        .map_err(|e| DriverError::Crypto(format!("PEM certificate: {e}")))?;
    let c = p
        .parse_x509()
        .map_err(|e| DriverError::Crypto(format!("X.509: {e}")))?;
    let serial = c.serial.to_string();
    let ca = ParsedCaCert {
        is_ca: c.is_ca(),
        not_before: c.validity().not_before.timestamp(),
        not_after: c.validity().not_after.timestamp(),
        subject_der: c.subject().as_raw().to_vec(),
        pub_key: cert_rsa(&c)?,
    };
    Ok((p.contents, serial, ca))
}
pub fn rsa_sha256_sign_b64(key: &RsaPrivateKey, msg: &[u8]) -> Result<String> {
    key.sign(Pkcs1v15Sign::new::<RsaSha256>(), &RsaSha256::digest(msg))
        .map(|s| B64_STD.encode(s))
        .map_err(|e| DriverError::Crypto(format!("RSA256 sign: {e}")))
}
pub(crate) fn rsa_verify_digest_b64(pk: &RsaPublicKey, digest: &[u8], sig_b64: &str) -> Result<()> {
    let sig = B64_STD
        .decode(sig_b64.trim().as_bytes())
        .map_err(|_| inv_sig("invalid b64 sig"))?;
    bail_sig!(!sig.is_empty(), "empty b64 sig");
    pk.verify(Pkcs1v15Sign::new::<RsaSha256>(), digest, &sig)
        .map_err(|_| inv_sig("RSA256 verify failed"))
}
fn verify_cert_sig_against_ca(
    ch: &X509Certificate<'_>,
    iss: &ParsedCaCert,
) -> std::result::Result<(), String> {
    if !(iss.is_ca && ch.issuer().as_raw() == iss.subject_der.as_slice()) {
        return Err("cert issuer mismatch".into());
    }
    let pk = &iss.pub_key;
    let (tbs, sig, alg) = (
        ch.tbs_certificate.as_ref(),
        ch.signature_value.data.as_ref(),
        &ch.signature_algorithm.algorithm,
    );
    macro_rules! ver {
        ($h:ty) => {
            pk.verify(
                Pkcs1v15Sign::new::<$h>(),
                &<$h as RsaDigest>::digest(tbs),
                sig,
            )
        };
    }
    let r = if *alg == oids::OID_PKCS1_SHA256WITHRSA {
        ver!(RsaSha256)
    } else if *alg == oids::OID_PKCS1_SHA384WITHRSA {
        ver!(RsaSha384)
    } else if *alg == oids::OID_PKCS1_SHA512WITHRSA {
        ver!(RsaSha512)
    } else if *alg == oids::OID_PKCS1_SHA1WITHRSA {
        // RFC 8017 §9.2 DER DigestInfo prefix for SHA-1 (OID 1.3.14.3.2.26)
        const SHA1_PREFIX: &[u8] = &[
            0x30, 0x21, 0x30, 0x09, 0x06, 0x05, 0x2b, 0x0e, 0x03, 0x02, 0x1a, 0x05, 0x00, 0x04,
            0x14,
        ];
        let scheme = Pkcs1v15Sign {
            hash_len: Some(20),
            prefix: SHA1_PREFIX.into(),
        };
        pk.verify(scheme, &Sha1::digest(tbs), sig)
    } else {
        return Err(format!("unsupported OID {alg}"));
    };
    r.map_err(|_| "X.509 chain verify failed".into())
}
pub(crate) fn verify_ca_der_link(
    child_der: &[u8],
    iss: &ParsedCaCert,
) -> std::result::Result<(), String> {
    let (_, ch) = X509Certificate::from_der(child_der).map_err(|e| format!("cert: {e}"))?;
    verify_cert_sig_against_ca(&ch, iss)
}
pub(crate) fn verify_leaf_pem_chain(
    leaf_pem: &str,
    mid: &ParsedCaCert,
    root_validity: Option<(i64, i64)>,
    mid_root_err: Option<&str>,
    now: DateTime<Utc>,
) -> Result<RsaPublicKey> {
    let (_, pem) = parse_x509_pem(leaf_pem.trim().as_bytes())
        .map_err(|e| inv_sig(format!("PEM certificate: {e}")))?;
    let leaf = pem
        .parse_x509()
        .map_err(|e| inv_sig(format!("cert: {e}")))?;
    let ts = now.timestamp();
    let in_win = |nb: i64, na: i64| ts >= nb && ts <= na;
    bail_sig!(
        in_win(
            leaf.validity().not_before.timestamp(),
            leaf.validity().not_after.timestamp(),
        ) && in_win(mid.not_before, mid.not_after),
        "cert expired or not yet valid"
    );
    verify_cert_sig_against_ca(&leaf, mid).map_err(inv_sig)?;
    if let Some((r_nb, r_na)) = root_validity {
        bail_sig!(in_win(r_nb, r_na), "cert expired or not yet valid");
        if let Some(msg) = mid_root_err {
            return Err(inv_sig(msg));
        }
    }
    cert_rsa(&leaf)
}

pub fn mask_driver_options(opts: &DriverOptions) -> DriverOptions {
    omi_net::schema::mask_options(opts, is_driver_secret_key)
}
pub fn merge_driver_secrets(ex: &DriverOptions, inc: &DriverOptions) -> DriverOptions {
    omi_net::schema::merge_secrets(ex, inc, is_driver_secret_key)
}
pub fn validate_required_fields(schema: &ProviderSchema, opts: &DriverOptions) -> Result<()> {
    for f in schema.fields.iter().filter(|f| f.required) {
        let miss = match opts.get(&f.name) {
            None | Some(Value::Null) => true,
            Some(Value::String(s)) => s.trim().is_empty(),
            Some(Value::Array(a)) => a.is_empty(),
            _ => false,
        };
        bail_cfg!(
            !miss,
            "{}: required field {:?} is missing",
            schema.provider,
            f.name
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::detect_image_mime_ext;

    #[test]
    fn detect_image_mime_ext_rejects_unknown_and_html() {
        assert_eq!(
            detect_image_mime_ext(b"<html><script>alert(1)</script></html>"),
            None
        );
        assert_eq!(
            detect_image_mime_ext(b"<svg xmlns='http://www.w3.org/2000/svg'/>"),
            None
        );
        assert_eq!(detect_image_mime_ext(b""), None);
        assert_eq!(detect_image_mime_ext(b"PK\x03\x04"), None);
        assert_eq!(
            detect_image_mime_ext(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 13]),
            Some(("image/png", "png"))
        );
    }
}
