use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::future::Future;
use std::io;
use std::ops::{Deref, DerefMut};
#[cfg(any(test, feature = "test-utils"))]
use std::panic::AssertUnwindSafe;
use std::path::Path;
use std::pin::Pin;
use std::str::FromStr;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, RwLock, RwLockReadGuard, RwLockWriteGuard};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use deadpool_postgres::{
    Manager, ManagerConfig, Pool, PoolError, RecyclingMethod, Runtime, Timeouts,
};
#[cfg(any(test, feature = "test-utils"))]
use futures_util::FutureExt;
use rustls::client::danger::{
    HandshakeSignatureValid as Hsv, ServerCertVerified as Scv, ServerCertVerifier,
};
use rustls::{ClientConfig, DigitallySignedStruct as Sig, RootCertStore, SignatureScheme};
use rustls_pki_types::{CertificateDer as Cert, ServerName, UnixTime};
use serde_json::json;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::sync::{Notify, mpsc};
use tokio_postgres::tls::{ChannelBinding, MakeTlsConnect, TlsConnect, TlsStream};
use tokio_postgres::types::{FromSqlOwned, ToSql};
use tokio_postgres::{AsyncMessage, Client as RawClient, Error as PgErr, Row};
use tokio_rustls::TlsConnector;
use tokio_util::sync::CancellationToken;
use tracing::warn;
use url::Url;
use uuid::Uuid;

use crate::crypto::{self, Cipher};
use crate::model::AppError;

pub const MIN_SUPPORTED_PG_VERSION_NUM: i32 = 180_000;
pub const DEFAULT_TEST_DATABASE_URL: &str =
    "postgres://omi:omi_test_pass@127.0.0.1:55432/omi_test?sslmode=disable";

static NEXT_POOL_ID: AtomicU64 = AtomicU64::new(1);

#[derive(Clone)]
pub struct PgPool {
    inner: Pool,
    id: u64,
}
crate::impl_opaque_debug!(PgPool, id);

impl PgPool {
    fn wrap(inner: Pool) -> Self {
        Self {
            inner,
            id: NEXT_POOL_ID.fetch_add(1, Ordering::Relaxed),
        }
    }
    #[inline]
    pub fn pool_id(&self) -> u64 {
        self.id
    }
}
impl Deref for PgPool {
    type Target = Pool;
    #[inline]
    fn deref(&self) -> &Pool {
        &self.inner
    }
}

pub use deadpool_postgres::GenericClient as PgGenericClient;
pub type PgClient = deadpool_postgres::Client;
pub type PgTx<'a> = deadpool_postgres::Transaction<'a>;
pub type DbResult<T = ()> = Result<T, AppError>;
pub type SqlArgs<'a> = &'a [&'a (dyn ToSql + Sync)];
pub type ProgressCallback = Arc<dyn Fn(&str, i32, &str) + Send + Sync>;

type Res<T = ()> = Result<T, DbError>;
type Ts = DateTime<Utc>;
type Nf = fn() -> AppError;
type PRes<T> = Poll<io::Result<T>>;
type VRes<T> = Result<T, rustls::Error>;

const MAX_CACHED_STATEMENTS: usize = 2048;
#[cfg(any(test, feature = "test-utils"))]
static TEST_DB_SEQ: AtomicU64 = AtomicU64::new(1);

pub(crate) fn redact_secret(s: &str) -> &'static str {
    if s.is_empty() { "" } else { "[REDACTED]" }
}
pub(crate) fn env_u64(k: &str, d: u64) -> u64 {
    crate::config::env_u64(k, d)
}
#[inline]
pub fn lock_m<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}
#[inline]
pub fn read_rw<T>(rw: &RwLock<T>) -> RwLockReadGuard<'_, T> {
    rw.read().unwrap_or_else(|p| p.into_inner())
}
#[inline]
pub fn write_rw<T>(rw: &RwLock<T>) -> RwLockWriteGuard<'_, T> {
    rw.write().unwrap_or_else(|p| p.into_inner())
}
fn slow_ms() -> u64 {
    static MS: LazyLock<u64> = LazyLock::new(|| env_u64("OMI_SLOW_QUERY_MS", 250));
    *MS
}

fn slow_timer() -> Option<(Instant, u64)> {
    let lim = slow_ms();
    (lim > 0).then(|| (Instant::now(), lim))
}
fn log_slow(op: &'static str, sql: &str, t0: Option<(Instant, u64)>) {
    if let Some((t, lim)) = t0 {
        let ms = t.elapsed().as_millis();
        if ms >= u128::from(lim) {
            warn!(op, elapsed_ms = %ms, sql = %truncate_utf8(sql, 160), "slow database query");
        }
    }
}

#[expect(
    async_fn_in_trait,
    reason = "internal trait only; Send/Sync bounds are checked at call sites"
)]
pub trait DbExt {
    async fn q_opt(&self, sql: &str, p: SqlArgs<'_>) -> DbResult<Option<Row>>;
    async fn q_one(&self, sql: &str, p: SqlArgs<'_>) -> DbResult<Row>;
    async fn q_all(&self, sql: &str, p: SqlArgs<'_>) -> DbResult<Vec<Row>>;
    async fn q_exec(&self, sql: &str, p: SqlArgs<'_>) -> DbResult<u64>;
    async fn q_uncached_opt(&self, sql: &str, p: SqlArgs<'_>) -> DbResult<Option<Row>>;
    async fn q_uncached_one(&self, sql: &str, p: SqlArgs<'_>) -> DbResult<Row>;
    async fn q_uncached_all(&self, sql: &str, p: SqlArgs<'_>) -> DbResult<Vec<Row>>;
    async fn q_uncached_exec(&self, sql: &str, p: SqlArgs<'_>) -> DbResult<u64>;
    async fn q_req(&self, s: &str, p: SqlArgs<'_>, nf: Nf) -> DbResult<Row> {
        self.q_opt(s, p).await?.ok_or_else(nf)
    }
    async fn q_val<T: FromSqlOwned>(&self, s: &str, p: SqlArgs<'_>) -> DbResult<T> {
        self.q_one(s, p).await?.try_get(0).map_err(Into::into)
    }
    async fn q_uncached_val<T: FromSqlOwned>(&self, s: &str, p: SqlArgs<'_>) -> DbResult<T> {
        self.q_uncached_one(s, p)
            .await?
            .try_get(0)
            .map_err(Into::into)
    }
    async fn q_req_val<T: FromSqlOwned>(&self, s: &str, p: SqlArgs<'_>, nf: Nf) -> DbResult<T> {
        self.q_req(s, p, nf).await?.try_get(0).map_err(Into::into)
    }
    async fn q_opt_val<T: FromSqlOwned>(&self, s: &str, p: SqlArgs<'_>) -> DbResult<Option<T>> {
        self.q_opt(s, p)
            .await?
            .map(|r| r.try_get(0))
            .transpose()
            .map_err(Into::into)
    }
    async fn q_col<T: FromSqlOwned>(&self, s: &str, p: SqlArgs<'_>) -> DbResult<Vec<T>> {
        self.q_all(s, p)
            .await?
            .into_iter()
            .map(|r| r.try_get(0).map_err(Into::into))
            .collect()
    }
    async fn q_exec_req(&self, s: &str, p: SqlArgs<'_>, nf: Nf) -> DbResult {
        (self.q_exec(s, p).await? > 0).then_some(()).ok_or_else(nf)
    }
}

macro_rules! impl_db_ext {
    (@c $s:expr, $op:literal, $m:ident, $sql:expr, $p:expr) => {{
        let t0 = slow_timer();
        if $s.statement_cache.size() >= MAX_CACHED_STATEMENTS { $s.statement_cache.clear(); }
        let res = $s.$m(&$s.prepare_cached($sql).await?, $p).await;
        log_slow($op, $sql, t0);
        Ok(res?)
    }};
    (@u $s:expr, $op:literal, $m:ident, $sql:expr, $p:expr) => {{
        let t0 = slow_timer();
        let res = $s.$m($sql, $p).await;
        log_slow($op, $sql, t0);
        Ok(res?)
    }};
    (@pool $ty:ty) => { impl DbExt for $ty {
        async fn q_opt(&self, s: &str, p: SqlArgs<'_>) -> DbResult<Option<Row>> { self.get().await?.q_opt(s, p).await }
        async fn q_one(&self, s: &str, p: SqlArgs<'_>) -> DbResult<Row> { self.get().await?.q_one(s, p).await }
        async fn q_all(&self, s: &str, p: SqlArgs<'_>) -> DbResult<Vec<Row>> { self.get().await?.q_all(s, p).await }
        async fn q_exec(&self, s: &str, p: SqlArgs<'_>) -> DbResult<u64> { self.get().await?.q_exec(s, p).await }
        async fn q_uncached_opt(&self, s: &str, p: SqlArgs<'_>) -> DbResult<Option<Row>> { self.get().await?.q_uncached_opt(s, p).await }
        async fn q_uncached_one(&self, s: &str, p: SqlArgs<'_>) -> DbResult<Row> { self.get().await?.q_uncached_one(s, p).await }
        async fn q_uncached_all(&self, s: &str, p: SqlArgs<'_>) -> DbResult<Vec<Row>> { self.get().await?.q_uncached_all(s, p).await }
        async fn q_uncached_exec(&self, s: &str, p: SqlArgs<'_>) -> DbResult<u64> { self.get().await?.q_uncached_exec(s, p).await }
    }};
    ($($ty:ty),+) => {$( impl DbExt for $ty {
        async fn q_opt(&self, s: &str, p: SqlArgs<'_>) -> DbResult<Option<Row>> { impl_db_ext!(@c self, "query_opt", query_opt, s, p) }
        async fn q_one(&self, s: &str, p: SqlArgs<'_>) -> DbResult<Row> { impl_db_ext!(@c self, "query_one", query_one, s, p) }
        async fn q_all(&self, s: &str, p: SqlArgs<'_>) -> DbResult<Vec<Row>> { impl_db_ext!(@c self, "query", query, s, p) }
        async fn q_exec(&self, s: &str, p: SqlArgs<'_>) -> DbResult<u64> { impl_db_ext!(@c self, "execute", execute, s, p) }
        async fn q_uncached_opt(&self, s: &str, p: SqlArgs<'_>) -> DbResult<Option<Row>> { impl_db_ext!(@u self, "query_opt", query_opt, s, p) }
        async fn q_uncached_one(&self, s: &str, p: SqlArgs<'_>) -> DbResult<Row> { impl_db_ext!(@u self, "query_one", query_one, s, p) }
        async fn q_uncached_all(&self, s: &str, p: SqlArgs<'_>) -> DbResult<Vec<Row>> { impl_db_ext!(@u self, "query", query, s, p) }
        async fn q_uncached_exec(&self, s: &str, p: SqlArgs<'_>) -> DbResult<u64> { impl_db_ext!(@u self, "execute", execute, s, p) }
    })+};
}
impl_db_ext!(@pool PgPool);
impl_db_ext!(PgClient, PgTx<'_>);

macro_rules! migrations { ($($f:literal),+ $(,)?) => { &[$(($f, include_str!(concat!("../../../migrations/", $f)))),+] }; }
pub const MIGRATIONS: &[(&str, &str)] = migrations! {
    "0001_tier1_core.sql", "0002_tier2_partitioned.sql", "0003_tier3_telemetry.sql",
    "0004_ducklake_bootstrap.sql", "0005_invariants_check.sql", "0006_ducklake_detach_visibility.sql",
    "0007_relational_invariants_hardening.sql", "0008_ducklake_vectorized_readers.sql",
    "0009_idempotency_and_dedup_constraints.sql", "0010_orphan_timestamp.sql", "0011_verify_code_dispatch_state.sql",
    "0012_pages_placement.sql", "0013_perf_indexes_and_cleanup.sql", "0014_ducklake_fast_readers.sql",
    "0015_integrity_and_idempotency.sql",
    "0016_lsky_benchmark_features.sql",
};

crate::def_err! {
    pub enum DbError {
        #[error("db: PostgreSQL 18.0 or higher is required (detected PostgreSQL {major}, server_version_num={version_num})")]
        UnsupportedPgVersion { major: i32, version_num: i32 },
        #[error("db: pool error: {0}")] Pool(#[from] PoolError),
        #[error("db: postgres error: {0}")] Postgres(#[from] PgErr),
        #[error("db: crypto error: {0}")] Crypto(#[from] crypto::CryptoError),
        #[error("db: {0}")] Other(String),
    }
    from_str: [];
    to_app(e): {
        DbError::UnsupportedPgVersion { major, .. } => Self::unprocessable("UNSUPPORTED_PG_VERSION", format!("PostgreSQL 18.0 or higher is required (detected PostgreSQL {major})")),
        o => db_app_err(o.to_string()),
    }
}
fn db_err(m: impl std::fmt::Display) -> DbError {
    DbError::Other(m.to_string())
}
fn db_app_err(m: String) -> AppError {
    AppError::internal("DB_ERROR", m)
}
crate::impl_from_err!(AppError => db_app_err; PgErr, PoolError);

// ---- Shared Parsing, Hashing, Advisory Lock & Paginated Query Helpers ----

pub fn pg_constraint_name(e: &PgErr) -> &str {
    e.as_db_error().and_then(|d| d.constraint()).unwrap_or("")
}
pub fn pg_sqlstate(e: &PgErr) -> Option<&str> {
    e.as_db_error().map(|d| d.code().code())
}
pub fn is_unique_violation(e: &PgErr) -> bool {
    pg_sqlstate(e) == Some("23505")
}
pub fn parse_uuid_or(raw: &str, err: impl FnOnce() -> AppError) -> DbResult<Uuid> {
    Uuid::parse_str(raw.trim()).map_err(|_| err())
}
pub fn parse_uuid(raw: &str, f: &str) -> DbResult<Uuid> {
    parse_uuid_or(raw, || {
        AppError::validation_error(format!("malformed {f}: {raw:?}"))
    })
}
pub fn parse_optional_uuid(raw: Option<&str>) -> DbResult<Option<Uuid>> {
    let Some(s) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    let e = || AppError::validation_error(format!("invalid uuid: {s}"));
    parse_uuid_or(s, e).map(Some)
}
pub fn normalize_optional_uuid(raw: &str) -> DbResult<Option<Uuid>> {
    let t = raw.trim();
    if t.is_empty() || t.eq_ignore_ascii_case("undefined") || t.eq_ignore_ascii_case("null") {
        return Ok(None);
    }
    let e = || AppError::validation_error(format!("malformed uuid {t:?}"));
    parse_uuid_or(t, e).map(Some)
}
pub fn parse_uuids(ids: &[String], f: &str) -> DbResult<Vec<Uuid>> {
    let it = ids.iter().map(|s| s.trim()).filter(|s| !s.is_empty());
    it.map(|s| parse_uuid(s, f)).collect()
}
pub fn str_or<'a>(s: &'a str, fb: &'a str) -> &'a str {
    let t = s.trim();
    if t.is_empty() { fb } else { t }
}
pub fn nil_if_empty(s: &str) -> Option<String> {
    let t = s.trim();
    (!t.is_empty()).then(|| t.into())
}
pub fn dedup_clean_ids(ids: &[String]) -> Vec<String> {
    let mut seen = HashSet::with_capacity(ids.len());
    let mut out = Vec::with_capacity(ids.len());
    for t in ids.iter().map(|s| s.trim()).filter(|s| !s.is_empty()) {
        if seen.insert(t) {
            out.push(t.into());
        }
    }
    out
}
pub fn truncate_utf8(s: &str, max: usize) -> &str {
    if max == 0 || s.len() <= max {
        s
    } else {
        &s[..s.floor_char_boundary(max)]
    }
}
pub fn fnv1a_64(data: &[u8]) -> u64 {
    let step = |h: u64, &b: &u8| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3);
    data.iter().fold(0xcbf2_9ce4_8422_2325_u64, step)
}
pub fn quote_ident(s: &str) -> String {
    if !s.as_bytes().contains(&b'"') {
        return format!("\"{s}\"");
    }
    format!("\"{}\"", s.replace('"', "\"\""))
}
pub fn clamp_page(page: i64, per_page: i64, def_pp: i64, max_pp: i64) -> (i64, i64) {
    let pp = if per_page < 1 { def_pp } else { per_page };
    (page.max(1), if max_pp > 0 { pp.min(max_pp) } else { pp })
}

const ADV_LOCK_BATCH: &str =
    "SELECT pg_advisory_lock(k) FROM unnest($1::bigint[]) WITH ORDINALITY u(k, i) ORDER BY i";
const ADV_UNLOCK_ALL: &str = "SELECT pg_advisory_unlock_all()";

async fn release_session_locks(c: DiscardOnDrop) {
    let ul = tokio::time::timeout(Duration::from_secs(5), c.q_exec(ADV_UNLOCK_ALL, &[])).await;
    c.release_if_ok(ul.is_ok_and(|r| r.is_ok()));
}

/// Acquires ordered PostgreSQL session advisory locks on one pooled connection,
/// unlocks on exit, and discards the connection on drop/cancellation so a cancelled
/// future can never return a lock-holding connection to the pool.
pub async fn with_advisory_lock_keys<F: FnOnce() -> Fut, Fut: Future<Output = DbResult<T>>, T>(
    pool: &PgPool,
    keys: &[i64],
    f: F,
) -> DbResult<T> {
    if keys.is_empty() {
        return f().await;
    }
    let c = DiscardOnDrop::new(pool.get().await?);
    let res = match c.q_exec(ADV_LOCK_BATCH, &[&keys]).await {
        Ok(_) => f().await,
        Err(e) => Err(e),
    };
    release_session_locks(c).await;
    res
}
pub async fn with_advisory_lock_key<F: FnOnce() -> Fut, Fut: Future<Output = DbResult<T>>, T>(
    pool: &PgPool,
    key: i64,
    f: F,
) -> DbResult<T> {
    with_advisory_lock_keys(pool, &[key], f).await
}
pub async fn with_advisory_lock<F: FnOnce() -> Fut, Fut: Future<Output = DbResult<T>>, T>(
    pool: &PgPool,
    name: &str,
    f: F,
) -> DbResult<T> {
    with_advisory_lock_key(pool, fnv1a_64(name.as_bytes()) as i64, f).await
}
async fn try_advisory_exec<T, E, F, Fut>(
    pool: &PgPool,
    lk_sql: &str,
    args: SqlArgs<'_>,
    f: F,
) -> Result<Option<T>, E>
where
    E: From<AppError>,
    F: FnOnce() -> Fut,
    Fut: Future<Output = Result<T, E>>,
{
    let c = DiscardOnDrop::new(pool.get().await.map_err(AppError::from)?);
    if !c.q_val::<bool>(lk_sql, args).await? {
        c.release_if_ok(true);
        return Ok(None);
    }
    let res = f().await;
    release_session_locks(c).await;
    res.map(Some)
}
pub async fn try_with_advisory_lock_key<
    F: FnOnce() -> Fut,
    Fut: Future<Output = DbResult<T>>,
    T,
>(
    pool: &PgPool,
    key: i64,
    f: F,
) -> DbResult<Option<T>> {
    try_advisory_exec(pool, "SELECT pg_try_advisory_lock($1)", &[&key], f).await
}
pub async fn try_with_advisory_lock<F: FnOnce() -> Fut, Fut: Future<Output = DbResult<T>>, T>(
    pool: &PgPool,
    name: &str,
    f: F,
) -> DbResult<Option<T>> {
    try_with_advisory_lock_key(pool, fnv1a_64(name.as_bytes()) as i64, f).await
}
pub(crate) async fn try_advisory_with<T, E, F, Fut>(
    pool: &PgPool,
    key: &str,
    f: F,
) -> Result<Option<T>, E>
where
    E: From<AppError>,
    F: FnOnce() -> Fut,
    Fut: Future<Output = Result<T, E>>,
{
    const LK: &str = "SELECT pg_try_advisory_lock(hashtextextended($1, 0))";
    try_advisory_exec(pool, LK, &[&key], f).await
}

fn escape_like(s: &str) -> std::borrow::Cow<'_, str> {
    if !s.bytes().any(|b| matches!(b, b'\\' | b'%' | b'_')) {
        return std::borrow::Cow::Borrowed(s);
    }
    let mut out = String::with_capacity(s.len() + 4);
    for ch in s.chars() {
        if matches!(ch, '\\' | '%' | '_') {
            out.push('\\');
        }
        out.push(ch);
    }
    std::borrow::Cow::Owned(out)
}

#[derive(Default)]
pub struct SqlParams {
    conds: Vec<String>,
    params: Vec<Box<dyn ToSql + Sync + Send>>,
}
impl SqlParams {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn push_raw(&mut self, c: impl Into<String>) {
        self.conds.push(c.into());
    }
    pub fn push<T: ToSql + Sync + Send + 'static>(
        &mut self,
        mk: impl FnOnce(usize) -> String,
        v: T,
    ) {
        self.params.push(Box::new(v));
        self.conds.push(mk(self.params.len()));
    }
    pub fn push_nonempty(&mut self, val: &str, mk: impl FnOnce(usize) -> String) {
        if let Some(t) = nil_if_empty(val) {
            self.push(mk, t);
        }
    }
    pub fn push_like(&mut self, val: &str, mk: impl FnOnce(usize) -> String) {
        if let Some(t) = nil_if_empty(val) {
            self.push(mk, format!("%{}%", escape_like(&t)));
        }
    }
    pub fn where_sql(&self) -> String {
        if self.conds.is_empty() {
            String::new()
        } else {
            format!("WHERE {}", self.conds.join(" AND "))
        }
    }
    pub fn refs(&self) -> Vec<&(dyn ToSql + Sync)> {
        self.params
            .iter()
            .map(|b| b.as_ref() as &(dyn ToSql + Sync))
            .collect()
    }
    pub fn len(&self) -> usize {
        self.params.len()
    }
    pub fn is_empty(&self) -> bool {
        self.params.is_empty()
    }
}

#[expect(clippy::too_many_arguments)]
pub async fn paged_query_ok<T, F: FnMut(&Row) -> T>(
    pool: &PgPool,
    fw: &str,
    cols: &str,
    ord: &str,
    p: &mut SqlParams,
    page: i64,
    pp: i64,
    def_pp: i64,
    max_pp: i64,
    mut map: F,
) -> DbResult<(Vec<T>, i64)> {
    let (page, pp) = clamp_page(page, pp, def_pp, max_pp);
    let c = pool.get().await?;
    let csql = format!("SELECT COUNT(*) FROM {fw}");
    let base_len = p.params.len();
    p.params.push(Box::new(pp));
    p.params.push(Box::new((page - 1) * pp));
    let n = p.params.len();
    let sql = format!(
        "SELECT {cols} FROM {fw} ORDER BY {ord} LIMIT ${} OFFSET ${n}",
        n - 1
    );
    let refs = p.refs();
    let (total, rows) = tokio::try_join!(
        c.q_uncached_val::<i64>(&csql, &refs[..base_len]),
        c.q_uncached_all(&sql, &refs),
    )?;
    if total == 0 {
        return Ok((Vec::new(), 0));
    }
    Ok((rows.iter().map(&mut map).collect(), total))
}

crate::dto! {
    #[derive(Eq)] pub struct ProbeResult { pg_version: String, pg_version_num: i32, pg_major: i32, supported: bool, pg_duckdb_available: bool, pg_duckdb_installed: bool, pg_duckdb_version: String, ducklake_ready: bool, lakehouse_path: String, }
    #[derive(Eq)] pub struct MigrateResult { probe: ProbeResult, applied: Vec<String>, skipped: Vec<String>, ducklake_enabled: bool, }
    #[derive(Eq)] pub struct InvariantCheck { name: String, ok: bool, violations: i64, detail: String => str, }
    #[derive(Eq)] pub struct InvariantsReport { checked_at: Ts, ok: bool, total_violations: i64, checks: Vec<InvariantCheck>, }
}

#[derive(Clone, Default)]
pub struct MigrateOptions {
    pub enable_ducklake: bool,
    pub lakehouse_path: String,
    pub progress_fn: Option<ProgressCallback>,
}
crate::impl_opaque_debug!(MigrateOptions, enable_ducklake, lakehouse_path);

#[derive(Clone, Default)]
pub struct SeedParams {
    pub site_title: String,
    pub site_subtitle: String,
    pub site_url: String,
    pub data_dir: String,
    pub lakehouse_path: String,
    pub admin_username: String,
    pub admin_email: String,
    pub admin_password: String,
}
crate::impl_opaque_debug!(SeedParams, site_title, admin_username);

pub(crate) struct DiscardOnDrop(Option<PgClient>);
impl DiscardOnDrop {
    pub(crate) fn new(c: PgClient) -> Self {
        Self(Some(c))
    }
    pub(crate) fn release_if_ok(mut self, ok: bool) {
        if ok {
            let _ = self.0.take();
        }
    }
}
impl Deref for DiscardOnDrop {
    type Target = PgClient;
    fn deref(&self) -> &PgClient {
        self.0.as_ref().expect("active")
    }
}
impl DerefMut for DiscardOnDrop {
    fn deref_mut(&mut self) -> &mut PgClient {
        self.0.as_mut().expect("active")
    }
}
impl Drop for DiscardOnDrop {
    fn drop(&mut self) {
        if let Some(c) = self.0.take() {
            drop(deadpool_postgres::Object::take(c));
        }
    }
}

// ---- Pure-Rust Rustls PostgreSQL TLS Connector ----

trait PgIo: AsyncRead + AsyncWrite + Unpin {}
impl<S: AsyncRead + AsyncWrite + Unpin> PgIo for S {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PgSslMode {
    NoVerify,
    VerifyCa,
    VerifyFull,
}

#[derive(Debug)]
enum PgCertVerifier {
    NoVerify,
    VerifyCa(Arc<rustls::client::WebPkiServerVerifier>),
}
impl ServerCertVerifier for PgCertVerifier {
    fn verify_server_cert(
        &self,
        ee: &Cert<'_>,
        i: &[Cert<'_>],
        n: &ServerName<'_>,
        o: &[u8],
        t: UnixTime,
    ) -> VRes<Scv> {
        let Self::VerifyCa(v) = self else {
            return Ok(Scv::assertion());
        };
        use rustls::CertificateError as Ce;
        match v.verify_server_cert(ee, i, n, o, t) {
            Err(rustls::Error::InvalidCertificate(
                Ce::NotValidForName | Ce::NotValidForNameContext { .. },
            )) => Ok(Scv::assertion()),
            r => r,
        }
    }
    fn verify_tls12_signature(&self, m: &[u8], c: &Cert<'_>, d: &Sig) -> VRes<Hsv> {
        match self {
            Self::NoVerify => Ok(Hsv::assertion()),
            Self::VerifyCa(v) => v.verify_tls12_signature(m, c, d),
        }
    }
    fn verify_tls13_signature(&self, m: &[u8], c: &Cert<'_>, d: &Sig) -> VRes<Hsv> {
        match self {
            Self::NoVerify => Ok(Hsv::assertion()),
            Self::VerifyCa(v) => v.verify_tls13_signature(m, c, d),
        }
    }
    #[expect(
        deprecated,
        reason = "rustls 0.23.48 deprecated ring for lack of PQ; tracked for rustls 0.24"
    )]
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        match self {
            Self::NoVerify => rustls::crypto::ring::default_provider()
                .signature_verification_algorithms
                .supported_schemes(),
            Self::VerifyCa(v) => v.supported_verify_schemes(),
        }
    }
}

#[derive(Clone)]
struct PgRustlsMakeTls(Arc<ClientConfig>);
struct PgRustlsStream<S>(tokio_rustls::client::TlsStream<S>);
struct PgRustlsConnect(TlsConnector, ServerName<'static>);

#[expect(
    deprecated,
    reason = "rustls 0.23.48 deprecated ring for lack of PQ; tracked for rustls 0.24"
)]
fn make_pg_tls(mode: PgSslMode) -> Res<PgRustlsMakeTls> {
    type CachedCfg = std::result::Result<Arc<ClientConfig>, String>;
    static PROV: LazyLock<Arc<rustls::crypto::CryptoProvider>> =
        LazyLock::new(|| Arc::new(rustls::crypto::ring::default_provider()));
    static ROOTS: LazyLock<Arc<RootCertStore>> = LazyLock::new(|| {
        Arc::new(RootCertStore::from_iter(
            webpki_roots::TLS_SERVER_ROOTS.iter().cloned(),
        ))
    });
    static CFG_NO_VERIFY: LazyLock<CachedCfg> = LazyLock::new(|| {
        let b = ClientConfig::builder_with_provider(Arc::clone(&PROV))
            .with_safe_default_protocol_versions()
            .map_err(|e| format!("rustls tls versions: {e}"))?;
        Ok(Arc::new(
            b.dangerous()
                .with_custom_certificate_verifier(Arc::new(PgCertVerifier::NoVerify))
                .with_no_client_auth(),
        ))
    });
    static CFG_VERIFY_CA: LazyLock<CachedCfg> = LazyLock::new(|| {
        let v = rustls::client::WebPkiServerVerifier::builder_with_provider(
            Arc::clone(&ROOTS),
            Arc::clone(&PROV),
        )
        .build()
        .map_err(|e| format!("webpki verifier: {e}"))?;
        let b = ClientConfig::builder_with_provider(Arc::clone(&PROV))
            .with_safe_default_protocol_versions()
            .map_err(|e| format!("rustls tls versions: {e}"))?;
        Ok(Arc::new(
            b.dangerous()
                .with_custom_certificate_verifier(Arc::new(PgCertVerifier::VerifyCa(v)))
                .with_no_client_auth(),
        ))
    });
    static CFG_VERIFY_FULL: LazyLock<CachedCfg> = LazyLock::new(|| {
        let b = ClientConfig::builder_with_provider(Arc::clone(&PROV))
            .with_safe_default_protocol_versions()
            .map_err(|e| format!("rustls tls versions: {e}"))?;
        Ok(Arc::new(
            b.with_root_certificates(Arc::clone(&ROOTS))
                .with_no_client_auth(),
        ))
    });
    let cfg = match mode {
        PgSslMode::VerifyFull => &CFG_VERIFY_FULL,
        PgSslMode::VerifyCa => &CFG_VERIFY_CA,
        PgSslMode::NoVerify => &CFG_NO_VERIFY,
    };
    cfg.as_ref()
        .map(|c| PgRustlsMakeTls(Arc::clone(c)))
        .map_err(|e| db_err(e.clone()))
}

impl<S: PgIo> AsyncRead for PgRustlsStream<S> {
    fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context<'_>, b: &mut ReadBuf<'_>) -> PRes<()> {
        Pin::new(&mut self.0).poll_read(cx, b)
    }
}
impl<S: PgIo> AsyncWrite for PgRustlsStream<S> {
    fn poll_write(mut self: Pin<&mut Self>, cx: &mut Context<'_>, b: &[u8]) -> PRes<usize> {
        Pin::new(&mut self.0).poll_write(cx, b)
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> PRes<()> {
        Pin::new(&mut self.0).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> PRes<()> {
        Pin::new(&mut self.0).poll_shutdown(cx)
    }
}
impl<S: PgIo> TlsStream for PgRustlsStream<S> {
    fn channel_binding(&self) -> ChannelBinding {
        ChannelBinding::none()
    }
}
impl<S: PgIo + Send + 'static> MakeTlsConnect<S> for PgRustlsMakeTls {
    type Stream = PgRustlsStream<S>;
    type TlsConnect = PgRustlsConnect;
    type Error = io::Error;
    fn make_tls_connect(&mut self, domain: &str) -> Result<Self::TlsConnect, io::Error> {
        let sn = ServerName::try_from(domain.to_string())
            .or_else(|_| ServerName::try_from("localhost".to_string()))
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e.to_string()))?;
        Ok(PgRustlsConnect(TlsConnector::from(Arc::clone(&self.0)), sn))
    }
}
impl<S: PgIo + Send + 'static> TlsConnect<S> for PgRustlsConnect {
    type Stream = PgRustlsStream<S>;
    type Error = io::Error;
    type Future = Pin<Box<dyn Future<Output = Result<Self::Stream, io::Error>> + Send>>;
    fn connect(self, s: S) -> Self::Future {
        Box::pin(async move { Ok(PgRustlsStream(self.0.connect(self.1, s).await?)) })
    }
}

// ---- Connection Pool, Probe, Migrations & Seeding ----

fn parse_pg_config(dsn: &str) -> Res<(tokio_postgres::Config, Option<usize>, PgSslMode)> {
    let (mut max_c, mut ssl) = (None, PgSslMode::NoVerify);
    let cleaned = if let Ok(mut u) = Url::parse(dsn) {
        let mut kept = Vec::new();
        for (k, v) in u.query_pairs() {
            match k.as_ref() {
                "pool_max_conns" => max_c = v.parse().ok().filter(|&n| n > 0).or(max_c),
                s if s.starts_with("pool_") => {}
                "sslmode" => {
                    let (m, norm) = match v.to_ascii_lowercase().as_str() {
                        "disable" => (PgSslMode::NoVerify, "disable"),
                        "prefer" | "allow" => (PgSslMode::NoVerify, "prefer"),
                        "require" => (PgSslMode::NoVerify, "require"),
                        "verify-ca" => (PgSslMode::VerifyCa, "require"),
                        "verify-full" => (PgSslMode::VerifyFull, "require"),
                        o => return Err(db_err(format!("unsupported sslmode {o:?}"))),
                    };
                    ssl = m;
                    kept.push((k.into_owned(), norm.into()));
                }
                _ => kept.push((k.into_owned(), v.into_owned())),
            }
        }
        u.set_query(None);
        if !kept.is_empty() {
            u.query_pairs_mut().extend_pairs(kept);
        }
        u.to_string()
    } else {
        dsn.into()
    };
    let mut cfg = tokio_postgres::Config::from_str(&cleaned)
        .map_err(|e| db_err(format!("parse dsn: {e}")))?;
    cfg.keepalives(true)
        .keepalives_idle(Duration::from_secs(30));
    let mut opts = cfg.get_options().unwrap_or("").trim().to_owned();
    let stmt_ms = env_u64("OMI_DB_STATEMENT_TIMEOUT_MS", 60_000);
    if stmt_ms > 0 && !opts.contains("statement_timeout") {
        if !opts.is_empty() {
            opts.push(' ');
        }
        write!(opts, "-c statement_timeout={stmt_ms}").ok();
    }
    let idle_ms = env_u64("OMI_DB_IDLE_IN_TX_TIMEOUT_MS", 30_000);
    if idle_ms > 0 && !opts.contains("idle_in_transaction_session_timeout") {
        if !opts.is_empty() {
            opts.push(' ');
        }
        write!(opts, "-c idle_in_transaction_session_timeout={idle_ms}").ok();
    }
    if !opts.is_empty() {
        cfg.options(&opts);
    }
    Ok((cfg, max_c, ssl))
}

pub async fn new_raw_pool(dsn: &str) -> Res<PgPool> {
    let (cfg, explicit, ssl) = parse_pg_config(dsn)?;
    let def = std::thread::available_parallelism()
        .map_or(16, |n| n.get() * 2)
        .clamp(16, 64);
    let mc = ManagerConfig {
        recycling_method: RecyclingMethod::Fast,
    };
    let mgr = Manager::from_config(cfg, make_pg_tls(ssl)?, mc);
    let wait = Some(Duration::from_millis(
        env_u64("OMI_DB_POOL_WAIT_MS", 5_000).max(1),
    ));
    let ts = Timeouts {
        wait,
        create: Some(Duration::from_secs(10)),
        recycle: Some(Duration::from_secs(5)),
    };
    let sz = explicit.unwrap_or(def).max(1);
    let pool = Pool::builder(mgr)
        .max_size(sz)
        .timeouts(ts)
        .runtime(Runtime::Tokio1)
        .build()
        .map_err(db_err)?;
    pool.get().await?.simple_query("SELECT 1").await?;
    Ok(PgPool::wrap(pool))
}
pub async fn new_pool(dsn: &str) -> Res<PgPool> {
    let pool = new_raw_pool(dsn).await?;
    validate_pg_version_num(probe_server(&pool, "").await?.pg_version_num)?;
    Ok(pool)
}
pub fn parse_pg_version_num(raw: &str) -> Res<(i32, i32, i32)> {
    let bad = || db_err(format!("invalid server_version_num {raw:?}"));
    let v: i32 = raw.trim().parse().ok().filter(|&v| v > 0).ok_or_else(bad)?;
    Ok((v / 10_000, v % 10_000, v))
}
pub fn validate_pg_version_num(v: i32) -> Res {
    if v < MIN_SUPPORTED_PG_VERSION_NUM {
        return Err(DbError::UnsupportedPgVersion {
            major: v / 10_000,
            version_num: v,
        });
    }
    Ok(())
}
pub async fn probe_server(pool: &PgPool, lh: &str) -> Res<ProbeResult> {
    probe_client(&**pool.get().await?, lh).await
}

async fn advisory(c: &RawClient, key: &str, unlock: bool) -> Result<(), PgErr> {
    let s = if unlock {
        "SELECT pg_advisory_unlock(hashtextextended($1, 0))"
    } else {
        "SELECT pg_advisory_lock(hashtextextended($1, 0))"
    };
    c.execute(s, &[&key]).await.map(|_| ())
}

pub async fn migrate(pool: &PgPool, opts: MigrateOptions) -> Res<MigrateResult> {
    let mut c = DiscardOnDrop::new(pool.get().await?);
    advisory(&c, "omi_schema_migrations", false).await?;
    let out = migrate_locked(&mut c, &opts).await;
    let ok = advisory(&c, "omi_schema_migrations", true).await.is_ok();
    c.release_if_ok(ok);
    if let Ok(ref r) = out
        && r.applied.iter().any(|n| n.contains("ducklake"))
    {
        pool.retain(|_, _| false);
    }
    out
}

async fn probe_client(c: &RawClient, lh: &str) -> Res<ProbeResult> {
    const SQL: &str = "SELECT version(), current_setting('server_version_num'), \
        (SELECT default_version FROM pg_available_extensions WHERE name='pg_duckdb'), \
        (SELECT installed_version FROM pg_available_extensions WHERE name='pg_duckdb')";
    const DUCK: &str = "SELECT r['v']::int FROM duckdb.query('SELECT 1 AS v') r";
    let r = c.query_one(SQL, &[]).await?;
    let (pg_version, raw, dv, iv): (String, String, Option<String>, Option<String>) =
        (r.get(0), r.get(1), r.get(2), r.get(3));
    let (pg_major, _, pg_version_num) = parse_pg_version_num(&raw)?;
    let (avail, iv) = (dv.is_some(), iv.filter(|s| !s.is_empty()));
    let (inst, supported) = (
        iv.is_some(),
        validate_pg_version_num(pg_version_num).is_ok(),
    );
    let duck_ok = !inst
        || c.query_one(DUCK, &[])
            .await
            .is_ok_and(|r| r.get::<_, i32>(0) == 1);
    Ok(ProbeResult {
        pg_version,
        pg_version_num,
        pg_major,
        supported,
        pg_duckdb_available: avail,
        pg_duckdb_installed: inst,
        pg_duckdb_version: iv.or(dv).unwrap_or_default(),
        ducklake_ready: avail && supported && duck_ok,
        lakehouse_path: str_or(lh, "/var/lib/lakehouse").into(),
    })
}

async fn migrate_locked(c: &mut PgClient, opts: &MigrateOptions) -> Res<MigrateResult> {
    const INIT: &str = "CREATE SCHEMA IF NOT EXISTS omi_meta; CREATE TABLE IF NOT EXISTS omi_meta.schema_migrations (version VARCHAR(128) PRIMARY KEY, applied_at TIMESTAMPTZ NOT NULL DEFAULT now());";
    const INS: &str =
        "INSERT INTO omi_meta.schema_migrations (version) VALUES ($1) ON CONFLICT DO NOTHING";
    const LH: &str = "INSERT INTO ducklake_catalog.config (key, value, updated_at) VALUES ('lakehouse_path',$1,now()) ON CONFLICT (key) DO UPDATE SET value=EXCLUDED.value, updated_at=now()";
    let rep = |s: &str, p: i32, m: &str| {
        if let Some(ref cb) = opts.progress_fn {
            cb(s, p, m);
        }
    };
    rep(
        "probe_db",
        10,
        "Checking PostgreSQL version and pg_duckdb capability",
    );
    let probe = probe_client(c, &opts.lakehouse_path).await?;
    validate_pg_version_num(probe.pg_version_num)?;
    c.batch_execute(INIT).await?;
    let duck_avail = probe.pg_duckdb_available;
    let mut res = MigrateResult {
        probe,
        applied: Vec::new(),
        skipped: Vec::new(),
        ducklake_enabled: false,
    };
    let rows = c
        .query("SELECT version FROM omi_meta.schema_migrations", &[])
        .await?;
    let done: HashSet<String> = rows.into_iter().map(|r| r.get(0)).collect();
    for (i, &(name, sql)) in MIGRATIONS.iter().enumerate() {
        let is_dl = name.contains("ducklake");
        if done.contains(name) || (is_dl && (!opts.enable_ducklake || !duck_avail)) {
            res.ducklake_enabled |= done.contains(name) && is_dl;
            res.skipped.push(name.into());
            continue;
        }
        let pct = 20 + (((i + 1) * 45) / MIGRATIONS.len()) as i32;
        let step = format!("migrate_{}", name.trim_end_matches(".sql"));
        rep(&step, pct, &format!("Applying {name}"));
        let me = |e| db_err(format!("migration {name}: {e}"));
        let tx = c.transaction().await?;
        tx.batch_execute(sql).await.map_err(me)?;
        tx.execute(INS, &[&name]).await.map_err(me)?;
        tx.commit().await.map_err(me)?;
        res.applied.push(name.into());
        if is_dl {
            res.ducklake_enabled = true;
            if !opts.lakehouse_path.is_empty() {
                c.execute(LH, &[&opts.lakehouse_path]).await.ok();
            }
        }
    }
    Ok(res)
}

pub async fn seed_initial_data(pool: &PgPool, cipher: &Cipher, mut p: SeedParams) -> Res {
    p.site_title = str_or(&p.site_title, "Oh-My-Images").into();
    p.data_dir = str_or(&p.data_dir, "./data").into();
    p.lakehouse_path = str_or(&p.lakehouse_path, "/var/lib/lakehouse").into();
    if p.admin_username.is_empty() || p.admin_email.is_empty() || p.admin_password.is_empty() {
        return Err(db_err("admin username, email, and password are required"));
    }
    let pw = crypto::hash_password_async(p.admin_password.clone()).await?;
    let root = Path::new(&p.data_dir).join("uploads").display().to_string();
    let enc = cipher.encrypt_json(&json!({"root_dir": root, "url_prefix": "/i"}))?;
    let def_j = serde_json::to_value(crate::model::default_group_options()).map_err(db_err)?;
    let gst_j = json!({"max_file_size_bytes":5_242_880,"concurrent_upload_limit":2,"allowed_extensions":["jpg","jpeg","png","gif","webp"],"rate_limits":{"per_minute":5,"per_hour":30,"per_day":100},"allow_rehandle":false,"allow_album_password":false,"skip_image_handle":false,"delete_photos_on_expiry":true,"expiry_retention_hours":24});
    let theme_j = json!({"hero_title":p.site_title,"hero_subtitle":p.site_subtitle,"default_color_mode":"light","css_vars":{"--omi-radius":"0.375rem"},"login_methods":{"password":true,"oauth":true}});
    let set_j = json!({"site":{"title":p.site_title,"subtitle":p.site_subtitle,"url":p.site_url,"logo":"","icp":""},"auth":{"allow_register":true,"allow_guest_upload":false,"captcha_enabled":true},"tiering":{"lakehouse_path":p.lakehouse_path}});
    let mut c = pool.get().await?;
    let tx = c.transaction().await?;
    const GRP_SQL: &str = "INSERT INTO groups (name,intro,options,is_default,is_guest) VALUES \
        ('Default Group','Standard registered users',$1,true,false),('Guest Group','Unauthenticated guest uploads',$2,false,true) \
        ON CONFLICT (name) DO UPDATE SET is_default=groups.is_default OR EXCLUDED.is_default, is_guest=groups.is_guest OR EXCLUDED.is_guest RETURNING id::text, is_default";
    let gr = tx.query(GRP_SQL, &[&def_j, &gst_j]).await?;
    let gids: Vec<String> = gr.iter().map(|r| r.try_get(0)).collect::<Result<_, _>>()?;
    let def_gid: String = match gr.iter().find(|r| r.try_get::<_, bool>(1).unwrap_or(false)) {
        Some(r) => r.try_get(0)?,
        None => gids
            .first()
            .ok_or_else(|| db_err("missing seeded group"))?
            .clone(),
    };
    const ST_SQL: &str = "WITH ins AS (INSERT INTO storages (name,intro,prefix,provider,options_encrypted,naming_rule,enable_thumbnail,is_enabled) \
        VALUES ('Local Storage','Built-in local filesystem storage','local','local',$1,'{Y}/{m}/{d}/{uniqid}.{ext}',true,true) \
        ON CONFLICT (prefix) DO NOTHING RETURNING id::text) \
        SELECT id FROM ins UNION ALL SELECT id::text FROM storages WHERE prefix='local' LIMIT 1";
    let sid: String = tx.query_one(ST_SQL, &[&enc]).await?.try_get(0)?;
    tx.execute("INSERT INTO group_storages (group_id,storage_id) SELECT g::uuid,$2::text::uuid FROM unnest($1::text[]) AS g ON CONFLICT DO NOTHING", &[&gids, &sid]).await?;
    tx.execute("INSERT INTO themes (id,name,version,payload,is_active) VALUES ('default','Default','1.0.0',$1,true) ON CONFLICT (id) DO NOTHING", &[&theme_j]).await?;
    tx.execute("INSERT INTO settings (\"group\",name,payload,is_secret,updated_at) SELECT g.key,n.key,n.value,false,now() FROM jsonb_each($1::jsonb) g, LATERAL jsonb_each(g.value) n ON CONFLICT (\"group\",name) DO NOTHING", &[&set_j]).await?;
    let email = p.admin_email.trim().to_lowercase();
    const USR_SQL: &str = "WITH ins AS (INSERT INTO users (username,email,password_hash,role,status,nickname,email_verified_at) \
        VALUES ($1,$2,$3,'admin',1,$1,now()) ON CONFLICT (username) DO NOTHING RETURNING id::text) \
        SELECT id FROM ins UNION ALL SELECT id::text FROM users WHERE username=$1 LIMIT 1";
    let aid: String = tx
        .query_one(USR_SQL, &[&p.admin_username, &email, &pw])
        .await?
        .try_get(0)?;
    tx.execute("INSERT INTO user_groups (user_id,group_id,started_at,expired_at) SELECT $1::text::uuid,$2::text::uuid,now(),NULL WHERE NOT EXISTS (SELECT 1 FROM user_groups WHERE user_id=$1::text::uuid AND group_id=$2::text::uuid)", &[&aid, &def_gid]).await?;
    tx.execute("INSERT INTO user_admin_roles (user_id,role_id) SELECT $1::text::uuid,id FROM admin_roles WHERE name='super_admin' ON CONFLICT DO NOTHING", &[&aid]).await?;
    tx.commit().await?;
    Ok(())
}

// ---- LISTEN / NOTIFY Multiplexer (CE-G3: "*" broadcast on initial + reconnect) ----

type NotifyCb = Arc<dyn Fn(&str) + Send + Sync>;
type SubEntry = (CancellationToken, NotifyCb, bool);

#[derive(Default)]
pub struct ListenHub {
    dsn: String,
    subs: RwLock<HashMap<String, Vec<SubEntry>>>,
    running: AtomicBool,
    wakeup: Notify,
    hub_drop: CancellationToken,
}
crate::impl_opaque_debug!(ListenHub);

impl Drop for ListenHub {
    fn drop(&mut self) {
        self.hub_drop.cancel();
    }
}

impl ListenHub {
    pub fn new(dsn: impl Into<String>) -> Arc<Self> {
        Arc::new(Self {
            dsn: dsn.into(),
            subs: RwLock::new(HashMap::new()),
            running: AtomicBool::new(false),
            wakeup: Notify::new(),
            hub_drop: CancellationToken::new(),
        })
    }
    pub fn subscribe<F: Fn(&str) + Send + Sync + 'static>(
        self: &Arc<Self>,
        ch: impl Into<String>,
        cancel: CancellationToken,
        cb: F,
    ) {
        write_rw(&self.subs).entry(ch.into()).or_default().push((
            cancel.clone(),
            Arc::new(cb),
            false,
        ));
        let hub_w = Arc::downgrade(self);
        let hub_drop = self.hub_drop.clone();
        tokio::spawn(async move {
            tokio::select! {
                _ = cancel.cancelled() => {
                    if let Some(hub) = hub_w.upgrade() {
                        hub.wakeup.notify_one();
                    }
                }
                _ = hub_drop.cancelled() => {}
            }
        });
        self.wakeup.notify_one();
        if !self.running.swap(true, Ordering::SeqCst) {
            let hub = Arc::clone(self);
            tokio::spawn(async move { hub.run_loop().await });
        }
    }
    fn prune(&self, stop: bool) -> Vec<String> {
        let mut g = write_rw(&self.subs);
        g.retain(|_, l| {
            l.retain(|s| !s.0.is_cancelled());
            !l.is_empty()
        });
        if stop && g.is_empty() {
            self.running.store(false, Ordering::SeqCst);
            return Vec::new();
        }
        g.keys().cloned().collect()
    }
    fn dispatch(&self, ch: &str, payload: &str, sync_new: Option<bool>) {
        let mut cbs = Vec::new();
        if sync_new.is_none() {
            if let Some(l) = read_rw(&self.subs).get(ch) {
                for (cancel, cb, _) in l {
                    if !cancel.is_cancelled() {
                        cbs.push(Arc::clone(cb));
                    }
                }
            }
        } else if let Some(l) = write_rw(&self.subs).get_mut(ch) {
            for (cancel, cb, synced) in l.iter_mut() {
                if cancel.is_cancelled() || matches!(sync_new, Some(false) if *synced) {
                    continue;
                }
                *synced = true;
                cbs.push(Arc::clone(cb));
            }
        }
        for cb in cbs {
            cb(payload);
        }
    }
    async fn run_loop(self: Arc<Self>) {
        let mut backoff = Duration::from_millis(200);
        while !self.prune(true).is_empty() {
            match self.serve_once().await {
                Ok(()) => backoff = Duration::from_millis(200),
                Err(e) if !self.prune(false).is_empty() => {
                    warn!(err = %e, backoff_ms = backoff.as_millis(), "listen hub reconnecting");
                    tokio::time::sleep(backoff).await;
                    backoff = (backoff * 2).min(Duration::from_secs(5));
                }
                Err(_) => {}
            }
        }
    }
    async fn serve_once(&self) -> Res {
        let (cfg, _, ssl) = parse_pg_config(&self.dsn)?;
        let fut = cfg.connect(make_pg_tls(ssl)?);
        let (client, mut conn) = tokio::time::timeout(Duration::from_secs(10), fut)
            .await
            .map_err(|_| db_err("listen connect timeout"))??;
        const CHANNEL_CAP: usize = 4096;
        const HEARTBEAT_IV: Duration = Duration::from_secs(45);
        let (tx, mut rx) = mpsc::channel::<(String, String)>(CHANNEL_CAP);
        let overflow = Arc::new(AtomicBool::new(false));
        let ov_wake = Arc::new(Notify::new());
        let (ov_tx, ov_notify) = (Arc::clone(&overflow), Arc::clone(&ov_wake));
        let task = tokio::spawn(async move {
            while let Some(item) = futures_util::future::poll_fn(|cx| conn.poll_message(cx)).await {
                if let Ok(AsyncMessage::Notification(n)) = item {
                    if let Err(mpsc::error::TrySendError::Full(_)) =
                        tx.try_send((n.channel().into(), n.payload().into()))
                        && !ov_tx.swap(true, Ordering::AcqRel)
                    {
                        ov_notify.notify_one();
                    }
                } else if let Err(e) = item {
                    return Err(DbError::Postgres(e));
                }
            }
            Ok(())
        });
        let mut hb =
            tokio::time::interval_at(tokio::time::Instant::now() + HEARTBEAT_IV, HEARTBEAT_IV);
        hb.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let (mut listened, mut dirty) = (HashSet::<String>::new(), true);
        let res = loop {
            if overflow.swap(false, Ordering::AcqRel) {
                warn!("listen hub notification queue saturated; broadcasting wildcard flush");
                for ch in &listened {
                    self.dispatch(ch, "*", None);
                }
            }
            if dirty {
                let (active, mut sql, mut newly) = (self.prune(false), String::new(), Vec::new());
                for ch in listened.iter().filter(|c| !active.contains(c)) {
                    write!(sql, "UNLISTEN {};", quote_ident(ch)).ok();
                }
                for ch in &active {
                    if !listened.contains(ch) {
                        write!(sql, "LISTEN {};", quote_ident(ch)).ok();
                        newly.push(ch.as_str());
                    }
                }
                if !sql.is_empty() {
                    let fut = client.batch_execute(&sql);
                    tokio::time::timeout(Duration::from_secs(5), fut)
                        .await
                        .map_err(|_| db_err("LISTEN/UNLISTEN timeout"))??;
                    listened = active.iter().cloned().collect();
                }
                // CE-G3: Broadcast "*" on initial LISTEN, every reconnect, and newly joined subscribers.
                for ch in &active {
                    self.dispatch(ch, "*", Some(newly.contains(&ch.as_str())));
                }
                if active.is_empty() {
                    break Ok(());
                }
                dirty = false;
            }
            tokio::select! {
                msg = rx.recv() => match msg {
                    Some((ch, p)) => self.dispatch(&ch, &p, None),
                    None => break Err(db_err("listen connection closed")),
                },
                () = ov_wake.notified() => {}
                _ = hb.tick() => {
                    tokio::time::timeout(Duration::from_secs(5), client.simple_query("SELECT 1"))
                        .await
                        .map_err(|_| db_err("listen heartbeat timeout"))??;
                }
                () = self.wakeup.notified() => dirty = true,
            }
        };
        task.abort();
        res
    }
}

// ---- 29 Relational, 0016 Feature & Tiering Invariant Checks (REPEATABLE READ READ ONLY, 6 CHECK/UNIQUE-enforced checks omitted) ----

macro_rules! inv_checks { ($($n:literal => $sql:literal;)+) => { &[$(($n, $sql)),+] }; }
const SCALAR_CHECKS: &[(&str, &str)] = inv_checks! {
    "order_single_succeeded_payment" => "(SELECT COUNT(*) FROM (SELECT order_id FROM v_order_payments WHERE status='succeeded' GROUP BY order_id HAVING COUNT(*)>1) dp)";
    "coupons_ledger_reconciliation" => "(SELECT COUNT(*) FROM coupons c LEFT JOIN (SELECT coupon_id, COUNT(*) AS cnt FROM v_orders WHERE coupon_id IS NOT NULL AND status IN ('pending','paid','refunded') GROUP BY coupon_id) o ON o.coupon_id=c.id WHERE c.used_count<>COALESCE(o.cnt,0))";
    "blob_refcount_consistency" => "(SELECT COUNT(*) FROM file_blobs fb LEFT JOIN (SELECT blob_id, COUNT(*) AS cnt FROM photo_routes WHERE is_deleted=false GROUP BY blob_id) pr ON pr.blob_id=fb.id WHERE fb.ref_count<0 OR (fb.status='orphan' AND fb.ref_count>0) OR (fb.status IN ('active','quarantined') AND fb.ref_count=0) OR fb.ref_count<>COALESCE(pr.cnt,0))";
    "users_used_capacity_ledger" => "(SELECT COUNT(*) FROM users u LEFT JOIN (SELECT pr.user_id, SUM(fb.size_bytes) AS bytes FROM photo_routes pr JOIN file_blobs fb ON fb.id=pr.blob_id WHERE pr.user_id IS NOT NULL AND pr.is_deleted=false GROUP BY pr.user_id) s ON s.user_id=u.id WHERE u.used_capacity<0 OR u.used_capacity<>COALESCE(s.bytes,0))";
    "albums_photo_count_and_cover_consistency" => "(SELECT COUNT(*) FROM albums a LEFT JOIN (SELECT ap.album_id, COUNT(*) AS cnt FROM album_photos ap JOIN photo_routes pr ON pr.id=ap.photo_id WHERE pr.is_deleted=false GROUP BY ap.album_id) ac ON ac.album_id=a.id LEFT JOIN (SELECT ap.album_id, pr.id AS photo_id, pr.user_id FROM album_photos ap JOIN photo_routes pr ON pr.id=ap.photo_id WHERE pr.is_deleted=false) cv ON cv.album_id=a.id AND cv.photo_id=a.cover_photo_id AND cv.user_id=a.user_id WHERE a.photo_count<0 OR a.photo_count<>COALESCE(ac.cnt,0) OR (a.cover_photo_id IS NOT NULL AND cv.photo_id IS NULL))";
    "jobs_attempt_and_lease_bounds" => "(SELECT COUNT(*) FROM jobs WHERE attempts<0 OR max_attempts<=0 OR attempts>max_attempts OR (reserved_at IS NULL AND (claim_token<>'' OR lease_expires_at IS NOT NULL)))";
    "system_singletons_integrity" => "(CASE WHEN (SELECT COUNT(*) FROM groups)=0 THEN 0 ELSE ((CASE WHEN (SELECT COUNT(*) FROM groups WHERE is_default=true)=1 THEN 0 ELSE 1 END)+(CASE WHEN (SELECT COUNT(*) FROM groups WHERE is_guest=true)=1 THEN 0 ELSE 1 END)+(SELECT COUNT(*) FROM (SELECT category FROM drivers WHERE is_default=true GROUP BY category HAVING COUNT(*)>1) dd)+(CASE WHEN (SELECT COUNT(*) FROM themes)>0 AND (SELECT COUNT(*) FROM themes WHERE is_active=true)<>1 THEN 1 ELSE 0 END)) END)::bigint";
    "tickets_closed_timestamp_parity" => "(SELECT COUNT(*) FROM v_tickets WHERE (status='closed' AND closed_at IS NULL) OR (status<>'closed' AND closed_at IS NOT NULL))";
    "tier2_logical_pk_uniqueness" => "((SELECT COUNT(*) FROM (SELECT photo_id FROM v_photo_details GROUP BY photo_id HAVING COUNT(*)>1) d1)+(SELECT COUNT(*) FROM (SELECT id FROM v_tickets GROUP BY id HAVING COUNT(*)>1) d2)+(SELECT COUNT(*) FROM (SELECT id FROM v_orders GROUP BY id HAVING COUNT(*)>1) d3)+(SELECT COUNT(*) FROM (SELECT id FROM v_order_payments GROUP BY id HAVING COUNT(*)>1) d4)+(SELECT COUNT(*) FROM (SELECT id FROM v_violations GROUP BY id HAVING COUNT(*)>1) d5)+(SELECT COUNT(*) FROM (SELECT id FROM v_ai_tasks GROUP BY id HAVING COUNT(*)>1) d6)+(SELECT COUNT(*) FROM (SELECT id FROM v_photo_exports GROUP BY id HAVING COUNT(*)>1) d7)+(SELECT COUNT(*) FROM (SELECT id FROM v_admin_exports GROUP BY id HAVING COUNT(*)>1) d8))::bigint";
    "tags_usage_count_consistency" => "(SELECT COUNT(*) FROM tags t LEFT JOIN (SELECT tag_id, COUNT(*) AS cnt FROM taggables GROUP BY tag_id) tg ON tg.tag_id=t.id WHERE t.usage_count<0 OR t.usage_count<>COALESCE(tg.cnt,0))";
    "verify_codes_attempt_bounds" => "(SELECT COUNT(*) FROM verify_codes WHERE attempts<0 OR (consumed_at IS NOT NULL AND attempts>=5))";
    "scan_status_violation_parity" => "((SELECT COUNT(*) FROM photo_routes pr LEFT JOIN (SELECT DISTINCT photo_id FROM v_violations) v ON v.photo_id=pr.id WHERE pr.is_deleted=false AND pr.scan_status IN ('suspect','blocked') AND v.photo_id IS NULL)+(SELECT COUNT(*) FROM (SELECT photo_id FROM v_violations WHERE review_status='pending' GROUP BY photo_id HAVING COUNT(*)>1) dv))::bigint";
    "order_payments_status_order_parity" => "(SELECT COUNT(*) FROM v_order_payments op JOIN v_orders o ON o.id=op.order_id WHERE op.status='succeeded' AND o.status IN ('pending','cancelled','expired'))";
    "verify_codes_secret_swept" => "(SELECT COUNT(*) FROM verify_codes WHERE dispatch_secret_enc IS NOT NULL AND (dispatch_state IN ('sent','uncertain','failed') OR consumed_at IS NOT NULL))";
    "file_blobs_orphan_timestamp" => "(SELECT COUNT(*) FROM file_blobs WHERE status='orphan' AND orphaned_at IS NULL)";
    "entitlements_source_order_exists" => "((SELECT COUNT(*) FROM user_groups ug LEFT JOIN (SELECT DISTINCT id FROM v_orders) o ON o.id=ug.source_order_id WHERE ug.source_order_id IS NOT NULL AND o.id IS NULL)+(SELECT COUNT(*) FROM user_capacities uc LEFT JOIN (SELECT DISTINCT id FROM v_orders) o ON o.id=uc.source_order_id WHERE uc.source_order_id IS NOT NULL AND o.id IS NULL))::bigint";
    "non_renewable_plan_uniqueness" => "(SELECT COUNT(*) FROM (SELECT o.user_id, o.plan_id FROM v_orders o JOIN plans p ON p.id=o.plan_id WHERE p.is_renewable=false AND o.status IN ('pending','paid') GROUP BY o.user_id, o.plan_id HAVING COUNT(*)>1) nr)";
    "photo_routes_detail_tier_parity" => "(SELECT COUNT(*) FROM photo_routes pr LEFT JOIN (SELECT DISTINCT photo_id, is_hot FROM v_photo_details) pd ON pd.photo_id=pr.id WHERE pr.is_deleted=false AND (pd.photo_id IS NULL OR (pr.detail_tier='hot')<>pd.is_hot))";
    "passed_photo_not_quarantined_blob" => "(SELECT COUNT(*) FROM photo_routes pr JOIN file_blobs fb ON fb.id=pr.blob_id WHERE pr.is_deleted=false AND pr.scan_status='passed' AND fb.status='quarantined')";
    "admin_exports_and_feedbacks_status" => "((SELECT COUNT(*) FROM admin_exports_hot WHERE status NOT IN ('pending','running','completed','failed','expired'))+(SELECT COUNT(*) FROM feedbacks_hot WHERE status NOT IN ('pending','reviewed','resolved')))::bigint";
    "stuck_detaching_or_active_jobs" => "((SELECT COUNT(*) FROM tiering_watermarks tw LEFT JOIN pg_locks l ON l.locktype='advisory' AND l.objsubid=1 AND l.granted=true AND ((l.classid::bigint << 32) | l.objid::bigint)=hashtextextended('omi_tiering:' || tw.table_name, 0) WHERE tw.detaching_partition<>'' AND l.pid IS NULL)+(SELECT COUNT(*) FROM photo_exports_hot pe LEFT JOIN (SELECT DISTINCT payload->>'export_id' AS eid FROM jobs WHERE job_type='photo_export') j ON j.eid=pe.id::text WHERE pe.status IN ('running','uploading') AND j.eid IS NULL)+(SELECT COUNT(*) FROM admin_exports_hot ae LEFT JOIN (SELECT DISTINCT payload->>'export_id' AS eid FROM jobs WHERE job_type='admin_export') j ON j.eid=ae.id::text WHERE ae.status='running' AND j.eid IS NULL)+(SELECT COUNT(*) FROM ai_tasks_hot at LEFT JOIN (SELECT DISTINCT payload->>'task_id' AS tid FROM jobs WHERE job_type='ai_task') j ON j.tid=at.id::text WHERE at.status='running' AND j.tid IS NULL))::bigint";
    "tier2_cross_partition_business_keys" => "((SELECT COUNT(*) FROM (SELECT trade_no FROM v_orders GROUP BY trade_no HAVING COUNT(*)>1) dt)+(SELECT COUNT(*) FROM (SELECT payment_no FROM v_order_payments GROUP BY payment_no HAVING COUNT(*)>1) dp))::bigint";
    "recycle_bin_state_consistency" => "(SELECT COUNT(*) FROM photo_routes WHERE (deleted_at IS NOT NULL AND is_deleted = false) OR (purge_after IS NOT NULL AND deleted_at IS NULL) OR (purge_after IS NOT NULL AND deleted_at IS NOT NULL AND purge_after < deleted_at))";
    "redeem_codes_ledger_reconciliation" => "(SELECT COUNT(*) FROM redeem_codes rc LEFT JOIN (SELECT code_id, COUNT(*) AS cnt FROM redeem_code_uses GROUP BY code_id) u ON u.code_id=rc.id WHERE rc.used_count < 0 OR rc.used_count > rc.max_uses OR rc.used_count < COALESCE(u.cnt, 0))";
    "impersonations_bounds_consistency" => "(SELECT COUNT(*) FROM impersonations WHERE admin_user_id = target_user_id OR expires_at <= created_at)";
    "storage_migrations_progress_bounds" => "(SELECT COUNT(*) FROM storage_migrations WHERE source_storage_id = target_storage_id OR total_blobs < 0 OR migrated_blobs < 0 OR failed_blobs < 0 OR migrated_blobs + failed_blobs > total_blobs)";
    "pages_placement_and_url_consistency" => "(SELECT COUNT(*) FROM pages WHERE (type = 'external' AND TRIM(url) = '') OR (type = 'internal' AND TRIM(url) <> '') OR (show_in_footer = false AND TRIM(footer_group) <> ''))";
};

pub const INVARIANT_CHECK_COUNT: usize = SCALAR_CHECKS.len() + 2;

const ORPHAN_PARTS_EXPR: &str = "COALESCE((SELECT ARRAY_AGG(c.relname::text ORDER BY c.relname ASC) \
    FROM pg_class c JOIN pg_namespace n ON n.oid=c.relnamespace WHERE n.nspname='public' AND c.relkind='r' \
      AND c.relname ~ '^(photo_details|orders|order_payments|tickets|ticket_replies|violations|reports|feedbacks|ai_tasks|photo_exports|admin_exports|notifications|photo_access_logs|audit_logs|billing_usage_rollups)_hot_[0-9]{4}_[0-9]{2}$' \
      AND NOT EXISTS (SELECT 1 FROM pg_inherits i WHERE i.inhrelid=c.oid) \
      AND NOT EXISTS (SELECT 1 FROM tiering_watermarks tw WHERE tw.detaching_partition=c.relname)), ARRAY[]::text[])";

static SCALAR_BATCH_SQL: LazyLock<String> = LazyLock::new(|| {
    let mut cols: Vec<String> = SCALAR_CHECKS.iter().map(|(_, e)| (*e).into()).collect();
    let tbls = crate::tiering::MANAGED_TABLES;
    let names: Vec<String> = tbls.iter().map(|t| format!("'{}'", t.name)).collect();
    let mut wm = vec![format!(
        "(SELECT COUNT(*) FROM unnest(ARRAY[{}]) t WHERE NOT EXISTS (SELECT 1 FROM tiering_watermarks tw WHERE tw.table_name=t))",
        names.join(",")
    )];
    wm.extend(tbls.iter().map(|t| format!(
        "(SELECT COUNT(*) FROM {} h JOIN tiering_watermarks tw ON tw.table_name='{}' WHERE tw.detaching_partition='' AND tw.cold_before>'1970-01-01 00:00:01+00' AND h.{}<tw.cold_before)",
        quote_ident(t.hot_table), t.name, quote_ident(t.time_column)
    )));
    cols.extend([
        ORPHAN_PARTS_EXPR.into(),
        "(to_regclass('ducklake_catalog.parquet_files') IS NOT NULL)".into(),
        format!("({})::bigint", wm.join("+")),
    ]);
    format!("SELECT {}", cols.join(", "))
});

pub async fn check_invariants(pool: &PgPool) -> Res<InvariantsReport> {
    const PQ: &str = "SELECT COUNT(*) FROM ducklake_catalog.parquet_files pf JOIN tiering_watermarks tw ON tw.table_name=pf.table_name WHERE tw.detaching_partition='' AND pf.max_ts IS NOT NULL AND pf.max_ts>=tw.cold_before";
    let mk = |n: &str, v: i64, d: String| InvariantCheck {
        name: n.into(),
        ok: v == 0,
        violations: v,
        detail: d,
    };
    let msg = |v: i64, s: &str| {
        if v > 0 {
            format!("{v} {s}")
        } else {
            String::new()
        }
    };
    let mut c = pool.get().await?;
    let tx = c
        .build_transaction()
        .isolation_level(tokio_postgres::IsolationLevel::RepeatableRead)
        .read_only(true)
        .start()
        .await?;
    let batch = tx.q_one(&SCALAR_BATCH_SQL, &[]).await.map_err(db_err)?;
    let n = SCALAR_CHECKS.len();
    let mut checks = Vec::with_capacity(n + 2);
    for (i, &(name, _)) in SCALAR_CHECKS.iter().enumerate() {
        let v: i64 = batch.try_get(i)?;
        checks.push(mk(name, v, msg(v, "violating rows")));
    }
    let (orphans, has_cat, mut wm_v): (Vec<String>, bool, i64) = (
        batch.try_get(n)?,
        batch.try_get(n + 1)?,
        batch.try_get(n + 2)?,
    );
    if has_cat {
        wm_v += tx.q_val::<i64>(PQ, &[]).await.map_err(db_err)?;
    }
    tx.commit().await.ok();
    checks.push(mk(
        "tiering_watermark_hot_cold_overlap",
        wm_v,
        msg(wm_v, "overlap violations"),
    ));
    checks.push(mk(
        "no_orphan_hot_partitions",
        orphans.len() as i64,
        orphans.join(", "),
    ));
    let total_violations: i64 = checks.iter().map(|x| x.violations).sum();
    Ok(InvariantsReport {
        checked_at: Utc::now(),
        ok: total_violations == 0,
        total_violations,
        checks,
    })
}

// ---- Isolated Temp DB Helpers (Template-DB Accelerated) ----

#[cfg(any(test, feature = "test-utils"))]
static TMPL_NAME: LazyLock<String> = LazyLock::new(|| {
    let buf: String = MIGRATIONS
        .iter()
        .flat_map(|(n, s)| [*n, "\n", *s, "\n"])
        .collect();
    format!("omi_tmpl_{}", &crypto::sha256_hex(buf.as_bytes())[..10])
});

#[cfg(any(test, feature = "test-utils"))]
async fn connect_admin(dsn: &str) -> Res<RawClient> {
    let (cfg, _, ssl) = parse_pg_config(dsn)?;
    let (c, conn) = cfg.connect(make_pg_tls(ssl)?).await?;
    tokio::spawn(async move {
        conn.await.ok();
    });
    Ok(c)
}
#[cfg(any(test, feature = "test-utils"))]
async fn create_db(c: &RawClient, db: &str) -> Res {
    let sql = format!("CREATE DATABASE {}", quote_ident(db));
    c.batch_execute(&sql).await?;
    Ok(())
}
#[cfg(any(test, feature = "test-utils"))]
async fn drop_db(c: &RawClient, db: &str) {
    let sql = format!("DROP DATABASE IF EXISTS {} WITH (FORCE)", quote_ident(db));
    c.batch_execute(&sql).await.ok();
}
#[cfg(any(test, feature = "test-utils"))]
fn db_url(dsn: &str, db: &str) -> Res<String> {
    let mut u = Url::parse(dsn).map_err(db_err)?;
    u.set_path(&format!("/{db}"));
    Ok(u.to_string())
}

#[cfg(any(test, feature = "test-utils"))]
pub struct IsolatedTestDb {
    pub pool: PgPool,
    pub dsn: String,
    pub db_name: String,
    admin_dsn: String,
}

#[cfg(any(test, feature = "test-utils"))]
impl IsolatedTestDb {
    pub async fn create(prefix: &str) -> Res<Self> {
        Self::create_inner(prefix, true).await
    }
    pub async fn create_empty(prefix: &str) -> Res<Self> {
        Self::create_inner(prefix, false).await
    }

    async fn create_inner(prefix: &str, use_tmpl: bool) -> Res<Self> {
        const TERM: &str = "SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE datname=$1 AND pid<>pg_backend_pid()";
        let admin_dsn =
            crate::config::resolve_test_dsn().unwrap_or_else(|| DEFAULT_TEST_DATABASE_URL.into());
        let admin = connect_admin(&admin_dsn).await?;
        let raw: String = prefix
            .chars()
            .filter(char::is_ascii_alphanumeric)
            .take(10)
            .map(|c| c.to_ascii_lowercase())
            .collect();
        let pfx = if raw.is_empty() { "core" } else { &raw };
        let rnd = crypto::random_hex(4).unwrap_or_else(|_| "00000000".into());
        let db_name = format!(
            "omi_t_core_{pfx}_{rnd}_{}",
            TEST_DB_SEQ.fetch_add(1, Ordering::Relaxed)
        );
        let (qdb, mut cloned) = (quote_ident(&db_name), false);
        if use_tmpl {
            let lk = advisory(&admin, "omi_test_template_db", false)
                .await
                .is_ok();
            let (tmpl, qtmpl) = (TMPL_NAME.as_str(), quote_ident(&TMPL_NAME));
            let csql = format!("CREATE DATABASE {qdb} TEMPLATE {qtmpl}");
            cloned = admin.batch_execute(&csql).await.is_ok();
            if !cloned && create_db(&admin, tmpl).await.is_ok() {
                let opts = MigrateOptions {
                    enable_ducklake: true,
                    lakehouse_path: "/var/lib/lakehouse".into(),
                    progress_fn: None,
                };
                let ok = async {
                    let p = new_pool(&db_url(&admin_dsn, tmpl)?).await?;
                    let r = migrate(&p, opts).await;
                    p.close();
                    r
                }
                .await
                .is_ok();
                admin.execute(TERM, &[&tmpl]).await.ok();
                if ok {
                    cloned = admin.batch_execute(&csql).await.is_ok();
                } else {
                    drop_db(&admin, tmpl).await;
                }
            }
            if lk {
                advisory(&admin, "omi_test_template_db", true).await.ok();
            }
        }
        if !cloned {
            create_db(&admin, &db_name).await?;
        }
        drop(admin);
        let dsn = db_url(&admin_dsn, &db_name)?;
        let pool = match if cloned {
            new_raw_pool(&dsn).await
        } else {
            new_pool(&dsn).await
        } {
            Ok(p) => p,
            Err(e) => {
                if let Ok(c) = connect_admin(&admin_dsn).await {
                    drop_db(&c, &db_name).await;
                }
                return Err(e);
            }
        };
        Ok(Self {
            pool,
            dsn,
            db_name,
            admin_dsn,
        })
    }

    pub async fn cleanup(self) {
        self.pool.close();
        if let Ok(c) = connect_admin(&self.admin_dsn).await {
            drop_db(&c, &self.db_name).await;
        }
    }
}

#[cfg(any(test, feature = "test-utils"))]
pub async fn with_isolated_test_db<F: FnOnce(PgPool, String) -> Fut, Fut: Future<Output = T>, T>(
    prefix: &str,
    f: F,
) -> T {
    let db = IsolatedTestDb::create(prefix)
        .await
        .unwrap_or_else(|e| panic!("create test DB ({prefix}): {e}"));
    let res = AssertUnwindSafe(f(db.pool.clone(), db.dsn.clone()))
        .catch_unwind()
        .await;
    db.cleanup().await;
    res.unwrap_or_else(|p| std::panic::resume_unwind(p))
}
