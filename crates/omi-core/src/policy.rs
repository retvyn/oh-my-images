use std::collections::{BTreeSet, HashMap};
use std::fmt::Write;
use std::net::IpAddr;
use std::str::FromStr;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Datelike, Timelike, Utc};
use tokio_postgres::types::Json as PgJson;
use uuid::Uuid;

use crate::config::{SettingsStore, SnapCache};
use crate::crypto;
use crate::db::{DbExt, PgPool, str_or};
use crate::model::{
    AppError, Coupon, CouponDiscountType, Group, GroupOptions, RateLimits, default_group_options,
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
    let remaining_capacity = total.saturating_sub(used).max(0);
    debug_assert!(remaining_capacity >= 0);
    debug_assert!(used >= total || remaining_capacity > 0);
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
        remaining_capacity,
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

fn merge_limit_i64(a: i64, b: i64) -> i64 {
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
        max_photo_count: first.max_photo_count,
        monthly_traffic_bytes: first.monthly_traffic_bytes,
        ai_daily_limit: first.ai_daily_limit,
        ai_monthly_limit: first.ai_monthly_limit,
        keep_original: first.keep_original,
        recycle_bin_days: first.recycle_bin_days,
        tier: first.tier,
        allowed_domain_ids: Vec::new(),
    };
    for o in std::iter::once(first).chain(iter) {
        m.max_file_size_bytes = merge_limit_i64(m.max_file_size_bytes, o.max_file_size_bytes);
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
        m.max_photo_count = merge_limit_i64(m.max_photo_count, o.max_photo_count);
        m.monthly_traffic_bytes = merge_limit_i64(m.monthly_traffic_bytes, o.monthly_traffic_bytes);
        m.ai_daily_limit = merge_limit(m.ai_daily_limit, o.ai_daily_limit);
        m.ai_monthly_limit = merge_limit(m.ai_monthly_limit, o.ai_monthly_limit);
        m.keep_original |= o.keep_original;
        m.recycle_bin_days = m.recycle_bin_days.max(o.recycle_bin_days);
        m.tier = m.tier.max(o.tier);
        push_uniq(&mut m.allowed_domain_ids, &o.allowed_domain_ids);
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
    match CouponDiscountType::from_str(c.discount_type.as_str()) {
        Ok(CouponDiscountType::Fixed) => (c.discount_value.clamp(0, amt), None),
        Ok(CouponDiscountType::Percent) if (1..=99).contains(&c.discount_value) => (
            ((i128::from(amt) * i128::from(c.discount_value)) / 100).clamp(0, i128::from(amt))
                as i64,
            None,
        ),
        Ok(CouponDiscountType::Percent) => (0, Some("invalid coupon percentage".into())),
        Err(_) => (0, Some("invalid coupon discount type".into())),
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
    out.write_fmt(a).ok();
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
        out.drain(seg..seg + dots);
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
        unlim.max_file_size_bytes = 0;
        unlim.concurrent_upload_limit = 0;
        unlim.rate_limits = RateLimits {
            per_minute: 0,
            per_hour: 100,
            per_day: 0,
        };
        unlim.allowed_extensions.clear();
        let mut capped = default_group_options();
        capped.max_photo_count = 500;
        capped.monthly_traffic_bytes = 10 << 30;
        for pair in [[&unlim, &capped], [&capped, &unlim]] {
            let m = merge_iter(pair.into_iter());
            assert_eq!(m.max_file_size_bytes, 0);
            assert_eq!(m.concurrent_upload_limit, 0);
            assert_eq!(m.rate_limits.per_minute, 0);
            assert_eq!(m.rate_limits.per_hour, 200);
            assert_eq!(m.rate_limits.per_day, 0);
            assert_eq!(m.max_photo_count, 0);
            assert_eq!(m.monthly_traffic_bytes, 0);
            assert!(m.allowed_extensions.is_empty());
        }
    }

    #[test]
    fn coupon_percent_uses_i128_without_overflow() {
        let now = Utc::now();
        let c = Coupon {
            id: "c1".into(),
            code: "HALF".into(),
            discount_type: CouponDiscountType::Percent.as_str().into(),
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

    #[test]
    fn check_upload_limits_enforces_exact_boundaries() {
        let mut opts = default_group_options();
        opts.allowed_extensions = vec!["png".into(), "webp".into()];
        opts.max_file_size_bytes = 100;
        let mut pol = EffectivePolicy {
            primary_group_id: "g1".into(),
            group_ids: vec!["g1".into()],
            group_names: vec!["Default".into()],
            is_guest: false,
            options: opts,
            allowed_storage_ids: vec!["s1".into()],
            base_capacity: 200,
            bonus_capacity: 50,
            total_capacity: 250,
            used_capacity: 150,
            remaining_capacity: 100,
        };

        // Storage & extension allowlists
        assert!(matches!(
            pol.check_upload_limits("u1", "s2", "png", 10),
            Err(PolicyError::StorageNotAllowed)
        ));
        assert!(matches!(
            pol.check_upload_limits("u1", "s1", "exe", 10),
            Err(PolicyError::ExtensionNotAllowed(_))
        ));

        // Exact max_file_size_bytes and exact total_capacity boundaries must succeed
        assert!(pol.check_upload_limits("u1", "s1", ".PNG", 100).is_ok());
        assert!(matches!(
            pol.check_upload_limits("u1", "s1", "png", 101),
            Err(PolicyError::FileTooLarge {
                size: 101,
                max: 100
            })
        ));

        // Unlimited max_file_size_bytes (0) allows arbitrary size within quota
        pol.options.max_file_size_bytes = 0;
        assert!(pol.check_upload_limits("u1", "s1", "png", 100).is_ok());
        assert!(matches!(
            pol.check_upload_limits("u1", "s1", "png", 101),
            Err(PolicyError::QuotaExceeded)
        ));

        // Zero-byte check when already over quota must not fail QuotaExceeded
        pol.used_capacity = 300;
        assert!(pol.check_upload_limits("u1", "s1", "png", 0).is_ok());
        assert!(matches!(
            pol.check_upload_limits("u1", "s1", "png", 1),
            Err(PolicyError::QuotaExceeded)
        ));

        // Guest or empty uid skips user quota check
        assert!(pol.check_upload_limits("", "s1", "png", 50).is_ok());
        pol.is_guest = true;
        assert!(pol.check_upload_limits("u1", "s1", "png", 50).is_ok());
    }

    #[test]
    fn build_policy_and_merge_iter_cover_all_fields() {
        let mut o1 = default_group_options();
        o1.max_file_size_bytes = 100;
        o1.skip_image_handle = false;
        o1.delete_photos_on_expiry = true;
        o1.keep_original = false;
        o1.allow_rehandle = false;
        o1.allow_album_password = false;
        o1.handle_driver_id = "  ".into();
        o1.allowed_domain_ids = vec![" dom-a ".into(), "".into(), "dom-a".into()];
        o1.rehandle_driver_ids = vec!["rh-1".into()];
        o1.scan_driver_ids = vec!["sc-1".into(), "  ".into()];
        o1.allowed_extensions = vec!["PNG".into(), "   ".into(), "...".into()];

        let mut o2 = default_group_options();
        o2.max_file_size_bytes = 250;
        o2.skip_image_handle = true;
        o2.delete_photos_on_expiry = false;
        o2.keep_original = true;
        o2.allow_rehandle = true;
        o2.allow_album_password = true;
        o2.handle_driver_id = " drv-2 ".into();
        o2.allowed_domain_ids = vec!["dom-a".into(), "dom-b".into()];
        o2.rehandle_driver_ids = vec!["rh-1".into(), "rh-2".into()];
        o2.scan_driver_ids = vec!["sc-2".into()];
        o2.allowed_extensions = vec!["jpg".into(), "png".into()];

        let mut o3 = default_group_options();
        o3.handle_driver_id = "drv-3".into();
        o3.allowed_extensions = vec!["gif".into()];

        assert_eq!(merge_limit_i64(100, 250), 250);
        assert_eq!(merge_limit_i64(250, 100), 250);
        assert_eq!(merge_limit_i64(0, 250), 0);
        assert_eq!(merge_limit_i64(250, 0), 0);

        let g1: CachedGroup = (
            "g1".into(),
            "Basic".into(),
            Arc::new(o1.clone()),
            Arc::from(["s2".to_string(), "s1".to_string()]),
        );
        let g2: CachedGroup = (
            "g2".into(),
            "Pro".into(),
            Arc::new(o2.clone()),
            Arc::from(["s1".to_string(), "s3".to_string()]),
        );

        let single = build_policy(&[&g1], false, (100, 50, 30));
        assert_eq!(single.group_ids, vec!["g1"]);
        assert_eq!(single.allowed_storage_ids, vec!["s2", "s1"]);
        assert_eq!(single.total_capacity, 150);
        assert_eq!(single.remaining_capacity, 120);

        let multi = build_policy(&[&g1, &g2], false, (100, 50, 200));
        assert_eq!(multi.group_ids, vec!["g1", "g2"]);
        assert_eq!(multi.allowed_storage_ids, vec!["s1", "s2", "s3"]);
        assert_eq!(multi.remaining_capacity, 0);
        assert_eq!(multi.options.max_file_size_bytes, 250);
        assert!(multi.options.skip_image_handle);
        assert!(!multi.options.delete_photos_on_expiry);
        assert!(multi.options.keep_original);
        assert!(multi.options.allow_rehandle);
        assert!(multi.options.allow_album_password);
        assert_eq!(multi.options.handle_driver_id, "drv-2");
        assert_eq!(multi.options.allowed_domain_ids, vec!["dom-a", "dom-b"]);
        assert_eq!(multi.options.rehandle_driver_ids, vec!["rh-1", "rh-2"]);
        assert_eq!(multi.options.scan_driver_ids, vec!["sc-1", "sc-2"]);
        assert_eq!(multi.options.allowed_extensions, vec!["jpg", "png"]);

        // First non-empty handle_driver_id wins over subsequent groups
        let m3 = merge_iter([&o1, &o2, &o3].into_iter());
        assert_eq!(m3.handle_driver_id, "drv-2");

        // Once any group has empty extensions (all allowed), later restricted groups cannot re-restrict
        let mut unlim_ext = default_group_options();
        unlim_ext.allowed_extensions.clear();
        let m_unlim = merge_iter([&o1, &unlim_ext, &o3].into_iter());
        assert!(m_unlim.allowed_extensions.is_empty());

        // `merge_group_options` handles both empty slice and non-default groups
        let def = merge_group_options(&[]);
        assert_eq!(
            def.max_file_size_bytes,
            default_group_options().max_file_size_bytes
        );
        let now = Utc::now();
        let grp = |id: &str, options: GroupOptions| Group {
            id: id.into(),
            name: id.into(),
            intro: String::new(),
            is_default: false,
            is_guest: false,
            options,
            storage_ids: Vec::new(),
            created_at: now,
            updated_at: now,
        };
        let merged_groups = merge_group_options(&[grp("g1", o1), grp("g2", o2)]);
        assert_eq!(merged_groups.max_file_size_bytes, 250);
        assert_eq!(merged_groups.handle_driver_id, "drv-2");
    }

    #[test]
    fn compute_coupon_discount_boundaries_and_errors() {
        let now = DateTime::parse_from_rfc3339("2026-06-15T12:00:00Z")
            .expect("ts")
            .with_timezone(&Utc);
        let base_coupon = Coupon {
            id: "c1".into(),
            code: "SAVE".into(),
            discount_type: CouponDiscountType::Percent.as_str().into(),
            discount_value: 20,
            max_uses: Some(5),
            used_count: 4,
            applicable_plans: vec!["pro".into()],
            valid_from: Some(now),
            valid_until: Some(now),
            is_enabled: true,
            created_at: now,
        };

        // Exact valid_from == now, valid_until == now, used_count < max_uses succeeds
        assert_eq!(
            compute_coupon_discount(&base_coupon, "pro", 1000, now),
            (200, None)
        );

        // Before valid_from
        let before = now - chrono::Duration::seconds(1);
        assert!(
            compute_coupon_discount(&base_coupon, "pro", 1000, before)
                .1
                .is_some()
        );

        // After valid_until
        let after = now + chrono::Duration::seconds(1);
        assert!(
            compute_coupon_discount(&base_coupon, "pro", 1000, after)
                .1
                .is_some()
        );

        // Usage limit reached (used_count == max_uses)
        let mut maxed = base_coupon.clone();
        maxed.used_count = 5;
        assert!(
            compute_coupon_discount(&maxed, "pro", 1000, now)
                .1
                .is_some()
        );

        // Invalid percentage bounds (0 and 100 must fail, 1 and 99 succeed)
        let mut pct = base_coupon;
        pct.discount_value = 0;
        assert!(compute_coupon_discount(&pct, "pro", 1000, now).1.is_some());
        pct.discount_value = 100;
        assert!(compute_coupon_discount(&pct, "pro", 1000, now).1.is_some());
        pct.discount_value = 1;
        assert_eq!(compute_coupon_discount(&pct, "pro", 1000, now), (10, None));
        pct.discount_value = 99;
        assert_eq!(compute_coupon_discount(&pct, "pro", 1000, now), (990, None));
    }

    #[test]
    fn naming_rules_and_sanitization_cover_all_tokens_and_edge_cases() {
        assert!(naming_rule_uses_filename("{Y}/{filename}.{ext}"));
        assert!(!naming_rule_uses_filename("{Y}/{uniqid}.{ext}"));

        let now = DateTime::parse_from_rfc3339("2026-04-05T07:08:09Z")
            .expect("ts")
            .with_timezone(&Utc);
        let ctx = NamingContext {
            now: Some(now),
            md5: " 0123456789ABCDEF0123456789ABCDEF ".into(),
            sha256: "FEDCBA9876543210".into(),
            original_name: "dir/sub/My Photo (1).PNG".into(),
            user_id: "user_42".into(),
            ext: ".JPG".into(),
        };
        let rendered = render_naming_rule(
            "{Y}/{y}/{m}/{d}/{H}/{i}/{s}/{timestamp}/{md5}/{md5-16}/{sha256}/{filename}/{uid}/{unknown}.{ext}",
            &ctx,
        );
        assert_eq!(
            rendered,
            format!(
                "2026/26/04/05/07/08/09/{}/0123456789abcdef0123456789abcdef/0123456789abcdef/fedcba9876543210/My_Photo_1/user_42/unknown.jpg",
                now.timestamp()
            )
        );

        let uniq = render_naming_rule("{uniqid}.{ext}", &ctx);
        assert_eq!(uniq.len(), 16 + 4);
        assert!(uniq.ends_with(".jpg"));
        assert!(uniq[..16].bytes().all(|b| b.is_ascii_hexdigit()));

        let rnd16 = render_naming_rule("{str-random-16}.{ext}", &ctx);
        assert_eq!(rnd16.len(), 16 + 4);
        assert!(rnd16[..16].bytes().all(|b| b.is_ascii_hexdigit()));

        // sanitize_filename & sanitize_segment edge cases
        assert_eq!(sanitize_filename("dir/sub/My Photo (1).png"), "My_Photo_1");
        assert_eq!(sanitize_filename("dir/sub/"), "sub");
        assert_eq!(sanitize_filename(".hidden"), "hidden");
        assert_eq!(sanitize_filename("a.png"), "a");
        assert_eq!(sanitize_filename("..."), "file");
        assert_eq!(sanitize_filename(&"x".repeat(100)).len(), 80);
        assert_eq!(sanitize_segment("  -_foo bar-1_2._-  "), "foo_bar-1_2");
        assert_eq!(sanitize_segment("plain"), "plain");

        // sanitize_object_key edge cases (leading/trailing dots, traversal, segment offsets)
        assert_eq!(
            sanitize_object_key("../a/./..//b/.hidden/ab/...c/foo.../a-b_c.png", "png"),
            "a/b/hidden/ab/c/foo/a-b_c.png"
        );
        let fb = sanitize_object_key("../../...", "png");
        assert!(fb.ends_with(".png") && fb.len() == 20);
        assert_eq!(thumbnail_key("a/b.jpg", "WEBP"), "thumbs/a/b.jpg.webp");
    }
}
