use axum::body::Bytes;
use omi_core::model::PhotoDTO;
use omi_svc_media::{
    AvailableHandleDriver, PhotoListFilter, PhotoUpdatePatch, RehandleBatchStatus,
};

use super::prelude::*;

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct IdsReq {
    pub ids: Vec<String>,
    pub photo_ids: Vec<String>,
    pub driver_id: String,
    pub visibility: String,
}

impl IdsReq {
    #[inline]
    pub fn pick_ids(&self) -> &[String] {
        if !self.ids.is_empty() {
            &self.ids
        } else {
            &self.photo_ids
        }
    }

    #[inline]
    pub fn pick_photo_ids(&self) -> &[String] {
        if !self.photo_ids.is_empty() {
            &self.photo_ids
        } else {
            &self.ids
        }
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct TagReq {
    pub tags: Vec<String>,
    pub name: String,
    pub tag: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct UserPhotoListQuery {
    #[serde(flatten)]
    pub page: Pagination,
    pub q: String,
    pub album_id: String,
    pub tag: String,
    pub visibility: String,
    pub storage_id: String,
    pub sort_by: String,
    pub sort_dir: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct RehandleStatusQuery {
    pub job_id: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct RemoveTagQuery {
    pub tag: String,
}

pub async fn list_user_photos(
    Services(svc): Services,
    AuthUser(p): AuthUser,
    Query(q): Query<UserPhotoListQuery>,
) -> Result<ApiList<Vec<PhotoDTO>>, ApiError> {
    let (page, per_page) = q.page.clamped();
    let (items, total) = svc
        .photos
        .list_user_photos(
            &p.user_id,
            PhotoListFilter {
                page,
                per_page,
                album_id: q.album_id,
                tag: q.tag,
                visibility: q.visibility,
                scan_status: String::new(),
                query: q.q,
                storage_id: q.storage_id,
                sort_by: q.sort_by,
                sort_dir: q.sort_dir,
            },
        )
        .await?;
    Ok(ApiList::new(items, page, per_page, total))
}

pub async fn delete_user_photos_batch(
    Services(svc): Services,
    AuthUser(p): AuthUser,
    AppJson(req): AppJson<IdsReq>,
) -> Result<ApiOk<Value>, ApiError> {
    let ids = req.pick_ids();
    ensure_ok(!ids.is_empty(), || {
        AppError::validation_error("ids must not be empty")
    })?;
    let deleted = svc
        .photos
        .delete_photos(ids, &p.user_id, p.is_admin())
        .await?;
    Ok(ApiOk(json!({ "deleted": deleted })))
}

pub async fn batch_update_visibility(
    Services(svc): Services,
    AuthUser(p): AuthUser,
    AppJson(req): AppJson<IdsReq>,
) -> Result<ApiOk<Value>, ApiError> {
    let updated = svc
        .photos
        .batch_update_visibility(req.pick_ids(), &p.user_id, p.is_admin(), &req.visibility)
        .await?;
    Ok(ApiOk(json!({ "updated": updated })))
}

pub async fn user_rehandle_start(
    Services(svc): Services,
    headers: HeaderMap,
    AuthUser(p): AuthUser,
    AppJson(req): AppJson<IdsReq>,
) -> Result<ApiAccepted<RehandleBatchStatus>, Response> {
    let batch = svc
        .rehandle
        .start_batch_with_idempotency(
            &p.user_id,
            p.is_admin(),
            req.pick_photo_ids(),
            &req.driver_id,
            idempotency_key(&headers, None),
        )
        .await
        .map_err(super::upload::idem_err_response)?;
    Ok(ApiAccepted(batch))
}

pub async fn user_rehandle_status(
    Services(svc): Services,
    AuthUser(p): AuthUser,
    Query(q): Query<RehandleStatusQuery>,
) -> Result<ApiOk<RehandleBatchStatus>, ApiError> {
    let status = svc
        .rehandle
        .get_status_for_actor(&q.job_id, &p.user_id, p.is_admin())
        .await?;
    Ok(ApiOk(status))
}

pub async fn list_user_handle_drivers(
    Services(svc): Services,
    AuthUser(p): AuthUser,
) -> Result<ApiOk<Vec<AvailableHandleDriver>>, ApiError> {
    Ok(ApiOk(
        svc.rehandle
            .list_available_handle_drivers(&p.user_id, p.is_admin())
            .await?,
    ))
}

pub async fn get_user_photo(
    Services(svc): Services,
    Path(id): Path<String>,
    AuthUser(p): AuthUser,
) -> Result<ApiOk<PhotoDTO>, ApiError> {
    Ok(ApiOk(
        svc.photos.get_photo(&id, &p.user_id, p.is_admin()).await?,
    ))
}

pub async fn update_user_photo(
    Services(svc): Services,
    Path(id): Path<String>,
    AuthUser(p): AuthUser,
    AppJson(patch): AppJson<PhotoUpdatePatch>,
) -> Result<ApiOk<PhotoDTO>, ApiError> {
    Ok(ApiOk(
        svc.photos
            .update_photo(&id, &p.user_id, p.is_admin(), patch)
            .await?,
    ))
}

pub async fn delete_user_photo_single(
    Services(svc): Services,
    Path(id): Path<String>,
    AuthUser(p): AuthUser,
) -> Result<ApiOk<Value>, ApiError> {
    let n = svc
        .photos
        .delete_photos(&[id], &p.user_id, p.is_admin())
        .await?;
    ensure_ok(n > 0, AppError::photo_not_found)?;
    Ok(ApiOk(json!({ "deleted": n })))
}

pub async fn add_photo_tags(
    Services(svc): Services,
    Path(id): Path<String>,
    AuthUser(p): AuthUser,
    AppJson(mut req): AppJson<TagReq>,
) -> Result<ApiOk<Value>, ApiError> {
    if !req.name.trim().is_empty() {
        req.tags.push(req.name);
    }
    if !req.tag.trim().is_empty() {
        req.tags.push(req.tag);
    }
    let tags = svc
        .photos
        .add_tags(&id, &p.user_id, p.is_admin(), &req.tags)
        .await?;
    Ok(ApiOk(json!({ "tags": tags })))
}

pub async fn remove_photo_tag_query(
    Services(svc): Services,
    Path(id): Path<String>,
    Query(q): Query<RemoveTagQuery>,
    AuthUser(p): AuthUser,
    body: Bytes,
) -> Result<ApiOk<Value>, ApiError> {
    let req: TagReq = parse_optional_json(&body);
    let tag = first_non_empty(&[&q.tag, &req.tag, &req.name]);
    ensure_ok(!tag.is_empty(), || {
        AppError::validation_error("tag is required")
    })?;
    let tags = svc
        .photos
        .remove_tag(&id, &p.user_id, p.is_admin(), &tag)
        .await?;
    Ok(ApiOk(json!({ "tags": tags })))
}

pub async fn remove_photo_tag_path(
    Services(svc): Services,
    Path((id, tag)): Path<(String, String)>,
    AuthUser(p): AuthUser,
) -> Result<ApiOk<Value>, ApiError> {
    let t = tag.trim();
    ensure_ok(!t.is_empty(), || {
        AppError::validation_error("tag is required")
    })?;
    let tags = svc
        .photos
        .remove_tag(&id, &p.user_id, p.is_admin(), t)
        .await?;
    Ok(ApiOk(json!({ "tags": tags })))
}
