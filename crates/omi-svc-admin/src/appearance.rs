use omi_core::security_kit::{
    ColorSchemeInput, DerivedColorScheme, derive_and_validate_color_scheme,
};
use omi_svc_media::factory::StorageFactory;
use sha2::{Digest as _, Sha256};

use crate::util::*;

pub_dto! {
    #[derive(Default)] #[serde(default)]
    pub struct SiteAppearanceTypography {
        pub heading_font: String,
        pub body_font: String,
        pub radius: String,       // small | standard | large
        pub button_style: String, // solid | outline
        pub shadow: String,       // none | soft | standard | elevated
        pub border_scope: String, // none | overlays | all
        pub density: String,      // compact | standard | comfortable
    }
    #[derive(Default)] #[serde(default)]
    pub struct AuthPageAppearance {
        pub layout: String, // centered | split | fullscreen
        pub background_images: Vec<String>,
        pub background_video: String,
        pub effect_layer: bool,
    }
    #[derive(Default)] #[serde(default)]
    pub struct SiteAppearanceConfig {
        pub color_schemes: Vec<ColorSchemeInput>,
        pub derived_schemes: Vec<DerivedColorScheme>,
        pub typography: SiteAppearanceTypography,
        pub auth_page: AuthPageAppearance,
        pub active_scheme_index: usize,
    }
    pub struct PageLayoutDTO {
        pub id: String,
        pub slug: String,
        pub page_kind: String,
        pub title: String,
        pub seo_title: String,
        pub seo_description: String,
        pub seo_keywords: String,
        pub og_image: String,
        pub draft_blocks: Value,
        pub published_blocks: Value,
        pub draft_version: i32,
        pub published_version: i32,
        pub theme_tokens: Value,
        pub updated_at: Ts,
        pub published_at: Option<Ts>,
    }
    #[derive(Default)] #[serde(default)]
    pub struct PageLayoutDraftInput {
        pub expected_version: Option<i32>,
        pub title: Option<String>,
        pub seo_title: Option<String>,
        pub seo_description: Option<String>,
        pub seo_keywords: Option<String>,
        pub og_image: Option<String>,
        pub draft_blocks: Value,
        pub theme_tokens: Option<Value>,
    }
    pub struct PageRevisionDTO {
        pub id: String,
        pub version: i32,
        pub blocks: Value,
        pub theme_tokens: Value,
        pub note: String,
        pub created_by: Option<String>,
        pub created_at: Ts,
    }
    pub struct PageTemplateDTO {
        pub id: String,
        pub name: String,
        pub description: String,
        pub blocks: Value,
        pub appearance: SiteAppearanceConfig,
    }
    pub struct SiteAssetDTO {
        pub id: String,
        pub name: String,
        pub category: String,
        pub sha256: String,
        pub storage_id: Option<String>,
        pub object_key: String,
        pub mime_type: String,
        pub size_bytes: i64,
        pub width: i32,
        pub height: i32,
        pub url: String,
        pub created_at: Ts,
    }
}

data_structs! {
    #[derive(Clone)]
    pub struct AppearanceService {
        pool: PgPool,
        settings: OptSt,
        storage_factory: Option<Arc<StorageFactory>>,
        data_dir: PathBuf,
        site_url: String,
    }
}
impl_opaque_debug!(AppearanceService, site_url);

const APPEARANCE_GROUP: &str = "appearance";
const APPEARANCE_MODULAR_KEY: &str = "modular_config";

pub fn default_site_appearance() -> SiteAppearanceConfig {
    let schemes = vec![
        ColorSchemeInput {
            name: "浅色".into(),
            background: "#fafafa".into(),
            text: "#171717".into(),
            accent: "#8052ff".into(),
        },
        ColorSchemeInput {
            name: "深色".into(),
            background: "#000000".into(),
            text: "#ffffff".into(),
            accent: "#8052ff".into(),
        },
    ];
    let derived = schemes
        .iter()
        .filter_map(|s| derive_and_validate_color_scheme(s).ok())
        .collect();
    SiteAppearanceConfig {
        color_schemes: schemes,
        derived_schemes: derived,
        typography: SiteAppearanceTypography {
            heading_font: String::new(),
            body_font: String::new(),
            radius: "standard".into(),
            button_style: "solid".into(),
            shadow: "soft".into(),
            border_scope: "overlays".into(),
            density: "standard".into(),
        },
        auth_page: AuthPageAppearance {
            layout: "split".into(),
            background_images: Vec::new(),
            background_video: String::new(),
            effect_layer: true,
        },
        active_scheme_index: 1,
    }
}

pub fn builtin_page_templates() -> Vec<PageTemplateDTO> {
    let base_app = default_site_appearance();
    vec![
        PageTemplateDTO {
            id: "horizon".into(),
            name: "地平线 / Horizon".into(),
            description: "单屏背景搭配上传卡片与站点数据栏，适合个人图床。".into(),
            blocks: json!([
                { "id": "b-hero", "type": "hero", "visible": true, "props": { "layout": "split", "title": "自托管图片与直链", "subtitle": "支持拖拽、粘贴与批量上传，自动生成 Markdown / HTML / BBCode。", "showUploadCard": true } },
                { "id": "b-stats", "type": "stats_bar", "visible": true, "props": { "items": ["photos", "users", "storage", "today"] } }
            ]),
            appearance: base_app.clone(),
        },
        PageTemplateDTO {
            id: "minimal".into(),
            name: "极简 / Minimal".into(),
            description: "居中标题与上传框、三列功能介绍和常见问题，适合团队与个人使用。".into(),
            blocks: json!([
                { "id": "b-hero", "type": "hero", "visible": true, "props": { "layout": "centered", "title": "自托管图片与直链", "subtitle": "支持多云存储、自动去重与多种外链格式的自托管图床。", "showUploadCard": true } },
                { "id": "b-features", "type": "features", "visible": true, "props": { "title": "主要功能", "columns": 3, "items": [
                    { "icon": "upload", "title": "多种上传方式", "desc": "支持拖拽、粘贴、URL 抓取、tus 断点续传与客户端一键导出。" },
                    { "icon": "link", "title": "常用链接格式", "desc": "上传完成立即复制直链、Markdown、HTML、BBCode 及自定义模板。" },
                    { "icon": "images", "title": "图库与相册", "desc": "支持时间线、网格与列表视图，并提供相册归档与密码分享。" }
                ] } },
                { "id": "b-faq", "type": "faq", "visible": true, "props": { "title": "常见问题", "items": [
                    { "q": "支持哪些图片格式？", "a": "支持 JPEG、PNG、WebP、AVIF、GIF 及可选 HEIC 转码。" },
                    { "q": "如何接入 PicGo / ShareX？", "a": "在设置 > API 中一键导出配置文件，自动签发最小权限 Token。" }
                ] } }
            ]),
            appearance: base_app.clone(),
        },
        PageTemplateDTO {
            id: "gallery".into(),
            name: "作品墙 / Gallery".into(),
            description: "首屏轮播精选图片，下方展示精选作品墙、活跃作者与热门标签。".into(),
            blocks: json!([
                { "id": "b-carousel", "type": "carousel", "visible": true, "props": { "title": "精选视觉画廊", "autoplay": true } },
                { "id": "b-featured", "type": "featured_photos", "visible": true, "props": { "title": "精选图片", "limit": 12 } },
                { "id": "b-tags", "type": "popular_tags", "visible": true, "props": { "title": "热门标签" } },
                { "id": "b-authors", "type": "active_authors", "visible": true, "props": { "title": "活跃创作者" } }
            ]),
            appearance: base_app.clone(),
        },
        PageTemplateDTO {
            id: "saas".into(),
            name: "运营 / Commercial SaaS".into(),
            description: "左文右框首屏、数据条、功能介绍、套餐与价格、常见问题和完整多列页脚。"
                .into(),
            blocks: json!([
                { "id": "b-notice", "type": "notice_banner", "visible": true, "props": { "text": "支持多存储分发域名、命名预设与 AI 视觉增强" } },
                { "id": "b-hero", "type": "hero", "visible": true, "props": { "layout": "split", "title": "面向个人与团队的图片托管服务", "subtitle": "支持多云存储、防盗链规则、相册分享与订阅套餐管理。", "showUploadCard": true } },
                { "id": "b-stats", "type": "stats_bar", "visible": true, "props": { "items": ["photos", "users", "storage", "today"] } },
                { "id": "b-features", "type": "features", "visible": true, "props": { "title": "核心能力", "columns": 3, "items": [
                    { "icon": "hard-drive", "title": "多云存储与分发", "desc": "支持 S3/R2/OSS/COS/七牛/本地存储与多分发域名。" },
                    { "icon": "shield", "title": "安全与内容审核", "desc": "感知哈希黑名单、两级内容审核、防盗链与 TOTP/Passkey。" },
                    { "icon": "sparkles", "title": "AI 视觉工作室", "desc": "自动标签、OCR 全文检索、去背景与计划确认式对话管理。" }
                ] } },
                { "id": "b-plans", "type": "plans", "visible": true, "props": { "title": "套餐与价格" } },
                { "id": "b-faq", "type": "faq", "visible": true, "props": { "title": "常见问题", "items": [
                    { "q": "套餐可以随时升级吗？", "a": "支持按剩余价值自动折算升级，或预约到期后平滑降级。" }
                ] } },
                { "id": "b-cta", "type": "cta_banner", "visible": true, "props": { "title": "开始管理你的图片库", "buttonLabel": "免费注册", "buttonHref": "/register" } }
            ]),
            appearance: base_app.clone(),
        },
        PageTemplateDTO {
            id: "aurora".into(),
            name: "极光 / Aurora".into(),
            description: "深色视觉首屏与图文介绍组合，适合作品集与展示站点。".into(),
            blocks: json!([
                { "id": "b-hero", "type": "hero", "visible": true, "props": { "layout": "aurora", "title": "简洁高效的自托管图床", "subtitle": "支持多云存储、直链分发与格式转换。", "showUploadCard": true } },
                { "id": "b-media", "type": "media_text", "visible": true, "props": { "title": "无损原图与命名预设", "body": "保留原图随时重处理，命名预设让 Markdown 外链兼顾清晰度与 CDN 命中率。" } },
                { "id": "b-featured", "type": "featured_photos", "visible": true, "props": { "title": "探索精选", "limit": 8 } }
            ]),
            appearance: SiteAppearanceConfig {
                active_scheme_index: 1,
                auth_page: AuthPageAppearance {
                    layout: "fullscreen".into(),
                    effect_layer: true,
                    ..Default::default()
                },
                ..base_app
            },
        },
    ]
}

fn scan_layout(r: &Row) -> PageLayoutDTO {
    PageLayoutDTO {
        id: r.get(0),
        slug: r.get(1),
        page_kind: r.get(2),
        title: r.get(3),
        seo_title: r.get(4),
        seo_description: r.get(5),
        seo_keywords: r.get(6),
        og_image: r.get(7),
        draft_blocks: r.get(8),
        published_blocks: r.get(9),
        draft_version: r.get(10),
        published_version: r.get(11),
        theme_tokens: r.get(12),
        updated_at: r.get(13),
        published_at: r.get(14),
    }
}

const LAYOUT_COLS: &str = "id::text, slug, page_kind, title, seo_title, seo_description, seo_keywords, og_image, draft_blocks, published_blocks, draft_version, published_version, theme_tokens, updated_at, published_at";

pub fn validate_site_appearance(mut cfg: SiteAppearanceConfig) -> Res<SiteAppearanceConfig> {
    chk(
        (2..=4).contains(&cfg.color_schemes.len()),
        "between 2 and 4 color schemes are required",
    )?;
    let mut derived = Vec::with_capacity(cfg.color_schemes.len());
    for s in &cfg.color_schemes {
        derived.push(derive_and_validate_color_scheme(s).map_err(verr)?);
    }
    cfg.derived_schemes = derived;
    if cfg.active_scheme_index >= cfg.color_schemes.len() {
        cfg.active_scheme_index = 0;
    }
    if !matches!(
        cfg.typography.radius.as_str(),
        "small" | "standard" | "large"
    ) {
        cfg.typography.radius = "standard".into();
    }
    if !matches!(cfg.typography.button_style.as_str(), "solid" | "outline") {
        cfg.typography.button_style = "solid".into();
    }
    if !matches!(
        cfg.typography.shadow.as_str(),
        "none" | "soft" | "standard" | "elevated"
    ) {
        cfg.typography.shadow = "soft".into();
    }
    Ok(cfg)
}

impl AppearanceService {
    pub fn new(
        pool: PgPool,
        settings: OptSt,
        storage_factory: Option<Arc<StorageFactory>>,
        data_dir: impl Into<PathBuf>,
        site_url: impl Into<String>,
    ) -> Self {
        Self {
            pool,
            settings,
            storage_factory,
            data_dir: default_path(data_dir, "./data"),
            site_url: site_url.into().trim_end_matches('/').into(),
        }
    }

    // ---- Modular Site Appearance (3-Color WCAG Validation + Typography & Shape + Auth Layout) ----

    pub async fn get_site_appearance(&self) -> Res<SiteAppearanceConfig> {
        let row = sql!(
            opt self.pool,
            "SELECT payload FROM settings WHERE \"group\" = $1 AND name = $2",
            APPEARANCE_GROUP,
            APPEARANCE_MODULAR_KEY
        )?;
        match row {
            Some(r) => {
                let v: Value = r.get(0);
                Ok(serde_json::from_value(v).unwrap_or_else(|_| default_site_appearance()))
            }
            None => Ok(default_site_appearance()),
        }
    }

    pub async fn update_site_appearance(
        &self,
        cfg: SiteAppearanceConfig,
    ) -> Res<SiteAppearanceConfig> {
        let mut cfg = validate_site_appearance(cfg)?;
        if !matches!(
            cfg.typography.border_scope.as_str(),
            "none" | "overlays" | "all"
        ) {
            cfg.typography.border_scope = "overlays".into();
        }
        if !matches!(
            cfg.typography.density.as_str(),
            "compact" | "standard" | "comfortable"
        ) {
            cfg.typography.density = "standard".into();
        }
        if !matches!(
            cfg.auth_page.layout.as_str(),
            "centered" | "split" | "fullscreen"
        ) {
            cfg.auth_page.layout = "centered".into();
        }
        cfg.auth_page.background_images = cfg
            .auth_page
            .background_images
            .into_iter()
            .map(|u| u.trim().to_string())
            .filter(|u| {
                !u.is_empty()
                    && (u.starts_with('/') || u.starts_with("https://") || u.starts_with("http://"))
            })
            .take(10)
            .collect();
        let bg_vid = cfg.auth_page.background_video.trim().to_string();
        cfg.auth_page.background_video = if bg_vid.starts_with('/')
            || bg_vid.starts_with("https://")
            || bg_vid.starts_with("http://")
        {
            bg_vid
        } else {
            String::new()
        };
        let val = to_json_val(&cfg)?;
        sql!(
            exec self.pool,
            "INSERT INTO settings (\"group\", name, payload, is_secret, updated_at) VALUES ($1,$2,$3,false,now()) ON CONFLICT (\"group\", name) DO UPDATE SET payload = EXCLUDED.payload, updated_at = now()",
            APPEARANCE_GROUP,
            APPEARANCE_MODULAR_KEY,
            val
        )?;
        if let Some(ref st) = self.settings {
            st.invalidate("appearance:modular_config");
            st.notify("appearance:modular_config").await;
        }
        Ok(cfg)
    }

    pub async fn reset_site_appearance(&self) -> Res<SiteAppearanceConfig> {
        self.update_site_appearance(default_site_appearance()).await
    }

    // ---- Block-Based Page Layouts (Draft + Optimistic Lock + Publish + Rollback) ----

    pub async fn list_layouts(&self) -> Res<Vec<PageLayoutDTO>> {
        let q = format!(
            "SELECT {LAYOUT_COLS} FROM page_layouts ORDER BY CASE page_kind WHEN 'home' THEN 0 WHEN 'pricing' THEN 1 ELSE 2 END, slug ASC"
        );
        sql!(map self.pool, scan_layout, &q)
    }

    pub async fn list_published_custom_slugs(&self) -> Res<Vec<String>> {
        let rows = sql!(
            all self.pool,
            "SELECT slug FROM page_layouts WHERE page_kind = 'custom' AND jsonb_typeof(published_blocks) = 'array' AND jsonb_array_length(published_blocks) > 0 ORDER BY slug ASC"
        )?;
        Ok(rows.into_iter().map(|r| r.get(0)).collect())
    }

    pub async fn create_custom_layout(&self, slug: &str, title: &str) -> Res<PageLayoutDTO> {
        let s = normalize_custom_layout_slug(slug)?;
        let clean_title = truncate_utf8(&str_or(title, &s), 200).to_string();
        let exists = sql!(
            val bool; self.pool,
            "SELECT EXISTS(SELECT 1 FROM page_layouts WHERE slug = $1)",
            s
        )?;
        ensure!(
            !exists,
            AppError::conflict(
                "LAYOUT_SLUG_EXISTS",
                format!("page layout slug '{s}' already exists")
            )
        );
        let q = format!(
            "INSERT INTO page_layouts (slug, page_kind, title, seo_title, draft_blocks, published_blocks, draft_version, published_version) VALUES ($1, 'custom', $2, $2, '[]'::jsonb, '[]'::jsonb, 1, 0) RETURNING {LAYOUT_COLS}"
        );
        let row = sql!(one self.pool, &q, s, clean_title)?;
        Ok(scan_layout(&row))
    }

    pub async fn delete_custom_layout(&self, slug: &str) -> Res {
        let s = slug.trim().to_ascii_lowercase();
        chk(
            !s.is_empty() && s != "home" && s != "pricing",
            "cannot delete built-in home or pricing layout",
        )?;
        sql!(
            exec_req self.pool,
            || AppError::not_found("PAGE_LAYOUT_NOT_FOUND", "custom page layout not found"),
            "DELETE FROM page_layouts WHERE slug = $1 AND page_kind = 'custom'",
            s
        )?;
        if let Some(ref st) = self.settings {
            let k = format!("appearance:layout:{s}");
            st.invalidate(&k);
            st.notify(&k).await;
        }
        Ok(())
    }

    pub async fn get_layout(&self, slug: &str) -> Res<PageLayoutDTO> {
        let s = slug.trim().to_ascii_lowercase();
        let q = format!("SELECT {LAYOUT_COLS} FROM page_layouts WHERE slug = $1");
        sql!(
            req_map self.pool,
            || AppError::not_found("PAGE_LAYOUT_NOT_FOUND", "page layout not found"),
            scan_layout,
            &q,
            s
        )
    }

    pub async fn save_draft(&self, slug: &str, inp: PageLayoutDraftInput) -> Res<PageLayoutDTO> {
        let s = slug.trim().to_ascii_lowercase();
        chk(!s.is_empty() && s.len() <= 64, "invalid page layout slug")?;
        chk(
            inp.draft_blocks.is_array(),
            "draft_blocks must be a JSON array",
        )?;
        let ex = self.get_layout(&s).await?;
        if let Some(exp) = inp.expected_version {
            ensure!(
                ex.draft_version == exp,
                AppError::conflict(
                    "DRAFT_VERSION_CONFLICT",
                    format!(
                        "draft has been modified concurrently (expected v{exp}, current v{})",
                        ex.draft_version
                    )
                )
            );
        }
        let title = inp.title.unwrap_or(ex.title);
        let seo_title = inp.seo_title.unwrap_or(ex.seo_title);
        let seo_desc = inp.seo_description.unwrap_or(ex.seo_description);
        let seo_kw = inp.seo_keywords.unwrap_or(ex.seo_keywords);
        let og = inp.og_image.unwrap_or(ex.og_image);
        let tokens = inp.theme_tokens.unwrap_or(ex.theme_tokens);
        let q = format!(
            "UPDATE page_layouts SET title=$2, seo_title=$3, seo_description=$4, seo_keywords=$5, og_image=$6, draft_blocks=$7, theme_tokens=$8, draft_version=draft_version+1, updated_at=now() WHERE slug=$1 AND draft_version=$9 RETURNING {LAYOUT_COLS}"
        );
        let row = sql!(
            req self.pool,
            || AppError::conflict("DRAFT_VERSION_CONFLICT", "concurrent draft update detected"),
            &q,
            s,
            title,
            seo_title,
            seo_desc,
            seo_kw,
            og,
            inp.draft_blocks,
            tokens,
            ex.draft_version
        )?;
        Ok(scan_layout(&row))
    }

    pub async fn publish_layout(
        &self,
        slug: &str,
        admin_uid: &str,
        note: &str,
    ) -> Res<PageLayoutDTO> {
        let s = slug.trim().to_ascii_lowercase();
        let aid = Uuid::parse_str(admin_uid.trim()).ok();
        let clean_note = truncate_utf8(note.trim(), 200).to_string();
        let dto = try_tx!(self.pool, |tx| {
            let q = format!(
                "UPDATE page_layouts SET published_blocks = draft_blocks, published_version = published_version + 1, published_at = now(), updated_at = now() WHERE slug = $1 RETURNING {LAYOUT_COLS}"
            );
            let r = sql!(
                req tx,
                || AppError::not_found("PAGE_LAYOUT_NOT_FOUND", "page layout not found"),
                &q,
                s
            )?;
            let layout = scan_layout(&r);
            let lid = parse_uuid_or(&layout.id, || AppError::not_found("NOT_FOUND", "layout"))?;
            sql!(
                exec tx,
                "INSERT INTO page_layout_revisions (layout_id, version, blocks, theme_tokens, note, created_by) VALUES ($1,$2,$3,$4,$5,$6) ON CONFLICT (layout_id, version) DO UPDATE SET blocks=EXCLUDED.blocks, theme_tokens=EXCLUDED.theme_tokens, note=EXCLUDED.note",
                lid,
                layout.published_version,
                layout.published_blocks,
                layout.theme_tokens,
                clean_note,
                aid
            )?;
            Ok(layout)
        })?;
        if let Some(ref st) = self.settings {
            let k = format!("appearance:layout:{s}");
            st.invalidate(&k);
            st.notify(&k).await;
        }
        Ok(dto)
    }

    pub async fn list_revisions(&self, slug: &str) -> Res<Vec<PageRevisionDTO>> {
        let layout = self.get_layout(slug).await?;
        let lid = parse_uuid_or(&layout.id, || AppError::not_found("NOT_FOUND", "layout"))?;
        sql!(
            map self.pool,
            |r| PageRevisionDTO {
                id: r.get(0),
                version: r.get(1),
                blocks: r.get(2),
                theme_tokens: r.get(3),
                note: r.get(4),
                created_by: r.get(5),
                created_at: r.get(6),
            },
            "SELECT id::text, version, blocks, theme_tokens, note, created_by::text, created_at FROM page_layout_revisions WHERE layout_id = $1 ORDER BY version DESC LIMIT 50",
            lid
        )
    }

    pub async fn rollback_to_revision(
        &self,
        slug: &str,
        version: i32,
        admin_uid: &str,
    ) -> Res<PageLayoutDTO> {
        let layout = self.get_layout(slug).await?;
        let lid = parse_uuid_or(&layout.id, || AppError::not_found("NOT_FOUND", "layout"))?;
        let rev = sql!(
            req self.pool,
            || AppError::not_found("REVISION_NOT_FOUND", "layout revision not found"),
            "SELECT blocks, theme_tokens FROM page_layout_revisions WHERE layout_id = $1 AND version = $2",
            lid,
            version
        )?;
        let (blocks, tokens): (Value, Value) = (rev.get(0), rev.get(1));
        self.save_draft(
            slug,
            PageLayoutDraftInput {
                expected_version: Some(layout.draft_version),
                draft_blocks: blocks,
                theme_tokens: Some(tokens),
                ..Default::default()
            },
        )
        .await?;
        self.publish_layout(slug, admin_uid, &format!("Rollback to v{version}"))
            .await
    }

    pub async fn apply_template(
        &self,
        slug: &str,
        template_id: &str,
        apply_global_style: bool,
    ) -> Res<PageLayoutDTO> {
        let tpl = builtin_page_templates()
            .into_iter()
            .find(|t| t.id == template_id.trim())
            .ok_or_else(|| AppError::not_found("TEMPLATE_NOT_FOUND", "template not found"))?;
        let layout = self.get_layout(slug).await?;
        let updated = self
            .save_draft(
                slug,
                PageLayoutDraftInput {
                    expected_version: Some(layout.draft_version),
                    draft_blocks: tpl.blocks,
                    ..Default::default()
                },
            )
            .await?;
        if apply_global_style {
            let _ = self.update_site_appearance(tpl.appearance).await?;
        }
        Ok(updated)
    }

    // ---- Site Assets Library (`site_assets` with SHA-256 dedup & storage reuse) ----

    pub async fn list_assets(&self, category: OptS<'_>) -> Res<Vec<SiteAssetDTO>> {
        let cat = category.map(str::trim).filter(|s| !s.is_empty());
        let rows = match cat {
            Some(c) => sql!(
                all self.pool,
                "SELECT id::text, name, category, sha256, storage_id::text, object_key, mime_type, size_bytes, width, height, url, created_at FROM site_assets WHERE category = $1 ORDER BY created_at DESC LIMIT 200",
                c
            )?,
            None => sql!(
                all self.pool,
                "SELECT id::text, name, category, sha256, storage_id::text, object_key, mime_type, size_bytes, width, height, url, created_at FROM site_assets ORDER BY created_at DESC LIMIT 200"
            )?,
        };
        Ok(rows.into_iter().map(scan_asset).collect())
    }

    pub async fn upload_asset(
        &self,
        admin_uid: &str,
        name: &str,
        category: &str,
        mime: &str,
        bytes: &[u8],
    ) -> Res<SiteAssetDTO> {
        chk(
            !bytes.is_empty() && bytes.len() <= (32 << 20),
            "asset must be 1B..32MiB",
        )?;
        let cat = match category.trim().to_ascii_lowercase().as_str() {
            "logo" | "background" | "video" | "font" | "icon" | "image" => {
                category.trim().to_ascii_lowercase()
            }
            _ => "image".into(),
        };
        let sha = hex::encode(Sha256::digest(bytes));
        // SHA-256 deduplication across site assets
        if let Some(ex) = sql!(
            opt self.pool,
            "SELECT id::text, name, category, sha256, storage_id::text, object_key, mime_type, size_bytes, width, height, url, created_at FROM site_assets WHERE sha256 = $1 LIMIT 1",
            sha
        )? {
            return Ok(scan_asset(ex));
        }

        const ALLOWED_SITE_ASSET_EXTS: &[&str] = &[
            "png", "jpg", "jpeg", "webp", "avif", "gif", "ico", "svg", "mp4", "webm", "woff",
            "woff2", "ttf", "otf",
        ];

        let ext = name
            .rsplit_once('.')
            .map(|(_, e)| {
                e.chars()
                    .filter(char::is_ascii_alphanumeric)
                    .collect::<String>()
                    .to_ascii_lowercase()
            })
            .filter(|e| ALLOWED_SITE_ASSET_EXTS.contains(&e.as_str()))
            .ok_or_else(|| {
                verr("unsupported site asset extension; allowed: png, jpg, jpeg, webp, avif, gif, ico, svg, mp4, webm, woff, woff2, ttf, otf")
            })?;
        let key = format!("site-assets/{cat}/{}.{ext}", &sha[..16]);
        let dir = self.data_dir.join("site_assets").join(&cat);
        tokio::fs::create_dir_all(&dir)
            .await
            .map_err(ierr("ASSET_IO"))?;
        let file_path = dir.join(format!("{}.{ext}", &sha[..16]));
        tokio::fs::write(&file_path, bytes)
            .await
            .map_err(ierr("ASSET_IO"))?;

        let (width, height) = omi_media::protocol::probe_and_guard_image(bytes, 100_000_000)
            .map(|p| (p.width as i32, p.height as i32))
            .unwrap_or((0, 0));
        let url = format!("/api/v1/site-assets/{cat}/{}.{ext}", &sha[..16]);
        let aid = Uuid::parse_str(admin_uid.trim()).ok();
        let clean_name = truncate_utf8(&str_or(name, &key), 200).to_string();
        let clean_mime = truncate_utf8(&str_or(mime, "application/octet-stream"), 128).to_string();
        let row = sql!(
            one self.pool,
            "INSERT INTO site_assets (name, category, sha256, object_key, mime_type, size_bytes, width, height, url, created_by) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10) RETURNING id::text, name, category, sha256, storage_id::text, object_key, mime_type, size_bytes, width, height, url, created_at",
            clean_name,
            cat,
            sha,
            key,
            clean_mime,
            bytes.len() as i64,
            width,
            height,
            url,
            aid
        )?;
        let _ = &self.storage_factory;
        Ok(scan_asset(row))
    }

    pub async fn read_asset_file(&self, category: &str, filename: &str) -> Res<(String, Vec<u8>)> {
        chk(
            matches!(
                category,
                "logo" | "background" | "video" | "font" | "icon" | "image"
            ),
            "invalid asset category",
        )?;
        chk(
            !filename.is_empty()
                && !filename.contains('/')
                && !filename.contains('\\')
                && !filename.contains(".."),
            "invalid asset filename",
        )?;
        let p = self
            .data_dir
            .join("site_assets")
            .join(category)
            .join(filename);
        let bytes = tokio::fs::read(&p)
            .await
            .map_err(|_| AppError::not_found("ASSET_NOT_FOUND", "site asset not found"))?;
        let mime = mime_guess::from_path(&p)
            .first_raw()
            .unwrap_or("application/octet-stream")
            .to_string();
        Ok((mime, bytes))
    }

    pub async fn delete_asset(&self, id_s: &str) -> Res {
        let id = parse_uuid_or(id_s, || {
            AppError::not_found("ASSET_NOT_FOUND", "asset not found")
        })?;
        let row = sql!(
            req self.pool,
            || AppError::not_found("ASSET_NOT_FOUND", "asset not found"),
            "DELETE FROM site_assets WHERE id = $1 RETURNING category, object_key",
            id
        )?;
        let (cat, obj): (String, String) = (row.get(0), row.get(1));
        if let Some(fname) = obj.rsplit('/').next() {
            tokio::fs::remove_file(self.data_dir.join("site_assets").join(cat).join(fname))
                .await
                .ok();
        }
        Ok(())
    }
}

fn normalize_custom_layout_slug(raw: &str) -> Res<String> {
    let s = raw.trim().to_ascii_lowercase();
    chk(
        !s.is_empty()
            && s.len() <= 64
            && s.bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_')),
        "custom page slug must be 1..64 lowercase alphanumeric, dash, or underscore chars",
    )?;
    chk(
        s != "home" && s != "pricing",
        "slugs 'home' and 'pricing' are reserved",
    )?;
    Ok(s)
}

fn scan_asset(r: Row) -> SiteAssetDTO {
    SiteAssetDTO {
        id: r.get(0),
        name: r.get(1),
        category: r.get(2),
        sha256: r.get(3),
        storage_id: r.get(4),
        object_key: r.get(5),
        mime_type: r.get(6),
        size_bytes: r.get(7),
        width: r.get(8),
        height: r.get(9),
        url: r.get(10),
        created_at: r.get(11),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_five_builtin_templates_pass_wcag_and_block_validation() {
        let templates = builtin_page_templates();
        assert_eq!(templates.len(), 5);
        for tpl in &templates {
            assert!(!tpl.id.is_empty());
            assert!(!tpl.name.is_empty());
            let blocks = tpl.blocks.as_array().expect("template blocks array");
            assert!(!blocks.is_empty());
            let validated = validate_site_appearance(tpl.appearance.clone())
                .unwrap_or_else(|e| panic!("template {} appearance invalid: {e}", tpl.id));
            assert!(validated.derived_schemes.len() >= 2);
            assert!(validated.derived_schemes.len() <= 4);
        }
    }

    #[test]
    fn appearance_rejects_low_contrast_and_invalid_scheme_counts() {
        let mut bad_contrast = default_site_appearance();
        bad_contrast.color_schemes[0].background = "#eeeeee".into();
        bad_contrast.color_schemes[0].text = "#dddddd".into();
        assert!(validate_site_appearance(bad_contrast).is_err());

        let mut too_few = default_site_appearance();
        too_few.color_schemes.truncate(1);
        assert!(validate_site_appearance(too_few).is_err());

        let mut too_many = default_site_appearance();
        while too_many.color_schemes.len() < 5 {
            too_many
                .color_schemes
                .push(too_many.color_schemes[0].clone());
        }
        assert!(validate_site_appearance(too_many).is_err());
    }

    #[test]
    fn custom_layout_slug_validation_enforces_safe_non_reserved_slugs() {
        assert_eq!(
            normalize_custom_layout_slug(" About-Us_2 ").unwrap(),
            "about-us_2"
        );
        assert!(normalize_custom_layout_slug("").is_err());
        assert!(normalize_custom_layout_slug("home").is_err());
        assert!(normalize_custom_layout_slug("pricing").is_err());
        assert!(normalize_custom_layout_slug("../etc").is_err());
        assert!(normalize_custom_layout_slug("bad/slug").is_err());
        assert!(normalize_custom_layout_slug(&"a".repeat(65)).is_err());
    }
}
