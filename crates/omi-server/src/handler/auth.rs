use axum::body::Bytes;
use chrono::{DateTime, Utc};
use omi_core::model::{OAuthIdentity, PersonalAccessToken};
use omi_svc_media::auth::normalize_target;
use omi_svc_media::{OAuthCompleteRequest, OAuthService, RegisterRequest};

use super::OAUTH_STATE_COOKIE_NAME;
use super::prelude::*;
use crate::middleware::SESSION_COOKIE_NAME;

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct ContactCodeReq {
    pub target: String,
    pub email: String,
    pub phone: String,
    pub event: String,
    pub code: String,
    pub new_password: String,
    pub password: String,
    pub captcha_key: String,
    pub captcha_code: String,
}

impl std::fmt::Debug for ContactCodeReq {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ContactCodeReq")
            .field("target", &self.target)
            .field("email", &self.email)
            .field("phone", &self.phone)
            .field("event", &self.event)
            .field("code", &self.code)
            .field("new_password", &"[REDACTED]")
            .field("password", &"[REDACTED]")
            .field("captcha_key", &self.captcha_key)
            .field("captcha_code", &self.captcha_code)
            .finish()
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct LoginReq {
    pub account: String,
    pub email: String,
    pub username: String,
    pub password: String,
    pub totp_code: String,
    pub captcha_key: String,
    pub captcha_code: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct RegisterPayload {
    #[serde(flatten)]
    pub req: RegisterRequest,
    pub referral_code: String,
}

impl std::fmt::Debug for LoginReq {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LoginReq")
            .field("account", &self.account)
            .field("email", &self.email)
            .field("username", &self.username)
            .field("password", &"[REDACTED]")
            .field("captcha_key", &self.captcha_key)
            .field("captcha_code", &self.captcha_code)
            .finish()
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct ChangePasswordReq {
    pub old_password: String,
    pub new_password: String,
}

impl std::fmt::Debug for ChangePasswordReq {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChangePasswordReq")
            .field("old_password", &"[REDACTED]")
            .field("new_password", &"[REDACTED]")
            .finish()
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct LogoutPayload {
    pub all_devices: bool,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct UpdateProfileReq {
    pub nickname: String,
    pub bio: String,
    pub avatar_key: String,
    pub background_key: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct CreateTokenReq {
    pub name: String,
    pub abilities: Vec<String>,
    pub expires_at: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct OAuthRedirectQuery {
    pub mode: String,
    pub return_to: String,
    #[serde(rename = "type")]
    pub login_type: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct OAuthCallbackQuery {
    pub error: String,
    pub error_description: String,
    pub state: String,
    pub code: String,
}

fn pick_contact(ch: &str, r: &ContactCodeReq) -> String {
    first_non_empty(&[&r.target, if ch == "mail" { &r.email } else { &r.phone }])
}

fn require_oauth(svc: &AppServices) -> Result<&Arc<OAuthService>, ApiError> {
    require_opt(&svc.oauth, AppError::oauth_driver_not_found)
}

fn oauth_ui(h: HeaderMap, params: &[(&str, &str)]) -> Response {
    let mut s = url::form_urlencoded::Serializer::new(String::new());
    for (k, v) in params {
        s.append_pair(k, v);
    }
    redirect_302(&format!("/oauth/callback?{}", s.finish()), Some(h))
}

async fn start_oauth_flow(
    ctx: ReqCtx<'_>,
    svc: &AppServices,
    (id, mode, uid, ret_to, login_type): (&str, &str, &str, &str, Option<&str>),
) -> Result<(String, HeaderMap), ApiError> {
    let prov = match svc.admin_drivers {
        Some(ref ad) => ad.lookup_enabled_oauth_provider(id).await,
        None => String::new(),
    };
    let base = resolve_request_base_url(ctx.0, ctx.1, Some(ctx.2)).await;
    let sub = if prov.eq_ignore_ascii_case("rainbow") {
        "rainbow/"
    } else {
        ""
    };
    let cb = format!("{base}/api/v1/oauth/{sub}callback");
    let (url, tok) = require_oauth(svc)?
        .start_redirect_with_type(id, mode, uid, ret_to, &cb, login_type)
        .await?;
    let mut rh = HeaderMap::new();
    set_cookie_on(ctx, &mut rh, OAUTH_STATE_COOKIE_NAME, &tok, 600).await;
    Ok((url, rh))
}

async fn send_contact_code(
    st: &AppState,
    svc: &AppServices,
    ch: &str,
    req: ContactCodeReq,
) -> Result<ApiOk<Value>, ApiError> {
    let norm = normalize_target(&pick_contact(ch, &req));
    ensure_ok(!norm.is_empty(), || {
        AppError::validation_error("target is required")
    })?;
    svc.auth
        .verify_captcha(&req.captcha_key, &req.captcha_code)?;
    ensure_ok(
        st.rate_limiter().allow_send_code(&norm),
        AppError::code_cooldown,
    )?;
    svc.auth
        .send_verify_code_verified(ch, &norm, &first_non_empty(&[&req.event, "register"]))
        .await?;
    Ok(ApiOk(json!({ "sent": true })))
}

async fn reset_password_via(
    st: &AppState,
    svc: &AppServices,
    ip: &ClientIpInfo,
    ch: &str,
    req: ContactCodeReq,
) -> Result<ApiOk<Value>, ApiError> {
    ensure_ok(
        st.rate_limiter().allow_reset_password(&ip.ip_string()),
        || AppError::too_many_requests("TOO_MANY_REQUESTS", "too many password reset requests"),
    )?;
    let n = svc
        .auth
        .reset_password_by_code(
            ch,
            &pick_contact(ch, &req),
            &req.code,
            &first_non_empty(&[&req.new_password, &req.password]),
        )
        .await?;
    Ok(ApiOk(json!({ "reset": true, "revoked_tokens": n })))
}

async fn bind_contact_via(
    svc: &AppServices,
    p: &Principal,
    ch: &str,
    req: ContactCodeReq,
) -> Result<ApiOk<Value>, ApiError> {
    svc.auth
        .bind_contact(&p.user_id, ch, &pick_contact(ch, &req), &req.code)
        .await?;
    Ok(ApiOk(json!({ "bound": true })))
}

pub async fn send_mail_code(
    State(st): State<Arc<AppState>>,
    Services(svc): Services,
    AppJson(req): AppJson<ContactCodeReq>,
) -> Result<ApiOk<Value>, ApiError> {
    send_contact_code(&st, &svc, "mail", req).await
}

pub async fn reset_password_mail(
    State(st): State<Arc<AppState>>,
    Services(svc): Services,
    ClientIp(ip): ClientIp,
    AppJson(req): AppJson<ContactCodeReq>,
) -> Result<ApiOk<Value>, ApiError> {
    reset_password_via(&st, &svc, &ip, "mail", req).await
}

pub async fn bind_email(
    Services(svc): Services,
    AuthUser(p): AuthUser,
    AppJson(req): AppJson<ContactCodeReq>,
) -> Result<ApiOk<Value>, ApiError> {
    ensure_ok(!p.is_impersonating(), AppError::impersonation_forbidden)?;
    bind_contact_via(&svc, &p, "mail", req).await
}

pub async fn send_sms_code(
    State(st): State<Arc<AppState>>,
    Services(svc): Services,
    AppJson(req): AppJson<ContactCodeReq>,
) -> Result<ApiOk<Value>, ApiError> {
    send_contact_code(&st, &svc, "sms", req).await
}

pub async fn reset_password_sms(
    State(st): State<Arc<AppState>>,
    Services(svc): Services,
    ClientIp(ip): ClientIp,
    AppJson(req): AppJson<ContactCodeReq>,
) -> Result<ApiOk<Value>, ApiError> {
    reset_password_via(&st, &svc, &ip, "sms", req).await
}

pub async fn bind_phone(
    Services(svc): Services,
    AuthUser(p): AuthUser,
    AppJson(req): AppJson<ContactCodeReq>,
) -> Result<ApiOk<Value>, ApiError> {
    ensure_ok(!p.is_impersonating(), AppError::impersonation_forbidden)?;
    bind_contact_via(&svc, &p, "sms", req).await
}

pub async fn generate_captcha(
    State(st): State<Arc<AppState>>,
    ClientIp(ip): ClientIp,
) -> Result<ApiOk<Value>, ApiError> {
    ensure_ok(st.rate_limiter().allow_captcha(&ip.ip_string()), || {
        AppError::too_many_requests(
            "TOO_MANY_REQUESTS",
            "too many captcha requests, please try again later",
        )
    })?;
    let (key, img) = require_services(&st)?.auth.generate_captcha().await?;
    Ok(ApiOk(json!({ "captcha_key": key, "image_base64": img })))
}

pub async fn login(
    State(st): State<Arc<AppState>>,
    Services(svc): Services,
    headers: HeaderMap,
    ClientIp(ip): ClientIp,
    AppJson(req): AppJson<LoginReq>,
) -> Result<Response, ApiError> {
    let acct = first_non_empty(&[&req.account, &req.email, &req.username]);
    let u = verify_login_with_lockout(
        &st,
        &svc,
        &ip,
        &acct,
        &req.password,
        &req.captcha_key,
        &req.captcha_code,
        true,
    )
    .await?;
    let ua = header_str(&headers, &header::USER_AGENT).unwrap_or("");
    if svc
        .account_security
        .totp_status(&u.id)
        .await
        .is_ok_and(|s| s.enabled)
    {
        let totp_key = format!("totp:{}", u.id);
        let too_many_totp = || {
            AppError::too_many_requests(
                "TOO_MANY_REQUESTS",
                "too many two-factor authentication attempts, please try again later",
            )
        };
        if req.totp_code.trim().is_empty() {
            return Err(ApiError(AppError::unauthorized(
                "TOTP_REQUIRED",
                "two-factor authentication code is required",
            )));
        }
        let totp_guard = svc
            .security
            .try_begin_auth_attempt(&totp_key)
            .map_err(|_| ApiError(too_many_totp()))?;
        match svc
            .account_security
            .verify_totp_or_recovery(&u.id, &req.totp_code)
            .await
        {
            Ok(true) => {
                totp_guard.succeed();
            }
            Ok(false) => {
                let _ = totp_guard.fail();
                svc.account_security
                    .record_login(&u.id, ip.ip_addr, ua, "password_totp", false)
                    .await;
                return Err(ApiError(AppError::unauthorized(
                    "INVALID_TOTP_CODE",
                    "invalid two-factor authentication or recovery code",
                )));
            }
            Err(e) => {
                totp_guard.release();
                return Err(ApiError(e));
            }
        }
    }
    svc.account_security
        .record_login(&u.id, ip.ip_addr, ua, "password", true)
        .await;
    let user_val = super::user_with_admin_perms(&svc, &u).await;
    session_json_response(
        StatusCode::OK,
        (&st, &headers, &ip),
        &svc,
        &u,
        json!({ "user": user_val }),
    )
    .await
}

pub async fn register(
    State(st): State<Arc<AppState>>,
    Services(svc): Services,
    headers: HeaderMap,
    ClientIp(ip): ClientIp,
    AppJson(payload): AppJson<RegisterPayload>,
) -> Result<Response, ApiError> {
    let ref_code = payload.referral_code.trim().to_string();
    let u = svc.auth.register(payload.req).await?;
    if !ref_code.is_empty()
        && let Err(e) = svc
            .governance
            .record_referral_signup(&ref_code, &u.id, 7, 512 << 20)
            .await
    {
        tracing::warn!(user_id = %u.id, err = %e, "record referral signup failed");
    }
    session_json_response(
        StatusCode::CREATED,
        (&st, &headers, &ip),
        &svc,
        &u,
        json!({ "user": u }),
    )
    .await
}

pub async fn logout(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    ClientIp(ip): ClientIp,
    principal: Option<AuthUser>,
    body: Bytes,
) -> Result<Response, ApiError> {
    let req: LogoutPayload = parse_optional_json(&body);
    // CE-A7 / H03: await DB-persisted + pg_notify logout BEFORE returning HTTP 200.
    // Propagate revocation errors honestly instead of swallowing them.
    if let Some(AuthUser(u)) = principal {
        let svc = st.services().ok_or_else(AppError::not_installed)?;
        let (sid, exp) = u.session_cookie().unwrap_or(("", None));
        svc.auth
            .logout(&u.user_id, sid, exp, req.all_devices)
            .await?;
    } else if req.all_devices {
        return Err(ApiError(AppError::unauthorized(
            "UNAUTHORIZED",
            "authentication required to revoke all devices",
        )));
    }
    let mut rh = HeaderMap::new();
    set_cookie_on((&st, &headers, &ip), &mut rh, SESSION_COOKIE_NAME, "", -1).await;
    Ok(ok_json_with_headers(
        StatusCode::OK,
        rh,
        json!({ "logged_out": true, "all_devices": req.all_devices }),
    ))
}

pub async fn oauth_redirect(
    State(st): State<Arc<AppState>>,
    Services(svc): Services,
    Path(id): Path<String>,
    Query(q): Query<OAuthRedirectQuery>,
    headers: HeaderMap,
    ClientIp(ip): ClientIp,
    principal: Option<AuthUser>,
) -> Result<Response, ApiError> {
    let (mut mode, mut uid) = ("login", String::new());
    if q.mode.trim().eq_ignore_ascii_case("bind") {
        let Some(AuthUser(u)) = principal else {
            return Err(ApiError(AppError::unauthorized(
                "UNAUTHORIZED",
                "authentication required to bind a third-party account",
            )));
        };
        ensure_ok(u.is_cookie(), || {
            AppError::forbidden(
                "SESSION_REQUIRED",
                "interactive browser cookie session is required to bind a third-party account",
            )
        })?;
        mode = "bind";
        uid = u.user_id.clone();
    }
    let (url, rh) = start_oauth_flow(
        (&st, &headers, &ip),
        &svc,
        (&id, mode, &uid, &q.return_to, non_empty_opt(&q.login_type)),
    )
    .await?;
    Ok(redirect_302(&url, Some(rh)))
}

pub async fn oauth_callback(
    State(st): State<Arc<AppState>>,
    Services(svc): Services,
    Query(q): Query<OAuthCallbackQuery>,
    headers: HeaderMap,
    ClientIp(ip): ClientIp,
) -> Result<Response, ApiError> {
    let oa = require_oauth(&svc)?;
    let st_cookie = get_cookie_str(&headers, OAUTH_STATE_COOKIE_NAME).unwrap_or("");
    let mut rh = HeaderMap::new();
    set_cookie_on(
        (&st, &headers, &ip),
        &mut rh,
        OAUTH_STATE_COOKIE_NAME,
        "",
        -1,
    )
    .await;
    let err_param = q.error.trim();
    if !err_param.is_empty() {
        let msg = first_non_empty(&[&q.error_description, err_param]);
        return Ok(oauth_ui(rh, &[("status", "error"), ("message", &msg)]));
    }
    let out = match oa.handle_callback(&q.state, st_cookie, &q.code).await {
        Ok(o) => o,
        Err(e) => {
            let msg = match e.code.as_str() {
                "INVALID_OAUTH_STATE" => "invalid or expired OAuth state parameter",
                "OAUTH_ALREADY_BOUND" => "this third-party account is already bound",
                "ACCOUNT_FROZEN" => "user account is suspended",
                "OAUTH_MISSING_UID" => "identity provider did not return a user identifier",
                _ => "third-party authentication failed",
            };
            return Ok(oauth_ui(rh, &[("status", "error"), ("message", msg)]));
        }
    };
    let mut params = vec![("status", out.status.as_str())];
    if !out.driver_id.is_empty() {
        params.push(("driver_id", &out.driver_id));
    }
    if !out.provider.is_empty() {
        params.push(("provider", &out.provider));
    }
    match out.status.as_str() {
        "success" => {
            if let Some(ref u) = out.user
                && set_session_cookies((&st, &headers, &ip), &mut rh, &svc, u)
                    .await
                    .is_err()
            {
                return Ok(oauth_ui(
                    rh,
                    &[
                        ("status", "error"),
                        ("message", "failed to issue user session"),
                    ],
                ));
            }
        }
        "bound" => {}
        "pending_bind" => params.push(("ticket", &out.ticket)),
        _ => {
            return Ok(oauth_ui(
                rh,
                &[
                    ("status", "error"),
                    ("message", "unexpected OAuth callback outcome"),
                ],
            ));
        }
    }
    Ok(oauth_ui(rh, &params))
}

pub async fn oauth_complete(
    State(st): State<Arc<AppState>>,
    Services(svc): Services,
    headers: HeaderMap,
    ClientIp(ip): ClientIp,
    AppJson(req): AppJson<OAuthCompleteRequest>,
) -> Result<Response, ApiError> {
    let too_many = || {
        AppError::too_many_requests(
            "TOO_MANY_REQUESTS",
            "too many password bind attempts, please try again later",
        )
    };
    let is_bind = req.action.trim().eq_ignore_ascii_case("bind");
    let acct_k = if is_bind {
        req.account.trim().to_ascii_lowercase()
    } else {
        String::new()
    };
    if is_bind {
        ensure_ok(
            st.rate_limiter().allow_login(&ip.ip_string(), &acct_k),
            too_many,
        )?;
    }
    let oa = require_oauth(&svc)?;
    let guards = if is_bind {
        let acct_guard = if acct_k.is_empty() {
            None
        } else {
            Some(
                svc.security
                    .try_begin_auth_attempt(&acct_k)
                    .map_err(|_| ApiError(too_many()))?,
            )
        };
        let bk = format!("oauth_bind:{acct_k}");
        let bind_guard = match svc.security.try_begin_auth_attempt(&bk) {
            Ok(g) => g,
            Err(_) => {
                if let Some(g) = acct_guard {
                    g.release();
                }
                return Err(ApiError(too_many()));
            }
        };
        Some((acct_guard, bind_guard))
    } else {
        None
    };
    let u = match oa.complete_pending_bind(req).await {
        Ok(u) => {
            if let Some((acct_guard, bind_guard)) = guards {
                let uk = format!("uid:{}", u.id);
                if svc.security.check_lockout(&uk).locked {
                    bind_guard.release();
                    if let Some(g) = acct_guard {
                        g.release();
                    }
                    return Err(ApiError(too_many()));
                }
                bind_guard.succeed();
                if let Some(g) = acct_guard {
                    g.succeed();
                }
                svc.security.clear_auth_failures(&uk);
            }
            u
        }
        Err(e)
            if is_bind
                && matches!(e.code.as_str(), "INVALID_CREDENTIALS" | "OAUTH_BIND_LOCKED") =>
        {
            if let Some((acct_guard, bind_guard)) = guards {
                let _ = bind_guard.fail();
                if let Some(g) = acct_guard {
                    let _ = g.fail();
                }
            }
            return Err(ApiError(e));
        }
        Err(e) => {
            if let Some((acct_guard, bind_guard)) = guards {
                bind_guard.release();
                if let Some(g) = acct_guard {
                    g.release();
                }
            }
            return Err(ApiError(e));
        }
    };
    let user_val = super::user_with_admin_perms(&svc, &u).await;
    session_json_response(
        StatusCode::OK,
        (&st, &headers, &ip),
        &svc,
        &u,
        json!({ "user": user_val }),
    )
    .await
}

pub async fn oauth_list_binds(
    Services(svc): Services,
    AuthUser(p): AuthUser,
) -> Result<ApiOk<Vec<OAuthIdentity>>, ApiError> {
    Ok(ApiOk(
        require_oauth(&svc)?.list_user_binds(&p.user_id).await?,
    ))
}

pub async fn oauth_start_bind(
    State(st): State<Arc<AppState>>,
    Services(svc): Services,
    Path(id): Path<String>,
    headers: HeaderMap,
    ClientIp(ip): ClientIp,
    AuthUser(p): AuthUser,
) -> Result<Response, ApiError> {
    ensure_ok(!p.is_impersonating(), AppError::impersonation_forbidden)?;
    let (url, rh) = start_oauth_flow(
        (&st, &headers, &ip),
        &svc,
        (&id, "bind", &p.user_id, "", None),
    )
    .await?;
    Ok(ok_json_with_headers(
        StatusCode::OK,
        rh,
        json!({ "redirect_url": url }),
    ))
}

pub async fn oauth_unbind(
    Services(svc): Services,
    Path(id): Path<String>,
    AuthUser(p): AuthUser,
) -> Result<ApiOk<Value>, ApiError> {
    ensure_ok(!p.is_impersonating(), AppError::impersonation_forbidden)?;
    require_oauth(&svc)?.unbind(&p.user_id, &id).await?;
    Ok(ApiOk(json!({ "unbound": true })))
}

pub async fn get_profile(
    Services(svc): Services,
    AuthUser(p): AuthUser,
) -> Result<ApiOk<Value>, ApiError> {
    let mut prof = build_user_profile(&svc, &p.user_id).await?;
    if let Some(obj) = prof.as_object_mut() {
        if let Some(ref aid) = p.impersonated_by {
            obj.insert("impersonated_by".into(), json!(aid));
            obj.remove("admin_permissions");
        } else if !p.is_admin() {
            obj.remove("admin_permissions");
        }
    }
    Ok(ApiOk(prof))
}

pub async fn update_profile(
    Services(svc): Services,
    AuthUser(p): AuthUser,
    AppJson(r): AppJson<UpdateProfileReq>,
) -> Result<ApiOk<Value>, ApiError> {
    let user = svc
        .auth
        .update_profile(
            &p.user_id,
            &r.nickname,
            &r.bio,
            &r.avatar_key,
            &r.background_key,
        )
        .await?;
    Ok(ApiOk(json!({ "user": user })))
}

pub async fn change_password(
    State(st): State<Arc<AppState>>,
    Services(svc): Services,
    headers: HeaderMap,
    ClientIp(ip): ClientIp,
    AuthUser(p): AuthUser,
    AppJson(req): AppJson<ChangePasswordReq>,
) -> Result<Response, ApiError> {
    ensure_ok(!p.is_impersonating(), AppError::impersonation_forbidden)?;
    ensure_ok(
        st.rate_limiter().allow_login(&ip.ip_string(), &p.username),
        || {
            AppError::too_many_requests(
                "TOO_MANY_REQUESTS",
                "too many password change attempts, please try again later",
            )
        },
    )?;
    svc.auth
        .change_password(&p.user_id, &req.old_password, &req.new_password)
        .await?;
    // CE-A7: await DB-persisted + pg_notify JTI revocation before returning.
    if let Some((sid, exp)) = p.session_cookie()
        && !sid.is_empty()
        && let Err(e) = svc.auth.logout("", sid, exp, false).await
    {
        tracing::warn!(user_id = %p.user_id, err = %e, "revoke prior session after password change failed");
    }
    let mut rh = HeaderMap::new();
    if let Ok(u) = svc.auth.get_user_by_id(&p.user_id).await
        && let Err(e) = set_session_cookies((&st, &headers, &ip), &mut rh, &svc, &u).await
    {
        tracing::warn!(user_id = %p.user_id, err = %e.0, "issue rotated session cookies failed");
    }
    Ok(ok_json_with_headers(
        StatusCode::OK,
        rh,
        json!({ "updated": true }),
    ))
}

pub async fn list_tokens(
    Services(svc): Services,
    AuthUser(p): AuthUser,
) -> Result<ApiOk<Vec<PersonalAccessToken>>, ApiError> {
    Ok(ApiOk(svc.tokens.list(&p.user_id).await?))
}

pub async fn create_token(
    Services(svc): Services,
    AuthUser(p): AuthUser,
    AppJson(req): AppJson<CreateTokenReq>,
) -> Result<ApiCreated<Value>, ApiError> {
    ensure_ok(!p.is_impersonating(), AppError::impersonation_forbidden)?;
    let exp = req
        .expires_at
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|raw| {
            DateTime::parse_from_rfc3339(raw)
                .map(|dt| dt.with_timezone(&Utc))
                .map_err(|_| {
                    ApiError(AppError::unprocessable(
                        "INVALID_EXPIRES_AT",
                        "expires_at must be RFC3339 timestamp",
                    ))
                })
        })
        .transpose()?;
    let (t, plain) = svc
        .tokens
        .create(&p.user_id, &req.name, &req.abilities, exp)
        .await?;
    Ok(ApiCreated(json!({
        "id": t.id,
        "name": t.name,
        "token": plain,
        "abilities": t.abilities,
        "expires_at": t.expires_at,
        "created_at": t.created_at,
    })))
}

pub async fn delete_token(
    Services(svc): Services,
    Path(id): Path<String>,
    AuthUser(p): AuthUser,
) -> Result<ApiOk<Value>, ApiError> {
    ensure_ok(!p.is_impersonating(), AppError::impersonation_forbidden)?;
    svc.tokens.delete(&p.user_id, &id).await?;
    Ok(deleted_ok())
}
