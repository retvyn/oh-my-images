use std::collections::BTreeMap;
use std::time::Duration;

use chrono::Utc;
use omi_net::error::NetError;
pub use omi_net::http::{
    DEFAULT_MAX_BODY_BYTES, MAX_REDIRECTS, SafeClientConfig, check_content_length_cap,
    read_bounded_bytes,
};
pub use omi_net::ssrf::{
    LookupFn, SsrfDnsResolver, extract_host_port, is_localhost_name, is_metadata_hostname,
    is_metadata_or_link_local_ip, is_private_or_special_ip, url_matches_allowlist,
};
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use reqwest::{Client, Method, RequestBuilder};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use url::Url;

use crate::error::{DriverError, Result};
use crate::util::*;

fn map_net_err(e: NetError) -> DriverError {
    match e {
        NetError::SsrfBlocked(m) => DriverError::SsrfBlocked(m),
        NetError::InvalidConfig(m) => DriverError::InvalidConfig(m),
        NetError::Http(m) => DriverError::HttpRequest {
            context: "http".into(),
            message: m,
        },
        NetError::BodyTooLarge { limit } => DriverError::HttpRequest {
            context: "http".into(),
            message: format!("response body exceeded limit of {limit} bytes"),
        },
    }
}

#[inline]
pub fn validate_target_url(url: &Url, bp: bool, allow: &[String]) -> Result<()> {
    omi_net::ssrf::validate_target_url(url, bp, allow).map_err(map_net_err)
}

#[derive(Clone)]
pub struct SafeHttpClient {
    inner: omi_net::http::SafeHttpClient,
}

impl SafeHttpClient {
    pub fn new(cfg: SafeClientConfig) -> Result<Self> {
        Ok(Self {
            inner: omi_net::http::SafeHttpClient::new(cfg).map_err(map_net_err)?,
        })
    }
    pub fn strict(timeout: Duration) -> Result<Self> {
        Self::new(SafeClientConfig::strict(timeout))
    }
    pub fn for_endpoint(timeout: Duration, ep: &str) -> Result<Self> {
        Self::for_endpoints(timeout, &[ep])
    }
    pub fn for_endpoints(timeout: Duration, eps: &[&str]) -> Result<Self> {
        Self::new(eps.iter().fold(SafeClientConfig::strict(timeout), |c, e| {
            c.allow_url_host(e)
        }))
    }
    pub fn inner(&self) -> &Client {
        self.inner.inner()
    }
    pub fn validate_url(&self, raw: &str) -> Result<Url> {
        self.inner.validate_url(raw).map_err(map_net_err)
    }
    pub async fn post_raw(
        &self,
        url: &str,
        body: Vec<u8>,
        hdrs: &BTreeMap<String, String>,
        max_bytes: usize,
        tag: &str,
    ) -> Result<(u16, Vec<u8>)> {
        let h: Vec<(&str, &str)> = hdrs.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        let req = self
            .inner()
            .post(self.validate_url(url)?)
            .headers(hdr_map(h, tag)?)
            .body(body);
        let resp = req.send().await.map_err(|err| {
            omi_net::http::extract_ssrf_error(&err).map_or_else(
                || DriverError::HttpRequest {
                    context: tag.into(),
                    message: err.to_string(),
                },
                DriverError::SsrfBlocked,
            )
        })?;
        let status = resp.status().as_u16();
        let cap = if max_bytes == 0 {
            DEFAULT_MAX_BODY_BYTES
        } else {
            max_bytes
        };
        let bytes = omi_net::http::read_capped_bytes(resp, cap)
            .await
            .map_err(|e| DriverError::HttpRequest {
                context: tag.into(),
                message: format!("read response: {e}"),
            })?;
        Ok((status, bytes))
    }
    async fn send<'a>(
        &self,
        m: Method,
        url: &str,
        body: Option<Vec<u8>>,
        hdrs: impl IntoIterator<Item = (&'a str, &'a str)>,
        cap: usize,
        tag: &str,
    ) -> Result<Vec<u8>> {
        let mut req = self
            .inner()
            .request(m, self.validate_url(url)?)
            .headers(hdr_map(hdrs, tag)?);
        if let Some(b) = body {
            req = req.body(b);
        }
        exec_bounded(req, cap, tag).await
    }
    pub async fn get_response(&self, url: &str, tag: &str) -> Result<reqwest::Response> {
        let he = |m| DriverError::HttpRequest {
            context: tag.into(),
            message: m,
        };
        let req = self.inner().get(self.validate_url(url)?);
        let resp = req.send().await.map_err(|err| {
            omi_net::http::extract_ssrf_error(&err)
                .map_or_else(|| he(err.to_string()), DriverError::SsrfBlocked)
        })?;
        let st = resp.status();
        if st.is_redirection()
            && let Some(loc) = resp
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|v| v.to_str().ok())
            && let Ok(p) = Url::parse(loc.trim())
        {
            let ok = matches!(p.scheme(), "http" | "https");
            bail_ssrf!(ok, "redirect scheme {:?} blocked", p.scheme());
        }
        Ok(resp)
    }
    pub async fn get_strict(&self, url: &str, max_bytes: usize, tag: &str) -> Result<Vec<u8>> {
        let resp = self.get_response(url, tag).await?;
        let st = resp.status();
        let cap = if max_bytes == 0 {
            DEFAULT_MAX_BODY_BYTES
        } else {
            max_bytes
        };
        if !st.is_success() {
            let buf = omi_net::http::read_capped_bytes(resp, cap.min(64 << 10))
                .await
                .map_err(|e| DriverError::HttpRequest {
                    context: tag.into(),
                    message: format!("read response: {e}"),
                })?;
            return Err(DriverError::HttpStatus {
                context: tag.into(),
                status: st.as_u16(),
                body: String::from_utf8_lossy(&buf).trim().into(),
            });
        }
        omi_net::http::read_bounded_bytes(resp, cap)
            .await
            .map_err(map_net_err)
    }
    pub async fn do_req(
        &self,
        m: Method,
        url: &str,
        body: Option<Vec<u8>>,
        hdrs: &BTreeMap<String, String>,
        cap: usize,
        tag: &str,
    ) -> Result<Vec<u8>> {
        let it = hdrs.iter().map(|(k, v)| (k.as_str(), v.as_str()));
        self.send(m, url, body, it, cap, tag).await
    }
}

#[derive(Clone)]
pub(crate) struct ApiClient {
    pub http: SafeHttpClient,
    pub tag: &'static str,
    pub ep: String,
}

impl ApiClient {
    pub fn new(secs: u64, tag: &'static str, ep: String, extra: &[&str]) -> Result<Self> {
        let mut eps = Vec::with_capacity(1 + extra.len());
        eps.push(ep.as_str());
        eps.extend_from_slice(extra);
        Ok(Self {
            http: SafeHttpClient::for_endpoints(Duration::from_secs(secs), &eps)?,
            tag,
            ep,
        })
    }
    pub fn err(&self, m: impl Into<String>) -> DriverError {
        perr(self.tag, m)
    }
    pub fn need(&self, s: &str, msg: &str) -> Result<String> {
        ensure!(!s.is_empty(), self.err(msg));
        Ok(s.to_owned())
    }
    pub fn json<T: DeserializeOwned>(&self, raw: &[u8]) -> Result<T> {
        from_json(self.tag, raw)
    }
    pub fn to_vec<T: Serialize + ?Sized>(&self, v: &T) -> Result<Vec<u8>> {
        serde_json::to_vec(v).map_err(|e| dec_err(self.tag, e.to_string()))
    }
    pub async fn get(&self, u: &str, h: &[(&str, &str)]) -> Result<Vec<u8>> {
        self.http
            .send(Method::GET, u, None, h.iter().copied(), 0, self.tag)
            .await
    }
    pub async fn post(
        &self,
        u: &str,
        b: Vec<u8>,
        h: &[(&str, &str)],
        cap: usize,
    ) -> Result<Vec<u8>> {
        self.http
            .send(Method::POST, u, Some(b), h.iter().copied(), cap, self.tag)
            .await
    }
    pub async fn post_map(
        &self,
        u: &str,
        b: Vec<u8>,
        h: &BTreeMap<String, String>,
        cap: usize,
    ) -> Result<Vec<u8>> {
        self.http
            .do_req(Method::POST, u, Some(b), h, cap, self.tag)
            .await
    }
    pub async fn post_form(
        &self,
        u: &str,
        f: &[(&str, &str)],
        h: &[(&str, &str)],
    ) -> Result<Vec<u8>> {
        let it = [("Content-Type", "application/x-www-form-urlencoded")]
            .into_iter()
            .chain(h.iter().copied());
        self.http
            .send(Method::POST, u, Some(qs(f).into_bytes()), it, 0, self.tag)
            .await
    }
    pub async fn post_json_raw<T: Serialize + ?Sized>(
        &self,
        u: &str,
        b: &T,
        h: &[(&str, &str)],
        cap: usize,
    ) -> Result<Vec<u8>> {
        let req = self
            .http
            .inner()
            .post(self.http.validate_url(u)?)
            .headers(hdr_map(h.iter().copied(), self.tag)?)
            .json(b);
        exec_bounded(req, cap, self.tag).await
    }
    pub async fn post_json<T: Serialize + ?Sized, R: DeserializeOwned>(
        &self,
        u: &str,
        b: &T,
        h: &[(&str, &str)],
        cap: usize,
    ) -> Result<R> {
        let raw = self.post_json_raw(u, b, h, cap).await?;
        self.json(&raw)
    }
    pub async fn post_mp(
        &self,
        u: &str,
        form: reqwest::multipart::Form,
        h: &[(&str, &str)],
        cap: usize,
    ) -> Result<Vec<u8>> {
        let req = self
            .http
            .inner()
            .post(self.http.validate_url(u)?)
            .headers(hdr_map(h.iter().copied(), self.tag)?)
            .multipart(form);
        exec_bounded(req, cap, self.tag).await
    }
    pub async fn post_v4<T: Serialize + ?Sized>(
        &self,
        u: &str,
        v: &T,
        c: &Cfg,
        spec: (&str, &str, SigV4Opts<'_>, usize),
    ) -> Result<Vec<u8>> {
        let b = self.to_vec(v)?;
        let (ak, sk, reg) = (c.g("access_key"), c.g("secret_key"), c.d("region", spec.1));
        let h = sign_v4_headers_at(
            "POST",
            u,
            "application/json",
            &b,
            ak,
            sk,
            reg,
            spec.0,
            spec.2,
            Utc::now(),
        )
        .map_err(|e| inv_cfg(e.to_string()))?;
        self.post_map(u, b, &h, spec.3).await
    }
    pub async fn post_tc3<T: Serialize + ?Sized>(
        &self,
        u: &str,
        v: &T,
        c: &Cfg,
        spec: (&str, &str, &str, &str, bool),
    ) -> Result<Value> {
        let b = self.to_vec(v)?;
        let (sid, sk, reg) = (
            c.g("secret_id"),
            c.g("secret_key"),
            c.d("region", "ap-guangzhou"),
        );
        let h = sign_tencent_tc3_headers_at(
            u,
            &b,
            sid,
            sk,
            spec.0,
            spec.1,
            spec.2,
            reg,
            spec.3,
            spec.4,
            Utc::now(),
        )?;
        let out: Value = self.json(&self.post_map(u, b, &h, 0).await?)?;
        if let Some(e) = out.pointer("/Response/Error").filter(|e| !e.is_null()) {
            return Err(self.err(format!("{}: {}", e.s("Code"), e.s("Message"))));
        }
        Ok(out)
    }
}

pub(crate) fn qs(pairs: &[(&str, &str)]) -> String {
    let mut ser = url::form_urlencoded::Serializer::new(String::new());
    for &(k, v) in pairs {
        ser.append_pair(k, v);
    }
    ser.finish()
}
pub(crate) fn bearer(tok: &str) -> String {
    format!("Bearer {tok}")
}

fn hdr_map<'a>(hdrs: impl IntoIterator<Item = (&'a str, &'a str)>, tag: &str) -> Result<HeaderMap> {
    let mut map = HeaderMap::new();
    let he = |m| DriverError::HttpRequest {
        context: tag.into(),
        message: m,
    };
    for (k, v) in hdrs {
        let name =
            HeaderName::from_bytes(k.as_bytes()).map_err(|e| he(format!("header {k:?}: {e}")))?;
        let val = HeaderValue::from_str(v).map_err(|e| he(format!("header {k:?}: {e}")))?;
        map.insert(name, val);
    }
    Ok(map)
}

async fn exec_bounded(req: RequestBuilder, max_bytes: usize, tag: &str) -> Result<Vec<u8>> {
    let he = |m| DriverError::HttpRequest {
        context: tag.into(),
        message: m,
    };
    let resp = req.send().await.map_err(|err| {
        omi_net::http::extract_ssrf_error(&err)
            .map_or_else(|| he(err.to_string()), DriverError::SsrfBlocked)
    })?;
    let st = resp.status();
    if st.is_redirection()
        && let Some(loc) = resp
            .headers()
            .get(reqwest::header::LOCATION)
            .and_then(|v| v.to_str().ok())
        && let Ok(p) = Url::parse(loc.trim())
    {
        let ok = matches!(p.scheme(), "http" | "https");
        bail_ssrf!(ok, "redirect scheme {:?} blocked", p.scheme());
    }
    let cap = if max_bytes == 0 {
        DEFAULT_MAX_BODY_BYTES
    } else {
        max_bytes
    };
    let buf = omi_net::http::read_capped_bytes(resp, cap)
        .await
        .map_err(|e| he(format!("read response: {e}")))?;
    if !st.is_success() {
        let body = String::from_utf8_lossy(&buf).trim().into();
        return Err(DriverError::HttpStatus {
            context: tag.into(),
            status: st.as_u16(),
            body,
        });
    }
    Ok(buf)
}
