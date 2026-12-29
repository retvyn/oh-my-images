use std::collections::HashMap;
use std::future::Future;
use std::panic::AssertUnwindSafe;
use std::pin::Pin;
use std::str::FromStr;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use cron::Schedule;
use futures_util::FutureExt;
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json, value::RawValue};
use tokio::sync::Semaphore;
use tokio::task::JoinSet;
use tokio_postgres::types::Json as PgJson;
use tokio_util::sync::CancellationToken;
use tracing::{Instrument, error, info, info_span, warn};
use uuid::Uuid;

use crate::crypto;
use crate::db::{
    DbError, DbExt, InvariantsReport, ListenHub, PgPool, PgTx, SqlArgs, check_invariants, read_rw,
    try_advisory_with, write_rw,
};
use crate::model::AppError;

type Ts = DateTime<Utc>;
type Res<T = ()> = Result<T, WorkerError>;
type Cancel = CancellationToken;
type BoxFuture<T> = Pin<Box<dyn Future<Output = T> + Send>>;

pub const QUEUE_CRITICAL: &str = "critical";
pub const QUEUE_DEFAULT: &str = "default";
pub const QUEUE_MEDIA: &str = "media";
pub const QUEUE_PHOTO_EXPORT_UPLOAD: &str = "photo_export_upload";
pub const ALL_QUEUES: &[&str] = &[
    QUEUE_CRITICAL,
    QUEUE_DEFAULT,
    QUEUE_MEDIA,
    QUEUE_PHOTO_EXPORT_UPLOAD,
];

tokio::task_local! { static CURRENT_TRACE: TraceMetadata; }

pub async fn with_current_trace<F: Future>(trace: TraceMetadata, fut: F) -> F::Output {
    CURRENT_TRACE.scope(trace, fut).await
}
fn current_trace() -> Option<TraceMetadata> {
    CURRENT_TRACE
        .try_with(Clone::clone)
        .ok()
        .filter(|t| !t.request_id.is_empty() || !t.traceparent.is_empty())
}

static JOBS_OK: AtomicI64 = AtomicI64::new(0);
static JOBS_ERR: AtomicI64 = AtomicI64::new(0);
static RECONCILE_RUNS: AtomicI64 = AtomicI64::new(0);
static RECONCILE_VIOLS: AtomicI64 = AtomicI64::new(0);

pub fn jobs_processed_stats() -> (i64, i64) {
    (
        JOBS_OK.load(Ordering::Relaxed),
        JOBS_ERR.load(Ordering::Relaxed),
    )
}
pub fn reconciliation_runs_total() -> i64 {
    RECONCILE_RUNS.load(Ordering::Relaxed)
}
pub fn reconciliation_violations_total() -> i64 {
    RECONCILE_VIOLS.load(Ordering::Relaxed)
}
pub fn notify_channel(queue: &str) -> String {
    format!("jobs_{queue}")
}

#[derive(Debug, thiserror::Error)]
#[error("worker: {0}")]
pub struct WorkerError(pub String);
crate::impl_from_err!(WorkerError => WorkerError; deadpool_postgres::PoolError, tokio_postgres::Error, DbError, AppError, serde_json::Error, crypto::CryptoError);
impl From<WorkerError> for AppError {
    fn from(e: WorkerError) -> Self {
        AppError::internal("QUEUE_ERROR", e.to_string())
    }
}

crate::dto! {
    pub struct Job { id: i64, queue: String, job_type: String, payload: Value, attempts: i16, max_attempts: i16, available_at: Ts, reserved_at: Option<Ts> => opt, claim_token: String => str, lease_expires_at: Option<Ts> => opt, created_at: Ts, }
    #[derive(Default, Eq)] pub struct TraceMetadata { request_id: String => str, traceparent: String => str, }
}

#[derive(Debug, Clone, Default)]
pub struct EnqueueOptions {
    pub max_attempts: i16,
    pub available_at: Option<Ts>,
    pub idempotency_key: Option<String>,
}
impl EnqueueOptions {
    pub fn with_key(key: impl Into<String>) -> Self {
        let ik = norm_key(Some(key.into().as_str()));
        Self {
            idempotency_key: ik,
            ..Default::default()
        }
    }
}

fn norm_key(raw: Option<&str>) -> Option<String> {
    let t = raw?.trim();
    if t.is_empty() {
        return None;
    }
    Some(if t.len() <= 192 {
        t.into()
    } else {
        format!("sha256:{}", crypto::sha256_hex(t.as_bytes()))
    })
}

fn parse_enq(
    q: &str,
    jt: &str,
    o: Option<&EnqueueOptions>,
) -> Res<(i16, Option<Ts>, Option<String>)> {
    if !ALL_QUEUES.contains(&q) {
        return Err(WorkerError(format!("unknown queue: {q:?}")));
    }
    if jt.is_empty() {
        return Err(WorkerError("job_type must not be empty".into()));
    }
    let att = o.map(|x| x.max_attempts).filter(|&m| m > 0).unwrap_or(3);
    Ok((
        att,
        o.and_then(|x| x.available_at),
        o.and_then(|x| norm_key(x.idempotency_key.as_deref())),
    ))
}

#[derive(Debug, Clone)]
pub struct QueueConfig {
    pub queue: String,
    pub concurrency: usize,
    pub fallback_poll: Duration,
}
pub fn default_queue_configs() -> Vec<QueueConfig> {
    const D: &[(&str, usize)] = &[
        (QUEUE_CRITICAL, 4),
        (QUEUE_DEFAULT, 4),
        (QUEUE_MEDIA, 2),
        (QUEUE_PHOTO_EXPORT_UPLOAD, 1),
    ];
    let mk = |&(q, concurrency): &(&str, usize)| QueueConfig {
        queue: q.into(),
        concurrency,
        fallback_poll: Duration::from_secs(5),
    };
    D.iter().map(mk).collect()
}

/// CE-E1: Single-statement `DO NOTHING` CTE avoiding dead-tuple churn on idempotent duplicates;
/// emits `pg_notify('jobs_<queue>', '1')` iff newly inserted.
const ENQ_SQL: &str = "WITH ins AS (\
    INSERT INTO jobs (queue, job_type, payload, max_attempts, available_at, idempotency_key) \
    VALUES ($1,$2,$3,$4, COALESCE($5, now()), $6) \
    ON CONFLICT (queue, job_type, idempotency_key) WHERE idempotency_key IS NOT NULL \
    DO NOTHING RETURNING id, true AS is_new\
), hit AS (\
    SELECT id, is_new FROM ins \
    UNION ALL \
    SELECT id, false AS is_new FROM jobs \
    WHERE NOT EXISTS (SELECT 1 FROM ins) AND $6::text IS NOT NULL AND queue=$1 AND job_type=$2 AND idempotency_key=$6 \
    LIMIT 1\
) SELECT id, CASE WHEN is_new THEN pg_notify('jobs_' || $1, '1') END FROM hit";

const ENQ_LOOKUP_SQL: &str =
    "SELECT id FROM jobs WHERE queue=$1 AND job_type=$2 AND idempotency_key=$3 LIMIT 1";

#[derive(Clone)]
pub struct QueueClient {
    pool: PgPool,
    retry_base_delay: Duration,
    lease_duration: Duration,
}
crate::impl_opaque_debug!(QueueClient, retry_base_delay, lease_duration);

impl QueueClient {
    pub fn new(pool: PgPool) -> Self {
        Self {
            pool,
            retry_base_delay: Duration::from_secs(5),
            lease_duration: Duration::from_secs(300),
        }
    }
    pub fn with_timings(mut self, retry: Duration, lease: Duration) -> Self {
        (self.retry_base_delay, self.lease_duration) = (retry, lease);
        self
    }
    pub fn pool(&self) -> &PgPool {
        &self.pool
    }

    async fn enqueue_on<C: DbExt + Sync, T: Serialize>(
        db: &C,
        q: &str,
        jt: &str,
        payload: &T,
        opts: Option<&EnqueueOptions>,
        trace: Option<&TraceMetadata>,
    ) -> Res<i64> {
        let (att, av, ik) = parse_enq(q, jt, opts)?;
        let fb = trace.is_none().then(current_trace).flatten();
        let active_tr = trace
            .or(fb.as_ref())
            .filter(|m| !m.request_id.is_empty() || !m.traceparent.is_empty());
        let raw_fast = if active_tr.is_none() {
            let mut rv = serde_json::value::to_raw_value(payload)?;
            if rv.get() == "null" {
                rv = RawValue::from_string("{}".into())?;
            }
            Some(PgJson(rv))
        } else {
            None
        };
        let raw_val = if raw_fast.is_none() {
            Some(marshal_payload(payload, active_tr)?)
        } else {
            None
        };
        let p_json: &(dyn tokio_postgres::types::ToSql + Sync) = match (&raw_fast, &raw_val) {
            (Some(r), _) => r,
            (None, Some(v)) => v,
            (None, None) => unreachable!(),
        };
        let p: SqlArgs<'_> = &[&q, &jt, p_json, &att, &av, &ik];
        for _ in 0..2 {
            if let Some(id) = db.q_opt_val::<i64>(ENQ_SQL, p).await? {
                return Ok(id);
            }
            if let Some(ref key) = ik
                && let Some(id) = db.q_opt_val::<i64>(ENQ_LOOKUP_SQL, &[&q, &jt, key]).await?
            {
                return Ok(id);
            }
        }
        Err(WorkerError("enqueue conflict race exhausted".into()))
    }

    pub async fn enqueue_tx<T: Serialize>(
        &self,
        tx: &PgTx<'_>,
        q: &str,
        jt: &str,
        payload: &T,
        opts: Option<&EnqueueOptions>,
        trace: Option<&TraceMetadata>,
    ) -> Res<i64> {
        Self::enqueue_on(tx, q, jt, payload, opts, trace).await
    }

    pub async fn enqueue<T: Serialize>(
        &self,
        q: &str,
        jt: &str,
        payload: &T,
        opts: Option<&EnqueueOptions>,
    ) -> Res<i64> {
        Self::enqueue_on(&self.pool, q, jt, payload, opts, None).await
    }

    async fn enqueue_batch_iter<'a, T: Serialize + 'a>(
        &self,
        q: &str,
        jt: &str,
        items: impl ExactSizeIterator<Item = (&'a T, Option<&'a str>)>,
        opts: Option<&EnqueueOptions>,
    ) -> Res<u64> {
        if items.len() == 0 {
            return Ok(0);
        }
        let ((att, av, _), trace) = (parse_enq(q, jt, opts)?, current_trace());
        let (mut ps, mut ks) = (
            Vec::with_capacity(items.len()),
            Vec::with_capacity(items.len()),
        );
        for (p, k) in items {
            ps.push(marshal_payload(p, trace.as_ref())?);
            ks.push(norm_key(k).unwrap_or_default());
        }
        const SQL: &str = "WITH ins AS (\
            INSERT INTO jobs (queue, job_type, payload, max_attempts, available_at, idempotency_key) \
            SELECT $1, $2, t.p, $3, COALESCE($4, now()), NULLIF(t.k, '') FROM unnest($5::jsonb[], $6::text[]) AS t(p, k) \
            ON CONFLICT (queue, job_type, idempotency_key) WHERE idempotency_key IS NOT NULL DO NOTHING RETURNING 1\
        ), c AS (SELECT COUNT(*)::bigint AS n FROM ins) \
        SELECT n, CASE WHEN n > 0 THEN pg_notify('jobs_' || $1, n::text) END FROM c";
        let args: SqlArgs<'_> = &[&q, &jt, &att, &av, &ps, &ks];
        Ok(self.pool.q_val::<i64>(SQL, args).await? as u64)
    }

    pub async fn enqueue_batch_keyed<T: Serialize>(
        &self,
        q: &str,
        jt: &str,
        items: &[(T, String)],
        opts: Option<&EnqueueOptions>,
    ) -> Res<u64> {
        self.enqueue_batch_iter(
            q,
            jt,
            items.iter().map(|(p, k)| (p, Some(k.as_str()))),
            opts,
        )
        .await
    }

    pub async fn enqueue_batch<T: Serialize>(
        &self,
        q: &str,
        jt: &str,
        ps: &[T],
        opts: Option<&EnqueueOptions>,
    ) -> Res<u64> {
        let shared = opts.and_then(|o| o.idempotency_key.as_deref());
        self.enqueue_batch_iter(q, jt, ps.iter().map(|p| (p, shared)), opts)
            .await
    }

    pub async fn claim_next(&self, q: &str) -> Res<Option<Job>> {
        if !ALL_QUEUES.contains(&q) {
            return Err(WorkerError(format!("unknown queue: {q:?}")));
        }
        let (tok, secs) = (crypto::random_hex(16)?, self.lease_duration.as_secs_f64());
        const SQL: &str = "WITH next_job AS (SELECT id FROM jobs WHERE queue=$1 AND reserved_at IS NULL AND available_at<=now() AND attempts<max_attempts ORDER BY available_at ASC, id ASC FOR UPDATE SKIP LOCKED LIMIT 1) \
            UPDATE jobs j SET reserved_at=now(), claim_token=$2, lease_expires_at=now()+($3*interval '1 second'), attempts=attempts+1 \
            FROM next_job WHERE j.id=next_job.id \
            RETURNING j.id, j.queue, j.job_type, j.payload, j.attempts, j.max_attempts, j.available_at, j.reserved_at, j.claim_token, j.lease_expires_at, j.created_at";
        let row = self.pool.q_opt(SQL, &[&q, &tok, &secs]).await?;
        Ok(row.map(|r| crate::from_row!(Job, &r, 0; id, queue, job_type, payload, attempts, max_attempts, available_at, reserved_at, claim_token, lease_expires_at, created_at)))
    }

    async fn exec_fenced(&self, tok: &str, sql: &str, p: SqlArgs<'_>) -> Res<bool> {
        Ok(!tok.is_empty() && self.pool.q_exec(sql, p).await? == 1)
    }
    pub async fn renew_lease(&self, id: i64, tok: &str) -> Res<bool> {
        const SQL: &str = "UPDATE jobs SET lease_expires_at=now()+($3*interval '1 second') WHERE id=$1 AND claim_token=$2 AND reserved_at IS NOT NULL";
        let s = self.lease_duration.as_secs_f64();
        self.exec_fenced(tok, SQL, &[&id, &tok, &s]).await
    }
    pub async fn complete_with_token(&self, id: i64, tok: &str) -> Res<bool> {
        const SQL: &str = "DELETE FROM jobs WHERE id=$1 AND claim_token=$2";
        self.exec_fenced(tok, SQL, &[&id, &tok]).await
    }

    async fn retry_job(&self, id: i64, tok: &str, attempts: i16) -> Res {
        const RETRY: &str = "WITH u AS (UPDATE jobs SET reserved_at=NULL, claim_token='', lease_expires_at=NULL, available_at=now()+($2*interval '1 second') WHERE id=$1 AND claim_token=$3 RETURNING queue) \
            SELECT CASE WHEN $2 <= 0 THEN pg_notify('jobs_' || queue, '1') END FROM u";
        let mult = 1u32 << (i32::from(attempts) - 1).clamp(0, 10);
        let secs = self
            .retry_base_delay
            .saturating_mul(mult)
            .min(Duration::from_secs(600))
            .as_secs_f64();
        let _ = self.pool.q_opt(RETRY, &[&id, &secs, &tok]).await?;
        Ok(())
    }

    async fn fail_by_id(
        &self,
        id: i64,
        tok: &str,
        attempts: i16,
        max_attempts: i16,
        cause: &str,
    ) -> Res<bool> {
        if tok.is_empty() {
            return Ok(false);
        }
        if attempts >= max_attempts {
            const DEL: &str = "DELETE FROM jobs WHERE id=$1 AND claim_token=$2 RETURNING queue, job_type, payload, idempotency_key";
            const INS: &str = "INSERT INTO failed_jobs (queue, job_type, payload, exception, idempotency_key, failed_at) VALUES ($1,$2,$3,$4,$5,now())";
            let mut c = self.pool.get().await?;
            let tx = c.transaction().await?;
            let Some(r) = tx.q_opt(DEL, &[&id, &tok]).await? else {
                tx.commit().await?;
                return Ok(false);
            };
            let (q, jt, payload, ik): (String, String, Value, Option<String>) =
                (r.get(0), r.get(1), r.get(2), r.get(3));
            let safe = sanitize_failed_job_payload(&payload);
            let msg = if cause.is_empty() {
                "unknown error"
            } else {
                cause
            };
            tx.q_exec(INS, &[&q, &jt, &safe, &msg, &ik]).await?;
            fail_dead_letter_targets(&tx, &[(&jt, &payload, msg)]).await?;
            tx.commit().await?;
            return Ok(true);
        }
        self.retry_job(id, tok, attempts).await?;
        Ok(false)
    }

    pub async fn fail(&self, job: &Job, cause: &str) -> Res<bool> {
        self.fail_by_id(
            job.id,
            &job.claim_token,
            job.attempts,
            job.max_attempts,
            cause,
        )
        .await
    }

    /// CE-E1: Releases lease on shutdown without resetting `attempts` to 0, capping `max_attempts` bumps at 10.
    pub async fn release_on_shutdown(&self, id: i64, tok: &str) -> Res<bool> {
        if tok.is_empty() {
            return Ok(false);
        }
        const SQL: &str = "WITH rel AS (UPDATE jobs SET reserved_at=NULL, claim_token='', lease_expires_at=NULL, available_at=now(), \
            max_attempts=CASE WHEN attempts>=max_attempts AND max_attempts<10 THEN (max_attempts+1)::smallint ELSE max_attempts END \
            WHERE id=$1 AND claim_token=$2 RETURNING queue) SELECT pg_notify('jobs_' || queue, '1') FROM rel";
        Ok(self.pool.q_opt(SQL, &[&id, &tok]).await?.is_some())
    }

    pub async fn recover_stale(&self, _stale_after: Duration) -> Res<u64> {
        const STALE_MSG: &str = "worker lease expired after reaching max_attempts";
        // `chk_jobs_lease_coherence` (0015) guarantees `reserved_at IS NOT NULL => lease_expires_at IS NOT NULL`.
        const DEL: &str = "DELETE FROM jobs WHERE reserved_at IS NOT NULL AND attempts>=max_attempts \
            AND lease_expires_at<now() \
            RETURNING queue, job_type, payload, idempotency_key";
        const INS: &str = "INSERT INTO failed_jobs (queue, job_type, payload, exception, idempotency_key, failed_at) \
            SELECT q, jt, p, $4, ik, now() FROM unnest($1::text[], $2::text[], $3::jsonb[], $5::text[]) AS t(q, jt, p, ik)";
        const UPD: &str = "UPDATE jobs SET reserved_at=NULL, claim_token='', lease_expires_at=NULL \
            WHERE reserved_at IS NOT NULL AND attempts<max_attempts AND lease_expires_at<now()";
        let mut c = self.pool.get().await?;
        let tx = c.transaction().await?;
        let dead = tx.q_all(DEL, &[]).await?;
        if !dead.is_empty() {
            let n = dead.len();
            let (mut qs, mut ts, mut raw_ps, mut safe_ps, mut iks) = (
                Vec::with_capacity(n),
                Vec::with_capacity(n),
                Vec::with_capacity(n),
                Vec::with_capacity(n),
                Vec::with_capacity(n),
            );
            for r in &dead {
                let raw: Value = r.get(2);
                qs.push(r.get::<_, String>(0));
                ts.push(r.get::<_, String>(1));
                safe_ps.push(sanitize_failed_job_payload(&raw));
                raw_ps.push(raw);
                iks.push(r.get::<_, Option<String>>(3));
            }
            tx.q_exec(INS, &[&qs, &ts, &safe_ps, &STALE_MSG, &iks])
                .await?;
            let items: Vec<(&str, &Value, &str)> = ts
                .iter()
                .zip(&raw_ps)
                .map(|(jt, p)| (jt.as_str(), p, STALE_MSG))
                .collect();
            fail_dead_letter_targets(&tx, &items).await?;
        }
        let rel = tx.q_exec(UPD, &[]).await?;
        tx.commit().await?;
        Ok(dead.len() as u64 + rel)
    }
}

async fn fail_dead_letter_targets(tx: &PgTx<'_>, items: &[(&str, &Value, &str)]) -> Res {
    let (mut pe_ids, mut pe_msgs) = (Vec::new(), Vec::new());
    let mut ae_ids = Vec::new();
    let (mut ai_ids, mut ai_msgs) = (Vec::new(), Vec::new());
    let parse_id = |v: &Value, k: &str| {
        v.get(k)
            .and_then(Value::as_str)
            .and_then(|s| Uuid::parse_str(s.trim()).ok())
    };
    for &(jt, payload, msg) in items {
        match jt {
            "photo_export" => {
                if let Some(id) = parse_id(payload, "export_id") {
                    pe_ids.push(id);
                    pe_msgs.push(msg);
                }
            }
            "admin_export" => {
                if let Some(id) = parse_id(payload, "export_id") {
                    ae_ids.push(id);
                }
            }
            "ai_task" => {
                if let Some(id) = parse_id(payload, "task_id") {
                    ai_ids.push(id);
                    ai_msgs.push(msg);
                }
            }
            _ => {}
        }
    }
    if !pe_ids.is_empty() {
        const SQL: &str = "UPDATE photo_exports_hot e SET status='failed', \
            error_msg=CASE WHEN e.error_msg='' THEN v.msg ELSE e.error_msg END \
            FROM unnest($1::uuid[], $2::text[]) AS v(id, msg) \
            WHERE e.id=v.id AND e.status IN ('pending','running','uploading')";
        tx.q_exec(SQL, &[&pe_ids, &pe_msgs]).await?;
    }
    if !ae_ids.is_empty() {
        const SQL: &str = "UPDATE admin_exports_hot SET status='failed' \
            WHERE id=ANY($1::uuid[]) AND status IN ('pending','running')";
        tx.q_exec(SQL, &[&ae_ids]).await?;
    }
    if !ai_ids.is_empty() {
        const SQL: &str = "UPDATE ai_tasks_hot t SET status='failed', \
            error_msg=CASE WHEN t.error_msg='' THEN v.msg ELSE t.error_msg END \
            FROM unnest($1::uuid[], $2::text[]) AS v(id, msg) \
            WHERE t.id=v.id AND t.status IN ('pending','running')";
        tx.q_exec(SQL, &[&ai_ids, &ai_msgs]).await?;
    }
    Ok(())
}

async fn retry_transient_db<T, F, Fut>(mut f: F) -> Res<T>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Res<T>>,
{
    for ms in [50u64, 150] {
        match f().await {
            Err(_) => tokio::time::sleep(Duration::from_millis(ms)).await,
            ok => return ok,
        }
    }
    f().await
}

fn marshal_payload<T: Serialize>(payload: &T, trace: Option<&TraceMetadata>) -> Res<Value> {
    let mut val = serde_json::to_value(payload)?;
    if val.is_null() {
        val = json!({});
    }
    let fb = trace.is_none().then(current_trace).flatten();
    if let Some(m) = trace.or(fb.as_ref())
        && (!m.request_id.is_empty() || !m.traceparent.is_empty())
        && let Some(obj) = val.as_object_mut()
        && !obj.contains_key("_trace")
    {
        obj.insert("_trace".into(), serde_json::to_value(m)?);
    }
    Ok(val)
}

fn delayed_iv(period: Duration) -> tokio::time::Interval {
    let mut iv = tokio::time::interval(period);
    iv.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    iv
}

type JobFn = Arc<dyn Fn(Job, Cancel) -> BoxFuture<Result<(), String>> + Send + Sync>;

pub struct Runner {
    client: Arc<QueueClient>,
    configs: Vec<QueueConfig>,
    listen_hub: Option<Arc<ListenHub>>,
    handlers: RwLock<HashMap<String, JobFn>>,
}
crate::impl_opaque_debug!(Runner, configs);

impl Runner {
    pub fn new(client: Arc<QueueClient>, configs: Vec<QueueConfig>) -> Self {
        let configs = if configs.is_empty() {
            default_queue_configs()
        } else {
            configs
        };
        Self {
            client,
            configs,
            listen_hub: None,
            handlers: RwLock::new(HashMap::new()),
        }
    }
    pub fn with_listen_hub(mut self, hub: Arc<ListenHub>) -> Self {
        self.listen_hub = Some(hub);
        self
    }
    pub fn register_fn<F, Fut>(&self, jt: impl Into<String>, f: F)
    where
        F: Fn(Job, Cancel) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<(), String>> + Send + 'static,
    {
        write_rw(&self.handlers).insert(jt.into(), Arc::new(move |j, c| Box::pin(f(j, c))));
    }
    pub fn register_json<T, F, Fut>(&self, jt: impl Into<String>, f: F)
    where
        T: DeserializeOwned + Send + 'static,
        F: Fn(T, Cancel) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<(), String>> + Send + 'static,
    {
        let (jt, f) = (jt.into(), Arc::new(f));
        let ej = jt.clone();
        self.register_fn(jt, move |job, cancel| {
            let (f, ej) = (Arc::clone(&f), ej.clone());
            async move {
                let p = serde_json::from_value(job.payload)
                    .map_err(|e| format!("worker: decode {ej} payload: {e}"))?;
                f(p, cancel).await
            }
        });
    }

    pub async fn run(self: &Arc<Self>, cancel: Cancel) -> Res {
        for cfg in &self.configs {
            if !ALL_QUEUES.contains(&cfg.queue.as_str()) {
                return Err(WorkerError(format!("unknown queue: {:?}", cfg.queue)));
            }
        }
        let mut tasks = JoinSet::new();
        for cfg in &self.configs {
            let conc = cfg.concurrency.max(1);
            let poll = cfg.fallback_poll.max(Duration::from_millis(50));
            let sem = Arc::new(Semaphore::new(1));
            if let Some(ref hub) = self.listen_hub {
                let (sn, max_p) = (Arc::clone(&sem), conc * 2);
                hub.subscribe(notify_channel(&cfg.queue), cancel.clone(), move |p| {
                    let want = if p == "*" {
                        conc
                    } else {
                        p.trim().parse::<usize>().unwrap_or(1).clamp(1, conc)
                    };
                    let add = want.min(max_p.saturating_sub(sn.available_permits()));
                    if add > 0 {
                        sn.add_permits(add);
                    }
                });
            }
            for idx in 0..conc {
                let (r, q, s, c) = (
                    Arc::clone(self),
                    cfg.queue.clone(),
                    Arc::clone(&sem),
                    cancel.clone(),
                );
                tasks.spawn(async move { r.worker_loop(q, poll, s, idx, c).await });
            }
        }
        if let Err(e) = self.client.recover_stale(Duration::from_secs(900)).await {
            warn!(err = %e, "startup recover_stale failed");
        }
        let (qc, rc) = (Arc::clone(&self.client), cancel.clone());
        tasks.spawn(async move {
            let mut iv = delayed_iv(Duration::from_secs(300));
            iv.tick().await;
            loop {
                tokio::select! {
                    () = rc.cancelled() => return,
                    _ = iv.tick() => if let Err(e) = qc.recover_stale(Duration::from_secs(900)).await { warn!(err = %e, "recover_stale failed"); }
                }
            }
        });
        cancel.cancelled().await;
        while tasks.join_next().await.is_some() {}
        Ok(())
    }

    async fn worker_loop(
        self: &Arc<Self>,
        q: String,
        poll: Duration,
        sem: Arc<Semaphore>,
        idx: usize,
        c: Cancel,
    ) {
        let jitter_ms = ((idx as u64) * 250).min((poll.as_millis() as u64) / 2);
        let mut iv = tokio::time::interval_at(
            tokio::time::Instant::now() + poll + Duration::from_millis(jitter_ms),
            poll,
        );
        iv.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            while !c.is_cancelled() {
                match self.client.claim_next(&q).await {
                    Ok(Some(job)) => self.execute_job(job, c.clone()).await,
                    Ok(None) => break,
                    Err(_) if c.is_cancelled() => return,
                    Err(e) => {
                        error!(queue = %q, worker = idx, err = %e, "failed claiming job");
                        break;
                    }
                }
            }
            tokio::select! {
                () = c.cancelled() => return,
                res = sem.acquire() => if let Ok(p) = res { p.forget(); },
                _ = iv.tick() => {}
            }
        }
    }

    async fn execute_job(&self, job: Job, parent: Cancel) {
        let qc = &self.client;
        let Some(handler) = read_rw(&self.handlers).get(&job.job_type).cloned() else {
            let msg = format!("worker: no handler for {}", job.job_type);
            if let Err(e) = retry_transient_db(|| qc.fail(&job, &msg)).await {
                warn!(job_id = job.id, err = %e, "failed recording missing-handler job failure");
            }
            return;
        };
        let (job_id, queue, job_type, attempts, max_attempts, claim_token) = (
            job.id,
            job.queue.clone(),
            job.job_type.clone(),
            job.attempts,
            job.max_attempts,
            job.claim_token.clone(),
        );
        let trace = job
            .payload
            .get("_trace")
            .and_then(Value::as_object)
            .map(|m| TraceMetadata {
                request_id: m
                    .get("request_id")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .into(),
                traceparent: m
                    .get("traceparent")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .into(),
            })
            .unwrap_or_default();
        let jc = parent.child_token();
        let span = info_span!("worker.job", job_id, queue = %queue, job_type = %job_type, request_id = %trace.request_id);
        let mut fut = std::pin::pin!(
            AssertUnwindSafe(with_current_trace(trace, handler(job, jc.clone())))
                .catch_unwind()
                .instrument(span)
        );
        let iv = (qc.lease_duration / 3).clamp(Duration::from_millis(50), Duration::from_secs(60));
        let mut lease_deadline = Instant::now() + qc.lease_duration;
        let mut renewing = !claim_token.is_empty();
        let mut renew_sleep = std::pin::pin!(tokio::time::sleep(iv));
        enum RenewOutcome {
            Renewed(Instant),
            Retry,
            Cancel,
        }
        let mut renew_fut: Option<BoxFuture<RenewOutcome>> = None;
        let res = loop {
            if let Some(ref mut rf) = renew_fut {
                tokio::select! {
                    biased;
                    r = &mut fut => break r,
                    out = rf.as_mut() => {
                        renew_fut = None;
                        match out {
                            RenewOutcome::Renewed(dl) => {
                                lease_deadline = dl;
                                renew_sleep.as_mut().reset(tokio::time::Instant::now() + iv);
                            }
                            RenewOutcome::Retry => {
                                let rem = lease_deadline.saturating_duration_since(Instant::now());
                                renew_sleep.as_mut().reset(tokio::time::Instant::now() + iv.min(rem));
                            }
                            RenewOutcome::Cancel => renewing = false,
                        }
                    }
                }
            } else if renewing {
                tokio::select! {
                    biased;
                    r = &mut fut => break r,
                    () = &mut renew_sleep => {
                        let (qc_c, tok_c, jc_c, dl) = (
                            Arc::clone(qc),
                            claim_token.clone(),
                            jc.clone(),
                            lease_deadline,
                        );
                        renew_fut = Some(Box::pin(async move {
                            let started = Instant::now();
                            match tokio::time::timeout(Duration::from_secs(5), qc_c.renew_lease(job_id, &tok_c)).await {
                                Ok(Ok(true)) => RenewOutcome::Renewed(started + qc_c.lease_duration),
                                Ok(Ok(false)) => {
                                    warn!(job_id, "job lease lost, cancelling");
                                    jc_c.cancel();
                                    RenewOutcome::Cancel
                                }
                                _ if Instant::now() >= dl => {
                                    warn!(job_id, "job lease renewal failed past deadline, cancelling");
                                    jc_c.cancel();
                                    RenewOutcome::Cancel
                                }
                                _ => {
                                    warn!(job_id, "job lease renewal error/timeout");
                                    RenewOutcome::Retry
                                }
                            }
                        }));
                    }
                }
            } else {
                break fut.await;
            }
        };
        jc.cancel();
        let err = match res {
            Ok(Ok(())) => {
                JOBS_OK.fetch_add(1, Ordering::Relaxed);
                match retry_transient_db(|| qc.complete_with_token(job_id, &claim_token)).await {
                    Ok(false) => warn!(job_id, "job completion fenced out"),
                    Err(e) => warn!(job_id, err = %e, "complete_with_token failed after retries"),
                    Ok(true) => {}
                }
                return;
            }
            Ok(Err(m)) => m,
            Err(p) => {
                let d = p
                    .downcast_ref::<&str>()
                    .copied()
                    .or_else(|| p.downcast_ref::<String>().map(String::as_str))
                    .unwrap_or("non-string panic");
                format!("panic executing job {job_id} ({job_type}): {d}")
            }
        };
        if parent.is_cancelled() {
            if let Err(e) = qc.release_on_shutdown(job_id, &claim_token).await {
                warn!(job_id, err = %e, "release_on_shutdown failed");
            }
        } else {
            JOBS_ERR.fetch_add(1, Ordering::Relaxed);
            match retry_transient_db(|| {
                qc.fail_by_id(job_id, &claim_token, attempts, max_attempts, &err)
            })
            .await
            {
                Ok(true) => {
                    warn!(job_id, job_type = %job_type, err = %err, "job moved to failed_jobs")
                }
                Err(e) => warn!(job_id, err = %e, "fail_by_id failed after retries"),
                Ok(false) => {}
            }
        }
    }
}

/// CE-F5: Zero-alloc (<=64B) recursive secret/PII key redaction for `failed_jobs`.
const EXACT_NO_US: &[&str] = &[
    "accesskey",
    "apikey",
    "appkey",
    "auth",
    "authorization",
    "bearer",
    "code",
    "cookie",
    "email",
    "mobile",
    "otp",
    "pem",
    "pfx",
    "phone",
    "pkcs12",
    "privatekey",
    "secretkey",
    "target",
];
const EXACT_US: &[&str] = &[
    "auth_code",
    "captcha_code",
    "email_code",
    "mfa_code",
    "options_encrypted",
    "otp_code",
    "recovery_code",
    "set_cookie",
    "sms_code",
    "totp_code",
    "verify_code",
];
const KEY_SUBS: &[&str] = &[
    "api_key",
    "api_v3_key",
    "sign_key",
    "mch_key",
    "app_key",
    "secret_key",
    "access_key",
    "private_key",
    "signing_key",
    "encryption_key",
    "master_key",
    "client_key",
    "consumer_key",
    "hmac_key",
    "jwt_key",
    "session_key",
    "cert_key",
    "key_pem",
    "_key_enc",
];
const GEN_SUBS: &[&str] = &[
    "secret",
    "password",
    "passwd",
    "passphrase",
    "token",
    "credential",
];
const SENS_SUF: &[&str] = &[
    "_pem",
    "_cookie",
    "_authorization",
    "_email",
    "_phone",
    "_mobile",
    "_otp",
    "_verify_code",
];

#[inline]
fn is_sensitive_norm(s: &str, has_us: bool) -> bool {
    if !has_us {
        return EXACT_NO_US.contains(&s)
            || (s.len() >= 5 && GEN_SUBS.iter().any(|p| s.contains(p)));
    }
    EXACT_US.contains(&s)
        || (s.contains("key") && KEY_SUBS.iter().any(|p| s.contains(p)))
        || SENS_SUF.iter().any(|p| s.ends_with(p))
        || GEN_SUBS.iter().any(|p| s.contains(p))
}

#[inline]
fn is_sensitive_job_key(key: &str) -> bool {
    let bytes = key.as_bytes();
    if bytes.len() <= 64 {
        let (mut buf, mut has_us) = ([0u8; 64], false);
        for (dst, &b) in buf.iter_mut().zip(bytes) {
            let n = if b == b'-' {
                b'_'
            } else {
                b.to_ascii_lowercase()
            };
            has_us |= n == b'_';
            *dst = n;
        }
        if let Ok(s) = std::str::from_utf8(&buf[..bytes.len()]) {
            return is_sensitive_norm(s, has_us);
        }
    }
    let norm = key.to_ascii_lowercase().replace('-', "_");
    is_sensitive_norm(&norm, norm.contains('_'))
}

pub fn sanitize_failed_job_payload(payload: &Value) -> Value {
    match payload {
        Value::Object(m) => {
            let it = m.iter().filter(|(k, _)| !is_sensitive_job_key(k));
            Value::Object(
                it.map(|(k, v)| (k.clone(), sanitize_failed_job_payload(v)))
                    .collect(),
            )
        }
        Value::Array(a) => Value::Array(a.iter().map(sanitize_failed_job_payload).collect()),
        other => other.clone(),
    }
}

async fn cleanup_expired_ledgers(pool: &PgPool) -> Res<u64> {
    const LK: &str =
        "SELECT pg_try_advisory_xact_lock(hashtextextended('omi:cleanup_expired_ledgers', 0))";
    const SQLS: &[&str] = &[
        "DELETE FROM idempotency_keys WHERE expires_at < now()",
        "UPDATE verify_codes SET dispatch_secret_enc=NULL, dispatch_claim_expires_at=NULL, dispatch_state=CASE WHEN dispatch_state IN ('pending','claimed') THEN 'failed' ELSE dispatch_state END WHERE dispatch_secret_enc IS NOT NULL AND (expires_at<=now() OR consumed_at IS NOT NULL OR dispatch_state IN ('sent','uncertain','failed'))",
        "DELETE FROM verify_codes WHERE expires_at < now() - interval '24 hours'",
        "DELETE FROM webhook_deliveries WHERE created_at < now() - interval '30 days'",
        "DELETE FROM job_effect_ledger WHERE created_at < now() - interval '30 days' AND effect_scope NOT IN ('order_settled_payment','ai_enhance','photo_scan_verdict','photo_rehandle','ai_tags','ai_description')",
    ];
    let mut c = pool.get().await?;
    let tx = c.transaction().await?;
    let mut total = 0u64;
    if tx.q_val::<bool>(LK, &[]).await? {
        for sql in SQLS {
            total = total.saturating_add(tx.q_exec(sql, &[]).await?);
        }
    }
    tx.commit().await?;
    if total > 0 {
        info!(purged = total, "cleaned up expired ledger rows");
    }
    Ok(total)
}

pub async fn reconcile_invariants_if_leader(pool: &PgPool) -> Res<Option<InvariantsReport>> {
    let run = || async { check_invariants(pool).await.map_err(WorkerError::from) };
    let key = "omi:nightly_invariant_reconciliation";
    let Some(rep) = try_advisory_with(pool, key, run).await? else {
        return Ok(None);
    };
    RECONCILE_RUNS.fetch_add(1, Ordering::Relaxed);
    if !rep.ok {
        RECONCILE_VIOLS.fetch_add(rep.total_violations, Ordering::Relaxed);
        for chk in rep.checks.iter().filter(|c| !c.ok) {
            warn!(check = %chk.name, violations = chk.violations, detail = %chk.detail, "nightly invariant violation");
        }
    }
    Ok(Some(rep))
}

pub type CronTaskFuture = BoxFuture<Result<(), String>>;
pub type CronTaskFn = Arc<dyn Fn() -> CronTaskFuture + Send + Sync>;

#[derive(Default)]
pub struct Scheduler {
    tasks: RwLock<Vec<(String, Schedule, CronTaskFn)>>,
}
crate::impl_opaque_debug!(Scheduler);

pub struct SchedulerHandle {
    cancel: Cancel,
    join_set: JoinSet<()>,
}
impl SchedulerHandle {
    pub async fn stop(mut self, timeout: Duration) -> Res {
        self.cancel.cancel();
        let drain = async { while self.join_set.join_next().await.is_some() {} };
        tokio::time::timeout(timeout, drain).await.ok();
        self.join_set.abort_all();
        Ok(())
    }
}

async fn enqueue_cron_jobs(
    q: Option<&QueueClient>,
    jts: &[&str],
    bucket: &str,
) -> Result<(), String> {
    if let Some(qc) = q {
        for jt in jts {
            let opt = EnqueueOptions::with_key(format!("cron:{jt}:{bucket}"));
            qc.enqueue(QUEUE_DEFAULT, jt, &json!({}), Some(&opt))
                .await
                .map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

impl Scheduler {
    pub fn new() -> Self {
        Self::default()
    }

    fn add<F, Fut>(&self, spec: &str, name: &str, f: F) -> Res
    where
        F: Fn() -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<(), String>> + Send + 'static,
    {
        let fs: Vec<&str> = spec.split_whitespace().collect();
        let norm = if fs.len() == 5 {
            format!("0 {}", fs.join(" "))
        } else {
            spec.trim().into()
        };
        let sched = Schedule::from_str(&norm)
            .map_err(|e| WorkerError(format!("invalid cron {spec:?}: {e}")))?;
        write_rw(&self.tasks).push((name.into(), sched, Arc::new(move || Box::pin(f()))));
        Ok(())
    }

    pub fn register_default_tasks(
        &self,
        q: Option<Arc<QueueClient>>,
        tf: Option<CronTaskFn>,
    ) -> Res {
        const H: &[&str] = &[
            "cleanup_expired_subscriptions",
            "cleanup_expired_photos",
            "cleanup_expired_admin_exports",
            "expire_pending_orders",
        ];
        const D: &[&str] = &["cleanup_orphan_temp_files", "scan_orphan_blobs"];
        let (q1, q2) = (q.clone(), q.clone());
        self.add("0 * * * *", "hourly_maintenance", move || {
            let q = q1.clone();
            async move {
                if let Some(ref qc) = q {
                    if let Err(e) = qc.recover_stale(Duration::from_secs(900)).await {
                        warn!(err = %e, "hourly recover_stale failed");
                    }
                    if let Err(e) = cleanup_expired_ledgers(qc.pool()).await {
                        warn!(err = %e, "hourly cleanup_expired_ledgers failed");
                    }
                }
                let bucket = Utc::now().format("%Y%m%d%H").to_string();
                enqueue_cron_jobs(q.as_deref(), H, &bucket).await
            }
        })?;
        self.add("0 3 * * *", "daily_tiering_and_orphans", move || {
            let (q, tf) = (q2.clone(), tf.clone());
            async move {
                let err = match tf {
                    Some(ref f) => f().await.err(),
                    None => None,
                };
                let bucket = Utc::now().format("%Y%m%d").to_string();
                enqueue_cron_jobs(q.as_deref(), D, &bucket).await?;
                err.map_or(Ok(()), Err)
            }
        })?;
        self.add(
            "30 3 * * *",
            "nightly_invariant_reconciliation",
            move || {
                let q = q.clone();
                async move {
                    if let Some(ref qc) = q {
                        reconcile_invariants_if_leader(qc.pool())
                            .await
                            .map_err(|e| e.to_string())?;
                    }
                    Ok(())
                }
            },
        )
    }

    pub fn start(&self) -> SchedulerHandle {
        let (cancel, mut join_set) = (Cancel::new(), JoinSet::new());
        for (name, schedule, func) in read_rw(&self.tasks).clone() {
            let tc = cancel.clone();
            join_set.spawn(async move {
                let mut cursor = Utc::now();
                while let Some(next) = schedule.after(&cursor).next() {
                    let delay = (next - Utc::now()).to_std().unwrap_or(Duration::ZERO);
                    tokio::select! { () = tc.cancelled() => return, () = tokio::time::sleep(delay) => {} }
                    if tc.is_cancelled() { return; }
                    cursor = next.max(Utc::now());
                    let t0 = Instant::now();
                    let run = AssertUnwindSafe(func()).catch_unwind();
                    match tokio::time::timeout(Duration::from_secs(1800), run).await {
                        Ok(Ok(Ok(()))) => info!(task = %name, ms = t0.elapsed().as_millis(), "cron ok"),
                        Ok(Ok(Err(e))) => error!(task = %name, err = %e, "cron failed"),
                        _ => error!(task = %name, "cron panicked or timed out"),
                    }
                }
            });
        }
        SchedulerHandle { cancel, join_set }
    }
}
