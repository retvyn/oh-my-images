mod healthcheck;

use std::fmt::Display;
use std::future::Future;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use clap::{ArgAction, Args, Parser, Subcommand};
use omi_core::config::{EnvConfig, SettingsStore, default_env_file};
use omi_core::crypto::{self, Cipher};
use omi_core::db::{self, DbExt, ListenHub, MigrateOptions, PgPool};
use omi_core::tiering::{self, Archiver};
use omi_core::worker::{
    EnqueueOptions, QUEUE_MEDIA, QueueClient, Runner, Scheduler, SchedulerHandle,
    default_queue_configs,
};
use omi_media::{MediaEngine, MediaEngineConfig, MediaProcessor};
use omi_server::{AppServices, AppState, RouterOptions, new_router};
use omi_svc_media::{JOB_TYPE_PHOTO_REHANDLE, OrphanService, PhotoRehandleJobPayload};
use tokio::net::TcpListener;
use tokio::sync::Mutex;
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;
use tracing::{error, info, warn};

pub const APP_VERSION: &str = match option_env!("OMI_VERSION") {
    Some(v) => v,
    None => env!("CARGO_PKG_VERSION"),
};
type Res<T = ()> = Result<T, String>;
type BoxFut = Pin<Box<dyn Future<Output = Res> + Send>>;

#[derive(Debug, Parser)]
#[command(
    name = "oh-my-images",
    version = APP_VERSION,
    about = "Oh-My-Images — Pure-Rust Cloud-Native Image Hosting & Album SaaS",
    disable_version_flag = false
)]
pub struct Cli {
    #[arg(long, global = true)]
    pub env_file: Option<String>,
    #[command(subcommand)]
    pub command: Commands,
}

#[derive(Debug, Args, Clone, Default)]
pub struct MediaArgs {
    #[arg(long)]
    pub max_pixels: Option<u64>,
    #[arg(long)]
    pub media_concurrency: Option<usize>,
    #[arg(long, hide = true)]
    pub media_bin: Option<String>,
    #[arg(long, hide = true)]
    pub media_socket: Option<String>,
    #[arg(long, hide = true)]
    pub media_endpoint: Option<String>,
    #[arg(long, hide = true)]
    pub media_auth_token: Option<String>,
}

#[derive(Debug, Args, Clone, Default)]
pub struct ServeArgs {
    #[command(flatten)]
    pub media: MediaArgs,
    #[arg(long)]
    pub addr: Option<String>,
    #[arg(long)]
    pub data_dir: Option<String>,
    #[arg(long)]
    pub web_dir: Option<String>,
}

#[derive(Debug, Args, Clone)]
pub struct CheckInvariantsArgs {
    #[arg(long, default_value = "")]
    pub dsn: String,
    #[arg(long = "json", default_value_t = true, action = ArgAction::Set)]
    pub json_out: bool,
}

#[derive(Debug, Args, Clone)]
pub struct HealthcheckArgs {
    #[arg(long, default_value = "")]
    pub url: String,
    #[arg(long, default_value = "3s")]
    pub timeout: String,
}

#[derive(Debug, Args, Clone)]
pub struct ResetPasswordArgs {
    #[arg(long, default_value = "")]
    pub username: String,
    #[arg(long, default_value = "")]
    pub email: String,
    #[arg(long, default_value = "")]
    pub password: String,
}

pub type WorkerArgs = MediaArgs;

#[derive(Debug, Subcommand, Clone)]
pub enum TieringAction {
    Run {
        #[arg(long, default_value = "")]
        table: String,
    },
    Partitions {
        #[arg(long, default_value_t = 3)]
        months_ahead: i32,
    },
}

#[derive(Debug, Subcommand)]
pub enum Commands {
    Serve(ServeArgs),
    Api(ServeArgs),
    Worker(WorkerArgs),
    Migrate {
        #[arg(long, default_value_t = true, action = ArgAction::Set)]
        ducklake: bool,
        #[arg(long)]
        lakehouse_path: Option<String>,
    },
    Tiering {
        #[command(subcommand)]
        action: Option<TieringAction>,
    },
    Rehandle {
        #[arg(long, default_value = "")]
        photo_id: String,
        #[arg(long)]
        all: bool,
        #[arg(long)]
        batch_id: Option<String>,
    },
    #[command(name = "clean-orphans")]
    CleanOrphans {
        #[arg(long, default_value = "10m")]
        older_than: String,
    },
    #[command(name = "check-invariants")]
    CheckInvariants(CheckInvariantsArgs),
    Healthcheck(HealthcheckArgs),
    #[command(name = "reset-password")]
    ResetPassword(ResetPasswordArgs),
    #[command(name = "install-token")]
    InstallToken {
        #[arg(long)]
        data_dir: Option<String>,
    },
    Version,
}

impl MediaArgs {
    fn apply(&self, cfg: &mut EnvConfig) -> Res {
        if let Some(v) = self.max_pixels {
            cfg.media_max_pixels = v;
        }
        if let Some(v) = self.media_concurrency {
            cfg.media_concurrency = v;
        }
        let _ = cfg.accept_deprecated_media_flags(
            self.media_bin.as_deref(),
            self.media_socket.as_deref(),
            self.media_endpoint.as_deref(),
            self.media_auth_token.as_deref(),
        );
        cfg.validate().map_err(err_str)
    }
}

fn err_str<E: Display>(e: E) -> String {
    e.to_string()
}

fn non_empty(s: Option<&str>) -> Option<&str> {
    s.map(str::trim).filter(|v| !v.is_empty())
}

fn env_var(k: &str) -> Option<String> {
    std::env::var(k)
        .ok()
        .and_then(|v| non_empty(Some(&v)).map(str::to_string))
}

fn set_opt(dst: &mut String, src: Option<&str>) {
    if let Some(v) = non_empty(src) {
        *dst = v.into();
    }
}

pub fn format_version_banner() -> String {
    format!(
        "oh-my-images {APP_VERSION} (rust {}/{})",
        std::env::consts::OS,
        std::env::consts::ARCH
    )
}

pub fn normalize_listen_addr(raw: &str) -> String {
    match raw.trim() {
        "" => "0.0.0.0:8080".into(),
        t if t.starts_with(':') => format!("0.0.0.0{t}"),
        t => t.into(),
    }
}

pub fn resolve_invariants_dsn(explicit_dsn: &str, env_cfg: Option<&EnvConfig>) -> String {
    non_empty(Some(explicit_dsn))
        .or_else(|| env_cfg.and_then(|c| non_empty(Some(&c.database_url))))
        .map(str::to_string)
        .or_else(|| {
            ["OMI_TEST_DATABASE_URL", "OMI_TEST_DSN", "TEST_DATABASE_URL"]
                .into_iter()
                .find_map(env_var)
        })
        .unwrap_or_else(|| db::DEFAULT_TEST_DATABASE_URL.into())
}

fn load_env(ef: Option<&str>) -> Res<EnvConfig> {
    let p = non_empty(ef)
        .map(str::to_string)
        .unwrap_or_else(default_env_file);
    let c = EnvConfig::load_from_env(Some(&p)).map_err(err_str)?;
    c.validate().map_err(err_str)?;
    Ok(c)
}

pub fn build_in_process_media_engine(cfg: &EnvConfig) -> Arc<dyn MediaProcessor> {
    let d = PathBuf::from(non_empty(Some(&cfg.data_dir)).unwrap_or("./data"));
    let mut allowed = vec![d.join("tmp"), d.join("cloud_cache"), d.join("uploads")];
    for r in cfg.effective_allowed_local_roots() {
        if !allowed.contains(&r) {
            allowed.push(r);
        }
    }
    Arc::new(MediaEngine::new(MediaEngineConfig {
        max_pixels: cfg.media_max_pixels,
        concurrency: cfg.media_concurrency,
        allowed_dirs: allowed,
        watermark_allowed_dirs: vec![d.join("watermarks")],
    }))
}

pub fn parse_duration_str(raw: &str) -> Res<Duration> {
    let s = raw.trim();
    if s.is_empty() {
        return Err("empty duration".into());
    }
    let bad = |_| format!("invalid duration {raw:?}");
    if let Some(ms) = s.strip_suffix("ms") {
        return Ok(Duration::from_millis(ms.parse::<u64>().map_err(bad)?));
    }
    for (sfx, mult) in [("s", 1u64), ("m", 60), ("h", 3600)] {
        if let Some(n) = s.strip_suffix(sfx) {
            return Ok(Duration::from_secs(
                n.parse::<u64>().map_err(bad)?.saturating_mul(mult),
            ));
        }
    }
    Ok(Duration::from_secs(s.parse::<u64>().map_err(bad)?))
}

pub fn resolve_healthcheck_url(explicit_url: &str) -> String {
    if let Some(u) = non_empty(Some(explicit_url)) {
        return u.into();
    }
    let mut host = "127.0.0.1";
    let mut port = env_var("OMI_PORT")
        .or_else(|| env_var("PORT"))
        .unwrap_or_default();
    let cfg_addr = || {
        EnvConfig::load_from_env(Some(&default_env_file()))
            .ok()
            .and_then(|c| non_empty(Some(&c.listen_addr)).map(str::to_string))
    };
    if let Some(addr) = env_var("OMI_ADDR").or_else(cfg_addr) {
        let sa = addr.parse::<SocketAddr>().ok();
        if addr.starts_with('[') || sa.is_some_and(|s| s.is_ipv6()) {
            host = "[::1]";
        }
        if port.is_empty()
            && let Some(p) = sa
                .map(|s| s.port().to_string())
                .or_else(|| addr.rsplit_once(':').map(|(_, p)| p.into()))
                .filter(|p| !p.is_empty())
        {
            port = p;
        }
    }
    format!(
        "http://{host}:{}/healthz",
        if port.is_empty() { "8080" } else { &port }
    )
}

async fn with_pool<F: FnOnce(EnvConfig, PgPool) -> Fut, Fut: Future<Output = Res>>(
    ef: Option<&str>,
    f: F,
) -> Res {
    let cfg = load_env(ef)?;
    if cfg.database_url.trim().is_empty() {
        return Err("DATABASE_URL is required".into());
    }
    let pool = db::new_pool(&cfg.database_url).await.map_err(err_str)?;
    let res = f(cfg, pool.clone()).await;
    pool.close();
    res
}

async fn boot_app(
    env_file: Option<&str>,
    media: &MediaArgs,
    overrides: [Option<&str>; 3],
    req_db: bool,
) -> Res<(
    EnvConfig,
    Arc<AppState>,
    Option<(PgPool, Arc<SettingsStore>)>,
)> {
    let mut cfg = load_env(env_file)?;
    for (dst, src) in [
        (&mut cfg.listen_addr, overrides[0]),
        (&mut cfg.data_dir, overrides[1]),
        (&mut cfg.web_dir, overrides[2]),
    ] {
        set_opt(dst, src);
    }
    media.apply(&mut cfg)?;
    let (pool, st, cp) = if req_db || (cfg.is_installed() && !cfg.database_url.trim().is_empty()) {
        if cfg.database_url.trim().is_empty() {
            return Err("DATABASE_URL is required to run worker".into());
        }
        if cfg.app_key.trim().is_empty() {
            return Err(if req_db {
                "OMI_APP_KEY is required to run worker"
            } else {
                "OMI_APP_KEY is required when application is installed"
            }
            .into());
        }
        let p = db::new_pool(&cfg.database_url)
            .await
            .map_err(|e| format!("connect database: {e}"))?;
        let cp = non_empty(Some(&cfg.app_key))
            .map(|k| Cipher::from_hex(k).map_err(|e| format!("init app cipher: {e}")))
            .transpose()?;
        (
            Some(p.clone()),
            Some(Arc::new(SettingsStore::new(Some(p)))),
            cp,
        )
    } else {
        (None, None, None)
    };
    if cfg.media_url.is_none() && cfg.app_env.eq_ignore_ascii_case("production") {
        warn!(
            "OMI_MEDIA_URL is unset in production; configure a separate serving origin for uploaded media"
        );
    }
    let state = AppState::new(
        cfg.clone(),
        pool.clone(),
        st.clone(),
        cp,
        Some(build_in_process_media_engine(&cfg)),
        APP_VERSION,
    );
    Ok((cfg, state, pool.zip(st)))
}

#[derive(Default)]
struct BackgroundRuntime {
    started: bool,
    cancel: CancellationToken,
    tasks: JoinSet<()>,
    scheduler: Option<SchedulerHandle>,
    listen_hub: Option<Arc<ListenHub>>,
}

impl BackgroundRuntime {
    async fn start(
        &mut self,
        (pool, st, svc): (PgPool, Arc<SettingsStore>, Arc<AppServices>),
        cfg: &EnvConfig,
        with_worker: bool,
    ) {
        if self.started || self.cancel.is_cancelled() {
            return;
        }
        self.started = true;
        let hub = ListenHub::new(&cfg.database_url);
        self.listen_hub = Some(Arc::clone(&hub));
        let (s2, h2, c2) = (Arc::clone(&st), Arc::clone(&hub), self.cancel.clone());
        self.tasks.spawn(async move {
            let _ = s2.start_invalidation_listener(&h2, c2).await;
        });
        if !with_worker {
            return;
        }
        let runner = Arc::new(
            Runner::new(Arc::clone(&svc.queue), default_queue_configs()).with_listen_hub(hub),
        );
        svc.register_worker_handlers(&runner, &cfg.data_dir);
        let cw = self.cancel.clone();
        self.tasks.spawn(async move {
            if let Err(err) = runner.run(cw).await {
                error!(err = %err, "worker runner exited with error");
            }
        });
        let arch = Arc::new(
            Archiver::new(pool, cfg.lakehouse_path.clone())
                .with_allowed_bases(cfg.lakehouse_allowed_bases()),
        );
        let sched = Scheduler::new();
        let tier = Arc::new(move || -> BoxFut {
            let a = Arc::clone(&arch);
            Box::pin(async move { a.run_all(Utc::now()).await.map(|_| ()).map_err(err_str) })
        });
        match sched.register_default_tasks(Some(Arc::clone(&svc.queue)), Some(tier)) {
            Ok(()) => self.scheduler = Some(sched.start()),
            Err(err) => error!(err = %err, "failed registering cron tasks"),
        }
    }

    async fn shutdown(&mut self) {
        self.cancel.cancel();
        if let Some(sched) = self.scheduler.take() {
            let _ = sched.stop(Duration::from_secs(15)).await;
        }
        self.listen_hub = None;
        let _ = tokio::time::timeout(Duration::from_secs(15), async {
            while self.tasks.join_next().await.is_some() {}
        })
        .await;
        self.tasks.abort_all();
    }
}

async fn shutdown_signal() {
    #[cfg(unix)]
    let term = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut s) => {
                s.recv().await;
            }
            Err(_) => std::future::pending::<()>().await,
        }
    };
    #[cfg(not(unix))]
    let term = std::future::pending::<()>();
    tokio::select! { _ = tokio::signal::ctrl_c() => {}, _ = term => {} }
}

pub async fn run_serve(args: ServeArgs, with_worker: bool, env_file: Option<&str>) -> Res {
    let (cfg, state, deps) = boot_app(
        env_file,
        &args.media,
        [
            args.addr.as_deref(),
            args.data_dir.as_deref(),
            args.web_dir.as_deref(),
        ],
        false,
    )
    .await?;
    let bg = Arc::new(Mutex::new(BackgroundRuntime::default()));
    if let (Some((p, s)), Some(svc)) = (deps, state.services()) {
        bg.lock().await.start((p, s, svc), &cfg, with_worker).await;
    }
    let (bg_cb, st_cb) = (Arc::clone(&bg), Arc::clone(&state));
    state.set_on_installed(Arc::new(move |p, s, _| {
        let (bi, si) = (Arc::clone(&bg_cb), Arc::clone(&st_cb));
        if let Ok(h) = tokio::runtime::Handle::try_current() {
            h.spawn(async move {
                if let Some(svc) = si.services() {
                    bi.lock()
                        .await
                        .start((p, s, svc), &si.env_config(), with_worker)
                        .await;
                }
            });
        }
    }));
    let addr = normalize_listen_addr(&cfg.listen_addr);
    let lst = TcpListener::bind(&addr)
        .await
        .map_err(|e| format!("bind {addr}: {e}"))?;
    info!(
        addr = %addr,
        installed = state.is_installed(),
        worker = with_worker,
        media_mode = "in-process",
        "oh-my-images HTTP server listening"
    );
    let sd = Arc::clone(&state);
    let drain_ms = env_var("OMI_SHUTDOWN_DRAIN_DELAY_MS")
        .and_then(|v| v.parse().ok())
        .unwrap_or(if cfg.app_env.eq_ignore_ascii_case("production") {
            3_000
        } else {
            0
        });
    let router = new_router(RouterOptions {
        env_config: Some(cfg),
        state: Arc::clone(&state),
    });
    axum::serve(
        lst,
        router.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(async move {
        shutdown_signal().await;
        sd.begin_drain();
        info!(
            drain_delay_ms = drain_ms,
            "shutdown signal received; marked /readyz as draining"
        );
        if drain_ms > 0 {
            tokio::time::sleep(Duration::from_millis(drain_ms)).await;
        }
    })
    .await
    .map_err(|e| format!("http server error: {e}"))?;
    info!("shutdown signal received; draining background runtime");
    bg.lock().await.shutdown().await;
    state.close().await;
    Ok(())
}

pub async fn run_worker(args: WorkerArgs, env_file: Option<&str>) -> Res {
    let (cfg, state, deps) = boot_app(env_file, &args, [None; 3], true).await?;
    let (p, s) = deps.ok_or("failed to initialize worker database")?;
    let svc = state
        .services()
        .ok_or("failed to initialize worker services")?;
    let mut bg = BackgroundRuntime::default();
    bg.start((p, s, svc), &cfg, true).await;
    info!("oh-my-images worker started across 4 isolated queues (in-process media engine)");
    shutdown_signal().await;
    bg.shutdown().await;
    state.close().await;
    Ok(())
}

pub async fn run_healthcheck(args: HealthcheckArgs) -> Res {
    healthcheck::probe_health_endpoint(
        &resolve_healthcheck_url(&args.url),
        parse_duration_str(&args.timeout)?,
    )
    .await
}

pub async fn run_check_invariants(args: CheckInvariantsArgs, env_file: Option<&str>) -> Res {
    let dsn = resolve_invariants_dsn(&args.dsn, load_env(env_file).ok().as_ref());
    let pool = db::new_pool(&dsn).await.map_err(err_str)?;
    let rep = db::check_invariants(&pool).await.map_err(err_str)?;
    pool.close();
    if args.json_out {
        println!("{}", serde_json::to_string_pretty(&rep).map_err(err_str)?);
    } else {
        for c in &rep.checks {
            println!(
                "[{}] {} violations={} {}",
                if c.ok { "PASS" } else { "FAIL" },
                c.name,
                c.violations,
                c.detail
            );
        }
    }
    if !rep.ok {
        return Err(format!(
            "invariant check failed with {} violation(s)",
            rep.total_violations
        ));
    }
    Ok(())
}

pub async fn run_reset_password(args: ResetPasswordArgs, env_file: Option<&str>) -> Res {
    let by_u = non_empty(Some(&args.username)).map(|u| ("username = $1", u.to_string()));
    let by_e = || non_empty(Some(&args.email)).map(|e| ("LOWER(email) = LOWER($1)", e.to_string()));
    let Some((cond, arg)) = by_u.or_else(by_e).filter(|_| args.password.len() >= 8) else {
        return Err("provide --username or --email and --password (min 8 chars)".into());
    };
    let hash = crypto::hash_password_async(args.password)
        .await
        .map_err(err_str)?;
    with_pool(env_file, |_, pool| async move {
        let mut c = pool.get().await.map_err(err_str)?;
        let tx = c.transaction().await.map_err(err_str)?;
        let sql = format!(
            "UPDATE users SET password_hash = $2, session_version = session_version + 1, updated_at = now() WHERE {cond} RETURNING id"
        );
        let uid: uuid::Uuid = tx
            .q_opt_val(&sql, &[&arg, &hash])
            .await
            .map_err(|e| format!("update user password: {e}"))?
            .ok_or("user not found")?;
        let revoked = tx
            .q_exec(
                "DELETE FROM personal_access_tokens WHERE user_id = $1",
                &[&uid],
            )
            .await
            .map_err(|e| format!("revoke user personal access tokens: {e}"))?;
        tx.commit().await.map_err(err_str)?;
        SettingsStore::new(Some(pool))
            .notify(&format!("auth:user:{uid}"))
            .await;
        info!(
            user_id = %uid,
            revoked_tokens = revoked,
            "password reset complete, session_version bumped, and all API tokens revoked"
        );
        Ok(())
    })
    .await
}

pub async fn run_cli(cli: Cli) -> Res {
    let env_file = cli.env_file.as_deref();
    match cli.command {
        Commands::Version => {
            println!("{}", format_version_banner());
            Ok(())
        }
        Commands::Serve(a) => run_serve(a, true, env_file).await,
        Commands::Api(a) => run_serve(a, false, env_file).await,
        Commands::Worker(a) => run_worker(a, env_file).await,
        Commands::Healthcheck(a) => run_healthcheck(a).await,
        Commands::CheckInvariants(a) => run_check_invariants(a, env_file).await,
        Commands::ResetPassword(a) => run_reset_password(a, env_file).await,
        Commands::InstallToken { data_dir } => {
            let cfg = load_env(env_file)?;
            let base = PathBuf::from(
                non_empty(data_dir.as_deref())
                    .or_else(|| non_empty(Some(&cfg.data_dir)))
                    .unwrap_or("./data"),
            );
            if base.join("install.lock").exists() {
                return Err("application is already installed (install.lock exists)".into());
            }
            let p = base.join("install.token");
            let raw = tokio::fs::read_to_string(&p)
                .await
                .map_err(|e| format!("read {}: {e}", p.display()))?;
            println!(
                "{}",
                non_empty(Some(&raw)).ok_or_else(|| format!("{} is empty", p.display()))?
            );
            Ok(())
        }
        Commands::Migrate {
            ducklake,
            lakehouse_path,
        } => {
            with_pool(env_file, |cfg, pool| async move {
                let opts = MigrateOptions {
                    enable_ducklake: ducklake,
                    lakehouse_path: non_empty(lakehouse_path.as_deref())
                        .unwrap_or(&cfg.lakehouse_path)
                        .into(),
                    progress_fn: Some(Arc::new(|step, pct, msg| {
                        info!(step, percent = pct, message = msg, "migrate progress")
                    })),
                };
                let res = db::migrate(&pool, opts).await.map_err(err_str)?;
                info!(
                    applied = ?res.applied,
                    skipped = ?res.skipped,
                    ducklake_enabled = res.ducklake_enabled,
                    "migrations complete"
                );
                Ok(())
            })
            .await
        }
        Commands::Tiering { action } => {
            let (ahead, tbl) = match action {
                Some(TieringAction::Run { table }) => (None, table),
                Some(TieringAction::Partitions { months_ahead }) => {
                    (Some(months_ahead), String::new())
                }
                None => (None, String::new()),
            };
            with_pool(env_file, |cfg, pool| async move {
                let now = Utc::now();
                if let Some(m) = ahead {
                    let created_count = tiering::ensure_future_partitions(&pool, now, m)
                        .await
                        .map_err(err_str)?;
                    info!(created_count, "future partitions verified");
                } else {
                    let allowed_bases = cfg.lakehouse_allowed_bases();
                    let arch =
                        Archiver::new(pool, cfg.lakehouse_path).with_allowed_bases(allowed_bases);
                    if let Some(t) = non_empty(Some(&tbl)) {
                        let rep = arch.archive_table(t, now).await.map_err(err_str)?;
                        info!(
                            table = %rep.table_name,
                            partitions = ?rep.partitions_archived,
                            rows = rep.rows_archived,
                            "tiering archived table"
                        );
                    } else {
                        let reps = arch.run_all(now).await.map_err(err_str)?;
                        let rows_archived: i64 = reps.iter().map(|r| r.rows_archived).sum();
                        info!(tables = reps.len(), rows_archived, "tiering run completed");
                    }
                }
                Ok(())
            })
            .await
        }
        Commands::Rehandle {
            photo_id,
            all,
            batch_id,
        } => {
            let pid = non_empty(Some(&photo_id)).map(str::to_string);
            if pid.is_none() && !all {
                return Err("specify --photo-id=<uuid> or --all".into());
            }
            let bid = non_empty(batch_id.as_deref()).unwrap_or("").to_string();
            let key_prefix = if bid.is_empty() {
                "rehandle:cli".to_string()
            } else {
                format!("rehandle:{bid}")
            };
            with_pool(env_file, |_, pool| async move {
                let qc = QueueClient::new(pool.clone());
                if let Some(id) = pid {
                    let payload = PhotoRehandleJobPayload {
                        batch_id: bid,
                        photo_id: id.clone(),
                        handle_driver_id: String::new(),
                    };
                    let opts = EnqueueOptions::with_key(format!("{key_prefix}:{id}"));
                    let job_id = qc
                        .enqueue(QUEUE_MEDIA, JOB_TYPE_PHOTO_REHANDLE, &payload, Some(&opts))
                        .await
                        .map_err(err_str)?;
                    info!(photo_id = %id, job_id, "enqueued photo rehandle job");
                } else {
                    const CHUNK: i64 = 500;
                    let mut cursor: Option<(chrono::DateTime<Utc>, uuid::Uuid)> = None;
                    let mut total: u64 = 0;
                    loop {
                        let rows = match cursor {
                            None => {
                                pool.q_all(
                                    "SELECT created_at, id FROM photo_routes WHERE is_deleted = false ORDER BY created_at ASC, id ASC LIMIT $1",
                                    &[&CHUNK],
                                )
                                .await
                            }
                            Some((ts, id)) => {
                                pool.q_all(
                                    "SELECT created_at, id FROM photo_routes WHERE is_deleted = false AND (created_at, id) > ($1, $2) ORDER BY created_at ASC, id ASC LIMIT $3",
                                    &[&ts, &id, &CHUNK],
                                )
                                .await
                            }
                        }
                        .map_err(err_str)?;
                        if rows.is_empty() {
                            break;
                        }
                        if let Some(last) = rows.last() {
                            cursor = Some((last.get(0), last.get(1)));
                        }
                        let keyed: Vec<(PhotoRehandleJobPayload, String)> = rows
                            .iter()
                            .map(|r| {
                                let id = r.get::<_, uuid::Uuid>(1).to_string();
                                let key = format!("{key_prefix}:{id}");
                                (
                                    PhotoRehandleJobPayload {
                                        batch_id: bid.clone(),
                                        photo_id: id,
                                        handle_driver_id: String::new(),
                                    },
                                    key,
                                )
                            })
                            .collect();
                        let count = qc
                            .enqueue_batch_keyed(
                                QUEUE_MEDIA,
                                JOB_TYPE_PHOTO_REHANDLE,
                                &keyed,
                                None,
                            )
                            .await
                            .map_err(err_str)?;
                        total += count;
                        if (rows.len() as i64) < CHUNK {
                            break;
                        }
                    }
                    info!(count = total, "enqueued batch photo rehandle jobs");
                }
                Ok(())
            })
            .await
        }
        Commands::CleanOrphans { older_than } => {
            let older = parse_duration_str(&older_than)?;
            with_pool(env_file, |_, pool| async move {
                let n =
                    OrphanService::new(pool.clone(), None, Some(Arc::new(QueueClient::new(pool))))
                        .scan_and_enqueue_orphans_older_than(500, Some(older))
                        .await
                        .map_err(err_str)?;
                info!(count = n, older_than = %older_than, "queued orphan blob cleanup jobs");
                Ok(())
            })
            .await
        }
    }
}

enum LogMsg {
    Line(Vec<u8>),
    Flush(std::sync::mpsc::SyncSender<()>),
}

struct NonBlockingWriter {
    tx: std::sync::mpsc::SyncSender<LogMsg>,
    buf: Vec<u8>,
}

impl std::io::Write for NonBlockingWriter {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        self.buf.extend_from_slice(data);
        Ok(data.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        if !self.buf.is_empty() {
            let line = std::mem::take(&mut self.buf);
            let _ = self.tx.try_send(LogMsg::Line(line));
        }
        Ok(())
    }
}

impl Drop for NonBlockingWriter {
    fn drop(&mut self) {
        let _ = std::io::Write::flush(self);
    }
}

#[derive(Clone)]
struct NonBlockingMakeWriter(std::sync::mpsc::SyncSender<LogMsg>);

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for NonBlockingMakeWriter {
    type Writer = NonBlockingWriter;

    fn make_writer(&'a self) -> Self::Writer {
        NonBlockingWriter {
            tx: self.0.clone(),
            buf: Vec::with_capacity(256),
        }
    }
}

/// Flushes buffered async stdout logs when dropped after shutdown.
pub struct TracingGuard(Option<std::sync::mpsc::SyncSender<LogMsg>>);

impl Drop for TracingGuard {
    fn drop(&mut self) {
        if let Some(tx) = self.0.take() {
            let (ack_tx, ack_rx) = std::sync::mpsc::sync_channel(1);
            if tx.send(LogMsg::Flush(ack_tx)).is_ok() {
                let _ = ack_rx.recv_timeout(Duration::from_secs(2));
            }
        }
    }
}

#[must_use = "keep TracingGuard alive until shutdown to flush logs"]
pub fn init_tracing() -> TracingGuard {
    let ef = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info,omi_http=warn"));
    let (tx, rx) = std::sync::mpsc::sync_channel::<LogMsg>(4096);
    let spawned = std::thread::Builder::new()
        .name("omi-log".into())
        .spawn(move || {
            use std::io::Write as _;
            let stdout = std::io::stdout();
            let mut buf = Vec::with_capacity(16 * 1024);
            while let Ok(msg) = rx.recv() {
                match msg {
                    LogMsg::Line(b) => {
                        buf.clear();
                        buf.extend_from_slice(&b);
                        let mut acks = Vec::new();
                        while let Ok(next) = rx.try_recv() {
                            match next {
                                LogMsg::Line(nb) => buf.extend_from_slice(&nb),
                                LogMsg::Flush(ack) => acks.push(ack),
                            }
                        }
                        {
                            let mut out = stdout.lock();
                            let _ = out.write_all(&buf);
                            let _ = out.flush();
                        }
                        for ack in acks {
                            let _ = ack.send(());
                        }
                    }
                    LogMsg::Flush(ack) => {
                        let _ = stdout.lock().flush();
                        let _ = ack.send(());
                    }
                }
            }
        })
        .is_ok();
    let res = if spawned {
        tracing_subscriber::fmt()
            .json()
            .with_env_filter(ef)
            .with_writer(NonBlockingMakeWriter(tx.clone()))
            .try_init()
    } else {
        tracing_subscriber::fmt()
            .json()
            .with_env_filter(ef)
            .try_init()
    };
    let guard = if spawned && res.is_ok() {
        TracingGuard(Some(tx))
    } else {
        TracingGuard(None)
    };
    if let Err(err) = res {
        warn!(err = %err, "tracing subscriber already initialized");
    }
    static HOOK: std::sync::Once = std::sync::Once::new();
    HOOK.call_once(|| {
        std::panic::set_hook(Box::new(|info| {
            let p = info.payload();
            let msg = p
                .downcast_ref::<&str>()
                .copied()
                .or_else(|| p.downcast_ref::<String>().map(String::as_str))
                .unwrap_or("non-string panic payload");
            let loc = info
                .location()
                .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()));
            tracing::error!(
                thread = std::thread::current().name().unwrap_or("unnamed"),
                location = loc.as_deref().unwrap_or("unknown"),
                panic = %msg,
                "unhandled panic caught by panic hook"
            );
        }));
    });
    guard
}
