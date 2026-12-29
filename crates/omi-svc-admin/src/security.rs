use std::borrow::Cow;
use std::future::Future;
use std::net::IpAddr;
use std::sync::atomic::{AtomicU64, Ordering};

use serde::de::DeserializeOwned;
use tokio::sync::Mutex as AsyncMutex;
use url::Url;

use crate::util::*;

pub const HOTLINK_ADVISORY_LOCK_KEY: i64 = 0x6f6d_6968_6f74_6c6b;
const IP_LOCK_KEY: i64 = 0x6f6d_6969_7072_756c;
const HL_KEYS: [&str; 2] = ["hotlink_whitelist", "hotlink_blacklist"];
const MAX_RATE_BUCKETS: usize = 16_384;
const MAX_LOCKOUT_ENTRIES: usize = 10_000;
const SEC_CACHE_TTL: Dur = Dur::from_secs(15);
const FLAG_DELIVERY_BYPASS: u64 = 1 << 0;
const FLAG_IP_FILTER_ON: u64 = 1 << 1;

#[inline]
fn reset_flags(flags: &AtomicU64) {
    flags
        .try_update(Ordering::AcqRel, Ordering::Acquire, |cur| {
            Some(((cur >> 2).wrapping_add(1) << 2) | FLAG_IP_FILTER_ON)
        })
        .ok();
}

#[inline]
fn publish_flag(flags: &AtomicU64, raw: u64, mask: u64, on: bool) {
    if ((raw & mask) != 0) == on {
        return;
    }
    let epoch = raw >> 2;
    flags
        .try_update(Ordering::AcqRel, Ordering::Acquire, |cur| {
            ((cur >> 2) == epoch).then_some(if on { cur | mask } else { cur & !mask })
        })
        .ok();
}
sql_consts!(
    SET_ONE = "SELECT payload FROM settings WHERE \"group\" = 'security' AND name = $1",
    SET_ANY = "SELECT name, payload FROM settings WHERE \"group\" = 'security' AND name = ANY($1)",
);

fn is_valid_host_pattern(d: &str) -> bool {
    let rest = d.strip_prefix("*.").unwrap_or(d);
    !rest.is_empty()
        && rest.split('.').all(|lbl| {
            let b = lbl.as_bytes();
            !b.is_empty()
                && b.len() <= 63
                && (b[0].is_ascii_lowercase() || b[0].is_ascii_digit())
                && (b[b.len() - 1].is_ascii_lowercase() || b[b.len() - 1].is_ascii_digit())
                && b.iter()
                    .all(|&c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
        })
}

err_fns!(
    hl_nf => AppError::hotlink_rule_not_found("hotlink rule not found"),
    dup_dom => AppError::duplicate_domain("domain already exists in this list"),
    ip_nf => AppError::not_found("IP_RULE_NOT_FOUND", "IP rule not found"),
);

type HlCfg = HotlinkConfigResponse;
type HlRule = HotlinkRule;
type HlDec = HotlinkDecision;
type DelivDec = DeliveryAccessDecision;
type LockSt = LockoutStatus;

pub_dto! {
    #[derive(PartialEq, Eq)] pub struct HotlinkRule { pub id: String, pub domain: String, pub note: String, pub enabled: bool, pub created_at: Ts, pub updated_at: Ts }
    #[derive(PartialEq, Eq)] pub struct HotlinkConfigResponse { pub mode: String, pub allow_empty_referer: bool, pub whitelist: Vec<HotlinkRule>, pub blacklist: Vec<HotlinkRule> }
    #[derive(Default, PartialEq, Eq)] pub struct HotlinkDecision { pub allowed: bool, pub vary: bool, pub code: String, pub message: String }
    #[derive(PartialEq, Eq)] pub struct IpRule { pub id: String, pub cidr_or_ip: String, pub list_type: String, pub note: String, pub enabled: bool, #[serde(default, skip_serializing_if = "Option::is_none")] pub expires_at: Option<Ts>, pub created_at: Ts }
}

data_structs! {
    #[derive(Debug, Clone, Default, PartialEq, Eq)] pub struct IpDecision { pub allowed: bool, pub code: String, pub message: String }
    #[derive(Debug, Clone, PartialEq, Eq)] pub struct DeliveryAccessDecision { pub rate_limited: bool, pub hotlink: HotlinkDecision }
    #[derive(Debug, Clone, Default)] pub struct LockoutStatus { pub locked: bool, pub attempts: u32, pub retry_after_secs: u64 }
    #[derive(Debug, Clone, Copy)] struct LockEntry { attempts: u32, in_flight: u32, win_at: Instant, until: Option<Instant> }
    #[derive(Debug)] pub struct AuthAttemptGuard { lockouts: Arc<RwLock<HashMap<String, LockEntry>>>, key: String, max_att: u32, att_win: Dur, lock_dur: Dur, active: bool }
    #[derive(Debug, Clone, Default)] pub struct CompiledIpRules { allow_v4: Vec<(u32, u32)>, block_v4: Vec<(u32, u32)>, v6: Vec<(bool, u128, u128)>, exp: Vec<(bool, IpNet, Ts)>, has_block: bool }
    #[derive(Debug, Clone, Default)] struct CompiledHl { mode: String, deny_empty: bool, rpm: Option<u32>, exact: HashSet<String>, suffixes: Vec<String>, site_hosts: Vec<String> }
    struct SecCache { hl: SnapCache<CompiledHl>, ip: SnapCache<CompiledIpRules>, flags: AtomicU64, rate: ShardedTokenBucket<IpAddr> }
    pub struct SecurityService { pool: PgPool, settings: OptSt, site_url: String, data_dir: String, lakehouse_path: String, hl_mu: AsyncMutex<()>, ip_mu: AsyncMutex<()>, cache: Arc<SecCache>, lockouts: Arc<RwLock<HashMap<String, LockEntry>>>, max_att: u32, att_win: Dur, lock_dur: Dur }
}
impl_opaque_debug!(SecurityService, site_url);

fn hl_ok(vary: bool) -> HlDec {
    HlDec {
        allowed: true,
        vary,
        ..Default::default()
    }
}
fn hl_no(m: &str) -> HlDec {
    HlDec {
        allowed: false,
        vary: true,
        code: "HOTLINK_FORBIDDEN".into(),
        message: m.into(),
    }
}
fn hl_if(ok: bool, m: &str) -> HlDec {
    if ok { hl_ok(true) } else { hl_no(m) }
}
fn ip_ok() -> IpDecision {
    IpDecision {
        allowed: true,
        ..Default::default()
    }
}

fn format_cidr_or_ip(raw: &str) -> Res<String> {
    let _ = IpNet::parse(raw).map_err(verr)?;
    let s = raw.trim();
    match s.split_once('/') {
        Some((ip_s, p_s)) => {
            let ip: IpAddr = ip_s.trim().parse().map_err(|_| verr("invalid CIDR IP"))?;
            let p: u8 = p_s
                .trim()
                .parse()
                .map_err(|_| verr("invalid CIDR prefix"))?;
            Ok(format!("{ip}/{p}"))
        }
        None => Ok(s
            .parse::<IpAddr>()
            .map_err(|_| verr("invalid IP"))?
            .to_string()),
    }
}

impl CompiledIpRules {
    pub fn from_rules(rules: &[IpRule]) -> Self {
        let mut s = Self::default();
        for r in rules.iter().filter(|r| r.enabled) {
            let Ok(net) = IpNet::parse(&r.cidr_or_ip) else {
                continue;
            };
            let al = match r.list_type.as_str() {
                "allow" => true,
                "block" => false,
                _ => continue,
            };
            s.has_block |= !al;
            match (r.expires_at, al, net) {
                (Some(e), _, _) => s.exp.push((al, net, e)),
                (None, true, IpNet::V4 { net, mask, .. }) => s.allow_v4.push((net, mask)),
                (None, false, IpNet::V4 { net, mask, .. }) => s.block_v4.push((net, mask)),
                (None, _, IpNet::V6 { net, mask, .. }) => s.v6.push((al, net, mask)),
            }
        }
        s
    }
    #[inline]
    fn hit_perm(&self, al: bool, t: IpAddr) -> bool {
        match t {
            IpAddr::V4(a) => {
                let u = u32::from(a);
                let sl = if al { &self.allow_v4 } else { &self.block_v4 };
                sl.iter().any(|&(n, m)| (u & m) == n)
                    || (!self.v6.is_empty() && {
                        let u6 = u128::from(a.to_ipv6_mapped());
                        self.v6.iter().any(|&(x, n, m)| x == al && (u6 & m) == n)
                    })
            }
            IpAddr::V6(a) => {
                let u = u128::from(a);
                self.v6.iter().any(|&(x, n, m)| x == al && (u & m) == n)
            }
        }
    }
    #[inline]
    pub fn is_blocked(&self, ip: IpAddr, now: Ts) -> bool {
        ret_if!(!self.has_block, false);
        let t = canonical_ip(ip);
        let eh = |al| {
            self.exp
                .iter()
                .any(|&(a, n, e)| a == al && e > now && n.contains(t))
        };
        ret_if!(self.hit_perm(true, t) || eh(true), false);
        self.hit_perm(false, t) || eh(false)
    }
    #[inline]
    pub fn is_blocked_fast(&self, ip: IpAddr) -> bool {
        ret_if!(!self.has_block, false);
        if self.exp.is_empty() {
            let t = canonical_ip(ip);
            return !self.hit_perm(true, t) && self.hit_perm(false, t);
        }
        self.is_blocked(ip, Utc::now())
    }
}

#[inline]
pub fn extract_referer_host_fast(raw: &str) -> Option<Cow<'_, str>> {
    let (sc, rest) = raw.split_once("://")?;
    ret_if!(
        !(sc.eq_ignore_ascii_case("https") || sc.eq_ignore_ascii_case("http")),
        None
    );
    let auth = rest.split(['/', '?', '#']).next().unwrap_or(rest);
    ret_if!(auth.is_empty() || auth.contains('@'), None);
    let h = if let Some(a) = auth.strip_prefix('[') {
        &a[..a.find(']')?]
    } else if let Some((h, p)) = auth.split_once(':') {
        ret_if!(!p.bytes().all(|b| b.is_ascii_digit()), None);
        h
    } else {
        auth
    };
    let t = h.trim().trim_end_matches('.');
    ret_if!(t.is_empty() || !t.is_ascii(), None);
    if t.bytes().any(|b| b.is_ascii_uppercase()) {
        Some(Cow::Owned(t.to_ascii_lowercase()))
    } else {
        Some(Cow::Borrowed(t))
    }
}

async fn read_hl_mode(st: &SettingsStore) -> String {
    let m = normalize_target(&st.get_string("security", "hotlink_mode", "off").await);
    if matches!(m.as_str(), "whitelist" | "blacklist") {
        m
    } else {
        "off".into()
    }
}

impl LockEntry {
    fn fresh(now: Instant) -> Self {
        Self {
            attempts: 0,
            in_flight: 0,
            win_at: now,
            until: None,
        }
    }
    fn reset_window_if_expired(&mut self, now: Instant, win: Dur) {
        let exp = self.until.is_some_and(|u| u <= now)
            || (self.until.is_none() && now.saturating_duration_since(self.win_at) > win);
        if exp {
            self.attempts = 0;
            self.win_at = now;
            self.until = None;
        }
    }
    fn status(&self, now: Instant, win: Dur) -> LockSt {
        let mut s = LockSt::default();
        match self.until {
            Some(u) if u > now => {
                (s.locked, s.attempts) = (true, self.attempts);
                s.retry_after_secs = u.saturating_duration_since(now).as_secs().max(1);
            }
            None if now.saturating_duration_since(self.win_at) <= win => s.attempts = self.attempts,
            _ => {}
        }
        s
    }
}

fn evict_lockouts_if_full(
    g: &mut HashMap<String, LockEntry>,
    key: &str,
    now: Instant,
    att_win: Dur,
) {
    if g.len() < MAX_LOCKOUT_ENTRIES || g.contains_key(key) {
        return;
    }
    g.retain(|_, e| {
        if e.in_flight > 0 {
            return true;
        }
        match e.until {
            Some(u) => u > now,
            None => now.saturating_duration_since(e.win_at) <= att_win,
        }
    });
    while g.len() >= MAX_LOCKOUT_ENTRIES {
        let victim = g
            .iter()
            .filter(|(_, e)| e.in_flight == 0 && e.until.is_none())
            .min_by_key(|(_, e)| e.win_at)
            .or_else(|| {
                g.iter()
                    .filter(|(_, e)| e.in_flight == 0)
                    .min_by_key(|(_, e)| e.until)
            })
            .map(|(k, _)| k.clone());
        match victim {
            Some(k) => {
                g.remove(&k);
            }
            None => break,
        }
    }
}

impl AuthAttemptGuard {
    pub fn succeed(mut self) {
        if !self.active {
            return;
        }
        self.active = false;
        let now = Instant::now();
        let mut g = write_rw(&self.lockouts);
        let remove = if let Some(e) = g.get_mut(&self.key) {
            e.in_flight = e.in_flight.saturating_sub(1);
            e.attempts = 0;
            e.until = None;
            e.win_at = now;
            e.in_flight == 0
        } else {
            false
        };
        if remove {
            g.remove(&self.key);
        }
    }

    pub fn fail(mut self) -> LockoutStatus {
        if !self.active {
            return LockSt::default();
        }
        self.active = false;
        let now = Instant::now();
        let mut g = write_rw(&self.lockouts);
        evict_lockouts_if_full(&mut g, &self.key, now, self.att_win);
        let e = g
            .entry(self.key.clone())
            .or_insert_with(|| LockEntry::fresh(now));
        e.in_flight = e.in_flight.saturating_sub(1);
        e.reset_window_if_expired(now, self.att_win);
        ret_if!(
            e.until.is_some_and(|u| u > now),
            e.status(now, self.att_win)
        );
        if e.attempts == 0 {
            e.win_at = now;
        }
        e.attempts = e.attempts.saturating_add(1);
        if e.attempts >= self.max_att {
            e.until = Some(now + self.lock_dur);
        }
        e.status(now, self.att_win)
    }

    pub fn release(mut self) {
        self.release_inner();
    }

    fn release_inner(&mut self) {
        if !self.active {
            return;
        }
        self.active = false;
        let mut g = write_rw(&self.lockouts);
        let remove = if let Some(e) = g.get_mut(&self.key) {
            e.in_flight = e.in_flight.saturating_sub(1);
            e.attempts == 0 && e.in_flight == 0 && e.until.is_none()
        } else {
            false
        };
        if remove {
            g.remove(&self.key);
        }
    }
}

impl Drop for AuthAttemptGuard {
    fn drop(&mut self) {
        self.release_inner();
    }
}

impl SecurityService {
    pub fn new(pool: PgPool, settings: OptSt, site: impl Into<String>) -> Self {
        let init_flags = if settings.is_some() {
            FLAG_IP_FILTER_ON
        } else {
            FLAG_DELIVERY_BYPASS
        };
        let cache = Arc::new(SecCache {
            hl: SnapCache::new(SEC_CACHE_TTL),
            ip: SnapCache::new(SEC_CACHE_TTL),
            flags: AtomicU64::new(init_flags),
            rate: ShardedTokenBucket::new(MAX_RATE_BUCKETS, Dur::from_secs(300)),
        });
        if let Some(ref st) = settings {
            let ca = Arc::clone(&cache);
            st.on_invalidate(move |k| {
                if k.starts_with("security:") || matches!(k, "site:url" | "" | "*") {
                    reset_flags(&ca.flags);
                    ca.hl.invalidate();
                    ca.ip.invalidate();
                    ca.rate.clear();
                }
            });
        }
        let d = Dur::from_secs(900);
        Self {
            pool,
            settings,
            site_url: trim_site_url(site),
            data_dir: "./data".into(),
            lakehouse_path: "/var/lib/lakehouse".into(),
            hl_mu: AsyncMutex::new(()),
            ip_mu: AsyncMutex::new(()),
            cache,
            lockouts: Arc::new(RwLock::new(HashMap::new())),
            max_att: 5,
            att_win: d,
            lock_dur: d,
        }
    }
    pub fn with_paths(
        mut self,
        data_dir: impl Into<String>,
        lakehouse_path: impl Into<String>,
    ) -> Self {
        self.data_dir = str_or(&data_dir.into(), "./data");
        self.lakehouse_path = str_or(&lakehouse_path.into(), "/var/lib/lakehouse");
        self
    }
    pub fn with_lockout_policy(mut self, max: u32, win: Dur, dur: Dur) -> Self {
        let s1 = Dur::from_secs(1);
        (self.max_att, self.att_win, self.lock_dur) = (max.max(1), win.max(s1), dur.max(s1));
        self
    }
    fn req_st(&self) -> Res<&SettingsStore> {
        self.settings
            .as_deref()
            .ok_or_else(|| AppError::internal("SETTINGS_UNAVAILABLE", "settings unavailable"))
    }
    async fn set_sec(&self, k: &str, v: &(impl Serialize + Sync)) -> Res {
        self.req_st()?.set("security", k, v, false).await?;
        Ok(())
    }
    async fn with_lk<F: FnOnce() -> Fut, Fut: Future<Output = Res<T>>, T>(
        &self,
        ip: bool,
        f: F,
    ) -> Res<T> {
        let (mu, k) = if ip {
            (&self.ip_mu, IP_LOCK_KEY)
        } else {
            (&self.hl_mu, HOTLINK_ADVISORY_LOCK_KEY)
        };
        let _g = mu.lock().await;
        with_advisory_lock_key(&self.pool, k, f).await
    }
    async fn load_vec<T: DeserializeOwned>(&self, key: &str, fresh: bool) -> Res<(Vec<T>, bool)> {
        let raw: Option<Value> = if fresh {
            sql!(opt_val Value; self.pool, SET_ONE, key)?
        } else if let Some(ref st) = self.settings {
            match st.get("security", key).await {
                Ok(v) => Some(v),
                Err(omi_core::config::ConfigError::SettingNotFound) => None,
                Err(e) => return Err(e.into()),
            }
        } else {
            return Ok((Vec::new(), false));
        };
        Ok(match raw.filter(|v| !v.is_null()) {
            Some(v) => (serde_json::from_value(v).unwrap_or_default(), true),
            None => (Vec::new(), false),
        })
    }
    async fn mutate_hl<T>(
        &self,
        id: &str,
        f: impl FnOnce(&mut [Vec<HlRule>; 2], usize, usize) -> Res<(usize, T)>,
    ) -> Res<T> {
        let id = id.trim().to_string();
        ensure!(!id.is_empty(), hl_nf());
        self.with_lk(false, || async move {
            let (mut ls, ks) = ([Vec::<HlRule>::new(), Vec::new()], &HL_KEYS[..]);
            for r in sql!(all self.pool, SET_ANY, ks)? {
                if let Some(i) = HL_KEYS.iter().position(|&k| k == r.get::<_, String>(0)) {
                    ls[i] = serde_json::from_value(r.get(1)).unwrap_or_default();
                }
            }
            let pos = |v: &Vec<HlRule>| v.iter().position(|r| r.id == id);
            let (si, sp) = ls
                .iter()
                .enumerate()
                .find_map(|(i, v)| pos(v).map(|p| (i, p)))
                .ok_or_else(hl_nf)?;
            let (di, out) = f(&mut ls, si, sp)?;
            if di != si {
                self.set_sec(HL_KEYS[si], &ls[si]).await?;
            }
            self.set_sec(HL_KEYS[di], &ls[di]).await?;
            Ok(out)
        })
        .await
    }
    async fn mutate_ip<T>(&self, f: impl FnOnce(&mut Vec<IpRule>) -> Res<T>) -> Res<T> {
        self.with_lk(true, || async move {
            let mut rs = self.load_vec::<IpRule>("ip_rules", true).await?.0;
            let out = f(&mut rs)?;
            self.set_sec("ip_rules", &rs).await?;
            Ok(out)
        })
        .await
    }

    pub async fn get_hotlink_config(&self) -> Res<HlCfg> {
        let (mode, allow_empty_referer) = match &self.settings {
            Some(s) => tokio::join!(
                read_hl_mode(s),
                s.get_bool("security", "allow_empty_referer", true)
            ),
            None => ("off".into(), true),
        };
        let (wl, bl) = tokio::try_join!(
            self.load_vec(HL_KEYS[0], false),
            self.load_vec(HL_KEYS[1], false)
        )?;
        Ok(HlCfg {
            mode,
            allow_empty_referer,
            whitelist: wl.0,
            blacklist: bl.0,
        })
    }
    pub async fn update_hotlink_config(&self, mode: &str, ae: Option<bool>) -> Res<HlCfg> {
        let m = normalize_target(mode);
        let ok = matches!(m.as_str(), "off" | "whitelist" | "blacklist");
        chk(ok, "mode must be off, whitelist, or blacklist")?;
        self.with_lk(false, || async {
            self.set_sec("hotlink_mode", &m).await?;
            if let Some(a) = ae {
                self.set_sec("allow_empty_referer", &a).await?;
            }
            self.get_hotlink_config().await
        })
        .await
    }
    pub async fn add_hotlink_rule(
        &self,
        lt: &str,
        dom: &str,
        note: &str,
        en: Option<bool>,
    ) -> Res<HlRule> {
        let (k, now) = (hotlink_key_for_list_type(lt)?, Utc::now());
        let r = HlRule {
            id: crypto::random_hex(12)?,
            domain: normalize_hotlink_domain(dom)?,
            note: note.trim().into(),
            enabled: en.unwrap_or(true),
            created_at: now,
            updated_at: now,
        };
        let rc = r.clone();
        self.with_lk(false, || async move {
            let mut rs = self.load_vec::<HlRule>(k, true).await?.0;
            ensure!(
                !rs.iter().any(|x| x.domain.eq_ignore_ascii_case(&rc.domain)),
                dup_dom()
            );
            rs.push(rc);
            self.set_sec(k, &rs).await?;
            Ok(())
        })
        .await?;
        Ok(r)
    }
    pub async fn update_hotlink_rule(
        &self,
        id: &str,
        lt: OptS<'_>,
        d: OptS<'_>,
        n: OptS<'_>,
        en: Option<bool>,
    ) -> Res<HlRule> {
        let (dov, nov) = (
            d.map(normalize_hotlink_domain).transpose()?,
            n.map(|s| s.trim().to_string()),
        );
        let dst = opt_trim(lt)
            .map(hotlink_key_for_list_type)
            .transpose()?
            .map(|k| usize::from(k == HL_KEYS[1]));
        self.mutate_hl(id, |ls, si, sp| {
            let mut f = ls[si][sp].clone();
            if let Some(d) = dov {
                f.domain = d;
            }
            if let Some(n) = nov {
                f.note = n;
            }
            if let Some(e) = en {
                f.enabled = e;
            }
            f.updated_at = Utc::now();
            let di = dst.unwrap_or(si);
            let dup = ls[di]
                .iter()
                .enumerate()
                .any(|(i, r)| (di != si || i != sp) && r.domain.eq_ignore_ascii_case(&f.domain));
            ensure!(!dup, dup_dom());
            if di == si {
                ls[di][sp] = f.clone();
            } else {
                ls[si].remove(sp);
                ls[di].push(f.clone());
            }
            Ok((di, f))
        })
        .await
    }
    pub async fn delete_hotlink_rule(&self, id: &str) -> Res {
        self.mutate_hl(id, |ls, si, sp| {
            ls[si].remove(sp);
            Ok((si, ()))
        })
        .await
    }

    async fn compiled_hl(&self) -> Arc<CompiledHl> {
        let Some(ref st) = self.settings else {
            return Arc::new(CompiledHl::default());
        };
        let raw_flags = self.cache.flags.load(Ordering::Acquire);
        let c = self
            .cache
            .hl
            .get_or_load(false, || async {
                let mut c = CompiledHl::default();
                let (m, ae, rl) = tokio::join!(
                    read_hl_mode(st),
                    st.get_bool("security", "allow_empty_referer", true),
                    st.get("security", "rate_limit_per_min")
                );
                (c.mode, c.deny_empty) = (m, !ae);
                c.rpm = rl.ok().and_then(|v| {
                    v.as_u64()
                        .or_else(|| v.as_i64().and_then(|x| u64::try_from(x).ok()))
                        .or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()))
                        .and_then(|n| u32::try_from(n).ok())
                        .filter(|&x| x >= 10)
                });
                if c.mode != "off" {
                    let k = HL_KEYS[usize::from(c.mode == "blacklist")];
                    let pats = match self.load_vec::<HlRule>(k, false).await {
                        Ok((rs, true)) => rs
                            .into_iter()
                            .filter(|r| r.enabled)
                            .map(|r| r.domain)
                            .collect(),
                        _ => st.get_string_slice("security", "hotlink_domains").await,
                    };
                    for raw in pats {
                        let lo = normalize_target(&raw);
                        let p = lo.trim_end_matches('.');
                        let p = p.strip_prefix("*.").unwrap_or(p);
                        if !p.is_empty() {
                            c.exact.insert(p.into());
                            c.suffixes.push(format!(".{p}"));
                        }
                    }
                    for u in [
                        st.get_string("site", "url", "").await,
                        self.site_url.clone(),
                    ] {
                        if let Ok(u) = Url::parse(u.trim())
                            && let Some(h) = u.host_str().filter(|h| !h.is_empty())
                        {
                            c.site_hosts.push(h.to_ascii_lowercase());
                        }
                    }
                }
                Ok::<_, std::convert::Infallible>(c)
            })
            .await
            .unwrap_or_else(|e| match e {});
        let bypass = (c.mode.is_empty() || c.mode == "off") && c.rpm.is_none();
        publish_flag(&self.cache.flags, raw_flags, FLAG_DELIVERY_BYPASS, bypass);
        c
    }

    fn eval_hl(c: &CompiledHl, raw_ref: &str, req_host: &str) -> HlDec {
        ret_if!(c.mode.is_empty() || c.mode == "off", hl_ok(false));
        let raw = raw_ref.trim();
        if raw.is_empty() {
            return hl_if(
                !c.deny_empty,
                "direct access without Referer is not allowed",
            );
        }
        let host = extract_referer_host_fast(raw)
            .or_else(|| {
                let h =
                    normalize_target(Url::parse(raw).ok()?.host_str()?.trim_matches(['[', ']']));
                Some(Cow::Owned(h.trim_end_matches('.').into()))
            })
            .unwrap_or(Cow::Borrowed(""));
        ret_if!(host.is_empty(), hl_no("invalid Referer header"));
        let hit = c.exact.contains(host.as_ref())
            || c.suffixes.iter().any(|s| host.ends_with(s.as_str()));
        if c.mode == "blacklist" {
            return hl_if(!hit, "hotlinking from this domain is blocked");
        }
        let rh = strip_host_port(req_host);
        let ok = hit
            || (!rh.is_empty() && host.eq_ignore_ascii_case(rh))
            || c.site_hosts.iter().any(|h| h == host.as_ref());
        hl_if(ok, "hotlinking from this domain is not permitted")
    }

    /// Fast lock-free check indicating whether delivery hotlink & rate-limit checks are both disabled.
    #[inline]
    pub fn is_delivery_fast_bypass(&self) -> bool {
        (self.cache.flags.load(Ordering::Acquire) & FLAG_DELIVERY_BYPASS) != 0
    }

    /// Fast lock-free check indicating whether any IP filter rules may be active.
    #[inline]
    pub fn is_ip_filter_enabled(&self) -> bool {
        (self.cache.flags.load(Ordering::Acquire) & FLAG_IP_FILTER_ON) != 0
    }

    pub async fn check_delivery_access(
        &self,
        ip: Option<IpAddr>,
        raw: &str,
        host: &str,
    ) -> DelivDec {
        let mut out = DelivDec {
            rate_limited: false,
            hotlink: hl_ok(false),
        };
        ret_if!(
            self.is_delivery_fast_bypass() || self.settings.is_none(),
            out
        );
        let c = self.compiled_hl().await;
        if let (Some(lim), Some(addr)) = (c.rpm, ip) {
            let burst = f64::from(lim);
            if !self.cache.rate.allow_ip(addr, burst, burst / 60.0) {
                out.rate_limited = true;
                return out;
            }
        }
        out.hotlink = Self::eval_hl(&c, raw, host);
        out
    }
    pub async fn check_hotlink_allowed(&self, raw: &str, host: &str) -> HlDec {
        self.check_delivery_access(None, raw, host).await.hotlink
    }

    pub async fn list_ip_rules(&self) -> Res<Vec<IpRule>> {
        Ok(self.load_vec("ip_rules", false).await?.0)
    }
    pub async fn add_ip_rule(
        &self,
        lt: &str,
        cidr: &str,
        note: &str,
        en: Option<bool>,
        exp: Option<Ts>,
    ) -> Res<IpRule> {
        let list_type = normalize_target(lt);
        chk(
            list_type == "allow" || list_type == "block",
            "list_type must be 'allow' or 'block'",
        )?;
        let cidr_or_ip = format_cidr_or_ip(cidr)?;
        let r = IpRule {
            id: crypto::random_hex(12)?,
            cidr_or_ip,
            list_type,
            note: note.trim().into(),
            enabled: en.unwrap_or(true),
            expires_at: exp,
            created_at: Utc::now(),
        };
        self.mutate_ip(|rs| {
            let dup = rs
                .iter()
                .any(|x| x.list_type == r.list_type && x.cidr_or_ip == r.cidr_or_ip);
            ensure!(
                !dup,
                AppError::conflict("DUPLICATE_IP_RULE", "IP rule already exists")
            );
            rs.push(r.clone());
            Ok(r)
        })
        .await
    }
    pub async fn delete_ip_rule(&self, id: &str) -> Res {
        let id = id.trim();
        ensure!(!id.is_empty(), ip_nf());
        self.mutate_ip(|rs| {
            rs.remove(rs.iter().position(|r| r.id == id).ok_or_else(ip_nf)?);
            Ok(())
        })
        .await
    }
    pub async fn check_ip_allowed_addr(&self, ip: IpAddr) -> IpDecision {
        ret_if!(
            !self.is_ip_filter_enabled() || self.settings.is_none(),
            ip_ok()
        );
        let raw_flags = self.cache.flags.load(Ordering::Acquire);
        let c = self
            .cache
            .ip
            .get_or_load(false, || async {
                let rs = self
                    .load_vec::<IpRule>("ip_rules", false)
                    .await
                    .map(|(r, _)| r)
                    .unwrap_or_default();
                Ok::<_, std::convert::Infallible>(CompiledIpRules::from_rules(&rs))
            })
            .await
            .unwrap_or_else(|e| match e {});
        publish_flag(&self.cache.flags, raw_flags, FLAG_IP_FILTER_ON, c.has_block);
        ret_if!(!c.is_blocked_fast(ip), ip_ok());
        IpDecision {
            allowed: false,
            code: "IP_BLOCKED".into(),
            message: "access from this IP address is blocked".into(),
        }
    }
    pub async fn check_ip_allowed(&self, ip_s: &str) -> IpDecision {
        match (self.settings.is_some(), ip_s.trim().parse::<IpAddr>()) {
            (true, Ok(ip)) => self.check_ip_allowed_addr(ip).await,
            _ => ip_ok(),
        }
    }

    pub fn try_begin_auth_attempt(&self, key: &str) -> Result<AuthAttemptGuard, LockoutStatus> {
        let now = Instant::now();
        let mut g = write_rw(&self.lockouts);
        if let Some(e) = g.get_mut(key) {
            e.reset_window_if_expired(now, self.att_win);
            if e.until.is_some_and(|u| u > now) {
                return Err(e.status(now, self.att_win));
            }
            if e.attempts.saturating_add(e.in_flight) >= self.max_att {
                return Err(LockSt {
                    locked: true,
                    attempts: e.attempts,
                    retry_after_secs: 1,
                });
            }
            if e.attempts == 0 && e.in_flight == 0 {
                e.win_at = now;
            }
            e.in_flight = e.in_flight.saturating_add(1);
        } else {
            evict_lockouts_if_full(&mut g, key, now, self.att_win);
            let mut e = LockEntry::fresh(now);
            e.in_flight = 1;
            g.insert(key.into(), e);
        }
        Ok(AuthAttemptGuard {
            lockouts: Arc::clone(&self.lockouts),
            key: key.into(),
            max_att: self.max_att,
            att_win: self.att_win,
            lock_dur: self.lock_dur,
            active: true,
        })
    }
    pub fn check_lockout(&self, key: &str) -> LockSt {
        let now = Instant::now();
        read_rw(&self.lockouts)
            .get(key)
            .map_or_else(LockSt::default, |e| e.status(now, self.att_win))
    }
    pub fn record_auth_failure(&self, key: &str) -> LockSt {
        let now = Instant::now();
        let mut g = write_rw(&self.lockouts);
        evict_lockouts_if_full(&mut g, key, now, self.att_win);
        let e = g.entry(key.into()).or_insert_with(|| LockEntry::fresh(now));
        e.reset_window_if_expired(now, self.att_win);
        ret_if!(
            e.until.is_some_and(|u| u > now),
            e.status(now, self.att_win)
        );
        if e.attempts == 0 {
            e.win_at = now;
        }
        e.attempts = e.attempts.saturating_add(1);
        if e.attempts >= self.max_att {
            e.until = Some(now + self.lock_dur);
        }
        e.status(now, self.att_win)
    }
    pub fn clear_auth_failures(&self, key: &str) {
        let now = Instant::now();
        let mut g = write_rw(&self.lockouts);
        let remove = if let Some(e) = g.get_mut(key) {
            e.attempts = 0;
            e.until = None;
            e.win_at = now;
            e.in_flight == 0
        } else {
            false
        };
        if remove {
            g.remove(key);
        }
    }
    pub async fn get_grouped_settings(&self) -> Res<BTreeMap<String, JMap>> {
        get_grouped_settings_db(&self.pool).await
    }
    pub async fn update_grouped_settings(&self, g: &str, v: &JMap) -> Res<(String, Vec<String>)> {
        let bases = omi_core::config::lakehouse_allowed_bases(&self.data_dir, &self.lakehouse_path);
        update_grouped_settings_db(self.req_st()?, g, v, false, &self.site_url, &bases).await
    }
    pub async fn update_group(&self, g: &str, v: &JMap) -> Res<(String, Vec<String>)> {
        let bases = omi_core::config::lakehouse_allowed_bases(&self.data_dir, &self.lakehouse_path);
        update_grouped_settings_db(self.req_st()?, g, v, true, &self.site_url, &bases).await
    }
}

pub fn hotlink_key_for_list_type(lt: &str) -> Res<&'static str> {
    match normalize_target(lt).as_str() {
        "whitelist" => Ok(HL_KEYS[0]),
        "blacklist" => Ok(HL_KEYS[1]),
        _ => Err(verr("list_type must be whitelist or blacklist")),
    }
}
pub fn normalize_hotlink_domain(raw: &str) -> Res<String> {
    let mut d = raw.trim().to_string();
    let bad_ws = d.chars().any(|c| matches!(c, ' ' | '\t' | '\r' | '\n'));
    chk(!d.is_empty() && !bad_ws, "invalid domain")?;
    if d.contains("://") {
        let u = Url::parse(&d).map_err(|_| verr("invalid domain URL"))?;
        let h = u
            .host_str()
            .filter(|h| !h.is_empty())
            .ok_or_else(|| verr("invalid domain URL"))?;
        d = h.trim_matches(['[', ']']).into();
    } else {
        if let Some(i) = d.find('/') {
            d.truncate(i);
        }
        d = strip_host_port(&d).into();
    }
    let lo = normalize_target(&d);
    let d = lo.trim_end_matches('.');
    let ok = !d.is_empty() && d.len() <= 253 && d != "*" && d != "*.*" && !d.contains("..");
    chk(ok, "invalid domain pattern")?;
    ensure!(
        d.parse::<IpAddr>().is_ok() || is_valid_host_pattern(d),
        verr(format!("invalid domain pattern {d:?}"))
    );
    Ok(d.into())
}
pub fn is_setting_secret_name(name: &str) -> bool {
    let ln = normalize_target(name);
    !(ln.ends_with("_url") || ln.ends_with("_enabled") || ln.ends_with("_provider"))
        && ["secret", "password", "token", "api_key", "private_key"]
            .iter()
            .any(|n| ln.contains(n))
}
