use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock, RwLock};
use std::time::Duration;

use bytes::BytesMut;
use futures_util::TryStreamExt;
use omi_net::error::NetError;
pub use omi_net::schema::SECRET_MASK_SENTINEL;
pub use omi_net::ssrf::{is_loopback_ip, is_metadata_hostname, is_metadata_or_link_local_ip};
use quick_xml::Reader;
use quick_xml::events::Event;
use rand::TryRng;
use reqwest::header::{CONTENT_LENGTH, CONTENT_TYPE, ETAG, HeaderMap, HeaderName, HeaderValue};
use reqwest::{Body, Client, Method, StatusCode};
use serde_json::{Map, Value};
use tokio::io::{AsyncRead, AsyncReadExt};
use url::Url;

use crate::error::{StorageError, StorageResult};
use crate::schema::{build_driver, cached_schemas};
use crate::types::{ByteStream, CompletedPart, ListResult, ObjectInfo, StorageOptions};

pub const STORAGE_CONNECT_TIMEOUT: Duration = omi_net::http::DEFAULT_CONNECT_TIMEOUT;
pub const STORAGE_SECRET_FIELDS: [&str; 4] =
    ["secret_key", "password", "private_key", "passphrase"];
pub(crate) const DEFAULT_LIST_MAX_KEYS: usize = 1000;
pub(crate) const READ_CHUNK_SIZE: usize = 64 * 1024;
const DIR_CACHE_CAP: usize = 2048;

#[derive(Debug, Default, Clone)]
pub(crate) struct DirCache(Arc<RwLock<HashSet<String>>>);

impl DirCache {
    pub(crate) fn contains(&self, dir: &str) -> bool {
        self.0.read().is_ok_and(|g| g.contains(dir))
    }
    pub(crate) fn insert(&self, dir: &str) {
        if let Ok(mut g) = self.0.write() {
            if g.contains(dir) {
                return;
            }
            if g.len() >= DIR_CACHE_CAP {
                g.clear();
            }
            g.insert(dir.to_owned());
        }
    }
    pub(crate) fn insert_parents(&self, remote: &str, keep_slash: bool) {
        let dirs = parent_dirs(remote, keep_slash);
        if dirs.is_empty() {
            return;
        }
        if let Ok(mut g) = self.0.write() {
            if g.len() + dirs.len() > DIR_CACHE_CAP {
                g.clear();
            }
            for d in dirs {
                g.insert(d);
            }
        }
    }
    pub(crate) fn remove_parents(&self, remote: &str, keep_slash: bool) {
        let dirs = parent_dirs(remote, keep_slash);
        if dirs.is_empty() {
            return;
        }
        if let Ok(mut g) = self.0.write() {
            for d in &dirs {
                g.remove(d.as_str());
            }
        }
    }
}

#[inline]
pub(crate) fn remote_parent(remote: &str) -> Option<&str> {
    remote
        .rsplit_once('/')
        .map(|(p, _)| p)
        .filter(|p| !p.is_empty() && *p != "/")
}

#[inline]
pub(crate) fn tmp_remote_path(remote: &str) -> String {
    let sfx = unique_suffix();
    match remote.rsplit_once('/') {
        Some((p, n)) if !p.is_empty() => format!("{p}/.omi-tmp-{n}-{sfx}"),
        Some((_, n)) => format!("/.omi-tmp-{n}-{sfx}"),
        None => format!(".omi-tmp-{remote}-{sfx}"),
    }
}

#[inline]
pub(crate) fn ignore_not_found<T>(res: StorageResult<T>) -> StorageResult<()> {
    match res {
        Ok(_) | Err(StorageError::NotFound) => Ok(()),
        Err(e) => Err(e),
    }
}

pub type StorageLookupFn = omi_net::ssrf::LookupFn;

macro_rules! ensure {
    ($c:expr, $e:expr) => {
        if !($c) {
            return Err($e);
        }
    };
}
macro_rules! bail_cfg { ($c:expr, $($t:tt)+) => { if !($c) { return Err($crate::util::inv_cfg(format!($($t)+))); } }; }
macro_rules! bail_key { ($c:expr, $($t:tt)+) => { if !($c) { return Err($crate::error::StorageError::InvalidKey(format!($($t)+))); } }; }
macro_rules! mime_match { ($v:expr; $($($k:literal)|+ => $m:literal),+ $(,)?) => { match $v { $($($k => $m,)+)+ _ => "application/octet-stream" } }; }
pub(crate) use {bail_cfg, bail_key, ensure};

pub(crate) trait BackErr<T> {
    fn berr(self, prov: &str, ctx: &str) -> StorageResult<T>;
}
impl<T, E: std::fmt::Display> BackErr<T> for Result<T, E> {
    fn berr(self, prov: &str, ctx: &str) -> StorageResult<T> {
        self.map_err(|e| StorageError::backend(prov, format!("{ctx}: {e}")))
    }
}

#[inline]
pub(crate) fn or_str<'a>(s: &'a str, fb: &'a str) -> &'a str {
    if s.is_empty() { fb } else { s }
}
#[inline]
pub(crate) fn list_limit(n: usize) -> usize {
    if n == 0 { DEFAULT_LIST_MAX_KEYS } else { n }
}
#[inline]
pub fn is_storage_secret_field(field: &str) -> bool {
    STORAGE_SECRET_FIELDS.contains(&field)
}
pub(crate) fn inv_cfg(m: impl Into<String>) -> StorageError {
    StorageError::InvalidConfig(m.into())
}
pub(crate) fn obj_info(
    k: impl Into<String>,
    size: u64,
    ct: impl Into<String>,
    etag: impl Into<String>,
) -> ObjectInfo {
    ObjectInfo {
        key: k.into(),
        size,
        content_type: ct.into(),
        etag: etag.into(),
    }
}

#[inline]
fn check_path(s: &str, lbl: &str, is_prefix: bool) -> StorageResult<()> {
    let ctrl = s.bytes().any(|b| b < 0x20 || b == 0x7f);
    bail_key!(!ctrl, "{lbl} contains control byte");
    bail_key!(!s.contains('\\'), "{lbl} must not contain backslashes");
    let lead = s.starts_with('/') || s.trim().starts_with('/');
    bail_key!(!lead, "{lbl} must not start with '/'");
    for seg in s.split('/') {
        let ok = seg != "." && seg != ".." && (is_prefix || !seg.is_empty());
        bail_key!(ok, "invalid {lbl} segment {seg:?}");
    }
    Ok(())
}
#[inline]
pub(crate) fn validate_clean_key(key: &str) -> StorageResult<&str> {
    let t = key.trim();
    bail_key!(!t.is_empty(), "key must not be empty");
    if t.len() != key.len() {
        check_path(key, "key", true)?;
    }
    check_path(t, "key", false)?;
    Ok(t)
}
#[inline]
pub fn clean_key(key: &str) -> StorageResult<String> {
    validate_clean_key(key).map(str::to_owned)
}
#[inline]
pub fn validate_list_prefix(prefix: &str) -> StorageResult<()> {
    if prefix.is_empty() {
        Ok(())
    } else {
        check_path(prefix, "prefix", true)
    }
}
pub fn join_public_url(prefix: &str, key: &str) -> String {
    let p = prefix.trim().trim_end_matches('/');
    let k = key.trim().trim_start_matches('/');
    if p.is_empty() {
        format!("/{k}")
    } else {
        format!("{p}/{k}")
    }
}
pub fn norm_root_dir(raw: &str) -> String {
    let t = raw.trim().trim_end_matches('/');
    if t.is_empty() {
        "/".into()
    } else {
        t.to_owned()
    }
}
pub fn validate_root_dir(p: &str, raw: &str) -> StorageResult<String> {
    let bad_ctrl = raw.bytes().any(|b| b < 0x20 || b == 0x7f);
    bail_cfg!(!bad_ctrl, "storage/{p}: root_dir contains control bytes");
    bail_cfg!(
        !raw.contains('\\'),
        "storage/{p}: root_dir must not contain backslashes"
    );
    bail_cfg!(
        !raw.split('/').any(|s| s == ".."),
        "storage/{p}: root_dir must not contain '..' segments"
    );
    Ok(norm_root_dir(raw))
}
pub fn validate_bucket_name(p: &str, raw: &str) -> StorageResult<String> {
    let b = raw.trim();
    let ok = (1..=63).contains(&b.len())
        && b.bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'-'))
        && !b.contains("..");
    bail_cfg!(
        ok,
        "storage/{p}: bucket must match [a-zA-Z0-9._-]{{1,63}} without '..'"
    );
    Ok(b.to_owned())
}
pub fn validate_url_prefix(p: &str, raw: &str) -> StorageResult<String> {
    let s = raw.trim();
    if s.is_empty() {
        return Ok(String::new());
    }
    let bad = s
        .bytes()
        .any(|b| b < 0x20 || b == 0x7f || b.is_ascii_whitespace() || b == b'\\');
    bail_cfg!(
        !bad,
        "storage/{p}: url_prefix contains forbidden characters"
    );
    if p == crate::types::PROVIDER_LOCAL && s.starts_with('/') {
        bail_cfg!(
            !s.starts_with("//") && !s.split('/').any(|seg| seg == ".."),
            "storage/{p}: invalid relative url_prefix"
        );
        return Ok(s.to_owned());
    }
    let parsed =
        Url::parse(s).map_err(|e| inv_cfg(format!("storage/{p}: invalid url_prefix: {e}")))?;
    bail_cfg!(
        matches!(parsed.scheme(), "http" | "https") && parsed.host_str().is_some(),
        "storage/{p}: url_prefix must be a valid http(s) URL"
    );
    Ok(s.to_owned())
}
pub fn remote_path(root_dir: &str, key: &str) -> StorageResult<String> {
    let clean = validate_clean_key(key)?;
    let root = root_dir.trim().trim_end_matches('/');
    Ok(if root.is_empty() || root == "/" {
        format!("/{clean}")
    } else {
        format!("{root}/{clean}")
    })
}

#[inline]
pub fn mime_from_ext(name: &str) -> &'static str {
    let file = name.rsplit('/').next().unwrap_or(name);
    let ext = file.rsplit_once('.').map_or("", |(_, e)| e);
    if ext.is_empty() || ext.len() > 8 {
        return "application/octet-stream";
    }
    let mut b = [0u8; 8];
    for (d, &c) in b.iter_mut().zip(ext.as_bytes()) {
        *d = c.to_ascii_lowercase();
    }
    mime_match! { &b[..ext.len()];
        b"jpg" | b"jpeg" => "image/jpeg", b"png" => "image/png", b"gif" => "image/gif",
        b"webp" => "image/webp", b"avif" => "image/avif", b"svg" => "image/svg+xml",
        b"ico" => "image/x-icon", b"bmp" => "image/bmp", b"tif" | b"tiff" => "image/tiff",
        b"heic" => "image/heic", b"heif" => "image/heif", b"jxl" => "image/jxl",
        b"pdf" => "application/pdf", b"zip" => "application/zip", b"gz" | b"gzip" => "application/gzip",
        b"json" => "application/json", b"xml" => "application/xml", b"mp4" => "video/mp4",
        b"webm" => "video/webm", b"txt" => "text/plain; charset=utf-8",
        b"html" | b"htm" => "text/html; charset=utf-8", b"css" => "text/css; charset=utf-8",
        b"js" | b"mjs" => "text/javascript; charset=utf-8",
    }
}

pub fn file_etag(size: u64, mod_time_units: i128) -> String {
    format!("{size:x}-{mod_time_units:x}")
}
pub fn sort_parts(parts: &[CompletedPart]) -> Vec<CompletedPart> {
    let mut s = parts.to_vec();
    s.reverse();
    s.sort_by_key(|p| p.part_number);
    s.dedup_by_key(|p| p.part_number);
    s
}

pub fn mask_storage_options(opts: &Map<String, Value>) -> Map<String, Value> {
    omi_net::schema::mask_options(opts, is_storage_secret_field)
}
pub fn merge_storage_secrets(
    ex: &Map<String, Value>,
    inc: &Map<String, Value>,
) -> Map<String, Value> {
    omi_net::schema::merge_secrets(ex, inc, is_storage_secret_field)
}

pub fn decode_storage_options(raw: &Map<String, Value>) -> StorageResult<StorageOptions> {
    let mut norm = Map::with_capacity(raw.len());
    for (k, v) in raw {
        let nv = match (k.as_str(), v) {
            ("custom_params", Value::String(s)) => {
                let t = s.trim();
                let m: HashMap<String, String> = if t.is_empty() {
                    HashMap::new()
                } else {
                    serde_json::from_str(t).map_err(|e| inv_cfg(format!("custom_params: {e}")))?
                };
                Value::Object(
                    m.into_iter()
                        .map(|(pk, pv)| (pk, Value::String(pv)))
                        .collect(),
                )
            }
            ("custom_params", Value::Null) => Value::Object(Map::new()),
            ("port", Value::String(s)) => {
                let t = s.trim();
                let p: u16 = if t.is_empty() {
                    0
                } else {
                    t.parse().map_err(|e| inv_cfg(format!("port {t:?}: {e}")))?
                };
                Value::from(p)
            }
            ("port", Value::Number(n)) if n.as_i64().is_some() => {
                let rn = n.as_i64().unwrap_or(0);
                Value::from(
                    u16::try_from(rn).map_err(|_| inv_cfg(format!("port out of range: {rn}")))?,
                )
            }
            (_, Value::Null) => continue,
            _ => v.clone(),
        };
        norm.insert(k.clone(), nv);
    }
    serde_json::from_value(Value::Object(norm)).map_err(|e| inv_cfg(format!("decode options: {e}")))
}

pub fn validate_storage_options(provider: &str, raw: &Map<String, Value>) -> StorageResult<()> {
    let norm = provider.trim().to_ascii_lowercase();
    let schema = cached_schemas()
        .iter()
        .find(|s| s.provider == norm)
        .ok_or_else(|| StorageError::UnsupportedProvider(provider.into()))?;
    let opts = decode_storage_options(raw)?;
    for f in schema.fields.iter().filter(|f| f.required) {
        let miss = match raw.get(&f.name) {
            None | Some(Value::Null) => true,
            Some(Value::String(s)) => s.trim().is_empty(),
            Some(Value::Number(n)) => n.as_i64().is_some_and(|v| v <= 0),
            _ => false,
        };
        bail_cfg!(
            !miss,
            "storage/{norm}: required field '{}' is missing",
            f.name
        );
    }
    build_driver(&norm, opts).map(|_| ())
}

pub fn parse_storage_endpoint_url(
    p: &str,
    raw_ep: &str,
    implicit_https: bool,
) -> StorageResult<Url> {
    let t = raw_ep.trim();
    bail_cfg!(!t.is_empty(), "storage/{p}: endpoint is required");
    let res = if implicit_https && !t.contains("://") {
        Url::parse(&format!("https://{t}"))
    } else {
        Url::parse(t)
    };
    let parsed = res.map_err(|e| inv_cfg(format!("storage/{p}: parse endpoint: {e}")))?;
    validate_storage_endpoint_url(p, &parsed)?;
    Ok(parsed)
}
#[inline]
pub fn validate_storage_endpoint_url(p: &str, url: &Url) -> StorageResult<()> {
    omi_net::ssrf::validate_storage_endpoint_url(url)
        .map_err(|e| inv_cfg(format!("storage/{p}: {e}")))
}
#[inline]
pub fn validate_storage_redirect_url(p: &str, origin: &Url, target: &Url) -> StorageResult<()> {
    omi_net::ssrf::validate_storage_redirect_url(origin, target)
        .map_err(|e| inv_cfg(format!("storage/{p}: {e}")))
}

pub fn build_metadata_safe_http_client(
    p: &str,
    timeout: Duration,
    ep: &Url,
) -> StorageResult<Client> {
    build_metadata_safe_http_client_with_lookup(p, timeout, ep, None)
}
pub fn build_metadata_safe_http_client_with_lookup(
    p: &str,
    timeout: Duration,
    ep: &Url,
    lkp: Option<StorageLookupFn>,
) -> StorageResult<Client> {
    omi_net::http::build_storage_client(timeout, STORAGE_CONNECT_TIMEOUT, ep, false, lkp).map_err(
        |e| match e {
            NetError::InvalidConfig(m) | NetError::SsrfBlocked(m) => {
                inv_cfg(format!("storage/{p}: {m}"))
            }
            other => StorageError::backend(p, format!("build http client: {other}")),
        },
    )
}

pub fn parse_host_user_port(
    o: &StorageOptions,
    def: u16,
    p: &str,
) -> StorageResult<(String, String, u16)> {
    let (h, u) = (o.host.trim(), o.username.trim());
    bail_cfg!(
        !h.is_empty() && !u.is_empty(),
        "storage/{p}: host and username required"
    );
    bail_cfg!(
        !u.bytes().any(|b| b < 0x20 || b == 0x7f),
        "storage/{p}: username contains control bytes"
    );
    omi_net::ssrf::validate_storage_host_literal(h)
        .map_err(|e| inv_cfg(format!("storage/{p}: {e}")))?;
    Ok((h.into(), u.into(), if o.port == 0 { def } else { o.port }))
}
pub(crate) async fn resolve_storage_host(
    p: &str,
    host: &str,
    port: u16,
) -> StorageResult<std::net::SocketAddr> {
    let addrs = omi_net::ssrf::resolve_and_validate_storage_host(host, port, false)
        .await
        .map_err(|e| match e {
            NetError::InvalidConfig(m) | NetError::SsrfBlocked(m) => {
                inv_cfg(format!("storage/{p}: {m}"))
            }
            other => StorageError::backend(p, format!("resolve {host}:{port}: {other}")),
        })?;
    addrs
        .into_iter()
        .next()
        .ok_or_else(|| StorageError::backend(p, format!("no resolved address for {host}:{port}")))
}
pub fn percent_encode_path(path: &str) -> String {
    omi_net::sigv4::percent_encode(path, false)
}

#[inline]
pub(crate) fn encode_path_cow(path: &str) -> Cow<'_, str> {
    if path
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~' | b'/'))
    {
        Cow::Borrowed(path)
    } else {
        Cow::Owned(omi_net::sigv4::percent_encode(path, false))
    }
}

pub(crate) fn paginate_list(
    mut objs: Vec<ObjectInfo>,
    tok: Option<&str>,
    max: usize,
) -> ListResult {
    let limit = list_limit(max);
    if let Some(t) = tok {
        objs.retain(|o| o.key.as_str() > t);
    }
    objs.sort_by(|a, b| a.key.cmp(&b.key));
    let is_truncated = objs.len() > limit;
    if is_truncated {
        objs.truncate(limit);
    }
    let next_continuation_token = is_truncated
        .then(|| objs.last().map(|o| o.key.clone()))
        .flatten();
    ListResult {
        objects: objs,
        next_continuation_token,
        is_truncated,
    }
}
pub(crate) fn split_dir_prefix(prefix: &str) -> (&str, &str) {
    let t = prefix.trim_start_matches('/');
    t.rsplit_once('/').unwrap_or(("", t))
}
pub(crate) fn prepare_dir_list<'a>(
    root: &str,
    pref: &'a str,
    slash: bool,
) -> StorageResult<(&'a str, &'a str, String)> {
    validate_list_prefix(pref)?;
    let clean = pref.trim_start_matches('/');
    let (dir, _) = split_dir_prefix(clean);
    let base = if dir.is_empty() {
        root.to_owned()
    } else if root == "/" {
        format!("/{dir}")
    } else {
        format!("{root}/{dir}")
    };
    Ok((
        clean,
        dir,
        if slash && !base.ends_with('/') {
            format!("{base}/")
        } else {
            base
        },
    ))
}
pub(crate) fn parent_dirs(remote: &str, keep_slash: bool) -> Vec<String> {
    let Some((dir, _)) = remote
        .rsplit_once('/')
        .filter(|(p, _)| !p.is_empty() && *p != "/")
    else {
        return Vec::new();
    };
    let mut cur = if keep_slash && dir.starts_with('/') {
        "/".into()
    } else {
        String::new()
    };
    let mut out = Vec::new();
    for seg in dir.trim_matches('/').split('/').filter(|s| !s.is_empty()) {
        if (!cur.is_empty() && !cur.ends_with('/')) || (!keep_slash && cur.is_empty()) {
            cur.push('/');
        }
        cur.push_str(seg);
        out.push(cur.clone());
    }
    out
}

pub(crate) fn hdr_str<'a>(h: &'a HeaderMap, k: &str) -> Option<&'a str> {
    h.get(k).and_then(|v| v.to_str().ok())
}
pub(crate) fn hdr_info(
    k: &str,
    ext: &str,
    h: &HeaderMap,
    sz: Option<u64>,
    etag: Option<&str>,
) -> ObjectInfo {
    let size = sz.unwrap_or_else(|| {
        hdr_str(h, CONTENT_LENGTH.as_str())
            .and_then(|s| s.parse().ok())
            .unwrap_or(0)
    });
    let ct = hdr_str(h, CONTENT_TYPE.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| mime_from_ext(ext));
    let et = etag
        .or_else(|| hdr_str(h, ETAG.as_str()))
        .unwrap_or("")
        .trim_matches('"');
    obj_info(k, size, ct, et)
}
pub(crate) fn resp_stream(
    p: &str,
    k: &str,
    ext: &str,
    r: reqwest::Response,
    sz: Option<u64>,
) -> (ByteStream, ObjectInfo) {
    let info = hdr_info(k, ext, r.headers(), sz, None);
    let prov = p.to_owned();
    let s = r
        .bytes_stream()
        .map_err(move |e| StorageError::backend(&prov, format!("stream read: {e}")));
    (Box::pin(s), info)
}
pub(crate) fn stream_async_read<R: AsyncRead + Unpin + Send + 'static>(reader: R) -> ByteStream {
    let init = (reader, BytesMut::with_capacity(READ_CHUNK_SIZE));
    Box::pin(futures_util::stream::try_unfold(
        init,
        |(mut r, mut buf)| async move {
            if buf.capacity() < READ_CHUNK_SIZE {
                buf.reserve(READ_CHUNK_SIZE);
            }
            let n = r.read_buf(&mut buf).await.map_err(StorageError::Io)?;
            Ok((n > 0).then(|| (buf.split().freeze(), (r, buf))))
        },
    ))
}
#[expect(clippy::too_many_arguments)]
pub(crate) fn send_http<'a, 'h>(
    c: &Client,
    m: Method,
    url: &str,
    hdrs: impl IntoIterator<Item = (&'h str, &'h str)>,
    body: Option<Body>,
    len: Option<u64>,
    p: &'a str,
    ctx: impl FnOnce() -> String + Send + 'a,
) -> impl std::future::Future<Output = StorageResult<reqwest::Response>> + Send + 'a {
    let built = (|| -> StorageResult<reqwest::RequestBuilder> {
        let iter = hdrs.into_iter();
        let mut map = HeaderMap::with_capacity(iter.size_hint().0);
        for (k, v) in iter {
            let n = HeaderName::from_bytes(k.as_bytes())
                .map_err(|e| inv_cfg(format!("header {k:?}: {e}")))?;
            let val =
                HeaderValue::from_str(v).map_err(|e| inv_cfg(format!("header {k:?}: {e}")))?;
            map.insert(n, val);
        }
        let mut req = c.request(m, url).headers(map);
        if let Some(n) = len {
            req = req.header(CONTENT_LENGTH, n);
        }
        if let Some(b) = body {
            req = req.body(b);
        }
        Ok(req)
    })();
    async move {
        built?
            .send()
            .await
            .map_err(|e| StorageError::backend(p, format!("{}: {e}", ctx())))
    }
}
pub(crate) async fn check_resp(
    p: &str,
    ctx: (&str, &str),
    r: reqwest::Response,
    ok_st: Option<StatusCode>,
    lim: usize,
) -> StorageResult<reqwest::Response> {
    let s = r.status();
    if s.is_success() || ok_st == Some(s) {
        return Ok(r);
    }
    ensure!(s != StatusCode::NOT_FOUND, StorageError::NotFound);
    let body = if lim > 0 {
        let raw = omi_net::http::read_capped_bytes(r, lim)
            .await
            .unwrap_or_default();
        String::from_utf8_lossy(&raw).trim().to_owned()
    } else {
        String::new()
    };
    let sep = if body.is_empty() { "" } else { ": " };
    let msg = format!("{} {}: HTTP {}{sep}{body}", ctx.0, ctx.1, s.as_u16());
    if matches!(s, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN) {
        Err(StorageError::Auth(format!("{p} {msg}")))
    } else {
        Err(StorageError::backend(p, msg))
    }
}

pub(crate) enum XmlEv<'a> {
    Start(&'a str),
    Text(&'a str),
    End(&'a str),
}
pub(crate) fn walk_xml(
    p: &str,
    op: &str,
    xml: &[u8],
    mut f: impl FnMut(XmlEv<'_>) -> bool,
) -> StorageResult<()> {
    fn lname(s: &str) -> &str {
        s.rsplit_once(':').map_or(s, |(_, l)| l)
    }
    let src = String::from_utf8_lossy(xml);
    let (mut rd, mut text_buf) = (Reader::from_str(&src), String::new());
    let flush_text = |text_buf: &mut String, f: &mut dyn FnMut(XmlEv<'_>) -> bool| -> bool {
        if text_buf.is_empty() {
            return true;
        }
        let trimmed = text_buf.trim();
        let cont = trimmed.is_empty() || f(XmlEv::Text(trimmed));
        text_buf.clear();
        cont
    };
    loop {
        let cont = match rd.read_event() {
            Ok(Event::Start(e)) => {
                flush_text(&mut text_buf, &mut f) && f(XmlEv::Start(lname(e.name().as_ref())))
            }
            Ok(Event::Empty(e)) => {
                let name = e.name();
                let l = lname(name.as_ref());
                flush_text(&mut text_buf, &mut f) && f(XmlEv::Start(l)) && f(XmlEv::End(l))
            }
            Ok(Event::Text(e)) => {
                text_buf.push_str(&e.xml10_content());
                true
            }
            Ok(Event::CData(e)) => {
                text_buf.push_str(&e.xml10_content());
                true
            }
            Ok(Event::GeneralRef(e)) => {
                if let Some(ch) = e.resolve_char_ref().berr(p, "xml char ref")? {
                    text_buf.push(ch);
                } else if let Some(s) = quick_xml::escape::resolve_xml_entity(e.as_ref()) {
                    text_buf.push_str(s);
                } else {
                    text_buf.push('&');
                    text_buf.push_str(e.as_ref());
                    text_buf.push(';');
                }
                true
            }
            Ok(Event::End(e)) => {
                flush_text(&mut text_buf, &mut f) && f(XmlEv::End(lname(e.name().as_ref())))
            }
            Ok(Event::Eof) => {
                flush_text(&mut text_buf, &mut f);
                break;
            }
            Err(e) => return Err(StorageError::backend(p, format!("parse {op} xml: {e}"))),
            _ => true,
        };
        if !cont {
            break;
        }
    }
    Ok(())
}
pub(crate) fn xml_tags(
    p: &str,
    op: &str,
    xml: &[u8],
    root: Option<&str>,
    names: &[&str],
) -> StorageResult<Vec<Option<String>>> {
    let (mut active, mut tag, mut out) = (root.is_none(), None::<usize>, vec![None; names.len()]);
    walk_xml(p, op, xml, |ev| {
        match ev {
            XmlEv::Start(l) if root == Some(l) => active = true,
            XmlEv::Start(l) if active => tag = names.iter().position(|&n| n == l),
            XmlEv::Text(t) if active => {
                if let Some(i) = tag {
                    out[i] = Some(t.to_owned());
                }
            }
            XmlEv::End(l) if root == Some(l) => return false,
            XmlEv::End(_) => tag = None,
            _ => {}
        }
        true
    })?;
    Ok(out)
}

#[inline]
pub(crate) fn unique_suffix() -> String {
    static SEED: OnceLock<u64> = OnceLock::new();
    static SEQ: AtomicU64 = AtomicU64::new(1);
    let seed = *SEED.get_or_init(|| {
        let mut b = [0u8; 8];
        rand::rngs::SysRng
            .try_fill_bytes(&mut b)
            .expect("OS RNG unavailable");
        u64::from_ne_bytes(b)
    });
    format!(
        "{:016x}",
        seed ^ SEQ
            .fetch_add(1, Ordering::Relaxed)
            .wrapping_mul(0x9e37_79b9_7f4a_7c15)
    )
}
