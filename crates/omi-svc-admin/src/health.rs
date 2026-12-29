use std::fmt::Write as _;
use std::net::IpAddr;
use std::sync::atomic::{AtomicI64, Ordering};

use omi_core::db::probe_server;
use omi_core::tiering::ensure_months;
use omi_core::worker::{
    ALL_QUEUES, jobs_processed_stats, reconciliation_runs_total, reconciliation_violations_total,
};
use omi_media::MediaProcessor;
use omi_svc_media::factory::StorageFactory;

use crate::util::*;

pub type PubMeta = (
    Option<PublicThemeDTO>,
    Vec<PublicOAuthProviderDTO>,
    bool,
    bool,
);

#[repr(align(64))]
struct CachePadded<T>(T);

data_structs! {
    #[repr(align(64))] struct AtomicHist { bounds_ns: [i64; 8], labels: [&'static str; 8], count: CachePadded<AtomicI64>, sum_ns: CachePadded<AtomicI64>, buckets: [CachePadded<AtomicI64>; 8] }
    #[derive(Debug, Clone, Copy, Default, PartialEq, Eq)] pub struct DbPoolMetrics { pub size: usize, pub available: usize, pub waiting: usize }
    pub struct HealthService { pool: PgPool, storage_factory: Option<Arc<StorageFactory>>, lakehouse_path: String, data_dir: Option<String>, pub_cache: Arc<SnapCache<PubMeta>>, hc_cache: SnapCache<(i64, i64)>, health_cache: SnapCache<SystemHealth> }
}
impl_opaque_debug!(HealthService, lakehouse_path);

impl AtomicHist {
    const fn new(bounds_ns: [i64; 8], labels: [&'static str; 8]) -> Self {
        Self {
            bounds_ns,
            labels,
            count: CachePadded(AtomicI64::new(0)),
            sum_ns: CachePadded(AtomicI64::new(0)),
            buckets: [const { CachePadded(AtomicI64::new(0)) }; 8],
        }
    }
    #[inline]
    fn observe(&self, d: Dur) {
        let ns = d.as_nanos().min(i64::MAX as u128) as i64;
        self.count.0.fetch_add(1, Ordering::Relaxed);
        self.sum_ns.0.fetch_add(ns, Ordering::Relaxed);
        if let Some(i) = self.bounds_ns.iter().position(|&b| ns <= b) {
            self.buckets[i].0.fetch_add(1, Ordering::Relaxed);
        }
    }
    fn write_prom(&self, out: &mut String, n: &str, help: &str) {
        writeln!(out, "# HELP {n} {help}\n# TYPE {n} histogram").ok();
        let mut acc = 0i64;
        for (&lbl, sl) in self.labels.iter().zip(&self.buckets) {
            acc += sl.0.load(Ordering::Relaxed);
            writeln!(out, "{n}_bucket{{le=\"{lbl}\"}} {acc}").ok();
        }
        let cnt = self.count.0.load(Ordering::Relaxed).max(acc);
        let sum = self.sum_ns.0.load(Ordering::Relaxed) as f64 / 1e9;
        writeln!(
            out,
            "{n}_bucket{{le=\"+Inf\"}} {cnt}\n{n}_sum {sum:.9}\n{n}_count {cnt}"
        )
        .ok();
    }
}

static HTTP_REQUESTS: CachePadded<[AtomicI64; 3]> = CachePadded([const { AtomicI64::new(0) }; 3]);
static HTTP_REQ_HIST: AtomicHist = AtomicHist::new(
    [
        5_000_000,
        10_000_000,
        25_000_000,
        50_000_000,
        100_000_000,
        250_000_000,
        1_000_000_000,
        5_000_000_000,
    ],
    ["0.005", "0.01", "0.025", "0.05", "0.1", "0.25", "1", "5"],
);
static MEDIA_IPC_HIST: AtomicHist = AtomicHist::new(
    [
        1_000_000,
        5_000_000,
        10_000_000,
        50_000_000,
        100_000_000,
        500_000_000,
        1_000_000_000,
        5_000_000_000,
    ],
    ["0.001", "0.005", "0.01", "0.05", "0.1", "0.5", "1", "5"],
);

pub fn observe_http_request(status: u16, dur: Dur) {
    let idx = match status {
        200..=399 => Some(0),
        400..=499 => Some(1),
        500..=599 => Some(2),
        _ => None,
    };
    if let Some(i) = idx {
        HTTP_REQUESTS.0[i].fetch_add(1, Ordering::Relaxed);
    }
    HTTP_REQ_HIST.observe(dur);
}
pub fn observe_media_ipc(dur: Dur) {
    MEDIA_IPC_HIST.observe(dur);
}

sql_consts!(
    PROM_HTTP = "# HELP omi_http_requests_total Total HTTP requests handled.\n# TYPE omi_http_requests_total counter",
    PROM_JOBS = "# HELP omi_jobs_processed_total Total background worker jobs processed.\n# TYPE omi_jobs_processed_total counter",
    PROM_TIER = "# HELP omi_tiering_hot_cold_objects Active hot and archived cold object counts.\n# TYPE omi_tiering_hot_cold_objects gauge",
    PROM_R1 = "# HELP omi_reconciliation_runs_total Nightly invariant reconciliation runs executed.\n# TYPE omi_reconciliation_runs_total counter",
    PROM_R2 = "# HELP omi_reconciliation_violations_total Cumulative invariant violations observed.\n# TYPE omi_reconciliation_violations_total counter",
    PROM_DROP = "# HELP omi_access_log_dropped_total Delivery access-log entries dropped due to channel backpressure.\n# TYPE omi_access_log_dropped_total counter",
    PROM_POOL = "# HELP omi_db_pool_connections PostgreSQL connection pool utilization gauges.\n# TYPE omi_db_pool_connections gauge",
    QUEUE_STATS_SQL = "SELECT queue, COUNT(*) FILTER (WHERE reserved_at IS NULL), COUNT(*) FILTER (WHERE reserved_at IS NOT NULL), 0::bigint FROM jobs GROUP BY queue UNION ALL SELECT queue, 0::bigint, 0::bigint, COUNT(*) FROM failed_jobs GROUP BY queue",
    HC_SQL = "SELECT COALESCE((SELECT CASE WHEN reltuples < 0 THEN (SELECT COUNT(*) FROM photo_routes WHERE is_deleted = false) ELSE reltuples::bigint END FROM pg_class WHERE oid = 'photo_routes'::regclass), 0), (SELECT COALESCE(SUM(cold_row_count), 0)::bigint FROM tiering_watermarks)",
    DL_EN_SQL = "SELECT COALESCE(bool_or(ducklake_enabled), false) FROM tiering_watermarks",
    ST_LIST_SQL =
        "SELECT id::text, name, provider, is_enabled FROM storages ORDER BY created_at ASC",
    PUB_THEME_SQL = "SELECT id, name, version, payload FROM themes WHERE is_active = true ORDER BY updated_at DESC LIMIT 1",
    PUB_DRV_SQL = "SELECT id::text, category, provider, name, options_encrypted FROM drivers WHERE category IN ('oauth','mail','sms') AND is_enabled = true ORDER BY created_at ASC",
    AUDIT_INS_SQL = "INSERT INTO audit_logs_hot (actor_id, actor_role, action, target_type, target_id, ip, detail, occurred_at) VALUES ($1,$2,$3,$4,$5,$6::text::inet,$7,$8)",
);

pub fn render_prometheus_metrics_with_runtime(
    hot: i64,
    cold: i64,
    p: Option<DbPoolMetrics>,
    dn: i64,
) -> String {
    let ((ok, fail), pm) = (jobs_processed_stats(), p.unwrap_or_default());
    let [r2, r4, r5] = HTTP_REQUESTS
        .0
        .each_ref()
        .map(|a| a.load(Ordering::Relaxed));
    let (runs, viols) = (
        reconciliation_runs_total(),
        reconciliation_violations_total(),
    );
    let mut o = String::with_capacity(3072);
    writeln!(
        o,
        "{PROM_HTTP}\nomi_http_requests_total{{class=\"2xx\"}} {r2}\nomi_http_requests_total{{class=\"4xx\"}} {r4}\nomi_http_requests_total{{class=\"5xx\"}} {r5}"
    ).ok();
    HTTP_REQ_HIST.write_prom(
        &mut o,
        "omi_http_request_duration_seconds",
        "HTTP request latency histogram.",
    );
    MEDIA_IPC_HIST.write_prom(
        &mut o,
        "omi_media_process_duration_seconds",
        "In-process SIMD media engine latency histogram.",
    );
    let (ps, pa, pw) = (pm.size, pm.available, pm.waiting);
    writeln!(
        o,
        "{PROM_JOBS}\nomi_jobs_processed_total{{status=\"succeeded\"}} {ok}\nomi_jobs_processed_total{{status=\"failed\"}} {fail}\n{PROM_TIER}\nomi_tiering_hot_cold_objects{{tier=\"hot\"}} {hot}\nomi_tiering_hot_cold_objects{{tier=\"cold\"}} {cold}\n{PROM_R1}\nomi_reconciliation_runs_total {runs}\n{PROM_R2}\nomi_reconciliation_violations_total {viols}\n{PROM_DROP}\nomi_access_log_dropped_total {dn}\n{PROM_POOL}\nomi_db_pool_connections{{state=\"size\"}} {ps}\nomi_db_pool_connections{{state=\"available\"}} {pa}\nomi_db_pool_connections{{state=\"waiting\"}} {pw}"
    ).ok();
    o
}

pub_dto! {
    #[derive(Default, PartialEq, Eq)] pub struct MediaEngineHealth { pub mode: String, pub healthy: bool, pub latency_ms: i64, pub version: String, pub max_pixels: u64 }
    #[derive(Default, PartialEq, Eq)] pub struct DatabaseHealth { pub version: String, pub major: i32, pub pg_duckdb_available: bool, pub ducklake_enabled: bool, pub pool_total_conns: i32, pub pool_idle_conns: i32 }
    #[derive(Default, PartialEq, Eq)] pub struct QueueDepthItem { pub queue: String, pub pending: i64, pub reserved: i64, pub failed: i64 }
    #[derive(PartialEq, Eq)] pub struct StorageHealthItem { pub id: String, pub name: String, pub provider: String, pub is_enabled: bool, pub healthy: bool }
    #[derive(PartialEq, Eq)] pub struct DiskHealth { pub path: String, pub writable: bool, pub detail: String }
    #[derive(PartialEq, Eq)] pub struct SystemHealth { pub status: String, pub version: String, pub uptime_seconds: i64, pub media_engine: MediaEngineHealth, pub database: DatabaseHealth, pub queues: Vec<QueueDepthItem>, pub storages: Vec<StorageHealthItem>, #[serde(skip_serializing_if = "Option::is_none")] pub disk: Option<DiskHealth> }
    #[derive(PartialEq)] pub struct PublicThemeDTO { pub id: String, pub name: String, pub version: String, pub payload: Value }
    #[derive(PartialEq, Eq)] pub struct PublicOAuthProviderDTO { pub id: String, pub provider: String, pub name: String, pub icon_url: String }
}

impl HealthService {
    pub fn new(pool: PgPool, sf: Option<Arc<StorageFactory>>, lh: impl Into<String>) -> Self {
        Self {
            pool,
            storage_factory: sf,
            lakehouse_path: lh.into(),
            data_dir: None,
            pub_cache: Arc::new(SnapCache::new(Dur::from_secs(30))),
            hc_cache: SnapCache::new(Dur::from_secs(60)),
            health_cache: SnapCache::new(Dur::from_secs(10)),
        }
    }
    pub fn with_data_dir(mut self, dir: impl Into<String>) -> Self {
        self.data_dir = Some(dir.into());
        self
    }
    pub fn bind_settings(&self, st: &SettingsStore) {
        let c = Arc::clone(&self.pub_cache);
        st.on_invalidate(move |k| {
            if k.starts_with("theme:") || k.starts_with("driver:") || matches!(k, "" | "*") {
                c.invalidate();
            }
        });
    }

    pub async fn get_system_health(
        &self,
        st: Ts,
        ver: &str,
        mode: &str,
        mp: Option<&dyn MediaProcessor>,
    ) -> Res<SystemHealth> {
        let up = (Utc::now() - st).num_seconds().max(0);
        let snap = self
            .health_cache
            .get_or_load(false, || self.probe_system_health(up, ver, mode, mp))
            .await?;
        let mut cp = (*snap).clone();
        cp.uptime_seconds = up;
        Ok(cp)
    }

    async fn probe_system_health(
        &self,
        up: i64,
        ver: &str,
        mode: &str,
        mp: Option<&dyn MediaProcessor>,
    ) -> Res<SystemHealth> {
        let ps = self.pool.status();
        let mut me = MediaEngineHealth {
            mode: mode.into(),
            ..Default::default()
        };
        let mut db = DatabaseHealth {
            pool_total_conns: ps.size as i32,
            pool_idle_conns: ps.available as i32,
            ..Default::default()
        };
        let mut ok_s = true;
        if let Some(m) = mp {
            let (t0, h) = (Instant::now(), m.health());
            (me.latency_ms, me.healthy) = (
                t0.elapsed().as_millis() as i64,
                h.status.eq_ignore_ascii_case("ok"),
            );
            (me.version, me.max_pixels, ok_s) = (h.version, h.max_pixels, ok_s && me.healthy);
        }
        let pf = tokio::time::timeout(
            Dur::from_secs(3),
            probe_server(&self.pool, &self.lakehouse_path),
        );
        let (pr, dl, qs, sr) = tokio::join!(
            pf,
            self.pool.q_val::<bool>(DL_EN_SQL, &[]),
            self.query_queue_stats(),
            self.pool.q_all(ST_LIST_SQL, &[])
        );
        match pr {
            Ok(Ok(p)) => {
                (db.version, db.major, db.pg_duckdb_available) =
                    (p.pg_version, p.pg_major, p.pg_duckdb_available)
            }
            _ => ok_s = false,
        }
        db.ducklake_enabled = dl.unwrap_or(false);
        let mut storages = Vec::new();
        if let Ok(rows) = sr {
            storages = rows.iter().map(|r| from_row!(StorageHealthItem, r, 0; id, name, provider, is_enabled; healthy: false)).collect();
            if let Some(ref ldr) = self.storage_factory {
                let hs: Vec<_> = storages
                    .iter()
                    .enumerate()
                    .filter(|(_, it)| it.is_enabled)
                    .map(|(i, it)| {
                        let (l, sid) = (Arc::clone(ldr), it.id.clone());
                        tokio::spawn(async move {
                            let f = async {
                                l.for_storage_id(&sid)
                                    .await
                                    .ok()?
                                    .0
                                    .test_connection()
                                    .await
                                    .ok()
                            };
                            let ok = tokio::time::timeout(Dur::from_secs(2), f)
                                .await
                                .ok()
                                .flatten()
                                .is_some();
                            (i, ok)
                        })
                    })
                    .collect();
                for h in hs {
                    if let Ok((i, ok)) = h.await
                        && let Some(it) = storages.get_mut(i)
                    {
                        it.healthy = ok;
                    }
                }
            }
        } else {
            ok_s = false;
        }
        let disk = match self.data_dir.clone() {
            Some(d) => {
                let path = d.clone();
                let (writable, detail) = tokio::task::spawn_blocking(move || {
                    crate::installer::check_dir_writable(Path::new(&path))
                })
                .await
                .unwrap_or_else(|e| (false, format!("disk check failed: {e}")));
                ok_s &= writable;
                Some(DiskHealth {
                    path: d,
                    writable,
                    detail,
                })
            }
            None => None,
        };
        let status = if ok_s { "ok" } else { "degraded" }.into();
        Ok(SystemHealth {
            status,
            version: ver.into(),
            uptime_seconds: up,
            media_engine: me,
            database: db,
            queues: qs.unwrap_or_default(),
            storages,
            disk,
        })
    }

    pub async fn query_queue_stats(&self) -> Res<Vec<QueueDepthItem>> {
        let mut out: Vec<_> = ALL_QUEUES
            .iter()
            .map(|&q| QueueDepthItem {
                queue: q.into(),
                ..Default::default()
            })
            .collect();
        for r in sql!(all self.pool, QUEUE_STATS_SQL).unwrap_or_default() {
            let qn: String = r.get(0);
            if let Some(s) = out.iter_mut().find(|q| q.queue == qn) {
                s.pending += r.get::<_, i64>(1);
                s.reserved += r.get::<_, i64>(2);
                s.failed += r.get::<_, i64>(3);
            }
        }
        Ok(out)
    }
    pub async fn ping_db(&self) -> bool {
        self.pool.q_val::<i32>("SELECT 1", &[]).await.is_ok()
    }

    pub async fn hot_cold_object_counts(&self) -> (i64, i64) {
        let snap = self
            .hc_cache
            .get_or_load(false, || async {
                let pair = sql!(one self.pool, HC_SQL)
                    .map(|r| (r.get(0), r.get(1)))
                    .unwrap_or((0, 0));
                Ok::<_, std::convert::Infallible>(pair)
            })
            .await
            .unwrap_or_else(|e| match e {});
        *snap
    }
    pub fn pool_metrics(&self) -> DbPoolMetrics {
        let s = self.pool.status();
        DbPoolMetrics {
            size: s.size,
            available: s.available,
            waiting: s.waiting,
        }
    }

    #[expect(clippy::too_many_arguments)]
    pub async fn record_admin_audit(
        &self,
        aid: OptS<'_>,
        rl: &str,
        act: &str,
        tt: &str,
        tid: &str,
        ip: &str,
        det: Option<&JMap>,
    ) {
        let now = Utc::now();
        if act.trim().is_empty()
            || ensure_months(&self.pool, now, &["audit_logs_hot"])
                .await
                .is_err()
        {
            return;
        }
        let au = aid.and_then(|s| Uuid::parse_str(s.trim()).ok());
        let cip = ip.trim().parse::<IpAddr>().ok().map(|a| a.to_string());
        let dv = det.map_or_else(|| json!({}), |m| Value::Object(m.clone()));
        let t = truncate_utf8(tid, 64);
        if let Err(e) = sql!(exec self.pool, AUDIT_INS_SQL, au, rl, act, tt, t, cip, dv, now) {
            tracing::warn!(action = act, err = %e, "insert audit log failed");
        }
    }

    pub async fn load_public_runtime_meta_arc(&self, cipher: Option<&Cipher>) -> Res<Arc<PubMeta>> {
        self.pub_cache
            .get_or_load(false, || async {
                let (th_r, dr_r) = tokio::join!(
                    self.pool.q_opt(PUB_THEME_SQL, &[]),
                    self.pool.q_all(PUB_DRV_SQL, &[])
                );
                let theme =
                    th_r?.map(|r| from_row!(PublicThemeDTO, &r, 0; id, name, version, payload));
                let (mut provs, mut mail, mut sms) = (Vec::new(), false, false);
                for r in dr_r.unwrap_or_default() {
                    match r.get::<_, String>(1).as_str() {
                        "oauth" => {
                            let enc: Vec<u8> = r.get(4);
                            let m = cipher.and_then(|c| c.decrypt_json::<JMap>(&enc).ok());
                            let icon_url = m
                                .and_then(|m| m.get("icon_url")?.as_str().map(str::to_string))
                                .unwrap_or_default();
                            provs.push(PublicOAuthProviderDTO {
                                id: r.get(0),
                                provider: r.get(2),
                                name: r.get(3),
                                icon_url,
                            });
                        }
                        "mail" => mail = true,
                        "sms" => sms = true,
                        _ => {}
                    }
                }
                Ok((theme, provs, mail, sms))
            })
            .await
    }
}
