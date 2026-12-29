use std::collections::BTreeMap;
use std::path::Path as FsPath;

use axum::Json;
use axum::body::{Body, Bytes};
use axum::extract::Request;
use chrono::{DateTime, Utc};
use omi_core::model::{
    AdminExport, Album, ApiSuccessEnvelope, Coupon, Driver, Feedback, Group, Notice, Order, Page,
    PhotoDTO, PhotoExport, Plan, Report, Share, Storage, Theme, Ticket, User, UserCapacityGrant,
    Violation,
};
use omi_core::tiering;
use omi_drivers::oauth::{self, OidcDiscovery};
use omi_svc_admin::{
    AdminDriverService, AdminGroupListItem, AdminStorageListItem, AdminStorageService,
    AdminUserCreateInput, AdminUserListItem, AdminUserUpdateInput, CapacityGrantInput,
    CouponUpsertInput, DashboardOverview, DriverUpsertInput, FailedJobDTO, GroupUpsertInput,
    HotlinkConfigResponse, HotlinkRule, IpRule, MAX_THEME_ZIP_TOTAL_BYTES, NoticeUpsertInput,
    OrderListFilter, OrderRefund, PageUpsertInput, PlanUpsertInput, RefundOrderInput,
    StorageTestResult, StorageUpsertInput, SystemHealth, ThemeUpsertInput, TieringStatusResult,
    TieringWatermarkDTO,
};
use omi_svc_media::{
    AdminPhotoFilter, AdminPhotoItem, DownloadTarget, DriverTestResult, PhotoExporter,
    PhotoUpdatePatch, RehandleBatchStatus,
};
use serde::Serialize;
use serde_json::Map;

use super::album::AlbumPatchReq;
use super::billing::{ContentReq, orders_svc};
use super::photo::{IdsReq, RehandleStatusQuery};
use super::prelude::*;
use super::upload::{check_mp_err, extract_guarded_multipart, read_capped_chunk_bytes_guarded};
use super::{allowed_inline_image_mime, apply_media_isolation_headers};
use crate::router::MULTIPART_FRAMING_SLACK;

macro_rules! page_query {
    ($(pub struct $name:ident { $($field:ident),* $(,)? })*) => {
        $(
            #[derive(Debug, Default, Deserialize)]
            #[serde(default)]
            pub struct $name {
                #[serde(flatten)]
                pub page: Pagination,
                $(pub $field: String,)*
            }
        )*
    };
}

macro_rules! admin_crud {
    ($(list_page $fn:ident => $svc:ident . $m:ident -> $out:ty;)*) => {
        $(pub async fn $fn(Services(svc): Services, Query(q): Query<Pagination>) -> Result<ApiList<Vec<$out>>, ApiError> {
            let (pg, pp) = q.clamped();
            let (items, total) = svc.$svc.$m(pg, pp).await?;
            Ok(ApiList::new(items, pg, pp, total))
        })*
    };
    ($(list_search $fn:ident => $svc:ident . $m:ident -> $out:ty;)*) => {
        $(pub async fn $fn(Services(svc): Services, Query(q): Query<SearchPageQuery>) -> Result<ApiList<Vec<$out>>, ApiError> {
            let (pg, pp) = q.page.clamped();
            let (items, total) = svc.$svc.$m(q.q.trim(), pg, pp).await?;
            Ok(ApiList::new(items, pg, pp, total))
        })*
    };
    ($(get_all $fn:ident => $svc:ident . $m:ident -> $out:ty;)*) => {
        $(pub async fn $fn(Services(svc): Services) -> Result<ApiOk<$out>, ApiError> {
            Ok(ApiOk(svc.$svc.$m().await?))
        })*
    };
    ($(crud $svc:ident : $create:ident, $get:ident, $update:ident, $del:ident ($in:ty => $out:ty);)*) => {
        $(
            pub async fn $create(Services(svc): Services, AppJson(req): AppJson<$in>) -> Result<ApiCreated<$out>, ApiError> {
                Ok(ApiCreated(svc.$svc.$create(req).await?))
            }
            pub async fn $get(Services(svc): Services, Path(id): Path<String>) -> Result<ApiOk<$out>, ApiError> {
                Ok(ApiOk(svc.$svc.$get(&id).await?))
            }
            pub async fn $update(Services(svc): Services, Path(id): Path<String>, AppJson(req): AppJson<$in>) -> Result<ApiOk<$out>, ApiError> {
                Ok(ApiOk(svc.$svc.$update(&id, req).await?))
            }
            pub async fn $del(Services(svc): Services, Path(id): Path<String>) -> Result<ApiOk<Value>, ApiError> {
                svc.$svc.$del(&id).await?;
                Ok(deleted_ok())
            }
        )*
    };
    ($(crud_opt $get_svc:ident : $create:ident, $get:ident, $update:ident, $del:ident ($in:ty => $out:ty);)*) => {
        $(
            pub async fn $create(Services(svc): Services, AppJson(req): AppJson<$in>) -> Result<ApiCreated<$out>, ApiError> {
                Ok(ApiCreated($get_svc(&svc)?.$create(req).await?))
            }
            pub async fn $get(Services(svc): Services, Path(id): Path<String>) -> Result<ApiOk<$out>, ApiError> {
                Ok(ApiOk($get_svc(&svc)?.$get(&id).await?))
            }
            pub async fn $update(Services(svc): Services, Path(id): Path<String>, AppJson(req): AppJson<$in>) -> Result<ApiOk<$out>, ApiError> {
                Ok(ApiOk($get_svc(&svc)?.$update(&id, req).await?))
            }
            pub async fn $del(Services(svc): Services, Path(id): Path<String>) -> Result<ApiOk<Value>, ApiError> {
                $get_svc(&svc)?.$del(&id).await?;
                Ok(deleted_ok())
            }
        )*
    };
    ($(del_audit $fn:ident => $svc:ident . $m:ident ($act:literal, $tt:literal);)*) => {
        $(pub async fn $fn(Services(svc): Services, ClientIp(ip): ClientIp, AdminUser(p): AdminUser, Path(id): Path<String>) -> Result<ApiOk<Value>, ApiError> {
            svc.$svc.$m(&id).await?;
            record_audit(&svc, &p, &ip, $act, $tt, &id, json!({})).await;
            Ok(deleted_ok())
        })*
    };
    ($(del $fn:ident => $svc:ident . $m:ident;)*) => {
        $(pub async fn $fn(Services(svc): Services, Path(id): Path<String>) -> Result<ApiOk<Value>, ApiError> {
            svc.$svc.$m(&id).await?;
            Ok(deleted_ok())
        })*
    };
    ($(del_admin $fn:ident => $svc:ident . $m:ident;)*) => {
        $(pub async fn $fn(Services(svc): Services, Path(id): Path<String>) -> Result<ApiOk<Value>, ApiError> {
            svc.$svc.$m(&id, "", true).await?;
            Ok(deleted_ok())
        })*
    };
}

// ---- Focused Per-Domain Query Structs ----

page_query! {
    pub struct AdminUsersQuery { q, role, status, sort_by, sort_dir }
    pub struct AdminDriversQuery { category, q }
    pub struct AdminStoragesQuery { q, provider }
    pub struct AdminViolationsQuery { review_status, q }
    pub struct AdminPhotosQuery { user_id, storage_id, visibility, scan_status, q, sort_by, sort_dir }
    pub struct AdminAlbumsQuery { q, user_id, has_password, is_public }
    pub struct AdminSharesQuery { q, has_password }
    pub struct AdminReportsQuery { status, target_type, q }
    pub struct AdminOrdersQuery { user_id, status, trade_no, q }
    pub struct AdminTicketsQuery { status, q }
    pub struct AdminPhotoExportsQuery { target_user_id }
    pub struct AdminFailedJobsQuery { queue, q }
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct DashboardOverviewQuery {
    #[serde(deserialize_with = "de_opt_int")]
    pub days: Option<i32>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct QueueQuery {
    pub queue: String,
}

// ---- Request Payloads ----

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct StatusReq {
    pub status: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct AdHocStorageTestReq {
    pub id: String,
    pub provider: String,
    pub options: Option<Map<String, Value>>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct OidcDiscoverReq {
    pub discovery_url: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct DriverTestReq {
    pub target: String,
    pub to: String,
    pub email: String,
    pub phone: String,
    pub subject: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct AdminPhotoPatchReq {
    pub title: Option<String>,
    pub description: Option<String>,
    pub visibility: Option<String>,
    pub scan_status: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct CreatePhotoExportReq {
    pub target_user_id: String,
    pub storage_id: Option<String>,
    pub idempotency_key: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct CreateAdminExportReq {
    pub resource_type: String,
    pub format: String,
    pub idempotency_key: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct SettingsUpdateReq {
    pub group: String,
    pub values: Map<String, Value>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct HotlinkConfigUpdateReq {
    pub mode: String,
    pub hotlink_mode: String,
    pub allow_empty_referer: Option<bool>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct HotlinkRuleReq {
    pub list_type: Option<String>,
    pub domain: Option<String>,
    pub note: Option<String>,
    pub enabled: Option<bool>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct IpRuleReq {
    pub list_type: String,
    pub cidr: String,
    pub ip: String,
    pub note: String,
    pub enabled: Option<bool>,
    pub expires_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct UpdateRetentionReq {
    pub retention_days: i32,
}

// ---- Optional Service Accessors & Helpers ----

fn storages(svc: &AppServices) -> Result<&Arc<AdminStorageService>, ApiError> {
    require_opt(&svc.admin_storages, AppError::storage_unavailable)
}

fn drivers(svc: &AppServices) -> Result<&Arc<AdminDriverService>, ApiError> {
    require_opt(&svc.admin_drivers, AppError::not_installed)
}

fn photo_exp(svc: &AppServices) -> Result<&Arc<PhotoExporter>, ApiError> {
    require_opt(&svc.photo_exporter, AppError::storage_unavailable)
}

fn idempotent_created<T: Serialize>(data: T, replayed: bool) -> Response {
    let mut h = HeaderMap::new();
    let status = if replayed {
        h.insert(
            HDR_IDEMPOTENT_REPLAYED.clone(),
            HeaderValue::from_static("true"),
        );
        StatusCode::OK
    } else {
        StatusCode::CREATED
    };
    ok_json_with_headers(status, h, data)
}

fn parse_pos_id(raw: &str) -> Result<i64, ApiError> {
    raw.trim()
        .parse::<i64>()
        .ok()
        .filter(|&id| id > 0)
        .ok_or_else(|| ApiError(AppError::bad_request("INVALID_ID", "invalid failed job id")))
}

// ---- Users ----

pub async fn list_users(
    Services(svc): Services,
    Query(q): Query<AdminUsersQuery>,
) -> Result<ApiList<Vec<AdminUserListItem>>, ApiError> {
    let (pg, pp) = q.page.clamped();
    let (items, total) = svc
        .admin_users
        .list_users(
            &q.q,
            q.role.trim(),
            q.status.trim(),
            &q.sort_by,
            &q.sort_dir,
            pg,
            pp,
        )
        .await?;
    Ok(ApiList::new(items, pg, pp, total))
}

pub async fn create_user(
    Services(svc): Services,
    AppJson(req): AppJson<AdminUserCreateInput>,
) -> Result<ApiCreated<User>, ApiError> {
    let uid = svc.admin_users.create_user(req).await?;
    Ok(ApiCreated(svc.auth.get_user_by_id(&uid).await?))
}

pub async fn get_user(
    Services(svc): Services,
    Path(id): Path<String>,
) -> Result<ApiOk<Value>, ApiError> {
    let (u_res, pol_res) = tokio::join!(
        svc.auth.get_user_by_id(&id),
        svc.evaluator.resolve_for_user(&id),
    );
    let u = u_res?;
    let pol = pol_res.ok();
    Ok(ApiOk(json!({ "user": u, "policy": pol })))
}

pub async fn update_user(
    Services(svc): Services,
    AdminUser(p): AdminUser,
    Path(id): Path<String>,
    AppJson(req): AppJson<AdminUserUpdateInput>,
) -> Result<ApiOk<User>, ApiError> {
    let demoting_or_disabling =
        req.status == Some(0) || req.role.as_deref() == Some(omi_core::model::ROLE_USER);
    svc.governance
        .ensure_admin_target_modifiable(&p.user_id, &id, demoting_or_disabling)
        .await?;
    svc.admin_users.update_user(&id, req).await?;
    Ok(ApiOk(svc.auth.get_user_by_id(&id).await?))
}

pub async fn delete_user_photos(
    Services(svc): Services,
    AdminUser(p): AdminUser,
    Path(id): Path<String>,
) -> Result<ApiOk<Value>, ApiError> {
    svc.governance
        .ensure_admin_target_modifiable(&p.user_id, &id, false)
        .await?;
    let deleted = svc.photos.delete_all_user_photos(&id).await?;
    Ok(ApiOk(json!({ "deleted": deleted })))
}

pub async fn delete_user(
    Services(svc): Services,
    Path(id): Path<String>,
    AdminUser(p): AdminUser,
) -> Result<ApiOk<Value>, ApiError> {
    ensure_ok(p.user_id != id, || {
        AppError::unprocessable("CANNOT_DELETE_SELF", "cannot delete your own admin account")
    })?;
    svc.governance
        .ensure_admin_target_modifiable(&p.user_id, &id, true)
        .await?;
    svc.admin_users.delete_user(&id).await?;
    Ok(deleted_ok())
}

pub async fn grant_user_capacity(
    Services(svc): Services,
    AdminUser(admin): AdminUser,
    ClientIp(ip): ClientIp,
    Path(id): Path<String>,
    headers: HeaderMap,
    AppJson(req): AppJson<CapacityGrantInput>,
) -> Result<Response, ApiError> {
    let (grant, replayed): (UserCapacityGrant, bool) = svc
        .admin_users
        .grant_capacity(
            &id,
            Some(&admin.user_id),
            req.capacity_bytes,
            req.expires_at,
            idempotency_key(&headers, req.idempotency_key.as_deref()),
        )
        .await?;
    if !replayed {
        record_audit(
            &svc,
            &admin,
            &ip,
            "user.capacity_grant",
            "user",
            &id,
            json!({
                "grant_id": grant.id,
                "capacity_bytes": grant.capacity_bytes,
                "expires_at": grant.expired_at,
            }),
        )
        .await;
    }
    Ok(idempotent_created(grant, replayed))
}

// ---- Groups, Drivers, Storages, Plans, Coupons, Notices, Pages ----

admin_crud! {
    list_page list_plans => plans.list_admin_plans -> Plan;
    list_page list_notices => ops.list_admin_notices -> Notice;
    list_page list_pages => ops.list_admin_pages -> Page;
}
admin_crud! {
    list_search list_groups => admin_groups.list_groups -> AdminGroupListItem;
    list_search list_coupons => coupons.list_coupons -> Coupon;
}
admin_crud! {
    get_all get_hotlink_config => security.get_hotlink_config -> HotlinkConfigResponse;
    get_all list_ip_rules => security.list_ip_rules -> Vec<IpRule>;
    get_all get_tiering_watermarks => admin_tiering.get_watermarks -> TieringStatusResult;
}

pub async fn get_settings(
    Services(svc): Services,
    AdminUser(p): AdminUser,
) -> Result<ApiOk<BTreeMap<String, Map<String, Value>>>, ApiError> {
    let perms = svc
        .governance
        .effective_admin_permissions(&p.user_id)
        .await?;
    let all = svc.security.get_grouped_settings().await?;
    if omi_svc_admin::has_any_admin_permission(&perms, &["settings:manage"]) {
        return Ok(ApiOk(all));
    }
    ensure_ok(
        omi_svc_admin::has_any_admin_permission(&perms, &["security:manage"]),
        || {
            AppError::forbidden(
                "ADMIN_PERMISSION_DENIED",
                "missing required admin permission: settings:manage or security:manage",
            )
        },
    )?;
    let mut scoped = BTreeMap::new();
    if let Some(sec) = all.get("security") {
        scoped.insert("security".into(), sec.clone());
    }
    Ok(ApiOk(scoped))
}
admin_crud! {
    crud admin_groups: create_group, get_group, update_group, delete_group (GroupUpsertInput => Group);
    crud plans: create_plan, get_plan, update_plan, delete_plan (PlanUpsertInput => Plan);
    crud coupons: create_coupon, get_coupon, update_coupon, delete_coupon (CouponUpsertInput => Coupon);
    crud ops: create_notice, get_notice, update_notice, delete_notice (NoticeUpsertInput => Notice);
    crud ops: create_page, get_page, update_page, delete_page (PageUpsertInput => Page);
}
admin_crud! {
    crud_opt drivers: create_driver, get_driver, update_driver, delete_driver (DriverUpsertInput => Driver);
    crud_opt storages: create_storage, get_storage, update_storage, delete_storage (StorageUpsertInput => Storage);
}
admin_crud! {
    del delete_report => reports.delete;
    del delete_feedback => ops.delete_feedback;
}
admin_crud! {
    del_admin delete_album => albums.delete_album;
    del_admin delete_share => shares.delete_share;
}
admin_crud! {
    del_audit delete_theme => themes.delete_theme ("theme.delete", "theme");
    del_audit delete_hotlink_rule => security.delete_hotlink_rule ("security.hotlink_rule_delete", "hotlink_rule");
    del_audit delete_ip_rule => security.delete_ip_rule ("security.ip_rule_delete", "ip_rule");
}

pub async fn list_drivers(
    Services(svc): Services,
    Query(q): Query<AdminDriversQuery>,
) -> Result<ApiList<Vec<Driver>>, ApiError> {
    let (pg, pp) = q.page.clamped();
    let (items, total) = drivers(&svc)?
        .list_drivers(&q.category, &q.q, pg, pp)
        .await?;
    Ok(ApiList::new(items, pg, pp, total))
}

pub async fn oauth_discover(
    Services(_svc): Services,
    AppJson(req): AppJson<OidcDiscoverReq>,
) -> Result<ApiOk<OidcDiscovery>, ApiError> {
    let res = oauth::discover_oidc(&req.discovery_url)
        .await
        .map_err(|e| {
            ApiError(AppError::unprocessable(
                "OIDC_DISCOVERY_FAILED",
                e.to_string(),
            ))
        })?;
    Ok(ApiOk(res))
}

pub async fn test_driver(
    Services(svc): Services,
    Path(id): Path<String>,
    body: Bytes,
) -> Result<ApiOk<DriverTestResult>, ApiError> {
    let r: DriverTestReq = parse_optional_json(&body);
    let recipient = first_non_empty(&[&r.target, &r.to, &r.email, &r.phone]);
    let subject = (!r.subject.trim().is_empty()).then_some(r.subject.as_str());
    Ok(ApiOk(
        drivers(&svc)?.test_driver(&id, &recipient, subject).await?,
    ))
}

// ---- Storages ----

pub async fn list_storages(
    Services(svc): Services,
    Query(q): Query<AdminStoragesQuery>,
) -> Result<ApiList<Vec<AdminStorageListItem>>, ApiError> {
    let (pg, pp) = q.page.clamped();
    let (items, total) = storages(&svc)?
        .list_storages(&q.q, &q.provider, pg, pp)
        .await?;
    Ok(ApiList::new(items, pg, pp, total))
}

pub async fn test_storage_by_id(
    Services(svc): Services,
    Path(id): Path<String>,
) -> Result<ApiOk<StorageTestResult>, ApiError> {
    Ok(ApiOk(storages(&svc)?.test_connection(&id).await?))
}

pub async fn test_storage_ad_hoc(
    Services(svc): Services,
    AppJson(req): AppJson<AdHocStorageTestReq>,
) -> Result<ApiOk<StorageTestResult>, ApiError> {
    let id = (!req.id.trim().is_empty()).then_some(req.id.as_str());
    Ok(ApiOk(
        storages(&svc)?
            .test_ad_hoc_connection(id, &req.provider, &req.options.unwrap_or_default())
            .await?,
    ))
}

// ---- Moderation, Photos, Albums, Shares, Reports ----

pub async fn list_violations(
    Services(svc): Services,
    Query(q): Query<AdminViolationsQuery>,
) -> Result<ApiList<Vec<Violation>>, ApiError> {
    let (pg, pp) = q.page.clamped();
    let (items, total) = svc
        .moderation
        .list_violations(pg, pp, &q.review_status, &q.q)
        .await?;
    Ok(ApiList::new(items, pg, pp, total))
}

pub async fn confirm_violation(
    Services(svc): Services,
    Path(id): Path<String>,
) -> Result<ApiOk<Value>, ApiError> {
    svc.moderation.confirm_violation(&id).await?;
    Ok(ApiOk(json!({ "review_status": "confirmed" })))
}

pub async fn restore_violation(
    Services(svc): Services,
    Path(id): Path<String>,
) -> Result<ApiOk<Value>, ApiError> {
    svc.moderation.restore_violation(&id, false).await?;
    Ok(ApiOk(json!({ "review_status": "restored" })))
}

pub async fn delete_violation(
    Services(svc): Services,
    Path(id): Path<String>,
) -> Result<ApiOk<Value>, ApiError> {
    svc.moderation.restore_violation(&id, true).await?;
    Ok(ApiOk(json!({ "deleted": true, "restored": true })))
}

pub async fn preview_violation(
    Services(svc): Services,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    match svc.moderation.read_violation_preview(&id).await {
        Ok((data, ct)) => {
            let len = data.len() as u64;
            let mut r = Response::new(Body::from(data));
            let h = r.headers_mut();
            let safe_ct =
                allowed_inline_image_mime(&ct).map_or("application/octet-stream", |(m, _)| m);
            h.insert(header::CONTENT_TYPE, HeaderValue::from_static(safe_ct));
            h.insert(
                header::CONTENT_DISPOSITION,
                HeaderValue::from_static("attachment; filename=\"preview\""),
            );
            h.insert(header::CONTENT_LENGTH, HeaderValue::from(len));
            h.insert(
                header::CACHE_CONTROL,
                HeaderValue::from_static("private, no-store"),
            );
            apply_media_isolation_headers(h, "same-origin");
            Ok(r)
        }
        Err(e) if e.status == 404 => Ok(StatusCode::NOT_FOUND.into_response()),
        Err(_) => Err(ApiError(AppError::bad_gateway(
            "PREVIEW_READ_FAILED",
            "failed to read quarantined image",
        ))),
    }
}

pub async fn list_photos(
    Services(svc): Services,
    Query(q): Query<AdminPhotosQuery>,
) -> Result<ApiList<Vec<AdminPhotoItem>>, ApiError> {
    let (page, per_page) = q.page.clamped();
    let (items, total) = svc
        .photos
        .admin_list_photos(AdminPhotoFilter {
            page,
            per_page,
            user_id: q.user_id,
            storage_id: q.storage_id,
            visibility: q.visibility,
            scan_status: q.scan_status,
            query: q.q,
            sort_by: q.sort_by,
            sort_dir: q.sort_dir,
        })
        .await?;
    Ok(ApiList::new(items, page, per_page, total))
}

pub async fn delete_photos_batch(
    Services(svc): Services,
    AppJson(req): AppJson<IdsReq>,
) -> Result<ApiOk<Value>, ApiError> {
    let ids = req.pick_ids();
    ensure_ok(!ids.is_empty(), || {
        AppError::validation_error("ids must not be empty")
    })?;
    let deleted = svc.photos.delete_photos(ids, "", true).await?;
    Ok(ApiOk(json!({ "deleted": deleted })))
}

pub async fn admin_rehandle_start(
    Services(svc): Services,
    AdminUser(p): AdminUser,
    headers: HeaderMap,
    AppJson(req): AppJson<IdsReq>,
) -> Result<ApiAccepted<RehandleBatchStatus>, ApiError> {
    let batch = svc
        .rehandle
        .start_batch_with_idempotency(
            &p.user_id,
            true,
            req.pick_photo_ids(),
            &req.driver_id,
            idempotency_key(&headers, None),
        )
        .await?;
    Ok(ApiAccepted(batch))
}

pub async fn admin_rehandle_status(
    Services(svc): Services,
    Query(q): Query<RehandleStatusQuery>,
) -> Result<ApiOk<RehandleBatchStatus>, ApiError> {
    Ok(ApiOk(svc.rehandle.get_status(&q.job_id).await?))
}

pub async fn update_photo(
    Services(svc): Services,
    Path(id): Path<String>,
    AppJson(req): AppJson<AdminPhotoPatchReq>,
) -> Result<ApiOk<PhotoDTO>, ApiError> {
    if let Some(ref st) = req.scan_status {
        svc.photos.admin_update_scan_status(&id, st).await?;
    }
    let photo = svc
        .photos
        .update_photo(
            &id,
            "",
            true,
            PhotoUpdatePatch {
                title: req.title,
                description: req.description,
                visibility: req.visibility,
                tags: None,
            },
        )
        .await?;
    Ok(ApiOk(photo))
}

pub async fn delete_photo_single(
    Services(svc): Services,
    Path(id): Path<String>,
) -> Result<ApiOk<Value>, ApiError> {
    let n = svc.photos.delete_photos(&[id], "", true).await?;
    ensure_ok(n > 0, AppError::photo_not_found)?;
    Ok(ApiOk(json!({ "deleted": n })))
}

pub async fn list_albums(
    Services(svc): Services,
    Query(q): Query<AdminAlbumsQuery>,
) -> Result<ApiList<Vec<Album>>, ApiError> {
    let (pg, pp) = q.page.clamped();
    let (items, total) = svc
        .albums
        .admin_list_albums(&q.q, &q.user_id, &q.has_password, &q.is_public, pg, pp)
        .await?;
    Ok(ApiList::new(items, pg, pp, total))
}

pub async fn update_album(
    Services(svc): Services,
    Path(id): Path<String>,
    AppJson(req): AppJson<AlbumPatchReq>,
) -> Result<ApiOk<Album>, ApiError> {
    if req.clear_password {
        svc.albums.clear_password(&id, "", true).await?;
    } else if let Some(ref pw) = req.password
        && !pw.trim().is_empty()
    {
        svc.albums.set_password(&id, "", true, pw).await?;
    }
    let album = svc
        .albums
        .update_album(
            &id,
            "",
            true,
            req.name.as_deref(),
            req.intro.as_deref(),
            req.is_public,
            req.cover_photo_id.as_deref(),
        )
        .await?;
    Ok(ApiOk(album))
}

pub async fn list_shares(
    Services(svc): Services,
    Query(q): Query<AdminSharesQuery>,
) -> Result<ApiList<Vec<Share>>, ApiError> {
    let (pg, pp) = q.page.clamped();
    let (items, total) = svc
        .shares
        .admin_list_shares(&q.q, &q.has_password, pg, pp)
        .await?;
    Ok(ApiList::new(items, pg, pp, total))
}

pub async fn list_reports(
    Services(svc): Services,
    Query(q): Query<AdminReportsQuery>,
) -> Result<ApiList<Vec<Report>>, ApiError> {
    let (pg, pp) = q.page.clamped();
    let (items, total) = svc
        .reports
        .list_admin_reports(pg, pp, &q.status, &q.target_type, &q.q)
        .await?;
    Ok(ApiList::new(items, pg, pp, total))
}

pub async fn update_report(
    Services(svc): Services,
    Path(id): Path<String>,
    AppJson(req): AppJson<StatusReq>,
) -> Result<ApiOk<Value>, ApiError> {
    svc.reports.update_status(&id, &req.status).await?;
    Ok(ApiOk(json!({ "status": req.status })))
}

// ---- Orders, Tickets, Feedbacks & Exports ----

pub async fn list_orders(
    Services(svc): Services,
    Query(q): Query<AdminOrdersQuery>,
) -> Result<ApiList<Vec<Order>>, ApiError> {
    let (pg, pp) = q.page.clamped();
    let filter = OrderListFilter {
        user_id: q.user_id.trim().into(),
        status: q.status.trim().into(),
        trade_no: q.trade_no.trim().into(),
        query: q.q.trim().into(),
    };
    let (items, total) = orders_svc(&svc)?.list_admin_orders(&filter, pg, pp).await?;
    Ok(ApiList::new(items, pg, pp, total))
}

pub async fn get_order(
    Services(svc): Services,
    Path(id): Path<String>,
) -> Result<ApiOk<Order>, ApiError> {
    Ok(ApiOk(orders_svc(&svc)?.get_order(&id, "", true).await?))
}

pub async fn update_order(
    Services(svc): Services,
    Path(id): Path<String>,
    AppJson(req): AppJson<StatusReq>,
) -> Result<ApiOk<Order>, ApiError> {
    Ok(ApiOk(
        orders_svc(&svc)?
            .admin_update_order(&id, &req.status)
            .await?,
    ))
}

pub async fn refund_order(
    Services(svc): Services,
    AdminUser(admin): AdminUser,
    ClientIp(ip): ClientIp,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, ApiError> {
    let req: RefundOrderInput = if body.iter().all(u8::is_ascii_whitespace) {
        RefundOrderInput::default()
    } else {
        serde_json::from_slice(&body).map_err(|_| {
            ApiError(AppError::bad_request(
                "INVALID_JSON",
                "invalid request payload",
            ))
        })?
    };
    let (refund, replayed) = orders_svc(&svc)?
        .refund_order(
            &id,
            Some(&admin.user_id),
            req,
            idempotency_key(&headers, None),
        )
        .await?;
    if !replayed {
        record_audit(
            &svc,
            &admin,
            &ip,
            "order.refund",
            "order",
            &id,
            json!({
                "refund_id": refund.id,
                "refund_no": refund.refund_no,
                "order_id": refund.order_id,
                "amount_cents": refund.amount_cents,
                "currency": refund.currency,
                "status": refund.status,
                "reason": refund.reason,
            }),
        )
        .await;
    }
    Ok(idempotent_created(refund, replayed))
}

pub async fn list_order_refunds(
    Services(svc): Services,
    Path(id): Path<String>,
) -> Result<ApiOk<Vec<OrderRefund>>, ApiError> {
    Ok(ApiOk(orders_svc(&svc)?.list_order_refunds(&id).await?))
}

pub async fn list_tickets(
    Services(svc): Services,
    Query(q): Query<AdminTicketsQuery>,
) -> Result<ApiList<Vec<Ticket>>, ApiError> {
    let (pg, pp) = q.page.clamped();
    let (items, total) = svc
        .tickets
        .list_admin_tickets(q.status.trim(), q.q.trim(), pg, pp)
        .await?;
    Ok(ApiList::new(items, pg, pp, total))
}

pub async fn get_ticket(
    Services(svc): Services,
    Path(id): Path<String>,
) -> Result<ApiOk<Ticket>, ApiError> {
    Ok(ApiOk(svc.tickets.get_ticket(&id, "", true).await?))
}

pub async fn reply_ticket(
    Services(svc): Services,
    Path(id): Path<String>,
    AdminUser(p): AdminUser,
    AppJson(req): AppJson<ContentReq>,
) -> Result<ApiOk<Ticket>, ApiError> {
    Ok(ApiOk(
        svc.tickets
            .reply_ticket(&id, &p.user_id, true, &req.content)
            .await?,
    ))
}

pub async fn close_ticket(
    Services(svc): Services,
    Path(id): Path<String>,
    AdminUser(p): AdminUser,
) -> Result<ApiOk<Ticket>, ApiError> {
    Ok(ApiOk(
        svc.tickets.close_ticket(&id, &p.user_id, true).await?,
    ))
}

pub async fn list_feedbacks(
    Services(svc): Services,
    Query(q): Query<StatusPageQuery>,
) -> Result<ApiList<Vec<Feedback>>, ApiError> {
    let (pg, pp) = q.page.clamped();
    let (items, total) = svc
        .ops
        .list_admin_feedbacks(q.status.trim(), pg, pp)
        .await?;
    Ok(ApiList::new(items, pg, pp, total))
}

pub async fn update_feedback(
    Services(svc): Services,
    Path(id): Path<String>,
    AppJson(req): AppJson<StatusReq>,
) -> Result<ApiOk<Feedback>, ApiError> {
    Ok(ApiOk(
        svc.ops.update_feedback_status(&id, &req.status).await?,
    ))
}

pub async fn list_photo_exports(
    Services(svc): Services,
    Query(q): Query<AdminPhotoExportsQuery>,
) -> Result<ApiList<Vec<PhotoExport>>, ApiError> {
    let (pg, pp) = q.page.clamped();
    let (items, total) = photo_exp(&svc)?
        .list_exports(q.target_user_id.trim(), pg, pp)
        .await?;
    Ok(ApiList::new(items, pg, pp, total))
}

pub async fn get_photo_export(
    Services(svc): Services,
    Path(id): Path<String>,
) -> Result<ApiOk<PhotoExport>, ApiError> {
    Ok(ApiOk(photo_exp(&svc)?.get_export(&id).await?))
}

pub async fn delete_photo_export(
    Services(svc): Services,
    Path(id): Path<String>,
) -> Result<ApiOk<Value>, ApiError> {
    photo_exp(&svc)?.delete_export(&id).await?;
    Ok(deleted_ok())
}

pub async fn retry_photo_export(
    Services(svc): Services,
    Path(id): Path<String>,
) -> Result<ApiOk<PhotoExport>, ApiError> {
    Ok(ApiOk(photo_exp(&svc)?.retry_export(&id).await?))
}

pub async fn create_photo_export(
    Services(svc): Services,
    headers: HeaderMap,
    AdminUser(p): AdminUser,
    AppJson(req): AppJson<CreatePhotoExportReq>,
) -> Result<ApiCreated<PhotoExport>, ApiError> {
    let exp = photo_exp(&svc)?
        .create_export_with_idempotency(
            &p.user_id,
            &req.target_user_id,
            req.storage_id.as_deref(),
            idempotency_key(&headers, req.idempotency_key.as_deref()),
        )
        .await?;
    Ok(ApiCreated(exp))
}

pub async fn download_photo_export(
    Services(svc): Services,
    Path(id): Path<String>,
    AdminUser(p): AdminUser,
) -> Result<Response, ApiError> {
    match photo_exp(&svc)?.open_download(&id, &p.user_id).await? {
        DownloadTarget::Redirect { url, .. } => Ok(redirect_302(&url, None)),
        DownloadTarget::LocalFile { path, filename, .. } => {
            serve_attachment_file("application/zip", &filename, &path).await
        }
        DownloadTarget::Stream {
            stream,
            filename,
            size_bytes,
        } => Ok(serve_attachment_stream(
            "application/zip",
            &filename,
            stream,
            size_bytes,
        )),
    }
}

pub async fn list_admin_exports(
    Services(svc): Services,
    AdminUser(p): AdminUser,
    Query(q): Query<Pagination>,
) -> Result<ApiList<Vec<AdminExport>>, ApiError> {
    let (pg, pp) = q.clamped();
    let (items, total) = svc.admin_exporter.list_exports(&p.user_id, pg, pp).await?;
    Ok(ApiList::new(items, pg, pp, total))
}

pub async fn create_admin_export(
    Services(svc): Services,
    headers: HeaderMap,
    AdminUser(p): AdminUser,
    AppJson(req): AppJson<CreateAdminExportReq>,
) -> Result<ApiCreated<AdminExport>, ApiError> {
    if let Some(required) = omi_svc_admin::required_perms_for_export_resource(&req.resource_type) {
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
                        "missing required admin permission to export {}: {}",
                        req.resource_type.trim(),
                        required.join(" or ")
                    ),
                )
            },
        )?;
    }
    let exp = svc
        .admin_exporter
        .create_export_with_idempotency(
            &p.user_id,
            &req.resource_type,
            &first_non_empty(&[&req.format, "csv"]),
            idempotency_key(&headers, req.idempotency_key.as_deref()),
        )
        .await?;
    Ok(ApiCreated(exp))
}

pub async fn download_admin_export(
    Services(svc): Services,
    Path(id): Path<String>,
    AdminUser(p): AdminUser,
) -> Result<Response, ApiError> {
    let exp = svc
        .admin_exporter
        .get_export_for_download(&id, &p.user_id)
        .await?;
    if let Some(required) = omi_svc_admin::required_perms_for_export_resource(&exp.resource_type) {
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
                        "missing required admin permission to download {} export: {}",
                        exp.resource_type,
                        required.join(" or ")
                    ),
                )
            },
        )?;
    }
    let ct = if exp.format == "xlsx" {
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"
    } else {
        "text/csv; charset=utf-8"
    };
    let path = FsPath::new(&exp.file_path);
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("export.csv");
    serve_attachment_file(ct, name, path).await
}

// ---- Dashboard, Health, Themes, Settings, Security, Tiering, Queues ----

pub async fn dashboard_overview(
    Services(svc): Services,
    Query(q): Query<DashboardOverviewQuery>,
) -> Result<ApiOk<DashboardOverview>, ApiError> {
    Ok(ApiOk(
        svc.analytics
            .get_dashboard_overview(q.days.unwrap_or(7))
            .await?,
    ))
}

pub async fn system_health(
    State(st): State<Arc<AppState>>,
    Services(svc): Services,
) -> Result<ApiOk<SystemHealth>, ApiError> {
    let mp = st.media_processor();
    let mode = if mp.is_some() {
        "in-process"
    } else {
        "unconfigured"
    };
    Ok(ApiOk(
        svc.health
            .get_system_health(st.started_at(), st.version(), mode, mp.as_deref())
            .await?,
    ))
}

#[derive(Serialize)]
struct ThemeListMeta {
    total: usize,
    allow_import: bool,
}

#[derive(Serialize)]
struct ThemeListEnvelope {
    #[serde(flatten)]
    base: ApiSuccessEnvelope<Vec<Theme>>,
    meta: ThemeListMeta,
}

pub async fn list_themes(
    State(st): State<Arc<AppState>>,
    Services(svc): Services,
) -> Result<Response, ApiError> {
    let items = svc.themes.list_themes().await?;
    let total = items.len();
    Ok((
        StatusCode::OK,
        Json(ThemeListEnvelope {
            base: ApiSuccessEnvelope::ok(items),
            meta: ThemeListMeta {
                total,
                allow_import: st.allow_theme_import(),
            },
        }),
    )
        .into_response())
}

pub async fn create_theme(
    Services(svc): Services,
    ClientIp(ip): ClientIp,
    AdminUser(p): AdminUser,
    AppJson(req): AppJson<ThemeUpsertInput>,
) -> Result<ApiCreated<Theme>, ApiError> {
    let t = svc.themes.create_theme(req).await?;
    record_audit(
        &svc,
        &p,
        &ip,
        "theme.create",
        "theme",
        &t.id,
        json!({ "name": t.name }),
    )
    .await;
    Ok(ApiCreated(t))
}

pub async fn update_theme(
    Services(svc): Services,
    ClientIp(ip): ClientIp,
    AdminUser(p): AdminUser,
    Path(id): Path<String>,
    AppJson(req): AppJson<ThemeUpsertInput>,
) -> Result<ApiOk<Theme>, ApiError> {
    let t = svc.themes.update_theme(&id, req).await?;
    record_audit(
        &svc,
        &p,
        &ip,
        "theme.update",
        "theme",
        &t.id,
        json!({ "name": t.name }),
    )
    .await;
    Ok(ApiOk(t))
}

pub async fn activate_theme(
    Services(svc): Services,
    ClientIp(ip): ClientIp,
    AdminUser(p): AdminUser,
    Path(id): Path<String>,
) -> Result<ApiOk<Theme>, ApiError> {
    let t = svc.themes.activate_theme(&id).await?;
    record_audit(&svc, &p, &ip, "theme.activate", "theme", &id, json!({})).await;
    Ok(ApiOk(t))
}

pub async fn import_theme(
    State(state): State<Arc<AppState>>,
    Services(svc): Services,
    ClientIp(ip): ClientIp,
    AdminUser(p): AdminUser,
    req: Request,
) -> Result<ApiCreated<Theme>, ApiError> {
    ensure_ok(state.allow_theme_import(), || {
        AppError::theme_import_disabled(
            "theme ZIP import is disabled by server policy (OMI_ALLOW_THEME_IMPORT=false)",
        )
    })?;
    let max_b = MAX_THEME_ZIP_TOTAL_BYTES as usize;
    let (mut mp, budget) =
        extract_guarded_multipart(req, &state, max_b.saturating_add(MULTIPART_FRAMING_SLACK))
            .await?;
    let mut zip = None;
    let mut non_file = 0usize;
    while let Some(mut f) = mp.next_field().await.map_err(|e| {
        ApiError(check_mp_err(
            &budget,
            "failed to parse multipart theme upload",
            &e,
        ))
    })? {
        if f.name() == Some("file") {
            zip = Some(
                read_capped_chunk_bytes_guarded(&mut f, max_b, &budget, AppError::file_too_large)
                    .await?,
            );
            break;
        }
        non_file += 1;
        ensure_ok(non_file <= 16, || {
            AppError::bad_request(
                "INVALID_MULTIPART",
                "too many multipart fields in theme upload",
            )
        })?;
        let _ = read_capped_chunk_bytes_guarded(&mut f, 8192, &budget, AppError::file_too_large)
            .await?;
    }
    let buf = zip.ok_or_else(|| {
        ApiError(AppError::bad_request(
            "MISSING_FILE",
            "multipart form field 'file' (.zip) is required",
        ))
    })?;
    let theme = svc.themes.import_theme_zip_bytes(true, buf).await?;
    record_audit(
        &svc,
        &p,
        &ip,
        "theme.import",
        "theme",
        &theme.id,
        json!({ "version": theme.version }),
    )
    .await;
    Ok(ApiCreated(theme))
}

pub async fn update_settings(
    Services(svc): Services,
    ClientIp(ip): ClientIp,
    AdminUser(p): AdminUser,
    AppJson(req): AppJson<SettingsUpdateReq>,
) -> Result<ApiOk<Value>, ApiError> {
    let grp_lower = req.group.trim().to_ascii_lowercase();
    let required: &[&str] = match grp_lower.as_str() {
        "appearance" => &["settings:manage", "appearance:manage"],
        "security" => &["settings:manage", "security:manage"],
        _ => &["settings:manage"],
    };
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
    let (group, keys) = svc.security.update_group(&req.group, &req.values).await?;
    record_audit(
        &svc,
        &p,
        &ip,
        "settings.update",
        "settings",
        &group,
        json!({ "group": group, "keys": keys }),
    )
    .await;
    Ok(ApiOk(json!({ "group": group, "updated_keys": keys })))
}

pub async fn update_hotlink_config(
    Services(svc): Services,
    ClientIp(ip): ClientIp,
    AdminUser(p): AdminUser,
    AppJson(req): AppJson<HotlinkConfigUpdateReq>,
) -> Result<ApiOk<HotlinkConfigResponse>, ApiError> {
    let c = svc
        .security
        .update_hotlink_config(
            &first_non_empty(&[&req.mode, &req.hotlink_mode]),
            req.allow_empty_referer,
        )
        .await?;
    record_audit(
        &svc,
        &p,
        &ip,
        "security.hotlink_config",
        "settings",
        "security",
        json!({ "mode": c.mode, "allow_empty_referer": c.allow_empty_referer }),
    )
    .await;
    Ok(ApiOk(c))
}

pub async fn add_hotlink_rule(
    Services(svc): Services,
    ClientIp(ip): ClientIp,
    AdminUser(p): AdminUser,
    AppJson(req): AppJson<HotlinkRuleReq>,
) -> Result<ApiCreated<HotlinkRule>, ApiError> {
    let lt = req.list_type.as_deref().unwrap_or("");
    let r = svc
        .security
        .add_hotlink_rule(
            lt,
            req.domain.as_deref().unwrap_or(""),
            req.note.as_deref().unwrap_or(""),
            req.enabled,
        )
        .await?;
    record_audit(
        &svc,
        &p,
        &ip,
        "security.hotlink_rule_create",
        "hotlink_rule",
        &r.id,
        json!({ "list_type": lt, "domain": r.domain }),
    )
    .await;
    Ok(ApiCreated(r))
}

pub async fn update_hotlink_rule(
    Services(svc): Services,
    ClientIp(ip): ClientIp,
    AdminUser(p): AdminUser,
    Path(id): Path<String>,
    AppJson(req): AppJson<HotlinkRuleReq>,
) -> Result<ApiOk<HotlinkRule>, ApiError> {
    let r = svc
        .security
        .update_hotlink_rule(
            &id,
            req.list_type.as_deref(),
            req.domain.as_deref(),
            req.note.as_deref(),
            req.enabled,
        )
        .await?;
    record_audit(
        &svc,
        &p,
        &ip,
        "security.hotlink_rule_update",
        "hotlink_rule",
        &r.id,
        json!({ "domain": r.domain, "enabled": r.enabled }),
    )
    .await;
    Ok(ApiOk(r))
}

pub async fn add_ip_rule(
    Services(svc): Services,
    ClientIp(ip): ClientIp,
    AdminUser(p): AdminUser,
    AppJson(req): AppJson<IpRuleReq>,
) -> Result<ApiCreated<IpRule>, ApiError> {
    let r = svc
        .security
        .add_ip_rule(
            &req.list_type,
            &first_non_empty(&[&req.cidr, &req.ip]),
            &req.note,
            req.enabled,
            req.expires_at,
        )
        .await?;
    record_audit(
        &svc,
        &p,
        &ip,
        "security.ip_rule_create",
        "ip_rule",
        &r.id,
        json!({ "list_type": r.list_type, "cidr": r.cidr_or_ip }),
    )
    .await;
    Ok(ApiCreated(r))
}

pub async fn update_tiering_watermark(
    Services(svc): Services,
    ClientIp(ip): ClientIp,
    AdminUser(p): AdminUser,
    Path(tbl): Path<String>,
    AppJson(req): AppJson<UpdateRetentionReq>,
) -> Result<ApiOk<TieringWatermarkDTO>, ApiError> {
    ensure_ok(tiering::lookup_table(&tbl).is_some(), || {
        AppError::not_found("TIERING_TABLE_NOT_FOUND", "unknown tiered table")
    })?;
    ensure_ok((1..=3650).contains(&req.retention_days), || {
        AppError::validation_error("retention_days must be between 1 and 3650")
    })?;
    let wm = svc
        .admin_tiering
        .update_retention(&tbl, req.retention_days)
        .await?;
    record_audit(
        &svc,
        &p,
        &ip,
        "tiering.update_retention",
        "tiering_watermark",
        &tbl,
        json!({ "retention_days": req.retention_days }),
    )
    .await;
    Ok(ApiOk(wm))
}

pub async fn run_tiering(
    Services(svc): Services,
    ClientIp(ip): ClientIp,
    AdminUser(p): AdminUser,
) -> Result<ApiOk<Value>, ApiError> {
    let reps = svc.admin_tiering.run_all().await?;
    let (mut rows, mut bytes, mut parts) = (0i64, 0i64, 0usize);
    let tables: Vec<Value> = reps
        .iter()
        .map(|r| {
            rows += r.rows_archived;
            bytes += r.bytes_written;
            parts += r.partitions_archived.len();
            json!({
                "table_name": r.table_name,
                "archived_partitions": r.partitions_archived.len(),
                "archived_rows": r.rows_archived,
                "bytes_written": r.bytes_written,
                "status": "ok",
            })
        })
        .collect();
    record_audit(
        &svc,
        &p,
        &ip,
        "tiering.run",
        "tiering",
        "all",
        json!({
            "partitions_archived": parts,
            "rows_archived": rows,
            "bytes_written": bytes,
        }),
    )
    .await;
    Ok(ApiOk(json!({
        "archived_partitions": parts,
        "archived_rows": rows,
        "partitions_archived": parts,
        "rows_archived": rows,
        "bytes_written": bytes,
        "tables": tables,
        "reports": reps,
    })))
}

pub async fn get_queue_stats(Services(svc): Services) -> Result<ApiOk<Value>, ApiError> {
    let qs = svc.health.query_queue_stats().await?;
    let (pending, reserved, failed) = qs.iter().fold((0, 0, 0), |(p, r, f), q| {
        (p + q.pending, r + q.reserved, f + q.failed)
    });
    Ok(ApiOk(json!({
        "queues": qs,
        "total_pending": pending,
        "total_reserved": reserved,
        "total_failed": failed,
    })))
}

pub async fn list_failed_jobs(
    Services(svc): Services,
    Query(q): Query<AdminFailedJobsQuery>,
) -> Result<ApiList<Vec<FailedJobDTO>>, ApiError> {
    let (pg, pp) = q.page.clamped();
    let (items, total) = svc
        .admin_queues
        .list_failed_jobs(&q.queue, &q.q, pg, pp)
        .await?;
    Ok(ApiList::new(items, pg, pp, total))
}

pub async fn retry_all_failed_jobs(
    Services(svc): Services,
    ClientIp(ip): ClientIp,
    AdminUser(p): AdminUser,
    Query(q): Query<QueueQuery>,
    body: Bytes,
) -> Result<ApiOk<Value>, ApiError> {
    let payload: QueueQuery = parse_optional_json(&body);
    let qf = first_non_empty(&[&q.queue, &payload.queue]);
    let n = svc.admin_queues.retry_all_failed_jobs(&qf).await?;
    record_audit(
        &svc,
        &p,
        &ip,
        "queues.retry_all_failed",
        "failed_job",
        &qf,
        json!({ "retried": n }),
    )
    .await;
    Ok(ApiOk(json!({ "retried": n })))
}

pub async fn retry_failed_job(
    Services(svc): Services,
    ClientIp(ip): ClientIp,
    AdminUser(p): AdminUser,
    Path(raw): Path<String>,
) -> Result<ApiOk<Value>, ApiError> {
    let id = parse_pos_id(&raw)?;
    let (nid, qn) = svc.admin_queues.retry_failed_job(id).await?;
    record_audit(
        &svc,
        &p,
        &ip,
        "queues.retry_failed",
        "failed_job",
        &id.to_string(),
        json!({ "queue": qn, "new_job_id": nid }),
    )
    .await;
    Ok(ApiOk(
        json!({ "retried": true, "new_job_id": nid, "queue": qn }),
    ))
}

pub async fn clear_failed_jobs(
    Services(svc): Services,
    ClientIp(ip): ClientIp,
    AdminUser(p): AdminUser,
    Query(q): Query<QueueQuery>,
) -> Result<ApiOk<Value>, ApiError> {
    let qf = q.queue.trim().to_string();
    let n = svc.admin_queues.clear_failed_jobs(&qf).await?;
    record_audit(
        &svc,
        &p,
        &ip,
        "queues.clear_failed",
        "failed_job",
        &qf,
        json!({ "cleared": n }),
    )
    .await;
    Ok(ApiOk(json!({ "cleared": n })))
}

pub async fn delete_failed_job(
    Services(svc): Services,
    ClientIp(ip): ClientIp,
    AdminUser(p): AdminUser,
    Path(raw): Path<String>,
) -> Result<ApiOk<Value>, ApiError> {
    let id = parse_pos_id(&raw)?;
    svc.admin_queues.delete_failed_job(id).await?;
    record_audit(
        &svc,
        &p,
        &ip,
        "queues.delete_failed",
        "failed_job",
        &raw,
        json!({}),
    )
    .await;
    Ok(deleted_ok())
}
