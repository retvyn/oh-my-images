use std::borrow::Cow;
use std::time::Duration;

use async_trait::async_trait;
use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use bytes::Bytes;
use chrono::Utc;
use hmac::{Hmac, KeyInit, Mac};
use md5::{Digest, Md5};
use reqwest::header::ACCEPT;
use reqwest::{Body, Client, Method, StatusCode};
use serde::Deserialize;
use sha1::Sha1;

use crate::error::{StorageError, StorageResult};
use crate::types::{
    ByteStream, CompletedPart, ListResult, MultipartUploader, ObjectInfo, PROVIDER_UPYUN,
    StorageDriver, StorageOptions, storage_meta,
};
use crate::util::*;

type HmacSha1 = Hmac<Sha1>;
const DEFAULT_UPYUN_ENDPOINT: &str = "https://v0.api.upyun.com";
const UPYUN_LIST_EOF_ITER: &str = "g2gCZAAEbmV4dGQAA2VvZg";
const ERROR_BODY_LIMIT: usize = 4096;

#[derive(Debug, Clone)]
pub struct UpyunDriver {
    bucket: String,
    operator: String,
    mac: HmacSha1,
    endpoint: String,
    url_prefix: String,
    client: Client,
}

impl UpyunDriver {
    pub fn new(opts: StorageOptions) -> StorageResult<Self> {
        let bucket = opts.bucket.trim().to_owned();
        let operator = or_str(opts.operator.trim(), opts.username.trim()).to_owned();
        bail_cfg!(
            !bucket.is_empty() && !operator.is_empty() && !opts.password.is_empty(),
            "storage/upyun: bucket, operator, password required"
        );
        let bucket = validate_bucket_name(PROVIDER_UPYUN, &bucket)?;
        let url_prefix = validate_url_prefix(PROVIDER_UPYUN, &opts.url_prefix)?;
        let ep = or_str(
            opts.endpoint.trim().trim_end_matches('/'),
            DEFAULT_UPYUN_ENDPOINT,
        )
        .to_owned();
        let parsed = parse_storage_endpoint_url(PROVIDER_UPYUN, &ep, false)?;
        let client =
            build_metadata_safe_http_client(PROVIDER_UPYUN, Duration::from_secs(300), &parsed)?;
        let pass_md5 = hex::encode(Md5::digest(opts.password.as_bytes()));
        let mac = HmacSha1::new_from_slice(pass_md5.as_bytes()).unwrap_or_else(|_| unreachable!());
        Ok(Self {
            bucket,
            operator,
            mac,
            endpoint: ep,
            url_prefix,
            client,
        })
    }

    pub fn sign_request(&self, method: &str, uri: &str, date: &str, content_md5: &str) -> String {
        let mut mac = self.mac.clone();
        for p in [
            method.as_bytes(),
            b"&",
            uri.as_bytes(),
            b"&",
            date.as_bytes(),
        ] {
            mac.update(p);
        }
        if !content_md5.is_empty() {
            mac.update(b"&");
            mac.update(content_md5.as_bytes());
        }
        format!(
            "UPYUN {}:{}",
            self.operator,
            B64.encode(mac.finalize().into_bytes())
        )
    }

    async fn do_req(
        &self,
        m: Method,
        uri: &str,
        body: Option<Body>,
        sz: Option<u64>,
        extra: &[(&str, &str)],
    ) -> StorageResult<reqwest::Response> {
        let date = Utc::now().format("%a, %d %b %Y %H:%M:%S GMT").to_string();
        let md5 = extra
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("content-md5"))
            .map_or("", |(_, v)| *v);
        let auth = self.sign_request(m.as_str(), uri, &date, md5);
        let base = [("Date", date.as_str()), ("Authorization", auth.as_str())];
        let url = format!("{}{uri}", self.endpoint);
        send_http(
            &self.client,
            m,
            &url,
            base.into_iter().chain(extra.iter().copied()),
            body,
            sz,
            PROVIDER_UPYUN,
            || "request failed".to_owned(),
        )
        .await
    }

    async fn key_req(
        &self,
        m: Method,
        key: &str,
        body: Option<(Body, Option<u64>)>,
        extra: &[(&str, &str)],
    ) -> StorageResult<reqwest::Response> {
        let uri = format!(
            "/{}/{}",
            self.bucket,
            percent_encode_path(validate_clean_key(key)?)
        );
        let (b, sz) = match body {
            Some((b, s)) => (Some(b), s),
            None => (None, (!extra.is_empty()).then_some(0)),
        };
        let ok = (m == Method::DELETE).then_some(StatusCode::NOT_FOUND);
        let resp = self.do_req(m.clone(), &uri, b, sz, extra).await?;
        check_resp(
            PROVIDER_UPYUN,
            (m.as_str(), key),
            resp,
            ok,
            ERROR_BODY_LIMIT,
        )
        .await
    }

    async fn put_body(
        &self,
        key: &str,
        body: Body,
        size: Option<u64>,
        ct: &str,
    ) -> StorageResult<()> {
        let h: &[(&str, &str)] = if ct.is_empty() {
            &[]
        } else {
            &[("Content-Type", ct)]
        };
        self.key_req(Method::PUT, key, Some((body, size)), h)
            .await?;
        Ok(())
    }
}

#[async_trait]
impl StorageDriver for UpyunDriver {
    storage_meta!(PROVIDER_UPYUN, multipart);
    async fn put(&self, key: &str, data: Bytes, ct: &str) -> StorageResult<()> {
        let len = data.len() as u64;
        self.put_body(key, Body::from(data), Some(len), ct).await
    }
    async fn put_stream(
        &self,
        key: &str,
        stream: ByteStream,
        size: Option<u64>,
        ct: &str,
    ) -> StorageResult<()> {
        self.put_body(key, Body::wrap_stream(stream), size, ct)
            .await
    }
    async fn get(&self, key: &str) -> StorageResult<(ByteStream, ObjectInfo)> {
        let resp = self.key_req(Method::GET, key, None, &[]).await?;
        let cl = resp.content_length();
        Ok(resp_stream(PROVIDER_UPYUN, key, key, resp, cl))
    }
    async fn stat(&self, key: &str) -> StorageResult<ObjectInfo> {
        let resp = self.key_req(Method::HEAD, key, None, &[]).await?;
        let h = resp.headers();
        let sz = hdr_str(h, "x-upyun-file-size")
            .and_then(|s| s.parse().ok())
            .filter(|&n| n > 0);
        Ok(hdr_info(key, key, h, sz, hdr_str(h, "content-md5")))
    }
    async fn delete(&self, key: &str) -> StorageResult<()> {
        self.key_req(Method::DELETE, key, None, &[]).await?;
        Ok(())
    }
    async fn list(
        &self,
        prefix: &str,
        token: Option<&str>,
        max_keys: usize,
    ) -> StorageResult<ListResult> {
        validate_list_prefix(prefix)?;
        let lim = list_limit(max_keys).to_string();
        let (dir_p, filt) = split_dir_prefix(prefix);
        let uri = if dir_p.is_empty() {
            format!("/{}/", self.bucket)
        } else {
            format!("/{}/{}/", self.bucket, percent_encode_path(dir_p))
        };
        let mut hdrs = vec![
            (ACCEPT.as_str(), "application/json"),
            ("x-list-limit", lim.as_str()),
        ];
        if let Some(tok) = token.filter(|s| !s.is_empty()) {
            hdrs.push(("x-list-iter", tok));
        }
        let resp = self.do_req(Method::GET, &uri, None, None, &hdrs).await?;
        if resp.status() == StatusCode::NOT_FOUND {
            return Ok(ListResult::default());
        }
        let resp = check_resp(PROVIDER_UPYUN, ("list", &uri), resp, None, 0).await?;
        Ok(parse_upyun_list(
            &omi_net::http::read_capped_bytes(resp, 16 << 20)
                .await
                .berr(PROVIDER_UPYUN, "read list body")?,
            dir_p,
            filt,
        ))
    }
    async fn test_connection(&self) -> StorageResult<()> {
        let uri = format!("/{}/", self.bucket);
        let resp = self
            .do_req(Method::GET, &uri, None, None, &[("x-list-limit", "1")])
            .await?;
        check_resp(PROVIDER_UPYUN, ("test connection", &uri), resp, None, 0).await?;
        Ok(())
    }
}

#[async_trait]
impl MultipartUploader for UpyunDriver {
    async fn initiate_multipart(&self, key: &str, ct: &str) -> StorageResult<String> {
        let h = [
            ("X-Upyun-Multi-Disorder", "true"),
            ("X-Upyun-Multi-Stage", "initiate"),
            ("X-Upyun-Multi-Type", ct),
        ];
        let resp = self.key_req(Method::PUT, key, None, &h).await?;
        hdr_str(resp.headers(), "x-upyun-multi-uuid")
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .ok_or_else(|| StorageError::backend(PROVIDER_UPYUN, "missing X-Upyun-Multi-Uuid"))
    }
    async fn upload_part(
        &self,
        key: &str,
        uid: &str,
        pn: u32,
        data: Bytes,
    ) -> StorageResult<String> {
        let (pid, len) = (pn.saturating_sub(1).to_string(), data.len() as u64);
        let h = [
            ("X-Upyun-Multi-Stage", "upload"),
            ("X-Upyun-Multi-Uuid", uid),
            ("X-Upyun-Part-Id", &pid),
        ];
        let resp = self
            .key_req(Method::PUT, key, Some((Body::from(data), Some(len))), &h)
            .await?;
        Ok(hdr_str(resp.headers(), "etag")
            .unwrap_or("")
            .trim_matches('"')
            .to_owned())
    }
    async fn complete_multipart(
        &self,
        key: &str,
        uid: &str,
        _parts: &[CompletedPart],
    ) -> StorageResult<()> {
        let h = [
            ("X-Upyun-Multi-Stage", "complete"),
            ("X-Upyun-Multi-Uuid", uid),
        ];
        self.key_req(Method::PUT, key, None, &h).await?;
        Ok(())
    }
    async fn abort_multipart(&self, key: &str, uid: &str) -> StorageResult<()> {
        ignore_not_found(
            self.key_req(Method::DELETE, key, None, &[("X-Upyun-Multi-Uuid", uid)])
                .await,
        )
    }
}

#[derive(Deserialize)]
struct UpyunListResp<'a> {
    #[serde(default, borrow)]
    files: Vec<UpyunFile<'a>>,
    #[serde(default, borrow)]
    iter: Option<Cow<'a, str>>,
}

#[derive(Deserialize)]
struct UpyunFile<'a> {
    #[serde(default, rename = "type", borrow)]
    file_type: Cow<'a, str>,
    #[serde(default, borrow)]
    name: Cow<'a, str>,
    #[serde(default)]
    length: u64,
}

fn parse_upyun_list(raw: &[u8], dir_p: &str, filt: &str) -> ListResult {
    let (mut objects, mut next_token) = (Vec::new(), None);
    let mut push = |name: &str, is_dir: bool, sz: u64| {
        if is_dir || (!filt.is_empty() && !name.starts_with(filt)) {
            return;
        }
        let key = if dir_p.is_empty() {
            name.to_owned()
        } else {
            format!("{dir_p}/{name}")
        };
        let ct = mime_from_ext(&key);
        objects.push(obj_info(key, sz, ct, ""));
    };
    if let Ok(resp) = serde_json::from_slice::<UpyunListResp<'_>>(raw) {
        for f in resp.files {
            push(
                &f.name,
                f.file_type.eq_ignore_ascii_case("folder") || f.file_type == "F",
                f.length,
            );
        }
        next_token = resp
            .iter
            .filter(|s| !s.is_empty() && s.as_ref() != UPYUN_LIST_EOF_ITER)
            .map(Cow::into_owned);
    } else {
        for line in String::from_utf8_lossy(raw).lines() {
            let p: Vec<_> = line.split('\t').collect();
            if p.len() >= 3 {
                push(p[0], p[1] == "F", p[2].parse().unwrap_or(0));
            }
        }
    }
    let is_truncated = next_token.is_some();
    ListResult {
        objects,
        next_continuation_token: next_token,
        is_truncated,
    }
}
