pub(crate) use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{Cursor, Seek, Write};
pub(crate) use std::path::{Path, PathBuf};
pub(crate) use std::sync::{Arc, RwLock};
pub(crate) use std::time::{Duration as Dur, Instant};

pub(crate) use chrono::{DateTime, Duration, Utc};
pub(crate) use omi_core::config::{SettingsStore, SnapCache};
pub(crate) use omi_core::crypto::{self, Cipher};
use omi_core::db::PgGenericClient as GenericClient;
pub(crate) use omi_core::db::{
    DbExt, PgPool, PgTx, SqlArgs, SqlParams, is_unique_violation, normalize_optional_uuid,
    paged_query_ok, pg_sqlstate, read_rw, write_rw,
};
pub use omi_core::db::{
    dedup_clean_ids, fnv1a_64, nil_if_empty, parse_optional_uuid, parse_uuid_or, truncate_utf8,
    with_advisory_lock, with_advisory_lock_key, with_advisory_lock_keys,
};
pub(crate) use omi_core::model::AppError;
pub(crate) use omi_core::net_util::{IpNet, ShardedTokenBucket, canonical_ip, strip_host_port};
pub(crate) use omi_core::{from_row, impl_opaque_debug};
use omi_storage::SECRET_MASK_SENTINEL;
pub use omi_svc_media::auth::normalize_target;
pub use omi_svc_media::common::resolve_base_url;
pub(crate) use omi_svc_media::common::{
    IdemCtx, chk, ierr, push_ilike, trim_url as trim_site_url, verr, xact_lock_key as xact_lock,
};
pub use omi_svc_media::factory::{map_driver_err, map_storage_err};
pub(crate) use omi_svc_media::{
    ensure, err_fns, priv_struct as data_structs, pub_dto, ret_if, row_get, sql, sql_consts,
    try_tx, with_opt, worker_handler,
};
pub(crate) use serde::{Deserialize, Serialize};
pub(crate) use serde_json::{Map, Value, json};
pub(crate) use tokio_postgres::Row;
pub(crate) use tokio_postgres::types::ToSql;
pub(crate) use uuid::Uuid;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

use crate::security::is_setting_secret_name;

pub type ServiceResult<T> = Result<T, AppError>;
pub(crate) type Res<T = ()> = ServiceResult<T>;
pub(crate) type Page<T> = Res<(Vec<T>, i64)>;
pub(crate) type JMap = Map<String, Value>;
pub(crate) type OptM = Option<JMap>;
pub(crate) type Ts = DateTime<Utc>;
pub(crate) type OptS<'a> = Option<&'a str>;
pub(crate) type OptSt = Option<Arc<SettingsStore>>;
pub(crate) type ErrFn = fn() -> AppError;
pub(crate) type ErrPair = (Option<ErrFn>, ErrFn);
pub(crate) type PageSpec = (&'static str, &'static str, &'static str);
pub(crate) type PageQ<'a> = (&'a str, &'a str, &'a str);
pub(crate) type UpsertSpec = (&'static str, &'static str, &'static str, bool);
type ZipW<'a> = ZipWriter<&'a mut Cursor<Vec<u8>>>;
type ZipO = SimpleFileOptions;

macro_rules! args { ($($a:expr),* $(,)?) => { &[$(&$a as &(dyn ToSql + Sync)),*] }; }
macro_rules! crud_fwd {
    ($get:ident => $tbl:literal, $cols:expr, $nf:expr, $scan:expr; $cre:ident, $upd:ident => $ups:ident($inp:ty) -> $ret:ty $(; $del:ident => $dtbl:literal)?) => {
        pub async fn $get(&self, id: &str) -> Res<$ret> {
            static SQL: ::std::sync::LazyLock<String> = ::std::sync::LazyLock::new(|| {
                format!(concat!("SELECT {} FROM ", $tbl, " WHERE id = $1"), $cols)
            });
            sql!(req_map self.pool, $nf, $scan, SQL.as_str(), parse_uuid_or(id, $nf)?)
        }
        pub async fn $cre(&self, inp: $inp) -> Res<$ret> { self.$ups(None, inp).await }
        pub async fn $upd(&self, id: &str, inp: $inp) -> Res<$ret> { self.$ups(Some(id), inp).await }
        $( pub async fn $del(&self, id: &str) -> Res {
            sql!(exec_req self.pool, $nf, concat!("DELETE FROM ", $dtbl, " WHERE id = $1"), parse_uuid_or(id, $nf)?)
        } )?
    };
    (self: $get:ident => $tbl:literal, $cols:expr, $nf:expr; $cre:ident, $upd:ident => $ups:ident($inp:ty) -> $ret:ty) => {
        pub async fn $get(&self, id: &str) -> Res<$ret> {
            static SQL: ::std::sync::LazyLock<String> = ::std::sync::LazyLock::new(|| {
                format!(concat!("SELECT {} FROM ", $tbl, " WHERE id = $1"), $cols)
            });
            sql!(req_map self.pool, $nf, |r| self.scan(r), SQL.as_str(), parse_uuid_or(id, $nf)?)
        }
        pub async fn $cre(&self, inp: $inp) -> Res<$ret> { self.$ups(None, inp).await }
        pub async fn $upd(&self, id: &str, inp: $inp) -> Res<$ret> { self.$ups(Some(id), inp).await }
    };
}
pub(crate) use {args, crud_fwd};

pub(crate) const IDEM_CONFLICT_MSG: &str =
    "Idempotency-Key was already used with a different request";

pub(crate) fn user_uuid(id: &str) -> Res<Uuid> {
    parse_uuid_or(id, AppError::user_not_found)
}
pub(crate) fn parse_uuids(ids: &[String]) -> Vec<Uuid> {
    ids.iter()
        .filter_map(|s| Uuid::parse_str(s.trim()).ok())
        .collect()
}
pub(crate) fn clean_uuids(ids: &[String], l: &str) -> Res<(Vec<String>, Vec<Uuid>)> {
    let c = dedup_clean_ids(ids);
    Ok((c.clone(), omi_core::db::parse_uuids(&c, l)?))
}
pub(crate) fn to_json_val(v: &impl Serialize) -> Res<Value> {
    serde_json::to_value(v).map_err(ierr("JSON_ERROR"))
}
pub(crate) fn opt_trim(s: OptS<'_>) -> OptS<'_> {
    s.map(str::trim).filter(|s| !s.is_empty())
}
pub(crate) fn redact_secret(s: &str) -> &'static str {
    if s.is_empty() { "" } else { "[REDACTED]" }
}
pub(crate) fn map_unique(e: tokio_postgres::Error, d: impl FnOnce() -> AppError) -> AppError {
    if is_unique_violation(&e) {
        d()
    } else {
        e.into()
    }
}
pub(crate) fn map_pg_err(
    e: tokio_postgres::Error,
    dup: fn() -> AppError,
    fk_msg: &str,
) -> AppError {
    match pg_sqlstate(&e) {
        Some("23505") => dup(),
        Some("23503") => AppError::unprocessable("FOREIGN_KEY_VIOLATION", fk_msg),
        Some("23514") => {
            AppError::unprocessable("CHECK_VIOLATION", "database constraint violation")
        }
        _ => e.into(),
    }
}
pub(crate) fn is_missing_relation_or_schema(e: &tokio_postgres::Error) -> bool {
    matches!(pg_sqlstate(e), Some("42P01" | "3F000"))
}
pub(crate) fn sub_lock_key(u: Uuid) -> i64 {
    fnv1a_64(format!("omi:sub_lifecycle:{u}").as_bytes()) as i64
}
pub(crate) fn default_path(raw: impl Into<PathBuf>, fb: &str) -> PathBuf {
    let p = raw.into();
    if p.as_os_str().is_empty() {
        fb.into()
    } else {
        p
    }
}

pub(crate) async fn upsert_by_id(
    c: &impl GenericClient,
    id: Option<Uuid>,
    s: UpsertSpec,
    v: SqlArgs<'_>,
    e: ErrPair,
) -> Res<Row> {
    let ((tbl, cols, ret, touch), (dup, nf)) = (s, e);
    let me = |err: tokio_postgres::Error| match dup {
        Some(d) => map_pg_err(err, d, "referenced record does not exist"),
        None => match pg_sqlstate(&err) {
            Some("23503") => {
                AppError::unprocessable("FOREIGN_KEY_VIOLATION", "referenced record does not exist")
            }
            Some("23514") => {
                AppError::unprocessable("CHECK_VIOLATION", "database constraint violation")
            }
            _ => err.into(),
        },
    };
    let Some(pk) = id else {
        let ph: Vec<_> = (1..=v.len()).map(|i| format!("${i}")).collect();
        let q = format!(
            "INSERT INTO {tbl} ({cols}) VALUES ({}) RETURNING {ret}",
            ph.join(",")
        );
        return c.query_one(&q, v).await.map_err(me);
    };
    let sets: Vec<_> = cols
        .split(',')
        .enumerate()
        .map(|(i, x)| format!("{}=${}", x.trim(), i + 1))
        .collect();
    let ts = if touch { ", updated_at=now()" } else { "" };
    let q = format!(
        "UPDATE {tbl} SET {}{ts} WHERE id=${} RETURNING {ret}",
        sets.join(", "),
        v.len() + 1
    );
    let mut p = Vec::with_capacity(v.len() + 1);
    p.extend_from_slice(v);
    p.push(&pk);
    c.query_opt(&q, &p).await.map_err(me)?.ok_or_else(nf)
}
pub(crate) async fn pool_upsert(
    p: &PgPool,
    id: Option<Uuid>,
    s: UpsertSpec,
    v: SqlArgs<'_>,
    e: ErrPair,
) -> Res<Row> {
    upsert_by_id(&p.get().await?, id, s, v, e).await
}
pub(crate) async fn paged<T>(
    p: &PgPool,
    q: PageQ<'_>,
    sp: &mut SqlParams,
    pg: (i64, i64),
    f: impl FnMut(&Row) -> T,
) -> Page<T> {
    let fw = format!("{} {}", q.0, sp.where_sql());
    paged_query_ok(p, &fw, q.1, q.2, sp, pg.0, pg.1, 20, 100, f).await
}
pub(crate) fn build_zip(
    c: &'static str,
    f: impl FnOnce(&mut ZipW<'_>, ZipO) -> Res,
) -> Res<Vec<u8>> {
    let mut cur = Cursor::new(Vec::new());
    {
        let mut zw = ZipWriter::new(&mut cur);
        let o = ZipO::default().compression_method(CompressionMethod::Deflated);
        f(&mut zw, o)?;
        zw.finish().map_err(ierr(c))?;
    }
    Ok(cur.into_inner())
}
pub(crate) fn zip_add<W: Write + Seek>(
    zw: &mut ZipWriter<W>,
    o: ZipO,
    n: &str,
    d: &[u8],
    c: &'static str,
) -> Res {
    zw.start_file(n, o).map_err(ierr(c))?;
    zw.write_all(d).map_err(ierr(c))
}

sql_consts!(
    S_GROUPS = "general,appearance,auth,control,storage,security",
    S_ALL =
        "SELECT \"group\", name, payload, is_secret FROM settings ORDER BY \"group\" ASC, name ASC",
);

pub(crate) async fn get_grouped_settings_db(pool: &PgPool) -> Res<BTreeMap<String, JMap>> {
    let mut res: BTreeMap<_, _> = S_GROUPS
        .split(',')
        .map(|k| (k.into(), JMap::new()))
        .collect();
    for r in sql!(all pool, S_ALL)? {
        let (g, n, mut v, sec): (String, String, Value, bool) =
            (r.get(0), r.get(1), r.get(2), r.get(3));
        if n == "enable_lsky_v1_compat" {
            continue;
        }
        let Some(b) = res.get_mut(if g == "site" { "general" } else { &g }) else {
            continue;
        };
        if (sec || is_setting_secret_name(&n)) && v.as_str().is_some_and(|s| !s.is_empty()) {
            v = Value::String(SECRET_MASK_SENTINEL.into());
        }
        if g != "site" || !b.contains_key(&n) {
            b.insert(n, v);
        }
    }
    Ok(res)
}

pub(crate) async fn update_grouped_settings_db(
    st: &SettingsStore,
    rg: &str,
    vs: &JMap,
    ext: bool,
    env_site_url: &str,
    lh_bases: &[PathBuf],
) -> Res<(String, Vec<String>)> {
    let raw = normalize_target(rg);
    let ok = S_GROUPS.split(',').any(|g| g == raw) || raw == "site";
    let bad = || AppError::unprocessable("INVALID_SETTINGS_GROUP", "unsupported settings group");
    ensure!(ok, bad());
    let grp = if raw == "site" { "general".into() } else { raw };
    chk(!vs.is_empty(), "values must not be empty")?;
    let mut keys = Vec::with_capacity(vs.len());
    let mut batch: Vec<(&str, &str, Value, bool)> = Vec::with_capacity(vs.len() * 2);
    let mut touched_site_url = false;
    let mut touched_media_url = false;
    let batch_site_url = if grp == "general" {
        vs.get("url")
            .or_else(|| ext.then(|| vs.get("site_url")).flatten())
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
    } else {
        None
    };
    for (rn, val) in vs {
        let n = rn.trim();
        if n.is_empty()
            || n.len() > 128
            || n == "enable_lsky_v1_compat"
            || val.as_str() == Some(SECRET_MASK_SENTINEL)
        {
            continue;
        }
        let sec = is_setting_secret_name(n);
        if n == "lakehouse_path"
            && let Some(raw_lh) = val.as_str()
            && !raw_lh.trim().is_empty()
        {
            omi_core::config::validate_lakehouse_path(raw_lh, lh_bases).map_err(verr)?;
        }
        if grp == "general" {
            match n {
                "logo" => {
                    if let Some(s) = val.as_str() {
                        crate::theme::validate_safe_href(s, "site.logo", false, verr)?;
                    }
                }
                "url" | "site_url" if n == "url" || ext => {
                    if let Some(s) = val.as_str()
                        && !s.trim().is_empty()
                    {
                        omi_core::config::validate_http_url_str(s)
                            .map_err(|m| verr(format!("invalid site.url: {m}")))?;
                    }
                }
                "media_url" => {
                    if let Some(s) = val.as_str()
                        && !s.trim().is_empty()
                    {
                        omi_core::config::validate_http_url_str(s)
                            .map_err(|m| verr(format!("invalid site.media_url: {m}")))?;
                        let eff_site = match batch_site_url {
                            Some(u) => u.to_string(),
                            None => resolve_base_url(Some(st), env_site_url).await,
                        };
                        if (!eff_site.is_empty()
                            && omi_core::config::same_http_origin(s, &eff_site))
                            || (!env_site_url.trim().is_empty()
                                && omi_core::config::same_http_origin(s, env_site_url))
                        {
                            return Err(verr(
                                "site.media_url must use a different origin from site.url",
                            ));
                        }
                    }
                }
                _ => {}
            }
        }
        if n == "icon_url"
            && let Some(s) = val.as_str()
            && !s.trim().is_empty()
        {
            crate::theme::validate_safe_href(s, "icon_url", false, verr)?;
        }
        let val_to_save = if grp == "appearance" && n == "footer_config" {
            if val.is_null() {
                Value::Null
            } else {
                let raw_fc: omi_core::model::FooterConfig = serde_json::from_value(val.clone())
                    .map_err(|_| verr("invalid appearance.footer_config payload"))?;
                let clean_fc = crate::theme::sanitize_footer_config(raw_fc)?;
                serde_json::to_value(&clean_fc)
                    .map_err(|_| verr("failed to serialize footer_config"))?
            }
        } else {
            val.clone()
        };
        batch.push((grp.as_str(), n, val_to_save.clone(), sec));
        let m = match (grp.as_str(), n) {
            ("general", "title" | "subtitle" | "logo" | "url" | "media_url" | "icp" | "footer") => {
                Some(("site", n, sec))
            }
            ("general", "description") if ext => Some(("site", n, sec)),
            ("general", "allow_guest_upload") => Some(("auth", "allow_guest_upload", false)),
            ("general", "site_name") if ext && !vs.contains_key("title") => {
                Some(("site", "title", false))
            }
            ("general", "site_url") if ext && !vs.contains_key("url") => {
                Some(("site", "url", false))
            }
            ("appearance", "footer_text") if ext => Some(("site", "footer", false)),
            ("auth", "allow_guest_upload") if ext => Some(("general", "allow_guest_upload", false)),
            _ => None,
        };
        if let Some((mg, mk, ms)) = m {
            if mg == "site" && mk == "url" {
                touched_site_url = true;
            } else if mg == "site" && mk == "media_url" {
                touched_media_url = true;
            }
            batch.push((mg, mk, val_to_save, ms));
        }
        keys.push(n.into());
    }
    if !batch.is_empty() {
        let notify_key = if grp == "security" {
            "security:batch".to_string()
        } else if touched_site_url {
            "site:url".to_string()
        } else if touched_media_url {
            "site:media_url".to_string()
        } else {
            format!("settings:{grp}")
        };
        let se = |_| AppError::internal("SETTINGS_SAVE_FAILED", "failed to save setting");
        st.set_many(&batch, &notify_key).await.map_err(se)?;
    }
    Ok((grp, keys))
}

pub fn str_or(s: &str, fb: &str) -> String {
    omi_core::db::str_or(s, fb).into()
}
pub fn generate_prefixed_no(pfx: &str, now: Ts, fmt: &str, n: usize) -> String {
    let fb = |_| format!("{:016x}", now.timestamp_nanos_opt().unwrap_or(0));
    let r = crypto::random_hex(n.max(1)).unwrap_or_else(fb);
    format!("{pfx}{}{}", now.format(fmt), r.to_ascii_uppercase())
}
pub fn decode_string_slice_json(raw: Option<&Value>) -> Vec<String> {
    raw.map(omi_svc_media::common::decode_string_slice_value)
        .unwrap_or_default()
}
pub fn decrypt_masked_options(c: Option<&Cipher>, e: &[u8], f: impl Fn(&JMap) -> JMap) -> OptM {
    Some(f(&c?.decrypt_json(e).ok()?))
}
pub async fn insert_notification_tx(c: &impl DbExt, u: Uuid, t: &str, d: &Value, at: Ts) -> Res {
    let p = if d.is_null() { json!({}) } else { d.clone() };
    let q = "INSERT INTO notifications_hot (user_id, type, data, created_at) VALUES ($1,$2,$3,$4)";
    c.q_exec(q, args!(u, t, p, at)).await?;
    Ok(())
}

/// Best-effort post-commit notification insert on an independent pool connection.
/// Never runs inside a financial/state-transition transaction, preventing PG 25P02 aborts.
pub async fn insert_notification_best_effort(pool: &PgPool, u: Uuid, t: &str, d: &Value, at: Ts) {
    if let Err(err) = omi_core::tiering::ensure_months(pool, at, &["notifications_hot"]).await {
        tracing::warn!(user_id = %u, kind = t, error = %err, "best-effort notification partition ensure failed");
    }
    if let Err(err) = insert_notification_tx(pool, u, t, d, at).await {
        tracing::warn!(user_id = %u, kind = t, error = %err, "best-effort notification insert failed");
    }
}
