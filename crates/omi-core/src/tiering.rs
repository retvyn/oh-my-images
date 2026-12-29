use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fmt::Write as _;
use std::net::IpAddr;
use std::sync::{LazyLock, RwLock};
use std::time::{Duration, Instant};

use chrono::{DateTime, Datelike, Months, TimeZone, Utc};
use serde_json::Value;
use tracing::{error, info, warn};
use uuid::Uuid;

use crate::db::{
    DbExt, DiscardOnDrop, PgClient, PgGenericClient, PgPool, PgTx, SqlArgs, fnv1a_64, pg_sqlstate,
    quote_ident, read_rw, try_advisory_with, write_rw,
};
use crate::model::AppError;

type Ts = DateTime<Utc>;
type Res<T = ()> = Result<T, TieringError>;

#[derive(Debug, Clone, Copy)]
pub struct ManagedTable {
    pub name: &'static str,
    pub hot_table: &'static str,
    pub time_column: &'static str,
    pub pk_column: &'static str,
    pub sort_columns: &'static str,
    pub active_predicate: &'static str,
    pub export_select_sql: &'static str,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PartitionInfo {
    pub name: String,
    pub from: Ts,
    pub to: Ts,
}

crate::dto! {
    #[derive(Default, Eq)] pub struct ArchiveReport { table_name: String, partitions_archived: Vec<String>, rows_archived: i64, active_rows_migrated: i64, bytes_written: i64, new_cold_before: Ts, }
}
impl ArchiveReport {
    fn record(&mut self, part: String, mig: i64, arch: i64, bytes: i64, to: Ts) {
        self.partitions_archived.push(part);
        self.active_rows_migrated += mig;
        self.rows_archived += arch;
        self.bytes_written += bytes;
        self.new_cold_before = self.new_cold_before.max(to);
    }
}

#[derive(Debug, Clone, Default)]
pub struct PhotoDetailPatch {
    pub title: Option<String>,
    pub description: Option<String>,
    pub ai_description: Option<String>,
    pub raw_exif: Option<Value>,
}
#[derive(Debug, Clone, Default)]
pub struct TicketPatch {
    pub subject: Option<String>,
    pub content: Option<String>,
    pub status: Option<String>,
    pub closed_at: Option<Ts>,
}

crate::def_err! {
    pub enum TieringError {
        #[error("tiering: row not found in hot or cold storage")] RowNotFound,
        #[error("tiering: unknown managed table {0:?}")] UnknownTable(String),
        #[error("tiering: {0}")] Other(String),
    }
    from_str: [deadpool_postgres::PoolError, tokio_postgres::Error, AppError];
    to_app(e): {
        TieringError::UnknownTable(t) => Self::not_found("TIERING_TABLE_NOT_FOUND", format!("unknown tiered table {t}")),
        TieringError::RowNotFound => Self::not_found("NOT_FOUND", "row not found"),
        o => Self::internal("TIERING_ERROR", o.to_string()),
    }
}

macro_rules! managed_tables {
    ($(($n:expr, $t:expr, $pk:expr, $s:expr, $a:expr, $sql:expr)),* $(,)?) => {
        pub const MANAGED_TABLES: &[ManagedTable] = &[$(ManagedTable {
            name: $n, hot_table: concat!($n, "_hot"), time_column: $t, pk_column: $pk, sort_columns: $s, active_predicate: $a, export_select_sql: $sql,
        }),*];
    };
}

managed_tables! {
    ("photo_details", "created_at", "photo_id", "user_id, created_at", "",
     "photo_id::text AS photo_id, COALESCE(user_id::text, '') AS user_id, original_name::text AS original_name, title::text AS title, description, raw_exif::text AS raw_exif, ai_description, COALESCE(host(upload_ip), '') AS upload_ip, user_agent, created_at"),
    ("orders", "created_at", "id", "user_id, created_at", "status = 'pending'",
     "id::text AS id, trade_no::text AS trade_no, user_id::text AS user_id, plan_id::text AS plan_id, plan_price_id::text AS plan_price_id, COALESCE(coupon_id::text, '') AS coupon_id, amount_cents, discount_cents, payable_cents, currency::text AS currency, status::text AS status, paid_at, expires_at, created_at"),
    ("order_payments", "created_at", "id", "order_id, created_at", "status = 'initiated'",
     "id::text AS id, order_id::text AS order_id, trade_no::text AS trade_no, payment_no::text AS payment_no, driver_id::text AS driver_id, channel::text AS channel, expected_cents, actual_cents, COALESCE(gateway_trade_no::text, '') AS gateway_trade_no, status::text AS status, raw_callback::text AS raw_callback, created_at"),
    ("tickets", "created_at", "id", "user_id, created_at", "status IN ('open', 'replied')",
     "id::text AS id, issue_no::text AS issue_no, user_id::text AS user_id, subject::text AS subject, content, status::text AS status, closed_at, created_at"),
    ("ticket_replies", "created_at", "id", "ticket_id, created_at", "",
     "id::text AS id, ticket_id::text AS ticket_id, user_id::text AS user_id, is_admin, content, created_at"),
    ("violations", "created_at", "id", "photo_id, created_at", "review_status = 'pending'",
     "id::text AS id, photo_id::text AS photo_id, COALESCE(user_id::text, '') AS user_id, COALESCE(driver_id::text, '') AS driver_id, reason, confidence, raw_result::text AS raw_result, review_status::text AS review_status, created_at"),
    ("reports", "created_at", "id", "target_user_id, created_at", "status = 'pending'",
     "id::text AS id, COALESCE(reporter_user_id::text, '') AS reporter_user_id, COALESCE(target_user_id::text, '') AS target_user_id, target_type::text AS target_type, target_id::text AS target_id, reason, status::text AS status, created_at"),
    ("feedbacks", "created_at", "id", "user_id, created_at", "",
     "id::text AS id, COALESCE(user_id::text, '') AS user_id, contact::text AS contact, content, status::text AS status, created_at"),
    ("ai_tasks", "created_at", "id", "user_id, created_at", "status IN ('pending', 'running')",
     "id::text AS id, user_id::text AS user_id, photo_id::text AS photo_id, driver_id::text AS driver_id, task_type::text AS task_type, status::text AS status, result::text AS result, error_msg, created_at"),
    ("photo_exports", "created_at", "id", "target_user_id, created_at", "status IN ('pending', 'running', 'uploading')",
     "id::text AS id, admin_user_id::text AS admin_user_id, target_user_id::text AS target_user_id, COALESCE(storage_id::text, '') AS storage_id, status::text AS status, total_photos, processed_photos, failed_photos, checkpoint::text AS checkpoint, archive_object_key, archive_size_bytes, error_msg, created_at"),
    ("admin_exports", "created_at", "id", "admin_user_id, created_at", "status IN ('pending', 'running')",
     "id::text AS id, admin_user_id::text AS admin_user_id, resource_type::text AS resource_type, format::text AS format, file_path, status::text AS status, expires_at, created_at"),
    ("notifications", "created_at", "id", "user_id, created_at", "read_at IS NULL",
     "id::text AS id, user_id::text AS user_id, type::text AS type, data::text AS data, read_at, created_at"),
    ("photo_access_logs", "accessed_at", "", "photo_id, accessed_at", "",
     "accessed_at, photo_id::text AS photo_id, COALESCE(user_id::text, '') AS user_id, storage_id::text AS storage_id, bytes_sent, referer_domain::text AS referer_domain, status_code, COALESCE(host(client_ip), '') AS client_ip, is_cloud_processed"),
    ("audit_logs", "occurred_at", "", "actor_id, occurred_at", "",
     "occurred_at, COALESCE(actor_id::text, '') AS actor_id, actor_role::text AS actor_role, action::text AS action, target_type::text AS target_type, target_id::text AS target_id, COALESCE(host(ip), '') AS ip, detail::text AS detail"),
    ("billing_usage_rollups", "bucket_time", "", "user_id, bucket_time", "",
     "bucket_time, COALESCE(user_id::text, '') AS user_id, COALESCE(group_id::text, '') AS group_id, COALESCE(storage_id::text, '') AS storage_id, upload_count, bytes_in, bytes_out, request_count"),
}

type PartKey = (u64, &'static str, i32, u32);
static ENSURED_PARTS: LazyLock<RwLock<HashSet<PartKey>>> =
    LazyLock::new(|| RwLock::new(HashSet::new()));

#[inline]
fn lookup_hot_static(hot: &str) -> Option<&'static str> {
    MANAGED_TABLES
        .iter()
        .find(|t| t.hot_table == hot)
        .map(|t| t.hot_table)
}

async fn table_exists(c: &impl DbExt, tbl: &str) -> Res<bool> {
    let q = format!("public.{tbl}");
    Ok(c.q_val("SELECT to_regclass($1) IS NOT NULL", &[&q]).await?)
}
pub fn lookup_table(name: &str) -> Option<ManagedTable> {
    MANAGED_TABLES.iter().copied().find(|t| t.name == name)
}
pub fn month_start_utc(t: Ts) -> Ts {
    Utc.with_ymd_and_hms(t.year(), t.month(), 1, 0, 0, 0)
        .single()
        .expect("UTC")
}
pub fn add_months_utc(ms: Ts, d: i32) -> Ts {
    let base = month_start_utc(ms);
    let cur = i64::from(base.year()) * 12 + i64::from(base.month() - 1);
    let delta = (cur + i64::from(d)).clamp(-1_200_000, 1_200_000) - cur;
    let shift = Months::new(delta.unsigned_abs() as u32);
    if delta >= 0 {
        base.checked_add_months(shift)
    } else {
        base.checked_sub_months(shift)
    }
    .expect("UTC")
}
pub fn partition_name(hot: &str, ms: Ts) -> String {
    format!("{hot}_{:04}_{:02}", ms.year(), ms.month())
}
pub fn parse_partition_month_bounds(hot: &str, rel: &str) -> Option<(Ts, Ts)> {
    let s = rel.strip_prefix(hot)?.strip_prefix('_')?;
    if s.len() != 7 || s.as_bytes()[4] != b'_' {
        return None;
    }
    let (y, m) = (s[0..4].parse().ok()?, s[5..7].parse().ok()?);
    let from = Utc.with_ymd_and_hms(y, m, 1, 0, 0, 0).single()?;
    Some((from, add_months_utc(from, 1)))
}

async fn ensure_part_on<C: DbExt + PgGenericClient + Sync>(
    pool_id: u64,
    c: &C,
    hot: &str,
    start: Ts,
    record_cache: bool,
) -> Res<(String, bool)> {
    let part = partition_name(hot, start);
    let existed = table_exists(c, &part).await?;
    if !existed {
        let (qp, qh) = (quote_ident(&part), quote_ident(hot));
        let (f, t) = (start.to_rfc3339(), add_months_utc(start, 1).to_rfc3339());
        let ddl = format!(
            "CREATE TABLE IF NOT EXISTS {qp} PARTITION OF {qh} FOR VALUES FROM ('{f}') TO ('{t}')"
        );
        c.batch_execute(&ddl).await?;
    }
    if record_cache && let Some(hs) = lookup_hot_static(hot) {
        write_rw(&ENSURED_PARTS).insert((pool_id, hs, start.year(), start.month()));
    }
    Ok((part, !existed))
}

pub async fn ensure_partition_for_month(pool: &PgPool, hot: &str, ms: Ts) -> Res<(String, bool)> {
    let start = month_start_utc(ms);
    let pid = pool.pool_id();
    if let Some(hs) = lookup_hot_static(hot)
        && read_rw(&ENSURED_PARTS).contains(&(pid, hs, start.year(), start.month()))
    {
        return Ok((partition_name(hot, start), false));
    }
    let c = pool.get().await?;
    ensure_part_on(pid, &c, hot, start, true).await
}

/// Ensures current and next month partitions exist on an already-checked-out connection or
/// transaction (pass `record_cache = false` inside an uncommitted transaction).
pub async fn ensure_months_on<C: DbExt + PgGenericClient + Sync>(
    pool_id: u64,
    c: &C,
    t: Ts,
    hot_tables: &[&str],
    record_cache: bool,
) -> Res {
    let ms = month_start_utc(t);
    let next = add_months_utc(ms, 1);
    let mut missing = Vec::new();
    {
        let cache = read_rw(&ENSURED_PARTS);
        for &hot in hot_tables {
            let hs = lookup_hot_static(hot);
            for m in [ms, next] {
                if !hs.is_some_and(|s| cache.contains(&(pool_id, s, m.year(), m.month()))) {
                    missing.push((hot, m));
                }
            }
        }
    }
    for (hot, m) in missing {
        ensure_part_on(pool_id, c, hot, m, record_cache).await?;
    }
    Ok(())
}

pub async fn ensure_months(pool: &PgPool, t: Ts, hot_tables: &[&str]) -> Res {
    let ms = month_start_utc(t);
    let next = add_months_utc(ms, 1);
    let pid = pool.pool_id();
    let all_cached = {
        let cache = read_rw(&ENSURED_PARTS);
        hot_tables.iter().all(|&hot| {
            lookup_hot_static(hot).is_some_and(|s| {
                cache.contains(&(pid, s, ms.year(), ms.month()))
                    && cache.contains(&(pid, s, next.year(), next.month()))
            })
        })
    };
    if all_cached {
        return Ok(());
    }
    let c = pool.get().await?;
    ensure_months_on(pid, &c, t, hot_tables, true).await
}

pub async fn ensure_future_partitions(pool: &PgPool, now: Ts, ahead: i32) -> Res<i32> {
    const EXIST: &str = "SELECT c.relname FROM pg_class c JOIN pg_namespace n ON n.oid=c.relnamespace WHERE n.nspname='public' AND c.relname = ANY($1)";
    let (cur, pid, span) = (month_start_utc(now), pool.pool_id(), ahead.max(1));
    let months: Vec<Ts> = (0..=span).map(|off| add_months_utc(cur, off)).collect();
    let mut pending: Vec<(&'static str, Ts, String)> = Vec::new();
    {
        let cache = read_rw(&ENSURED_PARTS);
        for tbl in MANAGED_TABLES {
            for &m in &months {
                if !cache.contains(&(pid, tbl.hot_table, m.year(), m.month())) {
                    pending.push((tbl.hot_table, m, partition_name(tbl.hot_table, m)));
                }
            }
        }
    }
    if pending.is_empty() {
        return Ok(0);
    }
    let names: Vec<&str> = pending.iter().map(|(_, _, p)| p.as_str()).collect();
    let c = pool.get().await?;
    let existing: HashSet<String> = c
        .q_col::<String>(EXIST, &[&names])
        .await?
        .into_iter()
        .collect();
    let (mut ddl, mut created) = (String::new(), 0i32);
    for &(hot, start, ref part) in &pending {
        if !existing.contains(part) {
            let (qp, qh) = (quote_ident(part), quote_ident(hot));
            let (f, t) = (start.to_rfc3339(), add_months_utc(start, 1).to_rfc3339());
            write!(
                ddl,
                "CREATE TABLE IF NOT EXISTS {qp} PARTITION OF {qh} FOR VALUES FROM ('{f}') TO ('{t}');"
            ).ok();
            created += 1;
        }
    }
    if !ddl.is_empty() {
        c.batch_execute(&ddl).await?;
    }
    let mut cache = write_rw(&ENSURED_PARTS);
    for (hot, start, _) in pending {
        cache.insert((pid, hot, start.year(), start.month()));
    }
    Ok(created)
}

pub async fn list_monthly_partitions(pool: &PgPool, hot: &str) -> Res<Vec<PartitionInfo>> {
    const SQL: &str = "SELECT c.relname FROM pg_inherits i JOIN pg_class p ON p.oid=i.inhparent JOIN pg_class c ON c.oid=i.inhrelid \
        JOIN pg_namespace n ON n.oid=c.relnamespace WHERE n.nspname='public' AND p.relname=$1 AND NOT i.inhdetachpending ORDER BY c.relname ASC";
    let mut out = Vec::new();
    for name in pool.q_col::<String>(SQL, &[&hot]).await? {
        if let Some((from, to)) = parse_partition_month_bounds(hot, &name) {
            out.push(PartitionInfo { name, from, to });
        }
    }
    Ok(out)
}

pub struct Archiver {
    pool: PgPool,
    lakehouse_path: String,
    allowed_bases: Vec<std::path::PathBuf>,
}
crate::impl_opaque_debug!(Archiver, lakehouse_path);

impl Archiver {
    pub fn new(pool: PgPool, lh: impl Into<String>) -> Self {
        let raw = lh.into();
        let lakehouse_path: String =
            crate::db::str_or(raw.trim_end_matches('/'), "/var/lib/lakehouse").into();
        let allowed_bases = crate::config::lakehouse_allowed_bases("./data", &lakehouse_path);
        Self {
            pool,
            lakehouse_path,
            allowed_bases,
        }
    }
    pub fn with_allowed_bases(mut self, bases: Vec<std::path::PathBuf>) -> Self {
        self.allowed_bases = bases;
        self
    }
    async fn batch(&self, sql: &str) -> Res {
        Ok(self.pool.get().await?.batch_execute(sql).await?)
    }
    async fn set_det(&self, tbl: &str, part: &str, bounds: Option<(Ts, Ts)>) -> Res {
        const SET: &str = "UPDATE tiering_watermarks SET detaching_partition=$2, detaching_from=$3, detaching_to=$4 WHERE table_name=$1";
        const CLR: &str = "UPDATE tiering_watermarks SET detaching_partition='', detaching_from=NULL, detaching_to=NULL WHERE table_name=$1 AND detaching_partition=$2";
        if let Some((f, t)) = bounds {
            self.pool.q_exec(SET, &[&tbl, &part, &f, &t]).await?;
        } else if !part.is_empty()
            && let Err(e) = self.pool.q_exec(CLR, &[&tbl, &part]).await
        {
            warn!(table = tbl, partition = part, err = %e, "clear detaching_partition watermark failed");
        }
        Ok(())
    }
    async fn has_parquet(&self, tbl: &str, part: &str) -> Res<bool> {
        const S: &str = "SELECT EXISTS(SELECT 1 FROM ducklake_catalog.parquet_files WHERE table_name=$1 AND partition_name=$2)";
        Ok(self.pool.q_val(S, &[&tbl, &part]).await?)
    }

    async fn resolve_lakehouse_path(&self) -> Res<String> {
        const LH: &str = "SELECT value FROM ducklake_catalog.config WHERE key='lakehouse_path'";
        let raw = self
            .pool
            .q_opt_val::<String>(LH, &[])
            .await
            .ok()
            .flatten()
            .map(|s| s.trim().trim_end_matches('/').to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| self.lakehouse_path.clone());
        crate::config::validate_lakehouse_path(&raw, &self.allowed_bases)
            .map_err(|m| TieringError::Other(format!("invalid lakehouse_path: {m}")))
    }

    pub async fn run_all(&self, now: Ts) -> Res<Vec<ArchiveReport>> {
        let _ = ensure_future_partitions(&self.pool, now, 3).await?;
        let lh = self.resolve_lakehouse_path().await?;
        let mut reps = Vec::with_capacity(MANAGED_TABLES.len());
        for tbl in MANAGED_TABLES {
            reps.push(
                self.archive_table_inner(tbl.name, now, Some(&lh), false)
                    .await?,
            );
        }
        Ok(reps)
    }

    pub async fn archive_table(&self, table: &str, now: Ts) -> Res<ArchiveReport> {
        self.archive_table_inner(table, now, None, true).await
    }

    async fn archive_table_inner(
        &self,
        table: &str,
        now: Ts,
        lh: Option<&str>,
        ensure: bool,
    ) -> Res<ArchiveReport> {
        let tbl = lookup_table(table).ok_or_else(|| TieringError::UnknownTable(table.into()))?;
        let key = format!("omi_tiering:{table}");
        let res = try_advisory_with(&self.pool, &key, || {
            self.archive_locked(tbl, now, lh, ensure)
        })
        .await?;
        Ok(res.unwrap_or_else(|| ArchiveReport {
            table_name: table.into(),
            ..Default::default()
        }))
    }

    async fn archive_locked(
        &self,
        tbl: ManagedTable,
        now: Ts,
        lh_override: Option<&str>,
        ensure: bool,
    ) -> Res<ArchiveReport> {
        const WM: &str = "SELECT retention_days, cold_before, ducklake_enabled, detaching_partition, detaching_from, detaching_to FROM tiering_watermarks WHERE table_name=$1";
        const FIND: &str = "SELECT c.relname FROM pg_class c JOIN pg_namespace n ON n.oid=c.relnamespace WHERE n.nspname='public' AND c.relkind='r' AND c.relname LIKE $1 \
            AND NOT EXISTS (SELECT 1 FROM pg_inherits i WHERE i.inhrelid=c.oid AND NOT i.inhdetachpending) ORDER BY c.relname ASC";
        let p = &self.pool;
        let r = p.q_one(WM, &[&tbl.name]).await?;
        let (retention, cold_before, ducklake): (i32, Ts, bool) = (r.get(0), r.get(1), r.get(2));
        let (mut det_p, mut df, mut dt): (String, Option<Ts>, Option<Ts>) =
            (r.get(3), r.get(4), r.get(5));
        let mut rep = ArchiveReport {
            table_name: tbl.name.into(),
            new_cold_before: cold_before,
            ..Default::default()
        };
        if ensure {
            ensure_months(p, now, &[tbl.hot_table]).await?;
        }
        let lh = match lh_override {
            Some(v) => std::borrow::Cow::Borrowed(v),
            None => std::borrow::Cow::Owned(self.resolve_lakehouse_path().await?),
        };

        // Phase 1: Crash recovery of detached / pending-detach partitions (CE-F3 safe).
        let (mut cands, mut seen) = (Vec::new(), HashSet::new());
        if !det_p.is_empty() {
            let b = df
                .zip(dt)
                .or_else(|| parse_partition_month_bounds(tbl.hot_table, &det_p));
            seen.insert(det_p.clone());
            cands.push((det_p.clone(), b));
        }
        let pat = format!("{}_%", tbl.hot_table);
        for name in p.q_col::<String>(FIND, &[&pat]).await? {
            if seen.insert(name.clone())
                && let Some(b) = parse_partition_month_bounds(tbl.hot_table, &name)
            {
                cands.push((name, Some(b)));
            }
        }
        for (p_name, bounds) in cands {
            let (exists, attached, pending) = self.inspect_part(&p_name).await?;
            if !exists || (attached && !pending) {
                if p_name == det_p
                    && let Err(e) = self.set_det(tbl.name, &det_p, None).await
                {
                    warn!(table = tbl.name, partition = %det_p, err = %e, "clear stale detaching watermark failed");
                }
                continue;
            }
            if attached && pending {
                if let Some((f, t)) = bounds
                    && (p_name != det_p || df.is_none() || dt.is_none())
                {
                    self.set_det(tbl.name, &p_name, Some((f, t))).await?;
                    (det_p, df, dt) = (p_name.clone(), Some(f), Some(t));
                }
                self.finalize_detach(tbl.hot_table, &p_name).await?;
            }
            // CE-F3: Only skip export & drop if Parquet is ALREADY registered in ducklake_catalog.parquet_files.
            let old = bounds.is_some_and(|(_, t)| t <= cold_before);
            if ducklake && p_name != det_p && old && self.has_parquet(tbl.name, &p_name).await? {
                let xid: String = p.q_val("SELECT pg_current_xact_id()::text", &[]).await?;
                self.drop_if_safe(tbl.name, tbl.hot_table, &p_name, &xid)
                    .await?;
                continue;
            }
            let Some((from, to)) = bounds else {
                return Err(TieringError::Other(format!("missing bounds for {p_name}")));
            };
            let part = PartitionInfo {
                name: p_name,
                from,
                to,
            };
            if !ducklake {
                self.reattach(tbl, &part).await?;
                continue;
            }
            if part.name != det_p || df.is_none() || dt.is_none() {
                self.set_det(tbl.name, &part.name, Some((from, to))).await?;
                (det_p, df, dt) = (part.name.clone(), Some(from), Some(to));
            }
            let (arch, bytes, xid) = self.export_commit(tbl, &part, &lh, now).await?;
            self.drop_if_safe(tbl.name, tbl.hot_table, &part.name, &xid)
                .await?;
            rep.record(part.name, 0, arch, bytes, to);
        }

        // Phase 2: Archive expired monthly partitions.
        let cutoff = month_start_utc(now - chrono::Duration::days(i64::from(retention)));
        let cur_m = month_start_utc(now);
        for part in list_monthly_partitions(p, tbl.hot_table).await? {
            if ducklake
                && part.to <= cutoff
                && part.to <= cur_m
                && let Some((mig, arch, bytes)) = self.archive_one(tbl, &part, &lh, now).await?
            {
                rep.record(part.name, mig, arch, bytes, part.to);
            }
        }
        Ok(rep)
    }

    async fn inspect_part(&self, part: &str) -> Res<(bool, bool, bool)> {
        const SQL: &str = "SELECT c.oid IS NOT NULL, COALESCE(bool_or(i.inhrelid IS NOT NULL), false), COALESCE(bool_or(i.inhdetachpending), false) \
            FROM (SELECT 1) _ LEFT JOIN pg_class c ON c.oid=to_regclass($1) LEFT JOIN pg_inherits i ON i.inhrelid=c.oid GROUP BY c.oid";
        let q = format!("public.{part}");
        let r = self.pool.q_one(SQL, &[&q]).await?;
        Ok((r.get(0), r.get(1), r.get(2)))
    }

    async fn finalize_detach(&self, hot: &str, part: &str) -> Res {
        let conn = DiscardOnDrop::new(self.pool.get().await?);
        conn.batch_execute("SET lock_timeout = '250ms'").await?;
        let (qh, qp) = (quote_ident(hot), quote_ident(part));
        let sql = format!("ALTER TABLE {qh} DETACH PARTITION {qp} FINALIZE");
        let mut out = Ok(());
        for _ in 0..20 {
            let Err(e) = conn.batch_execute(&sql).await else {
                out = Ok(());
                break;
            };
            let retry = matches!(pg_sqlstate(&e), Some("40P01" | "55P03"));
            out = Err(e.into());
            if !retry {
                break;
            }
            if self
                .inspect_part(part)
                .await
                .is_ok_and(|(_, a, p)| !a || !p)
            {
                out = Ok(());
                break;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        let ok = conn.batch_execute("RESET lock_timeout").await.is_ok();
        conn.release_if_ok(ok);
        out
    }

    async fn reattach(&self, tbl: ManagedTable, part: &PartitionInfo) -> Res {
        let (qh, qp) = (quote_ident(tbl.hot_table), quote_ident(&part.name));
        let (f, t) = (part.from.to_rfc3339(), part.to.to_rfc3339());
        let sql =
            format!("ALTER TABLE {qh} ATTACH PARTITION {qp} FOR VALUES FROM ('{f}') TO ('{t}')");
        self.batch(&sql).await?;
        self.set_det(tbl.name, &part.name, None).await
    }

    async fn archive_one(
        &self,
        tbl: ManagedTable,
        part: &PartitionInfo,
        lh: &str,
        now: Ts,
    ) -> Res<Option<(i64, i64, i64)>> {
        let mig = if tbl.active_predicate.is_empty() {
            0
        } else if let Some(n) = self.rescue_active(tbl, &part.name, now).await? {
            n
        } else {
            warn!(table = tbl.name, partition = %part.name, "skipping partition archive while active rows are locked");
            return Ok(None);
        };
        self.set_det(tbl.name, &part.name, Some((part.from, part.to)))
            .await?;
        let (qh, qp) = (quote_ident(tbl.hot_table), quote_ident(&part.name));
        let det = format!("ALTER TABLE {qh} DETACH PARTITION {qp} CONCURRENTLY");
        if let Err(err) = self.batch(&det).await {
            if self
                .inspect_part(&part.name)
                .await
                .is_ok_and(|(_, a, p)| a && !p)
                && let Err(e) = self.set_det(tbl.name, &part.name, None).await
            {
                warn!(table = tbl.name, partition = %part.name, err = %e, "rollback detaching watermark after failed detach failed");
            }
            return Err(err);
        }
        match self.export_commit(tbl, part, lh, now).await {
            Ok((arch, bytes, xid)) => {
                self.drop_if_safe(tbl.name, tbl.hot_table, &part.name, &xid)
                    .await?;
                info!(table = tbl.name, partition = %part.name, rows = arch, migrated = mig, bytes, "archived partition");
                Ok(Some((mig, arch, bytes)))
            }
            Err(err) => {
                if let Err(re) = self.reattach(tbl, part).await {
                    error!(table = tbl.name, reattach_err = %re, err = %err, "reattach failed");
                }
                Err(err)
            }
        }
    }

    async fn export_commit(
        &self,
        tbl: ManagedTable,
        part: &PartitionInfo,
        lh: &str,
        now: Ts,
    ) -> Res<(i64, i64, String)> {
        const PREV: &str = "SELECT row_count, size_bytes, file_path FROM ducklake_catalog.parquet_files WHERE partition_name=$1 FOR UPDATE";
        const REG: &str = "INSERT INTO ducklake_catalog.parquet_files (table_name, partition_name, file_path, row_count, size_bytes, min_ts, max_ts, archived_at) \
            VALUES ($1,$2,$3,$4,$5,$6,$7,now()) ON CONFLICT (partition_name) DO UPDATE SET file_path=EXCLUDED.file_path, row_count=EXCLUDED.row_count, size_bytes=EXCLUDED.size_bytes, min_ts=EXCLUDED.min_ts, max_ts=EXCLUDED.max_ts, archived_at=now()";
        const WM: &str = "UPDATE tiering_watermarks SET cold_before=GREATEST(cold_before,$2), last_archived_at=now(), cold_row_count=GREATEST(0, cold_row_count+$3), cold_bytes=GREATEST(0, cold_bytes+$4), detaching_partition='', detaching_from=NULL, detaching_to=NULL WHERE table_name=$1";
        let (p_id, t_id) = (quote_ident(&part.name), quote_ident(tbl.time_column));
        let q = format!("SELECT count(*), min({t_id}), max({t_id}) FROM {p_id}");
        let r = self.pool.q_uncached_one(&q, &[]).await?;
        let (cnt, min_ts, max_ts): (i64, Option<Ts>, Option<Ts>) = (r.get(0), r.get(1), r.get(2));
        let pq = if cnt > 0 {
            let ns = now.timestamp_nanos_opt().unwrap_or(0);
            format!("{}/{}_{ns}.parquet", lh.trim_end_matches('/'), part.name)
        } else {
            String::new()
        };
        let res: Res<(i64, i64, String, Option<String>)> = async {
            let (arch, bytes) = if !pq.is_empty() {
                let (w, b) = self.export_parquet(tbl, &part.name, &pq).await?;
                if w != cnt {
                    let m = format!("row count mismatch {}: src={cnt} parquet={w}", part.name);
                    return Err(TieringError::Other(m));
                }
                (w, b)
            } else {
                (0, 0)
            };
            let mut c = self.pool.get().await?;
            let tx = c.transaction().await?;
            let (delta_rows, delta_bytes, prev_path) = if !pq.is_empty() {
                let (pr_rows, pr_bytes, pr_path) =
                    if let Some(pr) = tx.q_opt(PREV, &[&part.name]).await? {
                        (
                            pr.get::<_, i64>(0),
                            pr.get::<_, i64>(1),
                            Some(pr.get::<_, String>(2)),
                        )
                    } else {
                        (0, 0, None)
                    };
                let p: SqlArgs<'_> =
                    &[&tbl.name, &part.name, &pq, &arch, &bytes, &min_ts, &max_ts];
                tx.q_exec(REG, p).await?;
                (arch - pr_rows, bytes - pr_bytes, pr_path)
            } else {
                (0, 0, None)
            };
            if tbl.name == "photo_details" && cnt > 0 {
                let u = format!(
                    "WITH lk AS MATERIALIZED (SELECT id FROM photo_routes WHERE id IN (SELECT photo_id FROM {p_id}) ORDER BY id ASC FOR NO KEY UPDATE) \
                     UPDATE photo_routes SET detail_tier='cold' WHERE id IN (SELECT id FROM lk)"
                );
                tx.q_uncached_exec(&u, &[]).await?;
            }
            tx.q_exec(WM, &[&tbl.name, &part.to, &delta_rows, &delta_bytes])
                .await?;
            let xid: String = tx.q_val("SELECT pg_current_xact_id()::text", &[]).await?;
            tx.commit().await?;
            Ok((arch, bytes, xid, prev_path))
        }
        .await;
        match res {
            Ok((arch, bytes, xid, prev_path)) => {
                if let Some(old) = prev_path.filter(|p| !p.is_empty() && !pq.is_empty() && p != &pq)
                {
                    tokio::fs::remove_file(&old).await.ok();
                }
                Ok((arch, bytes, xid))
            }
            Err(err) => {
                if !pq.is_empty() {
                    tokio::fs::remove_file(&pq).await.ok();
                }
                Err(err)
            }
        }
    }

    async fn drop_if_safe(&self, tbl: &str, hot: &'static str, part: &str, xid: &str) -> Res {
        const WAIT: &str = "SELECT COUNT(*) FROM pg_stat_activity WHERE datname=current_database() AND pid<>pg_backend_pid() \
            AND state IN ('active','idle in transaction','idle in transaction (aborted)') AND backend_xmin IS NOT NULL AND age(backend_xmin)>=age($1::text::xid8::xid)";
        let (deadline, mut drained, mut delay_ms) = (
            Instant::now() + Duration::from_secs(5),
            xid.is_empty(),
            5u64,
        );
        while !drained && Instant::now() < deadline {
            match self.pool.q_val::<i64>(WAIT, &[&xid]).await {
                Ok(0) => drained = true,
                Err(e) => return Err(TieringError::from(e)),
                Ok(_) => {
                    tokio::time::sleep(Duration::from_millis(delay_ms)).await;
                    delay_ms = match delay_ms {
                        5 => 10,
                        10 => 25,
                        25 => 50,
                        50 => 100,
                        _ => 250,
                    };
                }
            }
        }
        if !drained {
            warn!(
                table = tbl,
                partition = %part,
                "skipping DROP; active reader snapshot still precedes archive xid"
            );
            return Ok(());
        }
        // CE-F3 defense-in-depth: never drop a non-empty detached partition lacking a Parquet catalog record.
        let p_id = quote_ident(part);
        let q = format!("SELECT EXISTS(SELECT 1 FROM {p_id} LIMIT 1)");
        if self.pool.q_uncached_val::<bool>(&q, &[]).await? && !self.has_parquet(tbl, part).await? {
            error!(table = tbl, partition = %part, "refusing DROP of unarchived non-empty partition");
            return Ok(());
        }
        self.batch(&format!("DROP TABLE IF EXISTS {p_id}")).await?;
        if let Some((from, _)) = parse_partition_month_bounds(hot, part) {
            write_rw(&ENSURED_PARTS).remove(&(self.pool.pool_id(), hot, from.year(), from.month()));
        }
        Ok(())
    }

    /// CE-F2 + CE-C3 + CE-C4: Expires overdue pending orders under strict L2->L3->L4 lock DAG
    /// while preserving in-flight/captured PayPal payments, then rescues active rows with L1 + NOWAIT.
    async fn rescue_active(&self, tbl: ManagedTable, part: &str, now: Ts) -> Res<Option<i64>> {
        if tbl.pk_column.is_empty() || tbl.active_predicate.is_empty() {
            return Ok(Some(0));
        }
        let (p_id, pk_id, pred) = (
            quote_ident(part),
            quote_ident(tbl.pk_column),
            tbl.active_predicate,
        );
        let mut c = self.pool.get().await?;
        if tbl.name == "orders" {
            expire_due_orders(&mut c, &p_id, now).await?;
        }
        let u_expr = if tbl.name == "orders" {
            "user_id::text"
        } else {
            "''::text"
        };
        let csql =
            format!("SELECT {pk_id}::text, {u_expr} FROM {p_id} WHERE {pred} ORDER BY {pk_id} ASC");
        let rows = c.query(&csql, &[]).await?;
        let cands: Vec<(String, String)> = rows.into_iter().map(|r| (r.get(0), r.get(1))).collect();
        if cands.is_empty() {
            return Ok(Some(0));
        }
        let tx = c.transaction().await?;
        let rkeys: Vec<String> = cands
            .iter()
            .map(|(pk, _)| format!("rehydrate:{}:{pk}", tbl.name))
            .collect();
        let locked: HashSet<&str> = cands.iter().map(|(pk, _)| pk.as_str()).collect();
        let mut subs = BTreeSet::new();
        for (_, u) in cands.iter().filter(|(_, u)| !u.is_empty()) {
            subs.insert(fnv1a_64(format!("omi:sub_lifecycle:{u}").as_bytes()) as i64);
        }
        let sub_locks: Vec<i64> = subs.into_iter().collect();
        const LOCK_SQL: &str = "WITH t1 AS MATERIALIZED (SELECT k FROM unnest($1::text[]) WITH ORDINALITY u(k,i) ORDER BY i), \
            t2 AS MATERIALIZED (SELECT k FROM unnest($2::bigint[]) WITH ORDINALITY u(k,i) ORDER BY i) \
            SELECT (SELECT COALESCE(bool_and(pg_try_advisory_xact_lock(hashtextextended(k,0))), true) FROM t1) \
               AND (SELECT COALESCE(bool_and(pg_try_advisory_xact_lock(k)), true) FROM t2)";
        if !tx.q_val::<bool>(LOCK_SQL, &[&rkeys, &sub_locks]).await? {
            return Ok(None);
        }
        let fsql = format!(
            "SELECT {pk_id}::text FROM {p_id} WHERE {pred} ORDER BY {pk_id} ASC FOR UPDATE NOWAIT"
        );
        let rows = match tx.query(&fsql, &[]).await {
            Ok(rs) => rs,
            Err(e) if pg_sqlstate(&e) == Some("55P03") => return Ok(None),
            Err(e) => return Err(TieringError::from(e)),
        };
        if rows
            .iter()
            .any(|r| !locked.contains(r.get::<_, String>(0).as_str()))
        {
            return Ok(None);
        }
        const COL_SQL: &str = "SELECT string_agg(quote_ident(column_name), ', ' ORDER BY ordinal_position), \
            string_agg(CASE WHEN column_name=$2 THEN '$1::timestamptz' ELSE quote_ident(column_name) END, ', ' ORDER BY ordinal_position) \
            FROM information_schema.columns WHERE table_schema='public' AND table_name=$1";
        let cr = tx
            .q_one(COL_SQL, &[&tbl.hot_table, &tbl.time_column])
            .await?;
        let (Some(qcols), Some(sels)): (Option<String>, Option<String>) = (cr.get(0), cr.get(1))
        else {
            return Err(TieringError::Other("no columns discovered".into()));
        };
        let qh = quote_ident(tbl.hot_table);
        let mv = format!(
            "WITH moved AS (DELETE FROM {p_id} WHERE {pred} RETURNING *) INSERT INTO {qh} ({qcols}) SELECT {sels} FROM moved"
        );
        let moved = tx.execute(&mv, &[&now]).await? as i64;
        tx.commit().await?;
        Ok(Some(moved))
    }

    async fn export_parquet(&self, tbl: ManagedTable, part: &str, pq: &str) -> Res<(i64, i64)> {
        if let Some(parent) = std::path::Path::new(pq).parent().and_then(|p| p.to_str()) {
            crate::config::validate_lakehouse_path(parent, &self.allowed_bases)
                .map_err(|m| TieringError::Other(format!("invalid parquet directory: {m}")))?;
        } else {
            return Err(TieringError::Other("invalid parquet path".into()));
        }
        if pq
            .bytes()
            .any(|b| b < 0x20 || b == 0x7f || matches!(b, b'\'' | b'"' | b';' | b'\\'))
        {
            return Err(TieringError::Other(
                "parquet path contains forbidden characters".into(),
            ));
        }
        let c = self.pool.get().await?;
        let ns = Utc::now().timestamp_nanos_opt().unwrap_or(0);
        let stg = quote_ident(&format!("_omi_stage_{ns}"));
        let (esc, qp) = (pq.replace('\'', "''"), quote_ident(part));
        let res = async {
            let ct = format!("CREATE TEMP TABLE {stg} AS SELECT {} FROM {qp} ORDER BY {}", tbl.export_select_sql, tbl.sort_columns);
            c.batch_execute(&ct).await?;
            let cp = format!("COPY (SELECT * FROM pg_temp.{stg}) TO '{esc}' (FORMAT parquet, COMPRESSION zstd)");
            c.batch_execute(&cp).await?;
            let dbl = esc.replace('\'', "''");
            let msql = format!(
                "SELECT COALESCE(r['n']::bigint, 0), COALESCE(r['b']::bigint, 0) \
                 FROM duckdb.query('SELECT sum(rg.n)::BIGINT AS n, sum(rg.b)::BIGINT AS b FROM (SELECT max(row_group_num_rows) AS n, sum(total_compressed_size) AS b FROM parquet_metadata(''{dbl}'') GROUP BY row_group_id) rg') r"
            );
            let r = c.q_uncached_one(&msql, &[]).await?;
            Ok((r.get(0), r.get(1)))
        }.await;
        let ds = format!("DROP TABLE IF EXISTS pg_temp.{stg}");
        c.batch_execute(&ds).await.ok();
        res
    }
}

async fn expire_due_orders(c: &mut PgClient, p_id: &str, now: Ts) -> Res {
    const PAY: &str = "SELECT id, order_id, status, COALESCE(raw_callback->>'capture_state', '') FROM order_payments_hot WHERE order_id = ANY($1) ORDER BY id ASC FOR UPDATE";
    const CL: &str =
        "UPDATE order_payments_hot SET status='closed' WHERE id = ANY($1) AND status='initiated'";
    const DEC: &str = "WITH lk AS MATERIALIZED (SELECT id FROM coupons WHERE id = ANY($1) ORDER BY id ASC FOR UPDATE) \
        UPDATE coupons c SET used_count=GREATEST(0, c.used_count - d.n) FROM unnest($1::uuid[], $2::int[]) AS d(id, n) WHERE c.id=d.id AND c.id IN (SELECT id FROM lk)";
    let tx = c.transaction().await?;
    // L2: Lock overdue pending orders in canonical PK order.
    let dsql = format!(
        "SELECT id, coupon_id FROM {p_id} WHERE status='pending' AND expires_at<=$1 ORDER BY id ASC FOR UPDATE SKIP LOCKED"
    );
    let due = tx.query(&dsql, &[&now]).await?;
    if due.is_empty() {
        tx.commit().await?;
        return Ok(());
    }
    let due_ids: Vec<Uuid> = due.iter().map(|r| r.get(0)).collect();
    // L3: Lock order_payments_hot in canonical id ASC order (CE-C3) + CE-C4 PayPal capture fence.
    let (mut prot, mut init) = (HashSet::new(), Vec::new());
    for r in tx.q_all(PAY, &[&due_ids]).await? {
        let (pid, oid, st, cs): (Uuid, Uuid, String, String) =
            (r.get(0), r.get(1), r.get(2), r.get(3));
        if st == "succeeded"
            || (st == "initiated" && matches!(cs.as_str(), "capturing" | "captured"))
        {
            prot.insert(oid);
        } else if st == "initiated" {
            init.push((pid, oid));
        }
    }
    let (mut exp_ids, mut decs): (Vec<Uuid>, BTreeMap<Uuid, i32>) = (Vec::new(), BTreeMap::new());
    for r in &due {
        let oid: Uuid = r.get(0);
        if !prot.contains(&oid) {
            exp_ids.push(oid);
            if let Some(cid) = r.get::<_, Option<Uuid>>(1) {
                *decs.entry(cid).or_default() += 1;
            }
        }
    }
    if !exp_ids.is_empty() {
        let usql =
            format!("UPDATE {p_id} SET status='expired' WHERE id = ANY($1) AND status='pending'");
        tx.execute(&usql, &[&exp_ids]).await?;
        let close_ids: Vec<Uuid> = init
            .into_iter()
            .filter_map(|(p, o)| (!prot.contains(&o)).then_some(p))
            .collect();
        if !close_ids.is_empty() {
            tx.q_exec(CL, &[&close_ids]).await?;
        }
        // L4: Lock & decrement coupons in canonical id ASC order.
        if !decs.is_empty() {
            let (cids, cnts): (Vec<Uuid>, Vec<i32>) = decs.into_iter().unzip();
            tx.q_exec(DEC, &[&cids, &cnts]).await?;
        }
    }
    tx.commit().await?;
    Ok(())
}

#[derive(Clone)]
pub struct Rehydrator {
    pool: PgPool,
}
crate::impl_opaque_debug!(Rehydrator);

impl Rehydrator {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// CE-F4: Acquires `pg_advisory_xact_lock_shared(omi_tiering:{table})` matching `Archiver`'s exclusive lock.
    async fn begin<'a>(
        &self,
        c: &'a mut PgClient,
        tbl: &str,
        hot: &str,
        id: &str,
        now: Ts,
    ) -> Res<PgTx<'a>> {
        const LK: &str = "SELECT pg_advisory_xact_lock_shared(hashtextextended($1, 0)), pg_advisory_xact_lock(hashtextextended($2, 0))";
        ensure_months_on(self.pool.pool_id(), c, now, &[hot], true).await?;
        let tx = c.transaction().await?;
        let (tlk, rlk) = (
            format!("omi_tiering:{tbl}"),
            format!("rehydrate:{tbl}:{id}"),
        );
        tx.q_exec(LK, &[&tlk, &rlk]).await?;
        Ok(tx)
    }

    async fn prep_cold(
        &self,
        tx: &PgTx<'_>,
        (tbl, hot, pk): (&str, &str, &str),
        id: Uuid,
        det: &str,
        src: Ts,
        now: Ts,
    ) -> Res<Ts> {
        const TS: &str = "SELECT GREATEST(now(), COALESCE((SELECT cold_before FROM tiering_watermarks WHERE table_name=$1), now()), $2::timestamptz + interval '1 microsecond')";
        let ts: Ts = tx.q_val(TS, &[&tbl, &src]).await?;
        if month_start_utc(ts) != month_start_utc(now) {
            ensure_months_on(self.pool.pool_id(), tx, ts, &[hot], false).await?;
        }
        let qpk = quote_ident(pk);
        let del_hot = format!("DELETE FROM {} WHERE {qpk}=$1", quote_ident(hot));
        tx.q_exec(&del_hot, &[&id]).await?;
        if !det.is_empty() && table_exists(tx, det).await? {
            let del_det = format!("DELETE FROM {} WHERE {qpk}=$1", quote_ident(det));
            tx.q_uncached_exec(&del_det, &[&id]).await?;
        }
        Ok(ts)
    }

    pub async fn rehydrate_photo_detail(&self, pid: &str, p: PhotoDetailPatch) -> Res<bool> {
        const HOT: &str = "WITH pr_lk AS MATERIALIZED (SELECT 1 FROM photo_routes WHERE id=$1 FOR UPDATE), \
            tgt AS (SELECT created_at FROM photo_details_hot WHERE photo_id=$1 AND (SELECT COUNT(*) FROM pr_lk)>=0 ORDER BY created_at DESC LIMIT 1 FOR UPDATE), \
            upd AS (UPDATE photo_details_hot h SET title=COALESCE($2, h.title), description=COALESCE($3, h.description), ai_description=COALESCE($4, h.ai_description), raw_exif=COALESCE($5, h.raw_exif, '{}'::jsonb) \
                FROM tgt WHERE h.photo_id=$1 AND h.created_at=tgt.created_at RETURNING 1), \
            set_hot AS (UPDATE photo_routes SET detail_tier='hot' WHERE id=$1 AND detail_tier<>'hot' AND EXISTS (SELECT 1 FROM upd)) \
            SELECT EXISTS (SELECT 1 FROM upd), \
                   COALESCE((SELECT detaching_partition FROM tiering_watermarks WHERE table_name='photo_details'), ''), \
                   (to_regprocedure('ducklake_catalog.read_photo_details_by_ids(uuid[])') IS NOT NULL)";
        const FAST: &str = "SELECT COALESCE($2, title), COALESCE($3, description), COALESCE($4, ai_description), COALESCE($5, raw_exif, '{}'::jsonb), created_at, user_id, original_name, upload_ip, user_agent \
            FROM ducklake_catalog.read_photo_details_by_ids(ARRAY[$1::uuid]) ORDER BY created_at DESC LIMIT 1";
        const VIEW: &str = "SELECT COALESCE($2, title), COALESCE($3, description), COALESCE($4, ai_description), COALESCE($5, raw_exif, '{}'::jsonb), created_at, user_id, original_name, upload_ip, user_agent \
            FROM v_photo_details WHERE photo_id=$1 ORDER BY created_at DESC LIMIT 1";
        const INS: &str = "WITH ins AS (INSERT INTO photo_details_hot (photo_id, user_id, original_name, title, description, raw_exif, ai_description, upload_ip, user_agent, created_at) \
                VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10) RETURNING photo_id), \
            sh AS (UPDATE photo_routes SET detail_tier='hot' WHERE id=$1 AND detail_tier<>'hot') \
            INSERT INTO ducklake_catalog.tombstones (table_name, row_id, superseded_before, created_at) \
            SELECT 'photo_details', photo_id, $10, now() FROM ins \
            ON CONFLICT (table_name, row_id) DO UPDATE SET superseded_before=GREATEST(ducklake_catalog.tombstones.superseded_before, EXCLUDED.superseded_before)";
        let pid_u = Uuid::parse_str(pid.trim())
            .map_err(|e| TieringError::Other(format!("invalid photo_id {pid:?}: {e}")))?;
        let (now, mut c) = (Utc::now(), self.pool.get().await?);
        let tx = self
            .begin(&mut c, "photo_details", "photo_details_hot", pid, now)
            .await?;
        let ex = p.raw_exif.filter(|v| !v.is_null());
        let args: SqlArgs<'_> = &[&pid_u, &p.title, &p.description, &p.ai_description, &ex];
        let hr = tx.q_one(HOT, args).await?;
        let (hit, det, has_fast): (bool, String, bool) = (hr.get(0), hr.get(1), hr.get(2));
        if hit {
            tx.commit().await?;
            return Ok(false);
        }
        let s = tx
            .q_opt(
                if has_fast && det.is_empty() {
                    FAST
                } else {
                    VIEW
                },
                args,
            )
            .await?
            .ok_or(TieringError::RowNotFound)?;
        let (t, d, ai, ex, src_ts): (String, String, String, Value, Ts) =
            (s.get(0), s.get(1), s.get(2), s.get(3), s.get(4));
        let (uid, oname, ip, ua): (Option<Uuid>, String, Option<IpAddr>, String) =
            (s.get(5), s.get(6), s.get(7), s.get(8));
        let ts = self
            .prep_cold(
                &tx,
                ("photo_details", "photo_details_hot", "photo_id"),
                pid_u,
                &det,
                src_ts,
                now,
            )
            .await?;
        tx.q_exec(
            INS,
            &[&pid_u, &uid, &oname, &t, &d, &ex, &ai, &ip, &ua, &ts],
        )
        .await?;
        tx.commit().await?;
        Ok(true)
    }

    pub async fn rehydrate_ticket(&self, tid: &str, p: TicketPatch) -> Res<bool> {
        const HOT: &str = "WITH tgt AS (SELECT created_at FROM tickets_hot WHERE id=$1 ORDER BY created_at DESC LIMIT 1 FOR UPDATE), \
            upd AS (UPDATE tickets_hot h SET subject=COALESCE($2, h.subject), content=COALESCE($3, h.content), status=COALESCE($4, h.status), \
                closed_at=COALESCE($5, CASE WHEN $4::text IS NOT NULL AND $4::text <> 'closed' THEN NULL::timestamptz ELSE h.closed_at END) \
                FROM tgt WHERE h.id=$1 AND h.created_at=tgt.created_at RETURNING 1) \
            SELECT EXISTS (SELECT 1 FROM upd), \
                   COALESCE((SELECT detaching_partition FROM tiering_watermarks WHERE table_name='tickets'), ''), \
                   (to_regprocedure('ducklake_catalog.read_tickets_by_ids(uuid[])') IS NOT NULL)";
        const FAST: &str = "SELECT COALESCE($2, subject), COALESCE($3, content), COALESCE($4, status), \
            COALESCE($5, CASE WHEN $4::text IS NOT NULL AND $4::text <> 'closed' THEN NULL::timestamptz ELSE closed_at END), created_at, issue_no, user_id \
            FROM ducklake_catalog.read_tickets_by_ids(ARRAY[$1::uuid]) ORDER BY created_at DESC LIMIT 1";
        const VIEW: &str = "SELECT COALESCE($2, subject), COALESCE($3, content), COALESCE($4, status), \
            COALESCE($5, CASE WHEN $4::text IS NOT NULL AND $4::text <> 'closed' THEN NULL::timestamptz ELSE closed_at END), created_at, issue_no, user_id \
            FROM v_tickets WHERE id=$1 ORDER BY created_at DESC LIMIT 1";
        const INS: &str = "WITH ins AS (INSERT INTO tickets_hot (id, issue_no, user_id, subject, content, status, closed_at, created_at) \
                VALUES ($1,$2,$3,$4,$5,$6,$7,$8) RETURNING id) \
            INSERT INTO ducklake_catalog.tombstones (table_name, row_id, superseded_before, created_at) \
            SELECT 'tickets', id, $8, now() FROM ins \
            ON CONFLICT (table_name, row_id) DO UPDATE SET superseded_before=GREATEST(ducklake_catalog.tombstones.superseded_before, EXCLUDED.superseded_before)";
        let tid_u = Uuid::parse_str(tid.trim())
            .map_err(|e| TieringError::Other(format!("invalid ticket_id {tid:?}: {e}")))?;
        let (now, mut c) = (Utc::now(), self.pool.get().await?);
        let tx = self
            .begin(&mut c, "tickets", "tickets_hot", tid, now)
            .await?;
        let args: SqlArgs<'_> = &[&tid_u, &p.subject, &p.content, &p.status, &p.closed_at];
        let hr = tx.q_one(HOT, args).await?;
        let (hit, det, has_fast): (bool, String, bool) = (hr.get(0), hr.get(1), hr.get(2));
        if hit {
            tx.commit().await?;
            return Ok(false);
        }
        let s = tx
            .q_opt(
                if has_fast && det.is_empty() {
                    FAST
                } else {
                    VIEW
                },
                args,
            )
            .await?
            .ok_or(TieringError::RowNotFound)?;
        let (sub, cnt, st, cl): (String, String, String, Option<Ts>) =
            (s.get(0), s.get(1), s.get(2), s.get(3));
        let (src_ts, ino, uid): (Ts, String, Uuid) = (s.get(4), s.get(5), s.get(6));
        let ts = self
            .prep_cold(
                &tx,
                ("tickets", "tickets_hot", "id"),
                tid_u,
                &det,
                src_ts,
                now,
            )
            .await?;
        let ins: SqlArgs<'_> = &[&tid_u, &ino, &uid, &sub, &cnt, &st, &cl, &ts];
        tx.q_exec(INS, ins).await?;
        tx.commit().await?;
        Ok(true)
    }
}
