use chrono::{DateTime, Duration, NaiveDateTime, Utc};
use omi_core::crypto::{self, UnlockClaims};
use omi_core::model::{
    Album, AlbumDetailResult, ApiSuccessEnvelope, PageMeta, REPORT_TARGET_ALBUM,
    REPORT_TARGET_PHOTO, REPORT_TARGET_SHARE, Report, Share,
};
use omi_svc_media::{
    ActiveAuthorItem, ExplorePhotoItem, PopularTag, ShareUpsertRequest, UserPublicProfile,
};

use super::album::PasswordReq;
use super::prelude::*;
use crate::middleware::HDR_UNLOCK_TOKEN;

const UNLOCK_COOKIE: &str = "omi_unlocks";
const VIEWED_SHARES_COOKIE: &str = "omi_viewed_shares";

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct ShareUpsertPayload {
    pub title: String,
    pub password: Option<String>,
    pub clear_password: bool,
    #[serde(deserialize_with = "de_opt_str")]
    pub expires_at: Option<Option<String>>,
    pub expires_in_hours: i64,
    pub clear_expiry: bool,
    pub photo_ids: Option<Vec<String>>,
    pub album_ids: Option<Vec<String>>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct ReportReq {
    pub reason: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct ExplorePhotosQuery {
    #[serde(flatten)]
    pub page: Pagination,
    pub tag: String,
    pub q: String,
    pub sort_by: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct PopularTagsQuery {
    #[serde(deserialize_with = "de_opt_int")]
    pub limit: Option<i64>,
}

fn de_opt_str<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Option<String>>, D::Error> {
    Ok(Some(Option::<String>::deserialize(d)?))
}

fn append_capped(list: &mut Vec<String>, item: String, lim: usize) {
    list.retain(|v| v != &item);
    list.push(item);
    if list.len() > lim {
        list.drain(..list.len() - lim);
    }
}

fn actor_uid(p: &Option<AuthUser>) -> &str {
    p.as_ref()
        .map(|AuthUser(u)| u.user_id.as_str())
        .unwrap_or("")
}

fn parse_unlocks(h: &HeaderMap, secret: &[u8]) -> UnlockClaims {
    let mut m = UnlockClaims {
        albums: Vec::new(),
        shares: Vec::new(),
        iat: 0,
        exp: 0,
    };
    if secret.is_empty() {
        return m;
    }
    for raw in [
        header_str(h, &HDR_UNLOCK_TOKEN),
        get_cookie_str(h, UNLOCK_COOKIE),
    ]
    .into_iter()
    .flatten()
    {
        if let Ok(c) = crypto::parse_unlock_jwt(secret, raw) {
            for a in c.albums {
                append_capped(&mut m.albums, a, 32);
            }
            for s in c.shares {
                append_capped(&mut m.shares, s, 32);
            }
        }
    }
    m
}

fn build_share_upsert(req: ShareUpsertPayload) -> Result<ShareUpsertRequest, AppError> {
    let parse_dt = |s: &str| {
        DateTime::parse_from_rfc3339(s)
            .ok()
            .map(|d| d.with_timezone(&Utc))
            .or_else(|| {
                NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S")
                    .ok()
                    .map(|n| n.and_utc())
            })
    };
    let (expires_at, clear_exp) =
        match &req.expires_at {
            Some(None) => (None, true),
            Some(Some(s)) if s.trim().is_empty() => (None, true),
            Some(Some(s)) => (
                Some(parse_dt(s.trim()).ok_or_else(|| {
                    AppError::validation_error("expires_at must be RFC3339 format")
                })?),
                false,
            ),
            None if req.expires_in_hours > 0 => (
                Some(Utc::now() + Duration::hours(req.expires_in_hours)),
                false,
            ),
            None => (None, false),
        };
    Ok(ShareUpsertRequest {
        title: req.title,
        password: req.password,
        clear_password: req.clear_password,
        expires_at,
        clear_expiry: req.clear_expiry || clear_exp,
        photo_ids: req.photo_ids,
        album_ids: req.album_ids,
    })
}

async fn set_like_impl(
    svc: &AppServices,
    target: &str,
    id: &str,
    p: &Principal,
    like: bool,
) -> Result<ApiOk<Value>, ApiError> {
    let (cnt, liked) = svc.explore.set_like(&p.user_id, target, id, like).await?;
    Ok(ApiOk(json!({ "likes_count": cnt, "liked": liked })))
}

async fn report_target_impl(
    svc: &AppServices,
    target: &str,
    id: &str,
    p: Option<AuthUser>,
    req: ReportReq,
) -> Result<ApiCreated<Report>, ApiError> {
    let uid = p.as_ref().map(|AuthUser(u)| u.user_id.as_str());
    Ok(ApiCreated(
        svc.reports
            .create_report(uid, target, id, &req.reason)
            .await?,
    ))
}

async fn unlock_resource(
    ctx: ReqCtx<'_>,
    svc: &AppServices,
    is_share: bool,
    (rate_key, res_key, pw): (&str, &str, &str),
) -> Result<Response, ApiError> {
    let ip_s = ctx.2.ip_string();
    ensure_ok(
        ctx.0
            .rate_limiter()
            .allow_resource_unlock_dual(&ip_s, rate_key),
        || {
            AppError::too_many_requests(
                "RATE_LIMITED",
                "too many unlock attempts; please wait before trying again",
            )
        },
    )?;
    // CE-S1: single-query password verification returning the verified row's hash prefix atomically.
    let pfx = if is_share {
        svc.shares.verify_password_and_prefix(res_key, pw).await?
    } else {
        svc.albums.verify_password_and_prefix(res_key, pw).await?
    }
    .ok_or_else(|| {
        ApiError(AppError::forbidden(
            "INVALID_PASSWORD",
            if is_share {
                "incorrect share password"
            } else {
                "incorrect album password"
            },
        ))
    })?;

    let mut rh = HeaderMap::new();
    let tok = if svc.jwt_secret.is_empty() {
        String::new()
    } else {
        let mut c = parse_unlocks(ctx.1, &svc.jwt_secret);
        let dst = if is_share {
            &mut c.shares
        } else {
            &mut c.albums
        };
        append_capped(dst, format!("{res_key}:{pfx}"), 32);
        match crypto::issue_unlock_jwt(
            &svc.jwt_secret,
            c.albums,
            c.shares,
            Duration::seconds(86_400),
        ) {
            Ok(signed) => {
                set_cookie_on(ctx, &mut rh, UNLOCK_COOKIE, &signed, 86_400).await;
                signed
            }
            Err(_) => String::new(),
        }
    };
    Ok(ok_json_with_headers(
        StatusCode::OK,
        rh,
        json!({ "unlocked": true, "unlock_token": tok }),
    ))
}

// ---- User Shares ----

pub async fn list_user_shares(
    Services(svc): Services,
    AuthUser(p): AuthUser,
    Query(q): Query<SearchPageQuery>,
) -> Result<ApiList<Vec<Share>>, ApiError> {
    let (pg, pp) = q.page.clamped();
    let (items, total) = svc
        .shares
        .list_user_shares(&p.user_id, pg, pp, &q.q)
        .await?;
    Ok(ApiList::new(items, pg, pp, total))
}

pub async fn create_user_share(
    Services(svc): Services,
    AuthUser(p): AuthUser,
    AppJson(req): AppJson<ShareUpsertPayload>,
) -> Result<ApiCreated<Share>, ApiError> {
    let share = svc
        .shares
        .create_share(&p.user_id, build_share_upsert(req)?)
        .await?;
    Ok(ApiCreated(share))
}

const SHARE_READ_PERMS: &[&str] = &["shares:read", "shares:manage"];
const SHARE_MANAGE_PERMS: &[&str] = &["shares:manage"];
const ALBUM_READ_PERMS: &[&str] = &["albums:read", "albums:manage"];

pub async fn get_user_share(
    Services(svc): Services,
    Path(id): Path<String>,
    AuthUser(p): AuthUser,
) -> Result<ApiOk<Share>, ApiError> {
    let can_read = admin_has_perm(&svc, &p, SHARE_READ_PERMS).await;
    Ok(ApiOk(
        svc.shares.get_user_share(&id, &p.user_id, can_read).await?,
    ))
}

pub async fn update_user_share(
    Services(svc): Services,
    Path(id): Path<String>,
    AuthUser(p): AuthUser,
    AppJson(req): AppJson<ShareUpsertPayload>,
) -> Result<ApiOk<Share>, ApiError> {
    let can_manage = admin_has_perm(&svc, &p, SHARE_MANAGE_PERMS).await;
    let share = svc
        .shares
        .update_share(&id, &p.user_id, can_manage, build_share_upsert(req)?)
        .await?;
    Ok(ApiOk(share))
}

pub async fn delete_user_share(
    Services(svc): Services,
    Path(id): Path<String>,
    AuthUser(p): AuthUser,
) -> Result<ApiOk<Value>, ApiError> {
    let can_manage = admin_has_perm(&svc, &p, SHARE_MANAGE_PERMS).await;
    svc.shares.delete_share(&id, &p.user_id, can_manage).await?;
    Ok(deleted_ok())
}

// ---- Public Share View / Social ----

pub async fn view_share(
    State(st): State<Arc<AppState>>,
    Services(svc): Services,
    Path(slug): Path<String>,
    Query(q): Query<Pagination>,
    headers: HeaderMap,
    ClientIp(ip): ClientIp,
    principal: Option<AuthUser>,
) -> Result<Response, ApiError> {
    let (page, per_page) = q.clamped();
    let is_admin = match principal.as_ref() {
        Some(AuthUser(u)) => admin_has_perm(&svc, u, SHARE_READ_PERMS).await,
        None => false,
    };
    let unlocks = parse_unlocks(&headers, &svc.jwt_secret).shares;
    let mut viewed: Vec<String> = get_cookie_str(&headers, VIEWED_SHARES_COOKIE)
        .map(|raw| {
            raw.split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    // CE-S1: atomic same-row unlock token validation inside ShareService.
    let (res, did_inc) = svc
        .shares
        .view_share_with_unlocks(
            &slug,
            actor_uid(&principal),
            is_admin,
            &unlocks,
            viewed.contains(&slug),
            page,
            per_page,
        )
        .await?;
    let mut rh = HeaderMap::new();
    if did_inc {
        append_capped(&mut viewed, slug, 50);
        set_cookie_on(
            (&st, &headers, &ip),
            &mut rh,
            VIEWED_SHARES_COOKIE,
            &viewed.join(","),
            86_400,
        )
        .await;
    }
    let total = res.total;
    Ok((
        StatusCode::OK,
        rh,
        axum::Json(ApiSuccessEnvelope::ok_with_meta(
            res,
            PageMeta {
                page,
                per_page,
                total,
            },
        )),
    )
        .into_response())
}

pub async fn unlock_share(
    State(st): State<Arc<AppState>>,
    Services(svc): Services,
    Path(slug): Path<String>,
    headers: HeaderMap,
    ClientIp(ip): ClientIp,
    AppJson(req): AppJson<PasswordReq>,
) -> Result<Response, ApiError> {
    let rate_key = format!("share:{slug}");
    unlock_resource(
        (&st, &headers, &ip),
        &svc,
        true,
        (&rate_key, &slug, &req.password),
    )
    .await
}

pub async fn like_share(
    Services(svc): Services,
    Path(slug): Path<String>,
    AuthUser(u): AuthUser,
) -> Result<ApiOk<Value>, ApiError> {
    let id = svc.shares.resolve_share_id_by_slug(&slug).await?;
    set_like_impl(&svc, REPORT_TARGET_SHARE, &id, &u, true).await
}

pub async fn unlike_share(
    Services(svc): Services,
    Path(slug): Path<String>,
    AuthUser(u): AuthUser,
) -> Result<ApiOk<Value>, ApiError> {
    let id = svc.shares.resolve_share_id_by_slug(&slug).await?;
    set_like_impl(&svc, REPORT_TARGET_SHARE, &id, &u, false).await
}

pub async fn report_share(
    Services(svc): Services,
    Path(id): Path<String>,
    principal: Option<AuthUser>,
    AppJson(req): AppJson<ReportReq>,
) -> Result<ApiCreated<Report>, ApiError> {
    report_target_impl(&svc, REPORT_TARGET_SHARE, &id, principal, req).await
}

// ---- Explore ----

pub async fn explore_photos(
    Services(svc): Services,
    principal: Option<AuthUser>,
    Query(q): Query<ExplorePhotosQuery>,
) -> Result<ApiList<Vec<ExplorePhotoItem>>, ApiError> {
    let (pg, pp) = q.page.clamped();
    let (items, total) = svc
        .explore
        .list_photos(actor_uid(&principal), pg, pp, &q.tag, &q.q, &q.sort_by)
        .await?;
    Ok(ApiList::new(items, pg, pp, total))
}

pub async fn explore_popular_tags(
    Services(svc): Services,
    principal: Option<AuthUser>,
    Query(q): Query<PopularTagsQuery>,
) -> Result<ApiOk<Vec<PopularTag>>, ApiError> {
    let vid = principal
        .as_ref()
        .map(|AuthUser(u)| u.user_id.as_str())
        .unwrap_or("");
    Ok(ApiOk(
        svc.explore.popular_tags(vid, q.limit.unwrap_or(0)).await?,
    ))
}

pub async fn explore_active_authors(
    Services(svc): Services,
    principal: Option<AuthUser>,
    Query(q): Query<PopularTagsQuery>,
) -> Result<ApiOk<Vec<ActiveAuthorItem>>, ApiError> {
    let vid = principal
        .as_ref()
        .map(|AuthUser(u)| u.user_id.as_str())
        .unwrap_or("");
    Ok(ApiOk(
        svc.explore
            .active_authors(vid, q.limit.unwrap_or(0))
            .await?,
    ))
}

pub async fn explore_albums(
    Services(svc): Services,
    principal: Option<AuthUser>,
    Query(q): Query<SearchPageQuery>,
) -> Result<ApiList<Vec<Album>>, ApiError> {
    let (pg, pp) = q.page.clamped();
    let (items, total) = svc
        .explore
        .list_albums(actor_uid(&principal), pg, pp, &q.q)
        .await?;
    Ok(ApiList::new(items, pg, pp, total))
}

pub async fn explore_album_detail(
    Services(svc): Services,
    Path(id): Path<String>,
    Query(q): Query<Pagination>,
    headers: HeaderMap,
    principal: Option<AuthUser>,
) -> Result<ApiList<AlbumDetailResult>, ApiError> {
    let (pg, pp) = q.clamped();
    let is_admin = match principal.as_ref() {
        Some(AuthUser(u)) => admin_has_perm(&svc, u, ALBUM_READ_PERMS).await,
        None => false,
    };
    let unlocks = parse_unlocks(&headers, &svc.jwt_secret).albums;
    // CE-S1: atomic same-row unlock token validation inside ExploreService.
    let res = svc
        .explore
        .get_album_detail_with_unlocks(&id, actor_uid(&principal), is_admin, &unlocks, pg, pp)
        .await?;
    let total = res.total;
    Ok(ApiList::new(res, pg, pp, total))
}

pub async fn unlock_album(
    State(st): State<Arc<AppState>>,
    Services(svc): Services,
    Path(id): Path<String>,
    headers: HeaderMap,
    ClientIp(ip): ClientIp,
    AppJson(req): AppJson<PasswordReq>,
) -> Result<Response, ApiError> {
    unlock_resource((&st, &headers, &ip), &svc, false, (&id, &id, &req.password)).await
}

pub async fn explore_user_profile(
    Services(svc): Services,
    Path(username): Path<String>,
    Query(q): Query<Pagination>,
    principal: Option<AuthUser>,
) -> Result<ApiList<UserPublicProfile>, ApiError> {
    let (pg, pp) = q.clamped();
    let prof = svc
        .explore
        .get_user_public_profile(&username, actor_uid(&principal), pg, pp)
        .await?;
    let total = prof.photos_total;
    Ok(ApiList::new(prof, pg, pp, total))
}

pub async fn like_photo(
    Services(svc): Services,
    Path(id): Path<String>,
    AuthUser(u): AuthUser,
) -> Result<ApiOk<Value>, ApiError> {
    set_like_impl(&svc, REPORT_TARGET_PHOTO, &id, &u, true).await
}

pub async fn unlike_photo(
    Services(svc): Services,
    Path(id): Path<String>,
    AuthUser(u): AuthUser,
) -> Result<ApiOk<Value>, ApiError> {
    set_like_impl(&svc, REPORT_TARGET_PHOTO, &id, &u, false).await
}

pub async fn report_photo(
    Services(svc): Services,
    Path(id): Path<String>,
    principal: Option<AuthUser>,
    AppJson(req): AppJson<ReportReq>,
) -> Result<ApiCreated<Report>, ApiError> {
    report_target_impl(&svc, REPORT_TARGET_PHOTO, &id, principal, req).await
}

pub async fn like_album(
    Services(svc): Services,
    Path(id): Path<String>,
    AuthUser(u): AuthUser,
) -> Result<ApiOk<Value>, ApiError> {
    set_like_impl(&svc, REPORT_TARGET_ALBUM, &id, &u, true).await
}

pub async fn unlike_album(
    Services(svc): Services,
    Path(id): Path<String>,
    AuthUser(u): AuthUser,
) -> Result<ApiOk<Value>, ApiError> {
    set_like_impl(&svc, REPORT_TARGET_ALBUM, &id, &u, false).await
}

pub async fn report_album(
    Services(svc): Services,
    Path(id): Path<String>,
    principal: Option<AuthUser>,
    AppJson(req): AppJson<ReportReq>,
) -> Result<ApiCreated<Report>, ApiError> {
    report_target_impl(&svc, REPORT_TARGET_ALBUM, &id, principal, req).await
}
