use omi_core::model::Album;

use super::photo::IdsReq;
use super::prelude::*;

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct AlbumPatchReq {
    pub name: Option<String>,
    pub intro: Option<String>,
    pub is_public: Option<bool>,
    pub cover_photo_id: Option<String>,
    pub clear_password: bool,
    pub password: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct PasswordReq {
    pub password: String,
}

fn require_photo_ids(req: &IdsReq) -> Result<&[String], ApiError> {
    let ids = req.pick_photo_ids();
    ensure_ok(!ids.is_empty(), || {
        AppError::validation_error("photo_ids must not be empty")
    })?;
    Ok(ids)
}

pub async fn list_user_albums(
    Services(svc): Services,
    AuthUser(p): AuthUser,
    Query(q): Query<SearchPageQuery>,
) -> Result<ApiList<Vec<Album>>, ApiError> {
    let (pg, pp) = q.page.clamped();
    let (items, total) = svc
        .albums
        .list_user_albums(&p.user_id, pg, pp, &q.q)
        .await?;
    Ok(ApiList::new(items, pg, pp, total))
}

pub async fn create_album(
    Services(svc): Services,
    AuthUser(p): AuthUser,
    AppJson(req): AppJson<AlbumPatchReq>,
) -> Result<ApiCreated<Album>, ApiError> {
    let album = svc
        .albums
        .create_album(
            &p.user_id,
            req.name.as_deref().unwrap_or(""),
            req.intro.as_deref().unwrap_or(""),
            req.is_public.unwrap_or(false),
        )
        .await?;
    Ok(ApiCreated(album))
}

pub async fn get_user_album(
    Services(svc): Services,
    Path(id): Path<String>,
    AuthUser(p): AuthUser,
    Query(q): Query<Pagination>,
) -> Result<ApiList<Value>, ApiError> {
    let (pg, pp) = q.clamped();
    let (al, photos, total) = svc
        .albums
        .get_user_album(&id, &p.user_id, p.is_admin(), pg, pp)
        .await?;
    let (lc, liked) = (al.likes_count, al.liked);
    Ok(ApiList::new(
        json!({
            "locked": false,
            "album": al,
            "photos": photos,
            "total": total,
            "likes_count": lc,
            "liked": liked,
        }),
        pg,
        pp,
        total,
    ))
}

pub async fn update_user_album(
    Services(svc): Services,
    Path(id): Path<String>,
    AuthUser(p): AuthUser,
    AppJson(req): AppJson<AlbumPatchReq>,
) -> Result<ApiOk<Album>, ApiError> {
    let album = svc
        .albums
        .update_album(
            &id,
            &p.user_id,
            p.is_admin(),
            req.name.as_deref(),
            req.intro.as_deref(),
            req.is_public,
            req.cover_photo_id.as_deref(),
        )
        .await?;
    Ok(ApiOk(album))
}

pub async fn delete_user_album(
    Services(svc): Services,
    Path(id): Path<String>,
    AuthUser(p): AuthUser,
) -> Result<ApiOk<Value>, ApiError> {
    svc.albums
        .delete_album(&id, &p.user_id, p.is_admin())
        .await?;
    Ok(deleted_ok())
}

pub async fn set_album_password(
    Services(svc): Services,
    Path(id): Path<String>,
    AuthUser(p): AuthUser,
    AppJson(req): AppJson<PasswordReq>,
) -> Result<ApiOk<Value>, ApiError> {
    ensure_ok(!req.password.trim().is_empty(), || {
        AppError::validation_error("password is required")
    })?;
    svc.albums
        .set_password(&id, &p.user_id, p.is_admin(), &req.password)
        .await?;
    Ok(ApiOk(json!({ "has_password": true })))
}

pub async fn clear_album_password(
    Services(svc): Services,
    Path(id): Path<String>,
    AuthUser(p): AuthUser,
) -> Result<ApiOk<Value>, ApiError> {
    svc.albums
        .clear_password(&id, &p.user_id, p.is_admin())
        .await?;
    Ok(ApiOk(json!({ "has_password": false })))
}

pub async fn add_album_photos(
    Services(svc): Services,
    Path(id): Path<String>,
    AuthUser(p): AuthUser,
    AppJson(req): AppJson<IdsReq>,
) -> Result<ApiOk<Value>, ApiError> {
    let added = svc
        .albums
        .add_photos(&id, &p.user_id, p.is_admin(), require_photo_ids(&req)?)
        .await?;
    Ok(ApiOk(json!({ "added": added })))
}

pub async fn remove_album_photos(
    Services(svc): Services,
    Path(id): Path<String>,
    AuthUser(p): AuthUser,
    AppJson(req): AppJson<IdsReq>,
) -> Result<ApiOk<Value>, ApiError> {
    let removed = svc
        .albums
        .remove_photos(&id, &p.user_id, p.is_admin(), require_photo_ids(&req)?)
        .await?;
    Ok(ApiOk(json!({ "removed": removed })))
}
