use std::sync::LazyLock;
use std::time::Duration;

use async_trait::async_trait;
use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use bytes::Bytes;
use percent_encoding::percent_decode_str;
use reqwest::{Body, Client, Method, StatusCode};
use url::Url;

use crate::error::{StorageError, StorageResult};
use crate::types::{
    ByteStream, ListResult, ObjectInfo, PROVIDER_WEBDAV, StorageDriver, StorageOptions,
    storage_meta,
};
use crate::util::*;

const PROPFIND_BODY: &str = r#"<?xml version="1.0" encoding="utf-8"?><d:propfind xmlns:d="DAV:"><d:prop><d:resourcetype/><d:getcontentlength/><d:getcontenttype/><d:getetag/></d:prop></d:propfind>"#;
static MKCOL: LazyLock<Method> =
    LazyLock::new(|| Method::from_bytes(b"MKCOL").unwrap_or_else(|_| unreachable!()));
static PROPFIND: LazyLock<Method> =
    LazyLock::new(|| Method::from_bytes(b"PROPFIND").unwrap_or_else(|_| unreachable!()));

#[derive(Debug, Clone)]
pub struct WebDavDriver {
    endpoint: String,
    endpoint_base_path: String,
    auth: Option<String>,
    root_dir: String,
    url_prefix: String,
    dirs: DirCache,
    client: Client,
}

impl WebDavDriver {
    pub fn new(opts: StorageOptions) -> StorageResult<Self> {
        let endpoint = opts.endpoint.trim().trim_end_matches('/').to_owned();
        bail_cfg!(!endpoint.is_empty(), "storage/webdav: endpoint is required");
        let parsed = parse_storage_endpoint_url(PROVIDER_WEBDAV, &endpoint, false)?;
        let client =
            build_metadata_safe_http_client(PROVIDER_WEBDAV, Duration::from_secs(120), &parsed)?;
        let auth = (!opts.username.is_empty() || !opts.password.is_empty()).then(|| {
            format!(
                "Basic {}",
                B64.encode(format!("{}:{}", opts.username, opts.password))
            )
        });
        let root_dir = validate_root_dir(PROVIDER_WEBDAV, &opts.root_dir)?;
        let url_prefix = validate_url_prefix(PROVIDER_WEBDAV, &opts.url_prefix)?;
        Ok(Self {
            endpoint,
            endpoint_base_path: parsed.path().trim_end_matches('/').to_owned(),
            auth,
            root_dir,
            url_prefix,
            dirs: DirCache::default(),
            client,
        })
    }

    fn url_for(&self, remote: &str) -> String {
        let enc = encode_path_cow(remote);
        if enc.starts_with('/') {
            format!("{}{enc}", self.endpoint)
        } else {
            format!("{}/{enc}", self.endpoint)
        }
    }

    async fn call(
        &self,
        m: Method,
        url: &str,
        h: &[(&str, &str)],
        body: Option<(Body, Option<u64>)>,
    ) -> StorageResult<reqwest::Response> {
        let hdrs = self
            .auth
            .as_deref()
            .map(|a| ("Authorization", a))
            .into_iter()
            .chain(h.iter().copied());
        let (b, len) = match body {
            Some((b, l)) => (Some(b), l),
            None => (None, None),
        };
        let ms = m.clone();
        send_http(&self.client, m, url, hdrs, b, len, PROVIDER_WEBDAV, || {
            format!("{} {url}", ms.as_str())
        })
        .await
    }

    async fn dav(
        &self,
        m: Method,
        r: &str,
        ok: Option<StatusCode>,
    ) -> StorageResult<reqwest::Response> {
        let resp = self.call(m.clone(), &self.url_for(r), &[], None).await?;
        check_resp(PROVIDER_WEBDAV, (m.as_str(), r), resp, ok, 0).await
    }

    async fn ensure_dirs(&self, remote: &str) -> StorageResult<()> {
        for cur in parent_dirs(remote, false) {
            if self.dirs.contains(&cur) {
                continue;
            }
            let s = self
                .call(
                    MKCOL.clone(),
                    &format!("{}/", self.url_for(&cur)),
                    &[],
                    None,
                )
                .await?
                .status();
            let ok = s.is_success()
                || matches!(
                    s,
                    StatusCode::METHOD_NOT_ALLOWED
                        | StatusCode::MOVED_PERMANENTLY
                        | StatusCode::CONFLICT
                );
            ensure!(
                ok,
                StorageError::backend(
                    PROVIDER_WEBDAV,
                    format!("mkcol {cur} failed with HTTP {}", s.as_u16())
                )
            );
            self.dirs.insert(&cur);
        }
        Ok(())
    }

    fn cache_parents(&self, remote: &str) {
        self.dirs.insert_parents(remote, false);
    }

    fn evict_parents(&self, remote: &str) {
        self.dirs.remove_parents(remote, false);
    }

    async fn propfind(&self, r: &str, depth: &str) -> StorageResult<Vec<DavEntry>> {
        let h = [
            ("Depth", depth),
            ("Content-Type", "application/xml; charset=utf-8"),
        ];
        let resp = self
            .call(
                PROPFIND.clone(),
                &self.url_for(r),
                &h,
                Some((Body::from(PROPFIND_BODY), None)),
            )
            .await?;
        let resp = check_resp(
            PROVIDER_WEBDAV,
            ("propfind", r),
            resp,
            Some(StatusCode::MULTI_STATUS),
            0,
        )
        .await?;
        parse_propfind_xml(
            &omi_net::http::read_capped_bytes(resp, 16 << 20)
                .await
                .berr(PROVIDER_WEBDAV, "read propfind body")?,
        )
    }

    fn href_to_key(&self, href: &str) -> Option<String> {
        let path = Url::parse(href).map_or_else(|_| href.to_owned(), |u| u.path().to_owned());
        let decoded = percent_decode_str(&path).decode_utf8_lossy();
        let mut rel = decoded.as_ref();
        if !self.endpoint_base_path.is_empty()
            && let Some(rest) = rel.strip_prefix(&self.endpoint_base_path)
            && (rest.is_empty() || rest.starts_with('/'))
        {
            rel = rest;
        }
        let root_owned = (!self.root_dir.starts_with('/')).then(|| format!("/{}", self.root_dir));
        let root_ref = root_owned.as_deref().unwrap_or(&self.root_dir);
        if root_ref != "/" {
            let rest = rel.strip_prefix(root_ref)?;
            if !rest.is_empty() && !rest.starts_with('/') {
                return None;
            }
            rel = rest;
        }
        let cleaned = rel.trim_matches('/');
        (!cleaned.is_empty()).then(|| cleaned.to_owned())
    }
}

#[async_trait]
impl StorageDriver for WebDavDriver {
    storage_meta!(PROVIDER_WEBDAV);
    async fn put(&self, key: &str, data: Bytes, ct: &str) -> StorageResult<()> {
        let r = remote_path(&self.root_dir, key)?;
        let mime = if ct.is_empty() { mime_from_ext(&r) } else { ct };
        let url = self.url_for(&r);
        let len = Some(data.len() as u64);
        let resp = self
            .call(
                Method::PUT,
                &url,
                &[("Content-Type", mime)],
                Some((Body::from(data.clone()), len)),
            )
            .await?;
        if matches!(resp.status(), StatusCode::CONFLICT | StatusCode::NOT_FOUND)
            && remote_parent(&r).is_some()
        {
            self.evict_parents(&r);
            self.ensure_dirs(&r).await?;
            let retry = self
                .call(
                    Method::PUT,
                    &url,
                    &[("Content-Type", mime)],
                    Some((Body::from(data), len)),
                )
                .await?;
            check_resp(PROVIDER_WEBDAV, ("put", &r), retry, None, 0).await?;
            return Ok(());
        }
        check_resp(PROVIDER_WEBDAV, ("put", &r), resp, None, 0).await?;
        self.cache_parents(&r);
        Ok(())
    }
    async fn put_stream(
        &self,
        key: &str,
        stream: ByteStream,
        size: Option<u64>,
        ct: &str,
    ) -> StorageResult<()> {
        let r = remote_path(&self.root_dir, key)?;
        if let Some(p) = remote_parent(&r)
            && !self.dirs.contains(p)
        {
            self.ensure_dirs(&r).await?;
        }
        let mime = if ct.is_empty() { mime_from_ext(&r) } else { ct };
        let resp = self
            .call(
                Method::PUT,
                &self.url_for(&r),
                &[("Content-Type", mime)],
                Some((Body::wrap_stream(stream), size)),
            )
            .await?;
        if matches!(resp.status(), StatusCode::CONFLICT | StatusCode::NOT_FOUND) {
            self.evict_parents(&r);
        }
        check_resp(PROVIDER_WEBDAV, ("put", &r), resp, None, 0).await?;
        Ok(())
    }
    async fn get(&self, key: &str) -> StorageResult<(ByteStream, ObjectInfo)> {
        let r = remote_path(&self.root_dir, key)?;
        let resp = self.dav(Method::GET, &r, None).await?;
        Ok(resp_stream(PROVIDER_WEBDAV, key, &r, resp, None))
    }
    async fn stat(&self, key: &str) -> StorageResult<ObjectInfo> {
        let r = remote_path(&self.root_dir, key)?;
        let resp = self
            .call(Method::HEAD, &self.url_for(&r), &[], None)
            .await?;
        if resp.status() == StatusCode::METHOD_NOT_ALLOWED {
            let e = self
                .propfind(&r, "0")
                .await?
                .into_iter()
                .find(|e| !e.is_collection)
                .ok_or(StorageError::NotFound)?;
            return Ok(e.into_info(key, &r));
        }
        let resp = check_resp(PROVIDER_WEBDAV, ("stat", &r), resp, None, 0).await?;
        Ok(hdr_info(key, &r, resp.headers(), None, None))
    }
    async fn delete(&self, key: &str) -> StorageResult<()> {
        let r = remote_path(&self.root_dir, key)?;
        self.dav(Method::DELETE, &r, Some(StatusCode::NOT_FOUND))
            .await?;
        Ok(())
    }
    async fn list(
        &self,
        prefix: &str,
        token: Option<&str>,
        max_keys: usize,
    ) -> StorageResult<ListResult> {
        let (clean, _, target_dir) = prepare_dir_list(&self.root_dir, prefix, true)?;
        let entries = match self.propfind(&target_dir, "1").await {
            Ok(e) => e,
            Err(StorageError::NotFound) => return Ok(ListResult::default()),
            Err(e) => return Err(e),
        };
        let objects = entries
            .into_iter()
            .filter(|e| !e.is_collection)
            .filter_map(|e| {
                let key = self.href_to_key(&e.href).filter(|k| k.starts_with(clean))?;
                let ext = key.clone();
                Some(e.into_info(key, &ext))
            })
            .collect();
        Ok(paginate_list(objects, token, max_keys))
    }
    async fn test_connection(&self) -> StorageResult<()> {
        let resp = self
            .call(Method::OPTIONS, &self.url_for(&self.root_dir), &[], None)
            .await?;
        if matches!(
            resp.status(),
            StatusCode::METHOD_NOT_ALLOWED | StatusCode::NOT_IMPLEMENTED
        ) {
            self.propfind(&self.root_dir, "0").await?;
            return Ok(());
        }
        check_resp(PROVIDER_WEBDAV, ("connect", &self.root_dir), resp, None, 0).await?;
        Ok(())
    }
}

#[derive(Default)]
struct DavEntry {
    href: String,
    size: u64,
    content_type: String,
    etag: String,
    is_collection: bool,
}

impl DavEntry {
    fn into_info(self, key: impl Into<String>, ext: &str) -> ObjectInfo {
        let ct = if self.content_type.is_empty() {
            mime_from_ext(ext).into()
        } else {
            self.content_type
        };
        obj_info(key, self.size, ct, self.etag)
    }
}

fn parse_propfind_xml(xml: &[u8]) -> StorageResult<Vec<DavEntry>> {
    enum Field {
        None,
        Href,
        Len,
        Type,
        ETag,
    }
    let (mut entries, mut cur, mut field) = (Vec::new(), None::<DavEntry>, Field::None);
    walk_xml(PROVIDER_WEBDAV, "PROPFIND", xml, |ev| {
        match ev {
            XmlEv::Start(l) => {
                if l.eq_ignore_ascii_case("response") {
                    cur = Some(DavEntry::default());
                } else if l.eq_ignore_ascii_case("collection") {
                    if let Some(c) = cur.as_mut() {
                        c.is_collection = true;
                    }
                } else {
                    field = if l.eq_ignore_ascii_case("href") {
                        Field::Href
                    } else if l.eq_ignore_ascii_case("getcontentlength") {
                        Field::Len
                    } else if l.eq_ignore_ascii_case("getcontenttype") {
                        Field::Type
                    } else if l.eq_ignore_ascii_case("getetag") {
                        Field::ETag
                    } else {
                        Field::None
                    };
                }
            }
            XmlEv::Text(t) => {
                if let Some(c) = cur.as_mut() {
                    match field {
                        Field::Href => {
                            c.href.clear();
                            c.href.push_str(t);
                        }
                        Field::Len => c.size = t.parse().unwrap_or(0),
                        Field::Type => {
                            c.content_type.clear();
                            c.content_type.push_str(t);
                        }
                        Field::ETag => {
                            c.etag.clear();
                            c.etag.push_str(t.trim_matches('"'));
                        }
                        Field::None => {}
                    }
                }
            }
            XmlEv::End(l) => {
                if l.eq_ignore_ascii_case("response")
                    && let Some(c) = cur.take()
                {
                    entries.push(c);
                }
                field = Field::None;
            }
        }
        true
    })?;
    Ok(entries)
}
