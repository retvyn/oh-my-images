pub mod admin;
pub mod ai;
pub mod album;
pub mod auth;
pub mod billing;
pub mod delivery;
pub mod extensions;
pub mod mcp;
pub mod openapi;
pub mod photo;
pub mod share_explore;
pub mod system;
pub mod upload;

use std::convert::Infallible;
use std::sync::Arc;

use axum::Json;
use axum::body::Body;
use axum::extract::rejection::JsonRejection;
use axum::extract::{FromRequest, FromRequestParts, OptionalFromRequestParts, Request};
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use chrono::Duration;
use futures_util::TryStreamExt;
use omi_core::crypto;
use omi_core::model::{ApiErrorEnvelope, ApiSuccessEnvelope, AppError, PageMeta, User};
use omi_storage::ByteStream;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio_util::io::ReaderStream;

use crate::middleware::{
    CSRF_COOKIE_NAME, ClientIpInfo, HDR_IDEMPOTENCY_KEY, HDR_X_FWD_PROTO, Principal,
    SESSION_COOKIE_NAME, append_cookie, get_cookie_str, header_str,
    is_secure_request_with_override, static_mime_header,
};
use crate::state::{AppServices, AppState};

pub const OAUTH_STATE_COOKIE_NAME: &str = "omi_oauth_state";

pub(crate) type ReqCtx<'a> = (&'a AppState, &'a HeaderMap, &'a ClientIpInfo);

pub(super) mod prelude {
    pub(crate) use std::sync::Arc;

    pub(crate) use axum::extract::{Path, Query, State};
    pub(crate) use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
    pub(crate) use axum::response::{IntoResponse, Response};
    pub(crate) use omi_core::model::AppError;
    pub(crate) use serde::Deserialize;
    pub(crate) use serde_json::{Value, json};

    pub(crate) use super::{
        AdminUser, ApiAccepted, ApiCreated, ApiError, ApiList, ApiOk, AppJson, AuthUser, ClientIp,
        Pagination, ReqCtx, SearchPageQuery, Services, StatusPageQuery, admin_has_perm,
        build_user_profile, clean_opt, de_opt_int, deleted_ok, ensure_ok, first_non_empty,
        idempotency_key, non_empty_opt, ok_json, ok_json_with_headers, parse_optional_json,
        record_audit, redirect_302, require_opt, require_services, resolve_request_base_url,
        serve_attachment_file, serve_attachment_stream, session_json_response, set_cookie_on,
        set_session_cookies, set_str_header, verify_login_with_lockout,
    };
    pub(crate) use crate::middleware::{
        ClientIpInfo, HDR_IDEMPOTENT_REPLAYED, Principal, get_cookie_str, header_str,
        static_mime_header,
    };
    pub(crate) use crate::state::{AppServices, AppState};
}

// ---- Error & JSON Extractors / Response Wrappers ----

#[derive(Debug)]
pub struct ApiError(pub AppError);

impl From<AppError> for ApiError {
    fn from(v: AppError) -> Self {
        Self(v)
    }
}

impl From<omi_core::policy::PolicyError> for ApiError {
    fn from(v: omi_core::policy::PolicyError) -> Self {
        Self(AppError::from(v))
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let st = StatusCode::from_u16(self.0.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        let retry_after = self.0.code == "IDEMPOTENCY_IN_PROGRESS";
        let msg = match st {
            StatusCode::INTERNAL_SERVER_ERROR => {
                tracing::error!(
                    status = 500u16,
                    code = %self.0.code,
                    detail = %self.0.message,
                    "internal error redacted"
                );
                "internal server error".into()
            }
            StatusCode::BAD_GATEWAY => {
                tracing::error!(
                    status = 502u16,
                    code = %self.0.code,
                    detail = %self.0.message,
                    "upstream error redacted"
                );
                "upstream service error".into()
            }
            _ => self.0.message,
        };
        let mut resp = (st, Json(ApiErrorEnvelope::new(self.0.code, msg))).into_response();
        if retry_after {
            resp.headers_mut()
                .insert(header::RETRY_AFTER, HeaderValue::from_static("5"));
        }
        resp
    }
}

#[derive(Debug, Clone)]
pub struct AppJson<T>(pub T);

impl<S: Send + Sync, T: DeserializeOwned> FromRequest<S> for AppJson<T> {
    type Rejection = ApiError;

    async fn from_request(req: Request, state: &S) -> Result<Self, Self::Rejection> {
        Json::<T>::from_request(req, state)
            .await
            .map(|Json(v)| Self(v))
            .map_err(|e| match e {
                JsonRejection::BytesRejection(r) if r.status() == StatusCode::PAYLOAD_TOO_LARGE => {
                    ApiError(AppError::payload_too_large(
                        "PAYLOAD_TOO_LARGE",
                        "request payload exceeds maximum allowed size",
                    ))
                }
                _ => ApiError(AppError::bad_request(
                    "INVALID_JSON",
                    "invalid request payload",
                )),
            })
    }
}

/// Axum 0.8 `FromRequestParts` extractor yielding initialized `Arc<AppServices>` or HTTP 503.
#[derive(Debug, Clone)]
pub struct Services(pub Arc<AppServices>);

impl FromRequestParts<Arc<AppState>> for Services {
    type Rejection = ApiError;

    async fn from_request_parts(
        _parts: &mut Parts,
        state: &Arc<AppState>,
    ) -> Result<Self, Self::Rejection> {
        state
            .services()
            .map(Self)
            .ok_or_else(|| ApiError(AppError::not_installed()))
    }
}

/// Axum 0.8 `FromRequestParts` / `OptionalFromRequestParts` extractor for the authenticated principal.
#[derive(Debug, Clone)]
pub struct AuthUser(pub Arc<Principal>);

impl<S: Send + Sync> FromRequestParts<S> for AuthUser {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        parts
            .extensions
            .get::<Arc<Principal>>()
            .cloned()
            .map(Self)
            .ok_or_else(|| {
                ApiError(AppError::unauthorized(
                    "UNAUTHORIZED",
                    "authentication required",
                ))
            })
    }
}

impl<S: Send + Sync> OptionalFromRequestParts<S> for AuthUser {
    type Rejection = Infallible;

    async fn from_request_parts(
        parts: &mut Parts,
        _state: &S,
    ) -> Result<Option<Self>, Self::Rejection> {
        Ok(parts.extensions.get::<Arc<Principal>>().cloned().map(Self))
    }
}

/// Axum 0.8 `FromRequestParts` extractor requiring an interactive administrator session.
#[derive(Debug, Clone)]
pub struct AdminUser(pub Arc<Principal>);

impl<S: Send + Sync> FromRequestParts<S> for AdminUser {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        let AuthUser(p) =
            <AuthUser as FromRequestParts<S>>::from_request_parts(parts, state).await?;
        ensure_ok(p.is_admin(), || {
            AppError::forbidden("FORBIDDEN", "administrator cookie session required")
        })?;
        Ok(Self(p))
    }
}

/// Checks whether an interactive admin principal holds at least one of the `required` RBAC
/// permissions before allowing cross-user ownership bypass on user-scoped or delivery endpoints.
pub(crate) async fn admin_has_perm(svc: &AppServices, p: &Principal, required: &[&str]) -> bool {
    if !p.is_admin() {
        return false;
    }
    svc.governance
        .effective_admin_permissions(&p.user_id)
        .await
        .is_ok_and(|perms| omi_svc_admin::has_any_admin_permission(&perms, required))
}

/// Axum 0.8 `FromRequestParts` extractor yielding resolved `ClientIpInfo`.
#[derive(Debug, Clone)]
pub struct ClientIp(pub ClientIpInfo);

impl<S: Send + Sync> FromRequestParts<S> for ClientIp {
    type Rejection = Infallible;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        Ok(Self(
            parts
                .extensions
                .get::<ClientIpInfo>()
                .cloned()
                .unwrap_or_default(),
        ))
    }
}

#[derive(Debug)]
pub struct ApiOk<T>(pub T);

impl<T: Serialize> IntoResponse for ApiOk<T> {
    fn into_response(self) -> Response {
        (StatusCode::OK, Json(ApiSuccessEnvelope::ok(self.0))).into_response()
    }
}

#[derive(Debug)]
pub struct ApiCreated<T>(pub T);

impl<T: Serialize> IntoResponse for ApiCreated<T> {
    fn into_response(self) -> Response {
        (StatusCode::CREATED, Json(ApiSuccessEnvelope::ok(self.0))).into_response()
    }
}

#[derive(Debug)]
pub struct ApiAccepted<T>(pub T);

impl<T: Serialize> IntoResponse for ApiAccepted<T> {
    fn into_response(self) -> Response {
        (StatusCode::ACCEPTED, Json(ApiSuccessEnvelope::ok(self.0))).into_response()
    }
}

#[derive(Debug)]
pub struct ApiList<T> {
    pub data: T,
    pub page: i64,
    pub per_page: i64,
    pub total: i64,
}

impl<T> ApiList<T> {
    pub fn new(data: T, page: i64, per_page: i64, total: i64) -> Self {
        Self {
            data,
            page,
            per_page,
            total,
        }
    }
}

impl<T: Serialize> IntoResponse for ApiList<T> {
    fn into_response(self) -> Response {
        (
            StatusCode::OK,
            Json(ApiSuccessEnvelope::ok_with_meta(
                self.data,
                PageMeta {
                    page: self.page,
                    per_page: self.per_page,
                    total: self.total,
                },
            )),
        )
            .into_response()
    }
}

// ---- Shared Pagination & Common Query Structs ----

/// Deserializes an optional integer from query strings (including through `#[serde(flatten)]`,
/// where `serde_urlencoded` buffers values as strings) as well as JSON.
/// Empty/whitespace strings and null/none yield `Ok(None)`; invalid non-numeric strings fail.
pub(crate) fn de_opt_int<'de, T, D>(deserializer: D) -> Result<Option<T>, D::Error>
where
    T: std::str::FromStr + serde::Deserialize<'de>,
    T::Err: std::fmt::Display,
    D: serde::Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Raw<T> {
        Num(T),
        Str(String),
    }

    match Option::<Raw<T>>::deserialize(deserializer)? {
        None => Ok(None),
        Some(Raw::Num(v)) => Ok(Some(v)),
        Some(Raw::Str(s)) => match s.trim() {
            "" => Ok(None),
            t => t.parse().map(Some).map_err(serde::de::Error::custom),
        },
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct Pagination {
    #[serde(deserialize_with = "de_opt_int")]
    pub page: Option<i64>,
    #[serde(deserialize_with = "de_opt_int")]
    pub per_page: Option<i64>,
}

impl Pagination {
    pub fn clamped(&self) -> (i64, i64) {
        clamp_query_page(self.page, self.per_page)
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct SearchPageQuery {
    #[serde(flatten)]
    pub page: Pagination,
    pub q: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct StatusPageQuery {
    #[serde(flatten)]
    pub page: Pagination,
    pub status: String,
}

// ---- Response & Utility Helpers ----

pub fn ok_json<T: Serialize>(d: T) -> Response {
    ApiOk(d).into_response()
}

pub fn deleted_ok() -> ApiOk<Value> {
    ApiOk(json!({ "deleted": true }))
}

pub fn ok_json_with_headers<T: Serialize>(st: StatusCode, h: HeaderMap, d: T) -> Response {
    (st, h, Json(ApiSuccessEnvelope::ok(d))).into_response()
}

pub(crate) fn set_str_header(h: &mut HeaderMap, n: HeaderName, v: &str) {
    if let Ok(hv) = HeaderValue::from_str(v) {
        h.insert(n, hv);
    }
}

pub(crate) fn redirect_302(url: &str, h: Option<HeaderMap>) -> Response {
    let mut h = h.unwrap_or_default();
    set_str_header(&mut h, header::LOCATION, url);
    (StatusCode::FOUND, h).into_response()
}

pub fn require_services(s: &AppState) -> Result<Arc<AppServices>, ApiError> {
    s.services()
        .ok_or_else(|| ApiError(AppError::not_installed()))
}

pub(crate) fn require_opt<T>(o: &Option<T>, err: fn() -> AppError) -> Result<&T, ApiError> {
    o.as_ref().ok_or_else(|| ApiError(err()))
}

pub(crate) fn ensure_ok(cond: bool, err: impl FnOnce() -> AppError) -> Result<(), ApiError> {
    if cond { Ok(()) } else { Err(ApiError(err())) }
}

pub fn clamp_query_page(p: Option<i64>, pp: Option<i64>) -> (i64, i64) {
    (
        p.filter(|&v| v > 0).unwrap_or(1),
        pp.filter(|&v| v > 0 && v <= 100).unwrap_or(20),
    )
}

pub fn first_non_empty(vals: &[&str]) -> String {
    vals.iter()
        .map(|v| v.trim())
        .find(|v| !v.is_empty())
        .unwrap_or("")
        .into()
}

pub fn clean_opt(raw: &str) -> String {
    let v = raw.trim();
    if v.is_empty() || v.eq_ignore_ascii_case("undefined") || v.eq_ignore_ascii_case("null") {
        String::new()
    } else {
        v.into()
    }
}

pub fn non_empty_opt(raw: &str) -> Option<&str> {
    let v = raw.trim();
    (!v.is_empty()).then_some(v)
}

pub fn parse_optional_json<T: DeserializeOwned + Default>(b: &[u8]) -> T {
    if b.is_empty() {
        T::default()
    } else {
        serde_json::from_slice(b).unwrap_or_default()
    }
}

pub(crate) fn sanitize_attachment_filename(name: &str) -> String {
    let cleaned: String = name
        .bytes()
        .map(|b| {
            if (0x20..=0x7e).contains(&b) && !matches!(b, b'"' | b'\\' | b'/' | b';' | b'?' | b'*')
            {
                b as char
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = cleaned.trim().trim_matches('.');
    if trimmed.is_empty() || trimmed.bytes().all(|b| b == b'_') {
        "download".into()
    } else {
        trimmed.chars().take(180).collect()
    }
}

pub(crate) fn allowed_inline_image_mime(raw: &str) -> Option<(&'static str, &'static str)> {
    match raw.trim() {
        "image/jpeg" => Some(("image/jpeg", "jpg")),
        "image/png" => Some(("image/png", "png")),
        "image/gif" => Some(("image/gif", "gif")),
        "image/webp" => Some(("image/webp", "webp")),
        "image/avif" => Some(("image/avif", "avif")),
        _ => None,
    }
}

pub(crate) fn apply_media_isolation_headers(h: &mut HeaderMap, corp: &'static str) {
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("default-src 'none'; sandbox"),
    );
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    h.insert(
        HeaderName::from_static("cross-origin-resource-policy"),
        HeaderValue::from_static(corp),
    );
    h.remove(header::SET_COOKIE);
}

fn attach_resp(body: Body, ct: &str, name: &str, len: Option<u64>) -> Response {
    let mut r = Response::new(body);
    let h = r.headers_mut();
    if let Some(v) = static_mime_header(ct) {
        h.insert(header::CONTENT_TYPE, v);
    }
    let safe_name = sanitize_attachment_filename(name);
    set_str_header(
        h,
        header::CONTENT_DISPOSITION,
        &format!("attachment; filename=\"{safe_name}\""),
    );
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    if let Some(v) = len {
        h.insert(header::CONTENT_LENGTH, HeaderValue::from(v));
    }
    r
}

pub fn serve_attachment_stream(ct: &str, name: &str, s: ByteStream, size: i64) -> Response {
    attach_resp(
        Body::from_stream(s.map_err(|e| std::io::Error::other(e.to_string()))),
        ct,
        name,
        (size > 0).then_some(size as u64),
    )
}

pub(crate) fn idempotency_key<'a>(h: &'a HeaderMap, fb: Option<&'a str>) -> Option<&'a str> {
    header_str(h, &HDR_IDEMPOTENCY_KEY).or(fb)
}

async fn site_url(st: &AppState) -> String {
    if let Some(s) = st.services() {
        let fs = s.settings.get_string("site", "url", "").await;
        let t = fs.trim().trim_end_matches('/');
        if !t.is_empty() {
            return t.into();
        }
    }
    st.env_site_url()
}

pub async fn resolve_request_base_url(
    st: &AppState,
    h: &HeaderMap,
    ip: Option<&ClientIpInfo>,
) -> String {
    let cfg = site_url(st).await;
    if !cfg.is_empty() {
        return cfg;
    }
    let Some(host) = header_str(h, &header::HOST) else {
        return String::new();
    };
    let https = ip.is_some_and(|c| c.trusted_proxy)
        && header_str(h, &HDR_X_FWD_PROTO).is_some_and(|p| p.eq_ignore_ascii_case("https"));
    format!("{}://{host}", if https { "https" } else { "http" })
}

pub(crate) async fn set_cookie_on(
    ctx: ReqCtx<'_>,
    resp: &mut HeaderMap,
    name: &str,
    val: &str,
    max_age: i64,
) {
    append_cookie(
        resp,
        name,
        val,
        max_age,
        true,
        is_secure_request_with_override(
            ctx.1,
            Some(ctx.2),
            &site_url(ctx.0).await,
            ctx.0.cookie_secure(),
        ),
    );
}

pub(crate) async fn set_session_cookies(
    ctx: ReqCtx<'_>,
    resp_h: &mut HeaderMap,
    svc: &AppServices,
    user: &User,
) -> Result<(), ApiError> {
    let ttl = svc
        .settings
        .get("auth", "session_ttl_hours")
        .await
        .ok()
        .and_then(|v| v.as_i64())
        .filter(|h| (1..=24 * 365).contains(h))
        .map_or(7 * 24 * 3600, |h| h * 3600);
    let signed = crypto::issue_session_jwt_with_version(
        &svc.jwt_secret,
        &user.id,
        &user.username,
        &user.role,
        user.session_version.max(1),
        Duration::seconds(ttl),
    )
    .map_err(|_| {
        ApiError(AppError::internal(
            "SESSION_ERROR",
            "failed to issue session",
        ))
    })?;
    let sec = is_secure_request_with_override(
        ctx.1,
        Some(ctx.2),
        &site_url(ctx.0).await,
        ctx.0.cookie_secure(),
    );
    append_cookie(resp_h, SESSION_COOKIE_NAME, &signed, ttl, true, sec);
    if get_cookie_str(ctx.1, CSRF_COOKIE_NAME).is_none()
        && let Ok(tok) = crypto::random_hex(16)
    {
        append_cookie(resp_h, CSRF_COOKIE_NAME, &tok, ttl, false, sec);
    }
    Ok(())
}

pub(crate) async fn session_json_response<T: Serialize>(
    st: StatusCode,
    ctx: ReqCtx<'_>,
    svc: &AppServices,
    user: &User,
    data: T,
) -> Result<Response, ApiError> {
    let mut h = HeaderMap::new();
    set_session_cookies(ctx, &mut h, svc, user).await?;
    Ok(ok_json_with_headers(st, h, data))
}

/// CE-A8 / F-05: Shared per-IP rate limit + in-flight-reserved cross-IP per-account lockout guard for `/api/v1/login`.
#[expect(clippy::too_many_arguments)]
pub(crate) async fn verify_login_with_lockout(
    state: &AppState,
    svc: &AppServices,
    ip: &ClientIpInfo,
    account: &str,
    password: &str,
    ck: &str,
    cc: &str,
    check_captcha: bool,
) -> Result<User, AppError> {
    let too_many = || {
        AppError::too_many_requests(
            "TOO_MANY_REQUESTS",
            "too many login attempts, please try again later",
        )
    };
    let k = account.trim().to_ascii_lowercase();
    if !state.rate_limiter().allow_login(&ip.ip_string(), &k) {
        return Err(too_many());
    }
    let guard = if k.is_empty() {
        None
    } else {
        Some(
            svc.security
                .try_begin_auth_attempt(&k)
                .map_err(|_| too_many())?,
        )
    };
    let res = svc
        .auth
        .login(account, password, ck, cc, check_captcha)
        .await;
    match res {
        Ok(u) => {
            let uk = format!("uid:{}", u.id);
            if svc.security.check_lockout(&uk).locked {
                if let Some(g) = guard {
                    g.release();
                }
                return Err(too_many());
            }
            if let Some(g) = guard {
                g.succeed();
            }
            svc.security.clear_auth_failures(&uk);
            Ok(u)
        }
        Err(e) if e.code == "INVALID_CREDENTIALS" => {
            if let Some(g) = guard {
                let _ = g.fail();
            }
            Err(e)
        }
        Err(e) => {
            if let Some(g) = guard {
                g.release();
            }
            Err(e)
        }
    }
}

pub(crate) async fn record_audit(
    svc: &AppServices,
    p: &Principal,
    ip: &ClientIpInfo,
    action: &str,
    target_type: &str,
    target_id: &str,
    detail: Value,
) {
    let uid = (!p.user_id.is_empty()).then_some(p.user_id.as_str());
    let role = if p.role.is_empty() { "admin" } else { &p.role };
    svc.health
        .record_admin_audit(
            uid,
            role,
            action,
            target_type,
            target_id,
            &ip.ip_string(),
            detail.as_object(),
        )
        .await;
}

pub async fn user_with_admin_perms(svc: &AppServices, u: &omi_core::model::User) -> Value {
    let mut val = serde_json::to_value(u).unwrap_or_else(|_| json!({}));
    if u.role == omi_core::model::ROLE_ADMIN
        && let Some(obj) = val.as_object_mut()
    {
        let perms = svc
            .governance
            .effective_admin_permissions(&u.id)
            .await
            .unwrap_or_default();
        obj.insert("admin_permissions".into(), json!(perms));
    }
    val
}

pub async fn build_user_profile(svc: &AppServices, uid: &str) -> Result<Value, ApiError> {
    let (u_res, pol_res, (pc, ac)) = tokio::join!(
        svc.auth.get_user_by_id(uid),
        svc.evaluator.resolve_for_user(uid),
        svc.auth.get_user_asset_counts(uid),
    );
    let u = u_res?;
    let admin_perms: Option<Vec<String>> = if u.role == omi_core::model::ROLE_ADMIN {
        Some(
            svc.governance
                .effective_admin_permissions(&u.id)
                .await
                .unwrap_or_default(),
        )
    } else {
        None
    };
    let pol = pol_res.ok();
    let (tcap, rcap, gn, gid, gobj) = match pol {
        Some(ref p) => (
            p.total_capacity,
            p.remaining_capacity,
            p.group_names.clone(),
            p.primary_group_id.clone(),
            json!({
                "id": p.primary_group_id,
                "name": p.group_names.first().cloned().unwrap_or_default(),
                "options": p.options
            }),
        ),
        None => (
            u.base_capacity,
            (u.base_capacity - u.used_capacity).max(0),
            Vec::new(),
            String::new(),
            Value::Null,
        ),
    };
    let mut profile = json!({
        "id": u.id, "username": u.username, "email": u.email, "phone": u.phone, "role": u.role, "status": u.status,
        "nickname": u.nickname, "bio": u.bio, "avatar_key": u.avatar_key, "background_key": u.background_key,
        "used_capacity": u.used_capacity, "base_capacity": u.base_capacity, "total_capacity": tcap, "remaining_capacity": rcap,
        "email_verified_at": u.email_verified_at, "phone_verified_at": u.phone_verified_at, "last_login_at": u.last_login_at,
        "created_at": u.created_at, "updated_at": u.updated_at, "photo_count": pc, "album_count": ac,
        "primary_group_id": gid, "group_names": gn, "group": gobj, "user": u,
    });
    if let (Some(perms), Some(obj)) = (admin_perms, profile.as_object_mut()) {
        obj.insert("admin_permissions".into(), json!(perms));
    }
    Ok(profile)
}

pub async fn serve_attachment_file(
    ct: &str,
    name: &str,
    path: &std::path::Path,
) -> Result<Response, ApiError> {
    let nr = || ApiError(AppError::export_not_ready("export archive unavailable"));
    let f = tokio::fs::File::open(path).await.map_err(|_| nr())?;
    let len = f.metadata().await.map_err(|_| nr())?.len();
    Ok(attach_resp(
        Body::from_stream(ReaderStream::new(f)),
        ct,
        name,
        Some(len),
    ))
}

#[cfg(test)]
mod tests {
    use axum::extract::Query;
    use axum::http::Uri;
    use serde::de::DeserializeOwned;

    use super::admin::{
        AdminAlbumsQuery, AdminDriversQuery, AdminFailedJobsQuery, AdminOrdersQuery,
        AdminPhotoExportsQuery, AdminPhotosQuery, AdminReportsQuery, AdminSharesQuery,
        AdminStoragesQuery, AdminTicketsQuery, AdminUsersQuery, AdminViolationsQuery,
        DashboardOverviewQuery,
    };
    use super::ai::AiTaskListQuery;
    use super::billing::NotificationsQuery;
    use super::photo::UserPhotoListQuery;
    use super::share_explore::{ExplorePhotosQuery, PopularTagsQuery};
    use super::{Pagination, SearchPageQuery, StatusPageQuery};

    fn parse_query<T: DeserializeOwned>(uri_str: &str) -> Result<T, String> {
        let uri: Uri = uri_str.parse().expect("valid test URI");
        Query::<T>::try_from_uri(&uri)
            .map(|Query(v)| v)
            .map_err(|e| e.to_string())
    }

    #[test]
    fn flattened_pagination_query_structs_deserialize_from_urlencoded() {
        let explore: ExplorePhotosQuery = parse_query(
            "/api/v1/explore/photos?page=1&per_page=8&sort_by=created_at&tag=nature&q=sky",
        )
        .expect("ExplorePhotosQuery must parse flattened page & per_page");
        assert_eq!(explore.page.page, Some(1));
        assert_eq!(explore.page.per_page, Some(8));
        assert_eq!(explore.page.clamped(), (1, 8));
        assert_eq!(explore.sort_by, "created_at");
        assert_eq!(explore.tag, "nature");
        assert_eq!(explore.q, "sky");

        let users: AdminUsersQuery =
            parse_query("/api/v1/admin/users?page=2&per_page=50&q=alice&role=admin&status=active&sort_by=created_at&sort_dir=desc")
                .expect("AdminUsersQuery must parse");
        assert_eq!(users.page.clamped(), (2, 50));
        assert_eq!(users.q, "alice");
        assert_eq!(users.role, "admin");
        assert_eq!(users.status, "active");

        let photos: AdminPhotosQuery = parse_query(
            "/api/v1/admin/photos?page=3&per_page=24&visibility=public&scan_status=passed",
        )
        .expect("AdminPhotosQuery must parse");
        assert_eq!(photos.page.clamped(), (3, 24));
        assert_eq!(photos.visibility, "public");
        assert_eq!(photos.scan_status, "passed");

        let user_photos: UserPhotoListQuery =
            parse_query("/api/v1/user/photos?page=1&per_page=8&album_id=alb1&tag=cat&sort_by=size_bytes&sort_dir=asc")
                .expect("UserPhotoListQuery must parse");
        assert_eq!(user_photos.page.clamped(), (1, 8));
        assert_eq!(user_photos.album_id, "alb1");
        assert_eq!(user_photos.tag, "cat");

        let notifs: NotificationsQuery =
            parse_query("/api/v1/user/notifications?page=1&per_page=20&unread_only=true")
                .expect("NotificationsQuery must parse");
        assert_eq!(notifs.page.clamped(), (1, 20));
        assert_eq!(notifs.unread_only, "true");

        let ai_tasks: AiTaskListQuery =
            parse_query("/api/v1/ai/tasks?page=4&per_page=15&photo_id=p123")
                .expect("AiTaskListQuery must parse");
        assert_eq!(ai_tasks.page.clamped(), (4, 15));
        assert_eq!(ai_tasks.photo_id, "p123");

        let search_pg: SearchPageQuery =
            parse_query("/api/v1/user/albums?page=2&per_page=18&q=vacation")
                .expect("SearchPageQuery must parse");
        assert_eq!(search_pg.page.clamped(), (2, 18));
        assert_eq!(search_pg.q, "vacation");

        let status_pg: StatusPageQuery =
            parse_query("/api/v1/user/orders?page=1&per_page=10&status=paid")
                .expect("StatusPageQuery must parse");
        assert_eq!(status_pg.page.clamped(), (1, 10));
        assert_eq!(status_pg.status, "paid");

        let failed_jobs: AdminFailedJobsQuery =
            parse_query("/api/v1/admin/queues/failed?page=1&per_page=25&queue=ai&q=timeout")
                .expect("AdminFailedJobsQuery must parse");
        assert_eq!(failed_jobs.page.clamped(), (1, 25));
        assert_eq!(failed_jobs.queue, "ai");
        assert_eq!(failed_jobs.q, "timeout");

        // Cover every remaining flattened admin query struct as well.
        assert_eq!(
            parse_query::<AdminDriversQuery>("/q?page=1&per_page=100&category=ai&q=gpt")
                .expect("AdminDriversQuery")
                .page
                .clamped(),
            (1, 100)
        );
        assert_eq!(
            parse_query::<AdminStoragesQuery>("/q?page=2&per_page=30&provider=s3")
                .expect("AdminStoragesQuery")
                .page
                .clamped(),
            (2, 30)
        );
        assert_eq!(
            parse_query::<AdminViolationsQuery>("/q?page=1&per_page=12&review_status=pending")
                .expect("AdminViolationsQuery")
                .page
                .clamped(),
            (1, 12)
        );
        assert_eq!(
            parse_query::<AdminAlbumsQuery>(
                "/q?page=1&per_page=15&is_public=true&has_password=false"
            )
            .expect("AdminAlbumsQuery")
            .page
            .clamped(),
            (1, 15)
        );
        assert_eq!(
            parse_query::<AdminSharesQuery>("/q?page=1&per_page=15&has_password=true")
                .expect("AdminSharesQuery")
                .page
                .clamped(),
            (1, 15)
        );
        assert_eq!(
            parse_query::<AdminReportsQuery>("/q?page=2&per_page=10&target_type=photo")
                .expect("AdminReportsQuery")
                .page
                .clamped(),
            (2, 10)
        );
        assert_eq!(
            parse_query::<AdminOrdersQuery>("/q?page=3&per_page=20&trade_no=T123")
                .expect("AdminOrdersQuery")
                .page
                .clamped(),
            (3, 20)
        );
        assert_eq!(
            parse_query::<AdminTicketsQuery>("/q?page=1&per_page=10&status=open")
                .expect("AdminTicketsQuery")
                .page
                .clamped(),
            (1, 10)
        );
        assert_eq!(
            parse_query::<AdminPhotoExportsQuery>("/q?page=1&per_page=10&target_user_id=u1")
                .expect("AdminPhotoExportsQuery")
                .page
                .clamped(),
            (1, 10)
        );
    }

    #[test]
    fn pagination_and_numeric_queries_handle_empty_missing_clamping_and_invalid_values() {
        // Direct Pagination, omitted fields, empty strings, and out-of-range values
        let direct: Pagination =
            parse_query("/q?page=2&per_page=8").expect("direct Pagination must parse");
        assert_eq!(direct.page, Some(2));
        assert_eq!(direct.per_page, Some(8));

        let omitted: ExplorePhotosQuery =
            parse_query("/api/v1/explore/photos?sort_by=created_at").expect("omitted page fields");
        assert_eq!(omitted.page.page, None);
        assert_eq!(omitted.page.per_page, None);
        assert_eq!(omitted.page.clamped(), (1, 20));

        let empty_vals: ExplorePhotosQuery =
            parse_query("/api/v1/explore/photos?page=&per_page=&sort_by=created_at")
                .expect("empty page & per_page should deserialize as None");
        assert_eq!(empty_vals.page.page, None);
        assert_eq!(empty_vals.page.per_page, None);
        assert_eq!(empty_vals.page.clamped(), (1, 20));

        let neg: ExplorePhotosQuery = parse_query("/api/v1/explore/photos?page=-3&per_page=999")
            .expect("negative/large ints");
        assert_eq!(neg.page.page, Some(-3));
        assert_eq!(neg.page.per_page, Some(999));
        assert_eq!(neg.page.clamped(), (1, 20));

        // Direct optional numeric queries (DashboardOverviewQuery & PopularTagsQuery)
        let dash: DashboardOverviewQuery =
            parse_query("/api/v1/admin/dashboard/overview?days=30").expect("days=30");
        assert_eq!(dash.days, Some(30));
        let dash_empty: DashboardOverviewQuery =
            parse_query("/api/v1/admin/dashboard/overview?days=").expect("days=");
        assert_eq!(dash_empty.days, None);
        assert!(parse_query::<DashboardOverviewQuery>("/q?days=abc").is_err());

        let tags: PopularTagsQuery =
            parse_query("/api/v1/explore/tags?limit=12").expect("limit=12");
        assert_eq!(tags.limit, Some(12));
        let tags_empty: PopularTagsQuery =
            parse_query("/api/v1/explore/tags?limit=").expect("limit=");
        assert_eq!(tags_empty.limit, None);
        assert!(parse_query::<PopularTagsQuery>("/q?limit=abc").is_err());

        // Reject invalid non-numeric values across flattened and direct structs
        for bad in [
            "/api/v1/explore/photos?page=abc&per_page=8",
            "/api/v1/explore/photos?page=1&per_page=xyz",
            "/api/v1/explore/photos?page=1.5&per_page=8",
            "/api/v1/explore/photos?page=99999999999999999999999999999",
        ] {
            assert!(
                parse_query::<ExplorePhotosQuery>(bad).is_err(),
                "expected rejection for {bad}"
            );
        }
        assert!(parse_query::<Pagination>("/q?page=abc").is_err());
        assert!(parse_query::<AdminUsersQuery>("/q?page=abc").is_err());
        assert!(parse_query::<AdminPhotosQuery>("/q?page=abc").is_err());
        assert!(parse_query::<UserPhotoListQuery>("/q?page=abc").is_err());
        assert!(parse_query::<NotificationsQuery>("/q?page=abc").is_err());
        assert!(parse_query::<AiTaskListQuery>("/q?page=abc").is_err());
        assert!(parse_query::<SearchPageQuery>("/q?page=abc").is_err());
        assert!(parse_query::<StatusPageQuery>("/q?page=abc").is_err());
        assert!(parse_query::<AdminFailedJobsQuery>("/q?page=abc").is_err());

        // JSON compatibility: integers, numeric strings, empty string, null, and rejection
        let from_num: Pagination =
            serde_json::from_str(r#"{"page": 2, "per_page": 16}"#).expect("JSON ints");
        assert_eq!((from_num.page, from_num.per_page), (Some(2), Some(16)));
        let from_str: Pagination =
            serde_json::from_str(r#"{"page": "3", "per_page": ""}"#).expect("JSON strings");
        assert_eq!((from_str.page, from_str.per_page), (Some(3), None));
        let from_null: Pagination = serde_json::from_str(r#"{"page": null}"#).expect("JSON null");
        assert_eq!((from_null.page, from_null.per_page), (None, None));
        assert!(serde_json::from_str::<Pagination>(r#"{"page": "abc"}"#).is_err());
        assert!(serde_json::from_str::<Pagination>(r#"{"page": true}"#).is_err());
        assert!(serde_json::from_str::<Pagination>(r#"{"page": 1.5}"#).is_err());
    }
}
