use axum::body::{Body, Bytes};
use axum::extract::Request;
use omi_core::model::PhotoDTO;
use omi_svc_media::{
    AvailableHandleDriver, PhotoDailyStatDTO, PhotoExtendedMetaDTO, PhotoListFilter,
    PhotoUpdatePatch, RehandleBatchStatus, ReplacePhotoResult, TrashedPhotoDTO,
};

use super::prelude::*;
use super::{allowed_inline_image_mime, apply_media_isolation_headers};

const PHOTO_READ_PERMS: &[&str] = &["photos:read", "photos:write", "photos:delete"];
const PHOTO_WRITE_PERMS: &[&str] = &["photos:write"];
const PHOTO_DELETE_PERMS: &[&str] = &["photos:delete"];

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

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct DeletePhotoQuery {
    pub permanent: bool,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct PhotoStatsQuery {
    #[serde(deserialize_with = "de_opt_int")]
    pub days: Option<i64>,
}

pub async fn delete_user_photos_batch(
    Services(svc): Services,
    AuthUser(p): AuthUser,
    Query(q): Query<DeletePhotoQuery>,
    AppJson(req): AppJson<IdsReq>,
) -> Result<ApiOk<Value>, ApiError> {
    let ids = req.pick_ids();
    ensure_ok(!ids.is_empty(), || {
        AppError::validation_error("ids must not be empty")
    })?;
    let recycle_days = if q.permanent {
        0
    } else {
        svc.evaluator
            .resolve_for_user(&p.user_id)
            .await
            .map(|pol| pol.options.recycle_bin_days)
            .unwrap_or(0)
    };
    let can_del = admin_has_perm(&svc, &p, PHOTO_DELETE_PERMS).await;
    let deleted = if recycle_days > 0 {
        svc.photo_ext
            .soft_trash_photos(ids, &p.user_id, can_del, recycle_days)
            .await?
    } else {
        svc.photos.delete_photos(ids, &p.user_id, can_del).await?
    };
    let sec = Arc::clone(&svc.account_security);
    let uid = p.user_id.clone();
    let del_ids = ids.to_vec();
    tokio::spawn(async move {
        sec.dispatch_event(
            &uid,
            "photo.deleted",
            json!({ "ids": del_ids, "count": deleted }),
        )
        .await;
    });
    Ok(ApiOk(
        json!({ "deleted": deleted, "trashed": recycle_days > 0 }),
    ))
}

pub async fn batch_update_visibility(
    Services(svc): Services,
    AuthUser(p): AuthUser,
    AppJson(req): AppJson<IdsReq>,
) -> Result<ApiOk<Value>, ApiError> {
    let can_write = admin_has_perm(&svc, &p, PHOTO_WRITE_PERMS).await;
    let updated = svc
        .photos
        .batch_update_visibility(req.pick_ids(), &p.user_id, can_write, &req.visibility)
        .await?;
    Ok(ApiOk(json!({ "updated": updated })))
}

pub async fn user_rehandle_start(
    Services(svc): Services,
    headers: HeaderMap,
    AuthUser(p): AuthUser,
    AppJson(req): AppJson<IdsReq>,
) -> Result<ApiAccepted<RehandleBatchStatus>, Response> {
    let can_write = admin_has_perm(&svc, &p, PHOTO_WRITE_PERMS).await;
    let batch = svc
        .rehandle
        .start_batch_with_idempotency(
            &p.user_id,
            can_write,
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
    let can_read = admin_has_perm(&svc, &p, PHOTO_READ_PERMS).await;
    let status = svc
        .rehandle
        .get_status_for_actor(&q.job_id, &p.user_id, can_read)
        .await?;
    Ok(ApiOk(status))
}

pub async fn list_user_handle_drivers(
    Services(svc): Services,
    AuthUser(p): AuthUser,
) -> Result<ApiOk<Vec<AvailableHandleDriver>>, ApiError> {
    let can_read = admin_has_perm(&svc, &p, PHOTO_READ_PERMS).await;
    Ok(ApiOk(
        svc.rehandle
            .list_available_handle_drivers(&p.user_id, can_read)
            .await?,
    ))
}

pub async fn get_user_photo(
    Services(svc): Services,
    Path(id): Path<String>,
    AuthUser(p): AuthUser,
) -> Result<ApiOk<PhotoDTO>, ApiError> {
    let can_read = admin_has_perm(&svc, &p, PHOTO_READ_PERMS).await;
    Ok(ApiOk(
        svc.photos.get_photo(&id, &p.user_id, can_read).await?,
    ))
}

pub async fn update_user_photo(
    Services(svc): Services,
    Path(id): Path<String>,
    AuthUser(p): AuthUser,
    AppJson(patch): AppJson<PhotoUpdatePatch>,
) -> Result<ApiOk<PhotoDTO>, ApiError> {
    let can_write = admin_has_perm(&svc, &p, PHOTO_WRITE_PERMS).await;
    Ok(ApiOk(
        svc.photos
            .update_photo(&id, &p.user_id, can_write, patch)
            .await?,
    ))
}

pub async fn delete_user_photo_single(
    Services(svc): Services,
    Path(id): Path<String>,
    Query(q): Query<DeletePhotoQuery>,
    AuthUser(p): AuthUser,
) -> Result<ApiOk<Value>, ApiError> {
    let recycle_days = if q.permanent {
        0
    } else {
        svc.evaluator
            .resolve_for_user(&p.user_id)
            .await
            .map(|pol| pol.options.recycle_bin_days)
            .unwrap_or(0)
    };
    let can_del = admin_has_perm(&svc, &p, PHOTO_DELETE_PERMS).await;
    let n = if recycle_days > 0 {
        svc.photo_ext
            .soft_trash_photos(std::slice::from_ref(&id), &p.user_id, can_del, recycle_days)
            .await?
    } else {
        svc.photos
            .delete_photos(std::slice::from_ref(&id), &p.user_id, can_del)
            .await?
    };
    ensure_ok(n > 0, AppError::photo_not_found)?;
    let sec = Arc::clone(&svc.account_security);
    let uid = p.user_id.clone();
    tokio::spawn(async move {
        sec.dispatch_event(&uid, "photo.deleted", json!({ "ids": [id], "count": n }))
            .await;
    });
    Ok(ApiOk(json!({ "deleted": n, "trashed": recycle_days > 0 })))
}

// ---- Recycle Bin, Extended Meta, Similar, Per-Photo Stats, Replacement & OCR Search ----

pub async fn list_user_trash(
    Services(svc): Services,
    AuthUser(p): AuthUser,
    Query(q): Query<Pagination>,
) -> Result<ApiList<Vec<TrashedPhotoDTO>>, ApiError> {
    let (pg, pp) = q.clamped();
    let (items, total) = svc.photo_ext.list_trash(&p.user_id, pg, pp).await?;
    Ok(ApiList::new(items, pg, pp, total))
}

pub async fn preview_user_trash(
    Services(svc): Services,
    Path(id): Path<String>,
    AuthUser(p): AuthUser,
) -> Result<Response, ApiError> {
    let can_read = admin_has_perm(&svc, &p, PHOTO_READ_PERMS).await;
    let (raw_mime, data) = svc
        .photo_ext
        .read_trashed_preview(&id, &p.user_id, can_read)
        .await?;
    let mut r = Response::new(Body::from(data));
    *r.status_mut() = StatusCode::OK;
    if let Some((mime, _)) = allowed_inline_image_mime(&raw_mime) {
        r.headers_mut()
            .insert(header::CONTENT_TYPE, HeaderValue::from_static(mime));
    } else {
        r.headers_mut().insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/octet-stream"),
        );
    }
    r.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-store"),
    );
    apply_media_isolation_headers(r.headers_mut(), "same-origin");
    Ok(r)
}

pub async fn restore_user_trash(
    Services(svc): Services,
    AuthUser(p): AuthUser,
    AppJson(req): AppJson<IdsReq>,
) -> Result<ApiOk<Value>, ApiError> {
    let ids = req.pick_ids();
    ensure_ok(!ids.is_empty(), || {
        AppError::validation_error("ids must not be empty")
    })?;
    let can_write = admin_has_perm(&svc, &p, PHOTO_WRITE_PERMS).await;
    let restored = svc
        .photo_ext
        .restore_photos(&p.user_id, ids, can_write)
        .await?;
    Ok(ApiOk(json!({ "restored": restored })))
}

pub async fn purge_user_trash(
    Services(svc): Services,
    AuthUser(p): AuthUser,
    AppJson(req): AppJson<IdsReq>,
) -> Result<ApiOk<Value>, ApiError> {
    let ids = req.pick_ids();
    ensure_ok(!ids.is_empty(), || {
        AppError::validation_error("ids must not be empty")
    })?;
    let can_del = admin_has_perm(&svc, &p, PHOTO_DELETE_PERMS).await;
    let purged = svc.photo_ext.purge_trash(&p.user_id, ids, can_del).await?;
    Ok(ApiOk(json!({ "purged": purged })))
}

pub async fn empty_user_trash(
    Services(svc): Services,
    AuthUser(p): AuthUser,
) -> Result<ApiOk<Value>, ApiError> {
    let purged = svc.photo_ext.empty_trash(&p.user_id).await?;
    Ok(ApiOk(json!({ "purged": purged })))
}

pub async fn get_photo_meta(
    Services(svc): Services,
    Path(id): Path<String>,
    AuthUser(p): AuthUser,
) -> Result<ApiOk<PhotoExtendedMetaDTO>, ApiError> {
    let can_read = admin_has_perm(&svc, &p, PHOTO_READ_PERMS).await;
    Ok(ApiOk(
        svc.photo_ext
            .get_photo_extended_meta(&id, &p.user_id, can_read)
            .await?,
    ))
}

pub async fn get_photo_similar(
    Services(svc): Services,
    Path(id): Path<String>,
    AuthUser(p): AuthUser,
) -> Result<ApiOk<Vec<PhotoDTO>>, ApiError> {
    let can_read = admin_has_perm(&svc, &p, PHOTO_READ_PERMS).await;
    Ok(ApiOk(
        svc.photo_ext
            .find_similar_photos(&id, &p.user_id, can_read, 12)
            .await?,
    ))
}

pub async fn get_photo_stats(
    Services(svc): Services,
    Path(id): Path<String>,
    Query(q): Query<PhotoStatsQuery>,
    AuthUser(p): AuthUser,
) -> Result<ApiOk<Vec<PhotoDailyStatDTO>>, ApiError> {
    let tz = svc.analytics.resolve_timezone().await;
    let days = q.days.unwrap_or(30).clamp(1, 90) as i32;
    let can_read = admin_has_perm(&svc, &p, PHOTO_READ_PERMS).await;
    Ok(ApiOk(
        svc.photo_ext
            .get_photo_daily_stats(&id, &p.user_id, can_read, days, &tz)
            .await?,
    ))
}

pub async fn replace_user_photo(
    State(state): State<Arc<AppState>>,
    Services(svc): Services,
    Path(id): Path<String>,
    AuthUser(p): AuthUser,
    req: Request,
) -> Result<ApiOk<ReplacePhotoResult>, ApiError> {
    let limit = svc
        .upload
        .as_ref()
        .map_or(64 << 20, |u| super::upload::upload_body_limit_for(u));
    let (mut mp, budget) = super::upload::extract_guarded_multipart(req, &state, limit).await?;
    let mut file_bytes: Option<Vec<u8>> = None;
    while let Some(mut f) = mp
        .next_field()
        .await
        .map_err(|e| super::upload::check_mp_err(&budget, "malformed multipart stream", &e))?
    {
        if f.name() == Some("file") {
            let data = super::upload::read_capped_chunk_bytes_guarded(
                &mut f,
                limit,
                &budget,
                AppError::file_too_large,
            )
            .await?;
            file_bytes = Some(data);
            break;
        }
    }
    let bytes = file_bytes.ok_or_else(|| {
        ApiError(AppError::unprocessable(
            "FILE_REQUIRED",
            "multipart field 'file' is required",
        ))
    })?;
    let can_write = admin_has_perm(&svc, &p, PHOTO_WRITE_PERMS).await;
    let res = svc
        .photo_ext
        .replace_photo(&id, &p.user_id, can_write, &bytes)
        .await?;
    Ok(ApiOk(res))
}

pub async fn ocr_search_photos(
    Services(svc): Services,
    AuthUser(p): AuthUser,
    Query(q): Query<SearchPageQuery>,
) -> Result<ApiList<Vec<PhotoDTO>>, ApiError> {
    let (pg, pp) = q.page.clamped();
    let (items, total) = svc
        .photo_ext
        .search_photos_ocr(&p.user_id, &q.q, pg, pp)
        .await?;
    Ok(ApiList::new(items, pg, pp, total))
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
    let can_write = admin_has_perm(&svc, &p, PHOTO_WRITE_PERMS).await;
    let tags = svc
        .photos
        .add_tags(&id, &p.user_id, can_write, &req.tags)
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
    let can_write = admin_has_perm(&svc, &p, PHOTO_WRITE_PERMS).await;
    let tags = svc
        .photos
        .remove_tag(&id, &p.user_id, can_write, &tag)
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
    let can_write = admin_has_perm(&svc, &p, PHOTO_WRITE_PERMS).await;
    let tags = svc.photos.remove_tag(&id, &p.user_id, can_write, t).await?;
    Ok(ApiOk(json!({ "tags": tags })))
}
