use std::future::Future;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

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

static STORAGE_ALLOW_LOOPBACK_DNS: AtomicBool = AtomicBool::new(false);

/// Configures whether storage DNS resolution permits loopback IPs (driven by `EnvConfig`).
#[inline]
pub fn set_allow_storage_loopback_dns(allow: bool) {
    STORAGE_ALLOW_LOOPBACK_DNS.store(allow, Ordering::Relaxed);
}

#[inline]
pub fn allow_storage_loopback_dns_from_env() -> bool {
    STORAGE_ALLOW_LOOPBACK_DNS.load(Ordering::Relaxed)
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

fn validate_resolved_storage_addrs(
    bare: &str,
    addrs: Vec<SocketAddr>,
    allow_loopback_dns: bool,
) -> Result<Vec<SocketAddr>> {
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
    validate_resolved_storage_addrs(bare, addrs, allow_loopback_dns)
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

    pub async fn resolve_host(&self, host: &str) -> Result<Vec<IpAddr>> {
        if is_metadata_hostname(host) {
            return Err(NetError::SsrfBlocked(format!("metadata {host:?} blocked")));
        }
        let ips: Vec<IpAddr> = match &self.lookup_fn {
            Some(f) => f(host.to_owned())
                .await
                .map_err(|e| NetError::Http(e.to_string()))?,
            None => tokio::net::lookup_host((host, 0))
                .await
                .map_err(|e| NetError::Http(e.to_string()))?
                .map(|sa| sa.ip())
                .collect(),
        };
        if ips.is_empty() {
            return Err(NetError::SsrfBlocked(format!("no IPs for {host:?}")));
        }
        match &self.policy {
            DnsPolicy::Driver {
                block_private,
                allow_hosts,
            } => {
                let allowed = host_matches_allowlist(host, allow_hosts);
                if let Some(&ip) = ips.iter().find(|&&ip| {
                    is_metadata_or_link_local_ip(ip)
                        || (!allowed && is_ip_blocked(ip, *block_private))
                }) {
                    return Err(NetError::SsrfBlocked(format!(
                        "IP {ip} for {host:?} blocked"
                    )));
                }
            }
            DnsPolicy::Storage { allow_loopback_dns } => {
                let allow_lo = is_localhost_name(host)
                    || *allow_loopback_dns
                    || allow_storage_loopback_dns_from_env();
                for &ip in &ips {
                    if is_metadata_or_link_local_ip(ip) {
                        return Err(NetError::SsrfBlocked(format!("blocked metadata IP {ip}")));
                    }
                    if !allow_lo && is_loopback_ip(ip) {
                        return Err(NetError::SsrfBlocked(format!("blocked loopback DNS {ip}")));
                    }
                }
            }
        }
        Ok(ips)
    }
}

impl Resolve for SsrfDnsResolver {
    fn resolve(&self, name: Name) -> Resolving {
        let host = name.as_str().to_owned();
        let this = self.clone();
        Box::pin(async move {
            let ips = this
                .resolve_host(&host)
                .await
                .map_err(|e| Box::new(e) as Box<dyn std::error::Error + Send + Sync>)?;
            Ok(Box::new(ips.into_iter().map(|ip| SocketAddr::new(ip, 0))) as Addrs)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn localhost_and_embedded_v4_classification() {
        assert!(is_localhost_name("localhost"));
        assert!(is_localhost_name("LOCALHOST."));
        assert!(is_localhost_name("[localhost]"));
        assert!(is_localhost_name("api.localhost"));
        assert!(is_localhost_name("a.b.LOCALHOST."));
        assert!(!is_localhost_name("notlocalhost"));
        assert!(!is_localhost_name("example.com"));

        assert_eq!(
            embedded_v4(Ipv4Addr::new(127, 0, 1, 2).to_ipv6_mapped()),
            Some(Ipv4Addr::new(127, 0, 1, 2))
        );
        assert_eq!(
            embedded_v4(Ipv6Addr::from([0x0064, 0xff9b, 0, 0, 0, 0, 0x7f00, 0x0102])),
            Some(Ipv4Addr::new(127, 0, 1, 2))
        );
        assert_eq!(
            embedded_v4(Ipv6Addr::from([0x0064, 0xff9b, 1, 0, 0, 0, 0x0a00, 0x0203])),
            Some(Ipv4Addr::new(10, 0, 2, 3))
        );
        assert_eq!(
            embedded_v4(Ipv6Addr::from([0x2002, 0xc0a8, 0x0506, 0, 0, 0, 0, 1])),
            Some(Ipv4Addr::new(192, 168, 5, 6))
        );
        assert_eq!(
            embedded_v4(Ipv6Addr::from([
                0x2001, 0, 0, 0, 0, 0, !0x7f00u16, !0x0102u16
            ])),
            Some(Ipv4Addr::new(127, 0, 1, 2))
        );
        assert_eq!(
            embedded_v4(Ipv6Addr::from([0, 0, 0, 0, 0, 0, 0x7f00, 0x0102])),
            Some(Ipv4Addr::new(127, 0, 1, 2))
        );
        assert_eq!(embedded_v4(Ipv6Addr::UNSPECIFIED), None);
        assert_eq!(embedded_v4(Ipv6Addr::LOCALHOST), None);
        assert_eq!(
            embedded_v4(Ipv6Addr::from([0x2606, 0x2800, 0, 0, 0, 0, 0, 1])),
            None
        );
    }

    #[test]
    fn ip_blocking_boundaries_v4_and_v6() {
        let public_v4 = IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34));
        assert!(!is_ip_blocked(public_v4, true));
        assert!(!is_ip_blocked(public_v4, false));

        // CGNAT 100.64.0.0/10 boundaries
        assert!(!is_ip_blocked(
            IpAddr::V4(Ipv4Addr::new(100, 63, 255, 255)),
            true
        ));
        assert!(is_ip_blocked(
            IpAddr::V4(Ipv4Addr::new(100, 64, 0, 1)),
            false
        ));
        assert!(is_ip_blocked(
            IpAddr::V4(Ipv4Addr::new(100, 127, 255, 254)),
            false
        ));
        assert!(!is_ip_blocked(
            IpAddr::V4(Ipv4Addr::new(100, 128, 0, 1)),
            true
        ));

        // Benchmark 198.18.0.0/15 boundaries
        assert!(!is_ip_blocked(
            IpAddr::V4(Ipv4Addr::new(198, 17, 255, 255)),
            true
        ));
        assert!(is_ip_blocked(
            IpAddr::V4(Ipv4Addr::new(198, 18, 0, 1)),
            false
        ));
        assert!(is_ip_blocked(
            IpAddr::V4(Ipv4Addr::new(198, 19, 255, 254)),
            false
        ));
        assert!(!is_ip_blocked(
            IpAddr::V4(Ipv4Addr::new(198, 20, 0, 1)),
            true
        ));

        // Special/multicast/reserved/broadcast/zero/link-local
        for ip in [
            Ipv4Addr::new(0, 0, 0, 1),
            Ipv4Addr::new(169, 254, 169, 254),
            Ipv4Addr::new(224, 0, 0, 1),
            Ipv4Addr::new(240, 0, 0, 1),
            Ipv4Addr::BROADCAST,
        ] {
            assert!(is_ip_blocked(IpAddr::V4(ip), false), "{ip}");
            assert!(is_ip_blocked(IpAddr::V4(ip), true), "{ip}");
        }

        // Private/loopback blocked only when block_private=true
        for ip in [
            Ipv4Addr::new(10, 0, 0, 1),
            Ipv4Addr::new(127, 0, 0, 1),
            Ipv4Addr::new(172, 16, 0, 1),
            Ipv4Addr::new(192, 168, 1, 1),
        ] {
            assert!(is_ip_blocked(IpAddr::V4(ip), true), "{ip}");
            assert!(!is_ip_blocked(IpAddr::V4(ip), false), "{ip}");
        }

        // IPv6 site-local fec0::/10, ULA fc00::/7, link-local fe80::/10, multicast ff00::/8,
        // and 0100::1 (ensures `(s[0] & 0xffc0) == 0xfec0` is not mutated to `^`).
        let site_local = IpAddr::V6(Ipv6Addr::from([0xfec0, 0, 0, 0, 0, 0, 0, 1]));
        let site_local_hi = IpAddr::V6(Ipv6Addr::from([0xfeff, 0, 0, 0, 0, 0, 0, 1]));
        let xor_decoy = IpAddr::V6(Ipv6Addr::from([0x0100, 0, 0, 0, 0, 0, 0, 1]));
        let ula = IpAddr::V6(Ipv6Addr::from([0xfd12, 0, 0, 0, 0, 0, 0, 1]));
        let link_local = IpAddr::V6(Ipv6Addr::from([0xfe80, 0, 0, 0, 0, 0, 0, 1]));
        let multicast = IpAddr::V6(Ipv6Addr::from([0xff02, 0, 0, 0, 0, 0, 0, 1]));
        let public_v6 = IpAddr::V6(Ipv6Addr::from([0x2606, 0x2800, 0, 0, 0, 0, 0, 1]));

        assert!(is_ip_blocked(site_local, true));
        assert!(is_ip_blocked(site_local_hi, true));
        assert!(!is_ip_blocked(site_local, false));
        assert!(!is_ip_blocked(xor_decoy, true));
        assert!(is_ip_blocked(ula, true));
        assert!(!is_ip_blocked(ula, false));
        assert!(is_ip_blocked(IpAddr::V6(Ipv6Addr::LOCALHOST), true));
        assert!(!is_ip_blocked(IpAddr::V6(Ipv6Addr::LOCALHOST), false));
        assert!(is_ip_blocked(link_local, false));
        assert!(is_ip_blocked(multicast, false));
        assert!(!is_ip_blocked(public_v6, true));

        // Tunnel/NAT64 IPv6 prefixes embedding a public IPv4 (93.184.216.34 = 0x5db8, 0xd822)
        assert!(is_ip_blocked(
            IpAddr::V6(Ipv6Addr::from([0x2002, 0x5db8, 0xd822, 0, 0, 0, 0, 1])),
            false
        ));
        assert!(is_ip_blocked(
            IpAddr::V6(Ipv6Addr::from([
                0x2001, 0, 0, 0, 0, 0, !0x5db8u16, !0xd822u16
            ])),
            false
        ));
        assert!(!is_ip_blocked(
            IpAddr::V6(Ipv6Addr::from([0x2001, 0x0db8, 0, 0, 0, 0, 0, 1])),
            true
        ));
        assert!(is_ip_blocked(
            IpAddr::V6(Ipv6Addr::from([0x0064, 0xff9b, 1, 0, 0, 0, 0x5db8, 0xd822])),
            false
        ));
        assert!(!is_ip_blocked(
            IpAddr::V6(Ipv6Addr::from([0x0064, 0xff9b, 0, 0, 0, 0, 0x5db8, 0xd822])),
            true
        ));
        assert!(!is_ip_blocked(
            IpAddr::V6(Ipv6Addr::from([0x0064, 0x0001, 1, 0, 0, 0, 0, 1])),
            true
        ));
        assert!(!is_ip_blocked(
            IpAddr::V6(Ipv6Addr::from([0x0001, 0xff9b, 1, 0, 0, 0, 0, 1])),
            true
        ));

        // Direct helpers: is_private_or_special_ip & is_loopback_ip
        assert!(is_private_or_special_ip(IpAddr::V4(Ipv4Addr::new(
            10, 0, 0, 1
        ))));
        assert!(!is_private_or_special_ip(public_v4));
        assert!(is_loopback_ip(IpAddr::V6(Ipv6Addr::LOCALHOST)));
        assert!(is_loopback_ip(IpAddr::V6(
            Ipv4Addr::LOCALHOST.to_ipv6_mapped()
        )));
        assert!(!is_loopback_ip(public_v6));
    }

    #[test]
    fn host_port_parsing_and_allowlists() {
        assert_eq!(
            extract_host_port("https://Example.COM/path"),
            Some("example.com".into())
        );
        assert_eq!(
            extract_host_port("http://Example.COM:8080/path"),
            Some("example.com:8080".into())
        );
        assert_eq!(
            extract_host_port("http://[::1]:9000/"),
            Some("[::1]:9000".into())
        );
        assert_eq!(extract_host_port("not a url"), None);

        assert_eq!(
            split_host_port("example.com:8080"),
            ("example.com", Some(8080))
        );
        assert_eq!(split_host_port("example.com"), ("example.com", None));
        assert_eq!(split_host_port("[::1]:8080"), ("::1", Some(8080)));
        assert_eq!(split_host_port("[::1]"), ("::1", None));
        assert_eq!(split_host_port("::1"), ("::1", None));
        assert_eq!(
            split_host_port("example.com:abc"),
            ("example.com:abc", None)
        );

        let allow = vec![
            "Example.COM".into(),
            "internal.local:8443".into(),
            "[::1]:9000".into(),
        ];
        assert!(url_matches_allowlist(
            &Url::parse("https://example.com/a").expect("url"),
            &allow
        ));
        assert!(url_matches_allowlist(
            &Url::parse("http://example.com/a").expect("url"),
            &allow
        ));
        assert!(!url_matches_allowlist(
            &Url::parse("http://example.com:8080/a").expect("url"),
            &allow
        ));
        assert!(url_matches_allowlist(
            &Url::parse("https://internal.local:8443/a").expect("url"),
            &allow
        ));
        assert!(!url_matches_allowlist(
            &Url::parse("https://internal.local:9443/a").expect("url"),
            &allow
        ));
        assert!(url_matches_allowlist(
            &Url::parse("http://[::1]:9000/a").expect("url"),
            &allow
        ));
        assert!(!url_matches_allowlist(
            &Url::parse("https://other.com/a").expect("url"),
            &allow
        ));

        assert!(host_matches_allowlist("EXAMPLE.com", &allow));
        assert!(host_matches_allowlist("[::1]", &allow));
        assert!(!host_matches_allowlist("other.com", &allow));
    }

    #[test]
    fn validate_target_url_and_storage_url_and_redirects() {
        let allow = vec!["api.example.com:8443".into(), "10.0.0.5:8080".into()];
        assert!(
            validate_target_url(
                &Url::parse("https://api.example.com:8443/v1").expect("url"),
                true,
                &allow
            )
            .is_ok()
        );
        assert!(
            validate_target_url(
                &Url::parse("https://api.example.com:9443/v1").expect("url"),
                true,
                &allow
            )
            .is_err()
        );
        assert!(
            validate_target_url(
                &Url::parse("https://public.example.com:9443/v1").expect("url"),
                true,
                &allow
            )
            .is_ok()
        );
        assert!(
            validate_target_url(
                &Url::parse("http://10.0.0.5:8080/v1").expect("url"),
                true,
                &allow
            )
            .is_ok()
        );
        assert!(
            validate_target_url(
                &Url::parse("http://10.0.0.6:8080/v1").expect("url"),
                true,
                &allow
            )
            .is_err()
        );
        assert!(
            validate_target_url(
                &Url::parse("http://93.184.216.34/v1").expect("url"),
                true,
                &[]
            )
            .is_ok()
        );

        // Storage host literal checks
        assert!(validate_storage_host_literal("sftp.example.com").is_ok());
        assert!(validate_storage_host_literal("[::1]").is_ok());
        assert!(validate_storage_host_literal("").is_err());
        assert!(validate_storage_host_literal("bad host").is_err());
        assert!(validate_storage_host_literal("bad\x01host").is_err());
        assert!(validate_storage_host_literal("bad\x7fhost").is_err());
        assert!(validate_storage_host_literal("bad/host").is_err());
        assert!(validate_storage_host_literal("bad\\host").is_err());
        assert!(validate_storage_host_literal("bad?host").is_err());
        assert!(validate_storage_host_literal("bad#host").is_err());
        assert!(validate_storage_host_literal("user@host").is_err());
        assert!(validate_storage_host_literal("metadata.google.internal").is_err());
        assert!(validate_storage_host_literal("169.254.169.254").is_err());
        assert!(validate_storage_host_literal("[fd00:ec2::254]").is_err());

        // Storage endpoint URL checks
        assert!(
            validate_storage_endpoint_url(&Url::parse("ftp://s3.example.com").expect("url"))
                .is_err()
        );
        assert!(
            validate_storage_endpoint_url(&Url::parse("http://169.254.169.254/").expect("url"))
                .is_err()
        );
        assert!(
            validate_storage_endpoint_url(&Url::parse("http://10.0.0.1:9000/").expect("url"))
                .is_ok()
        );
        assert!(
            validate_storage_endpoint_url(&Url::parse("http://[fd00:ec2::254]/").expect("url"))
                .is_err()
        );
        assert!(
            validate_storage_endpoint_url(&Url::parse("http://[::1]:9000/").expect("url")).is_ok()
        );
        assert!(
            validate_storage_endpoint_url(
                &Url::parse("http://metadata.google.internal/").expect("url")
            )
            .is_err()
        );
        assert!(
            validate_storage_endpoint_url(&Url::parse("https://s3.example.com/").expect("url"))
                .is_ok()
        );

        // Storage redirect checks (exact same host/port, http:80->https:443 upgrade, and rejections)
        let u = |s: &str| Url::parse(s).expect("url");
        assert!(
            validate_storage_redirect_url(
                &u("http://s3.example.com:9000/a"),
                &u("http://S3.EXAMPLE.COM:9000/b")
            )
            .is_ok()
        );
        assert!(
            validate_storage_redirect_url(&u("http://[::1]:9000/a"), &u("http://[::1]:9000/b"))
                .is_ok()
        );
        assert!(
            validate_storage_redirect_url(
                &u("http://s3.example.com/a"),
                &u("https://s3.example.com/b")
            )
            .is_ok()
        );
        // Disallow downgrade, non-80/443 port jumps, wrong schemes, cross-host, empty origin host
        assert!(
            validate_storage_redirect_url(
                &u("https://s3.example.com/a"),
                &u("http://s3.example.com/b")
            )
            .is_err()
        );
        assert!(
            validate_storage_redirect_url(
                &u("http://s3.example.com:8080/a"),
                &u("https://s3.example.com/b")
            )
            .is_err()
        );
        assert!(
            validate_storage_redirect_url(
                &u("http://s3.example.com/a"),
                &u("https://s3.example.com:8443/b")
            )
            .is_err()
        );
        assert!(
            validate_storage_redirect_url(
                &u("http://s3.example.com/a"),
                &u("http://s3.example.com:443/b")
            )
            .is_err()
        );
        assert!(
            validate_storage_redirect_url(
                &u("https://s3.example.com:80/a"),
                &u("https://s3.example.com:443/b")
            )
            .is_err()
        );
        assert!(
            validate_storage_redirect_url(
                &u("http://s3.example.com/a"),
                &u("http://other.example.com/b")
            )
            .is_err()
        );
        assert!(
            validate_storage_redirect_url(&u("data:text/plain,hi"), &u("http://s3.example.com/b"))
                .is_err()
        );
    }

    #[tokio::test]
    async fn storage_host_and_dns_resolver_policies() {
        // Direct literal IP and localhost resolution
        let literal = resolve_and_validate_storage_host("127.0.0.1", 22, false)
            .await
            .expect("literal loopback allowed");
        assert_eq!(
            literal,
            vec![SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 22)]
        );
        assert!(
            resolve_and_validate_storage_host("169.254.169.254", 22, true)
                .await
                .is_err()
        );

        let pub_sa = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34)), 22);
        let lo_sa = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 22);
        let meta_sa = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(169, 254, 169, 254)), 22);

        assert!(validate_resolved_storage_addrs("sftp.example", vec![], false).is_err());
        assert_eq!(
            validate_resolved_storage_addrs("sftp.example", vec![pub_sa], false).expect("pub"),
            vec![pub_sa]
        );
        assert!(validate_resolved_storage_addrs("sftp.example", vec![meta_sa], true).is_err());
        assert!(validate_resolved_storage_addrs("sftp.example", vec![lo_sa], false).is_err());
        assert_eq!(
            validate_resolved_storage_addrs("sftp.example", vec![lo_sa], true).expect("opt-in"),
            vec![lo_sa]
        );
        assert_eq!(
            validate_resolved_storage_addrs("localhost", vec![lo_sa], false).expect("localhost"),
            vec![lo_sa]
        );

        // Driver DNS policy
        let pub_ip = IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34));
        let priv_ip = IpAddr::V4(Ipv4Addr::new(10, 0, 0, 5));
        let meta_ip = IpAddr::V4(Ipv4Addr::new(169, 254, 169, 254));
        let lo_ip = IpAddr::V4(Ipv4Addr::LOCALHOST);

        let mk_lookup = |ips: Vec<IpAddr>| -> Option<LookupFn> {
            Some(Arc::new(move |_| {
                let ips = ips.clone();
                Box::pin(async move { Ok(ips) })
            }))
        };

        let strict_pub = SsrfDnsResolver::new(true, vec![], mk_lookup(vec![pub_ip]));
        assert_eq!(
            strict_pub
                .resolve_host("api.example.com")
                .await
                .expect("pub"),
            vec![pub_ip]
        );
        assert!(
            strict_pub
                .resolve_host("metadata.google.internal")
                .await
                .is_err()
        );

        let strict_empty = SsrfDnsResolver::new(true, vec![], mk_lookup(vec![]));
        assert!(strict_empty.resolve_host("empty.invalid").await.is_err());

        let strict_priv = SsrfDnsResolver::new(true, vec![], mk_lookup(vec![priv_ip]));
        assert!(strict_priv.resolve_host("priv.invalid").await.is_err());

        let allow_priv = SsrfDnsResolver::new(
            true,
            vec!["priv.invalid:443".into()],
            mk_lookup(vec![priv_ip]),
        );
        assert_eq!(
            allow_priv
                .resolve_host("priv.invalid")
                .await
                .expect("allowlisted priv"),
            vec![priv_ip]
        );

        let allow_meta =
            SsrfDnsResolver::new(false, vec!["meta.invalid".into()], mk_lookup(vec![meta_ip]));
        assert!(allow_meta.resolve_host("meta.invalid").await.is_err());

        let permissive_priv = SsrfDnsResolver::new(false, vec![], mk_lookup(vec![priv_ip]));
        assert_eq!(
            permissive_priv
                .resolve_host("priv.invalid")
                .await
                .expect("permissive"),
            vec![priv_ip]
        );

        // Storage DNS policy (including env flag toggle, restored before exit)
        let st_block = SsrfDnsResolver::for_storage(false, mk_lookup(vec![lo_ip]));
        assert!(st_block.resolve_host("bucket.invalid").await.is_err());
        assert_eq!(
            st_block.resolve_host("localhost").await.expect("localhost"),
            vec![lo_ip]
        );

        let st_pub = SsrfDnsResolver::for_storage(false, mk_lookup(vec![pub_ip]));
        assert_eq!(
            st_pub.resolve_host("bucket.invalid").await.expect("pub"),
            vec![pub_ip]
        );

        let st_allow = SsrfDnsResolver::for_storage(true, mk_lookup(vec![lo_ip]));
        assert_eq!(
            st_allow
                .resolve_host("bucket.invalid")
                .await
                .expect("opt-in"),
            vec![lo_ip]
        );

        let st_meta = SsrfDnsResolver::for_storage(true, mk_lookup(vec![meta_ip]));
        assert!(st_meta.resolve_host("localhost").await.is_err());

        struct ResetStorageLoopbackGuard;
        impl Drop for ResetStorageLoopbackGuard {
            fn drop(&mut self) {
                set_allow_storage_loopback_dns(false);
            }
        }

        assert!(!allow_storage_loopback_dns_from_env());
        {
            let _guard = ResetStorageLoopbackGuard;
            set_allow_storage_loopback_dns(true);
            assert!(allow_storage_loopback_dns_from_env());
            assert_eq!(
                validate_resolved_storage_addrs("sftp.example", vec![lo_sa], false)
                    .expect("env opt-in"),
                vec![lo_sa]
            );
            assert_eq!(
                st_block
                    .resolve_host("bucket.invalid")
                    .await
                    .expect("env opt-in"),
                vec![lo_ip]
            );
        }
        assert!(!allow_storage_loopback_dns_from_env());
    }
}
