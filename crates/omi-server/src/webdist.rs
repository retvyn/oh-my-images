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

const PLACEHOLDER_MARKER: &[u8] = b"OMI_PLACEHOLDER_WEBDIST";
const CC_IMMUTABLE: &str = "public, max-age=31536000, immutable";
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
