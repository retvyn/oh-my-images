use std::fmt::Display;
use std::fs;
use std::net::IpAddr;
use std::sync::atomic::{AtomicBool, Ordering};

use omi_core::config::{
    EnvConfig, build_postgres_dsn, default_env_file, load_env_file, write_env_file,
    write_secret_file_atomic,
};
pub use omi_core::db::validate_pg_version_num;
use omi_core::db::{
    DbError, MigrateOptions, ProbeResult, ProgressCallback, SeedParams, migrate, new_pool,
    new_raw_pool, probe_server, seed_initial_data,
};
use omi_core::tiering::ensure_future_partitions;
use omi_media::MediaProcessor;
use tokio::sync::Mutex as AsyncMutex;
use tracing::{error, info, warn};

use crate::util::*;

pub type InstallProgressFn = Arc<dyn Fn(&str, i32, &str, bool) + Send + Sync>;
type InstCtx = InstallRequestContext;

fn ie<T, E: Display>(r: Result<T, E>, what: &str) -> Res<T> {
    r.map_err(|err| {
        error!(err = %err, "install: {what}");
        AppError::internal("INSTALL_FAILED", format!("failed to {what}"))
    })
}
fn chk_item(name: &str, passed: bool, detail: impl Into<String>) -> InstallCheckItem {
    InstallCheckItem {
        name: name.into(),
        passed,
        detail: detail.into(),
    }
}

sql_consts!(
    INSTALL_STATE_SEL = "SELECT 1 FROM omi_meta.install_state WHERE id = 1",
    INSTALL_STATE_INS = "INSERT INTO omi_meta.install_state (id, installed_at, version, key_fingerprint) VALUES (1, now(), $1, $2) ON CONFLICT (id) DO NOTHING RETURNING id",
);
err_fns!(
    already_installed => AppError::conflict("ALREADY_INSTALLED", "application is already installed"),
);

async fn install_state_exists(pool: &PgPool) -> Res<bool> {
    let c = pool.get().await?;
    match c.query_opt(INSTALL_STATE_SEL, &[]).await {
        Ok(Some(_)) => Ok(true),
        Ok(None) => Ok(false),
        Err(ref e) if is_missing_relation_or_schema(e) => Ok(false),
        Err(e) => Err(e.into()),
    }
}

pub_dto! {
    #[derive(Default)] #[serde(default)] pub struct InstallDbParams { pub host: String, pub port: u16, pub user: String, pub password: String, pub database: String, pub sslmode: String, pub enable_ducklake: Option<bool>, pub lakehouse_path: String }
    #[derive(PartialEq, Eq)] pub struct InstallCheckItem { pub name: String, pub passed: bool, pub detail: String }
    #[derive(PartialEq, Eq)] pub struct InstallStatus { pub installed: bool, pub install_token_required: bool, pub data_dir_writable: bool, pub media_engine_healthy: bool, pub checks: Vec<InstallCheckItem> }
}

data_structs! {
    #[derive(Debug, Clone, Default)] pub struct InstallerConfig { pub data_dir: PathBuf, pub env_file: PathBuf, pub lakehouse_path: String, pub version: String, pub explicit_install_token: Option<String>, pub require_install_token: bool }
    #[derive(Debug, Clone, Default)] pub struct InstallRequestContext { pub remote_addr: String, pub x_forwarded_for: String, pub x_real_ip: String }
    #[derive(Clone, Default)] pub struct ExecuteParams { pub host: String, pub port: u16, pub user: String, pub password: String, pub database: String, pub sslmode: String, pub enable_ducklake: bool, pub lakehouse_path: String, pub site_title: String, pub site_subtitle: String, pub site_url: String, pub admin_username: String, pub admin_email: String, pub admin_password: String, pub data_dir: String, pub env_file: String, pub version: String }
    pub struct ExecuteResult { pub db_pool: PgPool, pub settings: Arc<SettingsStore>, pub cipher: Cipher, pub dsn: String, pub app_key: String, pub jwt_secret: String, pub hmac_secret: String, pub lakehouse_path: String, pub site_url: String }
    #[derive(Default)] struct TokenState { token: String, path: Option<PathBuf>, always: bool }
    /// First-time installation service (S06 `X-Install-Token` constant-time verification + permanent post-install 404).
    pub struct InstallerService { data_dir: PathBuf, env_file: PathBuf, lakehouse_path: String, version: String, installed: AtomicBool, install_mu: AsyncMutex<()>, token_state: RwLock<TokenState> }
}
impl std::fmt::Debug for ExecuteParams {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ExecuteParams")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("user", &self.user)
            .field("password", &redact_secret(&self.password))
            .field("database", &self.database)
            .field("sslmode", &self.sslmode)
            .field("enable_ducklake", &self.enable_ducklake)
            .field("lakehouse_path", &self.lakehouse_path)
            .field("site_title", &self.site_title)
            .field("site_subtitle", &self.site_subtitle)
            .field("site_url", &self.site_url)
            .field("admin_username", &self.admin_username)
            .field("admin_email", &self.admin_email)
            .field("admin_password", &redact_secret(&self.admin_password))
            .field("data_dir", &self.data_dir)
            .field("env_file", &self.env_file)
            .field("version", &self.version)
            .finish()
    }
}
impl_opaque_debug!(ExecuteResult, lakehouse_path);
impl_opaque_debug!(InstallerService, data_dir);

impl InstallerConfig {
    pub fn from_env_config(c: &EnvConfig, ver: impl Into<String>) -> Self {
        Self {
            data_dir: default_path(c.data_dir.trim(), "./data"),
            env_file: default_path(c.env_file.trim(), &default_env_file()),
            lakehouse_path: str_or(&c.lakehouse_path, "/var/lib/lakehouse"),
            version: str_or(&ver.into(), "dev"),
            explicit_install_token: c.install_token.clone(),
            require_install_token: c.require_install_token,
        }
    }
}

impl InstallDbParams {
    pub fn normalize(&mut self) -> bool {
        norm_db(
            [&mut self.host, &mut self.user, &mut self.database],
            &mut self.port,
            &mut self.sslmode,
        )
    }
}
fn norm_db(mut fs: [&mut String; 3], pt: &mut u16, ssl: &mut String) -> bool {
    for s in &mut fs {
        **s = s.trim().into();
    }
    *ssl = str_or(ssl, "disable");
    if *pt == 0 {
        *pt = 5432;
    }
    fs.iter().all(|s| !s.is_empty())
}
async fn probe_database(dsn: &str, lh: &str) -> Result<ProbeResult, DbError> {
    let pool = new_raw_pool(dsn).await?;
    let res = probe_server(&pool, lh).await;
    pool.close();
    res
}

impl InstallerService {
    pub fn new(cfg: InstallerConfig) -> Self {
        let data_dir = default_path(&cfg.data_dir, "./data");
        let env_file = default_path(&cfg.env_file, &default_env_file());
        let locked = data_dir.join("install.lock").exists();
        let mut ts = TokenState::default();
        if !locked {
            if let Some(exp) = opt_trim(cfg.explicit_install_token.as_deref()) {
                info!("FIRST-TIME INSTALL TOKEN configured explicitly");
                (ts.token, ts.always) = (exp.into(), true);
            } else {
                let p = data_dir.join("install.token");
                let ex = fs::read_to_string(&p)
                    .ok()
                    .and_then(|s| opt_trim(Some(&s)).map(str::to_string));
                ts.token = ex.unwrap_or_else(|| {
                    let t = crypto::random_hex(16).unwrap_or_default();
                    if !t.is_empty() {
                        let d = format!("{t}\n");
                        let wr = write_secret_file_atomic(&p, d.as_bytes());
                        if let Err(err) = wr {
                            error!(token_file = %p.display(), err = %err, "persist install.token");
                        }
                        info!(token_file = %p.display(), "FIRST-TIME INSTALL TOKEN generated");
                    }
                    t
                });
                (ts.path, ts.always) = (Some(p), cfg.require_install_token);
            }
        }
        Self {
            token_state: RwLock::new(ts),
            data_dir,
            env_file,
            lakehouse_path: str_or(&cfg.lakehouse_path, "/var/lib/lakehouse"),
            version: str_or(&cfg.version, "dev"),
            installed: AtomicBool::new(locked),
            install_mu: AsyncMutex::new(()),
        }
    }
    pub fn install_lock_path(&self) -> PathBuf {
        self.data_dir.join("install.lock")
    }
    pub fn is_installed(&self) -> bool {
        ret_if!(self.installed.load(Ordering::SeqCst), true);
        ret_if!(!self.install_lock_path().exists(), false);
        self.installed.store(true, Ordering::SeqCst);
        true
    }
    pub async fn is_installed_async(&self) -> bool {
        ret_if!(self.installed.load(Ordering::SeqCst), true);
        if tokio::fs::try_exists(self.install_lock_path())
            .await
            .unwrap_or(false)
        {
            self.installed.store(true, Ordering::SeqCst);
            true
        } else {
            false
        }
    }
    pub async fn is_installed_in_db(&self, pool: &PgPool) -> bool {
        ret_if!(self.installed.load(Ordering::SeqCst), true);
        match install_state_exists(pool).await {
            Ok(true) => {
                self.installed.store(true, Ordering::SeqCst);
                true
            }
            Ok(false) => false,
            Err(err) => {
                warn!(err = %err, "install state check failed");
                false
            }
        }
    }
    pub fn require_not_installed(&self) -> Res {
        ensure!(
            !self.is_installed(),
            AppError::not_found("NOT_FOUND", "not found")
        );
        Ok(())
    }
    async fn require_not_installed_async(&self) -> Res {
        ensure!(
            !self.is_installed_async().await,
            AppError::not_found("NOT_FOUND", "not found")
        );
        Ok(())
    }
    pub fn install_token(&self) -> String {
        read_rw(&self.token_state).token.clone()
    }
    fn token_required_uninstalled(&self, c: &InstCtx) -> bool {
        let raw = strip_host_port(&c.remote_addr);
        let lb = c.x_forwarded_for.trim().is_empty()
            && c.x_real_ip.trim().is_empty()
            && raw.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback());
        read_rw(&self.token_state).always || !lb
    }
    pub fn install_token_required_for(&self, c: &InstCtx) -> bool {
        !self.is_installed() && self.token_required_uninstalled(c)
    }
    fn check_token_value(&self, c: &InstCtx, h: OptS<'_>, b: OptS<'_>) -> Res {
        ret_if!(!self.token_required_uninstalled(c), Ok(()));
        let (exp, got) = (
            self.install_token(),
            opt_trim(h).or_else(|| opt_trim(b)).unwrap_or(""),
        );
        let ok = !exp.is_empty()
            && !got.is_empty()
            && crypto::constant_time_eq(got.as_bytes(), exp.as_bytes());
        let err =
            || AppError::forbidden("INSTALL_TOKEN_REQUIRED", "valid X-Install-Token required");
        ensure!(ok, err());
        Ok(())
    }
    pub fn verify_install_token(&self, c: &InstCtx, h: OptS<'_>, b: OptS<'_>) -> Res {
        self.require_not_installed()?;
        self.check_token_value(c, h, b)
    }
    async fn verify_install_token_async(&self, c: &InstCtx, h: OptS<'_>, b: OptS<'_>) -> Res {
        self.require_not_installed_async().await?;
        self.check_token_value(c, h, b)
    }

    pub async fn status(
        &self,
        c: &InstCtx,
        dsn: OptS<'_>,
        mp: Option<&dyn MediaProcessor>,
    ) -> Res<InstallStatus> {
        self.status_with_host(c, dsn, mp, None, None).await
    }

    pub async fn status_with_host(
        &self,
        c: &InstCtx,
        dsn: OptS<'_>,
        mp: Option<&dyn MediaProcessor>,
        request_host: OptS<'_>,
        configured_site_url: OptS<'_>,
    ) -> Res<InstallStatus> {
        self.require_not_installed_async().await?;
        let data_dir = self.data_dir.clone();
        let (dw, d_det, cs_ok, cs_det) = tokio::task::spawn_blocking(move || {
            let (w, wd) = check_dir_writable(&data_dir);
            let (cs, csd) = check_dir_case_sensitive(&data_dir);
            (w, wd, cs, csd)
        })
        .await
        .unwrap_or_else(|e| {
            (
                false,
                format!("directory check failed: {e}"),
                true,
                "skipped".into(),
            )
        });
        let (mh, m_det) = match mp.map(MediaProcessor::health) {
            Some(h) if h.status.eq_ignore_ascii_case("ok") => (
                true,
                format!(
                    "omi-media-engine {} ready (max_pixels={})",
                    h.version, h.max_pixels
                ),
            ),
            Some(_) => (false, "omi-media-engine unreachable".into()),
            None => (false, "omi-media-engine not configured".into()),
        };
        let ca_count = webpki_roots::TLS_SERVER_ROOTS.len();
        let (pid1_ok, pid1_det) = check_pid1_init();
        let mut checks = vec![
            chk_item("data_dir", dw, d_det),
            chk_item("filesystem_case_sensitivity", cs_ok, cs_det),
            chk_item("media_engine", mh, m_det),
            chk_item(
                "tls_root_ca",
                ca_count > 0,
                format!("{ca_count} bundled WebPKI root certificates available"),
            ),
            chk_item("container_init", pid1_ok, pid1_det),
        ];
        if let (Some(req_h), Some(cfg_u)) = (opt_trim(request_host), opt_trim(configured_site_url))
            && let Ok(parsed) = url::Url::parse(cfg_u)
            && let Some(cfg_host) = parsed.host_str()
        {
            let req_clean = strip_host_port(req_h).to_ascii_lowercase();
            let cfg_clean = cfg_host.to_ascii_lowercase();
            let same = req_clean == cfg_clean;
            checks.push(chk_item(
                "site_url_host",
                same,
                if same {
                    format!("Request Host ({req_clean}) matches OMI_SITE_URL")
                } else {
                    format!(
                        "Request Host ({req_clean}) differs from OMI_SITE_URL host ({cfg_clean})"
                    )
                },
            ));
        }
        if let Some(d) = opt_trim(dsn) {
            let fut = probe_database(d, &self.lakehouse_path);
            let ok = tokio::time::timeout(Dur::from_secs(2), fut)
                .await
                .is_ok_and(|r| r.is_ok());
            let st = if ok { "reachable" } else { "unreachable" };
            checks.push(chk_item(
                "database",
                ok,
                format!("preconfigured database {st}"),
            ));
        }
        let req = self.token_required_uninstalled(c);
        Ok(InstallStatus {
            installed: false,
            install_token_required: req,
            data_dir_writable: dw,
            media_engine_healthy: mh,
            checks,
        })
    }

    pub async fn check_db(
        &self,
        c: &InstCtx,
        h: OptS<'_>,
        b: OptS<'_>,
        mut p: InstallDbParams,
    ) -> Res<ProbeResult> {
        self.verify_install_token_async(c, h, b).await?;
        chk(p.normalize(), "host, user, and database are required")?;
        let [hs, us, pw, db, sl] = [&p.host, &p.user, &p.password, &p.database, &p.sslmode];
        let dsn = build_postgres_dsn(hs, p.port, us, pw, db, sl);
        let cerr =
            || AppError::unprocessable("DB_CONNECTION_FAILED", "unable to connect to PostgreSQL");
        let lh_bases = omi_core::config::lakehouse_allowed_bases(
            &self.data_dir.to_string_lossy(),
            &self.lakehouse_path,
        );
        let req_lh = omi_core::config::validate_lakehouse_path(&p.lakehouse_path, &lh_bases)
            .map_err(verr)?;
        let lh = str_or(&req_lh, &self.lakehouse_path);
        let pr = tokio::time::timeout(Dur::from_secs(10), probe_database(&dsn, &lh))
            .await
            .map_err(|_| cerr())?
            .map_err(|err| {
                warn!(host = %p.host, port = p.port, err = %err, "install check-db failed");
                cerr()
            })?;
        let ok = pr.supported && validate_pg_version_num(pr.pg_version_num).is_ok();
        let msg = format!(
            "PostgreSQL 18.0 or higher is required (detected PostgreSQL {})",
            pr.pg_major
        );
        ensure!(ok, AppError::unprocessable("UNSUPPORTED_PG_VERSION", msg));
        Ok(pr)
    }

    pub async fn execute(
        &self,
        c: &InstCtx,
        h: OptS<'_>,
        b: OptS<'_>,
        mut p: ExecuteParams,
        emit: Option<InstallProgressFn>,
    ) -> Res<ExecuteResult> {
        let Ok(_g) = self.install_mu.try_lock() else {
            return Err(AppError::conflict(
                "INSTALL_IN_PROGRESS",
                "installation is already running",
            ));
        };
        self.verify_install_token_async(c, h, b).await?;
        let ok_db = norm_db(
            [&mut p.host, &mut p.user, &mut p.database],
            &mut p.port,
            &mut p.sslmode,
        );
        chk(ok_db, "database host, user, and database are required")?;
        (p.admin_username, p.admin_email) =
            (p.admin_username.trim().into(), p.admin_email.trim().into());
        let ok_a = !p.admin_username.is_empty()
            && !p.admin_email.is_empty()
            && p.admin_password.len() >= 8;
        chk(
            ok_a,
            "admin username, email, and password (min 8 chars) required",
        )?;
        let dd = str_or(&p.data_dir, &self.data_dir.to_string_lossy());
        let ef = str_or(&p.env_file, &self.env_file.to_string_lossy());
        let lh_bases = omi_core::config::lakehouse_allowed_bases(&dd, &self.lakehouse_path);
        let req_lh = omi_core::config::validate_lakehouse_path(&p.lakehouse_path, &lh_bases)
            .map_err(verr)?;
        let lh = str_or(&req_lh, &self.lakehouse_path);
        let (ver, su) = (
            str_or(&p.version, &self.version),
            p.site_url.trim().to_string(),
        );
        if !su.is_empty() {
            omi_core::config::validate_http_url_str(&su)
                .map_err(|m| verr(format!("invalid site.url: {m}")))?;
        }
        let prog = |s: &str, pct: i32, m: &str, done: bool| {
            if let Some(ref cb) = emit {
                cb(s, pct, m, done);
            }
        };
        prog(
            "validate",
            5,
            "Validating parameters and generating keys",
            false,
        );
        let mut ev = load_env_file(&ef).unwrap_or_default();
        let existing_key = |k: &str| {
            ev.get(k)
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
                .or_else(|| omi_core::config::env_non_empty(k))
        };
        let app_key = match existing_key("OMI_APP_KEY") {
            Some(k) if Cipher::from_hex(&k).is_ok() => k,
            _ => ie(crypto::generate_key_hex(), "generate encryption key")?,
        };
        let jwt_secret = match existing_key("OMI_JWT_SECRET") {
            Some(s) => s,
            None => ie(crypto::random_hex(32), "generate JWT secret")?,
        };
        let hmac_secret = match existing_key("OMI_HMAC_SECRET") {
            Some(s) => s,
            None => ie(crypto::random_hex(32), "generate HMAC secret")?,
        };
        let cipher = ie(Cipher::from_hex(&app_key), "initialize cipher")?;
        prog("connect_db", 12, "Connecting to PostgreSQL (>= 18)", false);
        let [hs, us, pw, db, sl] = [&p.host, &p.user, &p.password, &p.database, &p.sslmode];
        let dsn = build_postgres_dsn(hs, p.port, us, pw, db, sl);
        let pool = new_pool(&dsn).await.map_err(|err| {
            warn!(err = %err, "install database connect/verify failed");
            let (code, msg) = match err {
                DbError::UnsupportedPgVersion { .. } => {
                    ("UNSUPPORTED_PG_VERSION", "PostgreSQL 18.0+ is required")
                }
                _ => ("DB_CONNECTION_FAILED", "failed to connect to PostgreSQL"),
            };
            AppError::unprocessable(code, msg)
        })?;
        let run: Res<Arc<SettingsStore>> =
            with_advisory_lock(&pool, "omi_installer_bootstrap", || async {
                if install_state_exists(&pool).await? {
                    self.installed.store(true, Ordering::SeqCst);
                    return Err(already_installed());
                }
                let mig_cb: Option<ProgressCallback> = emit.as_ref().map(|cb| {
                    let c = Arc::clone(cb);
                    Arc::new(move |s: &str, n, m: &str| c(s, n, m, false)) as ProgressCallback
                });
                let opts = MigrateOptions {
                    enable_ducklake: p.enable_ducklake,
                    lakehouse_path: lh.clone(),
                    progress_fn: mig_cb,
                };
                let mig = ie(migrate(&pool, opts).await, "run database migrations")?;
                if install_state_exists(&pool).await? {
                    self.installed.store(true, Ordering::SeqCst);
                    return Err(already_installed());
                }
                prog("partitions", 75, "Creating monthly partitions", false);
                let pf = ensure_future_partitions(&pool, Utc::now(), 3).await;
                ie(pf, "create monthly partitions")?;
                prog(
                    "write_config",
                    80,
                    "Persisting installation keys and environment",
                    false,
                );
                ie(
                    tokio::fs::create_dir_all(Path::new(&dd).join("uploads")).await,
                    "create uploads dir",
                )?;
                let ps = p.port.to_string();
                for (k, v) in [
                    ("APP_ENV", "production"),
                    ("DATABASE_URL", &dsn),
                    ("PG_HOST", hs),
                    ("PG_PORT", &ps),
                    ("PG_USER", us),
                    ("PG_PASSWORD", pw),
                    ("PG_DATABASE", db),
                    ("PG_SSLMODE", sl),
                    ("OMI_DATA_DIR", &dd),
                    ("OMI_SITE_URL", &su),
                    ("OMI_LAKEHOUSE_PATH", &lh),
                    ("OMI_APP_KEY", &app_key),
                    ("OMI_JWT_SECRET", &jwt_secret),
                    ("OMI_HMAC_SECRET", &hmac_secret),
                ] {
                    ev.insert(k.into(), v.into());
                }
                // H02: persist .env keys BEFORE seeding encrypted rows so an interrupted install
                // always resumes with the exact same OMI_APP_KEY.
                ie(write_env_file(&ef, &ev), "write .env file")?;
                prog("seed", 88, "Seeding initial data and superadmin", false);
                let seed = SeedParams {
                    site_title: str_or(&p.site_title, "Oh-My-Images"),
                    site_subtitle: p.site_subtitle,
                    site_url: su.clone(),
                    data_dir: dd.clone(),
                    lakehouse_path: lh.clone(),
                    admin_username: p.admin_username,
                    admin_email: p.admin_email,
                    admin_password: p.admin_password,
                };
                ie(
                    seed_initial_data(&pool, &cipher, seed).await,
                    "seed initial data",
                )?;
                // H02: verify every seeded/existing storage config is decryptable with active cipher.
                let rows = sql!(
                    all pool,
                    "SELECT prefix, options_encrypted FROM storages"
                )?;
                for row in rows {
                    let (pfx, enc): (String, Vec<u8>) = row_get!(row; String, Vec<u8>);
                    ie(
                        cipher.decrypt(&enc),
                        &format!("verify storage '{pfx}' decryption with active OMI_APP_KEY"),
                    )?;
                }
                let fp = crypto::sha256_hex(app_key.as_bytes());
                let ver_col = truncate_utf8(&ver, 64);
                if sql!(opt pool, INSTALL_STATE_INS, ver_col, fp)?.is_none() {
                    self.installed.store(true, Ordering::SeqCst);
                    return Err(already_installed());
                }
                prog("finalize", 95, "Writing install lock", false);
                let meta = json!({
                    "installed_at": Utc::now().to_rfc3339(), "version": ver,
                    "pg_version": mig.probe.pg_version, "ducklake_enabled": mig.ducklake_enabled,
                });
                let body = serde_json::to_vec_pretty(&meta).unwrap_or_else(|_| b"{}".to_vec());
                let lp = Path::new(&dd).join("install.lock");
                ie(write_secret_file_atomic(&lp, &body), "write install.lock")?;
                Ok(Arc::new(SettingsStore::new(Some(pool.clone()))))
            })
            .await;
        let settings = match run {
            Ok(s) => s,
            Err(e) => {
                pool.close();
                return Err(e);
            }
        };
        prog("complete", 100, "Installation completed successfully", true);
        let tok_path = {
            let mut ts = write_rw(&self.token_state);
            ts.token.clear();
            ts.path.take()
        };
        if let Some(tp) = tok_path {
            tokio::fs::remove_file(tp).await.ok();
        }
        self.installed.store(true, Ordering::SeqCst);
        Ok(ExecuteResult {
            db_pool: pool,
            settings,
            cipher,
            dsn,
            app_key,
            jwt_secret,
            hmac_secret,
            lakehouse_path: lh,
            site_url: su,
        })
    }
}

pub fn check_dir_writable(dir: &Path) -> (bool, String) {
    let d = dir.display().to_string();
    if fs::create_dir_all(dir).is_err() {
        return (false, format!("cannot create directory {d}"));
    }
    let tok = crypto::random_hex(6).unwrap_or_else(|_| "probe".into());
    let probe = dir.join(format!(".omi-write-test-{tok}"));
    if fs::write(&probe, b"ok").is_err() {
        return (false, format!("directory {d} is not writable"));
    }
    fs::remove_file(&probe).ok();
    (true, format!("{d} is writable"))
}

pub fn check_dir_case_sensitive(dir: &Path) -> (bool, String) {
    if fs::create_dir_all(dir).is_err() {
        return (true, "skipped (directory unavailable)".into());
    }
    let tok = crypto::random_hex(6).unwrap_or_else(|_| "probe".into());
    let upper = dir.join(format!(".omi-CaseCheck-{tok}"));
    let lower = dir.join(format!(".omi-casecheck-{tok}"));
    if fs::write(&upper, b"cs").is_err() {
        return (true, "skipped (cannot probe)".into());
    }
    let insensitive = lower.exists();
    fs::remove_file(&upper).ok();
    if insensitive {
        (
            false,
            "data_dir is on a case-insensitive filesystem (may cause short-key collisions on local storage)".into(),
        )
    } else {
        (true, "data_dir filesystem is case-sensitive".into())
    }
}

fn check_pid1_init() -> (bool, String) {
    #[cfg(target_os = "linux")]
    {
        if std::process::id() == 1 {
            return (
                false,
                "process is running as PID 1 without --init; enable tini/docker --init for zombie reaping".into(),
            );
        }
        if let Ok(comm) = fs::read_to_string("/proc/1/comm") {
            let name = comm.trim();
            return (true, format!("PID 1 is '{name}'"));
        }
    }
    (true, "init environment check passed".into())
}
