use std::collections::{BTreeSet, HashMap};
use std::fmt::Write;
use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Datelike, Timelike, Utc};
use tokio_postgres::types::Json as PgJson;
use uuid::Uuid;

use crate::config::{SettingsStore, SnapCache};
use crate::crypto;
use crate::db::{DbExt, PgPool, str_or};
use crate::model::{
    AppError, COUPON_TYPE_FIXED, COUPON_TYPE_PERCENT, Coupon, Group, GroupOptions, RateLimits,
    default_group_options,
};

pub const DEFAULT_NAMING_RULE: &str = "{Y}/{m}/{d}/{uniqid}.{ext}";
const CATALOG_TTL: Duration = Duration::from_secs(60);

type Ts = DateTime<Utc>;
type Res<T = ()> = Result<T, PolicyError>;

crate::def_err! {
    pub enum PolicyError {
        #[error("policy: no active role group configured")] NoActiveGroup,
        #[error("policy: storage is not permitted for your role group")] StorageNotAllowed,
        #[error("policy: file extension is not allowed: .{0}")] ExtensionNotAllowed(String),
        #[error("policy: file exceeds maximum allowed size ({size} > {max})")] FileTooLarge { size: i64, max: i64 },
        #[error("policy: storage capacity quota exceeded")] QuotaExceeded,
        #[error("policy: upload rate limit exceeded: {window} limit ({limit}) reached")] RateLimitExceeded { window: String, limit: i32 },
        #[error("policy: {0}")] Other(String),
    }
    from_str: [deadpool_postgres::PoolError, tokio_postgres::Error, AppError];
    to_app(e): {
        PolicyError::StorageNotAllowed => Self::storage_not_allowed(),
        PolicyError::ExtensionNotAllowed(_) => Self::extension_not_allowed(e.to_string()),
        PolicyError::FileTooLarge { .. } => Self::file_too_large(),
        PolicyError::QuotaExceeded => Self::quota_exceeded(),
        PolicyError::RateLimitExceeded { .. } => Self::rate_limit_exceeded(e.to_string()),
        o => Self::internal("POLICY_ERROR", o.to_string()),
    }
}

crate::dto! {
    #[derive(Eq)] pub struct EffectivePolicy { primary_group_id: String, group_ids: Vec<String>, group_names: Vec<String>, is_guest: bool, options: GroupOptions, allowed_storage_ids: Vec<String>, base_capacity: i64, bonus_capacity: i64, total_capacity: i64, used_capacity: i64, remaining_capacity: i64, }
}

impl EffectivePolicy {
    /// Checks in-memory upload limits (storage allowlist, extension allowlist,
    /// `max_file_size_bytes`, and user `total_capacity`) without running rate-limit DB queries.
    pub fn check_upload_limits(&self, uid: &str, sid: &str, ext: &str, size: i64) -> Res {
        if !sid.is_empty() && !self.allowed_storage_ids.iter().any(|id| id == sid) {
            return Err(PolicyError::StorageNotAllowed);
        }
        if !ext.is_empty() {
            let (norm, allowed) = (sanitize_ext(ext), &self.options.allowed_extensions);
            if !allowed.is_empty() && !allowed.iter().any(|e| e == &norm) {
                return Err(PolicyError::ExtensionNotAllowed(norm));
            }
        }
        let max = self.options.max_file_size_bytes;
        if max > 0 && size > max {
            return Err(PolicyError::FileTooLarge { size, max });
        }
        let over = self.used_capacity.saturating_add(size) > self.total_capacity;
        if !self.is_guest && !uid.is_empty() && size > 0 && over {
            return Err(PolicyError::QuotaExceeded);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Default)]
pub struct NamingContext {
    pub now: Option<Ts>,
    pub md5: String,
    pub sha256: String,
    pub original_name: String,
    pub user_id: String,
    pub ext: String,
}

type CachedGroup = (String, String, Arc<GroupOptions>, Arc<[String]>);
type GroupMap = HashMap<Uuid, CachedGroup>;
type CatalogSnap = (GroupMap, Option<Uuid>, Option<Arc<EffectivePolicy>>);

#[derive(Clone)]
pub struct Evaluator {
    pool: PgPool,
    catalog: Arc<SnapCache<CatalogSnap>>,
}
crate::impl_opaque_debug!(Evaluator);

fn build_policy(
    res: &[&CachedGroup],
    is_guest: bool,
    (base, bonus, used): (i64, i64, i64),
) -> EffectivePolicy {
    let (options, allowed_storage_ids) = if res.len() == 1 {
        ((*res[0].2).clone(), res[0].3.to_vec())
    } else {
        let sids: BTreeSet<&str> = res
            .iter()
            .flat_map(|g| g.3.iter().map(String::as_str))
            .collect();
        (
            merge_iter(res.iter().map(|g| g.2.as_ref())),
            sids.into_iter().map(String::from).collect(),
        )
    };
    let total = base.saturating_add(bonus);
    EffectivePolicy {
        primary_group_id: res[0].0.clone(),
        group_ids: res.iter().map(|g| g.0.clone()).collect(),
        group_names: res.iter().map(|g| g.1.clone()).collect(),
        is_guest,
        options,
        allowed_storage_ids,
        base_capacity: base,
        bonus_capacity: bonus,
        total_capacity: total,
        used_capacity: used,
        remaining_capacity: (total - used).max(0),
    }
}

impl Evaluator {
    pub fn new(pool: PgPool) -> Self {
        Self {
            pool,
            catalog: Arc::new(SnapCache::new(CATALOG_TTL)),
        }
    }
    pub fn bind_settings(&self, settings: &SettingsStore) {
        let eval = self.clone();
        settings.on_invalidate(move |k| {
            if matches!(k, "" | "*") || k.starts_with("group:") || k.starts_with("storage:") {
                eval.invalidate();
            }
        });
    }
    pub fn invalidate(&self) {
        self.catalog.invalidate();
    }

    async fn fetch_catalog(&self) -> Res<CatalogSnap> {
        const SQL: &str = "SELECT g.id, g.name, g.options, g.is_default, g.is_guest, \
            COALESCE((SELECT ARRAY_AGG(gs.storage_id::text ORDER BY gs.storage_id::text ASC) FROM group_storages gs JOIN storages s ON s.id=gs.storage_id WHERE gs.group_id=g.id AND s.is_enabled=true), ARRAY[]::text[]) \
            FROM groups g ORDER BY g.created_at ASC";
        let rows = self.pool.q_all(SQL, &[]).await?;
        let mut groups = HashMap::with_capacity(rows.len());
        let (mut def_id, mut gst_id) = (None, None);
        for r in rows {
            let (id, name, is_d, is_g): (Uuid, String, bool, bool) =
                (r.get(0), r.get(1), r.get(3), r.get(4));
            let storages: Arc<[String]> = r.get::<_, Vec<String>>(5).into();
            if is_d && def_id.is_none() {
                def_id = Some(id);
            }
            if is_g && gst_id.is_none() {
                gst_id = Some(id);
            }
            let p = r
                .try_get::<_, Option<PgJson<GroupOptions>>>(2)
                .ok()
                .flatten()
                .map_or_else(default_group_options, |j| j.0);
            groups.insert(
                id,
                (
                    id.to_string(),
                    name,
                    Arc::new(merge_iter(std::iter::once(&p))),
                    storages,
                ),
            );
        }
        let guest_policy = gst_id
            .and_then(|gid| groups.get(&gid))
            .map(|g| Arc::new(build_policy(&[g], true, (0, 0, 0))));
        Ok((groups, def_id, guest_policy))
    }

    pub async fn resolve_for_user(&self, user_id: &str) -> Res<EffectivePolicy> {
        let uid = user_id.trim();
        if uid.is_empty() {
            let pol = self
                .catalog
                .with_or_load(false, || self.fetch_catalog(), |s| s.2.clone())
                .await?
                .ok_or(PolicyError::NoActiveGroup)?;
            return Ok((*pol).clone());
        }
        let user_uuid = Uuid::parse_str(uid)
            .map_err(|e| PolicyError::Other(format!("invalid user_id {uid:?}: {e}")))?;
        const SQL: &str = "SELECT u.base_capacity, u.used_capacity, \
            COALESCE((SELECT SUM(uc.capacity_bytes) FROM user_capacities uc WHERE uc.user_id=u.id AND uc.started_at<=now() AND (uc.expired_at IS NULL OR uc.expired_at>now())), 0)::bigint, \
            COALESCE((SELECT ARRAY_AGG(DISTINCT ug.group_id) FROM user_groups ug WHERE ug.user_id=u.id AND ug.started_at<=now() AND (ug.expired_at IS NULL OR ug.expired_at>now())), ARRAY[]::uuid[]) \
            FROM users u WHERE u.id = $1";
        let r = self.pool.q_one(SQL, &[&user_uuid]).await?;
        let (base, used, bonus): (i64, i64, i64) = (r.get(0), r.get(1), r.get(2));
        let gids: Vec<Uuid> = r.get(3);
        let mut snap = self
            .catalog
            .get_or_load(false, || self.fetch_catalog())
            .await?;
        let miss = gids.iter().any(|id| !snap.0.contains_key(id));
        if miss || (gids.is_empty() && snap.1.is_none()) {
            snap = self
                .catalog
                .get_or_load(true, || self.fetch_catalog())
                .await?;
        }
        let mut res: Vec<&CachedGroup> = gids.iter().filter_map(|id| snap.0.get(id)).collect();
        if res.is_empty() {
            let def = snap.1.as_ref().and_then(|id| snap.0.get(id));
            res.push(def.ok_or(PolicyError::NoActiveGroup)?);
        } else if res.len() > 1 {
            res.sort_by(|a, b| a.1.cmp(&b.1));
        }
        Ok(build_policy(&res, false, (base, bonus, used)))
    }

    pub async fn check_upload_allowed(
        &self,
        pol: &EffectivePolicy,
        uid: &str,
        ip: &str,
        sid: &str,
        ext: &str,
        size: i64,
    ) -> Res {
        pol.check_upload_limits(uid, sid, ext, size)?;
        let rl = &pol.options.rate_limits;
        if rl.per_minute > 0 || rl.per_hour > 0 || rl.per_day > 0 {
            check_rates(&self.pool, uid, ip, rl).await?;
        }
        Ok(())
    }
}

async fn check_rates(pool: &PgPool, uid: &str, ip: &str, lim: &RateLimits) -> Res {
    const U: &str = "SELECT COUNT(*) FILTER (WHERE created_at>=now()-interval '1 minute'), COUNT(*) FILTER (WHERE created_at>=now()-interval '1 hour'), COUNT(*) FILTER (WHERE created_at>=now()-interval '24 hours') FROM photo_routes WHERE user_id=$1 AND created_at>=now()-interval '24 hours'";
    const G: &str = "SELECT COUNT(*) FILTER (WHERE created_at>=now()-interval '1 minute'), COUNT(*) FILTER (WHERE created_at>=now()-interval '1 hour'), COUNT(*) FILTER (WHERE created_at>=now()-interval '24 hours') FROM photo_details_hot WHERE user_id IS NULL AND upload_ip=$1 AND created_at>=now()-interval '24 hours'";
    let row = if !uid.is_empty() {
        let user_uuid = Uuid::parse_str(uid.trim())
            .map_err(|e| PolicyError::Other(format!("invalid user_id {uid:?}: {e}")))?;
        Some(pool.q_one(U, &[&user_uuid]).await?)
    } else if let Ok(addr) = ip.trim().parse::<IpAddr>() {
        Some(pool.q_one(G, &[&addr]).await?)
    } else {
        None
    };
    let (pm, ph, pd): (i64, i64, i64) = match row {
        Some(r) => (r.get(0), r.get(1), r.get(2)),
        None => (0, 0, 0),
    };
    let wins = [
        ("per-minute", pm, lim.per_minute),
        ("per-hour", ph, lim.per_hour),
        ("per-day", pd, lim.per_day),
    ];
    for (w, cur, max) in wins {
        if max > 0 && cur >= i64::from(max) {
            return Err(PolicyError::RateLimitExceeded {
                window: w.into(),
                limit: max,
            });
        }
    }
    Ok(())
}

fn push_uniq(dst: &mut Vec<String>, src: &[String]) {
    for s in src.iter().map(|s| s.trim()).filter(|s| !s.is_empty()) {
        if !dst.iter().any(|x| x == s) {
            dst.push(s.into());
        }
    }
}

fn merge_limit(a: i32, b: i32) -> i32 {
    if a <= 0 || b <= 0 { 0 } else { a.max(b) }
}

fn merge_iter<'a>(mut iter: impl Iterator<Item = &'a GroupOptions>) -> GroupOptions {
    let Some(first) = iter.next() else {
        return default_group_options();
    };
    let mut all_exts = false;
    let mut m = GroupOptions {
        max_file_size_bytes: first.max_file_size_bytes,
        concurrent_upload_limit: first.concurrent_upload_limit,
        allowed_extensions: Vec::with_capacity(first.allowed_extensions.len() + 4),
        rate_limits: first.rate_limits.clone(),
        allow_rehandle: first.allow_rehandle,
        allow_album_password: first.allow_album_password,
        skip_image_handle: first.skip_image_handle,
        delete_photos_on_expiry: first.delete_photos_on_expiry,
        expiry_retention_hours: first.expiry_retention_hours,
        handle_driver_id: String::new(),
        rehandle_driver_ids: Vec::new(),
        scan_driver_ids: Vec::new(),
    };
    for o in std::iter::once(first).chain(iter) {
        m.max_file_size_bytes = m.max_file_size_bytes.max(o.max_file_size_bytes);
        m.concurrent_upload_limit =
            merge_limit(m.concurrent_upload_limit, o.concurrent_upload_limit);
        m.rate_limits.per_minute = merge_limit(m.rate_limits.per_minute, o.rate_limits.per_minute);
        m.rate_limits.per_hour = merge_limit(m.rate_limits.per_hour, o.rate_limits.per_hour);
        m.rate_limits.per_day = merge_limit(m.rate_limits.per_day, o.rate_limits.per_day);
        m.allow_rehandle |= o.allow_rehandle;
        m.allow_album_password |= o.allow_album_password;
        m.skip_image_handle |= o.skip_image_handle;
        m.expiry_retention_hours = m.expiry_retention_hours.max(o.expiry_retention_hours);
        m.delete_photos_on_expiry &= o.delete_photos_on_expiry;
        if m.handle_driver_id.is_empty() && !o.handle_driver_id.trim().is_empty() {
            m.handle_driver_id = o.handle_driver_id.trim().into();
        }
        push_uniq(&mut m.rehandle_driver_ids, &o.rehandle_driver_ids);
        push_uniq(&mut m.scan_driver_ids, &o.scan_driver_ids);
        if !all_exts {
            let before = m.allowed_extensions.len();
            m.allowed_extensions.extend(
                o.allowed_extensions
                    .iter()
                    .map(|e| sanitize_ext(e))
                    .filter(|s| !s.is_empty()),
            );
            if m.allowed_extensions.len() == before {
                all_exts = true;
                m.allowed_extensions.clear();
            }
        }
    }
    m.allowed_extensions.sort_unstable();
    m.allowed_extensions.dedup();
    m
}

pub fn merge_group_options(groups: &[Group]) -> GroupOptions {
    merge_iter(groups.iter().map(|g| &g.options))
}

pub fn compute_coupon_discount(c: &Coupon, plan: &str, amt: i64, now: Ts) -> (i64, Option<String>) {
    let err = if !c.is_enabled {
        Some("coupon is disabled")
    } else if c.valid_from.is_some_and(|f| now < f) {
        Some("coupon is not yet valid")
    } else if c.valid_until.is_some_and(|u| now > u) {
        Some("coupon has expired")
    } else if c.max_uses.is_some_and(|m| c.used_count >= m) {
        Some("coupon usage limit reached")
    } else if !c.applicable_plans.is_empty() && !c.applicable_plans.iter().any(|p| p == plan) {
        Some("coupon is not applicable to this plan")
    } else {
        None
    };
    if let Some(m) = err {
        return (0, Some(m.into()));
    }
    if amt <= 0 {
        return (0, None);
    }
    match c.discount_type.as_str() {
        COUPON_TYPE_FIXED => (c.discount_value.clamp(0, amt), None),
        COUPON_TYPE_PERCENT if (1..=99).contains(&c.discount_value) => (
            ((i128::from(amt) * i128::from(c.discount_value)) / 100).clamp(0, i128::from(amt))
                as i64,
            None,
        ),
        COUPON_TYPE_PERCENT => (0, Some("invalid coupon percentage".into())),
        _ => (0, Some("invalid coupon discount type".into())),
    }
}

fn push_lo(out: &mut String, s: &str, lim: usize) {
    let it = s
        .trim()
        .bytes()
        .take(lim)
        .map(|b| b.to_ascii_lowercase() as char);
    out.extend(it);
}
fn wf(out: &mut String, a: std::fmt::Arguments<'_>) {
    let _ = out.write_fmt(a);
}

pub fn naming_rule_uses_filename(rule: &str) -> bool {
    rule.contains("{filename}")
}

pub fn render_naming_rule(rule: &str, ctx: &NamingContext) -> String {
    let (rule, now) = (
        str_or(rule, DEFAULT_NAMING_RULE),
        ctx.now.unwrap_or_else(Utc::now),
    );
    let raw_ext = sanitize_ext(&ctx.ext);
    let ext = str_or(&raw_ext, "bin");
    let (mut out, mut rest) = (String::with_capacity(rule.len() + 32), rule);
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        rest = &rest[open..];
        let Some(end) = rest.find('}') else {
            out.push_str(rest);
            rest = "";
            break;
        };
        let tok = &rest[..=end];
        match tok {
            "{Y}" => wf(&mut out, format_args!("{:04}", now.year())),
            "{y}" => wf(&mut out, format_args!("{:02}", now.year().rem_euclid(100))),
            "{m}" => wf(&mut out, format_args!("{:02}", now.month())),
            "{d}" => wf(&mut out, format_args!("{:02}", now.day())),
            "{H}" => wf(&mut out, format_args!("{:02}", now.hour())),
            "{i}" => wf(&mut out, format_args!("{:02}", now.minute())),
            "{s}" => wf(&mut out, format_args!("{:02}", now.second())),
            "{timestamp}" => wf(&mut out, format_args!("{}", now.timestamp())),
            "{uniqid}" | "{str-random-16}" => crypto::push_random_hex(&mut out, 8),
            "{ext}" => out.push_str(ext),
            "{md5}" => push_lo(&mut out, &ctx.md5, usize::MAX),
            "{md5-16}" => push_lo(&mut out, &ctx.md5, 16),
            "{sha256}" => push_lo(&mut out, &ctx.sha256, usize::MAX),
            "{filename}" => out.push_str(&sanitize_filename(&ctx.original_name)),
            "{uid}" => out.push_str(str_or(&sanitize_segment(&ctx.user_id), "guest")),
            _ => {
                out.push('{');
                rest = &rest[1..];
                continue;
            }
        }
        rest = &rest[tok.len()..];
    }
    out.push_str(rest);
    sanitize_object_key(&out, ext)
}

#[inline]
pub fn sanitize_ext(ext: &str) -> String {
    ext.bytes()
        .filter(u8::is_ascii_alphanumeric)
        .map(|b| b.to_ascii_lowercase() as char)
        .collect()
}

pub fn sanitize_filename(name: &str) -> String {
    let t = name.trim();
    let base = t.rsplit(['/', '\\']).find(|s| !s.is_empty()).unwrap_or(t);
    let stem = base
        .rfind('.')
        .filter(|&i| i > 0)
        .map_or(base, |i| &base[..i]);
    let mut s = sanitize_segment(stem);
    if matches!(s.as_str(), "" | "." | "..") {
        return "file".into();
    }
    s.truncate(80);
    s
}

fn sanitize_segment(s: &str) -> String {
    let out: String = s
        .trim()
        .chars()
        .filter_map(|c| match c {
            c if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') => Some(c),
            ' ' => Some('_'),
            _ => None,
        })
        .collect();
    let t = out.trim_matches(['.', '_', '-']);
    if t.len() == out.len() { out } else { t.into() }
}

pub fn sanitize_object_key(raw: &str, fb_ext: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for part in raw
        .split(['/', '\\'])
        .map(str::trim)
        .filter(|p| !matches!(*p, "" | "." | ".."))
    {
        let start = out.len();
        if start > 0 {
            out.push('/');
        }
        let seg = out.len();
        out.extend(
            part.chars()
                .filter(|&c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')),
        );
        let dots = out[seg..].bytes().take_while(|&b| b == b'.').count();
        if dots > 0 {
            out.drain(seg..seg + dots);
        }
        while out.len() > seg && out.as_bytes()[out.len() - 1] == b'.' {
            out.pop();
        }
        if matches!(&out[seg..], "" | "..") {
            out.truncate(start);
        }
    }
    if out.is_empty() {
        crypto::push_random_hex(&mut out, 8);
        out.push('.');
        out.push_str(str_or(fb_ext, "bin"));
    }
    out
}

pub fn thumbnail_key(object_key: &str, thumb_ext: &str) -> String {
    let (clean, ext) = (
        sanitize_object_key(object_key, "webp"),
        sanitize_ext(thumb_ext),
    );
    let ext = str_or(&ext, "webp");
    format!("thumbs/{clean}.{ext}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::RateLimits;

    #[test]
    fn merge_iter_preserves_unlimited_and_empty_extensions() {
        let mut unlim = default_group_options();
        unlim.concurrent_upload_limit = 0;
        unlim.rate_limits = RateLimits {
            per_minute: 0,
            per_hour: 100,
            per_day: 0,
        };
        unlim.allowed_extensions.clear();
        let capped = default_group_options();
        for pair in [[&unlim, &capped], [&capped, &unlim]] {
            let m = merge_iter(pair.into_iter());
            assert_eq!(m.concurrent_upload_limit, 0);
            assert_eq!(m.rate_limits.per_minute, 0);
            assert_eq!(m.rate_limits.per_hour, 200);
            assert_eq!(m.rate_limits.per_day, 0);
            assert!(m.allowed_extensions.is_empty());
        }
    }

    #[test]
    fn coupon_percent_uses_i128_without_overflow() {
        let now = Utc::now();
        let c = Coupon {
            id: "c1".into(),
            code: "HALF".into(),
            discount_type: COUPON_TYPE_PERCENT.into(),
            discount_value: 50,
            max_uses: None,
            used_count: 0,
            applicable_plans: Vec::new(),
            valid_from: None,
            valid_until: None,
            is_enabled: true,
            created_at: now,
        };
        let expected = ((i128::from(i64::MAX) * 50) / 100) as i64;
        assert_eq!(
            compute_coupon_discount(&c, "p", i64::MAX, now),
            (expected, None)
        );
    }
}
