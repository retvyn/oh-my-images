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
        let _ = self.release_lease_tx(db).await;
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
            let _ = drv.delete(&self.object_key).await;
            if !thumb_key.is_empty()
                && matches!(
                    sql!(val bool; db, THUMB_REF_EXISTS_Q, sid, thumb_key),
                    Ok(false)
                )
            {
                let _ = drv.delete(thumb_key).await;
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

pub fn fnv1a_64(input: &str) -> i64 {
    omi_core::db::fnv1a_64(input.as_bytes()) as i64
}
pub async fn resolve_base_url(settings: Option<&SettingsStore>, fallback: &str) -> String {
    if let Some(st) = settings {
        let v = st.get_string("site", "url", "").await;
        let t = v.trim().trim_end_matches('/');
        ret_if!(!t.is_empty(), t.into());
    }
    fallback.trim_end_matches('/').into()
}
pub async fn resolve_media_base_url(
    settings: Option<&SettingsStore>,
    media_fallback: &str,
    site_fallback: &str,
) -> String {
    if let Some(st) = settings {
        let v = st.get_string("site", "media_url", "").await;
        let t = v.trim().trim_end_matches('/');
        ret_if!(!t.is_empty(), t.into());
    }
    let mf = media_fallback.trim().trim_end_matches('/');
    ret_if!(!mf.is_empty(), mf.into());
    resolve_base_url(settings, site_fallback).await
}
pub fn escape_html_attr(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\r' | '\n' | '\0' => {}
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}
pub fn escape_markdown_alt(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\r' | '\n' | '\0' => out.push(' '),
            '\\' | '[' | ']' | '(' | ')' => {
                out.push('\\');
                out.push(ch);
            }
            c => out.push(c),
        }
    }
    out
}
pub fn strip_short_key_ext(sk: &str) -> &str {
    sk.split_once('.')
        .filter(|(a, _)| !a.is_empty())
        .map_or(sk, |(a, _)| a)
}
pub fn parse_bool_filter(v: &str) -> Option<bool> {
    match v.trim().to_ascii_lowercase().as_str() {
        "true" | "1" => Some(true),
        "false" | "0" => Some(false),
        _ => None,
    }
}
pub fn normalize_visibility(v: &str) -> &'static str {
    if v.trim().eq_ignore_ascii_case(VISIBILITY_PUBLIC) {
        VISIBILITY_PUBLIC
    } else {
        VISIBILITY_PRIVATE
    }
}
pub fn password_hash_prefix(hash: OptS<'_>) -> String {
    hash.filter(|s| !s.is_empty())
        .map_or_else(String::new, |s| {
            hex::encode(&Sha256::digest(s.as_bytes())[..8])
        })
}
pub(crate) fn encode_th(raw: Option<&[u8]>) -> String {
    raw.filter(|b| !b.is_empty())
        .map_or_else(String::new, |b| BASE64_STD.encode(b))
}
pub(crate) async fn hash_hex_async(data: Bytes) -> Res<(String, String)> {
    if data.len() > 256 * 1024 {
        tokio::task::spawn_blocking(move || hash_hex(&data))
            .await
            .map_err(ierr("HASH_ERROR"))
    } else {
        Ok(hash_hex(&data))
    }
}
pub(crate) fn hash_hex(b: &[u8]) -> (String, String) {
    (hex::encode(Sha256::digest(b)), hex::encode(Md5::digest(b)))
}
pub fn quarantine_key(key: &str) -> String {
    let c = key.trim_start_matches('/');
    if c.starts_with(QUARANTINE_PREFIX) {
        c.into()
    } else {
        format!("{QUARANTINE_PREFIX}{c}")
    }
}
pub fn build_delivery_url(base: &str, sk: &str, ext: &str, thumb: bool) -> String {
    format!(
        "{base}/i/{sk}{}{ext}{}",
        str_if(!ext.is_empty(), "."),
        str_if(thumb, "?thumb=1")
    )
}
pub(crate) fn signed_url(
    b: &str,
    sg: Option<&URLSigner>,
    sk: &str,
    ext: &str,
    pv: bool,
    th: bool,
) -> String {
    let Some(s) = sg.filter(|_| pv) else {
        return build_delivery_url(b, sk, ext, th);
    };
    let (exp, sig) = s.sign_private_url(sk, Utc::now() + Duration::seconds(3600));
    format!(
        "{b}/i/private/{sk}{}{ext}?exp={exp}&sig={sig}{}",
        str_if(!ext.is_empty(), "."),
        str_if(th, "&thumb=1")
    )
}
fn fill_links(base: &str, sg: Option<&URLSigner>, d: &mut PhotoDTO) {
    let full = build_delivery_url(base, &d.short_key, &d.ext, false);
    let th = if d.thumb_key.is_empty() {
        full.clone()
    } else {
        format!("{full}?thumb=1")
    };
    let alt = str_or(&d.title, str_or(&d.original_name, &d.short_key));
    let html_alt = escape_html_attr(alt);
    let md_alt = escape_markdown_alt(alt);
    (d.url, d.thumbnail_url) = (full.clone(), th.clone());
    d.links = PhotoLinks {
        markdown: format!("![{md_alt}]({full})"),
        markdown_with_link: format!("[![{md_alt}]({th})]({full})"),
        html: format!(r#"<img src="{full}" alt="{html_alt}" />"#),
        bbcode: format!("[img]{full}[/img]"),
        url: full,
        thumbnail_url: th,
    };
    if let Some(s) = sg.filter(|_| d.visibility == VISIBILITY_PRIVATE) {
        d.url = signed_url(base, Some(s), &d.short_key, &d.ext, true, false);
        d.thumbnail_url = if d.thumb_key.is_empty() {
            d.url.clone()
        } else {
            format!("{}&thumb=1", d.url)
        };
    }
}
pub fn sanitize_public_exif(raw: Option<Value>) -> Value {
    match raw {
        Some(Value::Object(src)) => Value::Object(omi_media::exif::sanitize_public_exif(&src)),
        _ => json!({}),
    }
}

pub(crate) fn mk_blob(
    sid: String,
    (sha, md5): (String, String),
    (obj, thumb): (String, String),
    (sz, w, h): (i64, i32, i32),
    (mime, ext): (String, String),
    (th, ph): (Vec<u8>, Option<i64>),
    now: Ts,
) -> FileBlob {
    FileBlob {
        id: String::new(),
        storage_id: sid,
        sha256: sha,
        md5,
        object_key: obj,
        thumb_key: thumb,
        size_bytes: sz,
        width: w,
        height: h,
        mime_type: mime,
        ext,
        thumbhash: th,
        phash: ph,
        ref_count: 1,
        status: "active".into(),
        created_at: now,
    }
}
pub(crate) async fn put_blob(
    (db, drv, st): (&PgPool, &Drv, &Storage),
    data: Bytes,
    (mime, ext): (String, String),
    (w, h, th, ph, tb): BlobDims,
    (nm, uid, now): (&str, &str, Ts),
) -> Res<(FileBlob, KeyReservation)> {
    let sz = data.len() as i64;
    let (sha, md5) = hash_hex_async(data.clone()).await?;
    let (key, res) = reserve_key((db, drv, st), (&sha, &md5), (nm, uid, &ext), now).await?;
    let (main_res, thumb) = tokio::join!(
        drv.put(&key, data, &mime),
        put_thumb(drv, st.enable_thumbnail, &key, tb),
    );
    if let Err(err) = main_res {
        if !thumb.is_empty() {
            let _ = drv.delete(&thumb).await;
        }
        res.release_lease_best_effort(db).await;
        return Err(storage_put_err(err));
    }
    Ok((
        mk_blob(
            st.id.clone(),
            (sha, md5),
            (key, thumb),
            (sz, w, h),
            (mime, ext),
            (th, ph),
            now,
        ),
        res,
    ))
}
pub(crate) fn dto_from_blob(
    base: &str,
    sg: Option<&URLSigner>,
    pid: Uuid,
    b: &FileBlob,
    r: &RouteInsert,
) -> PhotoDTO {
    let mut dto = PhotoDTO {
        id: pid.to_string(),
        short_key: r.short_key.clone(),
        blob_id: b.id.clone(),
        storage_id: b.storage_id.clone(),
        user_id: r.user_id.map(|u| u.to_string()),
        group_id: r.group_id.to_string(),
        original_name: r.orig_name.clone(),
        visibility: r.visibility.clone(),
        scan_status: r.scan_status.into(),
        detail_tier: DETAIL_TIER_HOT.into(),
        object_key: b.object_key.clone(),
        thumb_key: b.thumb_key.clone(),
        size_bytes: b.size_bytes,
        width: b.width,
        height: b.height,
        mime_type: b.mime_type.clone(),
        ext: b.ext.clone(),
        sha256: b.sha256.clone(),
        md5: b.md5.clone(),
        thumbhash: encode_th((!b.thumbhash.is_empty()).then_some(&b.thumbhash)),
        phash: b.phash,
        raw_exif: Some(r.raw_exif.clone().unwrap_or_else(|| json!({}))),
        expires_at: r.expires_at,
        created_at: r.now,
        ..Default::default()
    };
    fill_links(base, sg, &mut dto);
    dto
}

pub(crate) fn owner_summary(
    b: &str,
    id: &str,
    un: &str,
    nk: &str,
    ak: &str,
) -> (PublicUserSummary, String) {
    let av = opt_url(b, ak);
    let s = PublicUserSummary {
        id: id.into(),
        username: un.into(),
        nickname: nk.into(),
        avatar_key: ak.into(),
        avatar_url: av.clone(),
    };
    (s, av)
}
pub(crate) fn set_album_owner(al: &mut Album, o: PublicUserSummary) {
    (al.username, al.owner_username, al.owner) = (o.username.clone(), o.username.clone(), Some(o));
}
pub(crate) fn apply_cover(
    b: &str,
    sg: Option<&URLSigner>,
    al: &mut Album,
    (k, v, e, t): (&str, &str, &str, Option<&[u8]>),
) {
    if !k.is_empty() {
        al.cover_url = signed_url(b, sg, k, e, v == VISIBILITY_PRIVATE, true);
        al.cover_thumbhash = encode_th(t);
    }
}
pub(crate) fn album_cover_join(pub_o: bool, pass_o: bool) -> String {
    let (pa, pu) = (
        str_if(pass_o, " AND pr.scan_status = 'passed'"),
        str_if(pub_o, " AND pr.visibility = 'public'"),
    );
    format!(
        " LEFT JOIN photo_routes pr ON pr.id = a.cover_photo_id AND pr.user_id = a.user_id AND pr.is_deleted = false{pa}{pu} AND EXISTS (SELECT 1 FROM album_photos cap WHERE cap.album_id = a.id AND cap.photo_id = pr.id) LEFT JOIN file_blobs fb ON fb.id = pr.blob_id"
    )
}
pub(crate) fn scan_photo(r: &Row, (_, b, sg, san): PhotoCtx<'_>) -> (PhotoDTO, bool) {
    let th: Option<Vec<u8>> = r.get(27);
    let mut dto = from_row!(PhotoDTO, r, 0; id, short_key, blob_id, storage_id, user_id, group_id, original_name, title, description, ai_description, visibility, scan_status, detail_tier, object_key, thumb_key, size_bytes, width, height, mime_type, ext, sha256, md5, phash, raw_exif, expires_at, created_at; thumbhash: encode_th(th.as_deref()), tags: Vec::new(), url: String::new(), thumbnail_url: String::new(), links: PhotoLinks::default());
    if san {
        dto.raw_exif = Some(sanitize_public_exif(dto.raw_exif.take()));
    }
    fill_links(b, sg, &mut dto);
    (dto, r.get(26))
}
pub(crate) fn album_base(r: &Row) -> Album {
    from_row!(Album, r, 0; id, user_id, name, intro, cover_photo_id, is_public, has_password, photo_count, created_at, updated_at; username: String::new(), cover_url: String::new(), cover_thumbhash: String::new(), likes_count: 0, liked: false, owner: None, owner_username: String::new())
}
pub(crate) fn scan_album(
    r: &Row,
    b: &str,
    sg: Option<&URLSigner>,
    (vis, own): (bool, bool),
) -> Album {
    let mut al = album_base(r);
    let (cv, i): (String, usize) = if vis {
        (r.get(11), 12)
    } else {
        (VISIBILITY_PUBLIC.into(), 11)
    };
    let (ck, ce, ct): (String, String, Option<Vec<u8>>) = (r.get(10), r.get(i), r.get(i + 1));
    apply_cover(b, sg, &mut al, (&ck, &cv, &ce, ct.as_deref()));
    if own {
        let (un, nk, av) = row_get!(r, i + 2; String, String, String);
        let o = owner_summary(b, &al.user_id, &un, &nk, &av).0;
        set_album_owner(&mut al, o);
    }
    al
}

pub(crate) async fn load_photo_tags(
    db: &PgPool,
    ids: &[String],
) -> Res<HashMap<String, Vec<String>>> {
    let mut out: HashMap<String, Vec<String>> = HashMap::with_capacity(ids.len());
    ret_if!(ids.is_empty(), Ok(out));
    let q = "SELECT tg.target_id::text, t.name FROM taggables tg JOIN tags t ON t.id = tg.tag_id WHERE tg.target_type = 'photo' AND tg.target_id = ANY($1) ORDER BY t.name ASC";
    for r in sql!(all db, q, req_us(ids, "photo_id")?)? {
        out.entry(r.get(0)).or_default().push(r.get(1));
    }
    Ok(out)
}
pub(crate) async fn hydrate_photos<T>(
    (db, b, sg, san): PhotoCtx<'_>,
    items: &mut [T],
    miss: &[String],
    tags: bool,
    mut get: impl FnMut(&mut T) -> &mut PhotoDTO,
) {
    let mut rem = sort_dedup(
        miss.iter()
            .filter_map(|s| Uuid::parse_str(s).ok())
            .collect(),
    );
    let tids: Vec<_> = if tags {
        items.iter_mut().map(|i| get(i).id.clone()).collect()
    } else {
        vec![]
    };
    let cfut = async {
        let mut m: HashMap<Uuid, ColdDetail> = HashMap::new();
        if rem.is_empty() {
            return m;
        }
        let Ok(c) = db.get().await else {
            return m;
        };
        for src in [
            "ducklake_catalog.read_photo_details_by_ids($1)",
            "v_photo_details WHERE photo_id = ANY($1)",
        ] {
            if rem.is_empty() {
                break;
            }
            let q = format!(
                "SELECT photo_id, COALESCE(original_name,''), COALESCE(title,''), COALESCE(description,''), COALESCE(ai_description,''), COALESCE(raw_exif,'{{}}'::jsonb) FROM {src}"
            );
            if let Ok(rows) = c.q_all(&q, &[&rem]).await {
                for r in rows {
                    m.insert(
                        r.get(0),
                        row_get!(r, 1; String, String, String, String, Option<Value>),
                    );
                }
                rem.retain(|id| !m.contains_key(id));
            }
        }
        m
    };
    let tfut = async {
        if tids.is_empty() {
            HashMap::new()
        } else {
            load_photo_tags(db, &tids).await.unwrap_or_default()
        }
    };
    let (mut cold, mut tmap) = tokio::join!(cfut, tfut);
    ret_if!(cold.is_empty() && tmap.is_empty());
    for item in items.iter_mut() {
        let d = get(item);
        if let Ok(u) = Uuid::parse_str(&d.id)
            && let Some((on, ti, de, ai, ex)) = cold.remove(&u)
        {
            (d.original_name, d.title, d.description, d.ai_description) = (on, ti, de, ai);
            d.raw_exif = Some(if san {
                sanitize_public_exif(ex)
            } else {
                ex.unwrap_or_else(|| json!({}))
            });
            fill_links(b, sg, d);
        }
        if let Some(ts) = tmap.remove(&d.id) {
            d.tags = ts;
        }
    }
}
pub(crate) async fn list_album_photos(
    ctx: PhotoCtx<'_>,
    aid: &str,
    pg: (i64, i64),
) -> Page<PhotoDTO> {
    let mut p = SqlParams::new();
    p.push_raw("pr.is_deleted = false");
    p.push(|i| format!("ap.album_id = ${i}"), req_u(aid, "album_id")?);
    if ctx.3 {
        p.push_raw(
            "pr.scan_status = 'passed' AND (pr.expires_at IS NULL OR pr.expires_at > now())",
        );
    }
    let fw = format!(
        "album_photos ap JOIN photo_routes pr ON pr.id = ap.photo_id JOIN file_blobs fb ON fb.id = pr.blob_id LEFT JOIN photo_details_hot pd ON pd.photo_id = pr.id {}",
        p.where_sql()
    );
    let q = (
        &*fw,
        PHOTO_LIST_COLS,
        "ap.sort_order ASC, ap.created_at DESC",
    );
    paged_photos(
        ctx,
        q,
        &mut p,
        (pg.0, pg.1, 20),
        (false, false),
        |d, _| d,
        |d| d,
    )
    .await
}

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

pub(crate) async fn assign_group_tx(tx: &Tx<'_>, uid: Uuid, gid: Option<Uuid>) -> Res {
    sql!(exec tx, ASSIGN_GRP_Q, uid, gid)?;
    Ok(())
}
/// CE-B8: Debits/refunds quota under `users FOR UPDATE`, checking active status & capacity in 1 SELECT.
pub(crate) async fn debit_quota_tx(tx: &Tx<'_>, uid: Uuid, delta: i64) -> Res {
    let q =
        format!("SELECT used_capacity, {USER_CAP_SQL}, status FROM users WHERE id = $1 FOR UPDATE");
    let (used, cap, st) = row_get!(sql!(req tx, AppError::user_not_found, &q, uid)?; i64, i64, i16);
    ensure!(st == USER_STATUS_ACTIVE, AppError::account_frozen());
    ensure!(
        delta <= 0 || used.saturating_add(delta) <= cap,
        AppError::quota_exceeded()
    );
    if delta != 0 {
        sql!(exec tx, QUOTA_UPD_Q, uid, delta)?;
    }
    Ok(())
}
/// Decrement `tags.usage_count` for tag IDs whose `tags` rows are already locked in `id ASC` order.
pub(crate) async fn apply_dec_tags_unlocked_tx(tx: &Tx<'_>, tag_ids: &[Uuid]) -> Res {
    ret_if!(tag_ids.is_empty(), Ok(()));
    let mut counts: BTreeMap<Uuid, i32> = BTreeMap::new();
    for &tid in tag_ids {
        *counts.entry(tid).or_insert(0) += 1;
    }
    let (ids, decs): (Vec<Uuid>, Vec<i32>) = counts.into_iter().unzip();
    sql!(exec tx, DEC_TAGS_Q, ids, decs)?;
    Ok(())
}
/// CE-B4/CE-B10: Batch tag decrement following strict L9 (`tags ORDER BY id ASC FOR NO KEY UPDATE`).
pub(crate) async fn dec_tags_tx(tx: &Tx<'_>, tag_ids: &[Uuid]) -> Res {
    ret_if!(tag_ids.is_empty(), Ok(()));
    let ids = sort_dedup(tag_ids.to_vec());
    sql!(
        all tx,
        "SELECT id FROM tags WHERE id = ANY($1) ORDER BY id ASC FOR NO KEY UPDATE",
        ids
    )?;
    apply_dec_tags_unlocked_tx(tx, tag_ids).await
}
pub(crate) async fn ins_blob_tx(tx: &Tx<'_>, sid: Uuid, b: &FileBlob) -> Res<Uuid> {
    let th = (!b.thumbhash.is_empty()).then_some(b.thumbhash.as_slice());
    sql!(val tx, INS_BLOB_Q, sid, b.sha256, b.md5, b.object_key, b.thumb_key, b.size_bytes, b.width, b.height, b.mime_type, b.ext, th, b.phash)
}
/// Single-CTE insert into `photo_routes` + `photo_details_hot` (-1 DB round-trip per upload/enhance),
/// retrying `short_key` unique collisions (`23505`) via a savepoint (D1-02).
pub(crate) async fn ins_route_tx(tx: &mut Tx<'_>, bid: Uuid, r: &mut RouteInsert) -> Res<Uuid> {
    let def = json!({});
    let exif = r.raw_exif.as_ref().unwrap_or(&def);
    for attempt in 0..5 {
        let sp = tx.savepoint("ins_route_sk").await?;
        let res = sp
            .query_one_raw(
                INS_ROUTE_Q,
                &[
                    &r.short_key,
                    &bid,
                    &r.user_id,
                    &r.group_id,
                    &r.visibility,
                    &r.scan_status,
                    &r.expires_at,
                    &r.now,
                    &r.orig_name,
                    &r.title,
                    &exif,
                    &r.ip,
                    &r.ua,
                ],
            )
            .await;
        match res {
            Ok(row) => {
                sp.commit().await?;
                return Ok(row.get(0));
            }
            Err(e)
                if attempt < 4
                    && is_pg_unique(&e)
                    && pg_constraint_name(&e).contains("short_key") =>
            {
                sp.rollback().await?;
                r.short_key = crypto::random_alphanumeric(10)?;
            }
            Err(e) => {
                let _ = sp.rollback().await;
                return Err(e.into());
            }
        }
    }
    Err(AppError::internal(
        "SHORT_KEY_EXHAUSTED",
        "unable to allocate unique short_key after retries",
    ))
}
/// CE-B7 / DB Inv #11: Batch-refreshes `photo_count` & ensures `cover_photo_id` references a live member.
pub(crate) async fn refresh_albums_tx(tx: &Tx<'_>, aids: &[Uuid], cov: Option<Uuid>) -> Res {
    ret_if!(aids.is_empty(), Ok(()));
    const Q: &str = "WITH agg AS (\
        SELECT ap.album_id, COUNT(*)::int AS cnt, \
               BOOL_OR(a.cover_photo_id IS NOT NULL AND ap.photo_id = a.cover_photo_id) AS has_cur, \
               BOOL_OR($2::uuid IS NOT NULL AND ap.photo_id = $2) AS has_new, \
               (ARRAY_AGG(ap.photo_id ORDER BY ap.sort_order ASC, ap.created_at DESC))[1] AS first_pid \
        FROM albums a \
        JOIN album_photos ap ON ap.album_id = a.id \
        JOIN photo_routes pr ON pr.id = ap.photo_id \
        WHERE a.id = ANY($1) AND pr.is_deleted = false \
        GROUP BY ap.album_id\
    ) UPDATE albums a \
      SET photo_count = COALESCE(agg.cnt, 0), \
          cover_photo_id = CASE \
              WHEN COALESCE(agg.has_cur, false) THEN a.cover_photo_id \
              WHEN COALESCE(agg.has_new, false) THEN $2 \
              ELSE agg.first_pid \
          END, \
          updated_at = now() \
      FROM (SELECT DISTINCT id FROM unnest($1::uuid[]) AS x(id)) u \
      LEFT JOIN agg ON agg.album_id = u.id \
      WHERE a.id = u.id";
    sql!(exec tx, Q, aids, cov)?;
    Ok(())
}
/// Batch-decrements `file_blobs.ref_count` (caller holds L6 `ORDER BY id ASC FOR UPDATE` locks).
pub(crate) async fn release_blobs_tx(
    tx: &Tx<'_>,
    blobs: &[(Uuid, i32)],
) -> Res<Vec<OrphanBlobTarget>> {
    ret_if!(blobs.is_empty(), Ok(vec![]));
    let (ids, decs): (Vec<Uuid>, Vec<i32>) = blobs.iter().map(|&(id, d)| (id, d.max(1))).unzip();
    let rows = sql!(all tx, REL_BLOBS_Q, ids, decs)?;
    let map =
        |r: Row| from_row!(OrphanBlobTarget, &r, 1; blob_id, storage_id, object_key, thumb_key);
    Ok(rows
        .into_iter()
        .filter(|r| r.get::<_, i32>(0) == 0)
        .map(map)
        .collect())
}
/// D5-03/D5-04: Holds `object_key_lease` across storage deletion until `DEL_ORPHAN_Q` commits in the
/// same transaction, preventing deterministic-key upload ABA races and cross-blob thumbnail deletion.
pub(crate) async fn purge_orphan(
    db: &PgPool,
    sf: Option<&StorageFactory>,
    bid: Uuid,
    (sid, obj, th): (&str, &str, &str),
    strict: bool,
    lease: Option<GcLease>,
) -> Res {
    let sid_u = Uuid::parse_str(sid.trim()).ok();
    let mut skip_main_del = false;
    let lease = match (lease, sid_u) {
        (Some(l), _) => Some(l),
        (None, Some(s)) if !obj.is_empty() => match acquire_gc_lease(db, s, bid, obj).await? {
            Some(l) => Some(l),
            None => {
                let exists: bool =
                    sql!(val db, "SELECT EXISTS(SELECT 1 FROM file_blobs WHERE id = $1)", bid)?;
                ret_if!(!exists, Ok(()));
                if matches!(
                    sql!(val bool; db, OBJ_OTHER_REF_EXISTS_Q, s, obj, bid),
                    Ok(true)
                ) {
                    skip_main_del = true;
                    None
                } else {
                    return if strict {
                        Err(AppError::conflict(
                            "ORPHAN_GC_IN_PROGRESS",
                            "orphan object key lease is currently held",
                        ))
                    } else {
                        Ok(())
                    };
                }
            }
        },
        (None, _) => None,
    };
    if let Some(sf) = sf {
        if let Some(ref l) = lease
            && !l.is_owned(db).await
        {
            return if strict {
                Err(AppError::conflict(
                    "ORPHAN_GC_IN_PROGRESS",
                    "orphan object key lease expired before storage delete",
                ))
            } else {
                Ok(())
            };
        }
        let mut fail = None;
        match sf.for_storage_id_arc(sid).await {
            Ok((drv, _)) => {
                let mut keys: Vec<String> = Vec::with_capacity(3);
                if !skip_main_del && !obj.is_empty() {
                    keys.push(obj.to_owned());
                    let qk = quarantine_key(obj);
                    if !qk.is_empty() && qk != obj {
                        keys.push(qk);
                    }
                }
                if !th.is_empty() {
                    let can_del_th = match sid_u {
                        Some(s) => {
                            matches!(
                                sql!(val bool; db, THUMB_OTHER_REF_EXISTS_Q, s, th, bid),
                                Ok(false)
                            )
                        }
                        None => false,
                    };
                    if can_del_th {
                        keys.push(th.to_owned());
                    }
                }
                for k in &keys {
                    if let Err(de) = drv.delete(k).await
                        && !de.is_not_found()
                    {
                        fail = Some(AppError::internal(
                            "STORAGE_DELETE_ERROR",
                            format!("delete {k}: {de}"),
                        ));
                        break;
                    }
                }
            }
            Err(e) if e.status != 404 => fail = Some(e),
            Err(_) => {}
        }
        if let Some(e) = fail {
            if let Some(ref l) = lease {
                let _ = l.release(db).await;
            }
            warn!(blob_id = %bid, storage_id = %sid, err = %e, "orphan GC deferred due to storage error");
            return if strict { Err(e) } else { Ok(()) };
        }
    }
    let res = try_tx!(db, |tx| {
        sql!(exec tx, DEL_ORPHAN_Q, bid)?;
        if let Some(ref l) = lease {
            l.release(&tx).await?;
        }
        Ok(())
    });
    if strict {
        res?;
    }
    Ok(())
}
pub(crate) async fn enqueue_orphans_tx(
    q: Option<&QueueClient>,
    tx: &Tx<'_>,
    targets: &[OrphanBlobTarget],
) -> Res {
    let Some(q) = q.filter(|_| !targets.is_empty()) else {
        return Ok(());
    };
    for t in targets {
        enq_tx(
            q,
            tx,
            (QUEUE_DEFAULT, JOB_TYPE_DELETE_ORPHAN_BLOB),
            format!("delete_orphan_blob:{}", t.blob_id),
            None,
            t,
        )
        .await?;
    }
    Ok(())
}
pub(crate) async fn enqueue_orphans(q: Option<&QueueClient>, targets: &[OrphanBlobTarget]) -> Res {
    let Some(q) = q.filter(|_| !targets.is_empty()) else {
        return Ok(());
    };
    let k: Vec<_> = targets
        .iter()
        .map(|t| (t, format!("delete_orphan_blob:{}", t.blob_id)))
        .collect();
    q.enqueue_batch_keyed(QUEUE_DEFAULT, JOB_TYPE_DELETE_ORPHAN_BLOB, &k, None)
        .await?;
    Ok(())
}

fn idem_in_progress() -> AppError {
    AppError::conflict("IDEMPOTENCY_IN_PROGRESS", IDEM_INPROG_MSG)
}
fn decode_idem_row<T: DeserializeOwned>(
    r: &Row,
    expected_hash: &str,
    msg: &str,
) -> Res<Option<(T, i16)>> {
    let (hash, raw, status, http_status, active_lease) =
        row_get!(r; String, Option<Value>, String, i16, bool);
    match status.as_str() {
        "failed" => Ok(None),
        "in_flight" if !active_lease => Ok(None),
        "in_flight" => {
            ensure!(
                hash.trim() == expected_hash,
                AppError::conflict("IDEMPOTENCY_CONFLICT", msg)
            );
            Err(idem_in_progress())
        }
        "completed" => {
            ensure!(
                hash.trim() == expected_hash,
                AppError::conflict("IDEMPOTENCY_CONFLICT", msg)
            );
            let v = raw.ok_or_else(|| {
                AppError::internal(
                    "IDEMPOTENCY_REPLAY_UNSERIALIZABLE",
                    "completed idempotency key is missing response payload",
                )
            })?;
            let val = serde_json::from_value(v).map_err(|e| {
                AppError::internal(
                    "IDEMPOTENCY_REPLAY_UNSERIALIZABLE",
                    format!("corrupt idempotency replay payload: {e}"),
                )
            })?;
            Ok(Some((val, http_status)))
        }
        _ => Err(AppError::internal(
            "IDEMPOTENCY_REPLAY_UNSERIALIZABLE",
            "unexpected idempotency key status",
        )),
    }
}

impl IdemCtx {
    pub fn parse(
        sc: &'static str,
        act: impl Into<String>,
        k: Option<&str>,
        req: &Value,
        _now: Ts,
    ) -> Res<Option<Self>> {
        let Some(k) = k.map(str::trim).filter(|s| !s.is_empty()) else {
            return Ok(None);
        };
        chk(
            k.len() <= 192,
            "Idempotency-Key must be at most 192 characters",
        )?;
        let hash = crypto::sha256_hex(serde_json::to_string(req).unwrap_or_default().as_bytes());
        Ok(Some(Self {
            scope: sc,
            actor: act.into(),
            key: k.into(),
            hash,
        }))
    }
    pub fn lock_key_i64(&self) -> i64 {
        fnv1a_64(&format!(
            "omi:idem:{}:{}:{}",
            self.scope, self.actor, self.key
        ))
    }
    pub async fn peek_key(db: &impl DbExt, scope: &str, actor: &str, key: &str) -> Res<IdemPeek> {
        let k = key.trim();
        ret_if!(
            k.is_empty() || actor.trim().is_empty(),
            Ok(IdemPeek::Missing)
        );
        chk(
            k.len() <= 192,
            "Idempotency-Key must be at most 192 characters",
        )?;
        let Some(r) = sql!(opt db, IDEM_PEEK_Q, scope, actor.trim(), k)? else {
            return Ok(IdemPeek::Missing);
        };
        let (status, active_lease) = row_get!(r; String, bool);
        Ok(match status.as_str() {
            "completed" => IdemPeek::Completed,
            "in_flight" if active_lease => IdemPeek::InFlight,
            _ => IdemPeek::Missing,
        })
    }
    pub async fn peek(&self, db: &impl DbExt) -> Res<IdemPeek> {
        Self::peek_key(db, self.scope, &self.actor, &self.key).await
    }
    pub async fn lookup_with_status<T: DeserializeOwned>(
        &self,
        db: &impl DbExt,
        lock: bool,
        msg: &str,
    ) -> Res<Option<(T, i16)>> {
        let qs = if lock { IDEM_SEL_LK_Q } else { IDEM_SEL_Q };
        let Some(r) = sql!(opt db, qs, self.scope, self.actor, self.key)? else {
            return Ok(None);
        };
        decode_idem_row(&r, &self.hash, msg)
    }
    pub async fn lookup<T: DeserializeOwned>(
        &self,
        db: &impl DbExt,
        lock: bool,
        msg: &str,
    ) -> Res<Option<T>> {
        Ok(self
            .lookup_with_status(db, lock, msg)
            .await?
            .map(|(v, _)| v))
    }
    /// IDEM-02/03: Atomically claims an `in_flight` lease (with microsecond-jittered monotonic
    /// fencing) without holding a DB transaction across external I/O.
    pub async fn claim_in_flight<T: DeserializeOwned>(
        &self,
        db: &impl DbExt,
        lease_secs: i64,
        msg: &str,
    ) -> Res<IdemClaim<T>> {
        let secs = lease_secs.clamp(5, 3600);
        for _ in 0..3 {
            if let Some(ts) = sql!(
                opt_val Ts;
                db,
                IDEM_CLAIM_Q,
                self.scope,
                self.actor,
                self.key,
                self.hash,
                secs
            )? {
                return Ok(IdemClaim::Claimed(IdemLease(ts)));
            }
            if let Some((val, st)) = self.lookup_with_status::<T>(db, false, msg).await? {
                return Ok(IdemClaim::Replayed(val, st));
            }
        }
        Err(idem_in_progress())
    }
    pub async fn store_with_status(
        &self,
        db: &impl DbExt,
        val: &Value,
        http_status: i16,
        lease: Option<IdemLease>,
    ) -> Res {
        let st = http_status.clamp(100, 599);
        if let Some(IdemLease(ts)) = lease {
            let n = sql!(
                exec db,
                IDEM_COMPLETE_LEASE_Q,
                self.scope,
                self.actor,
                self.key,
                val,
                st,
                self.hash,
                ts
            )?;
            if n == 0 {
                if let Some(r) = sql!(opt db, IDEM_SEL_Q, self.scope, self.actor, self.key)? {
                    let h: String = r.get(0);
                    ensure!(
                        h.trim() == self.hash,
                        AppError::conflict("IDEMPOTENCY_CONFLICT", IDEM_DEF_MSG)
                    );
                }
                return Err(idem_in_progress());
            }
            return Ok(());
        }
        if sql!(exec db, IDEM_INS_Q, self.scope, self.actor, self.key, self.hash, val, st)? == 0
            && let Some(r) = sql!(opt db, IDEM_SEL_Q, self.scope, self.actor, self.key)?
        {
            let h: String = r.get(0);
            ensure!(
                h.trim() == self.hash,
                AppError::conflict("IDEMPOTENCY_CONFLICT", IDEM_DEF_MSG)
            );
            let row_st: String = r.get(2);
            let active_lease: bool = r.get(4);
            if row_st == "in_flight" && active_lease {
                return Err(idem_in_progress());
            }
        }
        Ok(())
    }
    pub async fn store(&self, db: &impl DbExt, val: &Value) -> Res {
        self.store_with_status(db, val, 200, None).await
    }
    pub async fn release_in_flight(&self, db: &impl DbExt, lease: IdemLease) {
        let _ = sql!(
            exec db,
            IDEM_REL_LEASE_Q,
            self.scope,
            self.actor,
            self.key,
            lease.0
        );
    }
    pub async fn refresh_response(&self, db: &impl DbExt, val: &Value) -> Res {
        sql!(
            exec db,
            IDEM_REFRESH_Q,
            self.scope,
            self.actor,
            self.key,
            val,
            self.hash
        )?;
        Ok(())
    }
    /// CE-C2: Locks `(scope, actor, key)` BEFORE `target_lock`, then checks existing replay/conflict.
    pub async fn lock_tx<T: DeserializeOwned>(
        id: Option<&Self>,
        tx: &Tx<'_>,
        target_key: i64,
        msg: &str,
    ) -> Res<Option<T>> {
        if let Some(ic) = id {
            xact_lock_key(tx, ic.lock_key_i64()).await?;
        }
        xact_lock_key(tx, target_key).await?;
        match id {
            Some(ic) => ic.lookup(tx, true, msg).await,
            None => Ok(None),
        }
    }
    pub async fn store_opt(id: Option<&Self>, db: &impl DbExt, val: &Value) -> Res {
        match id {
            Some(ic) => ic.store(db, val).await,
            None => Ok(()),
        }
    }
    pub async fn delete(&self, db: &impl DbExt) {
        let _ = sql!(exec db, IDEM_DROP_Q, self.scope, self.actor, self.key);
    }
    pub(crate) async fn begin(
        id: &Option<Self>,
        tx: &Tx<'_>,
        lk: &str,
        msg: &str,
    ) -> Res<Option<Value>> {
        Self::lock_tx(id.as_ref(), tx, fnv1a_64(lk), msg).await
    }
    pub(crate) async fn finish(id: &Option<Self>, tx: &Tx<'_>, val: &Value) -> Res {
        Self::store_opt(id.as_ref(), tx, val).await
    }
}

pub fn sniff_image_bytes(h: &[u8]) -> Option<(&'static str, &'static str)> {
    omi_media::sniff_image_format(h).map(|f| (f.mime(), f.ext()))
}
fn naming_rule_is_random(rule: &str) -> bool {
    let eff = if rule.trim().is_empty() {
        policy::DEFAULT_NAMING_RULE
    } else {
        rule
    };
    eff.contains("{uniqid}") || eff.contains("{str-random-16}")
}
pub async fn reserve_key(
    (db, drv, st): (&PgPool, &Drv, &Storage),
    (sha, md5): (&str, &str),
    (nm, uid, ext): (&str, &str, &str),
    now: Ts,
) -> Res<(String, KeyReservation)> {
    reserve_key_with_policy((db, drv, st), (sha, md5), (nm, uid, ext), now, false).await
}
pub async fn reserve_key_with_policy(
    (db, drv, st): (&PgPool, &Drv, &Storage),
    (sha, md5): (&str, &str),
    (nm, uid, ext): (&str, &str, &str),
    now: Ts,
    allow_filename: bool,
) -> Res<(String, KeyReservation)> {
    let nc = NamingContext {
        now: Some(now),
        sha256: sha.into(),
        md5: md5.into(),
        original_name: nm.into(),
        user_id: uid.into(),
        ext: ext.into(),
    };
    let eff_rule: std::borrow::Cow<'_, str> =
        if !allow_filename && st.naming_rule.contains("{filename}") {
            std::borrow::Cow::Owned(st.naming_rule.replace("{filename}", "{uniqid}"))
        } else {
            std::borrow::Cow::Borrowed(&st.naming_rule)
        };
    let base = policy::render_naming_rule(&eff_rule, &nc);
    let sid_u = Uuid::parse_str(st.id.trim()).ok();
    let is_random = naming_rule_is_random(&eff_rule);
    let mut cand = base.clone();
    let lease_token = if !is_random && sid_u.is_some() {
        crypto::random_hex(32)?
    } else {
        String::new()
    };
    for _ in 0..12 {
        let claim = format!("{}\0{cand}", st.id);
        if lock_m(&ACTIVE_KEYS).insert(claim.clone()) {
            if is_random {
                return Ok((
                    cand.clone(),
                    KeyReservation {
                        claim,
                        storage_id: sid_u,
                        object_key: cand,
                        lease_key: String::new(),
                        lease_token: String::new(),
                        has_pg_lease: false,
                    },
                ));
            }
            let lease_key = crypto::sha256_hex(cand.as_bytes());
            let leased = match sid_u {
                Some(s) => {
                    sql!(
                        exec db,
                        OBJ_LEASE_ACQ_Q,
                        OBJ_LEASE_SCOPE,
                        s,
                        lease_key,
                        lease_token,
                        cand
                    )? > 0
                }
                None => true,
            };
            if leased {
                match drv.stat(&cand).await {
                    Err(e) if e.is_not_found() => {
                        return Ok((
                            cand.clone(),
                            KeyReservation {
                                claim,
                                storage_id: sid_u,
                                object_key: cand,
                                lease_key,
                                lease_token,
                                has_pg_lease: sid_u.is_some(),
                            },
                        ));
                    }
                    Ok(_) => {}
                    Err(e) => {
                        if let Some(s) = sid_u {
                            let _ = sql!(
                                exec db,
                                OBJ_LEASE_REL_Q,
                                OBJ_LEASE_SCOPE,
                                s,
                                lease_key,
                                lease_token
                            );
                        }
                        lock_m(&ACTIVE_KEYS).remove(&claim);
                        return Err(storage_read_err(e));
                    }
                }
                if let Some(s) = sid_u {
                    let _ = sql!(
                        exec db,
                        OBJ_LEASE_REL_Q,
                        OBJ_LEASE_SCOPE,
                        s,
                        lease_key,
                        lease_token
                    );
                }
            }
            lock_m(&ACTIVE_KEYS).remove(&claim);
        }
        let sfx = crypto::random_hex(4)?;
        let dot = base
            .rfind('.')
            .filter(|&i| base[i..].len() > 1 && !base[i..].contains('/'));
        cand = match dot {
            Some(i) => format!("{}_{}{}", &base[..i], sfx, &base[i..]),
            None => format!("{base}_{sfx}"),
        };
    }
    Err(AppError::internal(
        "OBJECT_KEY_EXHAUSTED",
        "upload: unable to allocate unique object key after retries",
    ))
}
pub(crate) async fn put_thumb(drv: &Drv, en: bool, obj: &str, bytes: Bytes) -> String {
    ret_if!(!en || bytes.is_empty(), String::new());
    let (mime, ext) = sniff_image_bytes(&bytes).unwrap_or(("image/webp", "webp"));
    let key = policy::thumbnail_key(obj, ext);
    if let Err(err) = drv.put(&key, bytes, mime).await {
        warn!(key = %key, err = %err, "failed uploading thumbnail, continuing with main object");
        return String::new();
    }
    key
}
pub(crate) async fn del_keys(drv: &Drv, keys: &[&str]) {
    for k in keys.iter().filter(|k| !k.is_empty()) {
        let _ = drv.delete(k).await;
    }
}
pub(crate) async fn read_obj(drv: &Drv, obj: &str, quar: bool, limit: usize) -> Res<Vec<u8>> {
    let qk = quarantine_key(obj);
    let prim = if quar { qk.as_str() } else { obj };
    let got = match drv.get(prim).await {
        Ok(p) => Ok(p),
        Err(_) if prim != obj => drv.get(obj).await,
        Err(e) => Err(e),
    };
    let (st, _) = match got {
        Ok(p) => p,
        Err(e) if !quar && e.is_not_found() => return Err(AppError::photo_not_found()),
        Err(e) => return Err(storage_read_err(e)),
    };
    let bytes = collect_stream_strict(st, limit)
        .await
        .map_err(|e| match e {
            StorageError::TooLarge { .. } => AppError::file_too_large(),
            other => storage_read_err(other),
        })?;
    Ok(Vec::from(bytes))
}
pub(crate) async fn read_storage(
    sf: &StorageFactory,
    sid: &str,
    obj: &str,
    lim: usize,
) -> Res<(Vec<u8>, Arc<Drv>, Arc<Storage>)> {
    let (drv, st) = sf.for_storage_id_arc(sid).await?;
    Ok((read_obj(drv.as_ref(), obj, false, lim).await?, drv, st))
}
pub(crate) async fn inv_photo_caches(
    st: Option<&SettingsStore>,
    cc: Option<&CloudCache>,
    ps: Option<&crate::photo::PhotoService>,
    sk: &str,
) {
    let clean = strip_short_key_ext(sk.trim());
    ret_if!(clean.is_empty());
    // CE-G1: evict delivery_cache BEFORE cloud_cache.
    if let Some(p) = ps {
        p.invalidate_delivery(&[clean.into()]).await;
    } else if let Some(s) = st {
        s.notify(&format!("photo:{clean}")).await;
    }
    if let Some(c) = cc {
        let _ = c.invalidate_photo_async(clean).await;
    }
}
pub fn decode_string_slice_value(val: &Value) -> Vec<String> {
    val.as_array()
        .and_then(|arr| arr.iter().map(|v| v.as_str().map(str::to_owned)).collect())
        .unwrap_or_default()
}
