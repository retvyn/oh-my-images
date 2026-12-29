use std::borrow::Borrow;
use std::collections::HashMap;
use std::hash::Hash;
use std::net::IpAddr;
use std::str::FromStr;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::db::{fnv1a_64, lock_m};

const SHARDS: usize = 16;

/// Strips surrounding whitespace and a trailing `:port` (or brackets around IPv6).
#[inline]
pub fn strip_host_port(raw: &str) -> &str {
    let t = raw.trim();
    if let Some(rest) = t.strip_prefix('[') {
        return rest.find(']').map_or(t, |end| &rest[..end]);
    }
    if let Some((host, port)) = t.split_once(':')
        && !host.is_empty()
        && !port.contains(':')
    {
        return host;
    }
    t
}

/// Canonicalizes IPv4-mapped IPv6 addresses (`::ffff:a.b.c.d`) to `IpAddr::V4`.
#[inline]
pub fn canonical_ip(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v) => v.to_ipv4_mapped().map_or(IpAddr::V6(v), IpAddr::V4),
        v => v,
    }
}

/// Normalizes a client IP for rate limiting: IPv4 stays exact, IPv6 is grouped by `/64` prefix
/// so an attacker rotating host bits within a single `/64` allocation cannot bypass rate limits.
pub fn normalize_rate_limit_ip(raw: &str) -> String {
    let host = strip_host_port(raw);
    match host.parse::<IpAddr>() {
        Ok(ip) => match canonical_ip(ip) {
            IpAddr::V4(v4) => v4.to_string(),
            IpAddr::V6(v6) => {
                let net = u128::from(v6) & (!0u128 << 64);
                format!("{}/64", std::net::Ipv6Addr::from(net))
            }
        },
        Err(_) => host.to_string(),
    }
}

/// Compact IPv4/IPv6 CIDR network stored as normalized `(net, mask, prefix_len)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IpNet {
    V4 { net: u32, mask: u32, prefix: u8 },
    V6 { net: u128, mask: u128, prefix: u8 },
}

impl IpNet {
    pub fn from_ip(ip: IpAddr, prefix: u8) -> Result<Self, &'static str> {
        let max = if ip.is_ipv4() { 32 } else { 128 };
        if prefix > max {
            return Err("CIDR prefix out of range");
        }
        Ok(match ip {
            IpAddr::V4(v4) => {
                let mask = if prefix == 0 {
                    0
                } else {
                    !0u32 << (32 - prefix)
                };
                Self::V4 {
                    net: u32::from(v4) & mask,
                    mask,
                    prefix,
                }
            }
            IpAddr::V6(v6) => {
                if let Some(v4) = v6.to_ipv4_mapped()
                    && prefix >= 96
                {
                    let p4 = prefix - 96;
                    let mask = if p4 == 0 { 0 } else { !0u32 << (32 - p4) };
                    Self::V4 {
                        net: u32::from(v4) & mask,
                        mask,
                        prefix: p4,
                    }
                } else {
                    let mask = if prefix == 0 {
                        0
                    } else {
                        !0u128 << (128 - prefix)
                    };
                    Self::V6 {
                        net: u128::from(v6) & mask,
                        mask,
                        prefix,
                    }
                }
            }
        })
    }

    pub fn parse(raw: &str) -> Result<Self, &'static str> {
        let s = raw.trim();
        let Some((ip_s, p_s)) = s.split_once('/') else {
            let ip: IpAddr = s.parse().map_err(|_| "invalid IP")?;
            return match canonical_ip(ip) {
                IpAddr::V4(v4) => Self::from_ip(IpAddr::V4(v4), 32),
                IpAddr::V6(v6) => Self::from_ip(IpAddr::V6(v6), 128),
            };
        };
        let ip: IpAddr = ip_s.trim().parse().map_err(|_| "invalid CIDR IP")?;
        let prefix: u8 = p_s.trim().parse().map_err(|_| "invalid CIDR prefix")?;
        Self::from_ip(ip, prefix)
    }

    #[inline]
    pub const fn is_ipv4(self) -> bool {
        matches!(self, Self::V4 { .. })
    }

    #[inline]
    pub fn contains(self, ip: IpAddr) -> bool {
        match (self, canonical_ip(ip)) {
            (Self::V4 { net, mask, .. }, IpAddr::V4(a)) => (u32::from(a) & mask) == net,
            (Self::V6 { net, mask, .. }, IpAddr::V6(a)) => (u128::from(a) & mask) == net,
            (Self::V6 { net, mask, .. }, IpAddr::V4(a)) => {
                (u128::from(a.to_ipv6_mapped()) & mask) == net
            }
            _ => false,
        }
    }
}

impl FromStr for IpNet {
    type Err = &'static str;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

#[derive(Debug, Clone, Copy)]
struct Bucket {
    tokens: f64,
    burst: f64,
    seen: Instant,
    /// CLOCK/second-chance weight: 0 = fresh 1-shot, 1 = active repeat, 2 = throttled (CE-A8).
    hits: u8,
}

#[derive(Debug)]
struct Shard<K> {
    index: HashMap<K, usize>,
    slots: Vec<(K, Bucket)>,
    hand: usize,
}

impl<K> Default for Shard<K> {
    fn default() -> Self {
        Self {
            index: HashMap::new(),
            slots: Vec::new(),
            hand: 0,
        }
    }
}

/// Bounded, 16-shard token-bucket rate limiter shared by middleware and delivery security.
/// Uses O(1)-amortized CLOCK eviction with lazy TTL expiry instead of full-shard clears (CE-A8).
#[derive(Debug)]
pub struct ShardedTokenBucket<K> {
    shards: [Mutex<Shard<K>>; SHARDS],
    max_per_shard: usize,
    ttl: Duration,
}

impl<K> ShardedTokenBucket<K> {
    pub fn new(max_entries: usize, ttl: Duration) -> Self {
        let max_per_shard = max_entries.div_ceil(SHARDS).max(1);
        Self {
            shards: std::array::from_fn(|_| Mutex::new(Shard::default())),
            max_per_shard,
            ttl,
        }
    }

    fn allow_inner<Q>(
        &self,
        key: &Q,
        hash: u64,
        burst: f64,
        refill_per_sec: f64,
        mut mk: impl FnMut() -> K,
    ) -> bool
    where
        K: Eq + Hash + Borrow<Q>,
        Q: Eq + Hash + ?Sized,
    {
        let now = Instant::now();
        let mut g = lock_m(&self.shards[(hash as usize) & (SHARDS - 1)]);
        if let Some(&idx) = g.index.get(key) {
            let b = &mut g.slots[idx].1;
            if (b.burst - burst).abs() > f64::EPSILON {
                b.burst = burst;
                b.tokens = burst;
            } else {
                let dt = now.saturating_duration_since(b.seen).as_secs_f64();
                b.tokens = (b.tokens + dt * refill_per_sec).min(burst);
            }
            b.seen = now;
            let ok = b.tokens >= 1.0;
            if ok {
                b.tokens -= 1.0;
            }
            b.hits = if b.tokens < 1.0 { 2 } else { 1 };
            return ok;
        }
        let ok = burst >= 1.0;
        let fresh = Bucket {
            tokens: if ok { burst - 1.0 } else { burst },
            burst,
            seen: now,
            hits: if ok { 0 } else { 2 },
        };
        if g.slots.len() >= self.max_per_shard {
            let len = g.slots.len();
            let mut hand = g.hand % len;
            let victim = loop {
                let b = &mut g.slots[hand].1;
                if now.saturating_duration_since(b.seen) > self.ttl || b.hits == 0 {
                    break hand;
                }
                b.hits -= 1;
                hand = (hand + 1) % len;
            };
            g.hand = (victim + 1) % len;
            let prev = std::mem::replace(&mut g.slots[victim], (mk(), fresh)).0;
            g.index.remove::<Q>(prev.borrow());
            g.index.insert(mk(), victim);
        } else {
            let idx = g.slots.len();
            g.slots.push((mk(), fresh));
            g.index.insert(mk(), idx);
        }
        ok
    }

    pub fn allow_key<Q>(&self, key: &Q, hash: u64, burst: f64, refill_per_sec: f64) -> bool
    where
        K: Eq + Hash + Borrow<Q>,
        Q: Eq + Hash + ?Sized,
        for<'a> &'a Q: Into<K>,
    {
        self.allow_inner(key, hash, burst, refill_per_sec, || key.into())
    }

    pub fn allow(&self, key: &K, hash: u64, burst: f64, refill_per_sec: f64) -> bool
    where
        K: Eq + Hash + Clone,
    {
        self.allow_inner(key, hash, burst, refill_per_sec, || key.clone())
    }

    pub fn clear(&self) {
        for s in &self.shards {
            let mut g = lock_m(s);
            g.index.clear();
            g.slots.clear();
            g.hand = 0;
        }
    }

    pub fn len(&self) -> usize {
        self.shards.iter().map(|s| lock_m(s).slots.len()).sum()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl ShardedTokenBucket<Box<str>> {
    #[inline]
    pub fn allow_str(&self, key: &str, burst: f64, refill_per_sec: f64) -> bool {
        self.allow_key(key, fnv1a_64(key.as_bytes()), burst, refill_per_sec)
    }
}

impl ShardedTokenBucket<IpAddr> {
    #[inline]
    pub fn allow_ip(&self, ip: IpAddr, burst: f64, refill_per_sec: f64) -> bool {
        let ip = canonical_ip(ip);
        let hash = match ip {
            IpAddr::V4(v) => fnv1a_64(&v.octets()),
            IpAddr::V6(v) => fnv1a_64(&v.octets()),
        };
        self.allow(&ip, hash, burst, refill_per_sec)
    }
}
