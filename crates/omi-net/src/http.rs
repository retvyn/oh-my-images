use std::sync::{Arc, LazyLock, Once};
use std::time::Duration;

use moka::sync::Cache;
use reqwest::redirect::Policy;
use reqwest::{Client, IntoUrl, Method, RequestBuilder};
use url::Url;

use crate::error::{NetError, Result};
use crate::ssrf::{
    LookupFn, SsrfDnsResolver, extract_host_port, validate_storage_endpoint_url,
    validate_storage_redirect_url, validate_target_url,
};

pub const DEFAULT_MAX_BODY_BYTES: usize = 2 << 20;
pub const MAX_REDIRECTS: usize = 5;
pub const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const TCP_KEEPALIVE: Duration = Duration::from_secs(30);

#[derive(Clone)]
pub struct SafeClientConfig {
    pub timeout: Duration,
    pub connect_timeout: Duration,
    pub block_private: bool,
    pub allow_hosts: Vec<String>,
    pub max_redirects: usize,
    pub lookup_fn: Option<LookupFn>,
}

impl SafeClientConfig {
    fn new(timeout: Duration, block_private: bool) -> Self {
        Self {
            timeout,
            connect_timeout: DEFAULT_CONNECT_TIMEOUT,
            block_private,
            allow_hosts: Vec::new(),
            max_redirects: MAX_REDIRECTS,
            lookup_fn: None,
        }
    }

    pub fn strict(timeout: Duration) -> Self {
        Self::new(timeout, true)
    }

    pub fn metadata_guard(timeout: Duration) -> Self {
        Self::new(timeout, false)
    }

    pub fn allow_url_host(mut self, raw_url: &str) -> Self {
        self.allow_hosts.extend(extract_host_port(raw_url));
        self
    }

    pub fn with_lookup_fn(mut self, lookup_fn: LookupFn) -> Self {
        self.lookup_fn = Some(lookup_fn);
        self
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum ClientPoolKey {
    Driver {
        timeout: Duration,
        connect_timeout: Duration,
        block_private: bool,
        max_redirects: usize,
        allow_hosts: Arc<Vec<String>>,
    },
    Storage {
        timeout: Duration,
        connect_timeout: Duration,
        max_redirects: usize,
        allow_loopback_dns: bool,
        scheme: String,
        host: String,
        port: Option<u16>,
    },
}

static EMPTY_HOSTS: LazyLock<Arc<Vec<String>>> = LazyLock::new(|| Arc::new(Vec::new()));

static CLIENT_POOL: LazyLock<Cache<ClientPoolKey, Client>> = LazyLock::new(|| {
    Cache::builder()
        .max_capacity(128)
        .time_to_idle(Duration::from_secs(3600))
        .build()
});

fn normalize_allow_hosts(hosts: &[String]) -> Arc<Vec<String>> {
    if hosts.is_empty() {
        return Arc::clone(&EMPTY_HOSTS);
    }
    let mut norm: Vec<String> = hosts
        .iter()
        .map(|h| h.trim().to_ascii_lowercase())
        .filter(|h| !h.is_empty())
        .collect();
    if norm.is_empty() {
        return Arc::clone(&EMPTY_HOSTS);
    }
    norm.sort_unstable();
    norm.dedup();
    Arc::new(norm)
}

fn ensure_tls_provider() {
    static INIT: Once = Once::new();
    INIT.call_once(|| {
        #[expect(
            deprecated,
            reason = "rustls 0.23.48 deprecated ring for lack of PQ; tracked for rustls 0.24"
        )]
        rustls::crypto::ring::default_provider()
            .install_default()
            .ok();
    });
}

fn finish_builder(
    timeout: Duration,
    connect_timeout: Duration,
    resolver: SsrfDnsResolver,
    policy: Policy,
    map_err: fn(String) -> NetError,
) -> Result<Client> {
    ensure_tls_provider();
    Client::builder()
        .timeout(timeout)
        .connect_timeout(connect_timeout)
        .tcp_keepalive(TCP_KEEPALIVE)
        .no_proxy()
        .dns_resolver(Arc::new(resolver))
        .redirect(policy)
        .build()
        .map_err(|e| map_err(format!("build HTTP client: {e}")))
}

fn build_safe_client_inner(
    cfg: &SafeClientConfig,
    allow: Arc<Vec<String>>,
    timeout: Duration,
) -> Result<Client> {
    let make = |allow: Arc<Vec<String>>| {
        let (bp, mr) = (cfg.block_private, cfg.max_redirects);
        let resolver = SsrfDnsResolver::for_driver(bp, Arc::clone(&allow), cfg.lookup_fn.clone());
        let policy = Policy::custom(move |attempt| {
            if attempt.previous().len() >= mr {
                return attempt.error(NetError::SsrfBlocked("too many redirects".into()));
            }
            match validate_target_url(attempt.url(), bp, &allow) {
                Ok(()) => attempt.follow(),
                Err(e) => attempt.error(e),
            }
        });
        finish_builder(
            timeout,
            cfg.connect_timeout,
            resolver,
            policy,
            NetError::InvalidConfig,
        )
    };
    if cfg.lookup_fn.is_some() {
        return make(allow);
    }
    let key = ClientPoolKey::Driver {
        timeout,
        connect_timeout: cfg.connect_timeout,
        block_private: cfg.block_private,
        max_redirects: cfg.max_redirects,
        allow_hosts: Arc::clone(&allow),
    };
    CLIENT_POOL
        .try_get_with(key, || make(allow))
        .map_err(|e| (*e).clone())
}

pub fn build_storage_client(
    timeout: Duration,
    connect_timeout: Duration,
    endpoint: &Url,
    allow_loopback_dns: bool,
    lookup_fn: Option<LookupFn>,
) -> Result<Client> {
    validate_storage_endpoint_url(endpoint)?;
    let make = |lookup_fn: Option<LookupFn>| {
        let origin_fallback = endpoint.clone();
        let policy = Policy::custom(move |attempt| {
            if attempt.previous().len() >= MAX_REDIRECTS {
                return attempt.error(NetError::SsrfBlocked("too many redirects".into()));
            }
            let origin = attempt.previous().first().unwrap_or(&origin_fallback);
            match validate_storage_redirect_url(origin, attempt.url()) {
                Ok(()) => attempt.follow(),
                Err(e) => attempt.error(e),
            }
        });
        let resolver = SsrfDnsResolver::for_storage(allow_loopback_dns, lookup_fn);
        finish_builder(timeout, connect_timeout, resolver, policy, NetError::Http)
    };
    if lookup_fn.is_some() {
        return make(lookup_fn);
    }
    let key = ClientPoolKey::Storage {
        timeout,
        connect_timeout,
        max_redirects: MAX_REDIRECTS,
        allow_loopback_dns,
        scheme: endpoint.scheme().to_owned(),
        host: endpoint.host_str().unwrap_or("").to_ascii_lowercase(),
        port: endpoint.port_or_known_default(),
    };
    CLIENT_POOL
        .try_get_with(key, || make(None))
        .map_err(|e| (*e).clone())
}

#[derive(Clone)]
pub struct SafeHttpClient {
    inner: Client,
    timeout: Duration,
    block_private: bool,
    allow_hosts: Arc<Vec<String>>,
}

impl SafeHttpClient {
    pub fn new(cfg: SafeClientConfig) -> Result<Self> {
        let allow_hosts = normalize_allow_hosts(&cfg.allow_hosts);
        let inner = build_safe_client_inner(&cfg, Arc::clone(&allow_hosts), cfg.timeout)?;
        Ok(Self {
            inner,
            timeout: cfg.timeout,
            block_private: cfg.block_private,
            allow_hosts,
        })
    }

    pub fn strict(timeout: Duration) -> Result<Self> {
        Self::new(SafeClientConfig::strict(timeout))
    }

    pub fn for_endpoint(timeout: Duration, ep: &str) -> Result<Self> {
        Self::for_endpoints(timeout, &[ep])
    }

    pub fn for_endpoints(timeout: Duration, eps: &[&str]) -> Result<Self> {
        Self::new(eps.iter().fold(SafeClientConfig::strict(timeout), |c, e| {
            c.allow_url_host(e)
        }))
    }

    pub fn inner(&self) -> &Client {
        &self.inner
    }

    pub fn timeout(&self) -> Duration {
        self.timeout
    }

    pub fn request(&self, method: Method, url: impl IntoUrl) -> RequestBuilder {
        self.inner.request(method, url).timeout(self.timeout)
    }

    pub fn validate_url(&self, raw: &str) -> Result<Url> {
        let parsed = Url::parse(raw.trim())
            .map_err(|e| NetError::SsrfBlocked(format!("invalid URL: {e}")))?;
        validate_target_url(&parsed, self.block_private, &self.allow_hosts)?;
        Ok(parsed)
    }
}

pub fn extract_ssrf_error(err: &reqwest::Error) -> Option<String> {
    let mut cur: Option<&(dyn std::error::Error + 'static)> = Some(err);
    while let Some(src) = cur {
        if let Some(NetError::SsrfBlocked(m)) = src.downcast_ref::<NetError>() {
            return Some(m.clone());
        }
        let msg = src.to_string();
        if msg.contains("ssrf guard:") {
            return Some(msg);
        }
        cur = src.source();
    }
    None
}

/// Rejects an HTTP response before reading its body when `Content-Length` exceeds `max_bytes`.
pub fn check_content_length_cap(resp: &reqwest::Response, max_bytes: usize) -> Result<()> {
    let cl = resp.content_length().or_else(|| {
        resp.headers()
            .get(reqwest::header::CONTENT_LENGTH)
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.trim().parse::<u64>().ok())
    });
    if cl.is_some_and(|n| n > max_bytes as u64) {
        return Err(NetError::BodyTooLarge { limit: max_bytes });
    }
    Ok(())
}

/// Reads an HTTP response body strictly bounded to `max_bytes`, failing fast on `Content-Length`
/// before consuming any chunk and returning `NetError::BodyTooLarge` if the stream overflows.
pub async fn read_bounded_bytes(mut resp: reqwest::Response, max_bytes: usize) -> Result<Vec<u8>> {
    check_content_length_cap(&resp, max_bytes)?;
    let hint = resp
        .content_length()
        .and_then(|n| usize::try_from(n).ok())
        .map_or(0, |n| n.min(max_bytes).min(64 * 1024));
    let mut buf = Vec::with_capacity(hint);
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| NetError::Http(format!("read response: {e}")))?
    {
        if buf.len().saturating_add(chunk.len()) > max_bytes {
            return Err(NetError::BodyTooLarge { limit: max_bytes });
        }
        buf.extend_from_slice(&chunk);
    }
    Ok(buf)
}

/// Reads at most `max_bytes` from an HTTP response chunk-by-chunk, aborting stream
/// consumption immediately once `max_bytes` bytes have been collected.
pub async fn read_capped_bytes(
    mut resp: reqwest::Response,
    max_bytes: usize,
) -> std::result::Result<Vec<u8>, reqwest::Error> {
    if max_bytes == 0 {
        return Ok(Vec::new());
    }
    let hint = resp
        .content_length()
        .and_then(|n| usize::try_from(n).ok())
        .map_or(0, |n| n.min(max_bytes).min(64 * 1024));
    let mut buf = Vec::with_capacity(hint);
    while let Some(chunk) = resp.chunk().await? {
        let take = max_bytes.saturating_sub(buf.len()).min(chunk.len());
        buf.extend_from_slice(&chunk[..take]);
        if buf.len() >= max_bytes {
            break;
        }
    }
    Ok(buf)
}
