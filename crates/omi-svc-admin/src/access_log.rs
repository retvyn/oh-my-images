use std::collections::HashMap;

use chrono::{DateTime, Datelike, Utc};
use omi_core::db::PgPool;
use omi_core::model::AppError;
use omi_core::tiering;
use uuid::Uuid;

const INSERT_BATCH_SQL: &str =
    "INSERT INTO access_log_batches (batch_id) VALUES ($1) ON CONFLICT (batch_id) DO NOTHING";

const INSERT_LOGS_SQL: &str = "INSERT INTO photo_access_logs_hot \
 (accessed_at, photo_id, user_id, storage_id, bytes_sent, referer_domain, status_code, client_ip, is_cloud_processed) \
 SELECT t.accessed_at, t.photo_id, t.user_id, t.storage_id, t.bytes_sent, t.referer_domain, t.status_code, NULLIF(t.client_ip, '')::inet, t.is_cloud_processed \
 FROM UNNEST($1::timestamptz[], $2::uuid[], $3::uuid[], $4::uuid[], $5::bigint[], $6::text[], $7::smallint[], $8::text[], $9::boolean[]) \
 AS t(accessed_at, photo_id, user_id, storage_id, bytes_sent, referer_domain, status_code, client_ip, is_cloud_processed)";

const UPSERT_ROLLUPS_SQL: &str = "INSERT INTO billing_usage_rollups_hot \
 (bucket_time, user_id, group_id, storage_id, upload_count, bytes_in, bytes_out, request_count) \
 SELECT t.bucket_time, t.user_id, t.group_id, t.storage_id, 0, 0, t.bytes_out, t.request_count \
 FROM UNNEST($1::timestamptz[], $2::uuid[], $3::uuid[], $4::uuid[], $5::bigint[], $6::bigint[]) \
 AS t(bucket_time, user_id, group_id, storage_id, bytes_out, request_count) \
 ON CONFLICT (bucket_time, user_id, group_id, storage_id) DO UPDATE SET \
 bytes_out = billing_usage_rollups_hot.bytes_out + EXCLUDED.bytes_out, request_count = billing_usage_rollups_hot.request_count + EXCLUDED.request_count";

/// Structured access log entry for [`flush_access_log_batch`].
#[derive(Debug, Clone)]
pub struct AccessLogEntry {
    pub accessed_at: DateTime<Utc>,
    pub photo_id: Uuid,
    pub user_id: Option<Uuid>,
    pub group_id: Option<Uuid>,
    pub storage_id: Uuid,
    pub bytes_sent: i64,
    pub referer_domain: String,
    pub status_code: i16,
    pub client_ip: String,
    pub is_cloud_processed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct RollupKey(DateTime<Utc>, Option<Uuid>, Option<Uuid>, Uuid);
type RollupMap = HashMap<RollupKey, (i64, i64)>;

/// Columnar batch buffers ready for atomic PostgreSQL `UNNEST` insertion and rollup upsert.
pub struct AccessLogBatchColumns {
    ts: Vec<DateTime<Utc>>,
    pids: Vec<Uuid>,
    uids: Vec<Option<Uuid>>,
    sids: Vec<Uuid>,
    bytes: Vec<i64>,
    refs: Vec<String>,
    codes: Vec<i16>,
    ips: Vec<String>,
    clouds: Vec<bool>,
    rb: Vec<DateTime<Utc>>,
    ru: Vec<Option<Uuid>>,
    rg: Vec<Option<Uuid>>,
    rs: Vec<Uuid>,
    rbo: Vec<i64>,
    rrq: Vec<i64>,
}

impl AccessLogBatchColumns {
    pub fn from_iter(cap: usize, iter: impl IntoIterator<Item = AccessLogEntry>) -> Self {
        let (mut ts, mut pids, mut uids, mut sids) = (
            Vec::with_capacity(cap),
            Vec::with_capacity(cap),
            Vec::with_capacity(cap),
            Vec::with_capacity(cap),
        );
        let (mut bytes, mut refs, mut codes, mut ips, mut clouds) = (
            Vec::with_capacity(cap),
            Vec::with_capacity(cap),
            Vec::with_capacity(cap),
            Vec::with_capacity(cap),
            Vec::with_capacity(cap),
        );
        let mut rollups = RollupMap::new();
        for e in iter {
            let s = e.accessed_at.timestamp();
            let bkt = DateTime::from_timestamp(s - s.rem_euclid(3600), 0).unwrap_or(e.accessed_at);
            let agg = rollups
                .entry(RollupKey(bkt, e.user_id, e.group_id, e.storage_id))
                .or_default();
            agg.0 = agg.0.saturating_add(e.bytes_sent);
            agg.1 = agg.1.saturating_add(1);
            ts.push(e.accessed_at);
            pids.push(e.photo_id);
            uids.push(e.user_id);
            sids.push(e.storage_id);
            bytes.push(e.bytes_sent);
            refs.push(e.referer_domain);
            codes.push(e.status_code);
            ips.push(e.client_ip);
            clouds.push(e.is_cloud_processed);
        }
        // D10-06: sort keys so concurrent UPSERTs lock rollup rows in a deterministic order.
        let mut sorted: Vec<_> = rollups.into_iter().collect();
        sorted.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        let m = sorted.len();
        let (mut rb, mut ru, mut rg, mut rs, mut rbo, mut rrq) = (
            Vec::with_capacity(m),
            Vec::with_capacity(m),
            Vec::with_capacity(m),
            Vec::with_capacity(m),
            Vec::with_capacity(m),
            Vec::with_capacity(m),
        );
        for (rk, (bytes_out, reqs)) in sorted {
            rb.push(rk.0);
            ru.push(rk.1);
            rg.push(rk.2);
            rs.push(rk.3);
            rbo.push(bytes_out);
            rrq.push(reqs);
        }
        Self {
            ts,
            pids,
            uids,
            sids,
            bytes,
            refs,
            codes,
            ips,
            clouds,
            rb,
            ru,
            rg,
            rs,
            rbo,
            rrq,
        }
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.pids.is_empty()
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.pids.len()
    }
}

/// Service-layer persistence gateway for delivery access logs and hourly billing rollups.
#[derive(Clone)]
pub struct AccessLogStore {
    pool: PgPool,
}
omi_core::impl_opaque_debug!(AccessLogStore);

impl AccessLogStore {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    pub async fn flush_columns(
        &self,
        batch_id: Uuid,
        cols: &AccessLogBatchColumns,
    ) -> Result<bool, AppError> {
        flush_columns(&self.pool, batch_id, cols).await
    }
}

/// Delegates to `tiering::ensure_months` (backed by `ENSURED_PARTS`), collapsing adjacent rows in the same month.
async fn ensure_batch_months(
    pool: &PgPool,
    table: &str,
    ts: &[DateTime<Utc>],
) -> Result<(), AppError> {
    let mut last_ym = None;
    for &t in ts {
        let ym = (t.year(), t.month());
        if last_ym != Some(ym) {
            tiering::ensure_months(pool, t, &[table])
                .await
                .map_err(|err| {
                    AppError::internal(
                        "ACCESS_LOG_PARTITION_ERROR",
                        format!("ensure partition {table}: {err}"),
                    )
                })?;
            last_ym = Some(ym);
        }
    }
    Ok(())
}

async fn flush_columns(
    pool: &PgPool,
    batch_id: Uuid,
    cols: &AccessLogBatchColumns,
) -> Result<bool, AppError> {
    if cols.is_empty() {
        return Ok(false);
    }
    ensure_batch_months(pool, "photo_access_logs_hot", &cols.ts).await?;
    ensure_batch_months(pool, "billing_usage_rollups_hot", &cols.rb).await?;
    let ref_s: Vec<&str> = cols.refs.iter().map(String::as_str).collect();
    let mut c = pool.get().await?;
    let tx = c.transaction().await?;
    let b_stmt = tx.prepare_cached(INSERT_BATCH_SQL).await?;
    if tx.execute(&b_stmt, &[&batch_id]).await? == 0 {
        tx.commit().await?;
        return Ok(false);
    }
    let l_stmt = tx.prepare_cached(INSERT_LOGS_SQL).await?;
    tx.execute(
        &l_stmt,
        &[
            &cols.ts,
            &cols.pids,
            &cols.uids,
            &cols.sids,
            &cols.bytes,
            &ref_s,
            &cols.codes,
            &cols.ips,
            &cols.clouds,
        ],
    )
    .await?;
    if !cols.rb.is_empty() {
        let r_stmt = tx.prepare_cached(UPSERT_ROLLUPS_SQL).await?;
        tx.execute(
            &r_stmt,
            &[&cols.rb, &cols.ru, &cols.rg, &cols.rs, &cols.rbo, &cols.rrq],
        )
        .await?;
    }
    tx.commit().await?;
    Ok(true)
}

/// D10-06: Atomically inserts `photo_access_logs_hot` rows and updates sorted
/// `billing_usage_rollups_hot` counters in a single transaction, deduplicated by `batch_id`
/// in `access_log_batches`. Returns `Ok(false)` when `batch_id` was already applied or `entries`
/// is empty.
pub async fn flush_access_log_batch(
    pool: &PgPool,
    batch_id: Uuid,
    entries: &[AccessLogEntry],
) -> Result<bool, AppError> {
    if entries.is_empty() {
        return Ok(false);
    }
    let cols = AccessLogBatchColumns::from_iter(entries.len(), entries.iter().cloned());
    flush_columns(pool, batch_id, &cols).await
}
