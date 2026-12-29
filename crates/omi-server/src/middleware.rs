use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::extract::{ConnectInfo, Request, State};
use axum::http::header::AsHeaderName;
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, header};
use axum::middleware::Next;
use axum::response::Response;
use bytes::BytesMut;
use chrono::{DateTime, Utc};
use omi_core::crypto;
pub(crate) use omi_core::db::fnv1a_64;
use omi_core::model::{ApiErrorEnvelope, ROLE_ADMIN};
use omi_core::net_util::{IpNet, ShardedTokenBucket, normalize_rate_limit_ip, strip_host_port};
use omi_svc_admin::health::render_prometheus_metrics_with_runtime;
use omi_svc_admin::observe_http_request;
use omi_svc_media::TokenService;
use subtle::ConstantTimeEq;
use tracing::{Instrument, error, info, info_span};

use crate::access_log::access_log_dropped_total;
use crate::state::{AppServices, AppState};

pub const SESSION_COOKIE_NAME: &str = "omi_session";
pub const CSRF_COOKIE_NAME: &str = "omi_csrf";
pub const CSRF_HEADER_NAME: &str = "x-csrf-token";
pub const IMPERSONATE_COOKIE_NAME: &str = "omi_impersonate";

pub(crate) static HDR_REQUEST_ID: HeaderName = HeaderName::from_static("x-request-id");
pub(crate) static HDR_TRACE_PARENT: HeaderName = HeaderName::from_static("traceparent");
pub(crate) static HDR_CSRF_TOKEN: HeaderName = HeaderName::from_static(CSRF_HEADER_NAME);
pub(crate) static HDR_XFF: HeaderName = HeaderName::from_static("x-forwarded-for");
pub(crate) static HDR_X_REAL_IP: HeaderName = HeaderName::from_static("x-real-ip");
pub(crate) static HDR_X_FWD_PROTO: HeaderName = HeaderName::from_static("x-forwarded-proto");
pub(crate) static HDR_INSTALL_TOKEN: HeaderName = HeaderName::from_static("x-install-token");
pub(crate) static HDR_UNLOCK_TOKEN: HeaderName = HeaderName::from_static("x-unlock-token");
pub(crate) static HDR_IMPERSONATE_TOKEN: HeaderName =
    HeaderName::from_static("x-impersonate-token");
pub(crate) static HDR_IDEMPOTENCY_KEY: HeaderName = HeaderName::from_static("idempotency-key");
pub(crate) static HDR_IDEMPOTENT_REPLAYED: HeaderName =
    HeaderName::from_static("idempotent-replayed");

#[derive(Debug, Clone)]
pub enum AuthKind {
    Cookie {
        session_id: String,
        session_exp: Option<DateTime<Utc>>,
    },
    Pat {
        abilities: Vec<String>,
    },
}

impl Default for AuthKind {
    fn default() -> Self {
        Self::Pat {
            abilities: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct Principal {
    pub user_id: String,
    pub username: String,
    pub role: String,
    pub impersonated_by: Option<String>,
    auth_kind: AuthKind,
}

impl Principal {
    #[inline]
    pub fn auth_kind(&self) -> &AuthKind {
        &self.auth_kind
    }

    #[inline]
    pub fn is_cookie(&self) -> bool {
        matches!(self.auth_kind, AuthKind::Cookie { .. })
    }

    #[inline]
    pub fn is_pat(&self) -> bool {
        matches!(self.auth_kind, AuthKind::Pat { .. })
    }

    #[inline]
    pub fn is_impersonating(&self) -> bool {
        self.impersonated_by.is_some()
    }

    #[inline]
    pub fn is_admin(&self) -> bool {
        self.role == ROLE_ADMIN && self.is_cookie() && !self.is_impersonating()
    }

    #[inline]
    pub fn session_cookie(&self) -> Option<(&str, Option<DateTime<Utc>>)> {
        match &self.auth_kind {
            AuthKind::Cookie {
                session_id,
                session_exp,
            } => Some((session_id, *session_exp)),
            AuthKind::Pat { .. } => None,
        }
    }

    #[inline]
    pub fn has_ability(&self, ab: &str) -> bool {
        if ab.trim().is_empty() {
            return false;
        }
        match &self.auth_kind {
            AuthKind::Cookie { .. } => true,
            AuthKind::Pat { abilities } => TokenService::has_ability(abilities, ab),
        }
    }
}

/// Zero-alloc on socket requests: `ip` and `raw_remote` format lazily only when needed.
#[derive(Debug, Clone, Default)]
pub struct ClientIpInfo {
    pub ip: Cow<'static, str>,
    pub ip_addr: Option<IpAddr>,
    pub trusted_proxy: bool,
    remote_sock: Option<SocketAddr>,
    raw_remote: Option<Box<str>>,
}

impl ClientIpInfo {
    #[inline]
    pub fn ip_string(&self) -> String {
        if !self.ip.is_empty() {
            self.ip.to_string()
        } else {
            self.ip_addr.map(|a| a.to_string()).unwrap_or_default()
        }
    }

    #[inline]
    pub fn raw_remote_string(&self) -> String {
        self.raw_remote
            .as_deref()
            .map(str::to_string)
            .or_else(|| self.remote_sock.map(|x| x.to_string()))
            .unwrap_or_else(|| "127.0.0.1".into())
    }

    #[inline]
    pub fn is_loopback_peer(&self) -> bool {
        if self.trusted_proxy {
            self.ip_addr.is_some_and(|a| a.is_loopback())
        } else {
            self.remote_sock.is_some_and(|s| s.ip().is_loopback())
        }
    }
}

#[inline]
pub fn header_str<K: AsHeaderName>(h: &HeaderMap, name: K) -> Option<&str> {
    h.get(name)?
        .to_str()
        .ok()
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

#[inline]
pub fn get_cookie_str<'a>(h: &'a HeaderMap, name: &str) -> Option<&'a str> {
    h.get_all(header::COOKIE).iter().find_map(|v| {
        v.to_str().ok()?.split(';').find_map(|p| {
            let (k, val) = p.trim().split_once('=')?;
            (k.trim() == name && !val.trim().is_empty()).then_some(val.trim())
        })
    })
}

#[inline]
pub fn extract_bearer_str(h: &HeaderMap) -> (&str, bool, bool) {
    match header_str(h, &header::AUTHORIZATION) {
        None => ("", false, false),
        Some(a) if a.len() <= 7 || !a[..7].eq_ignore_ascii_case("bearer ") => ("", true, false),
        Some(a) => (a[7..].trim(), true, true),
    }
}

#[inline]
fn is_secure_flag(
    h: &HeaderMap,
    ip: Option<&ClientIpInfo>,
    site_https: bool,
    cookie_secure_override: Option<bool>,
) -> bool {
    cookie_secure_override.unwrap_or_else(|| {
        site_https
            || (ip.is_some_and(|c| c.trusted_proxy)
                && header_str(h, &HDR_X_FWD_PROTO).is_some_and(|p| p.eq_ignore_ascii_case("https")))
    })
}

#[inline]
pub fn is_secure_request_with_override(
    h: &HeaderMap,
    ip: Option<&ClientIpInfo>,
    site_url: &str,
    cookie_secure_override: Option<bool>,
) -> bool {
    let t = site_url.trim();
    is_secure_flag(
        h,
        ip,
        t.len() >= 8 && t[..8].eq_ignore_ascii_case("https://"),
        cookie_secure_override,
    )
}

#[inline]
pub fn is_secure_request(h: &HeaderMap, ip: Option<&ClientIpInfo>, site_url: &str) -> bool {
    is_secure_request_with_override(
        h,
        ip,
        site_url,
        omi_core::config::env_opt_bool("OMI_COOKIE_SECURE"),
    )
}

#[inline]
pub(crate) fn if_none_match_matches(h: &HeaderMap, q_etag: &[u8]) -> bool {
    h.get(&header::IF_NONE_MATCH)
        .map(HeaderValue::as_bytes)
        .is_some_and(|raw| {
            raw == q_etag
                || raw.split(|&b| b == b',').any(|p| {
                    let p = p.trim_ascii();
                    p == b"*" || p == q_etag || p.strip_prefix(b"W/") == Some(q_etag)
                })
        })
}

#[inline]
fn ct_resp(st: StatusCode, ct: &'static str, body: Body) -> Response {
    let mut r = Response::new(body);
    *r.status_mut() = st;
    r.headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static(ct));
    r
}

#[inline]
pub fn json_error_response(st: StatusCode, code: &str, msg: &str) -> Response {
    ct_resp(
        st,
        "application/json; charset=utf-8",
        Body::from(
            serde_json::to_vec(&ApiErrorEnvelope::new(code, msg)).unwrap_or_else(|_| {
                b"{\"status\":\"error\",\"code\":\"INTERNAL_ERROR\",\"message\":\"internal error\"}"
                    .to_vec()
            }),
        ),
    )
}

#[inline]
pub(crate) fn static_mime_header(ct: &str) -> Option<HeaderValue> {
    let static_val = match ct {
        "text/html" | "text/html; charset=utf-8" => "text/html; charset=utf-8",
        "application/javascript" => "text/javascript",
        _ => match [
            "image/jpeg",
            "image/png",
            "image/webp",
            "image/avif",
            "image/gif",
            "image/svg+xml",
            "text/css",
            "text/javascript",
            "application/json",
            "font/woff2",
            "application/octet-stream",
        ]
        .into_iter()
        .find(|&m| m == ct)
        {
            Some(m) => m,
            None => return HeaderValue::from_str(ct).ok(),
        },
    };
    Some(HeaderValue::from_static(static_val))
}

#[inline]
fn write_hex(dst: &mut [u8], v: u64) {
    const H: &[u8; 16] = b"0123456789abcdef";
    for (i, b) in v.to_be_bytes().into_iter().enumerate() {
        dst[i * 2] = H[(b >> 4) as usize];
        dst[i * 2 + 1] = H[(b & 0x0f) as usize];
    }
}

#[inline]
fn next_u64() -> u64 {
    TRACE_PRNG.with(|c| {
        let s = c.get().wrapping_add(0x9E37_79B9_7F4A_7C15);
        c.set(s);
        let z = (s ^ (s >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        let z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        (z ^ (z >> 31)).max(1)
    })
}

#[inline]
fn slab_hdr(bytes: &[u8]) -> HeaderValue {
    HeaderValue::from_maybe_shared(TRACE_SLAB.with(|cell| {
        let mut s = cell.borrow_mut();
        if s.capacity() < bytes.len() {
            *s = BytesMut::with_capacity(4096);
        }
        s.extend_from_slice(bytes);
        s.split_to(bytes.len()).freeze()
    }))
    .unwrap_or_else(|_| HeaderValue::from_static("0"))
}

#[derive(Debug, Clone, Default)]
pub struct TrustedProxies {
    nets: Arc<[IpNet]>,
}

impl TrustedProxies {
    pub fn parse(entries: &[String]) -> Self {
        Self {
            nets: entries
                .iter()
                .filter_map(|r| IpNet::parse(r).ok())
                .collect(),
        }
    }

    #[inline]
    pub fn is_trusted(&self, ip: IpAddr) -> bool {
        !self.nets.is_empty() && self.nets.iter().any(|n| n.contains(ip))
    }

    fn forwarded(&self, h: &HeaderMap) -> Option<IpAddr> {
        if let Some(xff) = header_str(h, &HDR_XFF) {
            let mut out = None;
            for part in xff.split(',').rev() {
                if let Ok(ip) = part.trim().parse::<IpAddr>() {
                    out = Some(ip);
                    if !self.is_trusted(ip) {
                        break;
                    }
                }
            }
            return out;
        }
        header_str(h, &HDR_X_REAL_IP).and_then(|x| x.parse().ok())
    }

    pub fn resolve(&self, remote_addr: &str, h: &HeaderMap) -> ClientIpInfo {
        let host = strip_host_port(remote_addr);
        let rip = host.parse::<IpAddr>().ok();
        let trusted = rip.is_some_and(|ip| self.is_trusted(ip));
        let fwd = trusted.then(|| self.forwarded(h)).flatten();
        let ip_addr = fwd.or(rip);
        ClientIpInfo {
            ip: Cow::Owned(ip_addr.map_or_else(|| host.to_string(), |a| a.to_string())),
            ip_addr,
            trusted_proxy: trusted,
            remote_sock: None,
            raw_remote: Some(remote_addr.into()),
        }
    }

    #[inline]
    pub fn resolve_socket_addr(&self, remote: Option<SocketAddr>, h: &HeaderMap) -> ClientIpInfo {
        let rip = remote.map_or(IpAddr::V4(Ipv4Addr::LOCALHOST), |a| a.ip());
        let trusted = self.is_trusted(rip);
        let fwd = trusted.then(|| self.forwarded(h)).flatten();
        ClientIpInfo {
            ip: Cow::Borrowed(""),
            ip_addr: fwd.or(Some(rip)),
            trusted_proxy: trusted,
            remote_sock: remote,
            raw_remote: None,
        }
    }
}

pub fn append_cookie(
    h: &mut HeaderMap,
    name: &str,
    value: &str,
    max_age: i64,
    http_only: bool,
    secure: bool,
) {
    let exp = if max_age < 0 {
        "; Max-Age=0; Expires=Thu, 01 Jan 1970 00:00:00 GMT".into()
    } else if max_age > 0 {
        format!("; Max-Age={max_age}")
    } else {
        String::new()
    };
    let ho = if http_only { "; HttpOnly" } else { "" };
    let sc = if secure { "; Secure" } else { "" };
    if let Ok(v) = HeaderValue::from_str(&format!(
        "{name}={value}; Path=/; SameSite=Lax{exp}{ho}{sc}"
    )) {
        h.append(header::SET_COOKIE, v);
    }
}

thread_local! {
    static TRACE_PRNG: Cell<u64> = Cell::new(
        crypto::random_hex(8)
            .ok()
            .and_then(|h| u64::from_str_radix(&h, 16).ok())
            .filter(|&v| v != 0)
            .unwrap_or(0x9E37_79B9_7F4A_7C15)
    );
    static TRACE_SLAB: RefCell<BytesMut> = RefCell::new(BytesMut::with_capacity(4096));
}

#[inline]
fn prepare_trace_headers(h: &HeaderMap) -> (HeaderValue, HeaderValue) {
    let req_hdr = match h.get(&HDR_REQUEST_ID).and_then(|v| {
        let b = v.as_bytes().trim_ascii();
        (!b.is_empty() && b.len() <= 128 && b.iter().all(|&c| (0x21..=0x7e).contains(&c)))
            .then_some((v, b.len() == v.as_bytes().len(), b))
    }) {
        Some((v, true, _)) => v.clone(),
        Some((_, false, b)) => slab_hdr(b),
        None => {
            let mut raw = [0u8; 32];
            let mut buf = [b'-'; 36];
            write_hex(&mut raw[..16], (next_u64() & !0xf000) | 0x4000);
            write_hex(&mut raw[16..], (next_u64() & !(3 << 62)) | (2 << 62));
            buf[0..8].copy_from_slice(&raw[0..8]);
            buf[9..13].copy_from_slice(&raw[8..12]);
            buf[14..18].copy_from_slice(&raw[12..16]);
            buf[19..23].copy_from_slice(&raw[16..20]);
            buf[24..36].copy_from_slice(&raw[20..32]);
            slab_hdr(&buf)
        }
    };
    let mut tp = [0u8; 55];
    let ok = |bs: &[u8], nz: bool| {
        bs.iter().all(u8::is_ascii_hexdigit) && (!nz || bs.iter().any(|&b| b != b'0'))
    };
    let raw = h
        .get(&HDR_TRACE_PARENT)
        .map(|v| v.as_bytes().trim_ascii())
        .unwrap_or(&[]);
    if raw.len() == 55
        && &raw[..3] == b"00-"
        && raw[35] == b'-'
        && raw[52] == b'-'
        && ok(&raw[3..35], true)
        && ok(&raw[36..52], true)
        && ok(&raw[53..55], false)
    {
        for (d, &s) in tp.iter_mut().zip(raw) {
            *d = s.to_ascii_lowercase();
        }
    } else {
        tp[0..3].copy_from_slice(b"00-");
        write_hex(&mut tp[3..19], next_u64());
        write_hex(&mut tp[19..35], next_u64());
        tp[35] = b'-';
        write_hex(&mut tp[36..52], next_u64());
        tp[52..55].copy_from_slice(b"-01");
    }
    (req_hdr, slab_hdr(&tp))
}

pub(crate) fn host_matches_origin(req_host: &str, origin_url: &str) -> bool {
    let Some((_, oh, op)) = omi_core::config::parse_http_origin(origin_url) else {
        return false;
    };
    let raw = req_host.trim();
    if raw.is_empty() {
        return false;
    }
    let (rh, rp) = if let Some((h, rest)) = raw.strip_prefix('[').and_then(|r| r.split_once(']')) {
        (
            h.trim_end_matches('.'),
            rest.strip_prefix(':').and_then(|p| p.parse::<u16>().ok()),
        )
    } else if let Some((h, p)) = raw.rsplit_once(':')
        && !h.contains(':')
        && let Ok(port) = p.parse::<u16>()
    {
        (h.trim_end_matches('.'), Some(port))
    } else {
        (raw.trim_end_matches('.'), None)
    };
    if !rh.eq_ignore_ascii_case(&oh) {
        return false;
    }
    match rp {
        Some(port) => port == op,
        None => op == 80 || op == 443,
    }
}

/// Single fused edge middleware (`real_ip` + `request_trace` + `ip_ban` + `host_guard` + `csrf_cookie` + `security_headers` + `metrics/log`).
pub async fn edge_middleware(
    State((state, proxies)): State<(Arc<AppState>, TrustedProxies)>,
    mut req: Request,
    next: Next,
) -> Response {
    let remote = req
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|ci| ci.0);
    let ip_info = proxies.resolve_socket_addr(remote, req.headers());
    let (client_ip, path) = (ip_info.ip_addr, req.uri().path());
    let is_gh = matches!(*req.method(), Method::GET | Method::HEAD);
    let is_metrics = path == "/metrics";
    let is_deliv = path.starts_with("/i/");
    let is_media_route = is_deliv || path.starts_with("/themes/");
    let is_static = path.starts_with("/assets/")
        || path.starts_with("/themes/")
        || path == "/api/v1/visuals/qr.png";
    let is_probe = matches!(path, "/healthz" | "/readyz" | "/livez" | "/metrics");
    let fast_read = is_gh && (is_deliv || is_static || is_probe);
    let (host_blocked, is_media_host) = if state.media_enforce_host() {
        let (_, media_origin) = state.host_origins();
        let req_host = header_str(req.headers(), &header::HOST).unwrap_or("");
        if let Some(ref mo) = media_origin {
            let on_media = host_matches_origin(req_host, mo);
            let blocked = (on_media && !is_media_route) || (!on_media && is_media_route);
            (blocked, on_media)
        } else {
            (false, false)
        }
    } else {
        (false, false)
    };
    let should_csrf = is_gh
        && !is_deliv
        && !is_static
        && !is_probe
        && !is_media_host
        && !host_blocked
        && get_cookie_str(req.headers(), CSRF_COOKIE_NAME).is_none();
    let csrf_secure = should_csrf
        && is_secure_flag(
            req.headers(),
            Some(&ip_info),
            state.site_url_is_https(),
            state.cookie_secure(),
        );
    let (req_hdr, tp_hdr) = prepare_trace_headers(req.headers());
    let log_on = tracing::enabled!(target: "omi_http", tracing::Level::INFO);
    let log_meta = log_on.then(|| {
        let rid = req_hdr.to_str().unwrap_or("");
        let tp = tp_hdr.to_str().unwrap_or("");
        (
            path.to_string(),
            req.method().clone(),
            ip_info.ip_string(),
            rid.to_string(),
            tp.get(3..35).unwrap_or("").to_string(),
        )
    });
    req.extensions_mut().insert(ip_info);

    let start = Instant::now();
    let svc_owned;
    let svc_ref = match state.services_ref() {
        Some(s) => Some(s),
        None => {
            svc_owned = state.services();
            svc_owned.as_deref()
        }
    };
    let mut resp = if host_blocked {
        let mut r = Response::new(Body::empty());
        *r.status_mut() = StatusCode::NOT_FOUND;
        r
    } else if let (Some(svc), Some(addr)) = (svc_ref, client_ip)
        && svc.security.is_ip_filter_enabled()
        && let dec = svc.security.check_ip_allowed_addr(addr).await
        && !dec.allowed
    {
        json_error_response(StatusCode::FORBIDDEN, &dec.code, &dec.message)
    } else if fast_read && !log_on {
        next.run(req).await
    } else {
        let run = async {
            if fast_read {
                next.run(req).await
            } else {
                let md = omi_core::worker::TraceMetadata {
                    request_id: req_hdr.to_str().unwrap_or("").into(),
                    traceparent: tp_hdr.to_str().unwrap_or("").into(),
                };
                omi_core::worker::with_current_trace(md, next.run(req)).await
            }
        };
        if let Some((ref p, ref m, _, ref rid, ref tid)) = log_meta {
            run.instrument(info_span!(
                target: "omi_http",
                "http.request",
                request_id = %rid,
                trace_id = %tid,
                method = %m,
                path = %p
            ))
            .await
        } else {
            run.await
        }
    };

    let h = resp.headers_mut();
    h.insert(HDR_REQUEST_ID.clone(), req_hdr);
    h.insert(HDR_TRACE_PARENT.clone(), tp_hdr);
    for (k, v) in [
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        (header::X_FRAME_OPTIONS, "SAMEORIGIN"),
        (header::REFERRER_POLICY, "strict-origin-when-cross-origin"),
    ] {
        h.entry(k).or_insert_with(|| HeaderValue::from_static(v));
    }
    if is_media_host || is_media_route {
        h.remove(header::SET_COOKIE);
    } else if should_csrf && let Ok(tok) = crypto::random_hex(16) {
        append_cookie(h, CSRF_COOKIE_NAME, &tok, 0, false, csrf_secure);
    }
    let dur = start.elapsed();
    let status = resp.status().as_u16();
    if !is_metrics {
        observe_http_request(status, dur);
    }
    if let Some((p, m, ip, rid, tid)) = log_meta {
        info!(
            target: "omi_http",
            method = %m,
            path = %p,
            status,
            duration_ms = dur.as_millis() as u64,
            ip = %ip,
            request_id = %rid,
            trace_id = %tid,
            "http request"
        );
    }
    resp
}

pub async fn install_guard_middleware(
    State(state): State<Arc<AppState>>,
    req: Request,
    next: Next,
) -> Response {
    if state.check_installed_in_db().await {
        return json_error_response(StatusCode::NOT_FOUND, "NOT_FOUND", "not found");
    }
    next.run(req).await
}

#[inline]
fn is_valid_idempotency_key(s: &str) -> bool {
    !s.is_empty() && s.len() <= 192 && s.bytes().all(|b| (0x21..=0x7E).contains(&b))
}

pub async fn require_idempotency_key_middleware(req: Request, next: Next) -> Response {
    let Some(k) = header_str(req.headers(), &HDR_IDEMPOTENCY_KEY) else {
        return json_error_response(
            StatusCode::BAD_REQUEST,
            "IDEMPOTENCY_KEY_REQUIRED",
            "Idempotency-Key header is required",
        );
    };
    if !is_valid_idempotency_key(k) {
        return json_error_response(
            StatusCode::UNPROCESSABLE_ENTITY,
            "INVALID_IDEMPOTENCY_KEY",
            "Idempotency-Key must be 1..=192 printable ASCII characters",
        );
    }
    next.run(req).await
}

pub async fn validate_optional_idempotency_key_middleware(req: Request, next: Next) -> Response {
    if matches!(
        *req.method(),
        Method::POST | Method::PUT | Method::PATCH | Method::DELETE
    ) && req.headers().contains_key(&HDR_IDEMPOTENCY_KEY)
        && !header_str(req.headers(), &HDR_IDEMPOTENCY_KEY).is_some_and(is_valid_idempotency_key)
    {
        return json_error_response(
            StatusCode::UNPROCESSABLE_ENTITY,
            "INVALID_IDEMPOTENCY_KEY",
            "Idempotency-Key must be 1..=192 printable ASCII characters",
        );
    }
    next.run(req).await
}

pub async fn metrics_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    ip: Option<axum::Extension<ClientIpInfo>>,
) -> Response {
    let tok = state.metrics_token();
    if !tok.is_empty() {
        let (got, _, ok) = extract_bearer_str(&headers);
        if !ok || !bool::from(got.as_bytes().ct_eq(tok.as_bytes())) {
            return ct_resp(
                StatusCode::UNAUTHORIZED,
                "text/plain; charset=utf-8",
                Body::from("unauthorized\n"),
            );
        }
    } else if !ip.is_some_and(|axum::Extension(c)| c.is_loopback_peer()) {
        return ct_resp(
            StatusCode::FORBIDDEN,
            "text/plain; charset=utf-8",
            Body::from("metrics endpoint requires OMI_METRICS_TOKEN\n"),
        );
    }
    let (hot, cold) = tokio::time::timeout(Duration::from_secs(2), state.hot_cold_object_counts())
        .await
        .unwrap_or((0, 0));
    let body = render_prometheus_metrics_with_runtime(
        hot,
        cold,
        state.db_pool_metrics(),
        access_log_dropped_total(),
    );
    ct_resp(
        StatusCode::OK,
        "text/plain; version=0.0.4; charset=utf-8",
        Body::from(body),
    )
}

pub fn panic_to_json_response(err: Box<dyn std::any::Any + Send + 'static>) -> Response<Body> {
    let msg = err
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| err.downcast_ref::<String>().map(String::as_str))
        .unwrap_or("unknown panic payload");
    error!(panic = %msg, "http handler panic recovered");
    json_error_response(
        StatusCode::INTERNAL_SERVER_ERROR,
        "INTERNAL_ERROR",
        "internal server error",
    )
}

/// CE-A7: Linearizable authentication via PAT or `AuthService::verify_session_jwt`.
async fn authenticate_headers(
    h: &HeaderMap,
    method: Option<&Method>,
    svc: &AppServices,
) -> Result<Option<Principal>, (StatusCode, &'static str, &'static str)> {
    let e401 = |m| (StatusCode::UNAUTHORIZED, "INVALID_TOKEN", m);
    let (raw, present, valid) = extract_bearer_str(h);
    if present {
        if !valid || raw.is_empty() {
            return Err(e401("invalid authorization header"));
        }
        let pat = svc
            .auth
            .authenticate_pat_arc(raw)
            .await
            .map_err(|_| e401("invalid or expired API token"))?;
        return Ok(Some(Principal {
            user_id: pat.user_id.clone(),
            username: pat.username.clone(),
            role: pat.role.clone(),
            impersonated_by: None,
            auth_kind: AuthKind::Pat {
                abilities: pat.abilities.clone(),
            },
        }));
    }
    let Some(cv) = get_cookie_str(h, SESSION_COOKIE_NAME) else {
        return Ok(None);
    };
    let Ok(c) = svc.auth.verify_session_jwt(&svc.jwt_secret, cv).await else {
        return Ok(None);
    };
    if method.is_some_and(|m| {
        matches!(
            *m,
            Method::POST | Method::PUT | Method::PATCH | Method::DELETE
        )
    }) {
        let ok = get_cookie_str(h, CSRF_COOKIE_NAME)
            .zip(header_str(h, &HDR_CSRF_TOKEN))
            .is_some_and(|(a, b)| bool::from(a.as_bytes().ct_eq(b.as_bytes())));
        if !ok {
            return Err((
                StatusCode::FORBIDDEN,
                "CSRF_MISMATCH",
                "missing or invalid CSRF token",
            ));
        }
    }
    if c.role == ROLE_ADMIN
        && let Some(imp_tok) = header_str(h, &HDR_IMPERSONATE_TOKEN)
            .or_else(|| get_cookie_str(h, IMPERSONATE_COOKIE_NAME))
        && let Ok(Some((aid, tid, tuname))) =
            svc.governance.verify_impersonation_token(imp_tok).await
        && aid == c.sub
    {
        return Ok(Some(Principal {
            user_id: tid,
            username: tuname,
            role: "user".into(),
            impersonated_by: Some(aid),
            auth_kind: AuthKind::Cookie {
                session_id: c.jti,
                session_exp: DateTime::<Utc>::from_timestamp(c.exp, 0),
            },
        }));
    }
    Ok(Some(Principal {
        user_id: c.sub,
        username: c.username,
        role: c.role,
        impersonated_by: None,
        auth_kind: AuthKind::Cookie {
            session_id: c.jti,
            session_exp: DateTime::<Utc>::from_timestamp(c.exp, 0),
        },
    }))
}

pub async fn resolve_session_principal(h: &HeaderMap, state: &AppState) -> Option<Principal> {
    let svc = state.services()?;
    authenticate_headers(h, None, &svc).await.ok().flatten()
}

pub async fn optional_auth_middleware(
    State(state): State<Arc<AppState>>,
    mut req: Request,
    next: Next,
) -> Response {
    if req.headers().contains_key(&header::AUTHORIZATION)
        || req.headers().contains_key(&header::COOKIE)
    {
        let svc_owned;
        let svc_ref = match state.services_ref() {
            Some(s) => Some(s),
            None => {
                svc_owned = state.services();
                svc_owned.as_deref()
            }
        };
        if let Some(svc) = svc_ref {
            match authenticate_headers(req.headers(), Some(req.method()), svc).await {
                Ok(Some(p)) => {
                    req.extensions_mut().insert(Arc::new(p));
                }
                Ok(None) => {}
                Err((st, code, msg)) => {
                    return json_error_response(st, code, msg);
                }
            }
        }
    }
    next.run(req).await
}

#[derive(Debug, Clone, Copy)]
pub enum AuthRule {
    CookieSession,
    Admin,
    Ability(&'static str),
    PatAbilityIfAuth(&'static str),
}

pub async fn auth_guard_middleware(
    State(rule): State<AuthRule>,
    req: Request,
    next: Next,
) -> Response {
    let denied: Option<(StatusCode, &'static str, Cow<'static, str>)> = match (
        rule,
        req.extensions().get::<Arc<Principal>>().map(Arc::as_ref),
    ) {
        (AuthRule::PatAbilityIfAuth(_), None) => None,
        (_, None) => Some((
            StatusCode::UNAUTHORIZED,
            "UNAUTHORIZED",
            "authentication required".into(),
        )),
        (AuthRule::CookieSession, Some(p)) if !p.is_cookie() => Some((
            StatusCode::FORBIDDEN,
            "COOKIE_SESSION_REQUIRED",
            "interactive browser session required for this operation".into(),
        )),
        (AuthRule::Admin, Some(p)) if p.role != ROLE_ADMIN => Some((
            StatusCode::FORBIDDEN,
            "FORBIDDEN",
            "administrator privileges required".into(),
        )),
        (AuthRule::Admin, Some(p)) if !p.is_cookie() => Some((
            StatusCode::FORBIDDEN,
            "INSUFFICIENT_SCOPE",
            "administrator operations require an interactive session".into(),
        )),
        (AuthRule::Ability(ab), Some(p)) if !p.has_ability(ab) => Some((
            StatusCode::FORBIDDEN,
            "INSUFFICIENT_SCOPE",
            format!("token lacks required ability: {ab}").into(),
        )),
        (AuthRule::PatAbilityIfAuth(ab), Some(p)) if p.is_pat() && !p.has_ability(ab) => Some((
            StatusCode::FORBIDDEN,
            "INSUFFICIENT_SCOPE",
            format!("token lacks required ability: {ab}").into(),
        )),
        _ => None,
    };
    if let Some((st, code, msg)) = denied {
        return json_error_response(st, code, &msg);
    }
    next.run(req).await
}

#[derive(Debug, Clone, Copy)]
pub struct AdminPermRule {
    pub read: &'static [&'static str],
    pub write: &'static [&'static str],
    pub delete: &'static [&'static str],
    pub require_any_granted: bool,
}

impl AdminPermRule {
    pub const fn all(perms: &'static [&'static str]) -> Self {
        Self {
            read: perms,
            write: perms,
            delete: perms,
            require_any_granted: false,
        }
    }

    pub const fn rw(read: &'static [&'static str], write: &'static [&'static str]) -> Self {
        Self {
            read,
            write,
            delete: write,
            require_any_granted: false,
        }
    }

    pub const fn rwd(
        read: &'static [&'static str],
        write: &'static [&'static str],
        delete: &'static [&'static str],
    ) -> Self {
        Self {
            read,
            write,
            delete,
            require_any_granted: false,
        }
    }

    /// Requires the caller to be an active administrator with at least one granted permission
    /// (unassigned `role='admin'` users with `[]` permissions still receive HTTP 403).
    pub const fn any_granted() -> Self {
        Self {
            read: &[],
            write: &[],
            delete: &[],
            require_any_granted: true,
        }
    }

    #[inline]
    pub fn for_method(&self, method: &Method) -> &'static [&'static str] {
        match *method {
            Method::GET | Method::HEAD => self.read,
            Method::DELETE => self.delete,
            _ => self.write,
        }
    }
}

/// True RBAC enforcement layer for `/api/v1/admin/*` routes.
/// Non-`super_admin` administrators lacking the required permission code receive HTTP 403.
pub async fn admin_permission_middleware(
    State((state, rule)): State<(Arc<AppState>, AdminPermRule)>,
    req: Request,
    next: Next,
) -> Response {
    let Some(p) = req.extensions().get::<Arc<Principal>>().cloned() else {
        return json_error_response(
            StatusCode::UNAUTHORIZED,
            "UNAUTHORIZED",
            "authentication required",
        );
    };
    if !p.is_admin() {
        return json_error_response(
            StatusCode::FORBIDDEN,
            "FORBIDDEN",
            "administrator privileges required",
        );
    }
    let required = rule.for_method(req.method());
    if required.is_empty() && !rule.require_any_granted {
        return next.run(req).await;
    }
    let Some(svc) = state.services() else {
        return json_error_response(
            StatusCode::SERVICE_UNAVAILABLE,
            "NOT_INSTALLED",
            "service not installed",
        );
    };
    match svc.governance.effective_admin_permissions(&p.user_id).await {
        Ok(perms) if rule.require_any_granted && !perms.is_empty() => next.run(req).await,
        Ok(perms)
            if !rule.require_any_granted
                && omi_svc_admin::has_any_admin_permission(&perms, required) =>
        {
            next.run(req).await
        }
        Ok(_) => {
            let msg = if rule.require_any_granted {
                "no admin permissions assigned to this administrator account".to_string()
            } else {
                format!(
                    "missing required admin permission: {}",
                    required.join(" or ")
                )
            };
            json_error_response(StatusCode::FORBIDDEN, "ADMIN_PERMISSION_DENIED", &msg)
        }
        Err(_) => json_error_response(
            StatusCode::FORBIDDEN,
            "ADMIN_PERMISSION_DENIED",
            "unable to verify administrator permissions",
        ),
    }
}

const MAX_RATE_ENTRIES: usize = 16 * 512; // 8,192 hard memory cap (CE-A8)

#[derive(Debug)]
struct BucketGroup {
    bucket: ShardedTokenBucket<Box<str>>,
    refill_per_sec: f64,
    burst: f64,
}

impl BucketGroup {
    fn new(every_ms: u64, burst: usize, ttl_secs: u64) -> Self {
        Self {
            bucket: ShardedTokenBucket::new(MAX_RATE_ENTRIES, Duration::from_secs(ttl_secs)),
            refill_per_sec: 1000.0 / every_ms as f64,
            burst: burst as f64,
        }
    }

    #[inline]
    fn allow(&self, key: &str) -> bool {
        self.bucket.allow_str(key, self.burst, self.refill_per_sec)
    }

    fn allow_norm(&self, pfx: Option<&str>, tail: &str, lower: bool) -> bool {
        let (p, t) = (pfx.map(str::trim), tail.trim());
        let plen = p.map_or(0, |x| x.len() + 1);
        let total = plen + t.len();
        if total <= 160 && (!lower || t.is_ascii()) {
            let mut buf = [0u8; 160];
            if let Some(ps) = p {
                buf[..ps.len()].copy_from_slice(ps.as_bytes());
                buf[ps.len()] = b'|';
            }
            for (d, &x) in buf[plen..total].iter_mut().zip(t.as_bytes()) {
                *d = if lower { x.to_ascii_lowercase() } else { x };
            }
            if let Ok(key) = std::str::from_utf8(&buf[..total]) {
                return self.allow(key);
            }
        }
        let tb = if lower {
            Cow::Owned(t.to_ascii_lowercase())
        } else {
            Cow::Borrowed(t)
        };
        match p {
            Some(ps) => self.allow(&format!("{ps}|{tb}")),
            None => self.allow(&tb),
        }
    }
}

#[derive(Debug)]
pub struct RateLimiter([BucketGroup; 8]);

impl Default for RateLimiter {
    fn default() -> Self {
        Self::new()
    }
}

impl RateLimiter {
    pub fn new() -> Self {
        Self([
            BucketGroup::new(6_000, 10, 1800),
            BucketGroup::new(6_000, 10, 1800),
            BucketGroup::new(60_000, 1, 600),
            BucketGroup::new(6_000, 10, 1800),
            BucketGroup::new(500, 60, 600),
            BucketGroup::new(200, 60, 600),
            // Dual-layer unlock protection: per-IP (IPv6 /64 normalized) 5 req/min + per-resource global 30 req/hr
            BucketGroup::new(12_000, 5, 1800),
            BucketGroup::new(120_000, 30, 3600),
        ])
    }

    #[inline]
    pub fn allow_login(&self, ip: &str, acct: &str) -> bool {
        let nip = normalize_rate_limit_ip(ip);
        self.0[0].allow_norm(Some(&nip), acct, true)
    }

    #[inline]
    pub fn allow_reset_password(&self, ip: &str) -> bool {
        let nip = normalize_rate_limit_ip(ip);
        self.0[1].allow(&nip)
    }

    #[inline]
    pub fn allow_send_code(&self, target: &str) -> bool {
        self.0[2].allow_norm(None, target, true)
    }

    #[inline]
    pub fn allow_album_unlock(&self, ip: &str, id: &str) -> bool {
        let nip = normalize_rate_limit_ip(ip);
        self.0[3].allow_norm(Some(&nip), id, false)
    }

    /// Dual-layer unlock throttle: 5 req/min per IP (IPv6 `/64` grouped) AND 30 req/hr globally per share/album.
    #[inline]
    pub fn allow_resource_unlock_dual(&self, ip: &str, id: &str) -> bool {
        let nip = normalize_rate_limit_ip(ip);
        self.0[6].allow_norm(Some(&nip), id, false) && self.0[7].allow_norm(None, id, false)
    }

    #[inline]
    pub fn allow_captcha(&self, ip: &str) -> bool {
        let nip = normalize_rate_limit_ip(ip);
        self.0[4].allow(&nip)
    }

    #[inline]
    pub fn allow_qr(&self, ip: &str) -> bool {
        let nip = normalize_rate_limit_ip(ip);
        self.0[5].allow(&nip)
    }
}

#[cfg(test)]
mod dual_unlock_tests {
    use super::*;

    #[test]
    fn dual_unlock_groups_ipv6_slash_64_and_enforces_global_resource_cap() {
        let rl = RateLimiter::new();
        // Same IPv6 /64 subnet shares the 5-attempt per-IP burst.
        for i in 1..=5 {
            let ip = format!("2001:db8:abcd:0012::{i}");
            assert!(
                rl.allow_resource_unlock_dual(&ip, "share-a"),
                "attempt {i} in same /64 should be allowed"
            );
        }
        assert!(
            !rl.allow_resource_unlock_dual("2001:db8:abcd:0012::ffff", "share-a"),
            "6th attempt from same IPv6 /64 must be throttled"
        );

        // Distinct IPv4 callers hit the global 30-attempt resource cap on share-b.
        for i in 1..=30 {
            let ip = format!("198.51.100.{i}");
            assert!(
                rl.allow_resource_unlock_dual(&ip, "share-b"),
                "global attempt {i} should be allowed"
            );
        }
        assert!(
            !rl.allow_resource_unlock_dual("203.0.113.99", "share-b"),
            "31st attempt on same resource from a new IP must be throttled globally"
        );
    }
}
