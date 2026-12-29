use std::net::IpAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::Duration;

use axum::http::HeaderValue;
use chrono::{DateTime, Utc};
use omi_svc_admin::access_log::{AccessLogBatchColumns, AccessLogStore};
pub use omi_svc_admin::access_log::{AccessLogEntry, flush_access_log_batch};
use omi_svc_admin::security::extract_referer_host_fast;
use omi_svc_media::DeliveryRecord;
use tokio::sync::{mpsc, oneshot};
use tracing::warn;
use uuid::Uuid;

const CHANNEL_CAPACITY: usize = 32_768;
const BATCH_SIZE: usize = 2_000;
const MAX_BUFFERED_EVENTS: usize = BATCH_SIZE * 4;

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
    pub fn new(store: AccessLogStore) -> Self {
        let Ok(h) = tokio::runtime::Handle::try_current() else {
            return Self { tx: None };
        };
        let (tx, rx) = mpsc::channel(CHANNEL_CAPACITY);
        h.spawn(collector_loop(store, rx));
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
            tokio::time::timeout(Duration::from_secs(10), drx)
                .await
                .ok();
        }
    }

    pub async fn flush(&self) {
        self.barrier(false).await;
    }

    pub async fn close(&self) {
        self.barrier(true).await;
    }
}

struct FlushCtx {
    store: AccessLogStore,
    batch: Vec<DeliveryEvent>,
    pending: Option<(Uuid, AccessLogBatchColumns)>,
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

    async fn flush_with_retry(&self, batch_id: Uuid, cols: &AccessLogBatchColumns) -> bool {
        for attempt in 0..2 {
            match self.store.flush_columns(batch_id, cols).await {
                Ok(_) => return true,
                Err(err) if attempt == 0 => {
                    warn!(batch_id = %batch_id, count = cols.len(), err = %err, "access_log: retrying atomic batch");
                }
                Err(err) => {
                    warn!(batch_id = %batch_id, count = cols.len(), err = %err, "access_log: atomic batch failed");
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
        let cols = AccessLogBatchColumns::from_iter(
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
                    w.send(()).ok();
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

async fn collector_loop(store: AccessLogStore, mut rx: mpsc::Receiver<CollectorMsg>) {
    let mut ft = tokio::time::interval(Duration::from_secs(2));
    ft.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut ctx = FlushCtx {
        store,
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
