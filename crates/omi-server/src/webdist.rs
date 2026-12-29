use std::borrow::Cow;
use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::sync::LazyLock;

use axum::body::Body;
use axum::http::{HeaderMap, HeaderValue, Method, Request, StatusCode, header};
use axum::response::{IntoResponse, Response};
use bytes::Bytes;
use include_dir::{Dir, include_dir};
use tower_http::services::ServeDir;

use crate::middleware::{fnv1a_64, if_none_match_matches, static_mime_header};
use crate::state::AppState;

const PLACEHOLDER_MARKER: &[u8] = b"OMI_PLACEHOLDER_WEBDIST";
const CC_IMMUTABLE: &str = "public, max-age=31536000, immutable";
const THEME_INIT_JS: &str = r#"(function(){try{var d=document.documentElement;var el=document.getElementById('site-appearance');var cfg=el?JSON.parse(el.textContent||'{}'):{};var saved=localStorage.getItem('omi_theme_mode')||localStorage.getItem('omi_color_mode');var mode=(saved==='light'||saved==='dark'||saved==='system')?saved:(cfg.default_color_mode||'dark');var isDark=mode==='dark'||(mode==='system'&&window.matchMedia&&window.matchMedia('(prefers-color-scheme: dark)').matches);if(isDark){d.classList.add('dark');}else{d.classList.remove('dark');}var schemes=cfg.derived_schemes||[];if(schemes.length){var sc=null;for(var i=0;i<schemes.length;i++){if(Boolean(schemes[i]&&schemes[i].is_dark)===isDark){sc=schemes[i];break;}}sc=sc||schemes[cfg.active_scheme_index||0]||schemes[0];if(sc&&sc.css_vars){for(var k in sc.css_vars){if(Object.prototype.hasOwnProperty.call(sc.css_vars,k)){d.style.setProperty(k,sc.css_vars[k]);}}}}var typo=cfg.typography||{};if(typo.radius){d.setAttribute('data-omi-radius',typo.radius);}if(typo.shadow){d.setAttribute('data-omi-shadow',typo.shadow);}if(typo.density){d.setAttribute('data-omi-density',typo.density);}if(typo.button_style){d.setAttribute('data-omi-btn',typo.button_style);}if(typo.border_scope){d.setAttribute('data-omi-border',typo.border_scope);}}catch(_){}})();"#;

static THEME_INIT_HASH: LazyLock<String> =
    LazyLock::new(|| format!("{:016x}", fnv1a_64(THEME_INIT_JS.as_bytes())));

pub async fn serve_theme_init_js() -> Response {
    let bytes = Bytes::from_static(THEME_INIT_JS.as_bytes());
    let mut r = Response::new(Body::from(bytes));
    *r.status_mut() = StatusCode::OK;
    let h = r.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/javascript; charset=utf-8"),
    );
    h.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static(CC_IMMUTABLE),
    );
    r
}

fn escape_html_attr(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

fn escape_script_json(s: &str) -> String {
    s.replace("</", "<\\/")
        .replace("<!--", "<\\!--")
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029")
}

#[derive(Debug, PartialEq, Eq)]
enum SpaLayoutRoute<'a> {
    Home,
    Pricing,
    Custom(&'a str),
}

fn resolve_spa_layout_route(req_path: &str) -> Option<SpaLayoutRoute<'_>> {
    let trimmed = req_path.trim_end_matches('/');
    match trimmed {
        "" | "/" => Some(SpaLayoutRoute::Home),
        "/pricing" | "/plans" => Some(SpaLayoutRoute::Pricing),
        _ => {
            let slug = trimmed.strip_prefix("/p/")?;
            if !slug.is_empty()
                && slug.len() <= 64
                && slug
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
            {
                Some(SpaLayoutRoute::Custom(slug))
            } else {
                None
            }
        }
    }
}

/// Renders the SPA `index.html` with route-aware SEO meta tags + zero-FOUC `#site-appearance` + `/theme-init.js`.
pub async fn serve_spa_with_meta(
    source: &WebAssetSource,
    state: &AppState,
    m: &Method,
    req_path: &str,
    req_h: &HeaderMap,
) -> Response {
    let clean = clean_rel_path(req_path).unwrap_or_default();
    let has_ext = !clean.is_empty() && clean.rsplit('/').next().is_some_and(|b| b.contains('.'));
    if *m != Method::GET || has_ext {
        return serve_spa_request(source, m, req_path, req_h).await;
    }
    let raw_html: Option<Vec<u8>> = match source {
        WebAssetSource::Embedded { .. } => {
            EMBEDDED_INDEX.get("index.html").map(|a| a.bytes.to_vec())
        }
        WebAssetSource::Disk { root, .. } => tokio::fs::read(root.join("index.html")).await.ok(),
    };
    let Some(bytes) = raw_html else {
        return serve_spa_request(source, m, req_path, req_h).await;
    };
    let Ok(mut html) = String::from_utf8(bytes) else {
        return serve_spa_request(source, m, req_path, req_h).await;
    };
    let mut title = "Oh-My-Images".to_string();
    let mut desc = String::new();
    let mut kw = String::new();
    let mut og_img = String::new();
    let mut appearance_json = "{}".to_string();

    if let Some(svc) = state.services() {
        let snap = svc.settings.snapshot().await;
        let site_title = snap.get_string("site", "title", "Oh-My-Images");
        if !site_title.is_empty() {
            title = site_title.to_string();
        }
        desc = snap.get_string("site", "description", "").to_string();
        let def_mode = snap
            .get_string("appearance", "default_color_mode", "dark")
            .to_string();

        // Route-aware SEO & published blocks from page_layouts (home / pricing / custom /p/:slug)
        let route = resolve_spa_layout_route(req_path);
        let mut published_home_blocks: Option<serde_json::Value> = None;
        let mut published_pricing_blocks: Option<serde_json::Value> = None;
        let mut published_custom: Option<(String, String, serde_json::Value)> = None;
        if let Some(ref r) = route {
            let slug_owned = match r {
                SpaLayoutRoute::Home => "home".to_string(),
                SpaLayoutRoute::Pricing => "pricing".to_string(),
                SpaLayoutRoute::Custom(s) => s.to_ascii_lowercase(),
            };
            if let Ok(layout) = svc.appearance.get_layout(&slug_owned).await {
                let kind_ok = match r {
                    SpaLayoutRoute::Home => layout.page_kind == "home",
                    SpaLayoutRoute::Pricing => layout.page_kind == "pricing",
                    SpaLayoutRoute::Custom(_) => layout.page_kind == "custom",
                };
                let has_published = layout
                    .published_blocks
                    .as_array()
                    .is_some_and(|a| !a.is_empty());
                let apply_meta =
                    kind_ok && (!matches!(r, SpaLayoutRoute::Custom(_)) || has_published);
                if apply_meta {
                    if !layout.seo_title.trim().is_empty() {
                        title = layout.seo_title.clone();
                    } else if matches!(r, SpaLayoutRoute::Custom(_))
                        && !layout.title.trim().is_empty()
                    {
                        title = layout.title.clone();
                    }
                    if !layout.seo_description.trim().is_empty() {
                        desc = layout.seo_description;
                    }
                    kw = layout.seo_keywords;
                    og_img = layout.og_image;
                    if has_published {
                        match r {
                            SpaLayoutRoute::Home => {
                                published_home_blocks = Some(layout.published_blocks);
                            }
                            SpaLayoutRoute::Pricing => {
                                published_pricing_blocks = Some(layout.published_blocks);
                            }
                            SpaLayoutRoute::Custom(_) => {
                                let page_title = if !layout.seo_title.trim().is_empty() {
                                    layout.seo_title
                                } else {
                                    layout.title
                                };
                                published_custom =
                                    Some((slug_owned, page_title, layout.published_blocks));
                            }
                        }
                    }
                }
            }
        }
        if let Ok(app) = svc.appearance.get_site_appearance().await
            && let Ok(mut v) = serde_json::to_value(&app)
        {
            if let Some(obj) = v.as_object_mut() {
                obj.insert(
                    "default_color_mode".into(),
                    serde_json::Value::String(def_mode),
                );
                if let Some(pb) = published_home_blocks {
                    obj.insert("published_home_blocks".into(), pb);
                }
                if let Some(pb) = published_pricing_blocks {
                    obj.insert("published_pricing_blocks".into(), pb);
                }
                if let Some((cslug, ctitle, cblocks)) = published_custom {
                    obj.insert(
                        "published_custom_slug".into(),
                        serde_json::Value::String(cslug),
                    );
                    obj.insert(
                        "published_custom_title".into(),
                        serde_json::Value::String(ctitle),
                    );
                    obj.insert("published_custom_blocks".into(), cblocks);
                }
            }
            if let Ok(s) = serde_json::to_string(&v) {
                appearance_json = s;
            }
        }
    }

    let mut head_inject = String::new();
    if !desc.is_empty() {
        head_inject.push_str(&format!(
            "<meta name=\"description\" content=\"{}\" />",
            escape_html_attr(&desc)
        ));
        head_inject.push_str(&format!(
            "<meta property=\"og:description\" content=\"{}\" />",
            escape_html_attr(&desc)
        ));
    }
    if !kw.is_empty() {
        head_inject.push_str(&format!(
            "<meta name=\"keywords\" content=\"{}\" />",
            escape_html_attr(&kw)
        ));
    }
    head_inject.push_str(&format!(
        "<meta property=\"og:title\" content=\"{}\" />",
        escape_html_attr(&title)
    ));
    if !og_img.is_empty() {
        head_inject.push_str(&format!(
            "<meta property=\"og:image\" content=\"{}\" />",
            escape_html_attr(&og_img)
        ));
    }
    head_inject.push_str(&format!(
        "<script type=\"application/json\" id=\"site-appearance\">{}</script><script src=\"/theme-init.js?v={}\"></script>",
        escape_script_json(&appearance_json),
        *THEME_INIT_HASH
    ));

    // Replace <title>...</title> if present, and inject meta + zero-FOUC theme-init before </head>
    if let (Some(t0), Some(t1)) = (html.find("<title>"), html.find("</title>"))
        && t0 < t1
    {
        html.replace_range(t0 + 7..t1, &escape_html_attr(&title));
    }
    if let Some(head_end) = html.find("</head>") {
        html.insert_str(head_end, &head_inject);
    }
    let out = Bytes::from(html.into_bytes());
    let mut r = Response::new(Body::from(out));
    *r.status_mut() = StatusCode::OK;
    let h = r.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/html; charset=utf-8"),
    );
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    r
}
static EMBEDDED_WEBDIST: Dir<'_> = include_dir!("$OMI_WEBDIST_DIR");

struct PrebuiltAsset {
    bytes: Bytes,
    ct: HeaderValue,
    cl: HeaderValue,
    etag: HeaderValue,
    cc: HeaderValue,
}

fn cc_for(rel: &str) -> HeaderValue {
    HeaderValue::from_static(if rel.starts_with("assets/") {
        CC_IMMUTABLE
    } else {
        "no-cache"
    })
}

fn mime_for(path: &str) -> &'static str {
    mime_guess::from_path(path)
        .first_raw()
        .unwrap_or("application/octet-stream")
}

fn build_prebuilt(path: &str, data: &'static [u8]) -> PrebuiltAsset {
    PrebuiltAsset {
        bytes: Bytes::from_static(data),
        ct: static_mime_header(mime_for(path))
            .unwrap_or_else(|| HeaderValue::from_static("application/octet-stream")),
        cl: HeaderValue::from(data.len() as u64),
        etag: HeaderValue::from_str(&format!("\"w-{:016x}\"", fnv1a_64(data)))
            .unwrap_or_else(|_| HeaderValue::from_static("\"w-0\"")),
        cc: cc_for(path),
    }
}

static EMBEDDED_INDEX: LazyLock<HashMap<&'static str, PrebuiltAsset>> = LazyLock::new(|| {
    fn walk(dir: &Dir<'static>, map: &mut HashMap<&'static str, PrebuiltAsset>) {
        for f in dir.files() {
            if let Some(p) = f.path().to_str() {
                map.insert(p, build_prebuilt(p, f.contents()));
            }
        }
        for sub in dir.dirs() {
            walk(sub, map);
        }
    }
    let mut files = HashMap::new();
    walk(&EMBEDDED_WEBDIST, &mut files);
    files
});

#[derive(Debug, Clone)]
pub enum WebAssetSource {
    Disk { root: PathBuf, origin: String },
    Embedded { origin: String },
}

impl WebAssetSource {
    #[inline]
    pub fn origin(&self) -> &str {
        match self {
            Self::Disk { origin, .. } | Self::Embedded { origin } => origin,
        }
    }
}

pub fn resolve_web_assets(web_dir: &str) -> WebAssetSource {
    let t = web_dir.trim();
    if !t.is_empty() {
        return WebAssetSource::Disk {
            root: PathBuf::from(t),
            origin: format!("flag:{t}"),
        };
    }
    if EMBEDDED_WEBDIST.get_file("index.html").is_some_and(|i| {
        !i.contents()
            .windows(PLACEHOLDER_MARKER.len())
            .any(|w| w == PLACEHOLDER_MARKER)
    }) {
        return WebAssetSource::Embedded {
            origin: "embedded".into(),
        };
    }
    let dist = PathBuf::from("web").join("dist");
    if dist.join("index.html").is_file() {
        WebAssetSource::Disk {
            root: dist,
            origin: "disk:web/dist".into(),
        }
    } else {
        WebAssetSource::Embedded {
            origin: "embedded-placeholder".into(),
        }
    }
}

#[inline]
fn clean_rel_path(raw: &str) -> Option<Cow<'_, str>> {
    let s = raw.trim_start_matches('/');
    if s.is_empty() || s == "." {
        return Some(Cow::Borrowed(""));
    }
    if !["..", "\\", "//", "/./"].iter().any(|b| s.contains(b))
        && !s.starts_with("./")
        && !s.ends_with("/.")
    {
        return Some(Cow::Borrowed(s.trim_end_matches('/')));
    }
    let parts: Option<Vec<&str>> = Path::new(s)
        .components()
        .filter(|c| !matches!(c, Component::CurDir))
        .map(|c| match c {
            Component::Normal(seg) => seg.to_str().filter(|x| !x.is_empty()),
            _ => None,
        })
        .collect();
    Some(Cow::Owned(parts?.join("/")))
}

#[inline]
fn asset_resp(
    st: StatusCode,
    m: &Method,
    bytes: Bytes,
    hdrs: (
        Option<HeaderValue>,
        HeaderValue,
        Option<HeaderValue>,
        Option<HeaderValue>,
    ),
) -> Response {
    let body = if st == StatusCode::NOT_MODIFIED || *m == Method::HEAD {
        Body::empty()
    } else {
        Body::from(bytes)
    };
    let mut r = Response::new(body);
    *r.status_mut() = st;
    let h = r.headers_mut();
    h.reserve(10);
    if let Some(v) = hdrs.0 {
        h.insert(header::CONTENT_TYPE, v);
    }
    h.insert(header::CACHE_CONTROL, hdrs.1);
    if let Some(v) = hdrs.2 {
        h.insert(header::ETAG, v);
    }
    if st != StatusCode::NOT_MODIFIED
        && let Some(v) = hdrs.3
    {
        h.insert(header::CONTENT_LENGTH, v);
    }
    r
}

fn serve_embedded_rel(rel: &str, m: &Method, req_h: &HeaderMap) -> Option<Response> {
    let a = EMBEDDED_INDEX.get(rel)?;
    let st = if if_none_match_matches(req_h, a.etag.as_bytes()) {
        StatusCode::NOT_MODIFIED
    } else {
        StatusCode::OK
    };
    Some(asset_resp(
        st,
        m,
        a.bytes.clone(),
        (
            Some(a.ct.clone()),
            a.cc.clone(),
            Some(a.etag.clone()),
            Some(a.cl.clone()),
        ),
    ))
}

/// Streams a single relative file beneath `root` via `tower_http::services::ServeDir`
/// with precompressed `.br`/`.gz`, `Range`, `HEAD`, and `If-Modified-Since` support.
pub(crate) async fn serve_dir_file(
    root: &Path,
    rel: &str,
    m: &Method,
    req_h: &HeaderMap,
) -> Option<Response> {
    let mut builder = Request::builder().method(m.clone()).uri(format!("/{rel}"));
    for name in [
        header::ACCEPT_ENCODING,
        header::IF_MODIFIED_SINCE,
        header::IF_UNMODIFIED_SINCE,
        header::RANGE,
        header::IF_RANGE,
    ] {
        for v in req_h.get_all(&name) {
            builder = builder.header(name.clone(), v.clone());
        }
    }
    let req = builder.body(Body::empty()).ok()?;
    let mut svc = ServeDir::new(root)
        .precompressed_br()
        .precompressed_gzip()
        .append_index_html_on_directories(false);
    let resp = svc.try_call(req).await.ok()?;
    matches!(
        resp.status(),
        StatusCode::OK
            | StatusCode::PARTIAL_CONTENT
            | StatusCode::NOT_MODIFIED
            | StatusCode::RANGE_NOT_SATISFIABLE
    )
    .then(|| resp.map(Body::new))
}

pub async fn serve_spa_request(
    source: &WebAssetSource,
    m: &Method,
    req_path: &str,
    req_h: &HeaderMap,
) -> Response {
    let nf = || StatusCode::NOT_FOUND.into_response();
    let Some(clean) = matches!(*m, Method::GET | Method::HEAD)
        .then(|| clean_rel_path(req_path))
        .flatten()
    else {
        return nf();
    };
    let has_ext = !clean.is_empty() && clean.rsplit('/').next().is_some_and(|b| b.contains('.'));

    match source {
        WebAssetSource::Embedded { .. } => {
            if !clean.is_empty() {
                if let Some(r) = serve_embedded_rel(&clean, m, req_h) {
                    return r;
                }
                if has_ext {
                    return nf();
                }
            }
            serve_embedded_rel("index.html", m, req_h).unwrap_or_else(nf)
        }
        WebAssetSource::Disk { root, .. } => {
            if !clean.is_empty() {
                if let Some(mut r) = serve_dir_file(root, &clean, m, req_h).await {
                    r.headers_mut()
                        .insert(header::CACHE_CONTROL, cc_for(&clean));
                    return r;
                }
                if has_ext {
                    return nf();
                }
            }
            match serve_dir_file(root, "index.html", m, req_h).await {
                Some(mut r) => {
                    let is_ok = r.status() == StatusCode::OK;
                    let h = r.headers_mut();
                    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
                    if is_ok {
                        h.insert(
                            header::CONTENT_TYPE,
                            HeaderValue::from_static("text/html; charset=utf-8"),
                        );
                    }
                    r
                }
                None => nf(),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spa_layout_route_resolves_home_pricing_and_custom_slugs() {
        assert_eq!(resolve_spa_layout_route("/"), Some(SpaLayoutRoute::Home));
        assert_eq!(resolve_spa_layout_route(""), Some(SpaLayoutRoute::Home));
        assert_eq!(
            resolve_spa_layout_route("/pricing"),
            Some(SpaLayoutRoute::Pricing)
        );
        assert_eq!(
            resolve_spa_layout_route("/plans/"),
            Some(SpaLayoutRoute::Pricing)
        );
        assert_eq!(
            resolve_spa_layout_route("/p/about-us"),
            Some(SpaLayoutRoute::Custom("about-us"))
        );
        assert_eq!(resolve_spa_layout_route("/p/"), None);
        assert_eq!(resolve_spa_layout_route("/p/nested/slug"), None);
        assert_eq!(resolve_spa_layout_route("/p/../etc"), None);
        assert_eq!(resolve_spa_layout_route("/admin"), None);
    }
}
