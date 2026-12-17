#![expect(dead_code)]

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::{Arc, OnceLock};

use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64_STD;
use rsa::pkcs1::DecodeRsaPrivateKey;
use rsa::pkcs8::EncodePublicKey;
use rsa::sha2::{Digest as RsaDigest, Sha256 as RsaSha256};
use rsa::{Pkcs1v15Sign, PrivateKey as RsaPrivateKey, PublicKey as RsaPublicKey};
use serde_json::{Map, Value};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;

/// Pre-generated test-only 2048-bit PKCS#1 RSA private keys (DER base64; avoids ~12s debug keygen).
const TEST_RSA_DER_B64: [&str; 4] = [
    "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",
];

pub fn test_rsa_keys() -> &'static [RsaPrivateKey; 4] {
    static KEYS: OnceLock<[RsaPrivateKey; 4]> = OnceLock::new();
    KEYS.get_or_init(|| {
        TEST_RSA_DER_B64.map(|b64| {
            let der = B64_STD.decode(b64).expect("rsa b64");
            RsaPrivateKey::from_pkcs1_der(&der).expect("rsa der")
        })
    })
}

pub fn opts(v: Value) -> Map<String, Value> {
    serde_json::from_value(v).expect("options JSON object")
}

pub fn kv(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs.iter().map(|&(k, v)| (k.into(), v.into())).collect()
}

#[derive(Debug, Clone)]
pub struct MockRequest {
    pub method: String,
    pub path: String,
    pub query: String,
    pub headers: BTreeMap<String, String>,
    pub body: Vec<u8>,
}

impl MockRequest {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .get(&name.to_ascii_lowercase())
            .map(String::as_str)
    }
}

#[derive(Debug, Clone)]
pub struct MockResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl MockResponse {
    fn mk(status: u16, k: &str, v: impl Into<String>, body: Vec<u8>) -> Self {
        Self {
            status,
            headers: vec![(k.into(), v.into())],
            body,
        }
    }
    pub fn ok_json(b: impl Into<String>) -> Self {
        Self::mk(
            200,
            "Content-Type",
            "application/json",
            b.into().into_bytes(),
        )
    }
    pub fn ok_text(b: impl Into<String>) -> Self {
        Self::mk(200, "Content-Type", "text/plain", b.into().into_bytes())
    }
    pub fn ok_bytes(ct: &str, body: Vec<u8>) -> Self {
        Self::mk(200, "Content-Type", ct, body)
    }
    pub fn redirect(loc: impl Into<String>) -> Self {
        Self::mk(302, "Location", loc, Vec::new())
    }
    pub fn status_text(s: u16, b: impl Into<String>) -> Self {
        Self::mk(s, "Content-Type", "text/plain", b.into().into_bytes())
    }
}

pub struct MockServer {
    pub addr: SocketAddr,
    task: JoinHandle<()>,
}

impl MockServer {
    pub async fn start<F: Fn(MockRequest) -> MockResponse + Send + Sync + 'static>(h: F) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let (addr, h) = (listener.local_addr().expect("addr"), Arc::new(h));
        let task = tokio::spawn(async move {
            while let Ok((s, _)) = listener.accept().await {
                let hc = Arc::clone(&h);
                tokio::spawn(async move {
                    let _ = handle_conn(s, hc).await;
                });
            }
        });
        Self { addr, task }
    }
    pub fn url(&self) -> String {
        format!("http://{}", self.addr)
    }
}

impl Drop for MockServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn handle_conn<F: Fn(MockRequest) -> MockResponse + Send + Sync>(
    mut stream: TcpStream,
    handler: Arc<F>,
) -> std::io::Result<()> {
    let (mut rd, mut rl) = (BufReader::new(&mut stream), String::new());
    if rd.read_line(&mut rl).await? == 0 {
        return Ok(());
    }
    let mut parts = rl.split_whitespace();
    let (method, target) = (
        parts.next().unwrap_or("GET").to_string(),
        parts.next().unwrap_or("/"),
    );
    let (path, query) = target.split_once('?').map_or_else(
        || (target.into(), String::new()),
        |(p, q)| (p.into(), q.into()),
    );
    let (mut headers, mut len, mut chunked, mut line) =
        (BTreeMap::new(), 0usize, false, String::new());
    while rd.read_line(&mut line).await? > 0 && !line.trim().is_empty() {
        if let Some((k, v)) = line.trim_end_matches(['\r', '\n']).split_once(':') {
            let (lk, val) = (k.trim().to_ascii_lowercase(), v.trim().to_string());
            if lk == "content-length" {
                len = val.parse().unwrap_or(0);
            } else if lk == "transfer-encoding" && val.to_ascii_lowercase().contains("chunked") {
                chunked = true;
            }
            headers.insert(lk, val);
        }
        line.clear();
    }
    let mut body = Vec::new();
    if chunked {
        loop {
            line.clear();
            rd.read_line(&mut line).await?;
            let n = usize::from_str_radix(line.split(';').next().unwrap_or("0").trim(), 16)
                .unwrap_or(0);
            if n == 0 {
                break;
            }
            let start = body.len();
            body.resize(start + n, 0);
            rd.read_exact(&mut body[start..]).await?;
            let _ = rd.read_exact(&mut [0u8; 2]).await;
        }
    } else if len > 0 {
        body.resize(len, 0);
        rd.read_exact(&mut body).await?;
    }
    let resp = handler(MockRequest {
        method,
        path,
        query,
        headers,
        body,
    });
    let mut out = format!(
        "HTTP/1.1 {} Status\r\nContent-Length: {}\r\nConnection: close\r\n",
        resp.status,
        resp.body.len()
    );
    for (k, v) in &resp.headers {
        out.push_str(&format!("{k}: {v}\r\n"));
    }
    out.push_str("\r\n");
    let inner = rd.into_inner();
    inner.write_all(out.as_bytes()).await?;
    inner.write_all(&resp.body).await?;
    inner.flush().await
}

fn tlv(tag: u8, d: &[u8]) -> Vec<u8> {
    let (n, mut o) = (d.len(), vec![tag]);
    if n < 0x80 {
        o.push(n as u8);
    } else if n <= 0xff {
        o.extend([0x81, n as u8]);
    } else {
        o.extend([0x82, (n >> 8) as u8, (n & 0xff) as u8]);
    }
    o.extend_from_slice(d);
    o
}
fn seq(tag: u8, xs: &[Vec<u8>]) -> Vec<u8> {
    tlv(tag, &xs.concat())
}
fn der_int(v: u64) -> Vec<u8> {
    let b = v.to_be_bytes();
    let s = &b[b.iter().position(|&x| x != 0).unwrap_or(7)..];
    tlv(
        0x02,
        &[if s[0] & 0x80 != 0 { &[0u8][..] } else { &[] }, s].concat(),
    )
}
fn der_cn(cn: &str) -> Vec<u8> {
    seq(
        0x30,
        &[seq(
            0x31,
            &[seq(
                0x30,
                &[tlv(0x06, &[0x55, 0x04, 0x03]), tlv(0x0c, cn.as_bytes())],
            )],
        )],
    )
}

pub fn generate_test_x509_cert_pem(
    serial: u64,
    subject_cn: &str,
    issuer_cn: &str,
    subject_pub: &RsaPublicKey,
    issuer_key: &RsaPrivateKey,
    is_ca: bool,
) -> String {
    let alg = seq(
        0x30,
        &[
            tlv(
                0x06,
                &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x0b],
            ),
            tlv(0x05, &[]),
        ],
    );
    let ca_v = if is_ca {
        seq(0x30, &[tlv(0x01, &[0xff])])
    } else {
        seq(0x30, &[])
    };
    let bc = seq(
        0x30,
        &[
            tlv(0x06, &[0x55, 0x1d, 0x13]),
            tlv(0x01, &[0xff]),
            tlv(0x04, &ca_v),
        ],
    );
    let val = seq(
        0x30,
        &[tlv(0x17, b"240101000000Z"), tlv(0x17, b"350101000000Z")],
    );
    let spki = subject_pub
        .to_public_key_der()
        .expect("spki")
        .as_bytes()
        .to_vec();
    let tbs = seq(
        0x30,
        &[
            tlv(0xa0, &der_int(2)),
            der_int(serial),
            alg.clone(),
            der_cn(issuer_cn),
            val,
            der_cn(subject_cn),
            spki,
            tlv(0xa3, &seq(0x30, &[bc])),
        ],
    );
    let sig = issuer_key
        .sign(Pkcs1v15Sign::new::<RsaSha256>(), &RsaSha256::digest(&tbs))
        .expect("sign");
    let cert = seq(0x30, &[tbs, alg, tlv(0x03, &[&[0u8][..], &sig].concat())]);
    format!(
        "-----BEGIN CERTIFICATE-----\n{}\n-----END CERTIFICATE-----\n",
        B64_STD.encode(cert)
    )
}
