pub(crate) use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Display;
use std::hash::{Hash, Hasher};
pub(crate) use std::path::{Path, PathBuf};
pub(crate) use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
pub(crate) use std::sync::{Arc, LazyLock, Mutex, RwLock};
pub(crate) use std::time::{Duration as StdDuration, Instant};

use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64_STD};
pub(crate) use bytes::Bytes;
pub(crate) use chrono::{DateTime, Duration, Utc};
use md5::{Digest as _, Md5};
pub(crate) use moka::sync::Cache;
pub use omi_core::db::{
    dedup_clean_ids, is_unique_violation as is_pg_unique, nil_if_empty, normalize_optional_uuid,
    parse_optional_uuid, parse_uuid, parse_uuids, pg_constraint_name, str_or, truncate_utf8,
    try_with_advisory_lock, try_with_advisory_lock_key, with_advisory_lock, with_advisory_lock_key,
    with_advisory_lock_keys,
};
pub(crate) use omi_core::{
    config::SettingsStore,
    crypto::{self, Cipher, URLSigner},
    db::{
        DbExt, DbResult as Res, PgClient, PgPool, PgTx as Tx, SqlArgs, SqlParams, lock_m,
        normalize_optional_uuid as opt_u, paged_query_ok, parse_uuid as req_u,
        parse_uuids as req_us, read_rw, write_rw,
    },
    from_row, impl_opaque_debug,
    model::{
        Album, AppError, DETAIL_TIER_HOT, FileBlob, PhotoDTO, PhotoLinks, PublicUserSummary,
        Storage, USER_STATUS_ACTIVE, VISIBILITY_PRIVATE, VISIBILITY_PUBLIC,
    },
    policy::{self, NamingContext},
    tiering::{self, PhotoDetailPatch, Rehydrator},
    worker::{EnqueueOptions, QUEUE_DEFAULT, QueueClient, Runner},
};
pub(crate) use omi_media::{CloudCache, DetectedFormat, MediaProcessor, ProbeError};
pub(crate) use omi_storage::{StorageDriver, StorageError, collect_stream_strict};
pub(crate) use serde::de::DeserializeOwned;
pub(crate) use serde::{Deserialize, Serialize};
pub(crate) use serde_json::{Map, Value, json};
use sha2::Sha256;
pub(crate) use tokio_postgres::{Row, types::ToSql};
pub(crate) use tracing::warn;
pub(crate) use uuid::Uuid;

use crate::factory::StorageFactory;

macro_rules! pub_strs { ($($n:ident = $v:literal),+ $(,)?) => { $(pub const $n: &str = $v;)+ }; }
pub_strs!(
    JOB_TYPE_DELETE_ORPHAN_BLOB = "delete_orphan_blob",
    JOB_TYPE_PHOTO_REHANDLE = "photo_rehandle",
    JOB_TYPE_AI_TASK = "ai_task",
    JOB_TYPE_PHOTO_SCAN = "photo_scan",
    JOB_TYPE_PHOTO_EXPORT = "photo_export",
    QUARANTINE_PREFIX = "quarantine/",
    FILE_BLOB_COLS = "fb.id::text, fb.storage_id::text, fb.sha256, fb.md5, fb.object_key, fb.thumb_key, fb.size_bytes, fb.width, fb.height, fb.mime_type, fb.ext, COALESCE(fb.thumbhash, ''::bytea), fb.phash, fb.ref_count, fb.status, fb.created_at",
    PHOTO_BASE_SELECT_COLS = "pr.id::text, pr.short_key, pr.blob_id::text, fb.storage_id::text, pr.user_id::text, pr.group_id::text, COALESCE(pd.original_name, ''), COALESCE(pd.title, ''), COALESCE(pd.description, ''), COALESCE(pd.ai_description, ''), pr.visibility, pr.scan_status, pr.detail_tier, fb.object_key, fb.thumb_key, fb.size_bytes, fb.width, fb.height, fb.mime_type, fb.ext, fb.sha256, fb.md5, fb.phash, COALESCE(pd.raw_exif, '{}'::jsonb), pr.expires_at, pr.created_at, (pd.photo_id IS NOT NULL), fb.thumbhash",
    PHOTO_LIST_COLS = "pr.id::text, pr.short_key, pr.blob_id::text, fb.storage_id::text, pr.user_id::text, pr.group_id::text, COALESCE(pd.original_name, ''), COALESCE(pd.title, ''), COALESCE(pd.description, ''), COALESCE(pd.ai_description, ''), pr.visibility, pr.scan_status, pr.detail_tier, fb.object_key, fb.thumb_key, fb.size_bytes, fb.width, fb.height, fb.mime_type, fb.ext, fb.sha256, fb.md5, fb.phash, '{}'::jsonb, pr.expires_at, pr.created_at, (pd.photo_id IS NOT NULL), fb.thumbhash",
    ALBUM_BASE_COLS = "a.id::text, a.user_id::text, a.name, a.intro, a.cover_photo_id::text, a.is_public, (a.password_hash IS NOT NULL), a.photo_count, a.created_at, a.updated_at, COALESCE(pr.short_key, ''), COALESCE(fb.ext, ''), fb.thumbhash",
    STRICT_PUBLIC_PHOTO_FILTER = "pr.visibility = 'public' AND pr.scan_status = 'passed' AND pr.is_deleted = false AND (pr.expires_at IS NULL OR pr.expires_at > now()) AND NOT EXISTS (SELECT 1 FROM album_photos ap_enc JOIN albums al_enc ON al_enc.id = ap_enc.album_id WHERE ap_enc.photo_id = pr.id AND al_enc.password_hash IS NOT NULL)",
);
pub(crate) const PHOTO_JOIN: &str = "photo_routes pr JOIN file_blobs fb ON fb.id = pr.blob_id LEFT JOIN photo_details_hot pd ON pd.photo_id = pr.id";
pub(crate) const USER_CAP_SQL: &str = "base_capacity + COALESCE((SELECT SUM(capacity_bytes) FROM user_capacities WHERE user_id = $1 AND started_at <= now() AND (expired_at IS NULL OR expired_at > now())), 0)::bigint";
static ACTIVE_KEYS: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(Default::default);

pub(crate) type Ts = DateTime<Utc>;
pub(crate) type Page<T> = Res<(Vec<T>, i64)>;
pub(crate) type OptS<'a> = Option<&'a str>;
pub(crate) type JMap = Map<String, Value>;
pub(crate) type ErrFn = fn() -> AppError;
pub(crate) type PhotoCtx<'a> = (&'a PgPool, &'a str, Option<&'a URLSigner>, bool);
pub(crate) type OptSt = Option<Arc<SettingsStore>>;
pub(crate) type Qj = (&'static str, &'static str);
pub(crate) type Drv = dyn StorageDriver;
pub(crate) type PageQ<'a> = (&'a str, &'a str, &'a str);
pub(crate) type BlobDims = (i32, i32, Vec<u8>, Option<i64>, Bytes);
type ColdDetail = (String, String, String, String, Option<Value>);

#[macro_export]
macro_rules! ensure {
    ($c:expr, $e:expr) => {
        if !$c {
            return Err($e);
        }
    };
}
#[macro_export]
macro_rules! ret_if {
    ($c:expr) => {
        if $c {
            return;
        }
    };
    ($c:expr, $v:expr) => {
        if $c {
            return $v;
        }
    };
}
#[macro_export]
macro_rules! try_tx {
    ($pool:expr, |mut $tx:ident| $body:expr) => {
        async {
            let mut _c = $pool.get().await?;
            let mut $tx = _c.transaction().await?;
            let _v: ::omi_core::db::DbResult<_> = async { $body }.await;
            let _v = _v?;
            $tx.commit().await?;
            ::omi_core::db::DbResult::Ok(_v)
        }
        .await
    };
    ($pool:expr, |$tx:ident| $body:expr) => {
        async {
            let mut _c = $pool.get().await?;
            let $tx = _c.transaction().await?;
            let _v: ::omi_core::db::DbResult<_> = async { $body }.await;
            let _v = _v?;
            $tx.commit().await?;
            ::omi_core::db::DbResult::Ok(_v)
        }
        .await
    };
}
#[macro_export]
macro_rules! pub_dto {
    ($( $(#[$m:meta])* pub struct $n:ident { $($(#[$fm:meta])* pub $f:ident : $t:ty),* $(,)? } )*) => {
        $( #[derive(Debug, Clone, ::serde::Serialize, ::serde::Deserialize)] $(#[$m])* pub struct $n { $($(#[$fm])* pub $f: $t),* } )*
    };
}
#[macro_export]
macro_rules! priv_struct {
    ($( $(#[$m:meta])* $vis:vis struct $n:ident $(<$($lt:lifetime),+>)? { $($(#[$fm:meta])* $fvis:vis $f:ident : $t:ty),* $(,)? } )*) => {
        $( $(#[$m])* $vis struct $n $(<$($lt),+>)? { $($(#[$fm])* $fvis $f: $t),* } )*
    };
}
#[macro_export]
macro_rules! with_opt { ($($f:ident ($fld:ident : $t:ty)),+ $(,)?) => { $( pub fn $f(mut self, v: $t) -> Self { self.$fld = Some(v); self } )+ }; }
#[macro_export]
macro_rules! worker_handler {
    ($jt:expr, $p:ty, |$s:ident, $pv:ident, $c:ident| $body:expr) => {
        pub fn register_worker_handler(
            self: &::std::sync::Arc<Self>,
            runner: &::omi_core::worker::Runner,
        ) {
            let _svc = ::std::sync::Arc::clone(self);
            runner.register_json::<$p, _, _>($jt, move |$pv, $c| {
                let $s = ::std::sync::Arc::clone(&_svc);
                async move {
                    ($body)
                        .map(|_| ())
                        .map_err(|e: ::omi_core::model::AppError| e.to_string())
                }
            });
        }
    };
}
#[macro_export]
macro_rules! err_fns { ($($n:ident => $e:expr),+ $(,)?) => { $(fn $n() -> ::omi_core::model::AppError { $e })+ }; }
#[macro_export]
macro_rules! sql_consts { ($($n:ident = $v:literal),+ $(,)?) => { $(const $n: &str = $v;)+ }; }
macro_rules! int_err_fns { ($($f:ident => $c:literal),* $(,)?) => { $(pub(crate) fn $f(e: impl Display) -> AppError { AppError::internal($c, e.to_string()) })* }; }
#[macro_export]
macro_rules! sql {
    (exec $db:expr, $q:expr $(, $a:expr)* $(,)?) => { $db.q_exec($q, &[$(&$a as &(dyn ::tokio_postgres::types::ToSql + Sync)),*]).await };
    (one $db:expr, $q:expr $(, $a:expr)* $(,)?) => { $db.q_one($q, &[$(&$a as &(dyn ::tokio_postgres::types::ToSql + Sync)),*]).await };
    (opt $db:expr, $q:expr $(, $a:expr)* $(,)?) => { $db.q_opt($q, &[$(&$a as &(dyn ::tokio_postgres::types::ToSql + Sync)),*]).await };
    (all $db:expr, $q:expr $(, $a:expr)* $(,)?) => { $db.q_all($q, &[$(&$a as &(dyn ::tokio_postgres::types::ToSql + Sync)),*]).await };
    (val $t:ty; $db:expr, $q:expr $(, $a:expr)* $(,)?) => { $db.q_val::<$t>($q, &[$(&$a as &(dyn ::tokio_postgres::types::ToSql + Sync)),*]).await };
    (val $db:expr, $q:expr $(, $a:expr)* $(,)?) => { $db.q_val($q, &[$(&$a as &(dyn ::tokio_postgres::types::ToSql + Sync)),*]).await };
    (opt_val $t:ty; $db:expr, $q:expr $(, $a:expr)* $(,)?) => { $db.q_opt_val::<$t>($q, &[$(&$a as &(dyn ::tokio_postgres::types::ToSql + Sync)),*]).await };
    (opt_val $db:expr, $q:expr $(, $a:expr)* $(,)?) => { $db.q_opt_val($q, &[$(&$a as &(dyn ::tokio_postgres::types::ToSql + Sync)),*]).await };
    (col $db:expr, $q:expr $(, $a:expr)* $(,)?) => { $db.q_col($q, &[$(&$a as &(dyn ::tokio_postgres::types::ToSql + Sync)),*]).await };
    (req $db:expr, $nf:expr, $q:expr $(, $a:expr)* $(,)?) => { $db.q_req($q, &[$(&$a as &(dyn ::tokio_postgres::types::ToSql + Sync)),*], $nf).await };
    (req_val $t:ty; $db:expr, $nf:expr, $q:expr $(, $a:expr)* $(,)?) => { $db.q_req_val::<$t>($q, &[$(&$a as &(dyn ::tokio_postgres::types::ToSql + Sync)),*], $nf).await };
    (req_val $db:expr, $nf:expr, $q:expr $(, $a:expr)* $(,)?) => { $db.q_req_val($q, &[$(&$a as &(dyn ::tokio_postgres::types::ToSql + Sync)),*], $nf).await };
    (exec_req $db:expr, $nf:expr, $q:expr $(, $a:expr)* $(,)?) => { $db.q_exec_req($q, &[$(&$a as &(dyn ::tokio_postgres::types::ToSql + Sync)),*], $nf).await };
    (map $db:expr, $f:expr, $q:expr $(, $a:expr)* $(,)?) => { $db.q_all($q, &[$(&$a as &(dyn ::tokio_postgres::types::ToSql + Sync)),*]).await.map(|rs| $crate::common::map_rows(&rs, $f)) };
    (req_map $db:expr, $nf:expr, $f:expr, $q:expr $(, $a:expr)* $(,)?) => { $db.q_req($q, &[$(&$a as &(dyn ::tokio_postgres::types::ToSql + Sync)),*], $nf).await.map(|r| $crate::common::map_row(&r, $f)) };
}
#[macro_export]
macro_rules! row_get {
    ($r:expr; $($t:ty),+ $(,)?) => {{ let _r = &$r; let mut _i = 0usize; ($({ let _v: $t = _r.get(_i); _i += 1; _v }),+) }};
    ($r:expr, $off:expr; $($t:ty),+ $(,)?) => {{ let _r = &$r; let mut _i = $off; ($({ let _v: $t = _r.get(_i); _i += 1; _v }),+) }};
}
pub(crate) use crate::{
    ensure, err_fns, priv_struct, pub_dto, ret_if, row_get, sql, sql_consts, try_tx, with_opt,
    worker_handler,
};
int_err_fns!(io_err => "IO_ERROR", json_err => "JSON_ERROR", storage_read_err => "STORAGE_READ_ERROR", storage_put_err => "STORAGE_PUT_ERROR");

pub_dto! { pub struct OrphanBlobTarget { pub blob_id: String, pub storage_id: String, pub object_key: String, pub thumb_key: String } }
priv_struct! {
    #[derive(Default)] pub(crate) struct RouteInsert {
        pub short_key: String, pub user_id: Option<Uuid>, pub group_id: Uuid, pub visibility: String,
        pub scan_status: &'static str, pub expires_at: Option<Ts>, pub orig_name: String,
        pub title: String, pub raw_exif: Option<Value>, pub ip: Option<String>, pub ua: String, pub now: Ts,
    }
    pub struct IdemCtx { scope: &'static str, actor: String, key: String, hash: String }
}

/// Fenced monotonic lease timestamp returned by [`IdemCtx::claim_in_flight`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IdemLease(Ts);

/// Non-mutating state probe returned by [`IdemCtx::peek`] / [`IdemCtx::peek_key`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdemPeek {
    Missing,
    InFlight,
    Completed,
}

/// Result of atomically claiming an idempotency key for multi-step / external-I/O work.
#[derive(Debug, Clone)]
pub enum IdemClaim<T> {
    Claimed(IdemLease),
    Replayed(T, i16),
}

const OBJ_LEASE_SCOPE: &str = "object_key_lease";
const OBJ_LEASE_ACQ_Q: &str = "INSERT INTO idempotency_keys (scope, actor_key, idempotency_key, request_hash, response_json, expires_at) \
    SELECT $1::text, $2::uuid::text, $3::text, $4::text, NULL, now() + interval '15 minutes' \
    WHERE NOT EXISTS (SELECT 1 FROM file_blobs WHERE storage_id = $2::uuid AND object_key = $5::text) \
    ON CONFLICT (scope, actor_key, idempotency_key) DO UPDATE \
    SET request_hash = EXCLUDED.request_hash, expires_at = EXCLUDED.expires_at \
    WHERE idempotency_keys.expires_at <= now() \
      AND NOT EXISTS (SELECT 1 FROM file_blobs WHERE storage_id = $2::uuid AND object_key = $5::text)";
const OBJ_LEASE_GC_ACQ_Q: &str = "INSERT INTO idempotency_keys (scope, actor_key, idempotency_key, request_hash, response_json, expires_at) \
    SELECT $1::text, $2::uuid::text, $3::text, $4::text, NULL, now() + interval '15 minutes' \
    WHERE EXISTS (SELECT 1 FROM file_blobs WHERE id = $5::uuid AND storage_id = $2::uuid AND object_key = $6::text AND status = 'orphan' AND ref_count <= 0) \
      AND NOT EXISTS (SELECT 1 FROM photo_routes WHERE blob_id = $5::uuid) \
      AND NOT EXISTS (SELECT 1 FROM file_blobs WHERE storage_id = $2::uuid AND object_key = $6::text AND id <> $5::uuid) \
    ON CONFLICT (scope, actor_key, idempotency_key) DO UPDATE \
    SET request_hash = EXCLUDED.request_hash, expires_at = EXCLUDED.expires_at \
    WHERE idempotency_keys.expires_at <= now() \
      AND EXISTS (SELECT 1 FROM file_blobs WHERE id = $5::uuid AND storage_id = $2::uuid AND object_key = $6::text AND status = 'orphan' AND ref_count <= 0) \
      AND NOT EXISTS (SELECT 1 FROM photo_routes WHERE blob_id = $5::uuid) \
      AND NOT EXISTS (SELECT 1 FROM file_blobs WHERE storage_id = $2::uuid AND object_key = $6::text AND id <> $5::uuid)";
const OBJ_LEASE_OWNED_Q: &str = "SELECT EXISTS(SELECT 1 FROM idempotency_keys WHERE scope = $1::text AND actor_key = $2::uuid::text AND idempotency_key = $3::text AND request_hash = $4::text AND expires_at > now())";
const OBJ_LEASE_REL_Q: &str = "DELETE FROM idempotency_keys WHERE scope = $1::text AND actor_key = $2::uuid::text AND idempotency_key = $3::text AND request_hash = $4::text";
const OBJ_LEASE_ROLLBACK_Q: &str = "WITH deleted AS ( \
    DELETE FROM idempotency_keys \
     WHERE scope = $1::text AND actor_key = $2::uuid::text AND idempotency_key = $3::text AND request_hash = $4::text \
     RETURNING 1 \
) SELECT EXISTS(SELECT 1 FROM deleted) \
     AND NOT EXISTS(SELECT 1 FROM file_blobs WHERE storage_id = $2::uuid AND object_key = $5::text)";
const THUMB_REF_EXISTS_Q: &str =
    "SELECT EXISTS(SELECT 1 FROM file_blobs WHERE storage_id = $1::uuid AND thumb_key = $2::text)";
const THUMB_OTHER_REF_EXISTS_Q: &str = "SELECT EXISTS(SELECT 1 FROM file_blobs WHERE storage_id = $1::uuid AND thumb_key = $2::text AND id <> $3::uuid)";
const OBJ_REF_EXISTS_Q: &str =
    "SELECT EXISTS(SELECT 1 FROM file_blobs WHERE storage_id = $1::uuid AND object_key = $2::text)";
const OBJ_OTHER_REF_EXISTS_Q: &str = "SELECT EXISTS(SELECT 1 FROM file_blobs WHERE storage_id = $1::uuid AND object_key = $2::text AND id <> $3::uuid)";

pub(crate) struct GcLease {
    claim: String,
    storage_id: Uuid,
    lease_key: String,
    lease_token: String,
}
impl GcLease {
    async fn release(&self, db: &impl DbExt) -> Res {
        sql!(
            exec db,
            OBJ_LEASE_REL_Q,
            OBJ_LEASE_SCOPE,
            self.storage_id,
            self.lease_key,
            self.lease_token
        )?;
        Ok(())
    }
    async fn is_owned(&self, db: &impl DbExt) -> bool {
        matches!(
            sql!(
                val bool;
                db,
                OBJ_LEASE_OWNED_Q,
                OBJ_LEASE_SCOPE,
                self.storage_id,
                self.lease_key,
                self.lease_token
            ),
            Ok(true)
        )
    }
}
impl Drop for GcLease {
    fn drop(&mut self) {
        lock_m(&ACTIVE_KEYS).remove(&self.claim);
    }
}
pub(crate) async fn acquire_gc_lease(
    db: &impl DbExt,
    sid: Uuid,
    bid: Uuid,
    obj: &str,
) -> Res<Option<GcLease>> {
    ret_if!(obj.is_empty(), Ok(None));
    let claim = format!("{sid}\0{obj}");
    if !lock_m(&ACTIVE_KEYS).insert(claim.clone()) {
        return Ok(None);
    }
    let guard = GcLease {
        claim,
        storage_id: sid,
        lease_key: crypto::sha256_hex(obj.as_bytes()),
        lease_token: crypto::random_hex(32)?,
    };
    let n = sql!(
        exec db,
        OBJ_LEASE_GC_ACQ_Q,
        OBJ_LEASE_SCOPE,
        sid,
        guard.lease_key,
        guard.lease_token,
        bid,
        obj
    )?;
    if n == 0 {
        return Ok(None);
    }
    Ok(Some(guard))
}

pub struct KeyReservation {
    claim: String,
    storage_id: Option<Uuid>,
    object_key: String,
    lease_key: String,
    lease_token: String,
    has_pg_lease: bool,
}
impl KeyReservation {
    pub async fn release_lease_tx(&self, db: &impl DbExt) -> Res {
        if self.has_pg_lease
            && let Some(sid) = self.storage_id
        {
            sql!(
                exec db,
                OBJ_LEASE_REL_Q,
                OBJ_LEASE_SCOPE,
                sid,
                self.lease_key,
                self.lease_token
            )?;
        }
        Ok(())
    }

    pub async fn release_lease_best_effort(&self, db: &PgPool) {
        self.release_lease_tx(db).await.ok();
    }

    /// Guarded rollback cleanup: ONLY deletes objects from storage if this reservation
    /// still owns its PostgreSQL lease (when leased) AND no committed `file_blobs` row references them.
    pub async fn rollback_cleanup(&self, db: &PgPool, drv: &Drv, thumb_key: &str) {
        let Some(sid) = self.storage_id else {
            del_keys(drv, &[&self.object_key, thumb_key]).await;
            return;
        };
        let safe_main = if self.has_pg_lease {
            matches!(
                sql!(
                    val bool;
                    db,
                    OBJ_LEASE_ROLLBACK_Q,
                    OBJ_LEASE_SCOPE,
                    sid,
                    self.lease_key,
                    self.lease_token,
                    self.object_key
                ),
                Ok(true)
            )
        } else {
            matches!(
                sql!(val bool; db, OBJ_REF_EXISTS_Q, sid, self.object_key),
                Ok(false)
            )
        };
        if safe_main {
            drv.delete(&self.object_key).await.ok();
            if !thumb_key.is_empty()
                && matches!(
                    sql!(val bool; db, THUMB_REF_EXISTS_Q, sid, thumb_key),
                    Ok(false)
                )
            {
                drv.delete(thumb_key).await.ok();
            }
        }
    }
}
impl Drop for KeyReservation {
    fn drop(&mut self) {
        lock_m(&ACTIVE_KEYS).remove(&self.claim);
    }
}

pub fn map_row<T>(r: &Row, f: impl FnOnce(&Row) -> T) -> T {
    f(r)
}
pub fn map_rows<T>(rs: &[Row], f: impl FnMut(&Row) -> T) -> Vec<T> {
    rs.iter().map(f).collect()
}
pub(crate) fn str_if(c: bool, s: &'static str) -> &'static str {
    if c { s } else { "" }
}
pub(crate) fn clamp_lim(lim: i64, def: i64, max: i64) -> i64 {
    if lim > 0 { lim.min(max) } else { def }
}
pub(crate) fn req_dep<T>(opt: &Option<T>, nf: ErrFn) -> Res<&T> {
    opt.as_ref().ok_or_else(nf)
}
pub fn ierr<E: Display>(c: &'static str) -> impl FnOnce(E) -> AppError {
    move |e| AppError::internal(c, e.to_string())
}
pub fn verr(m: impl Into<String>) -> AppError {
    AppError::validation_error(m)
}
pub fn chk(ok: bool, msg: &str) -> Res {
    if ok { Ok(()) } else { Err(verr(msg)) }
}
pub(crate) fn px_err(e: impl Display) -> AppError {
    AppError::unprocessable("PIXEL_LIMIT_EXCEEDED", e.to_string())
}
pub(crate) fn probe_dims(bytes: &[u8], px: u64) -> Res<(i32, i32, Option<DetectedFormat>)> {
    match omi_media::protocol::probe_and_guard_image(bytes, px) {
        Ok(p) => Ok((p.width as i32, p.height as i32, Some(p.format))),
        Err(e @ ProbeError::PixelLimitExceeded { .. }) => Err(px_err(e)),
        Err(ProbeError::InvalidImage(_)) => Err(AppError::unsupported_file_type()),
    }
}
pub(crate) fn map_uniq<T>(
    r: Result<T, tokio_postgres::Error>,
    d: impl FnOnce(&tokio_postgres::Error) -> AppError,
) -> Res<T> {
    r.map_err(|e| if is_pg_unique(&e) { d(&e) } else { e.into() })
}
pub(crate) fn sort_dedup<T: Ord>(mut v: Vec<T>) -> Vec<T> {
    v.sort();
    v.dedup();
    v
}
pub fn trim_url(u: impl Into<String>) -> String {
    u.into().trim().trim_end_matches('/').into()
}
pub(crate) fn opt_url(b: &str, k: &str) -> String {
    if k.is_empty() {
        String::new()
    } else {
        build_delivery_url(b, k, "", false)
    }
}
pub(crate) fn max_px(mp: Option<&Arc<dyn MediaProcessor>>) -> u64 {
    match mp.map_or(0, |m| m.health().max_pixels) {
        0 => omi_media::DEFAULT_MAX_PIXELS,
        p => p,
    }
}
pub(crate) fn ttl_cache_k<K, V>(cap: u64, s: u64) -> Cache<K, V>
where
    K: Eq + Hash + Send + Sync + 'static,
    V: Clone + Send + Sync + 'static,
{
    Cache::builder()
        .max_capacity(cap)
        .time_to_live(StdDuration::from_secs(s))
        .build()
}
pub(crate) fn ttl_cache<V: Clone + Send + Sync + 'static>(cap: u64, s: u64) -> Cache<String, V> {
    ttl_cache_k(cap, s)
}
struct FnExpiry<F>(F);
impl<K, V, F> moka::Expiry<K, V> for FnExpiry<F>
where
    F: Fn(&V) -> Ts + Send + Sync + 'static,
{
    fn expire_after_create(&self, _k: &K, v: &V, _at: Instant) -> Option<StdDuration> {
        Some(
            ((self.0)(v) - Utc::now())
                .to_std()
                .unwrap_or(StdDuration::ZERO),
        )
    }
    fn expire_after_update(
        &self,
        _k: &K,
        v: &V,
        _at: Instant,
        _dur: Option<StdDuration>,
    ) -> Option<StdDuration> {
        Some(
            ((self.0)(v) - Utc::now())
                .to_std()
                .unwrap_or(StdDuration::ZERO),
        )
    }
}
pub(crate) fn expiry_cache<K, V>(
    cap: u64,
    exp: impl Fn(&V) -> Ts + Send + Sync + 'static,
) -> Cache<K, V>
where
    K: Eq + Hash + Send + Sync + 'static,
    V: Clone + Send + Sync + 'static,
{
    Cache::builder()
        .max_capacity(cap)
        .expire_after(FnExpiry(exp))
        .build()
}

/// Striped, cancel-safe singleflight coordinator (no lost wakeups, no `moka/future`).
pub(crate) struct SfWaiter {
    done: AtomicBool,
    notify: tokio::sync::Notify,
}
impl SfWaiter {
    pub(crate) async fn wait(&self) {
        loop {
            let mut fut = std::pin::pin!(self.notify.notified());
            fut.as_mut().enable();
            if self.done.load(Ordering::Acquire) {
                return;
            }
            fut.await;
        }
    }
}
pub(crate) struct SfGuard<'a, K: Eq + Hash> {
    map: &'a Mutex<HashMap<K, Arc<SfWaiter>>>,
    key: Option<K>,
    waiter: Arc<SfWaiter>,
}
impl<K: Eq + Hash> Drop for SfGuard<'_, K> {
    fn drop(&mut self) {
        if let Some(k) = self.key.take() {
            lock_m(self.map).remove(&k);
            self.waiter.done.store(true, Ordering::Release);
            self.waiter.notify.notify_waiters();
        }
    }
}
pub(crate) enum SfRole<'a, K: Eq + Hash> {
    Leader(SfGuard<'a, K>),
    Follower(Arc<SfWaiter>),
}
type SfStripe<K> = Mutex<HashMap<K, Arc<SfWaiter>>>;
pub(crate) struct Singleflight<K> {
    stripes: Box<[SfStripe<K>]>,
}
impl<K: Eq + Hash + Clone> Default for Singleflight<K> {
    fn default() -> Self {
        Self::new()
    }
}
impl<K: Eq + Hash + Clone> Singleflight<K> {
    pub(crate) fn new() -> Self {
        Self {
            stripes: std::iter::repeat_with(Default::default).take(64).collect(),
        }
    }
    pub(crate) fn acquire(&self, key: K) -> SfRole<'_, K> {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        key.hash(&mut h);
        let map = &self.stripes[(h.finish() as usize) & 63];
        let mut g = lock_m(map);
        if let Some(w) = g.get(&key) {
            return SfRole::Follower(Arc::clone(w));
        }
        let waiter = Arc::new(SfWaiter {
            done: AtomicBool::new(false),
            notify: tokio::sync::Notify::new(),
        });
        g.insert(key.clone(), Arc::clone(&waiter));
        SfRole::Leader(SfGuard {
            map,
            key: Some(key),
            waiter,
        })
    }
}

/// Striped epoch fence (CE-G1 / CE-A7 / F-07):
/// - `inv_epoch` increments ONLY on real invalidations (key or global wipe).
/// - `slot_gen` increments on invalidation AND on successful insert so a stalled older
///   concurrent reader cannot overwrite a newer cached value (F-07).
/// - `invalidate_all` acquires all 64 stripe locks in ascending order for linearizability.
pub(crate) struct StripedFence {
    inv_epoch: AtomicU64,
    global_wipe: AtomicU64,
    slot_inv: Box<[AtomicU64]>,
    slot_gen: Box<[AtomicU64]>,
    locks: Box<[Mutex<()>]>,
}
impl Default for StripedFence {
    fn default() -> Self {
        Self::new()
    }
}
impl StripedFence {
    pub(crate) fn new() -> Self {
        Self {
            inv_epoch: AtomicU64::new(0),
            global_wipe: AtomicU64::new(0),
            slot_inv: std::iter::repeat_with(|| AtomicU64::new(0))
                .take(4096)
                .collect(),
            slot_gen: std::iter::repeat_with(|| AtomicU64::new(0))
                .take(4096)
                .collect(),
            locks: std::iter::repeat_with(|| Mutex::new(())).take(64).collect(),
        }
    }
    #[inline]
    fn slot(hash: u64) -> usize {
        (hash as usize) & 4095
    }
    #[inline]
    pub(crate) fn epoch(&self) -> u64 {
        self.inv_epoch.load(Ordering::Acquire)
    }
    #[inline]
    pub(crate) fn read_token(&self, hash: u64) -> (u64, u64) {
        let inv = self.inv_epoch.load(Ordering::Acquire);
        let gen_v = self.slot_gen[Self::slot(hash)].load(Ordering::Acquire);
        (inv, gen_v)
    }
    pub(crate) fn insert_with_token(
        &self,
        hash: u64,
        (start_inv, start_gen): (u64, u64),
        insert: impl FnOnce(),
    ) -> bool {
        let s = Self::slot(hash);
        let _g = lock_m(&self.locks[s & 63]);
        if self.slot_inv[s].load(Ordering::Acquire) > start_inv
            || self.global_wipe.load(Ordering::Acquire) > start_inv
            || self.slot_gen[s].load(Ordering::Acquire) != start_gen
        {
            return false;
        }
        self.slot_gen[s].fetch_add(1, Ordering::AcqRel);
        insert();
        true
    }
    pub(crate) fn insert_at_epoch(&self, hash: u64, ep: u64, insert: impl FnOnce()) -> bool {
        let s = Self::slot(hash);
        let _g = lock_m(&self.locks[s & 63]);
        if self.slot_inv[s].load(Ordering::Acquire) > ep
            || self.global_wipe.load(Ordering::Acquire) > ep
        {
            return false;
        }
        self.slot_gen[s].fetch_add(1, Ordering::AcqRel);
        insert();
        true
    }
    pub(crate) fn invalidate_key(&self, hash: u64, evict: impl FnOnce()) {
        let s = Self::slot(hash);
        let _g = lock_m(&self.locks[s & 63]);
        let next = self.inv_epoch.fetch_add(1, Ordering::AcqRel) + 1;
        self.slot_inv[s].fetch_max(next, Ordering::AcqRel);
        self.slot_gen[s].fetch_add(1, Ordering::AcqRel);
        evict();
    }
    pub(crate) fn invalidate_all(&self, evict: impl FnOnce()) {
        let _guards: Vec<_> = self.locks.iter().map(lock_m).collect();
        let next = self.inv_epoch.fetch_add(1, Ordering::AcqRel) + 1;
        self.global_wipe.fetch_max(next, Ordering::AcqRel);
        evict();
    }
}

/// Prepared-statement helpers returning raw `tokio_postgres::Error` for `map_uniq`.
pub(crate) trait RawCachedDb {
    async fn query_one_raw(&self, sql: &str, p: SqlArgs<'_>) -> Result<Row, tokio_postgres::Error>;
    async fn execute_raw(&self, sql: &str, p: SqlArgs<'_>) -> Result<u64, tokio_postgres::Error>;
}
impl RawCachedDb for PgClient {
    async fn query_one_raw(&self, sql: &str, p: SqlArgs<'_>) -> Result<Row, tokio_postgres::Error> {
        self.query_one(&self.prepare_cached(sql).await?, p).await
    }
    async fn execute_raw(&self, sql: &str, p: SqlArgs<'_>) -> Result<u64, tokio_postgres::Error> {
        self.execute(&self.prepare_cached(sql).await?, p).await
    }
}
impl RawCachedDb for Tx<'_> {
    async fn query_one_raw(&self, sql: &str, p: SqlArgs<'_>) -> Result<Row, tokio_postgres::Error> {
        self.query_one(&self.prepare_cached(sql).await?, p).await
    }
    async fn execute_raw(&self, sql: &str, p: SqlArgs<'_>) -> Result<u64, tokio_postgres::Error> {
        self.execute(&self.prepare_cached(sql).await?, p).await
    }
}

pub(crate) fn val_as_i64(v: &Value) -> Option<i64> {
    v.as_i64()
        .or_else(|| v.as_u64().and_then(|x| i64::try_from(x).ok()))
        .or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()))
}
pub(crate) async fn s_bool(st: &OptSt, g: &str, k: &str, d: bool) -> bool {
    match st.as_deref() {
        Some(s) => s.get_bool(g, k, d).await,
        None => d,
    }
}
pub(crate) async fn s_i64(st: &OptSt, g: &str, k: &str) -> Option<i64> {
    val_as_i64(&st.as_deref()?.get(g, k).await.ok()?)
}
pub(crate) async fn s_str(st: &OptSt, g: &str, k: &str) -> Option<String> {
    nil_if_empty(&st.as_deref()?.get_string(g, k, "").await)
}
pub(crate) async fn base_url(st: &OptSt, fb: &str) -> String {
    resolve_base_url(st.as_deref(), fb).await
}
pub(crate) async fn media_base_url(st: &OptSt, media_fb: &str, site_fb: &str) -> String {
    resolve_media_base_url(st.as_deref(), media_fb, site_fb).await
}
pub async fn xact_lock_key(tx: &Tx<'_>, key: i64) -> Res {
    sql!(exec tx, "SELECT pg_advisory_xact_lock($1)", key)?;
    Ok(())
}
pub(crate) async fn xact_lock(tx: &Tx<'_>, key: &str) -> Res {
    xact_lock_key(tx, fnv1a_64(key)).await
}
#[derive(Clone, Copy)]
pub(crate) enum LockTable {
    Users,
    Albums,
}

pub(crate) async fn lock_asc(tx: &Tx<'_>, tbl: LockTable, ids: &[Uuid]) -> Res {
    if ids.len() > 1 {
        let q = match tbl {
            LockTable::Users => {
                "SELECT id FROM users WHERE id = ANY($1) ORDER BY id ASC FOR UPDATE"
            }
            LockTable::Albums => {
                "SELECT id FROM albums WHERE id = ANY($1) ORDER BY id ASC FOR UPDATE"
            }
        };
        sql!(all tx, q, ids)?;
    }
    Ok(())
}
pub(crate) async fn enq_tx<P: Serialize>(
    q: &QueueClient,
    tx: &Tx<'_>,
    qj: Qj,
    k: String,
    at: Option<Ts>,
    p: &P,
) -> Res {
    let mut o = EnqueueOptions::with_key(k);
    o.available_at = at;
    q.enqueue_tx(tx, qj.0, qj.1, p, Some(&o), None).await?;
    Ok(())
}
pub(crate) async fn rehydrate(db: &PgPool, pid: &str, p: PhotoDetailPatch, ign: bool) -> Res {
    match Rehydrator::new(db.clone())
        .rehydrate_photo_detail(pid, p)
        .await
    {
        Ok(_) => Ok(()),
        Err(tiering::TieringError::RowNotFound) if ign => Ok(()),
        Err(e) => Err(ierr("REHYDRATE_ERROR")(e)),
    }
}
pub(crate) async fn paged<T>(
    db: &PgPool,
    q: PageQ<'_>,
    p: &mut SqlParams,
    pg: (i64, i64, i64),
    f: impl FnMut(&Row) -> T,
) -> Page<T> {
    paged_query_ok(db, q.0, q.1, q.2, p, pg.0, pg.1, pg.2, 100, f).await
}
pub(crate) fn photo_from(has_q: bool, extra: &str, p: &SqlParams) -> String {
    let t = if has_q {
        "v_photo_details"
    } else {
        "photo_details_hot"
    };
    format!(
        "photo_routes pr JOIN file_blobs fb ON fb.id = pr.blob_id LEFT JOIN {t} pd ON pd.photo_id = pr.id{extra} {}",
        p.where_sql()
    )
}
pub(crate) fn like_cols(tt: &str, col: &str) -> String {
    format!(
        "(SELECT COUNT(*) FROM likes WHERE target_type = '{tt}' AND target_id = {col}), ($2::uuid IS NOT NULL AND EXISTS(SELECT 1 FROM likes WHERE user_id = $2 AND target_type = '{tt}' AND target_id = {col}))"
    )
}
pub(crate) fn push_tag_filter(p: &mut SqlParams, tag: &str) {
    p.push_nonempty(tag, |i| format!("EXISTS (SELECT 1 FROM taggables tg JOIN tags t ON t.id = tg.tag_id WHERE tg.target_type = 'photo' AND tg.target_id = pr.id AND LOWER(t.name) = LOWER(${i}))"));
}
pub(crate) async fn paged_photos<T>(
    ctx: PhotoCtx<'_>,
    q: PageQ<'_>,
    p: &mut SqlParams,
    pg: (i64, i64, i64),
    (sk, tg): (bool, bool),
    mut wrap: impl FnMut(PhotoDTO, &Row) -> T,
    get: impl FnMut(&mut T) -> &mut PhotoDTO,
) -> Page<T> {
    let mut miss = Vec::new();
    let (mut items, tot) = paged(ctx.0, q, p, pg, |r| {
        let (d, ok) = scan_photo(r, ctx);
        if !sk && !ok {
            miss.push(d.id.clone());
        }
        wrap(d, r)
    })
    .await?;
    hydrate_photos(ctx, &mut items, &miss, tg, get).await;
    Ok((items, tot))
}
pub(crate) async fn scan_hydrate<T>(
    ctx: PhotoCtx<'_>,
    rows: &[Row],
    tg: bool,
    mut wrap: impl FnMut(PhotoDTO, &Row) -> T,
    get: impl FnMut(&mut T) -> &mut PhotoDTO,
) -> Vec<T> {
    let mut miss = Vec::new();
    let mut items: Vec<T> = rows
        .iter()
        .map(|r| {
            let (d, ok) = scan_photo(r, ctx);
            if !ok {
                miss.push(d.id.clone());
            }
            wrap(d, r)
        })
        .collect();
    hydrate_photos(ctx, &mut items, &miss, tg, get).await;
    items
}
pub(crate) async fn paged_albums(
    db: &PgPool,
    b: &str,
    f: &str,
    own: bool,
    p: &mut SqlParams,
    pg: (i64, i64),
) -> Page<Album> {
    let (fw, oc) = (
        format!("{f} {}", p.where_sql()),
        format!("{ALBUM_BASE_COLS}, u.username, u.nickname, u.avatar_key"),
    );
    let cols = if own { oc.as_str() } else { ALBUM_BASE_COLS };
    paged(
        db,
        (&fw, cols, "a.created_at DESC"),
        p,
        (pg.0, pg.1, 20),
        |r| scan_album(r, b, None, (false, own)),
    )
    .await
}
pub fn push_ilike(p: &mut SqlParams, q: &str, cols: &[&str]) {
    if !cols.is_empty() {
        p.push_like(q, |i| {
            let parts: Vec<_> = cols.iter().map(|c| format!("{c} ILIKE ${i}")).collect();
            format!("({})", parts.join(" OR "))
        });
    }
}
pub(crate) fn push_opt_u(p: &mut SqlParams, raw: &str, col: &str) -> Res {
    if let Some(u) = opt_u(raw)? {
        p.push(|i| format!("{col} = ${i}"), u);
    }
    Ok(())
}
pub(crate) fn push_bool_null(p: &mut SqlParams, raw: &str, col: &str) {
    if let Some(h) = parse_bool_filter(raw) {
        p.push_raw(format!(
            "{col} {}",
            if h { "IS NOT NULL" } else { "IS NULL" }
        ));
    }
}
pub(crate) async fn verify_opt_pw(h: Option<String>, pw: &str) -> bool {
    match h.filter(|s| !s.is_empty()) {
        None => true,
        Some(hash) => crypto::verify_password_async(pw.to_owned(), hash)
            .await
            .unwrap_or(false),
    }
}
pub(crate) async fn verify_pw_pfx(h: Option<String>, pw: &str) -> Option<String> {
    let hash = h.filter(|s| !s.is_empty())?;
    let pfx = password_hash_prefix(Some(&hash));
    crypto::verify_password_async(pw.to_owned(), hash)
        .await
        .unwrap_or(false)
        .then_some(pfx)
}
pub(crate) fn matches_unlock(keys: &[String], k: &str, h: OptS<'_>) -> bool {
    let p = password_hash_prefix(h);
    if p.is_empty() || keys.is_empty() {
        return false;
    }
    let expected = format!("{k}:{p}");
    keys.iter()
        .any(|x| crypto::constant_time_eq(x.as_bytes(), expected.as_bytes()))
}
pub(crate) async fn owner_photo(db: &impl DbExt, p: Uuid, u: &str, a: bool) -> Res<Option<String>> {
    let q = "SELECT user_id::text FROM photo_routes WHERE id = $1 AND is_deleted = false";
    let own: Option<String> = sql!(req_val db, AppError::photo_not_found, q, p)?;
    ensure!(
        a || own.as_deref() == Some(u.trim()),
        AppError::photo_forbidden()
    );
    Ok(own)
}
pub(crate) async fn own_id(
    db: &impl DbExt,
    tbl: &str,
    id: Uuid,
    (u, a, lk): (&str, bool, bool),
    (nf, fb): (ErrFn, ErrFn),
) -> Res<Uuid> {
    let q = format!(
        "SELECT user_id FROM {tbl} WHERE id = $1{}",
        str_if(lk, " FOR UPDATE")
    );
    let own: Uuid = sql!(req_val db, nf, &q, id)?;
    ensure!(a || own.to_string() == u, fb());
    Ok(own)
}
pub(crate) async fn ledger_get(db: &impl DbExt, sc: &str, k: &str) -> Res<Option<Value>> {
    sql!(opt_val db, "SELECT result_json FROM job_effect_ledger WHERE effect_scope=$1 AND effect_key=$2", sc, k)
}
pub(crate) async fn ledger_claim(db: &impl DbExt, sc: &str, k: &str, v: &Value) -> Res<bool> {
    let q = "INSERT INTO job_effect_ledger (effect_scope, effect_key, result_json) VALUES ($1,$2,$3) ON CONFLICT (effect_scope, effect_key) DO NOTHING";
    Ok(sql!(exec db, q, sc, k, v)? == 1)
}

mod idempotency;
mod media_dto;
mod storage_gc;

pub use self::media_dto::*;
pub use self::storage_gc::*;

sql_consts!(
    ASSIGN_GRP_Q = "INSERT INTO user_groups (user_id, group_id, started_at, expired_at) SELECT $1, id, now(), NULL FROM groups WHERE ($2::uuid IS NOT NULL AND id = $2) OR is_default = true ORDER BY (id = $2) DESC NULLS LAST, created_at ASC LIMIT 1",
    QUOTA_UPD_Q = "UPDATE users SET used_capacity = GREATEST(0, used_capacity + $2), updated_at = now() WHERE id = $1",
    DEC_TAGS_Q = "UPDATE tags t SET usage_count = GREATEST(0, t.usage_count - v.d) FROM unnest($1::uuid[], $2::int[]) AS v(id, d) WHERE t.id = v.id",
    INS_BLOB_Q = "INSERT INTO file_blobs (storage_id, sha256, md5, object_key, thumb_key, size_bytes, width, height, mime_type, ext, thumbhash, phash, ref_count, status) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,1,'active') RETURNING id",
    INS_ROUTE_Q = "WITH pr AS (INSERT INTO photo_routes (short_key, blob_id, user_id, group_id, visibility, scan_status, detail_tier, is_deleted, expires_at, created_at) VALUES ($1,$2,$3,$4,$5,$6,'hot',false,$7,$8) RETURNING id) INSERT INTO photo_details_hot (photo_id, user_id, original_name, title, description, raw_exif, ai_description, upload_ip, user_agent, created_at) SELECT pr.id, $3, $9, $10, '', $11, '', $12::text::inet, $13, $8 FROM pr RETURNING photo_id",
    REL_BLOBS_Q = "UPDATE file_blobs fb SET ref_count = GREATEST(0, fb.ref_count - v.d), status = CASE WHEN GREATEST(0, fb.ref_count - v.d) = 0 THEN 'orphan' ELSE fb.status END, orphaned_at = CASE WHEN GREATEST(0, fb.ref_count - v.d) = 0 THEN COALESCE(fb.orphaned_at, now()) ELSE fb.orphaned_at END FROM unnest($1::uuid[], $2::int[]) AS v(id, d) WHERE fb.id = v.id RETURNING fb.ref_count, fb.id::text, fb.storage_id::text, fb.object_key, fb.thumb_key",
    DEL_ORPHAN_Q = "DELETE FROM file_blobs WHERE id = $1 AND ref_count <= 0 AND status = 'orphan' AND NOT EXISTS(SELECT 1 FROM photo_routes WHERE blob_id = $1)",
    IDEM_SEL_Q = "SELECT request_hash, response_json, status, http_status, (lease_expires_at IS NOT NULL AND lease_expires_at > clock_timestamp()) FROM idempotency_keys WHERE scope=$1 AND actor_key=$2 AND idempotency_key=$3 AND expires_at > now()",
    IDEM_SEL_LK_Q = "SELECT request_hash, response_json, status, http_status, (lease_expires_at IS NOT NULL AND lease_expires_at > clock_timestamp()) FROM idempotency_keys WHERE scope=$1 AND actor_key=$2 AND idempotency_key=$3 AND expires_at > now() FOR UPDATE",
    IDEM_PEEK_Q = "SELECT status, (lease_expires_at IS NOT NULL AND lease_expires_at > clock_timestamp()) FROM idempotency_keys WHERE scope=$1 AND actor_key=$2 AND idempotency_key=$3 AND expires_at > now()",
    IDEM_CLAIM_Q = "INSERT INTO idempotency_keys (scope, actor_key, idempotency_key, request_hash, response_json, status, http_status, created_at, updated_at, lease_expires_at, expires_at) VALUES ($1,$2,$3,$4,NULL,'in_flight',200,now(),now(),clock_timestamp() + ($5::bigint * interval '1 second') + (floor(random() * 999999)::bigint * interval '1 microsecond'),now() + interval '24 hours') ON CONFLICT (scope, actor_key, idempotency_key) DO UPDATE SET request_hash = EXCLUDED.request_hash, response_json = NULL, status = 'in_flight', http_status = 200, updated_at = now(), lease_expires_at = GREATEST(clock_timestamp() + ($5::bigint * interval '1 second'), COALESCE(idempotency_keys.lease_expires_at + interval '1 microsecond', clock_timestamp())) + (floor(random() * 999999)::bigint * interval '1 microsecond'), expires_at = now() + interval '24 hours' WHERE idempotency_keys.expires_at <= now() OR idempotency_keys.status = 'failed' OR (idempotency_keys.status = 'in_flight' AND (idempotency_keys.lease_expires_at IS NULL OR idempotency_keys.lease_expires_at <= clock_timestamp())) RETURNING lease_expires_at",
    IDEM_COMPLETE_LEASE_Q = "UPDATE idempotency_keys SET response_json=$4, status='completed', http_status=$5, lease_expires_at=NULL, updated_at=now(), expires_at=now() + interval '24 hours' WHERE scope=$1 AND actor_key=$2 AND idempotency_key=$3 AND request_hash=$6 AND status='in_flight' AND lease_expires_at=$7",
    IDEM_INS_Q = "INSERT INTO idempotency_keys (scope, actor_key, idempotency_key, request_hash, response_json, status, http_status, created_at, updated_at, lease_expires_at, expires_at) VALUES ($1,$2,$3,$4,$5,'completed',$6,now(),now(),NULL,now() + interval '24 hours') ON CONFLICT (scope, actor_key, idempotency_key) DO UPDATE SET request_hash=EXCLUDED.request_hash, response_json=EXCLUDED.response_json, status='completed', http_status=EXCLUDED.http_status, created_at=EXCLUDED.created_at, updated_at=now(), lease_expires_at=NULL, expires_at=EXCLUDED.expires_at WHERE idempotency_keys.expires_at <= now() OR idempotency_keys.status = 'failed' OR (idempotency_keys.status = 'in_flight' AND (idempotency_keys.lease_expires_at IS NULL OR idempotency_keys.lease_expires_at <= clock_timestamp()))",
    IDEM_REL_LEASE_Q = "DELETE FROM idempotency_keys WHERE scope=$1 AND actor_key=$2 AND idempotency_key=$3 AND status='in_flight' AND lease_expires_at=$4",
    IDEM_REFRESH_Q = "UPDATE idempotency_keys SET response_json=$4, updated_at=now() WHERE scope=$1 AND actor_key=$2 AND idempotency_key=$3 AND status='completed' AND request_hash=$5",
    IDEM_DROP_Q =
        "DELETE FROM idempotency_keys WHERE scope=$1 AND actor_key=$2 AND idempotency_key=$3",
    IDEM_DEF_MSG = "Idempotency-Key was already used with a different request",
    IDEM_INPROG_MSG = "a request with this Idempotency-Key is already in progress",
);

pub fn decode_string_slice_value(val: &Value) -> Vec<String> {
    val.as_array()
        .and_then(|arr| arr.iter().map(|v| v.as_str().map(str::to_owned)).collect())
        .unwrap_or_default()
}
