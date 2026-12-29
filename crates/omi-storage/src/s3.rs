use std::net::IpAddr;
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use chrono::{DateTime, Utc};
use omi_net::sigv4::{
    EMPTY_PAYLOAD_SHA256, SigV4Credentials, UNSIGNED_PAYLOAD, canonical_query_string, presign_url,
    sha256_hex_buf, sign_headers,
};
use quick_xml::escape::escape as xml_escape;
use reqwest::{Body, Client, Method, StatusCode};

use crate::error::{StorageError, StorageResult};
use crate::types::{
    ByteStream, CompletedPart, ListResult, MultipartUploader, ObjectInfo, PROVIDER_COS,
    PROVIDER_OSS, PROVIDER_QINIU, PROVIDER_R2, PROVIDER_S3, StorageDriver, StorageOptions,
    collect_stream, storage_meta,
};
use crate::util::*;

const DEFAULT_PRESIGN_TTL: Duration = Duration::from_secs(15 * 60);

#[derive(Debug, Clone)]
pub struct S3Driver {
    provider: String,
    scheme: String,
    is_https: bool,
    request_host: String,
    origin: String,
    path_prefix: String,
    region: String,
    bucket: String,
    access_key: String,
    secret_key: String,
    url_prefix: String,
    custom_headers: Vec<(String, String)>,
    client: Client,
}

enum S3Body<'a> {
    Empty,
    Init(&'a str),
    Put(Bytes, &'a str, bool),
    Stream(ByteStream, u64, &'a str),
    Part(Bytes),
    Xml(String),
}

impl S3Driver {
    pub fn new_qiniu(mut opts: StorageOptions) -> StorageResult<Self> {
        if opts.region.trim().is_empty() {
            opts.region = "cn-east-1".into();
        }
        if opts.endpoint.trim().is_empty() {
            opts.endpoint = format!("https://s3.{}.qiniucs.com", opts.region.trim());
        }
        Self::new(PROVIDER_QINIU, opts)
    }

    pub fn new(provider: &str, opts: StorageOptions) -> StorageResult<Self> {
        let p = or_str(provider.trim(), PROVIDER_S3).to_ascii_lowercase();
        let (raw_ep, bucket) = (
            opts.endpoint.trim(),
            validate_bucket_name(&p, &opts.bucket)?,
        );
        bail_cfg!(
            !raw_ep.is_empty(),
            "storage/{p}: endpoint and bucket required"
        );
        let url_prefix = validate_url_prefix(&p, &opts.url_prefix)?;
        let parsed = parse_storage_endpoint_url(&p, raw_ep, true)?;
        let host = parsed
            .host_str()
            .ok_or_else(|| inv_cfg(format!("storage/{p}: missing host")))?
            .to_owned();
        let def_reg = match p.as_str() {
            PROVIDER_R2 => "auto",
            PROVIDER_OSS => "oss-cn-hangzhou",
            PROVIDER_COS => "ap-shanghai",
            PROVIDER_QINIU => "cn-east-1",
            _ => "us-east-1",
        };
        let region = or_str(opts.region.trim(), def_reg).to_owned();
        let ch = host.trim_matches(['[', ']']);
        let vhost = matches!(p.as_str(), PROVIDER_OSS | PROVIDER_COS)
            || [
                ".amazonaws.com",
                ".aliyuncs.com",
                ".myqcloud.com",
                ".qiniucs.com",
            ]
            .iter()
            .any(|s| ch.ends_with(s));
        let use_path_style = opts.use_path_style
            || !vhost
            || p == PROVIDER_R2
            || bucket.contains('.')
            || ch.eq_ignore_ascii_case("localhost")
            || ch.ends_with(".localhost")
            || ch.ends_with(".r2.cloudflarestorage.com")
            || ch.parse::<IpAddr>().is_ok();
        let scheme = parsed.scheme().to_owned();
        let is_https = scheme == "https";
        let def_port =
            (!is_https && parsed.port() == Some(80)) || (is_https && parsed.port() == Some(443));
        let base_host = match parsed.port() {
            Some(port) if !def_port => format!("{host}:{port}"),
            _ => host,
        };
        let (request_host, path_prefix) = if use_path_style {
            (base_host, format!("/{bucket}"))
        } else {
            (format!("{bucket}.{base_host}"), String::new())
        };
        let origin = format!("{scheme}://{request_host}");
        let mut custom_headers = Vec::with_capacity(opts.custom_params.len());
        for (k, v) in &opts.custom_params {
            let kt = k.trim();
            if kt.is_empty() {
                continue;
            }
            if kt.eq_ignore_ascii_case("ACL") {
                if !v.trim().is_empty() {
                    custom_headers.push(("x-amz-acl".into(), v.trim().into()));
                }
            } else {
                let low = kt.to_ascii_lowercase();
                let name = if low.starts_with("x-amz-") {
                    low
                } else {
                    format!("x-amz-meta-{low}")
                };
                custom_headers.push((name, v.clone()));
            }
        }
        let client = build_metadata_safe_http_client(&p, Duration::from_secs(300), &parsed)?;
        Ok(Self {
            provider: p,
            scheme,
            is_https,
            request_host,
            origin,
            path_prefix,
            region,
            bucket,
            access_key: opts.access_key,
            secret_key: opts.secret_key,
            url_prefix,
            custom_headers,
            client,
        })
    }

    fn creds(&self) -> SigV4Credentials<'_> {
        SigV4Credentials {
            access_key: &self.access_key,
            secret_key: &self.secret_key,
            region: &self.region,
            service: "s3",
        }
    }

    fn raw_path(&self, key: &str) -> String {
        if key.is_empty() {
            if self.path_prefix.is_empty() {
                "/".into()
            } else {
                self.path_prefix.clone()
            }
        } else {
            format!("{}/{key}", self.path_prefix)
        }
    }

    pub fn signed_url_at(
        &self,
        key: &str,
        ttl: Duration,
        now: DateTime<Utc>,
    ) -> StorageResult<String> {
        let clean = validate_clean_key(key)?;
        let secs = ttl.as_secs().max(if ttl.is_zero() {
            DEFAULT_PRESIGN_TTL.as_secs()
        } else {
            1
        });
        let path = self.raw_path(clean);
        Ok(presign_url(
            &self.creds(),
            "GET",
            &self.scheme,
            &self.request_host,
            &path,
            &[],
            secs,
            now,
        ))
    }

    fn put_headers(&self, ct: &str, if_none_match: bool) -> Vec<(String, String)> {
        let mut h = Vec::with_capacity(1 + usize::from(if_none_match) + self.custom_headers.len());
        h.push((
            "content-type".into(),
            or_str(ct, "application/octet-stream").into(),
        ));
        if if_none_match {
            h.push(("if-none-match".into(), "*".into()));
        }
        h.extend(self.custom_headers.iter().cloned());
        h
    }

    async fn send_raw(
        &self,
        m: Method,
        key: &str,
        q: &[(&str, &str)],
        payload: S3Body<'_>,
    ) -> StorageResult<reqwest::Response> {
        let raw_path = self.raw_path(key);
        let mut extra = Vec::new();
        let hash_buf;
        let (body, len, hash) = match payload {
            S3Body::Empty => (None, None, EMPTY_PAYLOAD_SHA256),
            S3Body::Init(ct) => {
                extra = self.put_headers(ct, false);
                (None, Some(0), EMPTY_PAYLOAD_SHA256)
            }
            S3Body::Put(b, ct, inm) => {
                extra = self.put_headers(ct, inm);
                let l = b.len() as u64;
                let h = if self.is_https {
                    UNSIGNED_PAYLOAD
                } else {
                    hash_buf = sha256_hex_buf(&b);
                    std::str::from_utf8(&hash_buf).unwrap_or(UNSIGNED_PAYLOAD)
                };
                (Some(Body::from(b)), Some(l), h)
            }
            S3Body::Part(b) => {
                let l = b.len() as u64;
                let h = if self.is_https {
                    UNSIGNED_PAYLOAD
                } else {
                    hash_buf = sha256_hex_buf(&b);
                    std::str::from_utf8(&hash_buf).unwrap_or(UNSIGNED_PAYLOAD)
                };
                (Some(Body::from(b)), Some(l), h)
            }
            S3Body::Xml(x) => {
                extra.push(("content-type".into(), "application/xml".into()));
                let b = Bytes::from(x);
                hash_buf = sha256_hex_buf(&b);
                let l = b.len() as u64;
                let h = std::str::from_utf8(&hash_buf).unwrap_or(UNSIGNED_PAYLOAD);
                (Some(Body::from(b)), Some(l), h)
            }
            S3Body::Stream(s, l, ct) => {
                extra = self.put_headers(ct, false);
                (Some(Body::wrap_stream(s)), Some(l), UNSIGNED_PAYLOAD)
            }
        };
        let sig = sign_headers(
            &self.creds(),
            m.as_str(),
            &raw_path,
            q,
            &self.request_host,
            &extra,
            hash,
            Utc::now(),
        );
        let ep = encode_path_cow(&raw_path);
        let url = if q.is_empty() {
            format!("{}{ep}", self.origin)
        } else {
            format!("{}{ep}?{}", self.origin, canonical_query_string(q))
        };
        let sh = [
            ("x-amz-date", sig.amz_date.as_str()),
            ("x-amz-content-sha256", sig.payload_hash.as_str()),
            ("authorization", sig.authorization.as_str()),
        ];
        let hdrs = extra
            .iter()
            .filter(|(k, _)| !k.eq_ignore_ascii_case("host"))
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .chain(sh);
        send_http(
            &self.client,
            m,
            &url,
            hdrs,
            body,
            len,
            &self.provider,
            || "http request failed".to_owned(),
        )
        .await
    }

    async fn exec_clean(
        &self,
        m: Method,
        clean_key: &str,
        q: &[(&str, &str)],
        body: S3Body<'_>,
    ) -> StorageResult<reqwest::Response> {
        let resp = self.send_raw(m.clone(), clean_key, q, body).await?;
        if resp.status().is_success()
            || (m == Method::DELETE && resp.status() == StatusCode::NOT_FOUND)
        {
            return Ok(resp);
        }
        Err(self
            .map_err(m.as_str(), or_str(clean_key, &self.bucket), resp)
            .await)
    }

    async fn exec(
        &self,
        m: Method,
        key: &str,
        q: &[(&str, &str)],
        body: S3Body<'_>,
    ) -> StorageResult<reqwest::Response> {
        let k = if key.is_empty() {
            ""
        } else {
            validate_clean_key(key)?
        };
        self.exec_clean(m, k, q, body).await
    }

    async fn map_err(&self, op: &str, key: &str, resp: reqwest::Response) -> StorageError {
        let st = resp.status();
        let body = omi_net::http::read_capped_bytes(resp, 16 * 1024)
            .await
            .unwrap_or_default();
        let snip = &body[..];
        let detail = match parse_s3_error(snip) {
            Some((c, _))
                if matches!(c.as_str(), "NoSuchKey" | "NoSuchUpload")
                    || st == StatusCode::NOT_FOUND =>
            {
                return StorageError::NotFound;
            }
            Some((c, m))
                if matches!(
                    c.as_str(),
                    "AccessDenied" | "InvalidAccessKeyId" | "SignatureDoesNotMatch"
                ) =>
            {
                return StorageError::Auth(format!("{c}: {m}"));
            }
            Some((c, m)) => format!(" ({c}: {m})"),
            None if st == StatusCode::NOT_FOUND => return StorageError::NotFound,
            None => format!(": {}", String::from_utf8_lossy(snip).trim()),
        };
        StorageError::backend(
            &self.provider,
            format!("{op} {key}: HTTP {}{detail}", st.as_u16()),
        )
    }
}

#[async_trait]
impl StorageDriver for S3Driver {
    storage_meta!(@field provider, multipart);
    async fn put(&self, key: &str, data: Bytes, ct: &str) -> StorageResult<()> {
        self.exec(Method::PUT, key, &[], S3Body::Put(data, ct, false))
            .await?;
        Ok(())
    }
    async fn put_if_absent(&self, key: &str, data: Bytes, ct: &str) -> StorageResult<bool> {
        let k = validate_clean_key(key)?;
        let resp = self
            .send_raw(Method::PUT, k, &[], S3Body::Put(data, ct, true))
            .await?;
        if resp.status().is_success() {
            Ok(true)
        } else if resp.status() == StatusCode::PRECONDITION_FAILED {
            Ok(false)
        } else {
            Err(self.map_err("PUT", k, resp).await)
        }
    }
    async fn put_stream(
        &self,
        key: &str,
        stream: ByteStream,
        size: Option<u64>,
        ct: &str,
    ) -> StorageResult<()> {
        let Some(sz) = size else {
            return self.put(key, collect_stream(stream).await?, ct).await;
        };
        self.exec(Method::PUT, key, &[], S3Body::Stream(stream, sz, ct))
            .await?;
        Ok(())
    }
    async fn get(&self, key: &str) -> StorageResult<(ByteStream, ObjectInfo)> {
        let k = validate_clean_key(key)?;
        let r = self.exec_clean(Method::GET, k, &[], S3Body::Empty).await?;
        Ok(resp_stream(&self.provider, k, k, r, None))
    }
    async fn stat(&self, key: &str) -> StorageResult<ObjectInfo> {
        let k = validate_clean_key(key)?;
        let r = self.exec_clean(Method::HEAD, k, &[], S3Body::Empty).await?;
        Ok(hdr_info(k, k, r.headers(), None, None))
    }
    async fn delete(&self, key: &str) -> StorageResult<()> {
        self.exec(Method::DELETE, key, &[], S3Body::Empty).await?;
        Ok(())
    }
    async fn list(
        &self,
        prefix: &str,
        token: Option<&str>,
        max_keys: usize,
    ) -> StorageResult<ListResult> {
        validate_list_prefix(prefix)?;
        let max_s = list_limit(max_keys).to_string();
        let mut q = vec![("list-type", "2"), ("max-keys", max_s.as_str())];
        if !prefix.is_empty() {
            q.push(("prefix", prefix));
        }
        if let Some(t) = token.filter(|s| !s.is_empty()) {
            q.push(("continuation-token", t));
        }
        let r = self.exec(Method::GET, "", &q, S3Body::Empty).await?;
        parse_list_v2(
            &self.provider,
            &omi_net::http::read_capped_bytes(r, 16 << 20)
                .await
                .berr(&self.provider, "list body")?,
        )
    }
    async fn signed_url(&self, key: &str, ttl: Duration) -> StorageResult<String> {
        self.signed_url_at(key, ttl, Utc::now())
    }
    async fn test_connection(&self) -> StorageResult<()> {
        let r = self.send_raw(Method::HEAD, "", &[], S3Body::Empty).await?;
        if r.status().is_success() {
            return Ok(());
        }
        let nf = StorageError::backend(
            &self.provider,
            format!("bucket {:?} not found", self.bucket),
        );
        ensure!(r.status() != StatusCode::NOT_FOUND, nf);
        Err(self.map_err("head_bucket", &self.bucket, r).await)
    }
}

#[async_trait]
impl MultipartUploader for S3Driver {
    async fn initiate_multipart(&self, key: &str, ct: &str) -> StorageResult<String> {
        let r = self
            .exec(Method::POST, key, &[("uploads", "")], S3Body::Init(ct))
            .await?;
        let xml = omi_net::http::read_capped_bytes(r, 64 * 1024)
            .await
            .berr(&self.provider, "init body")?;
        let id = xml_tags(
            &self.provider,
            "InitiateMultipartUpload",
            &xml,
            None,
            &["UploadId"],
        )?
        .pop()
        .flatten();
        id.filter(|s| !s.is_empty())
            .ok_or_else(|| StorageError::backend(&self.provider, "missing UploadId"))
    }
    async fn upload_part(
        &self,
        key: &str,
        uid: &str,
        pn: u32,
        data: Bytes,
    ) -> StorageResult<String> {
        let pns = pn.to_string();
        let q = [("partNumber", pns.as_str()), ("uploadId", uid)];
        let r = self.exec(Method::PUT, key, &q, S3Body::Part(data)).await?;
        Ok(hdr_str(r.headers(), "etag")
            .unwrap_or("")
            .trim_matches('"')
            .to_owned())
    }
    async fn complete_multipart(
        &self,
        key: &str,
        uid: &str,
        parts: &[CompletedPart],
    ) -> StorageResult<()> {
        let mut xml =
            String::from(r#"<?xml version="1.0" encoding="UTF-8"?><CompleteMultipartUpload>"#);
        for p in sort_parts(parts) {
            let et = xml_escape(format!("\"{}\"", p.etag.trim_matches('"')));
            std::fmt::Write::write_fmt(
                &mut xml,
                format_args!(
                    "<Part><PartNumber>{}</PartNumber><ETag>{et}</ETag></Part>",
                    p.part_number
                ),
            )
            .ok();
        }
        xml.push_str("</CompleteMultipartUpload>");
        let r = self
            .exec(Method::POST, key, &[("uploadId", uid)], S3Body::Xml(xml))
            .await?;
        if let Some((code, msg)) = parse_s3_error(
            &omi_net::http::read_capped_bytes(r, 64 * 1024)
                .await
                .unwrap_or_default(),
        ) {
            return Err(StorageError::backend(
                &self.provider,
                format!("complete_multipart {key}: {code}: {msg}"),
            ));
        }
        Ok(())
    }
    async fn abort_multipart(&self, key: &str, uid: &str) -> StorageResult<()> {
        ignore_not_found(
            self.exec(Method::DELETE, key, &[("uploadId", uid)], S3Body::Empty)
                .await,
        )
    }
}

fn parse_s3_error(xml: &[u8]) -> Option<(String, String)> {
    let mut v = xml_tags("s3", "Error", xml, Some("Error"), &["Code", "Message"]).ok()?;
    let msg = v.pop().flatten().unwrap_or_default();
    Some((v.pop().flatten()?, msg))
}

fn parse_list_v2(provider: &str, xml: &[u8]) -> StorageResult<ListResult> {
    enum Field {
        None,
        Key,
        Size,
        ETag,
        IsTruncated,
        NextToken,
    }
    let (mut in_c, mut size, mut is_truncated) = (false, 0u64, false);
    let (mut field, mut key, mut etag) = (Field::None, String::new(), String::new());
    let (mut objects, mut next_token) = (Vec::new(), None);
    walk_xml(provider, "ListObjectsV2", xml, |ev| {
        match ev {
            XmlEv::Start("Contents") => {
                (in_c, size) = (true, 0);
                key.clear();
                etag.clear();
            }
            XmlEv::Start(l) => {
                field = match l {
                    "Key" if in_c => Field::Key,
                    "Size" if in_c => Field::Size,
                    "ETag" if in_c => Field::ETag,
                    "IsTruncated" if !in_c => Field::IsTruncated,
                    "NextContinuationToken" if !in_c => Field::NextToken,
                    _ => Field::None,
                };
            }
            XmlEv::Text(t) => match field {
                Field::Key => {
                    key.clear();
                    key.push_str(t);
                }
                Field::Size => size = t.parse().unwrap_or(0),
                Field::ETag => {
                    etag.clear();
                    etag.push_str(t.trim_matches('"'));
                }
                Field::IsTruncated => is_truncated = t.eq_ignore_ascii_case("true"),
                Field::NextToken if !t.is_empty() => next_token = Some(t.to_owned()),
                _ => {}
            },
            XmlEv::End(l) => {
                if l == "Contents" {
                    in_c = false;
                    if !key.is_empty() {
                        let ct = mime_from_ext(&key);
                        objects.push(obj_info(
                            std::mem::take(&mut key),
                            size,
                            ct,
                            std::mem::take(&mut etag),
                        ));
                    }
                }
                field = Field::None;
            }
        }
        true
    })?;
    Ok(ListResult {
        objects,
        next_continuation_token: next_token,
        is_truncated,
    })
}
