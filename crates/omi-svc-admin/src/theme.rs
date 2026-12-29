use std::fs;
use std::io::{Cursor, Read};

use omi_core::model::{
    FooterColumn, FooterConfig, FooterContactItem, FooterLinkItem, HomeConfig, HomeFeatureItem,
    HomeShowcaseItem, Theme, ThemeLoginMethods, ThemePayload,
};
use zip::ZipArchive;

use crate::util::*;

pub const MAX_THEME_ZIP_FILES: usize = 200;
pub const MAX_THEME_ZIP_TOTAL_BYTES: u64 = 32 << 20;
pub const MAX_THEME_ZIP_FILE_BYTES: u64 = 8 << 20;

sql_consts!(
    THEME_LIST = "SELECT id, name, version, is_active, created_at, updated_at, payload FROM themes ORDER BY is_active DESC, CASE WHEN id = 'default' THEN 0 ELSE 1 END, created_at ASC",
    THEME_GET = "SELECT id, name, version, is_active, created_at, updated_at, payload FROM themes WHERE id = $1",
    THEME_INS = "INSERT INTO themes (id, name, version, payload, is_active, created_at, updated_at) VALUES ($1,$2,$3,$4,false,now(),now()) RETURNING id, name, version, is_active, created_at, updated_at, payload",
    THEME_UPD = "UPDATE themes SET name=$2, version=$3, payload=$4, updated_at=now() WHERE id=$1 RETURNING id, name, version, is_active, created_at, updated_at, payload",
    THEME_UPS = "INSERT INTO themes (id, name, version, payload, is_active, created_at, updated_at) VALUES ($1,$2,$3,$4,false,now(),now()) ON CONFLICT (id) DO UPDATE SET name=EXCLUDED.name, version=EXCLUDED.version, payload=EXCLUDED.payload, updated_at=now() RETURNING id, name, version, is_active, created_at, updated_at, payload",
    THEME_OFF = "UPDATE themes SET is_active = false WHERE is_active = true AND id <> $1",
    THEME_ON = "UPDATE themes SET is_active = true, updated_at = now() WHERE id = $1 RETURNING id, name, version, is_active, created_at, updated_at, payload",
);
const FORBIDDEN_CSS: &[&str] = &[
    "url(",
    "javascript:",
    "vbscript:",
    "@import",
    "expression(",
    "<script",
    "</style",
    "data:text/html",
];
const ALLOWED_EXTS: &[&str] = &[
    ".png", ".jpg", ".jpeg", ".webp", ".avif", ".mp4", ".webm", ".woff2", ".css",
];
const ALLOWED_HOME_LAYOUTS: &[&str] = &["", "minimal", "hero_only", "split"];
const ALLOWED_HOME_ICONS: &[&str] = &[
    "upload",
    "images",
    "folder",
    "share",
    "key",
    "hard-drive",
    "shield",
    "sparkles",
    "zap",
    "compass",
    "globe",
    "layers",
];
const FORBIDDEN_HOME_MARKDOWN: &[&str] = &[
    "<script",
    "</style",
    "javascript:",
    "vbscript:",
    "data:text/html",
];
const ALLOWED_FOOTER_LAYOUTS: &[&str] = &["", "compact", "columns"];
const ALLOWED_FOOTER_QR_MODES: &[&str] = &["", "none", "auto_site", "custom_image"];
const ALLOWED_FOOTER_CONTACT_ICONS: &[&str] =
    &["", "qq", "wechat", "mail", "phone", "globe", "message"];

pub fn is_valid_theme_id(s: &str) -> bool {
    let b = s.as_bytes();
    (1..=64).contains(&b.len())
        && (b[0].is_ascii_lowercase() || b[0].is_ascii_digit())
        && b[1..]
            .iter()
            .all(|&c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_' || c == b'-')
}
fn is_valid_css_var_key(s: &str) -> bool {
    let Some(tail) = s.strip_prefix("--omi-") else {
        return false;
    };
    let b = tail.as_bytes();
    (1..=58).contains(&b.len())
        && b.iter()
            .all(|&c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
}
/// Single-pass O(N) `/* ... */` comment stripper (also collapses nested boundary pairs like `//*a*/*b*/`).
fn strip_css_comments(raw: &str) -> String {
    let b = raw.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0usize;
    while i < b.len() {
        if i + 1 < b.len()
            && b[i] == b'/'
            && b[i + 1] == b'*'
            && let Some(rel) = b[i + 2..].windows(2).position(|w| w == b"*/")
        {
            i += 2 + rel + 2;
            while out.last() == Some(&b'/')
                && b.get(i) == Some(&b'*')
                && let Some(nrel) = b[i + 1..].windows(2).position(|w| w == b"*/")
            {
                out.pop();
                i += 1 + nrel + 2;
            }
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned())
}

err_fns!(theme_nf => AppError::theme_not_found("theme not found"));
fn chk_th(ok: bool, msg: impl Into<String>) -> Res {
    if ok {
        Ok(())
    } else {
        Err(AppError::unsafe_theme(msg))
    }
}
fn th_err<E: std::fmt::Display>(ctx: &str) -> impl FnOnce(E) -> AppError + '_ {
    move |e| AppError::unsafe_theme(format!("{ctx}: {e}"))
}

pub_dto! { #[derive(Default)] #[serde(default)] pub struct ThemeUpsertInput { pub id: String, pub name: String, pub version: String, pub payload: ThemePayload } }
data_structs! {
    #[derive(Debug, Clone)] pub struct ValidatedThemeEntry { pub rel_path: String, pub data: Vec<u8> }
    #[derive(Debug, Clone)] pub struct ValidatedThemeArchive { pub id: String, pub name: String, pub version: String, pub payload: ThemePayload, pub assets: Vec<ValidatedThemeEntry> }
    #[derive(Default, Deserialize)] #[serde(default)] struct ThemeManifest { id: String, name: String, version: String, payload: ThemePayload, title: String, subtitle: String, background_url: String, css_vars: BTreeMap<String, String>, login_methods: ThemeLoginMethods, home: HomeConfig }
    #[derive(Clone)] pub struct ThemeService { pool: PgPool, data_dir: PathBuf, settings: OptSt }
}
impl_opaque_debug!(ThemeService, data_dir);

impl ThemeService {
    pub fn new(pool: PgPool, dir: impl Into<PathBuf>) -> Self {
        Self {
            pool,
            data_dir: default_path(dir, "./data"),
            settings: None,
        }
    }
    with_opt!(with_settings(settings: Arc<SettingsStore>));
    async fn notify(&self) {
        if let Some(ref st) = self.settings {
            st.notify("theme:active").await;
        }
    }
    pub async fn list_themes(&self) -> Res<Vec<Theme>> {
        sql!(map self.pool, scan_theme, THEME_LIST)
    }
    pub async fn get_theme(&self, id: &str) -> Res<Theme> {
        sql!(req_map self.pool, theme_nf, scan_theme, THEME_GET, id.trim())
    }
    pub async fn create_theme(&self, inp: ThemeUpsertInput) -> Res<Theme> {
        self.upsert_theme(None, inp).await
    }
    pub async fn update_theme(&self, id: &str, inp: ThemeUpsertInput) -> Res<Theme> {
        self.upsert_theme(Some(id), inp).await
    }

    async fn upsert_theme(&self, eid: OptS<'_>, inp: ThemeUpsertInput) -> Res<Theme> {
        let (id, nm, ver, is_new) = match eid {
            None => {
                let nm = inp.name.trim().to_string();
                let id = resolve_theme_id(&inp.id, &nm);
                let ok = is_valid_theme_id(&id) && !nm.is_empty() && nm.len() <= 100;
                chk(ok, "invalid theme id or name")?;
                (id, nm, str_or(&inp.version, "1.0.0"), true)
            }
            Some(tid) => {
                let ex = self.get_theme(tid).await?;
                (
                    ex.id,
                    str_or(&inp.name, &ex.name),
                    str_or(&inp.version, &ex.version),
                    false,
                )
            }
        };
        let pval = to_json_val(&sanitize_theme_payload(inp.payload)?)?;
        let row = if is_new {
            let dup = || AppError::theme_exists("theme id already exists");
            let c = self.pool.get().await?;
            let stmt = c.prepare_cached(THEME_INS).await?;
            c.query_one(&stmt, args!(id, nm, ver, pval))
                .await
                .map_err(|e| map_unique(e, dup))?
        } else {
            let r = sql!(req self.pool, theme_nf, THEME_UPD, id, nm, ver, pval)?;
            self.notify().await;
            r
        };
        Ok(scan_theme(&row))
    }

    pub async fn activate_theme(&self, id: &str) -> Res<Theme> {
        let cid = id.trim();
        let row = try_tx!(self.pool, |tx| {
            sql!(req tx, theme_nf, "SELECT 1 FROM themes WHERE id = $1 FOR UPDATE", cid)?;
            sql!(exec tx, THEME_OFF, cid)?;
            sql!(req tx, theme_nf, THEME_ON, cid)
        })?;
        self.notify().await;
        Ok(scan_theme(&row))
    }

    pub async fn delete_theme(&self, id: &str) -> Res {
        let cid = id.trim();
        let prot = || AppError::theme_protected("cannot delete active or default theme");
        ensure!(
            cid != "default" && !self.get_theme(cid).await?.is_active,
            prot()
        );
        sql!(exec_req self.pool, prot, "DELETE FROM themes WHERE id = $1 AND is_active = false", cid)?;
        tokio::fs::remove_dir_all(self.data_dir.join("themes").join(cid))
            .await
            .ok();
        self.notify().await;
        Ok(())
    }

    pub async fn import_theme_zip(&self, allow: bool, zip_bytes: &[u8]) -> Res<Theme> {
        ensure!(
            allow,
            AppError::theme_import_disabled("theme ZIP import is disabled")
        );
        self.import_theme_zip_bytes(true, zip_bytes.to_vec()).await
    }

    pub async fn import_theme_zip_bytes(&self, allow: bool, raw_zip: Vec<u8>) -> Res<Theme> {
        ensure!(
            allow,
            AppError::theme_import_disabled("theme ZIP import is disabled")
        );
        let val = tokio::task::spawn_blocking(move || validate_theme_zip(&raw_zip))
            .await
            .map_err(ierr("THEME_IO_ERROR"))??;
        let lk = format!("omi:theme_import:{}", val.id);
        let theme = with_advisory_lock(&self.pool, &lk, || async move {
            let pv = to_json_val(&val.payload)?;
            let base = self.data_dir.join("themes");
            let tok = crypto::random_hex(6).unwrap_or_else(|_| "tmp".into());
            let root = base.join(&val.id);
            let tmp = base.join(format!(".tmp-{}-{tok}", val.id));
            let bak = base.join(format!(".bak-{}-{tok}", val.id));
            let assets = val.assets;
            let (root_w, tmp_w, bak_w) = (root.clone(), tmp.clone(), bak.clone());
            let had_bak = tokio::task::spawn_blocking(move || -> Res<bool> {
                let write_res = (|| -> Res {
                    fs::create_dir_all(&tmp_w).map_err(ierr("THEME_IO_ERROR"))?;
                    let abs = fs::canonicalize(&tmp_w).map_err(ierr("THEME_IO_ERROR"))?;
                    for a in &assets {
                        let dst = abs.join(Path::new(&a.rel_path));
                        chk_th(
                            dst.starts_with(&abs),
                            format!("path escapes ({})", a.rel_path),
                        )?;
                        if let Some(p) = dst.parent() {
                            fs::create_dir_all(p).map_err(ierr("THEME_IO_ERROR"))?;
                        }
                        fs::write(&dst, &a.data).map_err(ierr("THEME_IO_ERROR"))?;
                    }
                    Ok(())
                })();
                if let Err(err) = write_res {
                    fs::remove_dir_all(&tmp_w).ok();
                    return Err(err);
                }
                let had_prev = root_w.exists();
                if had_prev && let Err(err) = fs::rename(&root_w, &bak_w) {
                    fs::remove_dir_all(&tmp_w).ok();
                    return Err(ierr("THEME_IO_ERROR")(err));
                }
                if let Err(err) = fs::rename(&tmp_w, &root_w) {
                    if had_prev {
                        fs::rename(&bak_w, &root_w).ok();
                    }
                    fs::remove_dir_all(&tmp_w).ok();
                    return Err(ierr("THEME_IO_ERROR")(err));
                }
                Ok(had_prev)
            })
            .await
            .map_err(ierr("THEME_IO_ERROR"))??;

            match sql!(one self.pool, THEME_UPS, val.id, val.name, val.version, pv) {
                Ok(row) => {
                    if had_bak {
                        tokio::fs::remove_dir_all(&bak).await.ok();
                    }
                    Ok(scan_theme(&row))
                }
                Err(err) => {
                    tokio::task::spawn_blocking(move || {
                        fs::remove_dir_all(&root).ok();
                        if had_bak {
                            fs::rename(&bak, &root).ok();
                        }
                    })
                    .await
                    .ok();
                    Err(err)
                }
            }
        })
        .await?;
        self.notify().await;
        Ok(theme)
    }

    pub async fn export_theme_zip(&self, id: &str) -> Res<Vec<u8>> {
        let th = self.get_theme(id).await?;
        let b =
            json!({ "id": th.id, "name": th.name, "version": th.version, "payload": th.payload });
        let man = serde_json::to_vec_pretty(&b).map_err(ierr("JSON_ERROR"))?;
        let root = self.data_dir.join("themes").join(&th.id);
        let assets = th.payload.assets;
        tokio::task::spawn_blocking(move || {
            build_zip("THEME_EXPORT_ERROR", |zw, o| {
                zip_add(zw, o, "theme.json", &man, "THEME_EXPORT_ERROR")?;
                if root.is_dir()
                    && let Ok(abs) = fs::canonicalize(&root)
                {
                    for rel in &assets {
                        if validate_zip_entry_path(rel).is_ok()
                            && let Ok(c) = fs::canonicalize(abs.join(rel))
                            && c.starts_with(&abs)
                            && c.is_file()
                            && let Ok(bs) = fs::read(&c)
                        {
                            zip_add(zw, o, rel, &bs, "THEME_EXPORT_ERROR")?;
                        }
                    }
                }
                Ok(())
            })
        })
        .await
        .map_err(ierr("THEME_EXPORT_ERROR"))?
    }
}

pub fn validate_theme_payload(p: ThemePayload) -> Res<ThemePayload> {
    sanitize_theme_payload(p)
}

pub fn sanitize_theme_payload(p: ThemePayload) -> Res<ThemePayload> {
    let title = p.title.trim().to_string();
    let subtitle = p.subtitle.trim().to_string();
    let background_url = p.background_url.trim().to_string();
    let bad_s = |s: &str| s.to_ascii_lowercase().contains("<script");
    let ok = title.len() <= 200 && subtitle.len() <= 500 && !bad_s(&title) && !bad_s(&subtitle);
    chk_th(ok, "unsafe theme title/subtitle")?;
    if !background_url.is_empty() {
        validate_theme_url(&background_url)?;
    }
    let mut css_vars = BTreeMap::new();
    for (k, v) in p.css_vars {
        let (key, val) = (k.trim().to_string(), v.trim().to_string());
        chk_th(
            is_valid_css_var_key(&key),
            format!("bad css_vars key {key:?}"),
        )?;
        validate_css(&val, true).map_err(th_err(&format!("css_vars[{key:?}]")))?;
        css_vars.insert(key, val);
    }
    let (mut seen, mut lms) = (HashSet::new(), Vec::new());
    for m in p.login_methods.0 {
        let lm = normalize_target(&m);
        if !lm.is_empty() && lm.len() <= 32 && seen.insert(lm.clone()) {
            lms.push(lm);
        }
    }
    let mut assets = Vec::with_capacity(p.assets.len());
    for a in p.assets {
        let t = a.trim();
        if t.is_empty() {
            continue;
        }
        let has_bad_char = t.bytes().any(|b| b < 0x20 || b == 0x7f) || t.contains('\\');
        let has_trav = t.starts_with('/') || t.split('/').any(|s| s == ".." || s == ".");
        let base = t.rsplit('/').next().unwrap_or(t);
        let ext = base
            .rfind('.')
            .map(|x| base[x..].to_ascii_lowercase())
            .unwrap_or_default();
        chk_th(
            !has_bad_char && !has_trav && ALLOWED_EXTS.contains(&ext.as_str()),
            format!("forbidden theme asset path {t:?}"),
        )?;
        assets.push(t.to_string());
    }
    let home = sanitize_home_config(p.home)?;
    let login_methods = ThemeLoginMethods(lms);
    Ok(ThemePayload {
        title,
        subtitle,
        background_url,
        css_vars,
        login_methods,
        assets,
        home,
    })
}

fn validate_safe_text(
    raw: &str,
    max_chars: usize,
    label: &str,
    mk_err: fn(String) -> AppError,
) -> Res<String> {
    let s = raw.trim().to_string();
    let ok = s.chars().count() <= max_chars && !s.to_ascii_lowercase().contains("<script");
    ensure!(ok, mk_err(format!("unsafe or oversized {label}")));
    Ok(s)
}

pub(crate) fn validate_safe_href(
    raw: &str,
    label: &str,
    allow_mailto: bool,
    mk_err: fn(String) -> AppError,
) -> Res<String> {
    let s = raw.trim();
    if s.is_empty() {
        return Ok(String::new());
    }
    ensure!(s.len() <= 512, mk_err(format!("{label} exceeds 512 bytes")));
    ensure!(
        !s.chars()
            .any(|c| c.is_control() || c.is_whitespace() || c == '\\'),
        mk_err(format!("unsafe character in {label}"))
    );
    if s.starts_with('/') {
        ensure!(
            !s.starts_with("//"),
            mk_err(format!("protocol-relative {label} is forbidden"))
        );
        return Ok(s.to_string());
    }
    if allow_mailto && s.len() > 7 && s[..7].eq_ignore_ascii_case("mailto:") {
        let addr = &s[7..];
        let ok = !addr.is_empty()
            && addr.contains('@')
            && !addr.to_ascii_lowercase().contains("<script");
        ensure!(ok, mk_err(format!("invalid mailto in {label}")));
        return Ok(s.to_string());
    }
    let parsed = url::Url::parse(s)
        .map_err(|_| mk_err(format!("{label} must use /... or http(s)://...")))?;
    ensure!(
        matches!(parsed.scheme(), "http" | "https") && parsed.has_host(),
        mk_err(format!("{label} must use /... or http(s)://..."))
    );
    Ok(s.to_string())
}

fn validate_home_text(field: &str, raw: &str, max_chars: usize) -> Res<String> {
    validate_safe_text(
        raw,
        max_chars,
        &format!("home.{field}"),
        AppError::unsafe_theme,
    )
}

pub fn validate_home_link(raw: &str) -> Res<String> {
    validate_safe_href(raw, "home link", false, AppError::unsafe_theme)
}

fn validate_footer_text(field: &str, raw: &str, max_chars: usize) -> Res<String> {
    validate_safe_text(raw, max_chars, &format!("footer.{field}"), verr)
}

fn validate_footer_href(field: &str, raw: &str, allow_mailto: bool) -> Res<String> {
    validate_safe_href(raw, &format!("footer.{field}"), allow_mailto, verr)
}

pub fn sanitize_footer_config(f: FooterConfig) -> Res<FooterConfig> {
    let layout = f.layout.trim().to_string();
    ensure!(
        ALLOWED_FOOTER_LAYOUTS.contains(&layout.as_str()),
        verr(format!("unsupported footer.layout {layout:?}"))
    );
    let description = validate_footer_text("description", &f.description, 400)?;
    ensure!(
        f.columns.len() <= 4,
        verr("footer.columns exceeds maximum of 4")
    );
    let mut columns = Vec::with_capacity(f.columns.len());
    for (ci, col) in f.columns.into_iter().enumerate() {
        let title = validate_footer_text(&format!("columns[{ci}].title"), &col.title, 60)?;
        ensure!(
            col.links.len() <= 10,
            verr(format!("footer.columns[{ci}].links exceeds maximum of 10"))
        );
        let mut links = Vec::with_capacity(col.links.len());
        for (li, lnk) in col.links.into_iter().enumerate() {
            let label =
                validate_footer_text(&format!("columns[{ci}].links[{li}].label"), &lnk.label, 60)?;
            let href =
                validate_footer_href(&format!("columns[{ci}].links[{li}].href"), &lnk.href, false)?;
            if !label.is_empty() {
                links.push(FooterLinkItem { label, href });
            }
        }
        if !title.is_empty() || !links.is_empty() {
            columns.push(FooterColumn { title, links });
        }
    }

    let contact_title = validate_footer_text("contact_title", &f.contact_title, 60)?;
    ensure!(
        f.contacts.len() <= 6,
        verr("footer.contacts exceeds maximum of 6")
    );
    let mut contacts = Vec::with_capacity(f.contacts.len());
    for (i, c) in f.contacts.into_iter().enumerate() {
        let icon = c.icon.trim().to_string();
        ensure!(
            ALLOWED_FOOTER_CONTACT_ICONS.contains(&icon.as_str()),
            verr(format!("unsupported footer.contacts[{i}].icon {icon:?}"))
        );
        let label = validate_footer_text(&format!("contacts[{i}].label"), &c.label, 40)?;
        let value = validate_footer_text(&format!("contacts[{i}].value"), &c.value, 120)?;
        let href = validate_footer_href(&format!("contacts[{i}].href"), &c.href, true)?;
        if !label.is_empty() || !value.is_empty() {
            contacts.push(FooterContactItem {
                icon,
                label,
                value,
                href,
            });
        }
    }

    let qr_mode = f.qr_mode.trim().to_string();
    ensure!(
        ALLOWED_FOOTER_QR_MODES.contains(&qr_mode.as_str()),
        verr(format!("unsupported footer.qr_mode {qr_mode:?}"))
    );
    let qr_image_url = validate_footer_href("qr_image_url", &f.qr_image_url, false)?;
    let qr_target_url = validate_footer_href("qr_target_url", &f.qr_target_url, false)?;
    ensure!(
        qr_target_url.len() <= 130,
        verr("footer.qr_target_url exceeds 130 bytes for QR encoding")
    );
    let qr_title = validate_footer_text("qr_title", &f.qr_title, 60)?;
    let qr_subtitle = validate_footer_text("qr_subtitle", &f.qr_subtitle, 80)?;

    Ok(FooterConfig {
        layout,
        description,
        columns,
        contact_title,
        contacts,
        qr_mode,
        qr_image_url,
        qr_target_url,
        qr_title,
        qr_subtitle,
    })
}

fn sanitize_home_config(h: HomeConfig) -> Res<HomeConfig> {
    let layout = h.layout.trim().to_string();
    chk_th(
        ALLOWED_HOME_LAYOUTS.contains(&layout.as_str()),
        format!("unsupported home.layout {layout:?}"),
    )?;
    let hero_title = validate_home_text("hero_title", &h.hero_title, 160)?;
    let hero_subtitle = validate_home_text("hero_subtitle", &h.hero_subtitle, 400)?;
    let primary_cta_label = validate_home_text("primary_cta_label", &h.primary_cta_label, 60)?;
    let primary_cta_href = validate_home_link(&h.primary_cta_href)?;
    let secondary_cta_label =
        validate_home_text("secondary_cta_label", &h.secondary_cta_label, 60)?;
    let secondary_cta_href = validate_home_link(&h.secondary_cta_href)?;
    let features_title = validate_home_text("features_title", &h.features_title, 120)?;
    let features_subtitle = validate_home_text("features_subtitle", &h.features_subtitle, 240)?;

    chk_th(
        h.features.len() <= 8,
        "home.features exceeds maximum of 8 items",
    )?;
    let mut features = Vec::with_capacity(h.features.len());
    for (idx, item) in h.features.into_iter().enumerate() {
        let title = validate_home_text(&format!("features[{idx}].title"), &item.title, 80)?;
        let desc = validate_home_text(&format!("features[{idx}].desc"), &item.desc, 240)?;
        let link = validate_home_link(&item.link)?;
        let icon = item.icon.trim().to_string();
        chk_th(
            icon.is_empty() || ALLOWED_HOME_ICONS.contains(&icon.as_str()),
            format!("unsupported home.features[{idx}].icon {icon:?}"),
        )?;
        features.push(HomeFeatureItem {
            title,
            desc,
            link,
            icon,
        });
    }

    chk_th(
        h.showcases.len() <= 4,
        "home.showcases exceeds maximum of 4 items",
    )?;
    let mut showcases = Vec::with_capacity(h.showcases.len());
    for (idx, sc) in h.showcases.into_iter().enumerate() {
        let title = validate_home_text(&format!("showcases[{idx}].title"), &sc.title, 120)?;
        let desc = validate_home_text(&format!("showcases[{idx}].desc"), &sc.desc, 400)?;
        let image_url = validate_home_link(&sc.image_url)?;
        chk_th(
            sc.points.len() <= 5,
            format!("home.showcases[{idx}].points exceeds maximum of 5 items"),
        )?;
        let mut points = Vec::with_capacity(sc.points.len());
        for (pi, pt) in sc.points.into_iter().enumerate() {
            let clean = validate_home_text(&format!("showcases[{idx}].points[{pi}]"), &pt, 160)?;
            if !clean.is_empty() {
                points.push(clean);
            }
        }
        if !title.is_empty() {
            showcases.push(HomeShowcaseItem {
                title,
                desc,
                points,
                image_url,
            });
        }
    }

    let closing_title = validate_home_text("closing_title", &h.closing_title, 120)?;
    let closing_desc = validate_home_text("closing_desc", &h.closing_desc, 240)?;

    let custom_markdown = h.custom_markdown.trim().to_string();
    chk_th(
        custom_markdown.len() <= 16_384,
        "home.custom_markdown exceeds 16384 bytes",
    )?;
    let md_cmp: String = custom_markdown
        .chars()
        .filter(|c| !c.is_control())
        .flat_map(char::to_lowercase)
        .collect();
    for bad in FORBIDDEN_HOME_MARKDOWN {
        chk_th(
            !md_cmp.contains(bad),
            format!("forbidden token {bad:?} in home.custom_markdown"),
        )?;
    }

    Ok(HomeConfig {
        layout,
        hero_title,
        hero_subtitle,
        primary_cta_label,
        primary_cta_href,
        secondary_cta_label,
        secondary_cta_href,
        show_logo: h.show_logo,
        show_recent_photos: h.show_recent_photos,
        show_features: h.show_features,
        features_title,
        features_subtitle,
        features,
        show_showcases: h.show_showcases,
        showcases,
        closing_title,
        closing_desc,
        custom_markdown,
    })
}

pub fn validate_theme_url(raw: &str) -> Res {
    let trimmed = raw.trim();
    chk_th(
        !trimmed.chars().any(|c| c.is_control() || c.is_whitespace()),
        "unsafe whitespace or control character in url",
    )?;
    let lo = normalize_target(trimmed);
    for bad in [";", "}", "\\"]
        .into_iter()
        .chain(FORBIDDEN_CSS.iter().copied())
    {
        chk_th(!lo.contains(bad), format!("unsafe url token {bad:?}"))?;
    }
    chk_th(
        !lo.starts_with("//") && !lo.starts_with("/\\"),
        "protocol-relative background_url is forbidden",
    )?;
    let ok = lo.starts_with("http://") || lo.starts_with("https://") || lo.starts_with('/');
    chk_th(ok, "background_url must be /... or http(s)")
}

pub fn validate_css(raw: &str, is_var: bool) -> Result<(), String> {
    let bad_v = is_var && (raw.len() > 512 || raw.contains([';', '{', '}', '\\']));
    ret_if!(bad_v, Err("forbidden CSS var value".into()));
    ret_if!(
        !is_var && raw.contains('\\'),
        Err("forbidden CSS backslash escape".into())
    );
    let s = strip_css_comments(raw);
    ret_if!(
        is_var && s.contains("/*"),
        Err("unclosed CSS comment in var value".into())
    );
    let cmp: String = s
        .chars()
        .filter(|c| !c.is_whitespace() && !c.is_control())
        .flat_map(char::to_lowercase)
        .collect();
    if let Some(bad) = FORBIDDEN_CSS.iter().find(|&&b| cmp.contains(b)) {
        return Err(format!("forbidden CSS construct {bad:?}"));
    }
    Ok(())
}

pub fn validate_zip_entry_path(raw: &str) -> Res {
    let b = raw.as_bytes();
    let drv = b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':';
    let ok = !raw.is_empty() && !raw.contains('\0') && !raw.starts_with(['/', '\\']) && !drv;
    chk_th(ok, format!("forbidden zip entry path ({raw})"))?;
    let no_dot = !raw.replace('\\', "/").split('/').any(|s| s == "..");
    chk_th(no_dot, format!("path traversal '..' forbidden ({raw})"))
}

pub fn validate_theme_zip(zip_bytes: &[u8]) -> Res<ValidatedThemeArchive> {
    chk_th(!zip_bytes.is_empty(), "zip archive is empty")?;
    ensure!(
        (zip_bytes.len() as u64) <= MAX_THEME_ZIP_TOTAL_BYTES,
        AppError::file_too_large()
    );
    let mut arc = ZipArchive::new(Cursor::new(zip_bytes)).map_err(th_err("invalid zip"))?;
    let count = arc.len();
    chk_th(
        count > 0 && count <= MAX_THEME_ZIP_FILES,
        "zip file count out of bounds",
    )?;
    let (mut manifest, mut assets, mut total) = (None, Vec::new(), 0u64);
    for i in 0..count {
        let entry = arc.by_index(i).map_err(th_err("open zip entry"))?;
        let raw_name = entry
            .name()
            .map_err(th_err("invalid zip entry name"))?
            .into_owned();
        validate_zip_entry_path(&raw_name)?;
        let enclosed = entry.enclosed_name().ok_or_else(|| {
            AppError::unsafe_theme(format!("forbidden zip entry path ({raw_name})"))
        })?;
        let ft = entry.unix_mode().map(|m| m & 0o170_000);
        chk_th(
            !entry.is_symlink() && ft != Some(0o120_000),
            "symlinks forbidden",
        )?;
        if entry.is_dir() || ft == Some(0o040_000) {
            continue;
        }
        chk_th(
            !ft.is_some_and(|t| t != 0 && t != 0o100_000),
            "non-regular file forbidden",
        )?;
        let parts: Vec<&str> = enclosed
            .components()
            .filter_map(|c| match c {
                std::path::Component::Normal(s) => s.to_str(),
                _ => None,
            })
            .filter(|s| !s.is_empty())
            .collect();
        chk_th(!parts.is_empty(), format!("invalid zip entry {raw_name:?}"))?;
        let rel = parts.join("/");
        chk_th(
            entry.size() <= MAX_THEME_ZIP_FILE_BYTES,
            "oversized zip entry",
        )?;
        let mut data = Vec::new();
        let lim = MAX_THEME_ZIP_FILE_BYTES + 1;
        entry
            .take(lim)
            .read_to_end(&mut data)
            .map_err(th_err("read entry"))?;
        let dlen = data.len() as u64;
        chk_th(dlen <= MAX_THEME_ZIP_FILE_BYTES, "entry exceeds limit")?;
        total = total.saturating_add(dlen);
        chk_th(
            total <= MAX_THEME_ZIP_TOTAL_BYTES,
            "archive exceeds total limit",
        )?;
        let base = rel.rsplit('/').next().unwrap_or(&rel);
        let is_man = base.eq_ignore_ascii_case("theme.json")
            && (rel == "theme.json" || rel.matches('/').count() == 1);
        if is_man {
            manifest = Some(data);
            continue;
        }
        let ext = base
            .rfind('.')
            .map(|x| base[x..].to_ascii_lowercase())
            .unwrap_or_default();
        chk_th(
            ALLOWED_EXTS.contains(&ext.as_str()),
            format!("forbidden asset {rel:?}"),
        )?;
        if ext == ".css" {
            let txt = String::from_utf8_lossy(&data);
            validate_css(&txt, false).map_err(th_err(&format!("unsafe CSS in {rel}")))?;
        } else {
            validate_theme_binary_asset(&rel, &ext, &data)?;
        }
        assets.push(ValidatedThemeEntry {
            rel_path: rel,
            data,
        });
    }
    let raw_m = manifest.ok_or_else(|| AppError::unsafe_theme("missing theme.json"))?;
    let m: ThemeManifest =
        serde_json::from_slice(&raw_m).map_err(th_err("malformed theme.json"))?;
    let mut p = m.payload;
    p.title = str_or(&p.title, &m.title);
    p.subtitle = str_or(&p.subtitle, &m.subtitle);
    p.background_url = str_or(&p.background_url, &m.background_url);
    if p.css_vars.is_empty() {
        p.css_vars = m.css_vars;
    }
    if p.login_methods.is_empty() {
        p.login_methods = m.login_methods;
    }
    if p.home.is_empty() {
        p.home = m.home;
    }
    p.assets.extend(assets.iter().map(|a| a.rel_path.clone()));
    let (name, version) = (m.name.trim().to_string(), str_or(&m.version, "1.0.0"));
    let id = resolve_theme_id(&m.id, &name);
    let ok = is_valid_theme_id(&id) && id != "default" && !name.is_empty() && name.len() <= 100;
    chk_th(ok, "invalid theme id or name")?;
    let payload = sanitize_theme_payload(p)?;
    Ok(ValidatedThemeArchive {
        id,
        name,
        version,
        payload,
        assets,
    })
}

fn is_mp4_brand(b: &[u8]) -> bool {
    matches!(
        b,
        b"isom"
            | b"iso2"
            | b"iso3"
            | b"iso4"
            | b"iso5"
            | b"iso6"
            | b"mp41"
            | b"mp42"
            | b"mp71"
            | b"avc1"
            | b"M4V "
            | b"M4A "
            | b"f4v "
            | b"dash"
            | b"MSNV"
            | b"qt  "
    )
}

fn validate_theme_binary_asset(rel: &str, ext: &str, data: &[u8]) -> Res {
    use omi_media::protocol::{DetectedFormat, probe_and_guard_image};
    let expected_img = match ext {
        ".png" => Some(DetectedFormat::Png),
        ".jpg" | ".jpeg" => Some(DetectedFormat::Jpeg),
        ".webp" => Some(DetectedFormat::WebP),
        ".avif" => Some(DetectedFormat::Avif),
        _ => None,
    };
    if let Some(want) = expected_img {
        let probe = probe_and_guard_image(data, omi_media::DEFAULT_MAX_PIXELS)
            .map_err(|_| AppError::unsafe_theme(format!("invalid image content in {rel}")))?;
        chk_th(
            probe.format == want,
            format!("image content does not match extension in {rel}"),
        )?;
        return Ok(());
    }
    let ok = match ext {
        ".woff2" => data.len() >= 48 && data.starts_with(b"wOF2"),
        ".mp4" => data.len() >= 12 && &data[4..8] == b"ftyp" && is_mp4_brand(&data[8..12]),
        ".webm" => {
            data.starts_with(&[0x1A, 0x45, 0xDF, 0xA3])
                && data[..data.len().min(64)].windows(4).any(|w| w == b"webm")
        }
        _ => false,
    };
    chk_th(
        ok,
        format!("asset content does not match extension in {rel}"),
    )
}

fn resolve_theme_id(raw_id: &str, name: &str) -> String {
    let t = normalize_target(raw_id);
    ret_if!(!t.is_empty(), t);
    let (mut out, mut dash) = (String::new(), false);
    for ch in normalize_target(name).chars() {
        if ch.is_ascii_lowercase() || ch.is_ascii_digit() {
            out.push(ch);
            dash = false;
        } else if !dash && !out.is_empty() {
            out.push('-');
            dash = true;
        }
    }
    let slug = out.trim_matches('-');
    if !slug.is_empty() {
        slug[..slug.len().min(48)].into()
    } else {
        format!(
            "theme-{}",
            crypto::random_hex(4).unwrap_or_else(|_| "00000000".into())
        )
    }
}
fn scan_theme(r: &Row) -> Theme {
    let payload = serde_json::from_value(r.get::<_, Value>(6)).unwrap_or_default();
    let mut t = from_row!(Theme, r, 0; id, name, version, is_active, created_at, updated_at; payload: payload, is_builtin: false);
    t.is_builtin = t.id == "default";
    t
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_theme_zip(manifest: &[u8]) -> Vec<u8> {
        build_zip("TEST_ZIP", |zw, o| {
            zip_add(zw, o, "theme.json", manifest, "TEST_ZIP")
        })
        .unwrap()
    }

    fn assert_unsafe(res: Res<ThemePayload>, case: &str) {
        let err = res.expect_err(&format!("expected UNSAFE_THEME for {case}"));
        assert_eq!(err.code, "UNSAFE_THEME", "wrong error code for {case}");
        assert_eq!(err.status, 422, "wrong status for {case}");
    }

    #[test]
    fn legacy_theme_payload_without_home_deserializes_cleanly() {
        let legacy =
            r##"{"title":"Classic","subtitle":"Sub","css_vars":{"--omi-primary":"#18181b"}}"##;
        let parsed: ThemePayload = serde_json::from_str(legacy).unwrap();
        assert_eq!(parsed.title, "Classic");
        assert!(parsed.home.is_empty());
        assert_eq!(parsed.home, HomeConfig::default());

        let validated = validate_theme_payload(parsed).unwrap();
        let out = serde_json::to_value(&validated).unwrap();
        assert!(
            out.get("home").is_none(),
            "empty home must be omitted in JSON"
        );

        // Explicit null `home` is also accepted cleanly.
        let with_null: ThemePayload =
            serde_json::from_str(r#"{"title":"NullHome","home":null}"#).unwrap();
        assert!(with_null.home.is_empty());

        // Non-empty boolean flag alone prevents omission.
        let only_flag = ThemePayload {
            home: HomeConfig {
                show_logo: Some(false),
                ..Default::default()
            },
            ..Default::default()
        };
        assert!(!only_flag.home.is_empty());
        let flag_json = serde_json::to_value(&only_flag).unwrap();
        assert_eq!(flag_json["home"]["show_logo"], json!(false));
    }

    #[test]
    fn valid_home_config_round_trips_through_validate_theme_payload() {
        let features: Vec<HomeFeatureItem> = ALLOWED_HOME_ICONS
            .iter()
            .take(8)
            .enumerate()
            .map(|(i, icon)| HomeFeatureItem {
                title: format!("Feature {i}"),
                desc: format!("Description for feature {i}"),
                link: match i % 3 {
                    0 => String::new(),
                    1 => format!("/section/{i}?tab=1#top"),
                    _ => format!("https://example.com/f/{i}"),
                },
                icon: (*icon).into(),
            })
            .collect();

        let payload = ThemePayload {
            title: "Oh-My-Images".into(),
            home: HomeConfig {
                layout: "split".into(),
                hero_title: "Pure Rust Image Host".into(),
                hero_subtitle: "Fast, minimal, self-hosted.".into(),
                primary_cta_label: "Upload".into(),
                primary_cta_href: "/upload".into(),
                secondary_cta_label: "Docs".into(),
                secondary_cta_href: "https://docs.example.com/guide?v=1#intro".into(),
                show_logo: Some(true),
                show_recent_photos: Some(false),
                show_features: Some(true),
                features_title: "Highlights".into(),
                features_subtitle: "Everything you need for fast image hosting.".into(),
                features,
                show_showcases: Some(true),
                showcases: vec![HomeShowcaseItem {
                    title: "Sync Across Devices".into(),
                    desc: "Instant links everywhere.".into(),
                    points: vec!["WebP / AVIF".into(), "Markdown".into()],
                    image_url: String::new(),
                }],
                closing_title: "Ready to upload".into(),
                closing_desc: "Get started in seconds.".into(),
                custom_markdown: "## Welcome\n\nRead the [guide](https://example.com).".into(),
            },
            ..Default::default()
        };

        let validated = validate_theme_payload(payload.clone()).unwrap();
        assert_eq!(validated, payload);

        let serialized = serde_json::to_string(&validated).unwrap();
        let round_tripped: ThemePayload = serde_json::from_str(&serialized).unwrap();
        assert_eq!(round_tripped, validated);

        for layout in ALLOWED_HOME_LAYOUTS {
            let p = ThemePayload {
                home: HomeConfig {
                    layout: (*layout).into(),
                    ..Default::default()
                },
                ..Default::default()
            };
            assert!(
                validate_theme_payload(p).is_ok(),
                "layout {layout:?} must pass"
            );
        }

        for icon in ALLOWED_HOME_ICONS {
            let p = ThemePayload {
                home: HomeConfig {
                    features: vec![HomeFeatureItem {
                        title: "Card".into(),
                        link: "http://example.com".into(),
                        icon: (*icon).into(),
                        ..Default::default()
                    }],
                    ..Default::default()
                },
                ..Default::default()
            };
            assert!(validate_theme_payload(p).is_ok(), "icon {icon:?} must pass");
        }
    }

    #[test]
    fn invalid_home_config_rejected_with_unsafe_theme() {
        // Invalid layouts
        for bad_layout in ["grid", "MINIMAL", "hero-only", "custom"] {
            let p = ThemePayload {
                home: HomeConfig {
                    layout: bad_layout.into(),
                    ..Default::default()
                },
                ..Default::default()
            };
            assert_unsafe(validate_theme_payload(p), &format!("layout={bad_layout}"));
        }

        // Unsafe links across primary, secondary, and feature link
        let long_link = format!("/{}", "a".repeat(512));
        for bad_link in [
            "javascript:alert(1)",
            "JaVaScRiPt:alert(1)",
            "data:text/html,<script>alert(1)</script>",
            "vbscript:msgbox(1)",
            "//evil.com/phish",
            "/\\evil.com",
            "/upload\nSet-Cookie: a=b",
            "/upload with space",
            "ftp://example.com/file",
            "relative/path",
            "http://",
            long_link.as_str(),
        ] {
            assert_unsafe(
                validate_theme_payload(ThemePayload {
                    home: HomeConfig {
                        primary_cta_href: bad_link.into(),
                        ..Default::default()
                    },
                    ..Default::default()
                }),
                &format!("primary_cta_href={bad_link}"),
            );
            assert_unsafe(
                validate_theme_payload(ThemePayload {
                    home: HomeConfig {
                        secondary_cta_href: bad_link.into(),
                        ..Default::default()
                    },
                    ..Default::default()
                }),
                &format!("secondary_cta_href={bad_link}"),
            );
            assert_unsafe(
                validate_theme_payload(ThemePayload {
                    home: HomeConfig {
                        features: vec![HomeFeatureItem {
                            title: "Card".into(),
                            link: bad_link.into(),
                            icon: "upload".into(),
                            ..Default::default()
                        }],
                        ..Default::default()
                    },
                    ..Default::default()
                }),
                &format!("feature.link={bad_link}"),
            );
        }

        // >8 features
        let nine_features = (0..9)
            .map(|i| HomeFeatureItem {
                title: format!("Item {i}"),
                link: "/explore".into(),
                icon: "upload".into(),
                ..Default::default()
            })
            .collect();
        assert_unsafe(
            validate_theme_payload(ThemePayload {
                home: HomeConfig {
                    features: nine_features,
                    ..Default::default()
                },
                ..Default::default()
            }),
            "more than 8 features",
        );

        // Unknown icon
        for bad_icon in ["skull", "UPLOAD", "../icon", "rocket"] {
            assert_unsafe(
                validate_theme_payload(ThemePayload {
                    home: HomeConfig {
                        features: vec![HomeFeatureItem {
                            title: "Card".into(),
                            link: String::new(),
                            icon: bad_icon.into(),
                            ..Default::default()
                        }],
                        ..Default::default()
                    },
                    ..Default::default()
                }),
                &format!("icon={bad_icon}"),
            );
        }

        // Oversized text fields
        assert_unsafe(
            validate_theme_payload(ThemePayload {
                home: HomeConfig {
                    hero_title: "a".repeat(161),
                    ..Default::default()
                },
                ..Default::default()
            }),
            "hero_title > 160",
        );
        assert_unsafe(
            validate_theme_payload(ThemePayload {
                home: HomeConfig {
                    hero_subtitle: "a".repeat(401),
                    ..Default::default()
                },
                ..Default::default()
            }),
            "hero_subtitle > 400",
        );
        assert_unsafe(
            validate_theme_payload(ThemePayload {
                home: HomeConfig {
                    primary_cta_label: "a".repeat(61),
                    ..Default::default()
                },
                ..Default::default()
            }),
            "primary_cta_label > 60",
        );
        assert_unsafe(
            validate_theme_payload(ThemePayload {
                home: HomeConfig {
                    secondary_cta_label: "a".repeat(61),
                    ..Default::default()
                },
                ..Default::default()
            }),
            "secondary_cta_label > 60",
        );
        assert_unsafe(
            validate_theme_payload(ThemePayload {
                home: HomeConfig {
                    features_title: "a".repeat(121),
                    ..Default::default()
                },
                ..Default::default()
            }),
            "features_title > 120",
        );
        assert_unsafe(
            validate_theme_payload(ThemePayload {
                home: HomeConfig {
                    features_subtitle: "a".repeat(241),
                    ..Default::default()
                },
                ..Default::default()
            }),
            "features_subtitle > 240",
        );
        assert_unsafe(
            validate_theme_payload(ThemePayload {
                home: HomeConfig {
                    features: vec![HomeFeatureItem {
                        title: "a".repeat(81),
                        ..Default::default()
                    }],
                    ..Default::default()
                },
                ..Default::default()
            }),
            "feature.title > 80",
        );
        assert_unsafe(
            validate_theme_payload(ThemePayload {
                home: HomeConfig {
                    features: vec![HomeFeatureItem {
                        title: "Valid".into(),
                        desc: "a".repeat(241),
                        ..Default::default()
                    }],
                    ..Default::default()
                },
                ..Default::default()
            }),
            "feature.desc > 240",
        );
        assert_unsafe(
            validate_theme_payload(ThemePayload {
                home: HomeConfig {
                    custom_markdown: "a".repeat(16_385),
                    ..Default::default()
                },
                ..Default::default()
            }),
            "custom_markdown > 16384",
        );

        // Unsafe custom_markdown payloads
        for bad_md in [
            "<script>alert(1)</script>",
            "Hello <ScRiPt src=x>",
            "</STYLE><img src=x>",
            "[click](javascript:alert(1))",
            "[click](java\tscript:alert(1))",
            "[click](VBScript:msgbox(1))",
            "[click](data:text/html,<h1>x</h1>)",
        ] {
            assert_unsafe(
                validate_theme_payload(ThemePayload {
                    home: HomeConfig {
                        custom_markdown: bad_md.into(),
                        ..Default::default()
                    },
                    ..Default::default()
                }),
                &format!("custom_markdown={bad_md}"),
            );
        }
    }

    #[test]
    fn theme_zip_manifest_preserves_and_validates_home_config() {
        // Nested inside payload.home (matches export_theme_zip output)
        let nested_zip = make_theme_zip(
            br#"{"id":"studio","name":"Studio","version":"1.2.0","payload":{"title":"Studio","home":{"layout":"hero_only","hero_title":"Studio Host","primary_cta_href":"/upload","show_logo":false}}}"#,
        );
        let arc = validate_theme_zip(&nested_zip).unwrap();
        assert_eq!(arc.payload.home.layout, "hero_only");
        assert_eq!(arc.payload.home.hero_title, "Studio Host");
        assert_eq!(arc.payload.home.primary_cta_href, "/upload");
        assert_eq!(arc.payload.home.show_logo, Some(false));

        // Top-level manifest fallback `home`
        let flat_zip = make_theme_zip(
            br#"{"id":"flat","name":"Flat","home":{"layout":"split","features":[{"title":"Browse","link":"/explore","icon":"compass"}]}}"#,
        );
        let flat = validate_theme_zip(&flat_zip).unwrap();
        assert_eq!(flat.payload.home.layout, "split");
        assert_eq!(flat.payload.home.features.len(), 1);
        assert_eq!(flat.payload.home.features[0].icon, "compass");

        // Unsafe home inside ZIP is rejected with UNSAFE_THEME
        let bad_zip = make_theme_zip(
            br#"{"id":"evil","name":"Evil","payload":{"home":{"primary_cta_href":"javascript:alert(1)"}}}"#,
        );
        let err = validate_theme_zip(&bad_zip).unwrap_err();
        assert_eq!(err.code, "UNSAFE_THEME");
    }

    #[test]
    fn footer_config_sanitization_round_trips_and_blocks_unsafe_links() {
        let valid = FooterConfig {
            layout: "columns".into(),
            description: "Fast self-hosted cloud image hosting.".into(),
            columns: vec![FooterColumn {
                title: "产品服务".into(),
                links: vec![FooterLinkItem {
                    label: "立即上传".into(),
                    href: "/upload".into(),
                }],
            }],
            contact_title: "联系我们".into(),
            contacts: vec![FooterContactItem {
                icon: "mail".into(),
                label: "邮箱咨询".into(),
                value: "support@example.com".into(),
                href: "mailto:support@example.com".into(),
            }],
            qr_mode: "auto_site".into(),
            qr_image_url: String::new(),
            qr_target_url: "https://img.example.com".into(),
            qr_title: "扫码访问本站".into(),
            qr_subtitle: "手机上传 · 随时分享".into(),
        };
        let out = sanitize_footer_config(valid.clone()).unwrap();
        assert_eq!(out, valid);

        let bad_href = FooterConfig {
            layout: "columns".into(),
            columns: vec![FooterColumn {
                title: "Bad".into(),
                links: vec![FooterLinkItem {
                    label: "XSS".into(),
                    href: "javascript:alert(1)".into(),
                }],
            }],
            ..Default::default()
        };
        assert_eq!(sanitize_footer_config(bad_href).unwrap_err().status, 422);

        let bad_layout = FooterConfig {
            layout: "grid".into(),
            ..Default::default()
        };
        assert_eq!(sanitize_footer_config(bad_layout).unwrap_err().status, 422);
    }

    #[test]
    fn theme_zip_and_payload_security_checks() {
        use std::io::Write as _;
        let html = b"<!doctype html><html><script>alert(1)</script></html>";
        for ext in [
            "bg.png", "a.jpg", "a.webp", "a.avif", "a.woff2", "a.mp4", "a.webm",
        ] {
            let mut buf = std::io::Cursor::new(Vec::new());
            {
                let mut zw = zip::ZipWriter::new(&mut buf);
                zw.start_file("theme.json", zip::write::SimpleFileOptions::default())
                    .unwrap();
                zw.write_all(br#"{"id":"badbin","name":"BadBin"}"#).unwrap();
                zw.start_file(ext, zip::write::SimpleFileOptions::default())
                    .unwrap();
                zw.write_all(html).unwrap();
                zw.finish().unwrap();
            }
            let err = validate_theme_zip(&buf.into_inner()).unwrap_err();
            assert_eq!(err.code, "UNSAFE_THEME", "expected UNSAFE_THEME for {ext}");
            assert_eq!(err.status, 422);
        }

        for bad_url in [
            "//evil.example/a.png",
            "/\\evil.example/a.png",
            "javascript:alert(1)",
        ] {
            let err = validate_theme_payload(ThemePayload {
                background_url: bad_url.into(),
                ..Default::default()
            })
            .unwrap_err();
            assert_eq!(err.status, 422, "expected 422 for background_url={bad_url}");
        }

        for bad_asset in [
            "../a.png", "/abs.png", "a\\b.png", "evil.js", "a\0.png", ".",
        ] {
            let err = validate_theme_payload(ThemePayload {
                assets: vec![bad_asset.into()],
                ..Default::default()
            })
            .unwrap_err();
            assert_eq!(err.status, 422, "expected 422 for asset={bad_asset}");
        }
    }
}
