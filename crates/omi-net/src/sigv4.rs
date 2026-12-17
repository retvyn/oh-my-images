use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::sync::LazyLock;
use std::time::Duration;

use chrono::{DateTime, Datelike, Timelike, Utc};
use hmac::{Hmac, KeyInit, Mac};
use moka::sync::Cache;
use sha2::{Digest, Sha256};
use url::Url;

use crate::error::{NetError, Result};

type HmacSha256 = Hmac<Sha256>;

pub const EMPTY_PAYLOAD_SHA256: &str =
    "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
pub const UNSIGNED_PAYLOAD: &str = "UNSIGNED-PAYLOAD";
pub const MAX_PRESIGN_EXPIRES_SECS: u64 = 604_800;

static SIGNING_KEY_CACHE: LazyLock<Cache<[u8; 32], [u8; 32]>> = LazyLock::new(|| {
    Cache::builder()
        .max_capacity(128)
        .time_to_live(Duration::from_secs(24 * 3600))
        .build()
});

#[derive(Debug, Clone)]
pub struct SigV4Credentials<'a> {
    pub access_key: &'a str,
    pub secret_key: &'a str,
    pub region: &'a str,
    pub service: &'a str,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignedHeaders {
    pub authorization: String,
    pub amz_date: String,
    pub payload_hash: String,
    pub signed_headers: String,
    pub signature: String,
}

#[derive(Debug, Clone, Copy)]
pub struct SigV4Opts<'a> {
    pub algorithm: &'a str,
    pub key_prefix: &'a str,
    pub terminator: &'a str,
    pub date_header: &'a str,
    pub include_sha256: bool,
}

impl SigV4Opts<'static> {
    pub const AWS: Self = Self {
        algorithm: "AWS4-HMAC-SHA256",
        key_prefix: "AWS4",
        terminator: "aws4_request",
        date_header: "X-Amz-Date",
        include_sha256: false,
    };
    pub const VOLCENGINE: Self = Self {
        algorithm: "HMAC-SHA256",
        key_prefix: "",
        terminator: "request",
        date_header: "X-Date",
        include_sha256: true,
    };
}

#[inline]
pub fn write_uri_encode(out: &mut String, input: &str, encode_slash: bool) {
    const H: &[u8; 16] = b"0123456789ABCDEF";
    for &b in input.as_bytes() {
        let safe = b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~');
        if safe || (!encode_slash && b == b'/') {
            out.push(char::from(b));
        } else {
            out.extend([
                '%',
                char::from(H[(b >> 4) as usize]),
                char::from(H[(b & 0xf) as usize]),
            ]);
        }
    }
}

pub fn percent_encode(input: &str, encode_slash: bool) -> String {
    let mut out = String::with_capacity(input.len());
    write_uri_encode(&mut out, input, encode_slash);
    out
}

pub fn sha256_hex(data: &[u8]) -> String {
    hex::encode(Sha256::digest(data))
}

#[inline]
pub fn sha256_hex_buf(data: &[u8]) -> [u8; 64] {
    let mut b = [0u8; 64];
    let _ = hex::encode_to_slice(Sha256::digest(data), &mut b);
    b
}

#[inline]
pub fn hmac_sha256_parts(key: &[u8], parts: &[&[u8]]) -> [u8; 32] {
    let mut mac = <HmacSha256 as KeyInit>::new_from_slice(key).unwrap_or_else(|_| unreachable!());
    for p in parts {
        mac.update(p);
    }
    mac.finalize().into_bytes().into()
}

#[inline]
pub fn hmac_sha256(key: &[u8], data: &[u8]) -> [u8; 32] {
    hmac_sha256_parts(key, &[data])
}

#[inline]
fn fmt_utc_buf<const N: usize>(now: DateTime<Utc>, mut b: [u8; N], pos: [usize; 7]) -> [u8; N] {
    let y = now.year().max(0) as u32;
    let vs = [
        (y / 100) % 100,
        y % 100,
        now.month(),
        now.day(),
        now.hour(),
        now.minute(),
        now.second(),
    ];
    for (i, v) in pos.into_iter().zip(vs) {
        (b[i], b[i + 1]) = (b'0' + (v / 10) as u8, b'0' + (v % 10) as u8);
    }
    b
}

#[inline]
pub fn fmt_amz_date(now: DateTime<Utc>) -> [u8; 16] {
    fmt_utc_buf(now, *b"00000000T000000Z", [0, 2, 4, 6, 9, 11, 13])
}

#[inline]
pub fn fmt_iso8601_utc(now: DateTime<Utc>) -> [u8; 20] {
    fmt_utc_buf(now, *b"0000-00-00T00:00:00Z", [0, 2, 5, 8, 11, 14, 17])
}

pub fn derive_chain_key(prefix: &[u8], secret: &[u8], chain: &[&str]) -> [u8; 32] {
    debug_assert!(!chain.is_empty());
    let mut th = Sha256::new();
    for p in [prefix, secret]
        .into_iter()
        .chain(chain.iter().map(|s| s.as_bytes()))
    {
        th.update((p.len() as u64).to_le_bytes());
        th.update(p);
    }
    let tag: [u8; 32] = th.finalize().into();
    SIGNING_KEY_CACHE.get_with(tag, || {
        let mut seed = Vec::with_capacity(prefix.len() + secret.len());
        seed.extend_from_slice(prefix);
        seed.extend_from_slice(secret);
        let init = hmac_sha256_parts(&seed, &[chain[0].as_bytes()]);
        chain[1..]
            .iter()
            .fold(init, |k, p| hmac_sha256_parts(&k, &[p.as_bytes()]))
    })
}

#[inline]
fn write_canon_uri(out: &mut String, raw: &str) {
    if raw.is_empty() {
        out.push('/');
        return;
    }
    if !raw.starts_with('/') {
        out.push('/');
    }
    write_uri_encode(out, raw, false);
}

#[inline]
fn write_norm_val(out: &mut String, v: &str) {
    for (i, part) in v
        .trim()
        .split([' ', '\t'])
        .filter(|s| !s.is_empty())
        .enumerate()
    {
        if i > 0 {
            out.push(' ');
        }
        out.push_str(part);
    }
}

#[inline]
fn start_canon(method: &str, uri: &str, cq: &str) -> String {
    let mut c = String::with_capacity(160 + uri.len() + cq.len());
    for b in method.bytes() {
        c.push(char::from(b.to_ascii_uppercase()));
    }
    c.push('\n');
    write_canon_uri(&mut c, uri);
    let _ = writeln!(c, "\n{cq}");
    c
}

fn finish_sig(c: &SigV4Credentials<'_>, amz_date: &str, canon: &str) -> [u8; 64] {
    let day = &amz_date[..8];
    let dk = derive_chain_key(
        b"AWS4",
        c.secret_key.as_bytes(),
        &[day, c.region, c.service, "aws4_request"],
    );
    let ch = sha256_hex_buf(canon.as_bytes());
    let mac = hmac_sha256_parts(
        &dk,
        &[
            b"AWS4-HMAC-SHA256\n",
            amz_date.as_bytes(),
            b"\n",
            day.as_bytes(),
            b"/",
            c.region.as_bytes(),
            b"/",
            c.service.as_bytes(),
            b"/aws4_request\n",
            &ch,
        ],
    );
    let mut sig = [0u8; 64];
    let _ = hex::encode_to_slice(mac, &mut sig);
    sig
}

pub fn canonical_query_string(params: &[(&str, &str)]) -> String {
    if params.is_empty() {
        return String::new();
    }
    let mut enc: Vec<_> = params
        .iter()
        .map(|&(k, v)| (percent_encode(k, true), percent_encode(v, true)))
        .collect();
    enc.sort();
    let mut out = String::with_capacity(enc.iter().map(|(k, v)| k.len() + v.len() + 2).sum());
    for (i, (k, v)) in enc.iter().enumerate() {
        if i > 0 {
            out.push('&');
        }
        let _ = write!(out, "{k}={v}");
    }
    out
}

#[expect(clippy::too_many_arguments)]
pub fn sign_headers(
    c: &SigV4Credentials<'_>,
    method: &str,
    uri: &str,
    q: &[(&str, &str)],
    host: &str,
    extra: &[(String, String)],
    ph: &str,
    now: DateTime<Utc>,
) -> SignedHeaders {
    let db = fmt_amz_date(now);
    let date = std::str::from_utf8(&db).unwrap_or("");
    let mut hdrs: Vec<_> = extra
        .iter()
        .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.as_str()))
        .collect();
    for (n, v) in [
        ("host", host),
        ("x-amz-date", date),
        ("x-amz-content-sha256", ph),
    ] {
        if !hdrs.iter().any(|(k, _)| k == n) {
            hdrs.push((n.into(), v));
        }
    }
    hdrs.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(b.1)));
    let mut canon = start_canon(method, uri, &canonical_query_string(q));
    let mut signed = String::with_capacity(hdrs.len() * 16);
    let mut i = 0;
    while i < hdrs.len() {
        let name = &hdrs[i].0;
        if !signed.is_empty() {
            signed.push(';');
        }
        signed.push_str(name);
        let _ = write!(canon, "{name}:");
        write_norm_val(&mut canon, hdrs[i].1);
        i += 1;
        while i < hdrs.len() && hdrs[i].0 == *name {
            canon.push(',');
            write_norm_val(&mut canon, hdrs[i].1);
            i += 1;
        }
        canon.push('\n');
    }
    let _ = write!(canon, "\n{signed}\n{ph}");
    let sig_b = finish_sig(c, date, &canon);
    let sig = std::str::from_utf8(&sig_b).unwrap_or("");
    let authorization = format!(
        "AWS4-HMAC-SHA256 Credential={}/{}/{}/{}/aws4_request, SignedHeaders={signed}, Signature={sig}",
        c.access_key,
        &date[..8],
        c.region,
        c.service
    );
    SignedHeaders {
        authorization,
        amz_date: date.to_owned(),
        payload_hash: ph.to_owned(),
        signed_headers: signed,
        signature: sig.to_owned(),
    }
}

#[expect(clippy::too_many_arguments)]
pub fn presign_url(
    c: &SigV4Credentials<'_>,
    method: &str,
    scheme: &str,
    host: &str,
    raw_uri: &str,
    extra: &[(&str, &str)],
    expires_secs: u64,
    now: DateTime<Utc>,
) -> String {
    let db = fmt_amz_date(now);
    let date = std::str::from_utf8(&db).unwrap_or("");
    let cred = format!(
        "{}/{}/{}/{}/aws4_request",
        c.access_key,
        &date[..8],
        c.region,
        c.service
    );
    let exp = expires_secs.clamp(1, MAX_PRESIGN_EXPIRES_SECS).to_string();
    let mut params = Vec::with_capacity(extra.len() + 5);
    params.extend_from_slice(extra);
    params.extend([
        ("X-Amz-Algorithm", "AWS4-HMAC-SHA256"),
        ("X-Amz-Credential", cred.as_str()),
        ("X-Amz-Date", date),
        ("X-Amz-Expires", exp.as_str()),
        ("X-Amz-SignedHeaders", "host"),
    ]);
    let cq = canonical_query_string(&params);
    let mut canon = start_canon(method, raw_uri, &cq);
    let uri = canon.split('\n').nth(1).unwrap_or("/").to_owned();
    canon.push_str("host:");
    write_norm_val(&mut canon, host);
    let _ = write!(canon, "\n\nhost\n{UNSIGNED_PAYLOAD}");
    let sig_b = finish_sig(c, date, &canon);
    let sig = std::str::from_utf8(&sig_b).unwrap_or("");
    format!("{scheme}://{host}{uri}?{cq}&X-Amz-Signature={sig}")
}

pub fn hmac_auth(
    req: (&str, &str, &str),
    hdrs: &[(&str, &str)],
    ph: &str,
    spec: (&str, &str, &str, &str),
    ks: (&[u8], &[u8], &[&str]),
) -> String {
    let mut signed = String::with_capacity(hdrs.len() * 16);
    let mut canon = String::with_capacity(160 + req.1.len() + req.2.len());
    let _ = writeln!(canon, "{}\n{}\n{}", req.0, req.1, req.2);
    for (i, &(k, v)) in hdrs.iter().enumerate() {
        if i > 0 {
            signed.push(';');
        }
        signed.push_str(k);
        let _ = writeln!(canon, "{k}:{v}");
    }
    let _ = write!(canon, "\n{signed}\n{ph}");
    let ch = sha256_hex_buf(canon.as_bytes());
    let dk = (!ks.2.is_empty()).then(|| derive_chain_key(ks.0, ks.1, ks.2));
    let mut sh = [0u8; 64];
    let mac = hmac_sha256_parts(
        dk.as_ref().map_or(ks.1, |d| d),
        &[spec.1.as_bytes(), b"\n", &ch],
    );
    let _ = hex::encode_to_slice(mac, &mut sh);
    let sig = std::str::from_utf8(&sh).unwrap_or("");
    format!(
        "{} Credential={}{}SignedHeaders={signed}{}Signature={sig}",
        spec.0, spec.2, spec.3, spec.3
    )
}

fn url_host_header(p: &Url) -> String {
    let h = p.host_str().unwrap_or_default();
    p.port()
        .map_or_else(|| h.into(), |port| format!("{h}:{port}"))
}

#[expect(clippy::too_many_arguments)]
pub fn sign_v4_headers_at(
    method: &str,
    target_url: &str,
    content_type: &str,
    body: &[u8],
    ak: &str,
    sk: &str,
    region: &str,
    service: &str,
    opts: SigV4Opts<'_>,
    now: DateTime<Utc>,
) -> Result<BTreeMap<String, String>> {
    let p = Url::parse(target_url)
        .map_err(|e| NetError::InvalidConfig(format!("invalid URL for SigV4: {e}")))?;
    let host = url_host_header(&p);
    let uri = if p.path().is_empty() { "/" } else { p.path() };
    let query = p.query().unwrap_or("");
    let tb = fmt_amz_date(now);
    let pb = sha256_hex_buf(body);
    let ct = if content_type.is_empty() {
        "application/json"
    } else {
        content_type
    };
    let ts = std::str::from_utf8(&tb).unwrap_or("");
    let ph = std::str::from_utf8(&pb).unwrap_or("");
    let day = &ts[..8];
    let dh = opts.date_header.to_ascii_lowercase();
    let mid = if opts.include_sha256 {
        ("x-content-sha256", ph)
    } else {
        (dh.as_str(), ts)
    };
    let ch = [("content-type", ct), ("host", &host), mid, (&dh, ts)];
    let sc = format!("{day}/{region}/{service}/{}", opts.terminator);
    let hd = format!("{}\n{ts}\n{sc}", opts.algorithm);
    let cr = format!("{ak}/{sc}");
    let chain = [day, region, service, opts.terminator];
    let auth = hmac_auth(
        (method, uri, query),
        &ch[..3 + usize::from(opts.include_sha256)],
        ph,
        (opts.algorithm, &hd, &cr, ", "),
        (opts.key_prefix.as_bytes(), sk.as_bytes(), &chain),
    );
    let mut hdrs = BTreeMap::from([
        ("Content-Type".into(), ct.into()),
        (opts.date_header.into(), ts.into()),
        ("Authorization".into(), auth),
    ]);
    if opts.include_sha256 {
        hdrs.insert("X-Content-Sha256".into(), ph.into());
    }
    Ok(hdrs)
}
