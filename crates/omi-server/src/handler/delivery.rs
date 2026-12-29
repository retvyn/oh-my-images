use std::cell::RefCell;
use std::io::SeekFrom;
use std::sync::{LazyLock, Weak};
use std::time::{Instant, SystemTime};

use axum::body::Body;
use axum::extract::Request;
use axum::http::{HeaderName, Method, Uri};
use bytes::Bytes;
use chrono::{DateTime, Utc};
use futures_util::TryStreamExt;
use omi_core::model::{SCAN_STATUS_PASSED, VISIBILITY_PRIVATE};
use omi_media::cloud_cache::{HotAssetEntry, MAX_HOT_ASSET_ENTRY_BYTES};
use omi_media::{CloudCache, CloudQueryError, parse_cloud_query};
use omi_storage::{PROVIDER_LOCAL, StorageDriver, StorageError, collect_stream_strict};
use omi_svc_admin::observe_media_ipc;
use omi_svc_media::DeliveryRecord;
use tokio::io::{AsyncReadExt as _, AsyncSeekExt as _};
use tokio_util::io::ReaderStream;
use tracing::warn;

use super::prelude::*;
use super::{allowed_inline_image_mime, apply_media_isolation_headers};
use crate::middleware::{
    fnv1a_64, host_matches_origin, if_none_match_matches, resolve_session_principal,
};

const MAX_CLOUD_TRANSFORM_INPUT_BYTES: usize = 64 << 20;
const L0_SLOTS: usize = 32;
const MAX_PUBLIC_CACHE_SECS: i64 = 31_536_000;
static HDR_X_CACHE: HeaderName = HeaderName::from_static("x-cache");
static HDR_ACCEPT_RANGES_BYTES: HeaderValue = HeaderValue::from_static("bytes");
static HDR_VARY_REFERER: HeaderValue = HeaderValue::from_static("Referer");
static CC_PUBLIC_300: HeaderValue =
    HeaderValue::from_static("public, max-age=300, must-revalidate");
static CC_PUBLIC_3600: HeaderValue =
    HeaderValue::from_static("public, max-age=3600, must-revalidate");
static CC_PUBLIC_86400: HeaderValue =
    HeaderValue::from_static("public, max-age=86400, must-revalidate");
static CC_PUBLIC_604800: HeaderValue =
    HeaderValue::from_static("public, max-age=604800, must-revalidate");
static CC_PRIVATE: HeaderValue = HeaderValue::from_static("private, no-store");
static CC_NO_STORE: HeaderValue = HeaderValue::from_static("no-store");
static CC_PUBLIC_RANGE: LazyLock<[HeaderValue; 301]> = LazyLock::new(|| {
    std::array::from_fn(|m| match m {
        0 => CC_NO_STORE.clone(),
        300 => CC_PUBLIC_300.clone(),
        _ => HeaderValue::from_str(&format!("public, max-age={m}, must-revalidate"))
            .unwrap_or_else(|_| CC_NO_STORE.clone()),
    })
});

type L0Sig = (bool, i64, usize, usize, u64, u64, Option<DateTime<Utc>>);

/// Flat thread-local L0 hot-asset cache: zero-alloc RAM hits, epoch-fenced & ABA-free Weak-guarded.
struct L0Entry {
    sig: L0Sig,
    keys: (Box<str>, Box<str>),
    weaks: (Weak<HotAssetEntry>, Weak<dyn StorageDriver>),
    resp: (HeaderValue, HeaderValue, HeaderValue, Bytes, u64), // (etag, ct, cl, body, size)
}

thread_local! {
    static L0_CACHE: RefCell<[Option<L0Entry>; L0_SLOTS]> =
        const { RefCell::new([const { None }; L0_SLOTS]) };
}

struct ObjCtx<'a> {
    method: &'a Method,
    req_h: &'a HeaderMap,
    rec: &'a DeliveryRecord,
    provider: &'a str,
    drv: &'a Arc<dyn StorageDriver>,
    cache: &'a CloudCache,
    epoch: u64,
    is_private: bool,
    force_proxy: bool,
}

#[inline]
fn l0_idx(sk: &str, thumb: bool) -> usize {
    ((fnv1a_64(sk.as_bytes()) as usize) ^ usize::from(thumb)) & (L0_SLOTS - 1)
}

pub fn compute_delivery_etag(rec: &DeliveryRecord, key: &str, thumb: bool) -> String {
    format!(
        "v1-{}-{}-{:x}-{:016x}",
        if thumb { 't' } else { 'm' },
        rec.short_key,
        rec.size_bytes.max(0) as u64,
        fnv1a_64(key.as_bytes())
    )
}

fn compute_transform_etag(rec: &DeliveryRecord, canonical_query: &str) -> String {
    format!(
        "\"t1-{}-{:x}-{:016x}-{:016x}-{:08x}\"",
        rec.short_key,
        rec.size_bytes.max(0) as u64,
        fnv1a_64(rec.object_key.as_bytes()),
        fnv1a_64(canonical_query.as_bytes()),
        fnv1a_64(rec.ext.as_bytes()) as u32,
    )
}

enum RangeOutcome {
    Satisfied(u64, u64),
    Unsatisfiable,
}

fn parse_single_range(raw: &str, total: u64) -> Option<RangeOutcome> {
    let raw = raw.trim();
    if raw.len() < 6 || !raw[..6].eq_ignore_ascii_case("bytes=") {
        return None;
    }
    let spec = raw[6..].trim();
    if spec.contains(',') {
        return None;
    }
    let (s, e) = spec.split_once('-')?;
    let (s, e) = (s.trim(), e.trim());
    if total == 0 {
        return Some(RangeOutcome::Unsatisfiable);
    }
    if s.is_empty() {
        let n = e.parse::<u64>().ok()?;
        return Some(if n == 0 {
            RangeOutcome::Unsatisfiable
        } else {
            RangeOutcome::Satisfied(total.saturating_sub(n), total - 1)
        });
    }
    let start = s.parse::<u64>().ok()?;
    if start >= total {
        return Some(RangeOutcome::Unsatisfiable);
    }
    if e.is_empty() {
        return Some(RangeOutcome::Satisfied(start, total - 1));
    }
    let end = e.parse::<u64>().ok()?;
    (start <= end).then(|| RangeOutcome::Satisfied(start, end.min(total - 1)))
}

fn range_not_satisfiable(total: u64) -> (Response, i64) {
    let mut h = HeaderMap::with_capacity(2);
    h.insert(header::ACCEPT_RANGES, HDR_ACCEPT_RANGES_BYTES.clone());
    set_str_header(&mut h, header::CONTENT_RANGE, &format!("bytes */{total}"));
    (
        mk_resp(StatusCode::RANGE_NOT_SATISFIABLE, h, Body::empty()),
        0,
    )
}

#[inline]
fn mk_resp(st: StatusCode, h: HeaderMap, b: Body) -> Response {
    let mut r = Response::new(b);
    *r.status_mut() = st;
    *r.headers_mut() = h;
    r
}

#[inline]
fn bytes_resp_with_range(
    m: &Method,
    req_h: &HeaderMap,
    mut h: HeaderMap,
    data: Bytes,
    sz: u64,
) -> (Response, i64) {
    h.insert(header::ACCEPT_RANGES, HDR_ACCEPT_RANGES_BYTES.clone());
    if *m == Method::HEAD {
        return (mk_resp(StatusCode::OK, h, Body::empty()), 0);
    }
    if let Some(rv) = req_h.get(&header::RANGE).and_then(|v| v.to_str().ok()) {
        let total = data.len() as u64;
        match parse_single_range(rv, total) {
            Some(RangeOutcome::Satisfied(start, end)) => {
                let len = end - start + 1;
                set_str_header(
                    &mut h,
                    header::CONTENT_RANGE,
                    &format!("bytes {start}-{end}/{total}"),
                );
                h.insert(header::CONTENT_LENGTH, HeaderValue::from(len));
                let slice = data.slice(start as usize..=end as usize);
                return (
                    mk_resp(StatusCode::PARTIAL_CONTENT, h, Body::from(slice)),
                    len as i64,
                );
            }
            Some(RangeOutcome::Unsatisfiable) => return range_not_satisfiable(total),
            None => {}
        }
    }
    (mk_resp(StatusCode::OK, h, Body::from(data)), sz as i64)
}

fn storage_err(err: StorageError) -> (Response, i64) {
    let resp = if matches!(err, StorageError::NotFound) {
        StatusCode::NOT_FOUND.into_response()
    } else {
        ApiError(AppError::bad_gateway(
            "STORAGE_READ_FAILED",
            "failed to fetch image from storage",
        ))
        .into_response()
    };
    (resp, 0)
}

#[inline]
fn build_headers(
    ct: Option<HeaderValue>,
    etag: Option<HeaderValue>,
    cc: HeaderValue,
    cl: Option<HeaderValue>,
) -> HeaderMap {
    let mut h = HeaderMap::with_capacity(12);
    if let Some(v) = ct {
        h.insert(header::CONTENT_TYPE, v);
    }
    if let Some(v) = etag {
        h.insert(header::ETAG, v);
    }
    h.insert(header::CACHE_CONTROL, cc);
    if let Some(v) = cl {
        h.insert(header::CONTENT_LENGTH, v);
    }
    h
}

fn apply_delivery_ct_and_disp(h: &mut HeaderMap, raw_ct: &str, short_key: &str) {
    if let Some((mime, ext)) = allowed_inline_image_mime(raw_ct) {
        h.insert(header::CONTENT_TYPE, HeaderValue::from_static(mime));
        let safe_sk: String = short_key
            .bytes()
            .filter(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
            .map(|b| b as char)
            .collect();
        let stem = if safe_sk.is_empty() {
            "image"
        } else {
            safe_sk.as_str()
        };
        set_str_header(
            h,
            header::CONTENT_DISPOSITION,
            &format!("inline; filename=\"{stem}.{ext}\""),
        );
    } else {
        h.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/octet-stream"),
        );
        h.insert(
            header::CONTENT_DISPOSITION,
            HeaderValue::from_static("attachment; filename=\"download\""),
        );
    }
}

fn finalize_media_response(
    (mut resp, sent): (Response, i64),
    short_key: &str,
    forced_mime: Option<&str>,
) -> (Response, i64) {
    let st = resp.status();
    if matches!(st, StatusCode::OK | StatusCode::PARTIAL_CONTENT) {
        let raw_ct = forced_mime.map(str::to_string).unwrap_or_else(|| {
            resp.headers()
                .get(header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
                .to_string()
        });
        apply_delivery_ct_and_disp(resp.headers_mut(), &raw_ct, short_key);
        apply_media_isolation_headers(resp.headers_mut(), "cross-origin");
    } else if st == StatusCode::NOT_MODIFIED {
        apply_media_isolation_headers(resp.headers_mut(), "cross-origin");
    } else {
        resp.headers_mut().remove(header::SET_COOKIE);
    }
    (resp, sent)
}

#[inline]
fn set_ct(h: &mut HeaderMap, ct: &str) {
    if let Some(v) = static_mime_header(ct) {
        h.insert(header::CONTENT_TYPE, v);
    }
}

#[inline]
fn set_cl(h: &mut HeaderMap, sz: u64) {
    if sz > 0 {
        h.insert(header::CONTENT_LENGTH, HeaderValue::from(sz));
    }
}

#[inline]
fn pick_ct<'a>(thumb: bool, ic: &'a str, fb: &'a str) -> &'a str {
    if thumb && !ic.is_empty() && ic != "application/octet-stream" {
        ic
    } else {
        fb
    }
}

#[inline]
fn cc_header(exp: Option<DateTime<Utc>>, cap: i64, priv_f: bool) -> HeaderValue {
    if priv_f {
        return CC_PRIVATE.clone();
    }
    let c = if cap > 0 {
        cap.min(MAX_PUBLIC_CACHE_SECS)
    } else {
        300
    };
    match exp.map_or(c, |e| c.min((e - Utc::now()).num_seconds())) {
        m if m <= 0 => CC_NO_STORE.clone(),
        m if m <= 300 => CC_PUBLIC_RANGE[m as usize].clone(),
        3600 => CC_PUBLIC_3600.clone(),
        86_400 => CC_PUBLIC_86400.clone(),
        604_800 => CC_PUBLIC_604800.clone(),
        m => HeaderValue::from_str(&format!("public, max-age={m}, must-revalidate"))
            .unwrap_or_else(|_| CC_NO_STORE.clone()),
    }
}

#[inline]
fn infer_ct<'a>(key: &str, fb: &'a str, thumb: bool) -> &'a str {
    if thumb
        && let Some(m) = mime_guess::from_path(key)
            .first_raw()
            .filter(|m| m.starts_with("image/"))
    {
        return m;
    }
    let t = fb.trim();
    if t.is_empty() {
        "application/octet-stream"
    } else {
        t
    }
}

#[inline]
fn qget<'a>(p: &'a [(std::borrow::Cow<'a, str>, std::borrow::Cow<'a, str>)], k: &str) -> &'a str {
    p.iter()
        .rfind(|(a, _)| a == k)
        .map(|(_, v)| v.trim())
        .unwrap_or("")
}

fn install_l0(
    ctx: &ObjCtx<'_>,
    idx: usize,
    sig: L0Sig,
    key: &str,
    e: &Arc<HotAssetEntry>,
    etag: HeaderValue,
) -> (HeaderValue, HeaderValue, Bytes) {
    let ct = static_mime_header(&e.content_type)
        .unwrap_or_else(|| HeaderValue::from_static("application/octet-stream"));
    let cl = HeaderValue::from(e.size);
    let body = e.data.clone();
    if ctx.cache.hot_asset_epoch(&ctx.rec.short_key) == ctx.epoch {
        L0_CACHE.with(|cell| {
            cell.borrow_mut()[idx] = Some(L0Entry {
                sig,
                keys: (ctx.rec.short_key.as_str().into(), key.into()),
                weaks: (Arc::downgrade(e), Arc::downgrade(ctx.drv)),
                resp: (etag, ct.clone(), cl.clone(), body.clone(), e.size),
            });
        });
    }
    (ct, cl, body)
}

pub async fn deliver_public(
    State(state): State<Arc<AppState>>,
    Path(short_key): Path<String>,
    req: Request,
) -> Response {
    deliver_request(state, short_key, req, false, None).await
}

pub async fn deliver_preset(
    State(state): State<Arc<AppState>>,
    Path((short_key, preset)): Path<(String, String)>,
    req: Request,
) -> Response {
    deliver_request(state, short_key, req, false, Some(preset)).await
}

pub async fn deliver_private(
    State(state): State<Arc<AppState>>,
    Path(short_key): Path<String>,
    req: Request,
) -> Response {
    deliver_request(state, short_key, req, true, None).await
}

async fn deliver_request(
    state: Arc<AppState>,
    short_key: String,
    req: Request,
    is_signed: bool,
    preset_slug: Option<String>,
) -> Response {
    let (mut parts, _) = req.into_parts();
    let ip = parts
        .extensions
        .remove::<ClientIpInfo>()
        .unwrap_or_default();
    deliver_impl(
        state,
        parts.method,
        short_key,
        parts.uri,
        parts.headers,
        ip,
        is_signed,
        preset_slug,
    )
    .await
    .unwrap_or_else(IntoResponse::into_response)
}

async fn maybe_placeholder_resp(
    svc: &AppServices,
    kind: &str,
    status: StatusCode,
    fallback: Response,
) -> Response {
    if let Ok(Some((mime, data))) = svc.delivery_ops.get_placeholder(kind).await {
        let mut h = HeaderMap::new();
        set_ct(&mut h, &mime);
        set_cl(&mut h, data.len() as u64);
        h.insert(header::CACHE_CONTROL, CC_NO_STORE.clone());
        apply_media_isolation_headers(&mut h, "cross-origin");
        return mk_resp(status, h, Body::from(data));
    }
    fallback
}

#[expect(clippy::too_many_arguments)]
async fn deliver_impl(
    state: Arc<AppState>,
    method: Method,
    short_key: String,
    uri: Uri,
    mut headers: HeaderMap,
    ip: ClientIpInfo,
    is_signed: bool,
    preset_slug: Option<String>,
) -> Result<Response, ApiError> {
    let svc_owned;
    let svc = match state.services_ref() {
        Some(s) => s,
        None => {
            svc_owned = state.services();
            match svc_owned.as_deref() {
                Some(s) => s,
                None => return Ok(StatusCode::NOT_FOUND.into_response()),
            }
        }
    };
    let ip_addr = ip.ip_addr.or_else(|| ip.ip.trim().parse().ok());
    let vary = if svc.security.is_delivery_fast_bypass() {
        false
    } else {
        let access = svc
            .security
            .check_delivery_access(
                ip_addr,
                header_str(&headers, &header::REFERER).unwrap_or(""),
                header_str(&headers, &header::HOST).unwrap_or(""),
            )
            .await;
        ensure_ok(!access.rate_limited, || {
            AppError::too_many_requests("TOO_MANY_REQUESTS", "rate limit exceeded")
        })?;
        let dec = access.hotlink;
        if !dec.allowed {
            let fb = ApiError(AppError::forbidden(dec.code, dec.message)).into_response();
            let mut r = maybe_placeholder_resp(svc, "hotlink", StatusCode::FORBIDDEN, fb).await;
            if dec.vary {
                r.headers_mut()
                    .append(header::VARY, HDR_VARY_REFERER.clone());
            }
            return Ok(r);
        }
        dec.vary
    };
    let add_vary = |mut r: Response| {
        if vary {
            r.headers_mut()
                .append(header::VARY, HDR_VARY_REFERER.clone());
        }
        r
    };

    let raw_q = uri.query().unwrap_or("");
    let thumb_only = !is_signed
        && preset_slug.is_none()
        && (raw_q == "thumb=1" || raw_q.eq_ignore_ascii_case("thumb=true"));
    let mut preset_rev: Option<i32> = None;
    let mut params: Vec<(std::borrow::Cow<'_, str>, std::borrow::Cow<'_, str>)> =
        if let Some(ref slug) = preset_slug {
            let Some(preset) = svc.delivery_ops.get_preset_by_slug(slug).await? else {
                return Ok(maybe_placeholder_resp(
                    svc,
                    "not_found",
                    StatusCode::NOT_FOUND,
                    StatusCode::NOT_FOUND.into_response(),
                )
                .await);
            };
            preset_rev = Some(preset.revision);
            // Ignore untrusted client-supplied transform params; build strictly from admin preset options.
            let mut out = Vec::new();
            if let Some(obj) = preset.options.as_object() {
                for k in ["w", "h", "fit", "fmt", "q"] {
                    if let Some(v) = obj.get(k) {
                        let s = match v {
                            Value::String(st) => st.clone(),
                            Value::Number(n) => n.to_string(),
                            _ => continue,
                        };
                        if !s.is_empty() {
                            out.push((std::borrow::Cow::Borrowed(k), std::borrow::Cow::Owned(s)));
                        }
                    }
                }
            }
            out
        } else if !raw_q.is_empty() && !thumb_only {
            url::form_urlencoded::parse(raw_q.as_bytes()).collect()
        } else {
            Vec::new()
        };
    let _ = &mut params;
    if is_signed {
        let exp = qget(&params, "exp")
            .parse::<i64>()
            .ok()
            .filter(|_| !qget(&params, "sig").is_empty())
            .ok_or_else(|| {
                ApiError(AppError::invalid_signature(
                    "missing or malformed signature parameters",
                ))
            })?;
        svc.photos
            .verify_private_url(&short_key, exp, qget(&params, "sig"))?;
    }

    // CE-G1 (`delivery_cache_coherence.tla`): capture CloudCache epoch BEFORE resolving metadata.
    let epoch = svc.cloud_cache.hot_asset_epoch(&short_key);
    let Ok(rec) = svc.photos.lookup_delivery_arc(&short_key).await else {
        return Ok(maybe_placeholder_resp(
            svc,
            "not_found",
            StatusCode::NOT_FOUND,
            StatusCode::NOT_FOUND.into_response(),
        )
        .await);
    };
    if rec.scan_status != SCAN_STATUS_PASSED {
        return Ok(maybe_placeholder_resp(
            svc,
            "blocked",
            StatusCode::NOT_FOUND,
            StatusCode::NOT_FOUND.into_response(),
        )
        .await);
    }
    if rec.expires_at.is_some_and(|e| e <= Utc::now()) {
        return Ok(StatusCode::NOT_FOUND.into_response());
    }
    if let Some(ref owner_uid) = rec.user_id
        && svc
            .governance
            .is_user_traffic_exhausted(owner_uid)
            .await
            .unwrap_or(false)
    {
        let fb = ApiError(AppError::traffic_quota_exceeded()).into_response();
        return Ok(maybe_placeholder_resp(svc, "quota_exceeded", StatusCode::FORBIDDEN, fb).await);
    }

    let mut is_private = is_signed;
    let has_tf = ["w", "h", "fit", "fmt", "q"]
        .into_iter()
        .any(|k| !qget(&params, k).is_empty());
    let want_thumb = thumb_only
        || qget(&params, "thumb") == "1"
        || qget(&params, "thumb").eq_ignore_ascii_case("true");
    let (resp, bytes_sent) = 'serve: {
        if !is_signed && rec.visibility == VISIBILITY_PRIVATE {
            let req_host = header_str(&headers, &header::HOST).unwrap_or("");
            let deny_cookie = state.media_enforce_host()
                || state
                    .env_media_url()
                    .is_some_and(|m| host_matches_origin(req_host, &m));
            let ok = if deny_cookie {
                false
            } else if let Some(p) = resolve_session_principal(&headers, &state).await {
                p.has_ability("photos:read")
                    && (rec.user_id.as_deref() == Some(p.user_id.as_str())
                        || admin_has_perm(
                            svc,
                            &p,
                            &["photos:read", "photos:write", "photos:delete"],
                        )
                        .await)
            } else {
                false
            };
            if !ok {
                break 'serve (ApiError(AppError::private_photo()).into_response(), 0);
            }
            is_private = true;
        }
        let Some(ref sf) = svc.storage_factory else {
            break 'serve (StatusCode::NOT_FOUND.into_response(), 0);
        };
        let Ok((drv, st)) = sf.for_storage_id_arc(&rec.storage_id).await else {
            break 'serve (StatusCode::NOT_FOUND.into_response(), 0);
        };
        let mut ctx = ObjCtx {
            method: &method,
            req_h: &headers,
            rec: &rec,
            provider: &st.provider,
            drv: &drv,
            cache: &svc.cloud_cache,
            epoch,
            is_private,
            force_proxy: false,
        };
        if has_tf {
            serve_cloud_transform(&state, svc, &ctx, &params, preset_rev)
                .await
                .unwrap_or_else(|e| (e.into_response(), 0))
        } else {
            if !is_private
                && let Ok(Some(dom)) = svc
                    .delivery_ops
                    .resolve_default_domain(&rec.storage_id)
                    .await
            {
                let key = if want_thumb && !rec.thumb_key.is_empty() {
                    rec.thumb_key.as_str()
                } else {
                    rec.object_key.as_str()
                };
                if dom.access_mode == "direct" && !dom.domain.is_empty() {
                    let target = format!(
                        "{}/{}",
                        dom.domain.trim_end_matches('/'),
                        key.trim_start_matches('/')
                    );
                    break 'serve (redirect_302(&target, None), 0);
                } else if dom.access_mode == "signed"
                    && let Ok(signed_u) = drv
                        .presign_get(key, std::time::Duration::from_secs(600))
                        .await
                    && (signed_u.starts_with("http://") || signed_u.starts_with("https://"))
                {
                    break 'serve (redirect_302(&signed_u, None), 0);
                } else if dom.access_mode == "proxy" {
                    ctx.force_proxy = true;
                }
            }
            deliver_object_inner(&ctx, want_thumb).await
        }
    };
    if svc.access_log.is_active() {
        svc.access_log.record_delivery(
            rec,
            bytes_sent,
            headers.remove(&header::REFERER),
            resp.status().as_u16() as i16,
            ip_addr,
            has_tf,
        );
    }
    Ok(add_vary(resp))
}

#[cfg(any(test, feature = "test-utils"))]
#[expect(clippy::too_many_arguments)]
pub async fn deliver_cached_or_storage_object(
    method: &Method,
    want_thumb: bool,
    req_h: &HeaderMap,
    rec: &DeliveryRecord,
    provider: &str,
    drv: &Arc<dyn StorageDriver>,
    cache: &CloudCache,
    is_private: bool,
) -> Response {
    let epoch = cache.hot_asset_epoch(&rec.short_key);
    let ctx = ObjCtx {
        method,
        req_h,
        rec,
        provider,
        drv,
        cache,
        epoch,
        is_private,
        force_proxy: false,
    };
    deliver_object_inner(&ctx, want_thumb).await.0
}

async fn deliver_object_inner(ctx: &ObjCtx<'_>, want_thumb: bool) -> (Response, i64) {
    let thumb = want_thumb && !ctx.rec.thumb_key.is_empty();
    let forced_mime =
        (!thumb && !ctx.rec.mime_type.trim().is_empty()).then_some(ctx.rec.mime_type.as_str());
    let out = deliver_object_raw(ctx, thumb).await;
    finalize_media_response(out, &ctx.rec.short_key, forced_mime)
}

async fn deliver_object_raw(ctx: &ObjCtx<'_>, thumb: bool) -> (Response, i64) {
    let rec = ctx.rec;
    let key = if thumb {
        rec.thumb_key.as_str()
    } else {
        rec.object_key.as_str()
    };
    if !ctx.is_private && !ctx.force_proxy && ctx.provider != PROVIDER_LOCAL {
        let u = ctx.drv.public_url(key);
        if u.starts_with("http://") || u.starts_with("https://") {
            return (redirect_302(&u, None), 0);
        }
    }

    let can_hot = !ctx.is_private
        && ctx.provider == PROVIDER_LOCAL
        && (thumb || rec.size_bytes <= 0 || (rec.size_bytes as usize) <= MAX_HOT_ASSET_ENTRY_BYTES);
    let idx = l0_idx(&rec.short_key, thumb);
    let sig: L0Sig = (
        thumb,
        rec.size_bytes,
        ctx.cache as *const CloudCache as usize,
        Arc::as_ptr(ctx.drv) as *const () as usize,
        ctx.epoch,
        fnv1a_64(rec.mime_type.as_bytes()),
        rec.expires_at,
    );
    if can_hot
        && let Some(hit) = L0_CACHE.with(|cell| {
            let mut tbl = cell.borrow_mut();
            let s = tbl[idx].as_ref()?;
            if s.weaks.0.strong_count() == 0
                || s.weaks.1.strong_count() == 0
                || s.sig.6.is_some_and(|e| e <= Utc::now())
            {
                tbl[idx] = None;
                return None;
            }
            if s.sig != sig || s.keys.0.as_ref() != rec.short_key || s.keys.1.as_ref() != key {
                return None;
            }
            let (etag, ct, cl, body, sz) = &s.resp;
            let not_mod = if_none_match_matches(ctx.req_h, etag.as_bytes());
            let h = build_headers(
                Some(ct.clone()),
                Some(etag.clone()),
                cc_header(rec.expires_at, 300, false),
                (!not_mod).then(|| cl.clone()),
            );
            if not_mod {
                Some((mk_resp(StatusCode::NOT_MODIFIED, h, Body::empty()), 0))
            } else {
                Some(bytes_resp_with_range(
                    ctx.method,
                    ctx.req_h,
                    h,
                    body.clone(),
                    *sz,
                ))
            }
        })
    {
        return hit;
    }

    let raw_etag = compute_delivery_etag(rec, key, thumb);
    let etag = HeaderValue::from_str(&format!("\"{raw_etag}\""))
        .unwrap_or_else(|_| HeaderValue::from_static("\"v1\""));
    let inf_ct = infer_ct(key, &rec.mime_type, thumb);
    let mut h = build_headers(
        static_mime_header(inf_ct),
        Some(etag.clone()),
        cc_header(rec.expires_at, 300, ctx.is_private),
        None,
    );
    if !ctx.is_private && if_none_match_matches(ctx.req_h, etag.as_bytes()) {
        return (mk_resp(StatusCode::NOT_MODIFIED, h, Body::empty()), 0);
    }
    if *ctx.method == Method::HEAD {
        let sz = if !thumb && rec.size_bytes > 0 {
            rec.size_bytes as u64
        } else {
            let info = match ctx.drv.stat(key).await {
                Ok(i) => i,
                Err(err) => return storage_err(err),
            };
            set_ct(&mut h, pick_ct(thumb, &info.content_type, inf_ct));
            info.size
        };
        if ctx.provider == PROVIDER_LOCAL {
            h.insert(header::ACCEPT_RANGES, HDR_ACCEPT_RANGES_BYTES.clone());
        }
        set_cl(&mut h, sz);
        return (mk_resp(StatusCode::OK, h, Body::empty()), 0);
    }
    if can_hot && let Some(e) = ctx.cache.get_hot_asset(&rec.short_key, thumb, key) {
        let (ct, cl, body) = install_l0(ctx, idx, sig, key, &e, etag);
        h.insert(header::CONTENT_TYPE, ct);
        h.insert(header::CONTENT_LENGTH, cl);
        return bytes_resp_with_range(ctx.method, ctx.req_h, h, body, e.size);
    }
    if !can_hot
        && ctx.provider == PROVIDER_LOCAL
        && let Some(rv) = ctx.req_h.get(&header::RANGE).and_then(|v| v.to_str().ok())
        && let Some(ld) = ctx.drv.as_local()
        && let Ok(path) = ld.local_path_async(key).await
        && let Ok(mut file) = tokio::fs::File::open(&path).await
        && let Ok(meta) = file.metadata().await
        && let Some(outcome) = parse_single_range(rv, meta.len())
    {
        let total = meta.len();
        return match outcome {
            RangeOutcome::Satisfied(start, end) => {
                if file.seek(SeekFrom::Start(start)).await.is_err() {
                    return (StatusCode::INTERNAL_SERVER_ERROR.into_response(), 0);
                }
                let len = end - start + 1;
                h.insert(header::ACCEPT_RANGES, HDR_ACCEPT_RANGES_BYTES.clone());
                set_str_header(
                    &mut h,
                    header::CONTENT_RANGE,
                    &format!("bytes {start}-{end}/{total}"),
                );
                h.insert(header::CONTENT_LENGTH, HeaderValue::from(len));
                let body = Body::from_stream(ReaderStream::new(file.take(len)));
                (mk_resp(StatusCode::PARTIAL_CONTENT, h, body), len as i64)
            }
            RangeOutcome::Unsatisfiable => range_not_satisfiable(total),
        };
    }

    let (mut stream, info) = match ctx.drv.get(key).await {
        Ok(res) => res,
        Err(err) => return storage_err(err),
    };
    let final_ct = pick_ct(thumb, &info.content_type, inf_ct);
    set_ct(&mut h, final_ct);
    let is_local = ctx.provider == PROVIDER_LOCAL;
    let stream_out = |mut hdrs: HeaderMap, s: omi_storage::ByteStream, sz: u64| {
        if is_local {
            hdrs.insert(header::ACCEPT_RANGES, HDR_ACCEPT_RANGES_BYTES.clone());
        }
        set_cl(&mut hdrs, sz);
        let body = Body::from_stream(s.map_err(|e| std::io::Error::other(e.to_string())));
        (mk_resp(StatusCode::OK, hdrs, body), sz as i64)
    };
    if can_hot && info.size > 0 && (info.size as usize) <= MAX_HOT_ASSET_ENTRY_BYTES {
        let (mut buf, mut ok) = (Vec::with_capacity(info.size as usize), true);
        while let Some(res) = stream.try_next().await.transpose() {
            match res {
                Ok(c) if buf.len().saturating_add(c.len()) <= MAX_HOT_ASSET_ENTRY_BYTES => {
                    buf.extend_from_slice(&c);
                }
                Ok(_) => {
                    ok = false;
                    break;
                }
                Err(err) => return storage_err(err),
            }
        }
        if ok && !buf.is_empty() {
            let len = buf.len() as u64;
            let data = Bytes::from(buf);
            set_cl(&mut h, len);
            let body = if let Some(e) = ctx.cache.put_hot_asset(
                &rec.short_key,
                thumb,
                key,
                data.clone(),
                final_ct,
                &raw_etag,
                rec.expires_at.map(SystemTime::from),
                ctx.epoch,
            ) {
                install_l0(ctx, idx, sig, key, &e, etag).2
            } else {
                data
            };
            return bytes_resp_with_range(ctx.method, ctx.req_h, h, body, len);
        }
        return match ctx.drv.get(key).await {
            Ok((rs, ri)) => stream_out(h, rs, ri.size),
            Err(err) => storage_err(err),
        };
    }
    stream_out(h, stream, info.size)
}

async fn fetch_cloud_source(drv: &Arc<dyn StorageDriver>, key: &str) -> Result<Bytes, String> {
    let (stream, info) = drv.get(key).await.map_err(|e| e.to_string())?;
    if info.size > MAX_CLOUD_TRANSFORM_INPUT_BYTES as u64 {
        return Err("source image exceeds cloud transform size limit".into());
    }
    let raw = collect_stream_strict(stream, MAX_CLOUD_TRANSFORM_INPUT_BYTES)
        .await
        .map_err(|e| match e {
            StorageError::TooLarge { .. } => {
                "source image exceeds cloud transform size limit".into()
            }
            other => other.to_string(),
        })?;
    Ok(raw)
}

async fn serve_cloud_transform(
    state: &AppState,
    svc: &AppServices,
    ctx: &ObjCtx<'_>,
    query: &[(std::borrow::Cow<'_, str>, std::borrow::Cow<'_, str>)],
    preset_rev: Option<i32>,
) -> Result<(Response, i64), ApiError> {
    let (cfg, rec) = (svc.resolve_process_config().await, ctx.rec);
    let mut spec =
        match parse_cloud_query(query.iter().map(|(k, v)| (k.as_ref(), v.as_ref())), &cfg) {
            Ok(Some(s)) => s,
            Ok(None) => {
                return Err(ApiError(AppError::bad_request(
                    "INVALID_CLOUD_PARAM",
                    "no valid cloud transform parameters provided",
                )));
            }
            Err(e @ CloudQueryError::ParamNotAllowed(_)) => {
                return Err(ApiError(AppError::forbidden(
                    "CLOUD_PARAM_NOT_ALLOWED",
                    e.to_string(),
                )));
            }
            Err(e) => {
                return Err(ApiError(AppError::bad_request(
                    "INVALID_CLOUD_PARAM",
                    e.to_string(),
                )));
            }
        };
    // Admin-defined named presets are allowlisted and safely bypass HMAC signature checks.
    if cfg.require_hmac_signature && preset_rev.is_none() {
        let (sig, re) = (
            first_non_empty(&[qget(query, "csig"), qget(query, "sig")]),
            first_non_empty(&[qget(query, "cexp"), qget(query, "exp")]),
        );
        let exp = if re.is_empty() {
            0
        } else {
            re.parse::<i64>().map_err(|_| {
                ApiError(AppError::invalid_signature(
                    "malformed cloud transform exp parameter",
                ))
            })?
        };
        ensure_ok(svc.url_signer.is_some() && !sig.is_empty(), || {
            AppError::invalid_signature("HMAC signature required for dynamic image processing")
        })?;
        svc.photos
            .verify_cloud_url(&rec.short_key, &spec.canonical_query, exp, &sig)?;
    }
    spec.apply_source_format_for_quality(&rec.ext);
    if let Some(pr) = preset_rev {
        spec.canonical_query = format!("{}&pr={pr}", spec.canonical_query);
    }
    let cc = cc_header(rec.expires_at, cfg.cache_ttl_seconds, ctx.is_private);
    let det_etag = (!ctx.is_private).then(|| compute_transform_etag(rec, &spec.canonical_query));
    if let Some(ref et) = det_etag
        && if_none_match_matches(ctx.req_h, et.as_bytes())
    {
        let mut h = build_headers(None, HeaderValue::from_str(et).ok(), cc, None);
        h.insert(HDR_X_CACHE.clone(), HeaderValue::from_static("HIT"));
        apply_media_isolation_headers(&mut h, "cross-origin");
        return Ok((mk_resp(StatusCode::NOT_MODIFIED, h, Body::empty()), 0));
    }
    if rec.size_bytes > MAX_CLOUD_TRANSFORM_INPUT_BYTES as i64 {
        return Err(ApiError(AppError::file_too_large()));
    }
    let mp = state.media_processor().ok_or_else(|| {
        ApiError(AppError::media_engine_unavailable(
            "dynamic image processing engine is unavailable",
        ))
    })?;
    let local_src = match ctx.drv.as_local() {
        Some(ld) => ld.local_path_async(&rec.object_key).await.ok(),
        None => None,
    };
    if let Some(ref p) = local_src
        && let Ok(meta) = tokio::fs::metadata(p).await
        && meta.len() > MAX_CLOUD_TRANSFORM_INPUT_BYTES as u64
    {
        return Err(ApiError(AppError::file_too_large()));
    }
    let t0 = Instant::now();

    // CE-G7: private photos MUST NEVER read/write shared RAM/disk CloudCache.
    let res: Result<(Bytes, Arc<str>, u64, &'static str), String> = if ctx.is_private {
        let out = match local_src {
            Some(ref p) => mp
                .process_local_file(p, spec.options)
                .await
                .map_err(|e| e.to_string()),
            None => match fetch_cloud_source(ctx.drv, &rec.object_key).await {
                Ok(raw) => mp
                    .process_bytes(raw, spec.options)
                    .await
                    .map_err(|e| e.to_string()),
                Err(e) => Err(e),
            },
        };
        out.map(|o| {
            observe_media_ipc(t0.elapsed());
            let len = o.output_bytes.len() as u64;
            (o.output_bytes, Arc::<str>::from(o.mime), len, "BYPASS")
        })
    } else {
        let (obj_key, drv_fetch) = (rec.object_key.clone(), Arc::clone(ctx.drv));
        ctx.cache
            .get_or_transform_local_fenced(
                &rec.short_key,
                &spec,
                &cfg,
                mp.as_ref(),
                local_src.as_deref(),
                Some(ctx.epoch),
                || async move { fetch_cloud_source(&drv_fetch, &obj_key).await },
            )
            .await
            .map_err(|e| e.to_string())
            .map(|e| {
                if !e.cache_hit {
                    observe_media_ipc(t0.elapsed());
                }
                (
                    e.data,
                    e.mime,
                    e.size,
                    if e.cache_hit { "HIT" } else { "MISS" },
                )
            })
    };
    let (data, mime, size, cache_hdr) = res.map_err(|err| {
        warn!(short_key = %rec.short_key, query = %spec.canonical_query, err = %err, "cloud transform failed");
        ApiError(AppError::bad_gateway(
            "CLOUD_TRANSFORM_FAILED",
            "failed to transform image",
        ))
    })?;

    let mut h = build_headers(
        static_mime_header(&first_non_empty(&[
            &mime,
            &rec.mime_type,
            "application/octet-stream",
        ])),
        det_etag
            .as_deref()
            .and_then(|et| HeaderValue::from_str(et).ok()),
        cc,
        (size > 0).then(|| HeaderValue::from(size)),
    );
    h.insert(HDR_X_CACHE.clone(), HeaderValue::from_static(cache_hdr));
    Ok(finalize_media_response(
        bytes_resp_with_range(ctx.method, ctx.req_h, h, data, size),
        &rec.short_key,
        None,
    ))
}
