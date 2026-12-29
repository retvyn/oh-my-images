use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::future::Future;
use std::io::{self, Write as _};
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use arc_swap::ArcSwapOption;
use serde::Serialize;
use serde_json::Value;
use tokio_postgres::types::Json as PgJson;
use tokio_util::sync::CancellationToken;
use url::Url;

use crate::crypto;
use crate::db::{DbExt, ListenHub, PgPool, nil_if_empty, read_rw, redact_secret, write_rw};
use crate::model::AppError;

const NOTIFY_CH: &str = "omi_settings_changed";
const NOTIFY_RS: char = '\x1e';
const NOTIFY_US: char = '\x1f';
const DEFAULT_TTL: Duration = Duration::from_secs(60);
pub const DEFAULT_MAX_UPLOAD_BYTES: u64 = 100 << 20;
pub const MAX_UPLOAD_BYTES_CEILING: u64 = 512 << 20;
const ESC: &[(char, char)] = &[
    ('n', '\n'),
    ('r', '\r'),
    ('t', '\t'),
    ('"', '"'),
    ('\\', '\\'),
];

type Res<T = ()> = Result<T, ConfigError>;
type StrMap = HashMap<String, String>;

struct CachedSnap<T> {
    snap: Arc<T>,
    exp: Instant,
}

/// Shared CE-G5 epoch-fenced, singleflight, lock-free-read TTL snapshot cache.
pub struct SnapCache<T> {
    ttl: Duration,
    cur: ArcSwapOption<CachedSnap<T>>,
    meta: RwLock<(u64, bool)>,
    inflight: tokio::sync::Mutex<()>,
}
impl<T> SnapCache<T> {
    pub fn new(ttl: Duration) -> Self {
        let ttl = if ttl.is_zero() { DEFAULT_TTL } else { ttl };
        Self {
            ttl,
            cur: ArcSwapOption::empty(),
            meta: RwLock::new((0, false)),
            inflight: tokio::sync::Mutex::new(()),
        }
    }
    fn bump(&self, close: bool) -> u64 {
        let mut g = write_rw(&self.meta);
        if !close || !g.1 {
            g.0 = g.0.wrapping_add(1);
            g.1 |= close;
            self.cur.store(None);
        }
        g.0
    }
    pub fn invalidate(&self) {
        self.bump(false);
    }
    pub fn close(&self) {
        self.bump(true);
    }
    pub async fn with_or_load<R, E, F, Fut>(
        &self,
        force: bool,
        mut load: F,
        f: impl FnOnce(&Arc<T>) -> R,
    ) -> Result<R, E>
    where
        F: FnMut() -> Fut,
        Fut: Future<Output = Result<T, E>>,
    {
        if !force {
            let guard = self.cur.load();
            if let Some(entry) = guard.as_deref()
                && entry.exp > Instant::now()
            {
                return Ok(f(&entry.snap));
            }
        }
        let _flight = self.inflight.lock().await;
        for attempt in 0..3 {
            let start = if force && attempt == 0 {
                self.bump(false)
            } else {
                let guard = self.cur.load();
                if let Some(entry) = guard.as_deref()
                    && entry.exp > Instant::now()
                {
                    return Ok(f(&entry.snap));
                }
                read_rw(&self.meta).0
            };
            let (snap, exp) = (Arc::new(load().await?), Instant::now() + self.ttl);
            let mut g = write_rw(&self.meta);
            if g.1 {
                return Ok(f(&snap));
            }
            let ok = g.0 == start;
            if ok {
                // F-07: advance epoch on install so no older load can overwrite a newer snapshot.
                g.0 = g.0.wrapping_add(1);
                self.cur.store(Some(Arc::new(CachedSnap {
                    snap: Arc::clone(&snap),
                    exp,
                })));
            }
            drop(g);
            if ok || attempt == 2 {
                return Ok(f(&snap));
            }
        }
        unreachable!()
    }
    pub async fn get_or_load<E, F, Fut>(&self, force: bool, load: F) -> Result<Arc<T>, E>
    where
        F: FnMut() -> Fut,
        Fut: Future<Output = Result<T, E>>,
    {
        self.with_or_load(force, load, Arc::clone).await
    }
}

crate::def_err! {
    pub enum ConfigError {
        #[error("config: setting not found")] SettingNotFound,
        #[error("config: validation error: {0}")] Validation(String),
        #[error("config: io error: {0}")] Io(#[from] std::io::Error),
        #[error("config: {0}")] Other(String),
    }
    from_str: [tokio_postgres::Error, deadpool_postgres::PoolError, AppError, serde_json::Error];
    to_app(e): {
        ConfigError::SettingNotFound => Self::not_found("SETTING_NOT_FOUND", e.to_string()),
        ConfigError::Validation(m) => Self::validation_error(m),
        o => Self::internal("CONFIG_ERROR", o.to_string()),
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct EnvConfig {
    pub app_env: String,
    pub listen_addr: String,
    pub data_dir: String,
    pub web_dir: String,
    pub site_url: String,
    pub media_url: Option<String>,
    pub media_enforce_host: bool,
    pub max_upload_bytes: u64,
    pub allowed_local_roots: Vec<PathBuf>,
    pub allow_filename_naming_rule: bool,
    pub env_file: String,
    pub database_url: String,
    pub app_key: String,
    pub jwt_secret: String,
    pub hmac_secret: String,
    pub metrics_token: String,
    pub media_max_pixels: u64,
    pub media_concurrency: usize,
    pub lakehouse_path: String,
    pub trusted_proxies: Vec<String>,
    pub allow_theme_import: bool,
    pub install_token: Option<String>,
    pub require_install_token: bool,
    pub cookie_secure: Option<bool>,
    pub media_required: bool,
    pub storage_allow_loopback_dns: bool,
    pub shutdown_drain_delay_ms: Option<u64>,
    parse_errors: Vec<String>,
}

impl std::fmt::Debug for EnvConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EnvConfig")
            .field("app_env", &self.app_env)
            .field("listen_addr", &self.listen_addr)
            .field("database_url", &redact_secret(&self.database_url))
            .field("app_key", &redact_secret(&self.app_key))
            .field("jwt_secret", &redact_secret(&self.jwt_secret))
            .field("hmac_secret", &redact_secret(&self.hmac_secret))
            .field("metrics_token", &redact_secret(&self.metrics_token))
            .field(
                "install_token",
                &self.install_token.as_deref().map(redact_secret),
            )
            .finish_non_exhaustive()
    }
}

/// Centralized process-environment lookup helpers (keeps `std::env::var` confined to `config.rs`).
pub fn env_non_empty(k: &str) -> Option<String> {
    std::env::var(k).ok().and_then(|v| nil_if_empty(&v))
}

pub fn env_u64(k: &str, default: u64) -> u64 {
    env_non_empty(k)
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

fn parse_bool_str(raw: &str) -> Option<bool> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" | "t" | "on" => Some(true),
        "false" | "0" | "no" | "f" | "off" => Some(false),
        _ => None,
    }
}

pub fn env_opt_bool(k: &str) -> Option<bool> {
    parse_bool_str(&env_non_empty(k)?)
}

pub fn resolve_test_dsn() -> Option<String> {
    ["OMI_TEST_DATABASE_URL", "OMI_TEST_DSN", "TEST_DATABASE_URL"]
        .into_iter()
        .find_map(env_non_empty)
}

pub fn default_env_file() -> String {
    env_non_empty("OMI_ENV_FILE").unwrap_or_else(|| ".env".into())
}

impl EnvConfig {
    pub fn load_from_env(env_path: Option<&str>) -> Res<Self> {
        let path = env_path
            .and_then(nil_if_empty)
            .unwrap_or_else(default_env_file);
        let file = match load_env_file(&path) {
            Ok(m) => m,
            Err(ConfigError::Io(ref e)) if e.kind() == std::io::ErrorKind::NotFound => {
                StrMap::new()
            }
            Err(e) => return Err(e),
        };
        let env: StrMap = std::env::vars().collect();
        Ok(Self::load_from_maps(&path, &env, &file))
    }

    pub fn load_from_maps(env_path: &str, env: &StrMap, file: &StrMap) -> Self {
        let mut parse_errors = Vec::new();
        let g = |k: &str, fb: &str| -> String {
            let v = env
                .get(k)
                .filter(|s| !s.is_empty())
                .or_else(|| file.get(k).filter(|s| !s.is_empty()));
            v.cloned().unwrap_or_else(|| fb.into())
        };
        let raw_opt = |k: &str| -> Option<String> {
            env.get(k)
                .filter(|s| !s.trim().is_empty())
                .or_else(|| file.get(k).filter(|s| !s.trim().is_empty()))
                .map(|s| s.trim().to_string())
        };
        let mut parse_pos_u64 = |k: &str, fb: u64, max: Option<u64>, desc: &str| -> u64 {
            let Some(raw) = raw_opt(k) else {
                return fb;
            };
            match raw.parse::<u64>() {
                Ok(v) if v > 0 && max.is_none_or(|m| v <= m) => v,
                _ => {
                    parse_errors.push(format!("invalid {k}={raw:?}: {desc}"));
                    fb
                }
            }
        };
        let data_dir = g("OMI_DATA_DIR", "./data");
        let mut dsn = g("DATABASE_URL", "");
        let (h, db, u) = (
            g("PG_HOST", "127.0.0.1"),
            g("PG_DATABASE", "oh_my_images"),
            g("PG_USER", "omi"),
        );
        let pg_port = parse_pos_u64(
            "PG_PORT",
            5432,
            Some(u64::from(u16::MAX)),
            "expected integer in 1..=65535",
        ) as u16;
        let media_max_pixels = parse_pos_u64(
            "OMI_MAX_PIXELS",
            100_000_000,
            None,
            "expected positive integer",
        );
        let max_upload_bytes = parse_pos_u64(
            "OMI_MAX_UPLOAD_BYTES",
            DEFAULT_MAX_UPLOAD_BYTES,
            Some(MAX_UPLOAD_BYTES_CEILING),
            "expected integer in 1..=536870912",
        );
        drop(parse_pos_u64);
        let has_pg = env.contains_key("PG_HOST")
            || file.get("PG_HOST").is_some_and(|s| !s.is_empty())
            || file.get("PG_DATABASE").is_some_and(|s| !s.is_empty());
        if dsn.is_empty() && has_pg && !h.is_empty() && !db.is_empty() && !u.is_empty() {
            let (pw, ssl) = (g("PG_PASSWORD", ""), g("PG_SSLMODE", "disable"));
            dsn = build_postgres_dsn(&h, pg_port, &u, &pw, &db, &ssl);
        }
        let conc = match raw_opt("OMI_MEDIA_CONCURRENCY") {
            None => 0usize,
            Some(raw) => match raw.parse::<usize>() {
                Ok(v) => v,
                Err(_) => {
                    parse_errors.push(format!(
                        "invalid OMI_MEDIA_CONCURRENCY={raw:?}: expected non-negative integer"
                    ));
                    0
                }
            },
        };
        let p_raw = g("OMI_TRUSTED_PROXIES", "");
        let proxies = p_raw.trim().split(',').filter_map(nil_if_empty).collect();
        let mut parse_bool = |k: &str, fb: bool| -> bool {
            match raw_opt(k) {
                None => fb,
                Some(raw) => match parse_bool_str(&raw) {
                    Some(v) => v,
                    None => {
                        parse_errors.push(format!(
                            "invalid {k}={raw:?}: expected boolean (true/false/1/0)"
                        ));
                        fb
                    }
                },
            }
        };
        let theme = parse_bool("OMI_ALLOW_THEME_IMPORT", false);
        let media_url = raw_opt("OMI_MEDIA_URL").map(|s| s.trim_end_matches('/').to_string());
        let media_enforce_host = parse_bool("OMI_MEDIA_ENFORCE_HOST", media_url.is_some());
        let allow_filename_naming_rule = parse_bool("OMI_ALLOW_FILENAME_NAMING_RULE", false);
        drop(parse_bool);
        let allowed_local_roots = g("OMI_ALLOWED_LOCAL_ROOTS", "")
            .split(',')
            .filter_map(nil_if_empty)
            .map(PathBuf::from)
            .collect();
        // Process-env-only security & runtime controls (never loaded from `.env` file).
        let env_only = |k: &str| env.get(k).and_then(|s| nil_if_empty(s));
        let mut parse_env_only_bool = |k: &str, fb: Option<bool>| -> Option<bool> {
            let Some(raw) = env_only(k) else {
                return fb;
            };
            match parse_bool_str(&raw) {
                Some(v) => Some(v),
                None => {
                    parse_errors.push(format!(
                        "invalid {k}={raw:?}: expected boolean (true/false/1/0)"
                    ));
                    fb
                }
            }
        };
        let install_token = env_only("OMI_INSTALL_TOKEN");
        let require_install_token =
            parse_env_only_bool("OMI_REQUIRE_INSTALL_TOKEN", Some(false)).unwrap_or(false);
        let cookie_secure = parse_env_only_bool("OMI_COOKIE_SECURE", None);
        let media_required = parse_env_only_bool("OMI_MEDIA_REQUIRED", Some(true)).unwrap_or(true);
        let storage_allow_loopback_dns =
            parse_env_only_bool("OMI_STORAGE_ALLOW_LOOPBACK_DNS", Some(false)).unwrap_or(false);
        drop(parse_env_only_bool);
        let shutdown_drain_delay_ms = match env_only("OMI_SHUTDOWN_DRAIN_DELAY_MS") {
            None => None,
            Some(raw) => match raw.parse::<u64>() {
                Ok(v) => Some(v),
                Err(_) => {
                    parse_errors.push(format!(
                        "invalid OMI_SHUTDOWN_DRAIN_DELAY_MS={raw:?}: expected non-negative integer"
                    ));
                    None
                }
            },
        };
        Self {
            app_env: g("APP_ENV", "production"),
            listen_addr: g("OMI_ADDR", ":8080"),
            data_dir,
            web_dir: g("OMI_WEB_DIR", ""),
            site_url: g("OMI_SITE_URL", ""),
            media_url,
            media_enforce_host,
            max_upload_bytes,
            allowed_local_roots,
            allow_filename_naming_rule,
            env_file: env_path.into(),
            database_url: dsn,
            app_key: g("OMI_APP_KEY", ""),
            jwt_secret: g("OMI_JWT_SECRET", ""),
            hmac_secret: g("OMI_HMAC_SECRET", ""),
            metrics_token: g("OMI_METRICS_TOKEN", ""),
            media_max_pixels,
            media_concurrency: conc,
            lakehouse_path: g("OMI_LAKEHOUSE_PATH", "/var/lib/lakehouse"),
            trusted_proxies: proxies,
            allow_theme_import: theme,
            install_token,
            require_install_token,
            cookie_secure,
            media_required,
            storage_allow_loopback_dns,
            shutdown_drain_delay_ms,
            parse_errors,
        }
    }

    pub fn effective_shutdown_drain_delay_ms(&self) -> u64 {
        self.shutdown_drain_delay_ms
            .unwrap_or(if self.app_env.eq_ignore_ascii_case("production") {
                3_000
            } else {
                0
            })
    }

    pub fn accept_deprecated_media_flags(
        &mut self,
        media_bin: Option<&str>,
        media_socket: Option<&str>,
        media_endpoint: Option<&str>,
        media_auth_token: Option<&str>,
    ) -> Vec<&'static str> {
        let mut warned = Vec::new();
        for (flag, val) in [
            ("--media-bin", media_bin),
            ("--media-socket", media_socket),
            ("--media-endpoint", media_endpoint),
            ("--media-auth-token", media_auth_token),
        ] {
            if let Some(raw) = val {
                if raw.trim().is_empty() || raw.contains('\0') {
                    self.parse_errors.push(format!(
                        "invalid {flag}: must not be empty or contain NUL bytes"
                    ));
                } else {
                    tracing::warn!(
                        flag,
                        "deprecated media daemon flag is ignored; media compute runs in-process in pure Rust"
                    );
                    warned.push(flag);
                }
            }
        }
        warned
    }

    pub fn validate(&self) -> Res {
        let ve = |m: &str| ConfigError::Validation(m.into());
        if !self.parse_errors.is_empty() {
            return Err(ConfigError::Validation(self.parse_errors.join("; ")));
        }
        let addr = self.listen_addr.trim();
        if addr.is_empty() {
            return Err(ve("OMI_ADDR listen address must not be empty"));
        }
        let norm_addr = if addr.starts_with(':') {
            format!("0.0.0.0{addr}")
        } else {
            addr.to_string()
        };
        if norm_addr.parse::<std::net::SocketAddr>().is_err() {
            let valid_host_port = norm_addr
                .rsplit_once(':')
                .is_some_and(|(h, p)| !h.trim().is_empty() && p.parse::<u16>().is_ok());
            if !valid_host_port {
                return Err(ConfigError::Validation(format!(
                    "invalid OMI_ADDR={addr:?}: expected host:port or :port"
                )));
            }
        }
        if self.media_max_pixels == 0 {
            return Err(ve("OMI_MAX_PIXELS must be positive"));
        }
        if self.max_upload_bytes == 0 || self.max_upload_bytes > MAX_UPLOAD_BYTES_CEILING {
            return Err(ConfigError::Validation(format!(
                "OMI_MAX_UPLOAD_BYTES must be in 1..={MAX_UPLOAD_BYTES_CEILING}"
            )));
        }
        if let Some(ref mu) = self.media_url {
            validate_http_url_str(mu)
                .map_err(|m| ConfigError::Validation(format!("invalid OMI_MEDIA_URL: {m}")))?;
            if let Some(su) = nil_if_empty(&self.site_url)
                && same_http_origin(mu, &su)
            {
                return Err(ve(
                    "OMI_MEDIA_URL must use a different origin (scheme, host, port) from OMI_SITE_URL",
                ));
            }
        }
        for entry in &self.trusted_proxies {
            if crate::net_util::IpNet::parse(entry).is_err() {
                return Err(ConfigError::Validation(format!(
                    "invalid OMI_TRUSTED_PROXIES entry {entry:?}: expected IP or CIDR"
                )));
            }
        }
        if let Some(hk) = nil_if_empty(&self.app_key) {
            let dec = hex::decode(hk).map_err(|_| ve("OMI_APP_KEY must be 64 hex chars"))?;
            if dec.len() != crate::crypto::AES256_KEY_SIZE {
                return Err(ve("OMI_APP_KEY must decode to 32 bytes"));
            }
        }
        Ok(())
    }
    pub fn effective_allowed_local_roots(&self) -> Vec<PathBuf> {
        if !self.allowed_local_roots.is_empty() {
            return self.allowed_local_roots.clone();
        }
        let dd = nil_if_empty(&self.data_dir).unwrap_or_else(|| "./data".into());
        vec![PathBuf::from(dd).join("uploads")]
    }
    pub fn lakehouse_allowed_bases(&self) -> Vec<PathBuf> {
        lakehouse_allowed_bases(&self.data_dir, &self.lakehouse_path)
    }
    pub fn install_lock_path(&self) -> PathBuf {
        Path::new(&self.data_dir).join("install.lock")
    }
    pub fn is_installed(&self) -> bool {
        self.install_lock_path().exists()
    }
}

/// Validates that `raw` is a syntactically valid `http://` or `https://` URL with a host
/// and no ASCII control characters, whitespace, or backslashes.
pub fn validate_http_url_str(raw: &str) -> Result<Url, String> {
    let s = raw.trim();
    if s.is_empty() {
        return Err("URL must not be empty".into());
    }
    if s.chars()
        .any(|c| c.is_control() || c.is_whitespace() || c == '\\')
    {
        return Err("URL contains forbidden characters".into());
    }
    let parsed = Url::parse(s).map_err(|_| "URL must use http:// or https://".to_string())?;
    if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
        return Err("URL must use http:// or https:// with a valid host".into());
    }
    Ok(parsed)
}

/// Extracts normalized `(scheme, host, port)` for an `http(s)` URL.
pub fn parse_http_origin(raw: &str) -> Option<(String, String, u16)> {
    let u = validate_http_url_str(raw).ok()?;
    let host = u.host_str()?.trim_matches(['[', ']']).to_ascii_lowercase();
    if host.is_empty() {
        return None;
    }
    let port = u.port_or_known_default()?;
    Some((u.scheme().to_ascii_lowercase(), host, port))
}

/// Returns true when both strings are valid `http(s)` URLs sharing the same `(scheme, host, port)`.
pub fn same_http_origin(a: &str, b: &str) -> bool {
    matches!((parse_http_origin(a), parse_http_origin(b)), (Some(x), Some(y)) if x == y)
}

/// Resolves a filesystem path by canonicalizing its nearest existing ancestor and re-appending
/// non-existent trailing segments, rejecting dangling symlinks.
pub fn resolve_lexical_canonical(cand: &Path) -> Result<PathBuf, String> {
    let abs = if cand.is_absolute() {
        cand.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|e| format!("resolve cwd: {e}"))?
            .join(cand)
    };
    match fs::canonicalize(&abs) {
        Ok(p) => return Ok(p),
        Err(e) if e.kind() != io::ErrorKind::NotFound => {
            return Err(format!("failed to resolve path: {e}"));
        }
        Err(_) => {}
    }
    let (mut tail, mut cur) = (Vec::new(), abs.as_path());
    loop {
        if let Ok(m) = fs::symlink_metadata(cur) {
            if m.file_type().is_symlink() && !cur.exists() {
                return Err("dangling symlink is forbidden".into());
            }
            let mut base =
                fs::canonicalize(cur).map_err(|e| format!("canonicalize failed: {e}"))?;
            for seg in tail.into_iter().rev() {
                base.push(seg);
            }
            return Ok(base);
        }
        let (Some(name), Some(parent)) = (cur.file_name(), cur.parent()) else {
            return Err("path has no existing ancestor".into());
        };
        tail.push(name.to_os_string());
        cur = parent;
    }
}

/// Ensures `cand` contains no `..` traversal components and resolves inside at least one entry of
/// `allowed_bases`. Fails closed when `allowed_bases` is empty.
pub fn ensure_path_under_bases(
    cand: &Path,
    allowed_bases: &[PathBuf],
    must_exist: bool,
) -> Result<PathBuf, String> {
    if allowed_bases.is_empty() {
        return Err("no allowed base directories configured".into());
    }
    if cand.as_os_str().is_empty() {
        return Err("path must not be empty".into());
    }
    if let Some(s) = cand.to_str()
        && s.bytes().any(|b| b < 0x20 || b == 0x7f)
    {
        return Err("path contains control bytes".into());
    }
    if cand
        .components()
        .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return Err("path traversal ('..') is forbidden".into());
    }
    let resolved = if must_exist {
        fs::canonicalize(cand).map_err(|e| format!("path does not exist or cannot resolve: {e}"))?
    } else {
        resolve_lexical_canonical(cand)?
    };
    let mut allowed = false;
    for base in allowed_bases {
        if base.as_os_str().is_empty() {
            continue;
        }
        if let Ok(canon_base) = resolve_lexical_canonical(base)
            && resolved.starts_with(&canon_base)
        {
            allowed = true;
            break;
        }
    }
    if !allowed {
        return Err("path escapes allowed base directories".into());
    }
    Ok(resolved)
}

/// Returns the default set of allowed base directories for `lakehouse_path`.
pub fn lakehouse_allowed_bases(data_dir: &str, configured_lakehouse: &str) -> Vec<PathBuf> {
    let mut bases = vec![PathBuf::from("/var/lib/lakehouse")];
    if let Some(cfg) = nil_if_empty(configured_lakehouse) {
        let p = PathBuf::from(cfg);
        if p.is_absolute() && p != Path::new("/") && !bases.contains(&p) {
            bases.push(p);
        }
    }
    let dd = nil_if_empty(data_dir).unwrap_or_else(|| "./data".into());
    let dl = PathBuf::from(dd).join("lakehouse");
    if !bases.contains(&dl) {
        bases.push(dl);
    }
    bases
}

/// Validates a `lakehouse_path` override (R4-13). Empty string returns `Ok(String::new())`.
pub fn validate_lakehouse_path(raw: &str, allowed_bases: &[PathBuf]) -> Result<String, String> {
    let s = raw.trim();
    if s.is_empty() {
        return Ok(String::new());
    }
    if s.bytes()
        .any(|b| b < 0x20 || b == 0x7f || matches!(b, b'\'' | b'"' | b';' | b'\\'))
    {
        return Err("lakehouse_path contains forbidden characters".into());
    }
    let p = Path::new(s);
    if !p.is_absolute() {
        return Err("lakehouse_path must be an absolute path".into());
    }
    ensure_path_under_bases(p, allowed_bases, false)?;
    Ok(s.trim_end_matches('/').to_string())
}

pub fn build_postgres_dsn(
    host: &str,
    port: u16,
    user: &str,
    pw: &str,
    db: &str,
    ssl: &str,
) -> String {
    let v6 = host.parse::<IpAddr>().is_ok_and(|ip| ip.is_ipv6()) && !host.starts_with('[');
    let h = if v6 { format!("[{host}]") } else { host.into() };
    let base = format!("postgres://{h}:{}", if port == 0 { 5432 } else { port });
    let fb = || Url::parse("postgres://127.0.0.1:5432").expect("url");
    let mut u = Url::parse(&base).unwrap_or_else(|_| fb());
    u.set_username(user).ok();
    if !pw.is_empty() {
        u.set_password(Some(pw)).ok();
    }
    u.set_path(&format!("/{db}"));
    let mode = if ssl.is_empty() { "disable" } else { ssl };
    u.query_pairs_mut().append_pair("sslmode", mode);
    u.to_string()
}

pub fn load_env_file(path: impl AsRef<Path>) -> Res<StrMap> {
    let mut out = StrMap::new();
    for raw in fs::read_to_string(path)?.lines() {
        let t = raw.trim();
        let line = t.strip_prefix("export ").unwrap_or(t);
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((rk, rv)) = line.split_once('=') else {
            continue;
        };
        let (key, rv) = (rk.trim(), rv.trim());
        if key.is_empty() {
            continue;
        }
        let val = if let Some(inner) = rv.strip_circumfix('"', '"') {
            let (mut s, mut cs) = (String::with_capacity(inner.len()), inner.chars());
            while let Some(c) = cs.next() {
                match (c, c.eq(&'\\').then(|| cs.next()).flatten()) {
                    ('\\', Some(x)) => match ESC.iter().find(|&&(k, _)| k == x) {
                        Some(&(_, v)) => s.push(v),
                        None => {
                            s.push('\\');
                            s.push(x);
                        }
                    },
                    _ => s.push(c),
                }
            }
            s
        } else {
            let unq = rv.strip_circumfix('\'', '\'');
            unq.unwrap_or(rv).into()
        };
        out.insert(key.into(), val);
    }
    Ok(out)
}

/// Atomically writes secret material to `path` with mode `0o600` set at file
/// creation time (eliminating the umask TOCTOU window between write and chmod).
pub fn write_secret_file_atomic(path: &Path, content: &[u8]) -> io::Result<()> {
    static TMP_SEQ: AtomicU64 = AtomicU64::new(1);
    if let Some(d) = path
        .parent()
        .filter(|d| !d.as_os_str().is_empty() && *d != Path::new(".") && !d.exists())
    {
        fs::create_dir_all(d)?;
    }
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = PathBuf::from(format!(
        "{}.tmp.{}.{}",
        path.display(),
        std::process::id(),
        seq
    ));
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = match opts.open(&tmp) {
        Ok(f) => f,
        Err(err)
            if matches!(
                err.kind(),
                io::ErrorKind::PermissionDenied | io::ErrorKind::ReadOnlyFilesystem
            ) && path.is_file() =>
        {
            // M10 fallback: when parent dir is read-only (e.g. systemd ProtectSystem=strict
            // with single-file ReadWritePaths=/opt/oh-my-images/.env), update the pre-existing
            // writable target file directly with restrictive 0o600 permissions + fsync.
            let mut direct = OpenOptions::new().write(true).truncate(true).open(path)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(path, fs::Permissions::from_mode(0o600)).ok();
            }
            direct.write_all(content)?;
            direct.sync_all()?;
            return Ok(());
        }
        Err(err) => return Err(err),
    };
    let write_res = (|| -> io::Result<()> {
        file.write_all(content)?;
        file.sync_all()?;
        Ok(())
    })();
    drop(file);
    if let Err(e) = write_res {
        fs::remove_file(&tmp).ok();
        return Err(e);
    }
    fs::rename(&tmp, path).inspect_err(|_| {
        fs::remove_file(&tmp).ok();
    })
}

pub fn write_env_file(path: impl AsRef<Path>, vals: &StrMap) -> Res {
    let p = path.as_ref();
    let mut keys: Vec<&String> = vals.keys().collect();
    keys.sort();
    let mut buf = String::from("# Oh-My-Images runtime environment configuration\n");
    for k in keys {
        let v = &vals[k];
        buf.push_str(k);
        buf.push('=');
        let q = v.bytes().any(|b| b" \t\r\n#\"'\\$".contains(&b));
        if !q {
            buf.push_str(v);
        } else {
            buf.push('"');
            for c in v.chars() {
                match ESC.iter().find(|&&(_, r)| r == c) {
                    Some(&(e, _)) => {
                        buf.push('\\');
                        buf.push(e);
                    }
                    None => buf.push(c),
                }
            }
            buf.push('"');
        }
        buf.push('\n');
    }
    write_secret_file_atomic(p, buf.as_bytes())?;
    Ok(())
}

// ---- SettingsStore (Immutable Full-Table Snapshot backed by SnapCache) ----

type Listener = Arc<dyn Fn(&str) + Send + Sync>;
type CachedEntry = (Value, bool, Option<bool>, Option<Arc<str>>, Arc<[String]>);
type SettingsSnap = HashMap<String, HashMap<String, CachedEntry>>;

/// Immutable point-in-time settings snapshot cloned in a single await from `SettingsStore`.
#[derive(Clone, Default)]
pub struct SettingsSnapshot {
    snap: Option<Arc<SettingsSnap>>,
}
crate::impl_opaque_debug!(SettingsSnapshot);

impl SettingsSnapshot {
    #[inline]
    fn entry(&self, group: &str, name: &str) -> Option<&CachedEntry> {
        self.snap.as_deref()?.get(group)?.get(name)
    }
    pub fn get(&self, group: &str, name: &str) -> Option<&Value> {
        self.entry(group, name).map(|e| &e.0)
    }
    pub fn get_string<'a>(&'a self, group: &str, name: &str, fallback: &'a str) -> &'a str {
        self.entry(group, name)
            .and_then(|e| e.3.as_deref())
            .unwrap_or(fallback)
    }
    pub fn get_bool(&self, group: &str, name: &str, fallback: bool) -> bool {
        self.entry(group, name)
            .and_then(|e| e.2)
            .unwrap_or(fallback)
    }
    pub fn get_string_slice(&self, group: &str, name: &str) -> &[String] {
        self.entry(group, name).map_or(&[], |e| e.4.as_ref())
    }
    pub fn get_group(&self, group: &str, include_secrets: bool) -> HashMap<String, Value> {
        let Some(m) = self.snap.as_deref().and_then(|s| s.get(group)) else {
            return HashMap::new();
        };
        m.iter()
            .filter(|(_, e)| include_secrets || !e.1)
            .map(|(k, e)| (k.clone(), e.0.clone()))
            .collect()
    }
}

pub struct SettingsStore {
    pool: Option<PgPool>,
    cache: SnapCache<SettingsSnap>,
    listeners: RwLock<Vec<Listener>>,
    nonce: String,
}
crate::impl_opaque_debug!(SettingsStore);

impl SettingsStore {
    pub fn new(pool: Option<PgPool>) -> Self {
        Self::with_ttl(pool, DEFAULT_TTL)
    }
    pub fn with_ttl(pool: Option<PgPool>, ttl: Duration) -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(1);
        let nonce = crypto::random_hex(8)
            .unwrap_or_else(|_| format!("{:016x}", SEQ.fetch_add(1, Ordering::Relaxed)));
        Self {
            pool,
            cache: SnapCache::new(ttl),
            listeners: RwLock::new(Vec::new()),
            nonce,
        }
    }
    fn encode_notify(&self, key: &str) -> String {
        format!("{NOTIFY_RS}{}{NOTIFY_US}{key}", self.nonce)
    }
    fn handle_notify(&self, payload: &str) {
        if let Some(rest) = payload.strip_prefix(NOTIFY_RS)
            && let Some((src, key)) = rest.split_once(NOTIFY_US)
        {
            if src != self.nonce {
                self.invalidate(key);
            }
            return;
        }
        self.invalidate(payload);
    }
    pub fn on_invalidate<F: Fn(&str) + Send + Sync + 'static>(&self, cb: F) {
        write_rw(&self.listeners).push(Arc::new(cb));
    }
    fn fire(&self, key: &str) {
        for cb in read_rw(&self.listeners).clone() {
            cb(key);
        }
    }

    async fn fetch_snap(&self) -> Res<SettingsSnap> {
        const SQL: &str = "SELECT \"group\", name, payload, is_secret FROM settings";
        let pool = self.pool.as_ref().ok_or(ConfigError::SettingNotFound)?;
        let mut groups: SettingsSnap = HashMap::new();
        for r in pool.q_all(SQL, &[]).await? {
            let (grp, name, val, sec): (String, String, Value, bool) =
                (r.get(0), r.get(1), r.get(2), r.get(3));
            let slice: Vec<String> = match &val {
                Value::Array(a) if a.iter().all(Value::is_string) => a
                    .iter()
                    .filter_map(Value::as_str)
                    .filter_map(nil_if_empty)
                    .collect(),
                Value::String(s) => s
                    .split([',', '\n', '\r', ';'])
                    .filter_map(nil_if_empty)
                    .collect(),
                _ => Vec::new(),
            };
            let (b, st, sl) = (
                val.as_bool(),
                val.as_str().map(Arc::<str>::from),
                Arc::from(slice),
            );
            groups
                .entry(grp)
                .or_default()
                .insert(name, (val, sec, b, st, sl));
        }
        Ok(groups)
    }

    async fn read_snap<R>(&self, f: impl FnOnce(&SettingsSnap) -> R) -> Res<R> {
        self.cache
            .with_or_load(false, || self.fetch_snap(), |s| f(s))
            .await
    }
    async fn entry_or<R>(
        &self,
        g: &str,
        n: &str,
        fb: R,
        f: impl FnOnce(&CachedEntry) -> Option<R>,
    ) -> R {
        let hit = self
            .read_snap(|s| s.get(g).and_then(|m| m.get(n)).and_then(f))
            .await;
        hit.ok().flatten().unwrap_or(fb)
    }
    /// Loads (or reuses from the TTL cache) an immutable snapshot in a single await
    /// so callers can perform many settings lookups synchronously without repeated locks.
    pub async fn snapshot(&self) -> SettingsSnapshot {
        let snap = self
            .cache
            .get_or_load(false, || self.fetch_snap())
            .await
            .ok();
        SettingsSnapshot { snap }
    }
    pub async fn get(&self, g: &str, n: &str) -> Res<Value> {
        let hit = self
            .read_snap(|s| s.get(g).and_then(|m| m.get(n)).map(|e| e.0.clone()))
            .await?;
        hit.ok_or(ConfigError::SettingNotFound)
    }
    pub async fn get_string(&self, g: &str, n: &str, fb: &str) -> String {
        self.entry_or(g, n, fb.into(), |e| e.3.as_deref().map(String::from))
            .await
    }
    pub async fn get_bool(&self, g: &str, n: &str, fb: bool) -> bool {
        self.entry_or(g, n, fb, |e| e.2).await
    }
    pub async fn get_string_slice(&self, g: &str, n: &str) -> Vec<String> {
        self.entry_or(g, n, Vec::new(), |e| Some(e.4.to_vec()))
            .await
    }
    pub async fn get_group(&self, grp: &str, inc_sec: bool) -> Res<HashMap<String, Value>> {
        if self.pool.is_none() {
            return Ok(HashMap::new());
        }
        self.read_snap(|s| {
            let Some(m) = s.get(grp) else {
                return HashMap::new();
            };
            let it = m.iter().filter(|(_, e)| inc_sec || !e.1);
            it.map(|(k, e)| (k.clone(), e.0.clone())).collect()
        })
        .await
    }

    pub async fn set<T: Serialize + Sync>(&self, g: &str, n: &str, v: &T, sec: bool) -> Res {
        const SQL: &str = "WITH u AS (\
            INSERT INTO settings (\"group\", name, payload, is_secret, updated_at) VALUES ($1,$2,$3,$4,now()) \
            ON CONFLICT (\"group\", name) DO UPDATE SET payload=EXCLUDED.payload, is_secret=EXCLUDED.is_secret, updated_at=now() RETURNING 1\
        ) SELECT pg_notify($5, $6) FROM u";
        let pool = self
            .pool
            .as_ref()
            .ok_or_else(|| ConfigError::Other("pool not configured".into()))?;
        let key = format!("{g}:{n}");
        let wire = self.encode_notify(&key);
        let payload = PgJson(serde_json::value::to_raw_value(v)?);
        pool.q_exec(SQL, &[&g, &n, &payload, &sec, &NOTIFY_CH, &wire])
            .await?;
        self.cache.invalidate();
        self.fire(&key);
        Ok(())
    }

    /// Batch-upserts `(group, name, payload, is_secret)` entries in one statement (deduplicating
    /// duplicate `(group, name)` keys keeping the last entry, sorted for deadlock-free lock order)
    /// and emits a single `pg_notify`, cache invalidation, and local listener callback.
    pub async fn set_many(&self, entries: &[(&str, &str, Value, bool)], notify_key: &str) -> Res {
        if entries.is_empty() {
            return Ok(());
        }
        let pool = self
            .pool
            .as_ref()
            .ok_or_else(|| ConfigError::Other("pool not configured".into()))?;
        let dedup = dedup_settings_entries(entries);
        let mut groups = Vec::with_capacity(dedup.len());
        let mut names = Vec::with_capacity(dedup.len());
        let mut payloads = Vec::with_capacity(dedup.len());
        let mut secrets = Vec::with_capacity(dedup.len());
        for (g, n, v, sec) in dedup {
            groups.push(g);
            names.push(n);
            payloads.push(v);
            secrets.push(sec);
        }
        const SQL: &str = "WITH u AS (\
            INSERT INTO settings (\"group\", name, payload, is_secret, updated_at) \
            SELECT g, n, p, s, now() FROM unnest($1::text[], $2::text[], $3::jsonb[], $4::bool[]) AS t(g, n, p, s) \
            ON CONFLICT (\"group\", name) DO UPDATE SET payload=EXCLUDED.payload, is_secret=EXCLUDED.is_secret, updated_at=now() RETURNING 1\
        ) SELECT pg_notify($5, $6) FROM (SELECT COUNT(*) FROM u) _";
        let wire = self.encode_notify(notify_key);
        pool.q_exec(
            SQL,
            &[&groups, &names, &payloads, &secrets, &NOTIFY_CH, &wire],
        )
        .await?;
        self.cache.invalidate();
        self.fire(notify_key);
        Ok(())
    }

    pub async fn notify(&self, key: &str) {
        if let Some(ref pool) = self.pool {
            let wire = self.encode_notify(key);
            if let Err(e) = pool
                .q_exec("SELECT pg_notify($1, $2)", &[&NOTIFY_CH, &wire])
                .await
            {
                tracing::warn!(key, err = %e, "pg_notify settings invalidation failed");
            }
        }
        self.fire(key);
    }

    pub fn invalidate(&self, key: &str) {
        const SKIP: &[&str] = &[
            "photo:",
            "group:",
            "storage:",
            "driver:",
            "theme:",
            "auth:user:",
            "auth:jti:",
        ];
        let t = key.trim();
        if !SKIP.iter().any(|p| t.starts_with(p)) {
            self.cache.invalidate();
        }
        self.fire(t);
    }

    pub async fn start_invalidation_listener(
        self: &Arc<Self>,
        hub: &Arc<ListenHub>,
        cancel: CancellationToken,
    ) -> Res {
        if self.pool.is_none() {
            return Err(ConfigError::Other("pool not configured".into()));
        }
        let store = Arc::clone(self);
        hub.subscribe(NOTIFY_CH, cancel.clone(), move |p| store.handle_notify(p));
        cancel.cancelled().await;
        Ok(())
    }

    pub fn close(&self) {
        self.cache.close();
    }
}

fn dedup_settings_entries<'a>(
    entries: &'a [(&'a str, &'a str, Value, bool)],
) -> Vec<(&'a str, &'a str, &'a Value, bool)> {
    let mut seen: HashMap<(&str, &str), usize> = HashMap::with_capacity(entries.len());
    let mut dedup: Vec<(&str, &str, &Value, bool)> = Vec::with_capacity(entries.len());
    for (g, n, v, sec) in entries {
        if let Some(&idx) = seen.get(&(*g, *n)) {
            dedup[idx] = (*g, *n, v, *sec);
        } else {
            seen.insert((*g, *n), dedup.len());
            dedup.push((*g, *n, v, *sec));
        }
    }
    dedup.sort_unstable_by(|a, b| (a.0, a.1).cmp(&(b.0, b.1)));
    dedup
}

#[cfg(test)]
mod tests {
    use super::{EnvConfig, StrMap, dedup_settings_entries, write_secret_file_atomic};
    use serde_json::json;

    #[test]
    fn dedup_settings_keeps_last_and_sorts_deterministically() {
        let entries = [
            ("site", "url", json!("https://old"), false),
            ("auth", "secret", json!("s1"), true),
            ("site", "url", json!("https://new"), false),
            ("auth", "secret", json!("s2"), false),
            ("general", "title", json!("OMI"), false),
        ];
        let out = dedup_settings_entries(&entries);
        assert_eq!(out.len(), 3);
        assert_eq!(out[0], ("auth", "secret", &json!("s2"), false));
        assert_eq!(out[1], ("general", "title", &json!("OMI"), false));
        assert_eq!(out[2], ("site", "url", &json!("https://new"), false));
    }

    #[test]
    fn l01_rejects_explicit_invalid_env_values_and_warns_deprecated_media_flags() {
        let empty = StrMap::new();
        let def_cfg = EnvConfig::load_from_maps(".env", &empty, &empty);
        assert!(def_cfg.validate().is_ok());

        for (k, bad_val) in [
            ("PG_PORT", "not_a_port"),
            ("PG_PORT", "70000"),
            ("OMI_MAX_PIXELS", "0"),
            ("OMI_MAX_PIXELS", "abc"),
            ("OMI_MEDIA_CONCURRENCY", "-1"),
            ("OMI_ALLOW_THEME_IMPORT", "maybe"),
            ("OMI_TRUSTED_PROXIES", "not-an-ip/99"),
            ("OMI_ADDR", "invalid-no-port"),
        ] {
            let env = StrMap::from([(k.into(), bad_val.into())]);
            let cfg = EnvConfig::load_from_maps(".env", &env, &empty);
            assert!(
                cfg.validate().is_err(),
                "expected validation failure for {k}={bad_val:?}"
            );
        }

        let mut cfg = EnvConfig::load_from_maps(".env", &empty, &empty);
        let warned =
            cfg.accept_deprecated_media_flags(Some("/old/bin"), Some("/old/m.sock"), None, None);
        assert_eq!(warned, vec!["--media-bin", "--media-socket"]);
        assert!(cfg.validate().is_ok());

        cfg.accept_deprecated_media_flags(Some("   "), None, None, None);
        assert!(cfg.validate().is_err());
    }

    #[test]
    fn m10_write_secret_file_atomic_supports_readonly_parent_with_existing_target() {
        let base = std::env::temp_dir().join(format!(
            "omi_m10_test_{}_{}",
            std::process::id(),
            crate::crypto::random_hex(4).unwrap_or_default()
        ));
        std::fs::create_dir_all(&base).expect("mkdir");
        let target = base.join(".env");
        write_secret_file_atomic(&target, b"INITIAL=1\n").expect("initial atomic write");
        assert_eq!(std::fs::read(&target).expect("read"), b"INITIAL=1\n");

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&base, std::fs::Permissions::from_mode(0o555))
                .expect("chmod readonly parent");
            let res = write_secret_file_atomic(&target, b"UPDATED=2\n");
            std::fs::set_permissions(&base, std::fs::Permissions::from_mode(0o755)).ok();
            res.expect("fallback in-place write when parent dir is read-only");
            assert_eq!(std::fs::read(&target).expect("read2"), b"UPDATED=2\n");
        }
        std::fs::remove_dir_all(&base).ok();
    }

    #[test]
    fn process_env_only_controls_ignore_dotenv_file_overrides() {
        let dotenv = StrMap::from([
            ("OMI_INSTALL_TOKEN".into(), "from-file".into()),
            ("OMI_REQUIRE_INSTALL_TOKEN".into(), "true".into()),
            ("OMI_COOKIE_SECURE".into(), "false".into()),
            ("OMI_MEDIA_REQUIRED".into(), "false".into()),
            ("OMI_STORAGE_ALLOW_LOOPBACK_DNS".into(), "true".into()),
            ("OMI_SHUTDOWN_DRAIN_DELAY_MS".into(), "0".into()),
        ]);
        let empty = StrMap::new();
        let cfg = EnvConfig::load_from_maps(".env", &empty, &dotenv);
        assert_eq!(cfg.install_token, None);
        assert!(!cfg.require_install_token);
        assert_eq!(cfg.cookie_secure, None);
        assert!(cfg.media_required);
        assert!(!cfg.storage_allow_loopback_dns);
        assert_eq!(cfg.shutdown_drain_delay_ms, None);
        assert_eq!(cfg.effective_shutdown_drain_delay_ms(), 3_000);

        let proc_env = StrMap::from([
            ("OMI_INSTALL_TOKEN".into(), "secret-token".into()),
            ("OMI_REQUIRE_INSTALL_TOKEN".into(), "yes".into()),
            ("OMI_COOKIE_SECURE".into(), "on".into()),
            ("OMI_MEDIA_REQUIRED".into(), "0".into()),
            ("OMI_STORAGE_ALLOW_LOOPBACK_DNS".into(), "t".into()),
            ("OMI_SHUTDOWN_DRAIN_DELAY_MS".into(), "250".into()),
        ]);
        let cfg2 = EnvConfig::load_from_maps(".env", &proc_env, &empty);
        assert!(cfg2.validate().is_ok());
        assert_eq!(cfg2.install_token.as_deref(), Some("secret-token"));
        assert!(cfg2.require_install_token);
        assert_eq!(cfg2.cookie_secure, Some(true));
        assert!(!cfg2.media_required);
        assert!(cfg2.storage_allow_loopback_dns);
        assert_eq!(cfg2.effective_shutdown_drain_delay_ms(), 250);
        assert!(!format!("{cfg2:?}").contains("secret-token"));

        for (k, bad_val) in [
            ("OMI_REQUIRE_INSTALL_TOKEN", "ture"),
            ("OMI_COOKIE_SECURE", "sometimes"),
            ("OMI_MEDIA_REQUIRED", "nah"),
            ("OMI_STORAGE_ALLOW_LOOPBACK_DNS", "2"),
            ("OMI_SHUTDOWN_DRAIN_DELAY_MS", "-5"),
        ] {
            let bad_env = StrMap::from([(k.into(), bad_val.into())]);
            let bad_cfg = EnvConfig::load_from_maps(".env", &bad_env, &empty);
            assert!(
                bad_cfg.validate().is_err(),
                "expected validation failure for {k}={bad_val:?}"
            );
        }
    }

    #[test]
    fn settings_notify_echo_skip_and_foreign_decode() {
        use std::sync::{Arc, Mutex};
        let a = super::SettingsStore::new(None);
        let b = super::SettingsStore::new(None);
        let seen = Arc::new(Mutex::new(Vec::<String>::new()));
        let sc = Arc::clone(&seen);
        a.on_invalidate(move |k| sc.lock().expect("lock").push(k.to_owned()));
        a.handle_notify(&a.encode_notify("site:title"));
        a.handle_notify(&b.encode_notify("site:title"));
        a.handle_notify("*");
        assert_eq!(*seen.lock().expect("lock"), vec!["site:title", "*"]);
    }

    #[test]
    fn dst_settings_store_notify_echo_and_foreign_invalidation_schedule() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};
        let mut s = 0x5eed_cafe_1234_5678u64;
        let mut next = || {
            s = s.wrapping_add(0x9e37_79b9_7f4a_7c15);
            let mut z = s;
            z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
            z ^ (z >> 31)
        };
        let node_a = super::SettingsStore::new(None);
        let node_b = super::SettingsStore::new(None);
        let seen_a = Arc::new(AtomicUsize::new(0));
        let seen_b = Arc::new(AtomicUsize::new(0));
        let sa = Arc::clone(&seen_a);
        node_a.on_invalidate(move |_| {
            sa.fetch_add(1, Ordering::SeqCst);
        });
        let sb = Arc::clone(&seen_b);
        node_b.on_invalidate(move |_| {
            sb.fetch_add(1, Ordering::SeqCst);
        });
        let keys = ["site:title", "auth:captcha_enabled", "group:1", "storage:2"];
        let (mut expected_a, mut expected_b) = (0usize, 0usize);
        for _ in 0..200 {
            let key = keys[(next() as usize) % keys.len()];
            match next() % 3 {
                0 => {
                    let payload = node_a.encode_notify(key);
                    node_a.handle_notify(&payload);
                    node_b.handle_notify(&payload);
                    expected_b += 1;
                }
                1 => {
                    let payload = node_b.encode_notify(key);
                    node_a.handle_notify(&payload);
                    node_b.handle_notify(&payload);
                    expected_a += 1;
                }
                _ => {
                    node_a.handle_notify(key);
                    node_b.handle_notify(key);
                    expected_a += 1;
                    expected_b += 1;
                }
            }
        }
        assert_eq!(seen_a.load(Ordering::SeqCst), expected_a);
        assert_eq!(seen_b.load(Ordering::SeqCst), expected_b);
    }
}
