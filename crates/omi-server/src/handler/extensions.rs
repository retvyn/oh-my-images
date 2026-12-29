use axum::body::{Body, Bytes};
use axum::extract::Request;
use chrono::NaiveDate;
use omi_svc_admin::{
    AdminRoleDTO, AgreementDTO, CdnRefreshDTO, DbBackupDTO, ImagePlaceholderDTO, ImagePresetDTO,
    ImagePresetInput, ImpersonationDTO, MigrationImportDTO, NotificationTemplateDTO,
    OverQuotaCleanupReport, PageLayoutDTO, PageLayoutDraftInput, PageRevisionDTO, PageTemplateDTO,
    RedeemCodeDTO, RedeemCodeInput, ReferralRewardItemDTO, ReferralSummaryDTO, SavedViewDTO,
    SiteAppearanceConfig, SiteAssetDTO, StorageDomainDTO, StorageDomainInput, StorageMigrationDTO,
    UpgradeManifest, UsageReconcileReport, builtin_page_templates,
};
use omi_svc_media::{
    BlockedHashDTO, ClientConfigExportResponse, DeletionStatusResponse, GuestDeletionInfoDTO,
    LoginLogItem, PasskeyChallenge, PasskeyItem, TotpSetupResponse, TotpStatusResponse,
    UserExportJobDTO, UserPreferencesDTO, UserWebhookDTO, WebhookDeliveryDTO,
};

use super::prelude::*;
use super::upload::{
    check_mp_err, extract_guarded_multipart, post_upload_enforce_and_enrich,
    read_capped_chunk_bytes_guarded,
};
use crate::middleware::{HDR_IMPERSONATE_TOKEN, IMPERSONATE_COOKIE_NAME};

// =========================================================================
// 1. tus 1.0.0 Resumable Upload Endpoints (`/api/v1/uploads`)
// =========================================================================

fn apply_tus_headers(h: &mut HeaderMap, max_size: i64) {
    set_str_header(
        h,
        axum::http::HeaderName::from_static("tus-resumable"),
        "1.0.0",
    );
    set_str_header(
        h,
        axum::http::HeaderName::from_static("tus-version"),
        "1.0.0",
    );
    set_str_header(
        h,
        axum::http::HeaderName::from_static("tus-extension"),
        "creation,termination",
    );
    set_str_header(
        h,
        axum::http::HeaderName::from_static("tus-max-size"),
        &max_size.to_string(),
    );
}

pub async fn tus_options(Services(svc): Services) -> Result<Response, ApiError> {
    let tus = require_opt(&svc.tus, AppError::storage_unavailable)?;
    let mut r = StatusCode::NO_CONTENT.into_response();
    apply_tus_headers(r.headers_mut(), tus.max_size());
    Ok(r)
}

pub async fn tus_create(
    Services(svc): Services,
    headers: HeaderMap,
    principal: Option<AuthUser>,
) -> Result<Response, ApiError> {
    let tus = require_opt(&svc.tus, AppError::storage_unavailable)?;
    let uid = principal.as_ref().map(|AuthUser(u)| u.user_id.as_str());
    if uid.is_none() {
        let allow_guest = svc
            .settings
            .get_bool("auth", "allow_guest_upload", false)
            .await;
        ensure_ok(allow_guest, || {
            AppError::unauthorized(
                "UNAUTHORIZED",
                "guest uploads are disabled; authentication required",
            )
        })?;
    }
    let len = header_str(&headers, "upload-length")
        .and_then(|v| v.parse::<i64>().ok())
        .ok_or_else(|| {
            ApiError(AppError::bad_request(
                "MISSING_UPLOAD_LENGTH",
                "Upload-Length header is required",
            ))
        })?;
    let meta = header_str(&headers, "upload-metadata").unwrap_or("");
    let info = tus.create_upload(uid, len, meta).await?;
    let mut r = StatusCode::CREATED.into_response();
    apply_tus_headers(r.headers_mut(), tus.max_size());
    set_str_header(
        r.headers_mut(),
        header::LOCATION,
        &format!("/api/v1/uploads/{}", info.id),
    );
    set_str_header(
        r.headers_mut(),
        axum::http::HeaderName::from_static("upload-offset"),
        &info.upload_offset.to_string(),
    );
    Ok(r)
}

pub async fn tus_head(
    Services(svc): Services,
    Path(id): Path<String>,
    principal: Option<AuthUser>,
) -> Result<Response, ApiError> {
    let tus = require_opt(&svc.tus, AppError::storage_unavailable)?;
    let uid = principal.as_ref().map(|AuthUser(u)| u.user_id.as_str());
    let info = tus.head_upload(&id, uid).await?;
    let mut r = StatusCode::OK.into_response();
    apply_tus_headers(r.headers_mut(), tus.max_size());
    r.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    set_str_header(
        r.headers_mut(),
        axum::http::HeaderName::from_static("upload-offset"),
        &info.upload_offset.to_string(),
    );
    set_str_header(
        r.headers_mut(),
        axum::http::HeaderName::from_static("upload-length"),
        &info.upload_length.to_string(),
    );
    Ok(r)
}

pub async fn tus_patch(
    Services(svc): Services,
    Path(id): Path<String>,
    headers: HeaderMap,
    ClientIp(ip): ClientIp,
    principal: Option<AuthUser>,
    body: Bytes,
) -> Result<Response, ApiError> {
    let tus = require_opt(&svc.tus, AppError::storage_unavailable)?;
    let uid = principal.as_ref().map(|AuthUser(u)| u.user_id.as_str());
    let expected = header_str(&headers, "upload-offset")
        .and_then(|v| v.parse::<i64>().ok())
        .ok_or_else(|| {
            ApiError(AppError::bad_request(
                "MISSING_UPLOAD_OFFSET",
                "Upload-Offset header is required",
            ))
        })?;
    let ua = header_str(&headers, &header::USER_AGENT).unwrap_or("");
    let info = tus
        .append_chunk(&id, uid, &ip.ip_string(), ua, expected, &body)
        .await?;
    let mut r = if let Some(ref photo) = info.photo {
        let rh = post_upload_enforce_and_enrich(&svc, uid.unwrap_or(""), photo).await?;
        ok_json_with_headers(StatusCode::OK, rh, photo)
    } else {
        StatusCode::NO_CONTENT.into_response()
    };
    apply_tus_headers(r.headers_mut(), tus.max_size());
    set_str_header(
        r.headers_mut(),
        axum::http::HeaderName::from_static("upload-offset"),
        &info.upload_offset.to_string(),
    );
    Ok(r)
}

pub async fn tus_delete(
    Services(svc): Services,
    Path(id): Path<String>,
    principal: Option<AuthUser>,
) -> Result<Response, ApiError> {
    let tus = require_opt(&svc.tus, AppError::storage_unavailable)?;
    let uid = principal.as_ref().map(|AuthUser(u)| u.user_id.as_str());
    tus.cancel_upload(&id, uid).await?;
    let mut r = StatusCode::NO_CONTENT.into_response();
    apply_tus_headers(r.headers_mut(), tus.max_size());
    Ok(r)
}

// =========================================================================
// 2. Account Security (TOTP, Passkeys, Login Logs, Cooling-off Deletion)
// =========================================================================

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct CodeReq {
    pub code: String,
    pub reason: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct PasskeyRegisterReq {
    pub challenge_id: String,
    pub name: String,
    pub credential_id: String,
    pub public_key: String,
    pub transports: Vec<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct PasskeyLoginReq {
    pub challenge_id: String,
    pub credential_id: String,
    pub authenticator_data: String,
    #[serde(alias = "client_data_json")]
    pub client_data: String,
    pub signature: String,
}

pub async fn totp_status(
    Services(svc): Services,
    AuthUser(p): AuthUser,
) -> Result<ApiOk<TotpStatusResponse>, ApiError> {
    Ok(ApiOk(svc.account_security.totp_status(&p.user_id).await?))
}

pub async fn totp_start(
    Services(svc): Services,
    AuthUser(p): AuthUser,
) -> Result<ApiOk<TotpSetupResponse>, ApiError> {
    ensure_ok(!p.is_impersonating(), AppError::impersonation_forbidden)?;
    let issuer = svc
        .settings
        .get_string("site", "title", "Oh-My-Images")
        .await;
    Ok(ApiOk(
        svc.account_security
            .start_totp(&p.user_id, &p.username, &issuer)
            .await?,
    ))
}

pub async fn totp_verify(
    Services(svc): Services,
    AuthUser(p): AuthUser,
    AppJson(req): AppJson<CodeReq>,
) -> Result<ApiOk<Value>, ApiError> {
    ensure_ok(!p.is_impersonating(), AppError::impersonation_forbidden)?;
    let codes = svc
        .account_security
        .verify_and_enable_totp(&p.user_id, &req.code)
        .await?;
    Ok(ApiOk(json!({ "enabled": true, "recovery_codes": codes })))
}

pub async fn totp_disable(
    Services(svc): Services,
    AuthUser(p): AuthUser,
    AppJson(req): AppJson<CodeReq>,
) -> Result<ApiOk<Value>, ApiError> {
    ensure_ok(!p.is_impersonating(), AppError::impersonation_forbidden)?;
    let totp_key = format!("totp:{}", p.user_id);
    let totp_guard = svc
        .security
        .try_begin_auth_attempt(&totp_key)
        .map_err(|_| {
            ApiError(AppError::too_many_requests(
                "TOO_MANY_REQUESTS",
                "too many two-factor authentication attempts, please try again later",
            ))
        })?;
    match svc
        .account_security
        .disable_totp(&p.user_id, &req.code)
        .await
    {
        Ok(()) => {
            totp_guard.succeed();
            Ok(ApiOk(json!({ "enabled": false })))
        }
        Err(e) if e.code == "INVALID_TOTP_CODE" => {
            let _ = totp_guard.fail();
            Err(ApiError(e))
        }
        Err(e) => {
            totp_guard.release();
            Err(ApiError(e))
        }
    }
}

pub async fn passkey_list(
    Services(svc): Services,
    AuthUser(p): AuthUser,
) -> Result<ApiOk<Vec<PasskeyItem>>, ApiError> {
    Ok(ApiOk(svc.account_security.list_passkeys(&p.user_id).await?))
}

pub async fn passkey_register_start(
    State(st): State<Arc<AppState>>,
    Services(svc): Services,
    headers: HeaderMap,
    ClientIp(ip): ClientIp,
    AuthUser(p): AuthUser,
) -> Result<ApiOk<PasskeyChallenge>, ApiError> {
    ensure_ok(!p.is_impersonating(), AppError::impersonation_forbidden)?;
    let rp = svc
        .settings
        .get_string("site", "title", "Oh-My-Images")
        .await;
    let origin = resolve_request_base_url(&st, &headers, Some(&ip)).await;
    Ok(ApiOk(
        svc.account_security
            .begin_passkey_challenge_for_origin(Some(&p.user_id), &rp, &origin)?,
    ))
}

pub async fn passkey_register_finish(
    Services(svc): Services,
    AuthUser(p): AuthUser,
    AppJson(req): AppJson<PasskeyRegisterReq>,
) -> Result<ApiCreated<PasskeyItem>, ApiError> {
    ensure_ok(!p.is_impersonating(), AppError::impersonation_forbidden)?;
    Ok(ApiCreated(
        svc.account_security
            .finish_passkey_register(
                &p.user_id,
                &req.challenge_id,
                &req.name,
                &req.credential_id,
                &req.public_key,
                &req.transports,
            )
            .await?,
    ))
}

pub async fn passkey_delete(
    Services(svc): Services,
    Path(id): Path<String>,
    AuthUser(p): AuthUser,
) -> Result<ApiOk<Value>, ApiError> {
    ensure_ok(!p.is_impersonating(), AppError::impersonation_forbidden)?;
    svc.account_security.delete_passkey(&p.user_id, &id).await?;
    Ok(deleted_ok())
}

pub async fn passkey_login_start(
    State(st): State<Arc<AppState>>,
    Services(svc): Services,
    headers: HeaderMap,
    ClientIp(ip): ClientIp,
) -> Result<ApiOk<PasskeyChallenge>, ApiError> {
    ensure_ok(st.rate_limiter().allow_captcha(&ip.ip_string()), || {
        AppError::too_many_requests(
            "TOO_MANY_REQUESTS",
            "too many passkey requests, please try again later",
        )
    })?;
    let rp = svc
        .settings
        .get_string("site", "title", "Oh-My-Images")
        .await;
    let origin = resolve_request_base_url(&st, &headers, Some(&ip)).await;
    Ok(ApiOk(
        svc.account_security
            .begin_passkey_challenge_for_origin(None, &rp, &origin)?,
    ))
}

pub async fn passkey_login_finish(
    State(st): State<Arc<AppState>>,
    Services(svc): Services,
    headers: HeaderMap,
    ClientIp(ip): ClientIp,
    AppJson(req): AppJson<PasskeyLoginReq>,
) -> Result<Response, ApiError> {
    ensure_ok(
        st.rate_limiter()
            .allow_login(&ip.ip_string(), req.credential_id.trim()),
        || {
            AppError::too_many_requests(
                "TOO_MANY_REQUESTS",
                "too many passkey login attempts, please try again later",
            )
        },
    )?;
    let uid = svc
        .account_security
        .verify_passkey_assertion(
            &req.challenge_id,
            &req.credential_id,
            &req.authenticator_data,
            &req.client_data,
            &req.signature,
        )
        .await?;
    let u = svc.auth.get_user_by_id(&uid).await?;
    let ua = header_str(&headers, &header::USER_AGENT).unwrap_or("");
    if u.status != omi_core::model::USER_STATUS_ACTIVE {
        svc.account_security
            .record_login(&u.id, ip.ip_addr, ua, "passkey", false)
            .await;
        return Err(ApiError(AppError::account_frozen()));
    }
    svc.auth.touch_last_login(&u.id).await;
    svc.account_security
        .record_login(&u.id, ip.ip_addr, ua, "passkey", true)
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

pub async fn login_logs(
    Services(svc): Services,
    AuthUser(p): AuthUser,
) -> Result<ApiOk<Vec<LoginLogItem>>, ApiError> {
    Ok(ApiOk(
        svc.account_security.list_login_logs(&p.user_id, 50).await?,
    ))
}

pub async fn deletion_status(
    Services(svc): Services,
    AuthUser(p): AuthUser,
) -> Result<ApiOk<DeletionStatusResponse>, ApiError> {
    Ok(ApiOk(
        svc.account_security.get_deletion_status(&p.user_id).await?,
    ))
}

pub async fn deletion_request(
    Services(svc): Services,
    AuthUser(p): AuthUser,
    AppJson(req): AppJson<CodeReq>,
) -> Result<ApiOk<DeletionStatusResponse>, ApiError> {
    ensure_ok(!p.is_impersonating(), AppError::impersonation_forbidden)?;
    Ok(ApiOk(
        svc.account_security
            .request_account_deletion(&p.user_id, &req.reason)
            .await?,
    ))
}

pub async fn deletion_cancel(
    Services(svc): Services,
    AuthUser(p): AuthUser,
) -> Result<ApiOk<Value>, ApiError> {
    ensure_ok(!p.is_impersonating(), AppError::impersonation_forbidden)?;
    svc.account_security
        .cancel_account_deletion(&p.user_id)
        .await?;
    Ok(ApiOk(json!({ "cancelled": true })))
}

// =========================================================================
// 3. User Preferences, Webhooks, Client Configs, Self-Exports, Redeem, Referrals, Agreements, Guest Delete
// =========================================================================

pub async fn get_preferences(
    Services(svc): Services,
    AuthUser(p): AuthUser,
) -> Result<ApiOk<UserPreferencesDTO>, ApiError> {
    Ok(ApiOk(
        svc.account_security.get_preferences(&p.user_id).await?,
    ))
}

pub async fn update_preferences(
    Services(svc): Services,
    AuthUser(p): AuthUser,
    AppJson(req): AppJson<UserPreferencesDTO>,
) -> Result<ApiOk<UserPreferencesDTO>, ApiError> {
    Ok(ApiOk(
        svc.account_security
            .update_preferences(&p.user_id, req)
            .await?,
    ))
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct WebhookReq {
    pub name: String,
    pub url: String,
    pub events: Vec<String>,
    pub is_enabled: Option<bool>,
}

pub async fn list_webhooks(
    Services(svc): Services,
    AuthUser(p): AuthUser,
) -> Result<ApiOk<Vec<UserWebhookDTO>>, ApiError> {
    Ok(ApiOk(svc.account_security.list_webhooks(&p.user_id).await?))
}

pub async fn create_webhook(
    Services(svc): Services,
    AuthUser(p): AuthUser,
    AppJson(req): AppJson<WebhookReq>,
) -> Result<ApiCreated<UserWebhookDTO>, ApiError> {
    ensure_ok(!p.is_impersonating(), AppError::impersonation_forbidden)?;
    Ok(ApiCreated(
        svc.account_security
            .create_webhook(&p.user_id, &req.name, &req.url, &req.events)
            .await?,
    ))
}

pub async fn update_webhook(
    Services(svc): Services,
    Path(id): Path<String>,
    AuthUser(p): AuthUser,
    AppJson(req): AppJson<WebhookReq>,
) -> Result<ApiOk<UserWebhookDTO>, ApiError> {
    ensure_ok(!p.is_impersonating(), AppError::impersonation_forbidden)?;
    let events_opt = (!req.events.is_empty()).then_some(req.events.as_slice());
    Ok(ApiOk(
        svc.account_security
            .update_webhook(
                &p.user_id,
                &id,
                non_empty_opt(&req.name),
                non_empty_opt(&req.url),
                events_opt,
                req.is_enabled,
            )
            .await?,
    ))
}

pub async fn rotate_webhook_secret(
    Services(svc): Services,
    Path(id): Path<String>,
    AuthUser(p): AuthUser,
) -> Result<ApiOk<Value>, ApiError> {
    ensure_ok(!p.is_impersonating(), AppError::impersonation_forbidden)?;
    let secret = svc
        .account_security
        .rotate_webhook_secret(&p.user_id, &id)
        .await?;
    Ok(ApiOk(json!({ "secret": secret })))
}

pub async fn delete_webhook(
    Services(svc): Services,
    Path(id): Path<String>,
    AuthUser(p): AuthUser,
) -> Result<ApiOk<Value>, ApiError> {
    ensure_ok(!p.is_impersonating(), AppError::impersonation_forbidden)?;
    svc.account_security.delete_webhook(&p.user_id, &id).await?;
    Ok(deleted_ok())
}

pub async fn test_webhook(
    Services(svc): Services,
    Path(id): Path<String>,
    AuthUser(p): AuthUser,
) -> Result<ApiOk<WebhookDeliveryDTO>, ApiError> {
    Ok(ApiOk(
        svc.account_security.test_webhook(&p.user_id, &id).await?,
    ))
}

pub async fn list_webhook_deliveries(
    Services(svc): Services,
    Path(id): Path<String>,
    AuthUser(p): AuthUser,
) -> Result<ApiOk<Vec<WebhookDeliveryDTO>>, ApiError> {
    Ok(ApiOk(
        svc.account_security
            .list_webhook_deliveries(&p.user_id, &id, 50)
            .await?,
    ))
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct ClientConfigQuery {
    pub storage_id: String,
}

pub async fn export_client_config(
    State(st): State<Arc<AppState>>,
    Services(svc): Services,
    Path(client): Path<String>,
    Query(q): Query<ClientConfigQuery>,
    headers: HeaderMap,
    ClientIp(ip): ClientIp,
    AuthUser(p): AuthUser,
) -> Result<ApiOk<ClientConfigExportResponse>, ApiError> {
    ensure_ok(!p.is_impersonating(), AppError::impersonation_forbidden)?;
    let base = resolve_request_base_url(&st, &headers, Some(&ip)).await;
    Ok(ApiOk(
        svc.account_security
            .generate_client_config(&p.user_id, &client, &base, non_empty_opt(&q.storage_id))
            .await?,
    ))
}

pub async fn list_user_exports(
    Services(svc): Services,
    AuthUser(p): AuthUser,
) -> Result<ApiOk<Vec<UserExportJobDTO>>, ApiError> {
    let ue = require_opt(&svc.user_export, AppError::storage_unavailable)?;
    Ok(ApiOk(ue.list_exports(&p.user_id).await?))
}

pub async fn create_user_export(
    Services(svc): Services,
    AuthUser(p): AuthUser,
) -> Result<ApiCreated<UserExportJobDTO>, ApiError> {
    let ue = require_opt(&svc.user_export, AppError::storage_unavailable)?;
    Ok(ApiCreated(ue.create_export(&p.user_id).await?))
}

pub async fn get_user_export(
    Services(svc): Services,
    Path(id): Path<String>,
    AuthUser(p): AuthUser,
) -> Result<ApiOk<UserExportJobDTO>, ApiError> {
    let ue = require_opt(&svc.user_export, AppError::storage_unavailable)?;
    Ok(ApiOk(ue.get_export(&p.user_id, &id).await?))
}

pub async fn download_user_export_volume(
    Services(svc): Services,
    Path((id, vol)): Path<(String, i32)>,
    AuthUser(p): AuthUser,
) -> Result<Response, ApiError> {
    let ue = require_opt(&svc.user_export, AppError::storage_unavailable)?;
    let (fname, bytes) = ue.download_volume(&p.user_id, &id, vol).await?;
    let mut r = Response::new(Body::from(bytes));
    *r.status_mut() = StatusCode::OK;
    set_str_header(r.headers_mut(), header::CONTENT_TYPE, "application/zip");
    set_str_header(
        r.headers_mut(),
        header::CONTENT_DISPOSITION,
        &format!("attachment; filename=\"{fname}\""),
    );
    Ok(r)
}

pub async fn redeem_code(
    Services(svc): Services,
    AuthUser(p): AuthUser,
    AppJson(req): AppJson<CodeReq>,
) -> Result<ApiOk<Value>, ApiError> {
    Ok(ApiOk(
        svc.governance
            .redeem_code_for_user(&p.user_id, &req.code)
            .await?,
    ))
}

pub async fn get_user_referrals(
    Services(svc): Services,
    AuthUser(p): AuthUser,
) -> Result<ApiOk<ReferralSummaryDTO>, ApiError> {
    Ok(ApiOk(
        svc.governance.get_or_create_referral(&p.user_id).await?,
    ))
}

pub async fn list_public_agreements(
    Services(svc): Services,
) -> Result<ApiOk<Vec<AgreementDTO>>, ApiError> {
    Ok(ApiOk(svc.governance.list_agreements(true).await?))
}

pub async fn accept_agreement(
    Services(svc): Services,
    Path(id): Path<String>,
    ClientIp(ip): ClientIp,
    AuthUser(p): AuthUser,
) -> Result<ApiOk<Value>, ApiError> {
    svc.governance
        .accept_agreement(&p.user_id, &id, ip.ip_addr)
        .await?;
    Ok(ApiOk(json!({ "accepted": true })))
}

pub async fn guest_delete_info(
    Services(svc): Services,
    Path(token): Path<String>,
) -> Result<ApiOk<GuestDeletionInfoDTO>, ApiError> {
    Ok(ApiOk(svc.photo_ext.get_guest_deletion_info(&token).await?))
}

pub async fn guest_delete_confirm(
    Services(svc): Services,
    Path(token): Path<String>,
) -> Result<ApiOk<Value>, ApiError> {
    let pid = svc.photo_ext.confirm_guest_deletion(&token).await?;
    Ok(ApiOk(json!({ "deleted": true, "photo_id": pid })))
}

// =========================================================================
// 4. Public & Admin Modular Appearance Studio + Page Editor + Site Assets
// =========================================================================

pub async fn get_public_appearance(
    Services(svc): Services,
) -> Result<ApiOk<SiteAppearanceConfig>, ApiError> {
    Ok(ApiOk(svc.appearance.get_site_appearance().await?))
}

pub async fn get_public_layout(
    Services(svc): Services,
    Path(slug): Path<String>,
) -> Result<ApiOk<PageLayoutDTO>, ApiError> {
    let mut dto = svc.appearance.get_layout(&slug).await?;
    let has_published = dto
        .published_blocks
        .as_array()
        .is_some_and(|a| !a.is_empty());
    ensure_ok(dto.page_kind != "custom" || has_published, || {
        AppError::not_found("PAGE_LAYOUT_NOT_FOUND", "page layout not found")
    })?;
    // Never expose unpublished admin drafts on the public layout endpoint.
    dto.draft_blocks = json!([]);
    Ok(ApiOk(dto))
}

pub async fn serve_site_asset(
    Services(svc): Services,
    Path((category, filename)): Path<(String, String)>,
) -> Result<Response, ApiError> {
    let (mime, bytes) = svc.appearance.read_asset_file(&category, &filename).await?;
    let mut r = Response::new(Body::from(bytes));
    *r.status_mut() = StatusCode::OK;
    set_str_header(r.headers_mut(), header::CONTENT_TYPE, &mime);
    r.headers_mut().insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    if !mime.starts_with("font/") && !filename.ends_with(".woff2") && !filename.ends_with(".woff") {
        r.headers_mut().insert(
            header::CONTENT_SECURITY_POLICY,
            HeaderValue::from_static("default-src 'none'; sandbox"),
        );
    }
    r.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("public, max-age=31536000, immutable"),
    );
    Ok(r)
}

pub async fn admin_get_appearance(
    Services(svc): Services,
    AdminUser(_): AdminUser,
) -> Result<ApiOk<SiteAppearanceConfig>, ApiError> {
    Ok(ApiOk(svc.appearance.get_site_appearance().await?))
}

pub async fn admin_update_appearance(
    Services(svc): Services,
    AdminUser(a): AdminUser,
    ClientIp(ip): ClientIp,
    AppJson(cfg): AppJson<SiteAppearanceConfig>,
) -> Result<ApiOk<SiteAppearanceConfig>, ApiError> {
    let updated = svc.appearance.update_site_appearance(cfg).await?;
    record_audit(
        &svc,
        &a,
        &ip,
        "appearance.update",
        "appearance",
        "modular",
        json!({}),
    )
    .await;
    Ok(ApiOk(updated))
}

pub async fn admin_reset_appearance(
    Services(svc): Services,
    AdminUser(a): AdminUser,
    ClientIp(ip): ClientIp,
) -> Result<ApiOk<SiteAppearanceConfig>, ApiError> {
    let updated = svc.appearance.reset_site_appearance().await?;
    record_audit(
        &svc,
        &a,
        &ip,
        "appearance.reset",
        "appearance",
        "modular",
        json!({}),
    )
    .await;
    Ok(ApiOk(updated))
}

pub async fn admin_list_templates(
    AdminUser(_): AdminUser,
) -> Result<ApiOk<Vec<PageTemplateDTO>>, ApiError> {
    Ok(ApiOk(builtin_page_templates()))
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct CreateLayoutReq {
    pub slug: String,
    pub title: String,
}

pub async fn admin_list_layouts(
    Services(svc): Services,
    AdminUser(_): AdminUser,
) -> Result<ApiOk<Vec<PageLayoutDTO>>, ApiError> {
    Ok(ApiOk(svc.appearance.list_layouts().await?))
}

pub async fn admin_create_layout(
    Services(svc): Services,
    AdminUser(a): AdminUser,
    ClientIp(ip): ClientIp,
    AppJson(req): AppJson<CreateLayoutReq>,
) -> Result<ApiCreated<PageLayoutDTO>, ApiError> {
    let dto = svc
        .appearance
        .create_custom_layout(&req.slug, &req.title)
        .await?;
    record_audit(
        &svc,
        &a,
        &ip,
        "layout.create",
        "page_layout",
        &dto.slug,
        json!({}),
    )
    .await;
    Ok(ApiCreated(dto))
}

pub async fn admin_delete_layout(
    Services(svc): Services,
    Path(slug): Path<String>,
    AdminUser(a): AdminUser,
    ClientIp(ip): ClientIp,
) -> Result<ApiOk<Value>, ApiError> {
    svc.appearance.delete_custom_layout(&slug).await?;
    record_audit(
        &svc,
        &a,
        &ip,
        "layout.delete",
        "page_layout",
        &slug,
        json!({}),
    )
    .await;
    Ok(deleted_ok())
}

pub async fn admin_get_layout(
    Services(svc): Services,
    Path(slug): Path<String>,
    AdminUser(_): AdminUser,
) -> Result<ApiOk<PageLayoutDTO>, ApiError> {
    Ok(ApiOk(svc.appearance.get_layout(&slug).await?))
}

pub async fn admin_save_layout_draft(
    Services(svc): Services,
    Path(slug): Path<String>,
    AdminUser(_): AdminUser,
    AppJson(inp): AppJson<PageLayoutDraftInput>,
) -> Result<ApiOk<PageLayoutDTO>, ApiError> {
    Ok(ApiOk(svc.appearance.save_draft(&slug, inp).await?))
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct PublishLayoutReq {
    pub note: String,
    pub version: i32,
    pub template_id: String,
    pub apply_global_style: bool,
}

pub async fn admin_publish_layout(
    Services(svc): Services,
    Path(slug): Path<String>,
    AdminUser(a): AdminUser,
    ClientIp(ip): ClientIp,
    body: Bytes,
) -> Result<ApiOk<PageLayoutDTO>, ApiError> {
    let req: PublishLayoutReq = parse_optional_json(&body);
    let dto = svc
        .appearance
        .publish_layout(&slug, &a.user_id, &req.note)
        .await?;
    record_audit(
        &svc,
        &a,
        &ip,
        "layout.publish",
        "page_layout",
        &slug,
        json!({}),
    )
    .await;
    Ok(ApiOk(dto))
}

pub async fn admin_list_layout_revisions(
    Services(svc): Services,
    Path(slug): Path<String>,
    AdminUser(_): AdminUser,
) -> Result<ApiOk<Vec<PageRevisionDTO>>, ApiError> {
    Ok(ApiOk(svc.appearance.list_revisions(&slug).await?))
}

pub async fn admin_rollback_layout(
    Services(svc): Services,
    Path(slug): Path<String>,
    AdminUser(a): AdminUser,
    ClientIp(ip): ClientIp,
    AppJson(req): AppJson<PublishLayoutReq>,
) -> Result<ApiOk<PageLayoutDTO>, ApiError> {
    let dto = svc
        .appearance
        .rollback_to_revision(&slug, req.version, &a.user_id)
        .await?;
    record_audit(
        &svc,
        &a,
        &ip,
        "layout.rollback",
        "page_layout",
        &slug,
        json!({ "version": req.version }),
    )
    .await;
    Ok(ApiOk(dto))
}

pub async fn admin_apply_template(
    Services(svc): Services,
    Path(slug): Path<String>,
    AdminUser(_): AdminUser,
    AppJson(req): AppJson<PublishLayoutReq>,
) -> Result<ApiOk<PageLayoutDTO>, ApiError> {
    Ok(ApiOk(
        svc.appearance
            .apply_template(&slug, &req.template_id, req.apply_global_style)
            .await?,
    ))
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct AssetQuery {
    pub category: String,
}

pub async fn admin_list_assets(
    Services(svc): Services,
    Query(q): Query<AssetQuery>,
    AdminUser(_): AdminUser,
) -> Result<ApiOk<Vec<SiteAssetDTO>>, ApiError> {
    Ok(ApiOk(
        svc.appearance
            .list_assets(non_empty_opt(&q.category))
            .await?,
    ))
}

pub async fn admin_upload_asset(
    State(state): State<Arc<AppState>>,
    Services(svc): Services,
    AdminUser(a): AdminUser,
    req: Request,
) -> Result<ApiCreated<SiteAssetDTO>, ApiError> {
    let limit = 33 << 20;
    let (mut mp, budget) = extract_guarded_multipart(req, &state, limit).await?;
    let (mut name, mut category, mut mime, mut bytes) =
        (String::new(), "image".to_string(), String::new(), None);
    while let Some(mut f) = mp
        .next_field()
        .await
        .map_err(|e| check_mp_err(&budget, "malformed multipart stream", &e))?
    {
        match f.name().unwrap_or("") {
            "file" => {
                if name.is_empty() {
                    name = f.file_name().unwrap_or("asset.bin").to_string();
                }
                mime = f.content_type().unwrap_or("").to_string();
                bytes = Some(
                    read_capped_chunk_bytes_guarded(
                        &mut f,
                        32 << 20,
                        &budget,
                        AppError::file_too_large,
                    )
                    .await?,
                );
            }
            "name" => {
                let b =
                    read_capped_chunk_bytes_guarded(&mut f, 512, &budget, AppError::file_too_large)
                        .await?;
                name = String::from_utf8_lossy(&b).trim().to_string();
            }
            "category" => {
                let b =
                    read_capped_chunk_bytes_guarded(&mut f, 64, &budget, AppError::file_too_large)
                        .await?;
                category = String::from_utf8_lossy(&b).trim().to_string();
            }
            _ => {}
        }
    }
    let data = bytes.ok_or_else(|| {
        ApiError(AppError::unprocessable(
            "FILE_REQUIRED",
            "multipart field 'file' is required",
        ))
    })?;
    Ok(ApiCreated(
        svc.appearance
            .upload_asset(&a.user_id, &name, &category, &mime, &data)
            .await?,
    ))
}

pub async fn admin_delete_asset(
    Services(svc): Services,
    Path(id): Path<String>,
    AdminUser(_): AdminUser,
) -> Result<ApiOk<Value>, ApiError> {
    svc.appearance.delete_asset(&id).await?;
    Ok(deleted_ok())
}

// =========================================================================
// 5. Admin Delivery Ops (Presets, Storage Domains, CDN Refresh, Migrations, Placeholders)
// =========================================================================

pub async fn admin_list_presets(
    Services(svc): Services,
    AdminUser(_): AdminUser,
) -> Result<ApiOk<Vec<ImagePresetDTO>>, ApiError> {
    Ok(ApiOk(svc.delivery_ops.list_presets().await?))
}

pub async fn admin_create_preset(
    Services(svc): Services,
    AdminUser(_): AdminUser,
    AppJson(inp): AppJson<ImagePresetInput>,
) -> Result<ApiCreated<ImagePresetDTO>, ApiError> {
    Ok(ApiCreated(svc.delivery_ops.upsert_preset(None, inp).await?))
}

pub async fn admin_update_preset(
    Services(svc): Services,
    Path(id): Path<String>,
    AdminUser(_): AdminUser,
    AppJson(inp): AppJson<ImagePresetInput>,
) -> Result<ApiOk<ImagePresetDTO>, ApiError> {
    Ok(ApiOk(svc.delivery_ops.upsert_preset(Some(&id), inp).await?))
}

pub async fn admin_delete_preset(
    Services(svc): Services,
    Path(id): Path<String>,
    AdminUser(_): AdminUser,
) -> Result<ApiOk<Value>, ApiError> {
    svc.delivery_ops.delete_preset(&id).await?;
    Ok(deleted_ok())
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct StorageFilterQuery {
    pub storage_id: String,
}

pub async fn admin_list_domains(
    Services(svc): Services,
    Query(q): Query<StorageFilterQuery>,
    AdminUser(_): AdminUser,
) -> Result<ApiOk<Vec<StorageDomainDTO>>, ApiError> {
    Ok(ApiOk(
        svc.delivery_ops
            .list_domains(non_empty_opt(&q.storage_id))
            .await?,
    ))
}

pub async fn admin_create_domain(
    Services(svc): Services,
    AdminUser(_): AdminUser,
    AppJson(inp): AppJson<StorageDomainInput>,
) -> Result<ApiCreated<StorageDomainDTO>, ApiError> {
    Ok(ApiCreated(svc.delivery_ops.upsert_domain(None, inp).await?))
}

pub async fn admin_update_domain(
    Services(svc): Services,
    Path(id): Path<String>,
    AdminUser(_): AdminUser,
    AppJson(inp): AppJson<StorageDomainInput>,
) -> Result<ApiOk<StorageDomainDTO>, ApiError> {
    Ok(ApiOk(svc.delivery_ops.upsert_domain(Some(&id), inp).await?))
}

pub async fn admin_delete_domain(
    Services(svc): Services,
    Path(id): Path<String>,
    AdminUser(_): AdminUser,
) -> Result<ApiOk<Value>, ApiError> {
    svc.delivery_ops.delete_domain(&id).await?;
    Ok(deleted_ok())
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct StringListReq {
    pub ids: Vec<String>,
    pub domain_ids: Vec<String>,
    pub role_ids: Vec<String>,
    pub urls: Vec<String>,
    pub domain_id: String,
    pub provider: String,
}

pub async fn admin_sync_group_domains(
    Services(svc): Services,
    Path(group_id): Path<String>,
    AdminUser(_): AdminUser,
    AppJson(req): AppJson<StringListReq>,
) -> Result<ApiOk<Value>, ApiError> {
    let ids = if !req.domain_ids.is_empty() {
        &req.domain_ids
    } else {
        &req.ids
    };
    svc.delivery_ops.sync_group_domains(&group_id, ids).await?;
    Ok(ApiOk(json!({ "updated": true })))
}

pub async fn admin_list_cdn_refreshes(
    Services(svc): Services,
    AdminUser(_): AdminUser,
) -> Result<ApiOk<Vec<CdnRefreshDTO>>, ApiError> {
    Ok(ApiOk(svc.delivery_ops.list_cdn_refreshes(100).await?))
}

pub async fn admin_enqueue_cdn_refresh(
    Services(svc): Services,
    AdminUser(_): AdminUser,
    AppJson(req): AppJson<StringListReq>,
) -> Result<ApiCreated<CdnRefreshDTO>, ApiError> {
    Ok(ApiCreated(
        svc.delivery_ops
            .enqueue_cdn_refresh(non_empty_opt(&req.domain_id), &req.provider, &req.urls)
            .await?,
    ))
}

pub async fn admin_process_cdn_refreshes(
    Services(svc): Services,
    AdminUser(_): AdminUser,
) -> Result<ApiOk<Value>, ApiError> {
    let n = svc.delivery_ops.process_pending_cdn_refreshes(30).await?;
    Ok(ApiOk(json!({ "processed": n })))
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct CreateMigrationReq {
    pub source_storage_id: String,
    pub target_storage_id: String,
    pub delete_source: bool,
    pub filter: Value,
    pub status: String,
    pub batch_size: i64,
}

pub async fn admin_list_migrations(
    Services(svc): Services,
    AdminUser(_): AdminUser,
) -> Result<ApiOk<Vec<StorageMigrationDTO>>, ApiError> {
    Ok(ApiOk(svc.delivery_ops.list_migrations().await?))
}

pub async fn admin_create_migration(
    Services(svc): Services,
    AdminUser(a): AdminUser,
    AppJson(req): AppJson<CreateMigrationReq>,
) -> Result<ApiCreated<StorageMigrationDTO>, ApiError> {
    Ok(ApiCreated(
        svc.delivery_ops
            .create_migration(
                &a.user_id,
                &req.source_storage_id,
                &req.target_storage_id,
                req.delete_source,
                if req.filter.is_null() {
                    json!({})
                } else {
                    req.filter
                },
            )
            .await?,
    ))
}

pub async fn admin_set_migration_status(
    Services(svc): Services,
    Path(id): Path<String>,
    AdminUser(_): AdminUser,
    AppJson(req): AppJson<CreateMigrationReq>,
) -> Result<ApiOk<StorageMigrationDTO>, ApiError> {
    Ok(ApiOk(
        svc.delivery_ops
            .set_migration_status(&id, &req.status)
            .await?,
    ))
}

pub async fn admin_step_migration(
    Services(svc): Services,
    Path(id): Path<String>,
    AdminUser(_): AdminUser,
    body: Bytes,
) -> Result<ApiOk<StorageMigrationDTO>, ApiError> {
    let req: CreateMigrationReq = parse_optional_json(&body);
    let batch = if req.batch_size <= 0 {
        20
    } else {
        req.batch_size
    };
    Ok(ApiOk(svc.delivery_ops.step_migration(&id, batch).await?))
}

pub async fn admin_list_placeholders(
    Services(svc): Services,
    AdminUser(_): AdminUser,
) -> Result<ApiOk<Vec<ImagePlaceholderDTO>>, ApiError> {
    Ok(ApiOk(svc.delivery_ops.list_placeholders().await?))
}

pub async fn admin_set_placeholder(
    State(state): State<Arc<AppState>>,
    Services(svc): Services,
    Path(kind): Path<String>,
    AdminUser(_): AdminUser,
    req: Request,
) -> Result<ApiOk<ImagePlaceholderDTO>, ApiError> {
    let (mut mp, budget) = extract_guarded_multipart(req, &state, 3 << 20).await?;
    let (mut mime, mut data) = (String::new(), None);
    while let Some(mut f) = mp
        .next_field()
        .await
        .map_err(|e| check_mp_err(&budget, "malformed multipart stream", &e))?
    {
        if f.name() == Some("file") {
            mime = f.content_type().unwrap_or("image/png").to_string();
            data = Some(
                read_capped_chunk_bytes_guarded(&mut f, 2 << 20, &budget, AppError::file_too_large)
                    .await?,
            );
            break;
        }
    }
    let bytes = data.ok_or_else(|| {
        ApiError(AppError::unprocessable(
            "FILE_REQUIRED",
            "multipart field 'file' is required",
        ))
    })?;
    Ok(ApiOk(
        svc.delivery_ops
            .set_placeholder(&kind, &mime, &bytes, "")
            .await?,
    ))
}

pub async fn admin_delete_placeholder(
    Services(svc): Services,
    Path(kind): Path<String>,
    AdminUser(_): AdminUser,
) -> Result<ApiOk<Value>, ApiError> {
    svc.delivery_ops.delete_placeholder(&kind).await?;
    Ok(deleted_ok())
}

// =========================================================================
// 6. Admin Governance, RBAC, Impersonation, Blocked Hashes, Commercial & Ops
// =========================================================================

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct AdminRoleReq {
    pub name: String,
    pub description: String,
    pub permissions: Vec<String>,
}

pub async fn admin_list_roles(
    Services(svc): Services,
    AdminUser(_): AdminUser,
) -> Result<ApiOk<Value>, ApiError> {
    let roles: Vec<AdminRoleDTO> = svc.governance.list_admin_roles().await?;
    Ok(ApiOk(json!({
        "roles": roles,
        "catalog": omi_svc_admin::ADMIN_PERMISSION_CATALOG,
    })))
}

pub async fn admin_create_role(
    Services(svc): Services,
    AdminUser(a): AdminUser,
    AppJson(req): AppJson<AdminRoleReq>,
) -> Result<ApiCreated<AdminRoleDTO>, ApiError> {
    Ok(ApiCreated(
        svc.governance
            .upsert_admin_role_checked(
                Some(&a.user_id),
                None,
                &req.name,
                &req.description,
                &req.permissions,
            )
            .await?,
    ))
}

pub async fn admin_update_role(
    Services(svc): Services,
    Path(id): Path<String>,
    AdminUser(a): AdminUser,
    AppJson(req): AppJson<AdminRoleReq>,
) -> Result<ApiOk<AdminRoleDTO>, ApiError> {
    Ok(ApiOk(
        svc.governance
            .upsert_admin_role_checked(
                Some(&a.user_id),
                Some(&id),
                &req.name,
                &req.description,
                &req.permissions,
            )
            .await?,
    ))
}

pub async fn admin_delete_role(
    Services(svc): Services,
    Path(id): Path<String>,
    AdminUser(a): AdminUser,
) -> Result<ApiOk<Value>, ApiError> {
    svc.governance
        .delete_admin_role_checked(Some(&a.user_id), &id)
        .await?;
    Ok(deleted_ok())
}

pub async fn admin_get_user_roles(
    Services(svc): Services,
    Path(uid): Path<String>,
    AdminUser(_): AdminUser,
) -> Result<ApiOk<Vec<String>>, ApiError> {
    Ok(ApiOk(svc.governance.list_user_admin_role_ids(&uid).await?))
}

pub async fn admin_assign_user_roles(
    Services(svc): Services,
    Path(uid): Path<String>,
    AdminUser(a): AdminUser,
    AppJson(req): AppJson<StringListReq>,
) -> Result<ApiOk<Value>, ApiError> {
    let ids = if !req.role_ids.is_empty() {
        &req.role_ids
    } else {
        &req.ids
    };
    svc.governance
        .assign_user_admin_roles_checked(Some(&a.user_id), &uid, ids)
        .await?;
    Ok(ApiOk(json!({ "assigned": true })))
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct ImpersonateReq {
    pub target_user_id: String,
    pub reason: String,
    pub ttl_minutes: i64,
}

pub async fn admin_list_impersonations(
    Services(svc): Services,
    AdminUser(_): AdminUser,
) -> Result<ApiOk<Vec<ImpersonationDTO>>, ApiError> {
    Ok(ApiOk(svc.governance.list_impersonations().await?))
}

pub async fn admin_start_impersonation(
    State(st): State<Arc<AppState>>,
    Services(svc): Services,
    headers: HeaderMap,
    ClientIp(ip): ClientIp,
    AdminUser(a): AdminUser,
    AppJson(req): AppJson<ImpersonateReq>,
) -> Result<Response, ApiError> {
    let ttl = if req.ttl_minutes <= 0 {
        30
    } else {
        req.ttl_minutes
    };
    let dto = svc
        .governance
        .start_impersonation(&a.user_id, &req.target_user_id, &req.reason, ttl)
        .await?;
    record_audit(
        &svc,
        &a,
        &ip,
        "user.impersonate.start",
        "user",
        &req.target_user_id,
        json!({ "reason": req.reason }),
    )
    .await;
    let mut rh = HeaderMap::new();
    set_cookie_on(
        (&st, &headers, &ip),
        &mut rh,
        IMPERSONATE_COOKIE_NAME,
        &dto.token,
        ttl.clamp(5, 120) * 60,
    )
    .await;
    Ok(ok_json_with_headers(StatusCode::CREATED, rh, dto))
}

pub async fn admin_end_impersonation(
    State(st): State<Arc<AppState>>,
    Services(svc): Services,
    headers: HeaderMap,
    ClientIp(ip): ClientIp,
    AuthUser(p): AuthUser,
) -> Result<Response, ApiError> {
    if let Some(tok) = header_str(&headers, &HDR_IMPERSONATE_TOKEN)
        .or_else(|| get_cookie_str(&headers, IMPERSONATE_COOKIE_NAME))
        && let Err(e) = svc.governance.end_impersonation(tok).await
    {
        tracing::warn!(err = %e, "end impersonation failed");
    }
    let _ = p;
    let mut rh = HeaderMap::new();
    set_cookie_on(
        (&st, &headers, &ip),
        &mut rh,
        IMPERSONATE_COOKIE_NAME,
        "",
        -1,
    )
    .await;
    Ok(ok_json_with_headers(
        StatusCode::OK,
        rh,
        json!({ "ended": true }),
    ))
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct AgreementReq {
    pub kind: String,
    pub version: String,
    pub title: String,
    pub content: String,
}

pub async fn admin_list_agreements(
    Services(svc): Services,
    AdminUser(_): AdminUser,
) -> Result<ApiOk<Vec<AgreementDTO>>, ApiError> {
    Ok(ApiOk(svc.governance.list_agreements(false).await?))
}

pub async fn admin_publish_agreement(
    Services(svc): Services,
    AdminUser(_): AdminUser,
    AppJson(req): AppJson<AgreementReq>,
) -> Result<ApiCreated<AgreementDTO>, ApiError> {
    Ok(ApiCreated(
        svc.governance
            .publish_agreement(&req.kind, &req.version, &req.title, &req.content)
            .await?,
    ))
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct BanHashReq {
    pub photo_id: String,
    pub reason: String,
}

pub async fn admin_list_blocked_hashes(
    Services(svc): Services,
    AdminUser(_): AdminUser,
) -> Result<ApiOk<Vec<BlockedHashDTO>>, ApiError> {
    Ok(ApiOk(svc.photo_ext.list_blocked_hashes(100).await?))
}

pub async fn admin_ban_photo_hash(
    Services(svc): Services,
    AdminUser(a): AdminUser,
    AppJson(req): AppJson<BanHashReq>,
) -> Result<ApiCreated<BlockedHashDTO>, ApiError> {
    Ok(ApiCreated(
        svc.photo_ext
            .ban_photo_hash(&req.photo_id, &a.user_id, &req.reason)
            .await?,
    ))
}

pub async fn admin_delete_blocked_hash(
    Services(svc): Services,
    Path(id): Path<String>,
    AdminUser(_): AdminUser,
) -> Result<ApiOk<Value>, ApiError> {
    svc.photo_ext.delete_blocked_hash(&id).await?;
    Ok(deleted_ok())
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct BackupReq {
    pub storage_id: String,
}

pub async fn admin_list_backups(
    Services(svc): Services,
    AdminUser(_): AdminUser,
) -> Result<ApiOk<Vec<DbBackupDTO>>, ApiError> {
    Ok(ApiOk(svc.governance.list_backups().await?))
}

pub async fn admin_trigger_backup(
    Services(svc): Services,
    AdminUser(_): AdminUser,
    body: Bytes,
) -> Result<ApiCreated<DbBackupDTO>, ApiError> {
    let req: BackupReq = parse_optional_json(&body);
    Ok(ApiCreated(
        svc.governance
            .trigger_db_backup(non_empty_opt(&req.storage_id))
            .await?,
    ))
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct QueuePauseReq {
    pub paused: bool,
}

pub async fn admin_get_queue_pause(
    Services(svc): Services,
    AdminUser(_): AdminUser,
) -> Result<ApiOk<Value>, ApiError> {
    Ok(ApiOk(
        json!({ "paused": svc.governance.is_queue_paused().await? }),
    ))
}

pub async fn admin_set_queue_pause(
    Services(svc): Services,
    AdminUser(_): AdminUser,
    AppJson(req): AppJson<QueuePauseReq>,
) -> Result<ApiOk<Value>, ApiError> {
    let p = svc.governance.set_queue_paused(req.paused).await?;
    Ok(ApiOk(json!({ "paused": p })))
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct SavedViewQuery {
    pub resource: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct SavedViewReq {
    pub resource: String,
    pub name: String,
    pub filters: Value,
}

pub async fn admin_list_saved_views(
    Services(svc): Services,
    Query(q): Query<SavedViewQuery>,
    AdminUser(a): AdminUser,
) -> Result<ApiOk<Vec<SavedViewDTO>>, ApiError> {
    Ok(ApiOk(
        svc.governance
            .list_saved_views(&a.user_id, &q.resource)
            .await?,
    ))
}

pub async fn admin_create_saved_view(
    Services(svc): Services,
    AdminUser(a): AdminUser,
    AppJson(req): AppJson<SavedViewReq>,
) -> Result<ApiCreated<SavedViewDTO>, ApiError> {
    Ok(ApiCreated(
        svc.governance
            .create_saved_view(&a.user_id, &req.resource, &req.name, req.filters)
            .await?,
    ))
}

pub async fn admin_delete_saved_view(
    Services(svc): Services,
    Path(id): Path<String>,
    AdminUser(a): AdminUser,
) -> Result<ApiOk<Value>, ApiError> {
    svc.governance.delete_saved_view(&a.user_id, &id).await?;
    Ok(deleted_ok())
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct NotifTplReq {
    pub code: String,
    pub name: String,
    pub title_template: String,
    pub body_template: String,
    pub channels: Vec<String>,
    pub is_enabled: Option<bool>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct BroadcastReq {
    pub title: String,
    pub body: String,
    pub group_id: String,
}

pub async fn admin_list_notification_templates(
    Services(svc): Services,
    AdminUser(_): AdminUser,
) -> Result<ApiOk<Vec<NotificationTemplateDTO>>, ApiError> {
    Ok(ApiOk(svc.governance.list_notification_templates().await?))
}

pub async fn admin_upsert_notification_template(
    Services(svc): Services,
    Path(code): Path<String>,
    AdminUser(_): AdminUser,
    AppJson(req): AppJson<NotifTplReq>,
) -> Result<ApiOk<NotificationTemplateDTO>, ApiError> {
    let eff_code = first_non_empty(&[&code, &req.code]);
    Ok(ApiOk(
        svc.governance
            .upsert_notification_template(
                &eff_code,
                &req.name,
                &req.title_template,
                &req.body_template,
                &req.channels,
                req.is_enabled.unwrap_or(true),
            )
            .await?,
    ))
}

pub async fn admin_broadcast_notification(
    Services(svc): Services,
    AdminUser(_): AdminUser,
    AppJson(req): AppJson<BroadcastReq>,
) -> Result<ApiOk<Value>, ApiError> {
    let sent = svc
        .governance
        .broadcast_notification(&req.title, &req.body, non_empty_opt(&req.group_id))
        .await?;
    Ok(ApiOk(json!({ "sent": sent })))
}

pub async fn admin_list_redeem_codes(
    Services(svc): Services,
    AdminUser(_): AdminUser,
) -> Result<ApiOk<Vec<RedeemCodeDTO>>, ApiError> {
    Ok(ApiOk(svc.governance.list_redeem_codes().await?))
}

pub async fn admin_create_redeem_code(
    Services(svc): Services,
    AdminUser(_): AdminUser,
    AppJson(inp): AppJson<RedeemCodeInput>,
) -> Result<ApiCreated<RedeemCodeDTO>, ApiError> {
    Ok(ApiCreated(svc.governance.create_redeem_code(inp).await?))
}

pub async fn admin_delete_redeem_code(
    Services(svc): Services,
    Path(id): Path<String>,
    AdminUser(_): AdminUser,
) -> Result<ApiOk<Value>, ApiError> {
    svc.governance.delete_redeem_code(&id).await?;
    Ok(deleted_ok())
}

pub async fn admin_list_referrals(
    Services(svc): Services,
    AdminUser(_): AdminUser,
) -> Result<ApiOk<Vec<ReferralRewardItemDTO>>, ApiError> {
    Ok(ApiOk(svc.governance.list_admin_referrals().await?))
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct ImportReq {
    pub source_type: String,
    pub config: Value,
}

pub async fn admin_list_migration_imports(
    Services(svc): Services,
    AdminUser(_): AdminUser,
) -> Result<ApiOk<Vec<MigrationImportDTO>>, ApiError> {
    Ok(ApiOk(svc.governance.list_migration_imports().await?))
}

pub async fn admin_create_migration_import(
    Services(svc): Services,
    AdminUser(a): AdminUser,
    AppJson(req): AppJson<ImportReq>,
) -> Result<ApiCreated<MigrationImportDTO>, ApiError> {
    Ok(ApiCreated(
        svc.governance
            .create_migration_import(&a.user_id, &req.source_type, req.config)
            .await?,
    ))
}

pub async fn admin_reconcile_usage(
    Services(svc): Services,
    AdminUser(_): AdminUser,
) -> Result<ApiOk<UsageReconcileReport>, ApiError> {
    Ok(ApiOk(svc.governance.reconcile_usage().await?))
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct CleanupOverQuotaReq {
    pub dry_run: Option<bool>,
}

pub async fn admin_cleanup_over_quota(
    Services(svc): Services,
    AdminUser(_): AdminUser,
    body: Bytes,
) -> Result<ApiOk<OverQuotaCleanupReport>, ApiError> {
    let req: CleanupOverQuotaReq = parse_optional_json(&body);
    Ok(ApiOk(
        svc.governance
            .cleanup_over_quota(req.dry_run.unwrap_or(true))
            .await?,
    ))
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct CollectMetricsReq {
    pub date: String,
    pub timezone: String,
}

pub async fn admin_collect_metrics(
    Services(svc): Services,
    AdminUser(_): AdminUser,
    body: Bytes,
) -> Result<ApiOk<Value>, ApiError> {
    let req: CollectMetricsReq = parse_optional_json(&body);
    let date = if req.date.trim().is_empty() {
        chrono::Utc::now().date_naive()
    } else {
        NaiveDate::parse_from_str(req.date.trim(), "%Y-%m-%d")
            .map_err(|_| ApiError(AppError::validation_error("date must be YYYY-MM-DD format")))?
    };
    let pt = svc
        .analytics
        .collect_daily_metrics(date, non_empty_opt(&req.timezone))
        .await?;
    Ok(ApiOk(json!({ "point": pt })))
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct VerifyUpgradeReq {
    pub pubkey_hex: String,
    pub version: String,
    pub download_url: String,
    pub sha256: String,
    pub released_at: String,
    pub notes: String,
    pub signature_hex: String,
}

pub async fn admin_verify_upgrade_manifest(
    AdminUser(_): AdminUser,
    AppJson(req): AppJson<VerifyUpgradeReq>,
) -> Result<ApiOk<Value>, ApiError> {
    let manifest = UpgradeManifest {
        version: req.version,
        download_url: req.download_url,
        sha256: req.sha256,
        released_at: req.released_at,
        notes: req.notes,
        signature_hex: req.signature_hex,
    };
    match omi_svc_admin::GovernanceService::verify_signed_upgrade_manifest(
        &req.pubkey_hex,
        &manifest,
    ) {
        Ok(()) => Ok(ApiOk(
            json!({ "verified": true, "version": manifest.version }),
        )),
        Err(reason) => Err(ApiError(AppError::unprocessable(
            "INVALID_UPGRADE_SIGNATURE",
            reason,
        ))),
    }
}
