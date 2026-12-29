use std::convert::Infallible;
use std::fmt::Write as _;
use std::io::Write as _;
use std::path::Component;
use std::sync::LazyLock;
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::extract::Request;
use axum::response::sse::{Event, KeepAlive, Sse};
use bytes::Bytes;
use moka::sync::Cache;
#[cfg(any(test, feature = "test-utils"))]
use omi_core::config::build_postgres_dsn;
use omi_core::config::{
    SettingsSnapshot, default_env_file, validate_http_url_str, validate_lakehouse_path,
};
use omi_core::model::ApiSuccessEnvelope;
#[cfg(any(test, feature = "test-utils"))]
use omi_svc_admin::validate_pg_version_num;
use omi_svc_admin::{AvailableStorageItem, ExecuteParams, InstallDbParams, InstallRequestContext};
use tokio::sync::mpsc;
use tokio_stream::StreamExt;
use tokio_stream::wrappers::ReceiverStream;

use super::apply_media_isolation_headers;
use super::prelude::*;
use crate::middleware::{
    HDR_INSTALL_TOKEN, HDR_X_REAL_IP, HDR_XFF, fnv1a_64, if_none_match_matches,
};
use crate::state::{CachedPublicConfig, HealthProbe};
use crate::webdist::serve_dir_file;

const READYZ_CACHE_TTL: Duration = Duration::from_secs(2);
const QR_CACHE_CAPACITY: u64 = 512;
static CC_QR_IMMUTABLE: HeaderValue =
    HeaderValue::from_static("public, max-age=31536000, immutable");
static CC_CONFIG_PRIVATE: HeaderValue = HeaderValue::from_static("private, no-cache");
static CT_JSON: HeaderValue = HeaderValue::from_static("application/json");
static CT_PNG: HeaderValue = HeaderValue::from_static("image/png");
static QR_CACHE: LazyLock<Cache<Box<str>, Bytes>> = LazyLock::new(|| Cache::new(QR_CACHE_CAPACITY));
static UNINSTALLED_CONFIGS: LazyLock<CachedPublicConfig> = LazyLock::new(|| {
    let (site, app, theme, auth, oauth) = default_public_config_parts();
    encode_cached_public_config(false, site, app, theme, auth, oauth)
});

fn install_ctx(h: &HeaderMap, ip: &ClientIpInfo) -> InstallRequestContext {
    InstallRequestContext {
        remote_addr: ip.raw_remote_string(),
        x_forwarded_for: header_str(h, &HDR_XFF).unwrap_or("").into(),
        x_real_ip: header_str(h, &HDR_X_REAL_IP).unwrap_or("").into(),
    }
}

fn health_json(st: StatusCode, body: Value) -> Response {
    (st, axum::Json(ApiSuccessEnvelope::ok(body))).into_response()
}

async fn require_admin_perm_if_installed(
    state: &AppState,
    p: Option<&Principal>,
    required: &[&str],
) -> Result<(), ApiError> {
    if !state.is_installed() {
        return Ok(());
    }
    let p = p.ok_or_else(|| {
        ApiError(AppError::unauthorized(
            "UNAUTHORIZED",
            "authentication required",
        ))
    })?;
    ensure_ok(p.is_admin(), || {
        AppError::forbidden("FORBIDDEN", "administrator cookie session required")
    })?;
    if !required.is_empty()
        && let Some(svc) = state.services()
    {
        let perms = svc
            .governance
            .effective_admin_permissions(&p.user_id)
            .await?;
        ensure_ok(
            omi_svc_admin::has_any_admin_permission(&perms, required),
            || {
                AppError::forbidden(
                    "ADMIN_PERMISSION_DENIED",
                    format!(
                        "missing required admin permission: {}",
                        required.join(" or ")
                    ),
                )
            },
        )?;
    }
    Ok(())
}

fn apply_public_settings(
    snap: &SettingsSnapshot,
    site: &mut Value,
    app: &mut Value,
    auth: &mut Value,
) {
    if let Some(sm) = site.as_object_mut() {
        for (k, d) in [
            ("title", "Oh-My-Images"),
            ("subtitle", ""),
            ("logo", ""),
            ("url", ""),
            ("icp", ""),
        ] {
            sm.insert(k.into(), json!(snap.get_string("site", k, d)));
        }
        sm.insert(
            "description".into(),
            json!(first_non_empty(&[
                snap.get_string("site", "description", ""),
                snap.get_string("general", "description", ""),
            ])),
        );
        sm.insert(
            "timezone".into(),
            json!(snap.get_string("general", "timezone", "UTC")),
        );
    }
    if let Some(am) = app.as_object_mut() {
        for (k, d) in [
            ("admin_style", "comfortable"),
            ("default_color_mode", "dark"),
        ] {
            am.insert(k.into(), json!(snap.get_string("appearance", k, d)));
        }
        am.insert(
            "footer_text".into(),
            json!(first_non_empty(&[
                snap.get_string("appearance", "footer_text", ""),
                snap.get_string("site", "footer", ""),
            ])),
        );
        if let Some(raw_mc) = snap.get("appearance", "modular_config")
            && !raw_mc.is_null()
        {
            am.insert("modular_config".into(), raw_mc.clone());
        }
        if let Some(raw_fc) = snap.get("appearance", "footer_config")
            && !raw_fc.is_null()
            && let Ok(parsed) =
                serde_json::from_value::<omi_core::model::FooterConfig>(raw_fc.clone())
            && let Ok(clean) = omi_svc_admin::sanitize_footer_config(parsed)
            && !clean.is_empty()
            && let Ok(v) = serde_json::to_value(clean)
        {
            am.insert("footer_config".into(), v);
        }
    }
    if let Some(aum) = auth.as_object_mut() {
        for (k, d) in [
            ("allow_register", true),
            ("allow_guest_upload", false),
            ("allow_public_explore", true),
            ("require_email_verify", false),
            ("captcha_enabled", true),
        ] {
            aum.insert(k.into(), json!(snap.get_bool("auth", k, d)));
        }
        let exp_vis = snap.get_string("auth", "explore_visibility", "");
        let eff_exp_vis = if exp_vis.is_empty() {
            if snap.get_bool("auth", "allow_public_explore", true) {
                "public"
            } else {
                "off"
            }
        } else {
            exp_vis
        };
        aum.insert("explore_visibility".into(), json!(eff_exp_vis));
        aum.insert(
            "profile_visibility".into(),
            json!(snap.get_string("auth", "profile_visibility", "public")),
        );
        let sms = snap.get_bool("auth", "require_sms_verify", false)
            || snap.get_bool("auth", "require_phone_verify", false);
        aum.insert("require_sms_verify".into(), json!(sms));
        aum.insert("require_phone_verify".into(), json!(sms));
    }
}

#[derive(Debug, Deserialize)]
pub struct CheckDbReq {
    #[serde(flatten)]
    pub db: InstallDbParams,
    #[serde(default)]
    pub install_token: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct InstallSiteReq {
    pub title: String,
    pub name: String,
    pub subtitle: String,
    pub description: String,
    pub url: String,
    pub lakehouse_path: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct InstallAdminReq {
    pub username: String,
    pub email: String,
    pub password: String,
}

impl std::fmt::Debug for InstallAdminReq {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InstallAdminReq")
            .field("username", &self.username)
            .field("email", &self.email)
            .field("password", &"[REDACTED]")
            .finish()
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct InstallExecuteReq {
    pub install_token: String,
    pub db: InstallDbParams,
    pub site: InstallSiteReq,
    pub admin: InstallAdminReq,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct DriverSchemasQuery {
    pub category: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct VisualQrQuery {
    pub text: String,
    pub size: Option<u32>,
}

pub async fn livez(State(state): State<Arc<AppState>>) -> Response {
    health_json(
        StatusCode::OK,
        json!({ "status": "ok", "version": state.version() }),
    )
}

async fn probe_health_live(state: &AppState, installed: bool) -> HealthProbe {
    let mp = state.media_processor();
    let db_ok = match state.services() {
        Some(svc) => tokio::time::timeout(Duration::from_secs(2), svc.health.ping_db())
            .await
            .unwrap_or(false),
        None => false,
    };
    let media_req = mp.is_some() && state.media_required();
    let media_ok = mp
        .as_ref()
        .is_some_and(|m| m.health().status.eq_ignore_ascii_case("ok"));
    HealthProbe {
        installed,
        db_ok,
        media_ok,
        media_req,
    }
}

fn health_probe_response(state: &AppState, probe: HealthProbe, draining: bool) -> Response {
    let (st, text) = if probe.installed && (!probe.db_ok || (probe.media_req && !probe.media_ok)) {
        (StatusCode::SERVICE_UNAVAILABLE, "degraded")
    } else {
        (StatusCode::OK, "ok")
    };
    health_json(
        st,
        json!({
            "status": text,
            "version": state.version(),
            "installed": probe.installed,
            "draining": draining,
            "db_healthy": probe.db_ok,
            "media_healthy": probe.media_ok,
            "media_required": probe.media_req,
        }),
    )
}

pub async fn healthz(State(state): State<Arc<AppState>>) -> Response {
    let installed = state.is_installed();
    let draining = state.is_draining();
    let probe = probe_health_live(&state, installed).await;
    health_probe_response(&state, probe, draining)
}

pub async fn readyz(State(state): State<Arc<AppState>>) -> Response {
    let installed = state.is_installed();
    if state.is_draining() {
        return health_json(
            StatusCode::SERVICE_UNAVAILABLE,
            json!({
                "status": "draining",
                "version": state.version(),
                "installed": installed,
                "draining": true,
            }),
        );
    }
    let now = Instant::now();
    let cached = state
        .readyz_cache
        .read()
        .unwrap_or_else(|p| p.into_inner())
        .filter(|(ts, p)| {
            p.installed == installed && now.saturating_duration_since(*ts) < READYZ_CACHE_TTL
        })
        .map(|(_, p)| p);
    let probe = match cached {
        Some(p) => p,
        None => {
            let p = probe_health_live(&state, installed).await;
            *state
                .readyz_cache
                .write()
                .unwrap_or_else(|e| e.into_inner()) = Some((now, p));
            p
        }
    };
    health_probe_response(&state, probe, false)
}

pub async fn install_status(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    ClientIp(ip): ClientIp,
) -> Result<ApiOk<omi_svc_admin::InstallStatus>, ApiError> {
    ensure_ok(!st.check_installed_in_db().await, || {
        AppError::not_found("NOT_FOUND", "not found")
    })?;
    let cfg = st.env_config();
    let mp = st.media_processor();
    let status = st
        .installer()
        .status_with_host(
            &install_ctx(&headers, &ip),
            non_empty_opt(&cfg.database_url),
            mp.as_deref(),
            header_str(&headers, &header::HOST),
            non_empty_opt(&cfg.site_url),
        )
        .await?;
    Ok(ApiOk(status))
}

pub async fn install_check_db(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    ClientIp(ip): ClientIp,
    AppJson(req): AppJson<CheckDbReq>,
) -> Result<Response, ApiError> {
    ensure_ok(!st.check_installed_in_db().await, || {
        AppError::not_found("NOT_FOUND", "not found")
    })?;
    let ctx = install_ctx(&headers, &ip);
    let ht = header_str(&headers, &HDR_INSTALL_TOKEN);
    let bt = non_empty_opt(&req.install_token);
    st.installer().verify_install_token(&ctx, ht, bt)?;
    if !req.db.lakehouse_path.trim().is_empty() {
        let bases = st.env_config().lakehouse_allowed_bases();
        validate_lakehouse_path(&req.db.lakehouse_path, &bases)
            .map_err(|m| ApiError(AppError::validation_error(m)))?;
    }
    #[cfg(any(test, feature = "test-utils"))]
    if let Some(ov) = st.probe_db_override() {
        let mut db = req.db;
        ensure_ok(db.normalize(), || {
            AppError::validation_error("host, user, and database are required")
        })?;
        let dsn = build_postgres_dsn(
            &db.host,
            db.port,
            &db.user,
            &db.password,
            &db.database,
            &db.sslmode,
        );
        let lh = first_non_empty(&[
            &db.lakehouse_path,
            &st.env_config().lakehouse_path,
            "/var/lib/lakehouse",
        ]);
        let probe = ov(dsn, lh).await.map_err(|_| {
            ApiError(AppError::unprocessable(
                "DB_CONNECTION_FAILED",
                "unable to connect to PostgreSQL server with the provided credentials",
            ))
        })?;
        ensure_ok(
            probe.supported && validate_pg_version_num(probe.pg_version_num).is_ok(),
            || {
                AppError::unprocessable(
                    "UNSUPPORTED_PG_VERSION",
                    format!(
                        "PostgreSQL 18.0 or higher is required (detected PostgreSQL {})",
                        probe.pg_major
                    ),
                )
            },
        )?;
        return Ok(ok_json(probe));
    }
    Ok(ok_json(
        st.installer().check_db(&ctx, ht, bt, req.db).await?,
    ))
}

pub async fn install_execute(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    ClientIp(ip): ClientIp,
    AppJson(mut req): AppJson<InstallExecuteReq>,
) -> Result<Response, ApiError> {
    ensure_ok(!st.check_installed_in_db().await, || {
        AppError::not_found("NOT_FOUND", "not found")
    })?;
    let ctx = install_ctx(&headers, &ip);
    let ht = header_str(&headers, &HDR_INSTALL_TOKEN).map(str::to_string);
    let bt = non_empty_opt(&req.install_token).map(str::to_string);
    st.installer()
        .verify_install_token(&ctx, ht.as_deref(), bt.as_deref())?;
    ensure_ok(req.db.normalize(), || {
        AppError::validation_error("database host, user, and database are required")
    })?;
    req.admin.username = req.admin.username.trim().into();
    req.admin.email = req.admin.email.trim().into();
    ensure_ok(
        !req.admin.username.is_empty()
            && !req.admin.email.is_empty()
            && req.admin.password.len() >= 8,
        || {
            AppError::validation_error(
                "admin username, email, and password (min 8 chars) are required",
            )
        },
    )?;
    let cfg = st.env_config();
    let bases = cfg.lakehouse_allowed_bases();
    for raw_lh in [&req.site.lakehouse_path, &req.db.lakehouse_path] {
        if !raw_lh.trim().is_empty() {
            validate_lakehouse_path(raw_lh, &bases)
                .map_err(|m| ApiError(AppError::validation_error(m)))?;
        }
    }
    if !req.site.url.trim().is_empty() {
        validate_http_url_str(req.site.url.trim())
            .map_err(|m| ApiError(AppError::validation_error(format!("invalid site.url: {m}"))))?;
    }
    let params = ExecuteParams {
        host: req.db.host,
        port: req.db.port,
        user: req.db.user,
        password: req.db.password,
        database: req.db.database,
        sslmode: req.db.sslmode,
        enable_ducklake: req.db.enable_ducklake.unwrap_or(true),
        lakehouse_path: first_non_empty(&[
            &req.site.lakehouse_path,
            &req.db.lakehouse_path,
            &cfg.lakehouse_path,
            "/var/lib/lakehouse",
        ]),
        site_title: first_non_empty(&[&req.site.title, &req.site.name, "Oh-My-Images"]),
        site_subtitle: first_non_empty(&[&req.site.subtitle, &req.site.description]),
        site_url: req.site.url.trim().into(),
        admin_username: req.admin.username,
        admin_email: req.admin.email,
        admin_password: req.admin.password,
        data_dir: st.data_dir_path().to_string_lossy().into_owned(),
        env_file: first_non_empty(&[&cfg.env_file, &default_env_file()]),
        version: st.version().into(),
    };
    let (tx, rx) = mpsc::channel::<String>(32);
    let bg = Arc::clone(&st);
    tokio::spawn(async move {
        let te = tx.clone();
        let emit: omi_svc_admin::InstallProgressFn = Arc::new(move |step, pct, msg, inst| {
            te.try_send(
                json!({ "step": step, "percent": pct, "message": msg, "installed": inst })
                    .to_string(),
            )
            .ok();
        });
        let done = match bg
            .installer()
            .execute(&ctx, ht.as_deref(), bt.as_deref(), params, Some(emit))
            .await
        {
            Ok(res) => {
                bg.activate_installed(res).await;
                json!({ "step": "done", "percent": 100, "message": "Installation complete", "installed": true })
            }
            Err(err) => {
                json!({ "step": "error", "percent": 50, "message": err.message, "installed": false })
            }
        };
        tx.send(done.to_string()).await.ok();
    });
    let mut r = Sse::new(
        ReceiverStream::new(rx).map(|d| Ok::<Event, Infallible>(Event::default().data(d))),
    )
    .keep_alive(KeepAlive::default())
    .into_response();
    r.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    r.headers_mut().insert(
        header::HeaderName::from_static("x-accel-buffering"),
        HeaderValue::from_static("no"),
    );
    Ok(r)
}

fn default_public_config_parts() -> (Value, Value, Value, Value, Value) {
    (
        json!({ "title": "Oh-My-Images", "subtitle": "", "description": "", "logo": "", "url": "", "icp": "" }),
        json!({ "admin_style": "comfortable", "default_color_mode": "dark", "footer_text": "" }),
        json!({ "id": "modular", "name": "Dala Void Modular", "version": "2.0.0", "payload": {} }),
        json!({
            "allow_register": true,
            "allow_guest_upload": false,
            "allow_public_explore": true,
            "require_email_verify": false,
            "require_sms_verify": false,
            "require_phone_verify": false,
            "mail_enabled": false,
            "sms_enabled": false,
            "captcha_enabled": true,
            "captcha_provider": "base64",
        }),
        json!([]),
    )
}

#[derive(serde::Serialize)]
struct PublicConfigBase {
    installed: bool,
    site: Value,
    appearance: Value,
    theme: Value,
    auth: Value,
    oauth_providers: Value,
}

fn encode_cached_public_config(
    installed: bool,
    site: Value,
    appearance: Value,
    theme: Value,
    auth: Value,
    oauth_providers: Value,
) -> CachedPublicConfig {
    let base = ApiSuccessEnvelope::ok(PublicConfigBase {
        installed,
        site,
        appearance,
        theme,
        auth,
        oauth_providers,
    });
    let mut raw = serde_json::to_vec(&base)
        .unwrap_or_else(|_| b"{\"status\":\"success\",\"message\":\"ok\",\"data\":{}}".to_vec());
    if raw.ends_with(b"}}") {
        raw.truncate(raw.len() - 2);
    }
    raw.extend_from_slice(b",\"user\":");
    let prefix = Bytes::from(raw);
    let mut anon = Vec::with_capacity(prefix.len() + 6);
    anon.extend_from_slice(&prefix);
    anon.extend_from_slice(b"null}}");
    let etag = HeaderValue::from_str(&format!("\"cfg-{:016x}\"", fnv1a_64(&anon)))
        .unwrap_or_else(|_| HeaderValue::from_static("\"cfg-0\""));
    CachedPublicConfig {
        prefix,
        anon_json: Bytes::from(anon),
        etag,
    }
}

async fn build_cached_public_config(svc: &AppServices) -> CachedPublicConfig {
    let (mut site, mut app, theme, mut auth, mut oauth) = default_public_config_parts();
    let (snap, meta_res, home_layout_res, pricing_layout_res, custom_slugs_res) = tokio::join!(
        svc.settings.snapshot(),
        svc.health.load_public_runtime_meta_arc(svc.cipher.as_ref()),
        svc.appearance.get_layout("home"),
        svc.appearance.get_layout("pricing"),
        svc.appearance.list_published_custom_slugs(),
    );
    apply_public_settings(&snap, &mut site, &mut app, &mut auth);
    if let Some(am) = app.as_object_mut() {
        let home_blocks = home_layout_res
            .ok()
            .filter(|l| l.published_blocks.is_array())
            .map(|l| l.published_blocks)
            .unwrap_or_else(|| json!([]));
        am.insert("published_home_blocks".into(), home_blocks);
        let pricing_blocks = pricing_layout_res
            .ok()
            .filter(|l| l.published_blocks.is_array())
            .map(|l| l.published_blocks)
            .unwrap_or_else(|| json!([]));
        am.insert("published_pricing_blocks".into(), pricing_blocks);
        if let Ok(slugs) = custom_slugs_res {
            am.insert("published_custom_layout_slugs".into(), json!(slugs));
        }
    }
    // SSOT: legacy `themes` table (`meta.0`) no longer overrides `appearance.modular_config` or `published_home_blocks`.
    if let Ok(meta) = meta_res {
        if let Ok(v) = serde_json::to_value(&meta.1) {
            oauth = v;
        }
        if let Some(m) = auth.as_object_mut() {
            m.insert("mail_enabled".into(), json!(meta.2));
            m.insert("sms_enabled".into(), json!(meta.3));
        }
    }
    encode_cached_public_config(true, site, app, theme, auth, oauth)
}

fn anon_config_response(headers: &HeaderMap, cfg: &CachedPublicConfig) -> Response {
    if if_none_match_matches(headers, cfg.etag.as_bytes()) {
        let mut r = StatusCode::NOT_MODIFIED.into_response();
        let h = r.headers_mut();
        h.insert(header::ETAG, cfg.etag.clone());
        h.insert(header::CACHE_CONTROL, CC_CONFIG_PRIVATE.clone());
        return r;
    }
    let mut r = Response::new(Body::from(cfg.anon_json.clone()));
    let h = r.headers_mut();
    h.insert(header::CONTENT_TYPE, CT_JSON.clone());
    h.insert(header::ETAG, cfg.etag.clone());
    h.insert(header::CACHE_CONTROL, CC_CONFIG_PRIVATE.clone());
    r
}

pub async fn public_configs(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    principal: Option<AuthUser>,
) -> Response {
    if !state.is_installed() {
        return anon_config_response(&headers, &UNINSTALLED_CONFIGS);
    }
    let svc_owned;
    let svc_ref = match state.services_ref() {
        Some(s) => Some(s),
        None => {
            svc_owned = state.services();
            svc_owned.as_deref()
        }
    };
    let Some(svc) = svc_ref else {
        let (mut site, mut app, theme, mut auth, oauth) = default_public_config_parts();
        if let Some(st) = state.settings() {
            let snap = st.snapshot().await;
            apply_public_settings(&snap, &mut site, &mut app, &mut auth);
        }
        let cfg = encode_cached_public_config(true, site, app, theme, auth, oauth);
        return anon_config_response(&headers, &cfg);
    };
    let Some(AuthUser(p)) = principal else {
        let cfg = match svc
            .public_config_cache
            .get_or_load(false, || async {
                Ok::<_, Infallible>(build_cached_public_config(svc).await)
            })
            .await
        {
            Ok(c) => c,
            Err(never) => match never {},
        };
        return anon_config_response(&headers, &cfg);
    };
    let (cfg_res, prof_res) = tokio::join!(
        svc.public_config_cache.get_or_load(false, || async {
            Ok::<_, Infallible>(build_cached_public_config(svc).await)
        }),
        build_user_profile(svc, &p.user_id),
    );
    let cfg = match cfg_res {
        Ok(c) => c,
        Err(never) => match never {},
    };
    let body = match prof_res
        .ok()
        .map(|mut u| {
            if let Some(obj) = u.as_object_mut() {
                if let Some(ref imp) = p.impersonated_by {
                    obj.insert("impersonated_by".into(), json!(imp));
                    obj.remove("admin_permissions");
                } else if !p.is_admin() {
                    obj.remove("admin_permissions");
                }
            }
            u
        })
        .and_then(|u| serde_json::to_vec(&u).ok())
    {
        Some(ub) => {
            let mut out = Vec::with_capacity(cfg.prefix.len() + ub.len() + 2);
            out.extend_from_slice(&cfg.prefix);
            out.extend_from_slice(&ub);
            out.extend_from_slice(b"}}");
            Bytes::from(out)
        }
        None => cfg.anon_json.clone(),
    };
    let mut r = Response::new(Body::from(body));
    let h = r.headers_mut();
    h.insert(header::CONTENT_TYPE, CT_JSON.clone());
    h.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-store"),
    );
    r
}

async fn load_stats(state: &AppState) -> Result<omi_svc_media::PublicStats, ApiError> {
    match state.services() {
        Some(svc) => Ok(svc.photos.public_stats().await?),
        None => Ok(Default::default()),
    }
}

pub async fn public_stat_all(
    State(st): State<Arc<AppState>>,
    req: Request,
) -> Result<Response, ApiError> {
    let svc_owned;
    let svc_ref = match st.services_ref() {
        Some(s) => Some(s),
        None => {
            svc_owned = st.services();
            svc_owned.as_deref()
        }
    };
    let Some(svc) = svc_ref else {
        return Ok(ok_json(omi_svc_media::PublicStats::default()));
    };
    let (json_bytes, etag) = svc.photos.public_stats_json().await?;
    let etag_val = HeaderValue::from_str(&etag).ok();
    if if_none_match_matches(req.headers(), etag.as_bytes()) {
        let mut r = StatusCode::NOT_MODIFIED.into_response();
        if let Some(ev) = etag_val {
            r.headers_mut().insert(header::ETAG, ev);
        }
        return Ok(r);
    }
    let mut r = Response::new(Body::from(json_bytes));
    let h = r.headers_mut();
    h.insert(header::CONTENT_TYPE, CT_JSON.clone());
    if let Some(ev) = etag_val {
        h.insert(header::ETAG, ev);
    }
    Ok(r)
}

pub async fn public_stat_key(
    State(st): State<Arc<AppState>>,
    Path(key): Path<String>,
) -> Result<ApiOk<Value>, ApiError> {
    let k = key.trim();
    let pick: fn(&omi_svc_media::PublicStats) -> i64 = match k {
        "photos" | "total_photos" => |s| s.total_photos,
        "public_photos" => |s| s.public_photos,
        "users" | "total_users" => |s| s.total_users,
        "albums" | "total_albums" => |s| s.total_albums,
        "storage" | "total_storage_bytes" | "total_bytes" => |s| s.total_bytes,
        "today" | "today_uploads" => |s| s.today_uploads,
        _ => {
            return Err(ApiError(AppError::not_found(
                "UNKNOWN_STAT_KEY",
                "unknown stat key",
            )));
        }
    };
    let s = load_stats(&st).await?;
    Ok(ApiOk(json!({ "key": k, "value": pick(&s) })))
}

pub async fn user_allowed_storages_list(
    state: &AppState,
    p: Option<&Principal>,
) -> Result<Vec<AvailableStorageItem>, ApiError> {
    let svc = require_services(state)?;
    let Some(p) = p else {
        return Ok(Vec::new());
    };
    let Ok(pol) = svc.evaluator.resolve_for_user(&p.user_id).await else {
        return Ok(Vec::new());
    };
    let (Some(ad), true) = (&svc.admin_storages, !pol.allowed_storage_ids.is_empty()) else {
        return Ok(Vec::new());
    };
    Ok(ad.list_available_for_ids(&pol.allowed_storage_ids).await?)
}

pub async fn list_storages(
    State(st): State<Arc<AppState>>,
    principal: Option<AuthUser>,
) -> Result<ApiOk<Vec<AvailableStorageItem>>, ApiError> {
    let p = principal.as_ref().map(|AuthUser(u)| u.as_ref());
    Ok(ApiOk(user_allowed_storages_list(&st, p).await?))
}

pub async fn storage_schemas(
    State(st): State<Arc<AppState>>,
    principal: Option<AuthUser>,
) -> Result<Response, ApiError> {
    require_admin_perm_if_installed(
        &st,
        principal.as_ref().map(|AuthUser(u)| u.as_ref()),
        &["storages:manage"],
    )
    .await?;
    Ok(ok_json(omi_storage::cached_schemas()))
}

pub async fn driver_schemas(
    State(st): State<Arc<AppState>>,
    principal: Option<AuthUser>,
    Query(q): Query<DriverSchemasQuery>,
) -> Result<Response, ApiError> {
    require_admin_perm_if_installed(
        &st,
        principal.as_ref().map(|AuthUser(u)| u.as_ref()),
        &["drivers:manage"],
    )
    .await?;
    let all = omi_drivers::registry::driver_schemas();
    let cat = q.category.trim();
    if !cat.is_empty() {
        return all.get(cat).map(ok_json).ok_or_else(|| {
            ApiError(AppError::not_found(
                "UNKNOWN_CATEGORY",
                "unknown driver category",
            ))
        });
    }
    Ok(ok_json(all))
}

fn is_safe_rel_segment(s: &str) -> bool {
    !s.is_empty()
        && !s.contains("..")
        && !s.contains('\\')
        && !s.bytes().any(|b| b < 0x20 || b == 0x7f)
        && std::path::Path::new(s)
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
}

fn has_encoded_path_sep(raw: &str) -> bool {
    let b = raw.as_bytes();
    b.windows(3).any(|w| {
        w[0] == b'%'
            && (w[1..].eq_ignore_ascii_case(b"2f")
                || w[1..].eq_ignore_ascii_case(b"5c")
                || w[1..] == *b"00")
    })
}

fn encode_rel_uri_path(rel: &std::path::Path) -> Option<String> {
    let mut out = String::new();
    for (idx, comp) in rel.components().enumerate() {
        let Component::Normal(seg) = comp else {
            return None;
        };
        let s = seg.to_str()?;
        if idx > 0 {
            out.push('/');
        }
        for &byte in s.as_bytes() {
            if byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'~' | b'-') {
                out.push(byte as char);
            } else {
                write!(out, "%{byte:02X}").ok();
            }
        }
    }
    (!out.is_empty()).then_some(out)
}

pub async fn serve_theme_asset(
    State(state): State<Arc<AppState>>,
    Path((tid, path)): Path<(String, String)>,
    req: Request,
) -> Response {
    if has_encoded_path_sep(req.uri().path()) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let tid = tid.trim();
    let rel = path.trim_start_matches('/');
    if !omi_svc_admin::is_valid_theme_id(tid) || !is_safe_rel_segment(rel) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let theme_dir = state.data_dir_path().join("themes").join(tid);
    let Ok(base) = tokio::fs::canonicalize(&theme_dir).await else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Ok(full) = tokio::fs::canonicalize(base.join(rel)).await else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Ok(rel_canon_p) = full.strip_prefix(&base) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if !tokio::fs::metadata(&full).await.is_ok_and(|m| m.is_file()) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let Some(rel_canon) = encode_rel_uri_path(rel_canon_p) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Some(mut r) = serve_dir_file(&base, &rel_canon, req.method(), req.headers()).await else {
        return StatusCode::NOT_FOUND.into_response();
    };
    apply_media_isolation_headers(r.headers_mut(), "cross-origin");
    r
}

fn qr_etag_bytes<'a>(buf: &'a mut [u8; 36], size: u32, text: &str) -> &'a [u8] {
    let h1 = fnv1a_64(text.as_bytes());
    let mut rev = [0u8; 135];
    rev[..4].copy_from_slice(&size.to_le_bytes());
    rev[4] = text.len() as u8;
    for (d, &s) in rev[5..5 + text.len()]
        .iter_mut()
        .zip(text.as_bytes().iter().rev())
    {
        *d = s;
    }
    let h2 = fnv1a_64(&rev[..5 + text.len()]) as u32;
    let mut cur = std::io::Cursor::new(&mut buf[..]);
    write!(cur, "\"q1-{size}-{h1:016x}{h2:08x}\"").ok();
    let len = cur.position() as usize;
    &buf[..len]
}

pub async fn serve_qr_visual(
    State(state): State<Arc<AppState>>,
    Query(q): Query<VisualQrQuery>,
    req: Request,
) -> Result<Response, ApiError> {
    let text = q.text.trim();
    if text.is_empty() || text.len() > 130 {
        return Err(ApiError(AppError::bad_request(
            "INVALID_QR_TEXT",
            "QR text must be 1..=130 bytes",
        )));
    }
    let size = q.size.unwrap_or(256).clamp(64, 1024);
    let mut et_buf = [0u8; 36];
    let et_bytes = qr_etag_bytes(&mut et_buf, size, text);
    let etag_val =
        HeaderValue::from_bytes(et_bytes).unwrap_or_else(|_| HeaderValue::from_static("\"q1-0\""));
    if if_none_match_matches(req.headers(), et_bytes) {
        let mut r = StatusCode::NOT_MODIFIED.into_response();
        let h = r.headers_mut();
        h.insert(header::ETAG, etag_val);
        h.insert(header::CACHE_CONTROL, CC_QR_IMMUTABLE.clone());
        return Ok(r);
    }

    let mut key_buf = [0u8; 144];
    let key_str = {
        let mut cur = std::io::Cursor::new(&mut key_buf[..]);
        write!(cur, "{size}\0{text}").ok();
        let len = cur.position() as usize;
        std::str::from_utf8(&key_buf[..len]).unwrap_or("")
    };
    let data = if let Some(hit) = (!key_str.is_empty())
        .then(|| QR_CACHE.get(key_str))
        .flatten()
    {
        hit
    } else {
        let ip_s = req
            .extensions()
            .get::<ClientIpInfo>()
            .map(ClientIpInfo::ip_string)
            .unwrap_or_default();
        ensure_ok(state.rate_limiter().allow_qr(&ip_s), || {
            AppError::too_many_requests(
                "TOO_MANY_REQUESTS",
                "too many QR generation requests, please try again later",
            )
        })?;
        let text_owned = text.to_string();
        let png = tokio::task::spawn_blocking(move || {
            omi_media::visuals::render_qr_png(&text_owned, size)
        })
        .await
        .map_err(|_| ApiError(AppError::internal("QR_RENDER_FAILED", "QR task failed")))?
        .map_err(|msg| ApiError(AppError::bad_request("INVALID_QR_TEXT", msg)))?;
        let bytes = Bytes::from(png);
        if !key_str.is_empty() {
            QR_CACHE.insert(Box::from(key_str), bytes.clone());
        }
        bytes
    };

    let len = HeaderValue::from(data.len() as u64);
    let mut r = Response::new(Body::from(data));
    let h = r.headers_mut();
    h.reserve(6);
    h.insert(header::CONTENT_TYPE, CT_PNG.clone());
    h.insert(header::CONTENT_LENGTH, len);
    h.insert(header::ETAG, etag_val);
    h.insert(header::CACHE_CONTROL, CC_QR_IMMUTABLE.clone());
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    Ok(r)
}
