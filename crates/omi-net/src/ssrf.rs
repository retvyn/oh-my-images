use std::future::Future;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::pin::Pin;
use std::sync::{Arc, LazyLock};

use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use url::{Host, Url};

use crate::error::{NetError, Result};

pub type LookupFn = Arc<
    dyn Fn(String) -> Pin<Box<dyn Future<Output = std::io::Result<Vec<IpAddr>>> + Send>>
        + Send
        + Sync,
>;

const META_EXACT: &[&str] = &[
    "metadata.google.internal",
    "metadata.goog",
    "metadata.azure.internal",
    "instance-data",
    "instance-data.ec2.internal",
    "metadata.tencentyun.com",
    "metadata.packet.net",
];
const META_SFX: &[&str] = &[
    ".metadata.google.internal",
    ".metadata.goog",
    ".instance-data",
];

#[inline]
pub(crate) fn ends_with_ci(haystack: &[u8], suffix: &[u8]) -> bool {
    haystack.len() >= suffix.len()
        && haystack[haystack.len() - suffix.len()..].eq_ignore_ascii_case(suffix)
}

#[inline]
pub fn is_metadata_hostname(host: &str) -> bool {
    let n = host.trim().trim_end_matches('.');
    let b = n.as_bytes();
    META_EXACT.iter().any(|h| n.eq_ignore_ascii_case(h))
        || META_SFX.iter().any(|s| ends_with_ci(b, s.as_bytes()))
}

#[inline]
pub fn is_localhost_name(host: &str) -> bool {
    let n = host.trim_matches(['[', ']']).trim().trim_end_matches('.');
    n.eq_ignore_ascii_case("localhost") || ends_with_ci(n.as_bytes(), b".localhost")
}

#[inline]
pub fn allow_storage_loopback_dns_from_env() -> bool {
    static CACHED: LazyLock<bool> = LazyLock::new(|| {
        std::env::var("OMI_STORAGE_ALLOW_LOOPBACK_DNS")
            .is_ok_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes"))
    });
    *CACHED
}

#[inline]
fn embedded_v4(ip: Ipv6Addr) -> Option<Ipv4Addr> {
    let v4 = |h: u16, l: u16| Ipv4Addr::new((h >> 8) as u8, h as u8, (l >> 8) as u8, l as u8);
    ip.to_ipv4_mapped().or_else(|| match ip.segments() {
        [0x0064, 0xff9b, 0, 0, 0, 0, h, l] | [0x0064, 0xff9b, 1, _, _, _, h, l] => Some(v4(h, l)),
        [0x2002, h, l, ..] => Some(v4(h, l)),
        [0x2001, 0, _, _, _, _, h, l] => Some(v4(!h, !l)),
        [0, 0, 0, 0, 0, 0, h, l] if !ip.is_unspecified() && !ip.is_loopback() => Some(v4(h, l)),
        _ => None,
    })
}

#[inline]
fn v4_blocked(ip: Ipv4Addr, block_private: bool) -> bool {
    let o = ip.octets();
    let special = (o[0] == 100 && (o[1] & 0xc0) == 64)
        || (o[0] == 198 && (o[1] & 0xfe) == 18)
        || (o[0] & 0xf0) == 0xf0;
    let priv_hit = block_private && (ip.is_loopback() || ip.is_private());
    priv_hit || o[0] == 0 || ip.is_link_local() || ip.is_multicast() || ip.is_broadcast() || special
}

#[inline]
pub fn is_ip_blocked(ip: IpAddr, block_private: bool) -> bool {
    match ip {
        IpAddr::V4(v4) => v4_blocked(v4, block_private),
        IpAddr::V6(v6) => {
            let s = v6.segments();
            let tunnel = s[0] == 0x2002
                || (s[0] == 0x2001 && s[1] == 0)
                || (s[0] == 0x0064 && s[1] == 0xff9b && s[2] == 1);
            let priv6 = block_private
                && (v6.is_loopback() || v6.is_unique_local() || (s[0] & 0xffc0) == 0xfec0);
            let meta6 = v6.is_unspecified()
                || s == [0xfd00, 0x0ec2, 0, 0, 0, 0, 0, 0x0254]
                || tunnel
                || priv6;
            meta6
                || embedded_v4(v6).map_or_else(
                    || v6.is_multicast() || v6.is_unicast_link_local(),
                    |v4| v4_blocked(v4, block_private),
                )
        }
    }
}

#[inline]
pub fn is_metadata_or_link_local_ip(ip: IpAddr) -> bool {
    is_ip_blocked(ip, false)
}

#[inline]
pub fn is_private_or_special_ip(ip: IpAddr) -> bool {
    is_ip_blocked(ip, true)
}

#[inline]
pub fn is_loopback_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_loopback(),
        IpAddr::V6(v6) => v6.is_loopback() || embedded_v4(v6).is_some_and(|v4| v4.is_loopback()),
    }
}

pub fn extract_host_port(raw_url: &str) -> Option<String> {
    let p = Url::parse(raw_url.trim()).ok()?;
    let h = p.host_str()?.to_ascii_lowercase();
    Some(p.port().map_or(h.clone(), |port| format!("{h}:{port}")))
}

#[inline]
pub fn split_host_port(raw: &str) -> (&str, Option<u16>) {
    let t = raw.trim();
    if let Some((h, r)) = t.strip_prefix('[').and_then(|r| r.split_once(']')) {
        return (h, r.strip_prefix(':').and_then(|p| p.parse().ok()));
    }
    if let Some((h, p)) = t.rsplit_once(':')
        && !h.contains(':')
        && let Ok(port) = p.parse()
    {
        return (h, Some(port));
    }
    (t.trim_matches(['[', ']']), None)
}

#[inline]
pub fn url_matches_allowlist(url: &Url, allow: &[String]) -> bool {
    let Some(h) = url.host_str().map(|h| h.trim_matches(['[', ']'])) else {
        return false;
    };
    let tp = url.port_or_known_default();
    allow.iter().any(|a| {
        let (ah, ap) = split_host_port(a);
        let p_ok = matches!((tp, ap), (Some(t), Some(a)) if t == a)
            || matches!((tp, ap), (Some(80 | 443) | None, None));
        ah.eq_ignore_ascii_case(h) && p_ok
    })
}

#[inline]
pub fn host_matches_allowlist(host: &str, allow: &[String]) -> bool {
    let n = host.trim_matches(['[', ']']);
    allow
        .iter()
        .any(|a| split_host_port(a).0.eq_ignore_ascii_case(n))
}

#[inline]
pub fn validate_target_url(url: &Url, block_private: bool, allow: &[String]) -> Result<()> {
    if !matches!(url.scheme(), "http" | "https") {
        return Err(NetError::SsrfBlocked(format!(
            "scheme {:?} blocked",
            url.scheme()
        )));
    }
    // CE-H1: cloud metadata / link-local targets are ALWAYS blocked, even when allowlisted.
    let ok = url_matches_allowlist(url, allow);
    let ip = match url.host() {
        Some(Host::Ipv4(v)) => Some(IpAddr::V4(v)),
        Some(Host::Ipv6(v)) => Some(IpAddr::V6(v)),
        Some(Host::Domain(d)) => {
            if is_metadata_hostname(d) {
                return Err(NetError::SsrfBlocked(format!("metadata {d:?} blocked")));
            }
            if !ok && host_matches_allowlist(d, allow) {
                return Err(NetError::SsrfBlocked(format!(
                    "port not allowlisted for {d:?}"
                )));
            }
            None
        }
        None => return Err(NetError::SsrfBlocked("missing host".into())),
    };
    if let Some(ip) = ip {
        let safe = !is_metadata_or_link_local_ip(ip) && (ok || !is_ip_blocked(ip, block_private));
        if !safe {
            return Err(NetError::SsrfBlocked(format!("IP {ip} blocked")));
        }
    }
    Ok(())
}

/// Validates a non-HTTP storage host (e.g. SFTP/FTP) statically against metadata hostnames,
/// metadata/link-local literal IPs, and control/whitespace characters.
#[inline]
pub fn validate_storage_host_literal(host: &str) -> Result<()> {
    let h = host.trim();
    if h.is_empty() {
        return Err(NetError::InvalidConfig("storage host is required".into()));
    }
    if h.bytes()
        .any(|b| b <= 0x20 || b == 0x7f || matches!(b, b'\\' | b'/' | b'?' | b'#' | b'@'))
    {
        return Err(NetError::InvalidConfig(
            "storage host contains forbidden characters".into(),
        ));
    }
    let bare = h.trim_matches(['[', ']']);
    if is_metadata_hostname(bare) {
        return Err(NetError::SsrfBlocked(format!("metadata {bare:?} blocked")));
    }
    if let Ok(ip) = bare.parse::<IpAddr>()
        && is_metadata_or_link_local_ip(ip)
    {
        return Err(NetError::SsrfBlocked(format!("endpoint IP {ip} blocked")));
    }
    Ok(())
}

/// Resolves and validates a non-HTTP storage host (e.g. SFTP/FTP) against metadata/link-local
/// IPs and loopback DNS rebinding, returning pinned `SocketAddr`s ready for dialing.
pub async fn resolve_and_validate_storage_host(
    host: &str,
    port: u16,
    allow_loopback_dns: bool,
) -> Result<Vec<SocketAddr>> {
    validate_storage_host_literal(host)?;
    let bare = host.trim().trim_matches(['[', ']']);
    if let Ok(ip) = bare.parse::<IpAddr>() {
        return Ok(vec![SocketAddr::new(ip, port)]);
    }
    let addrs: Vec<SocketAddr> = tokio::net::lookup_host((bare, port))
        .await
        .map_err(|e| NetError::Http(format!("resolve {bare:?}: {e}")))?
        .collect();
    if addrs.is_empty() {
        return Err(NetError::SsrfBlocked(format!("no IPs for {bare:?}")));
    }
    let allow_lo =
        is_localhost_name(bare) || allow_loopback_dns || allow_storage_loopback_dns_from_env();
    for sa in &addrs {
        let ip = sa.ip();
        if is_metadata_or_link_local_ip(ip) {
            return Err(NetError::SsrfBlocked(format!("blocked metadata IP {ip}")));
        }
        if !allow_lo && is_loopback_ip(ip) {
            return Err(NetError::SsrfBlocked(format!("blocked loopback DNS {ip}")));
        }
    }
    Ok(addrs)
}

#[inline]
pub fn validate_storage_endpoint_url(url: &Url) -> Result<()> {
    if !matches!(url.scheme(), "http" | "https") {
        return Err(NetError::InvalidConfig(format!(
            "scheme {:?} must be http(s)",
            url.scheme()
        )));
    }
    match url.host() {
        Some(Host::Ipv4(v)) if is_metadata_or_link_local_ip(IpAddr::V4(v)) => {
            Err(NetError::SsrfBlocked(format!("endpoint IP {v} blocked")))
        }
        Some(Host::Ipv6(v)) if is_metadata_or_link_local_ip(IpAddr::V6(v)) => {
            Err(NetError::SsrfBlocked(format!("endpoint IP {v} blocked")))
        }
        Some(Host::Domain(d)) if is_metadata_hostname(d) => {
            Err(NetError::SsrfBlocked(format!("metadata {d:?} blocked")))
        }
        Some(_) => Ok(()),
        None => Err(NetError::InvalidConfig("endpoint missing host".into())),
    }
}

#[inline]
pub fn validate_storage_redirect_url(origin: &Url, target: &Url) -> Result<()> {
    validate_storage_endpoint_url(target)?;
    fn url_host(u: &Url) -> &str {
        u.host_str().map_or("", |h| h.trim_matches(['[', ']']))
    }
    let (oh, th) = (url_host(origin), url_host(target));
    if oh.is_empty() || !oh.eq_ignore_ascii_case(th) {
        return Err(NetError::SsrfBlocked("cross-host redirect".into()));
    }
    let (op, tp) = (
        origin.port_or_known_default(),
        target.port_or_known_default(),
    );
    let upgrade = origin.scheme() == "http"
        && op == Some(80)
        && target.scheme() == "https"
        && tp == Some(443);
    if op != tp && !upgrade {
        return Err(NetError::SsrfBlocked("cross-port redirect".into()));
    }
    Ok(())
}

#[derive(Clone, Debug)]
pub enum DnsPolicy {
    Driver {
        block_private: bool,
        allow_hosts: Arc<Vec<String>>,
    },
    Storage {
        allow_loopback_dns: bool,
    },
}

#[derive(Clone)]
pub struct SsrfDnsResolver {
    policy: DnsPolicy,
    lookup_fn: Option<LookupFn>,
}

impl SsrfDnsResolver {
    pub fn new(block_private: bool, allow_hosts: Vec<String>, lookup_fn: Option<LookupFn>) -> Self {
        Self {
            policy: DnsPolicy::Driver {
                block_private,
                allow_hosts: Arc::new(allow_hosts),
            },
            lookup_fn,
        }
    }

    pub fn for_driver(
        block_private: bool,
        allow_hosts: Arc<Vec<String>>,
        lookup_fn: Option<LookupFn>,
    ) -> Self {
        Self {
            policy: DnsPolicy::Driver {
                block_private,
                allow_hosts,
            },
            lookup_fn,
        }
    }

    pub fn for_storage(allow_loopback_dns: bool, lookup_fn: Option<LookupFn>) -> Self {
        Self {
            policy: DnsPolicy::Storage { allow_loopback_dns },
            lookup_fn,
        }
    }
}

impl Resolve for SsrfDnsResolver {
    fn resolve(&self, name: Name) -> Resolving {
        let host = name.as_str().to_owned();
        let policy = self.policy.clone();
        let lookup = self.lookup_fn.clone();
        Box::pin(async move {
            let blk = |m: String| {
                Box::new(NetError::SsrfBlocked(m)) as Box<dyn std::error::Error + Send + Sync>
            };
            if is_metadata_hostname(&host) {
                return Err(blk(format!("metadata {host:?} blocked")));
            }
            let ips: Vec<IpAddr> = match lookup {
                Some(f) => f(host.clone()).await?,
                None => tokio::net::lookup_host((host.as_str(), 0))
                    .await?
                    .map(|sa| sa.ip())
                    .collect(),
            };
            if ips.is_empty() {
                return Err(blk(format!("no IPs for {host:?}")));
            }
            match policy {
                DnsPolicy::Driver {
                    block_private,
                    allow_hosts,
                } => {
                    let allowed = host_matches_allowlist(&host, &allow_hosts);
                    if let Some(&ip) = ips.iter().find(|&&ip| {
                        is_metadata_or_link_local_ip(ip)
                            || (!allowed && is_ip_blocked(ip, block_private))
                    }) {
                        return Err(blk(format!("IP {ip} for {host:?} blocked")));
                    }
                }
                DnsPolicy::Storage { allow_loopback_dns } => {
                    let allow_lo = is_localhost_name(&host)
                        || allow_loopback_dns
                        || allow_storage_loopback_dns_from_env();
                    for &ip in &ips {
                        if is_metadata_or_link_local_ip(ip) {
                            return Err(blk(format!("blocked metadata IP {ip}")));
                        }
                        if !allow_lo && is_loopback_ip(ip) {
                            return Err(blk(format!("blocked loopback DNS {ip}")));
                        }
                    }
                }
            }
            Ok(Box::new(ips.into_iter().map(|ip| SocketAddr::new(ip, 0))) as Addrs)
        })
    }
}
