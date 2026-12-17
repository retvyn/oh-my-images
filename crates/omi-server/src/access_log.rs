use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::Duration;

use axum::http::HeaderValue;
use chrono::{DateTime, Datelike, Utc};
use omi_core::db::PgPool;
use omi_core::model::AppError;
use omi_core::tiering;
use omi_svc_admin::security::extract_referer_host_fast;
use omi_svc_media::DeliveryRecord;
use tokio::sync::{mpsc, oneshot};
use tracing::warn;
use uuid::Uuid;

const CHANNEL_CAPACITY: usize = 32_768;
const BATCH_SIZE: usize = 2_000;
const MAX_BUFFERED_EVENTS: usize = BATCH_SIZE * 4;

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

static ACCESS_LOG_DROPPED: AtomicI64 = AtomicI64::new(0);

pub fn access_log_dropped_total() -> i64 {
    ACCESS_LOG_DROPPED.load(Ordering::Relaxed)
}

pub fn extract_referer_domain(raw: &str) -> String {
    let t = raw.trim();
    if t.is_empty() {
        String::new()
    } else if let Some(h) = extract_referer_host_fast(t)
        && !h.contains(':')
    {
        h.chars().take(255).collect()
    } else {
        url::Url::parse(t)
            .ok()
            .and_then(|u| {
                u.host_str()
                    .map(|h| h.trim().to_ascii_lowercase().chars().take(255).collect())
            })
            .unwrap_or_default()
    }
}

struct DeliveryEvent {
    at: DateTime<Utc>,
    rec: Arc<DeliveryRecord>,
    bytes: i64,
    referer: Option<HeaderValue>,
    status: i16,
    ip: Option<IpAddr>,
    is_cloud: bool,
}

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

struct BatchColumns {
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

impl BatchColumns {
    fn from_iter(cap: usize, iter: impl IntoIterator<Item = AccessLogEntry>) -> Self {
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
    fn is_empty(&self) -> bool {
        self.pids.is_empty()
    }
}

enum CollectorMsg {
    Record(DeliveryEvent),
    Barrier(oneshot::Sender<()>, bool),
}

pub struct AccessLogCollector {
    tx: Option<mpsc::Sender<CollectorMsg>>,
}

impl std::fmt::Debug for AccessLogCollector {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AccessLogCollector")
            .field("active", &self.tx.is_some())
            .finish()
    }
}

impl AccessLogCollector {
    pub fn new(pool: PgPool) -> Self {
        let Ok(h) = tokio::runtime::Handle::try_current() else {
            return Self { tx: None };
        };
        let (tx, rx) = mpsc::channel(CHANNEL_CAPACITY);
        h.spawn(collector_loop(pool, rx));
        Self { tx: Some(tx) }
    }

    #[inline]
    pub fn is_active(&self) -> bool {
        self.tx.is_some()
    }

    #[cfg(any(test, feature = "test-utils"))]
    pub fn closed_for_test() -> Self {
        Self {
            tx: Some(mpsc::channel(1).0),
        }
    }

    /// Non-blocking zero-alloc delivery capture; referer/IP/UUID parsing runs off-thread.
    #[inline]
    pub fn record_delivery(
        &self,
        rec: Arc<DeliveryRecord>,
        bytes: i64,
        referer: Option<HeaderValue>,
        status: i16,
        ip: Option<IpAddr>,
        is_cloud: bool,
    ) {
        let Some(ref tx) = self.tx else { return };
        if rec.photo_id.is_empty() || rec.storage_id.is_empty() {
            return;
        }
        let ev = DeliveryEvent {
            at: Utc::now(),
            rec,
            bytes,
            referer,
            status,
            ip,
            is_cloud,
        };
        if let Err(err) = tx.try_send(CollectorMsg::Record(ev)) {
            let n = ACCESS_LOG_DROPPED.fetch_add(1, Ordering::Relaxed) + 1;
            if n == 1 || n % 1000 == 0 {
                warn!(
                    dropped_total = n,
                    err = %err,
                    "access_log: channel full or closed, dropping entry"
                );
            }
        }
    }

    async fn barrier(&self, shutdown: bool) {
        let Some(ref tx) = self.tx else { return };
        let (dtx, drx) = oneshot::channel();
        if tx.send(CollectorMsg::Barrier(dtx, shutdown)).await.is_ok() {
            let _ = tokio::time::timeout(Duration::from_secs(10), drx).await;
        }
    }

    pub async fn flush(&self) {
        self.barrier(false).await;
    }

    pub async fn close(&self) {
        self.barrier(true).await;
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
    cols: &BatchColumns,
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
    let cols = BatchColumns::from_iter(entries.len(), entries.iter().cloned());
    flush_columns(pool, batch_id, &cols).await
}

struct FlushCtx {
    pool: PgPool,
    batch: Vec<DeliveryEvent>,
    pending: Option<(Uuid, BatchColumns)>,
}

impl FlushCtx {
    #[inline]
    fn is_idle(&self) -> bool {
        self.batch.is_empty() && self.pending.is_none()
    }

    async fn push(&mut self, ev: DeliveryEvent) {
        self.batch.push(ev);
        if self.batch.len() >= BATCH_SIZE {
            self.flush().await;
        }
        if self.batch.len() > MAX_BUFFERED_EVENTS {
            let drop_n = self.batch.len() - MAX_BUFFERED_EVENTS;
            self.batch.drain(..drop_n);
            ACCESS_LOG_DROPPED.fetch_add(drop_n as i64, Ordering::Relaxed);
        }
    }

    async fn flush_with_retry(&self, batch_id: Uuid, cols: &BatchColumns) -> bool {
        for attempt in 0..2 {
            match flush_columns(&self.pool, batch_id, cols).await {
                Ok(_) => return true,
                Err(err) if attempt == 0 => {
                    warn!(batch_id = %batch_id, count = cols.pids.len(), err = %err, "access_log: retrying atomic batch");
                }
                Err(err) => {
                    warn!(batch_id = %batch_id, count = cols.pids.len(), err = %err, "access_log: atomic batch failed");
                    return false;
                }
            }
        }
        false
    }

    async fn flush(&mut self) {
        if let Some((bid, ref cols)) = self.pending {
            if self.flush_with_retry(bid, cols).await {
                self.pending = None;
            } else {
                return;
            }
        }
        if self.batch.is_empty() {
            return;
        }
        let n = self.batch.len();
        let opt_u = |s: Option<&str>| s.and_then(|v| Uuid::parse_str(v.trim()).ok());
        let cols = BatchColumns::from_iter(
            n,
            self.batch.drain(..).filter_map(|ev| {
                let pid = Uuid::parse_str(ev.rec.photo_id.trim()).ok()?;
                let sid = Uuid::parse_str(ev.rec.storage_id.trim()).ok()?;
                Some(AccessLogEntry {
                    accessed_at: ev.at,
                    photo_id: pid,
                    user_id: opt_u(ev.rec.user_id.as_deref()),
                    group_id: opt_u(
                        Some(ev.rec.group_id.as_str()).filter(|g| !g.trim().is_empty()),
                    ),
                    storage_id: sid,
                    bytes_sent: ev.bytes,
                    referer_domain: ev
                        .referer
                        .as_ref()
                        .and_then(|v| v.to_str().ok())
                        .map(extract_referer_domain)
                        .unwrap_or_default(),
                    status_code: ev.status,
                    client_ip: ev.ip.map(|a| a.to_string()).unwrap_or_default(),
                    is_cloud_processed: ev.is_cloud,
                })
            }),
        );
        if cols.is_empty() {
            return;
        }
        let batch_id = Uuid::now_v7();
        if !self.flush_with_retry(batch_id, &cols).await {
            self.pending = Some((batch_id, cols));
        }
    }

    async fn handle_msg(
        &mut self,
        msg: Option<CollectorMsg>,
        rx: &mut mpsc::Receiver<CollectorMsg>,
    ) -> bool {
        match msg {
            Some(CollectorMsg::Record(rec)) => {
                self.push(rec).await;
                true
            }
            Some(CollectorMsg::Barrier(w, mut shut)) => {
                let mut waiters = vec![w];
                while let Ok(q) = rx.try_recv() {
                    match q {
                        CollectorMsg::Record(r) => self.push(r).await,
                        CollectorMsg::Barrier(x, s) => {
                            waiters.push(x);
                            shut |= s;
                        }
                    }
                }
                self.flush().await;
                for w in waiters {
                    let _ = w.send(());
                }
                !shut
            }
            None => {
                self.flush().await;
                false
            }
        }
    }
}

async fn collector_loop(pool: PgPool, mut rx: mpsc::Receiver<CollectorMsg>) {
    let mut ft = tokio::time::interval(Duration::from_secs(2));
    ft.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut ctx = FlushCtx {
        pool,
        batch: Vec::with_capacity(BATCH_SIZE),
        pending: None,
    };
    loop {
        if ctx.is_idle() {
            let msg = rx.recv().await;
            if !ctx.handle_msg(msg, &mut rx).await {
                return;
            }
            ft.reset();
            continue;
        }
        tokio::select! {
            msg = rx.recv() => {
                if !ctx.handle_msg(msg, &mut rx).await {
                    return;
                }
            }
            _ = ft.tick(), if !ctx.is_idle() => ctx.flush().await,
        }
    }
}
