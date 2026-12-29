use std::collections::BTreeMap;
use std::time::Duration;

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use async_trait::async_trait;
use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64_STD;
use chrono::{DateTime, NaiveDateTime, Utc};
use hmac::{Hmac, Mac};
use md5::{Digest as _, Md5};
use rand::TryRng;
use rsa::{PrivateKey as RsaPrivateKey, PublicKey as RsaPublicKey};
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use serde_json::{Map, Value, json};
use sha2::Sha256;

use crate::error::{DriverError, Result};
use crate::http::{ApiClient, bearer, qs};
use crate::util::*;

type HmacSha256 = Hmac<Sha256>;

str_consts! {
    VERIFY_STATUS_PAID = "paid",
    VERIFY_STATUS_CLOSED = "closed",
    VERIFY_STATUS_PENDING = "pending",
    VERIFY_STATUS_FAILED = "failed",
    VERIFY_STATUS_IGNORED = "ignored",
}
pub const WEBHOOK_MAX_BODY_BYTES: usize = 2 << 20;
pub const WEBHOOK_TIMESTAMP_WINDOW_SECS: i64 = 300;
const FORM_WEBHOOK_TIMESTAMP_WINDOW_SECS: i64 = 900;
const CST_OFFSET_SECS: i64 = 8 * 3600;

trait SigErr<T> {
    fn sig(self, p: &str) -> Result<T>;
}
impl<T, E: std::fmt::Display> SigErr<T> for std::result::Result<T, E> {
    fn sig(self, p: &str) -> Result<T> {
        self.map_err(|e| inv_sig(format!("{p}: {e}")))
    }
}

pub_dto! { #[derive(Debug, Clone, Default)] PayInitRequest => trade_no: String, payment_no: String, subject: String, currency: String, notify_url: String, return_url: String, client_ip: String, amount_cents: i64 }
pub_dto! { #[derive(Debug, Clone, Default, Serialize, Deserialize)] PayInitResponse => payment_no: String, channel: String, @s pay_url: String, @s qr_code: String, @s form_html: String, @s gateway_trade_no: String, @o raw: Option<Map<String, Value>> }
pub_dto! { #[derive(Debug, Clone, Default)] WebhookRequest => headers: BTreeMap<String, String>, query: String, body: Vec<u8> }
impl WebhookRequest {
    pub fn header(&self, name: &str) -> Option<&str> {
        if let Some(v) = self.headers.get(name) {
            return Some(v.as_str());
        }
        if name.len() <= 64 && name.bytes().any(|b| b.is_ascii_uppercase()) {
            let mut buf = [0u8; 64];
            for (dst, b) in buf.iter_mut().zip(name.bytes()) {
                *dst = b.to_ascii_lowercase();
            }
            if let Ok(low) = std::str::from_utf8(&buf[..name.len()])
                && let Some(v) = self.headers.get(low)
            {
                return Some(v.as_str());
            }
        }
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
    pub fn from_form_params(params: &BTreeMap<String, String>) -> Self {
        let p: Vec<_> = params
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        Self {
            headers: hmap! { "Content-Type" => "application/x-www-form-urlencoded" },
            query: String::new(),
            body: qs(&p).into_bytes(),
        }
    }
}
pub_dto! { #[derive(Debug, Clone, Default, Serialize, Deserialize)] WebhookVerification => status: String, payment_no: String, gateway_trade_no: String, actual_cents: i64, currency: String, needs_capture: bool, ack_body: String, ack_content_type: String, raw: Map<String, Value> }
pub_dto! { #[derive(Debug, Clone, Default, Serialize, Deserialize)] CaptureResult => succeeded: bool, gateway_trade_no: String, payment_no: String, actual_cents: i64, currency: String, raw: Map<String, Value> }
pub_dto! { #[derive(Debug, Clone, Default, Serialize, Deserialize)] RefundRequest => refund_no: String, payment_no: String, gateway_trade_no: String, refund_cents: i64, total_cents: i64, currency: String, reason: String }
pub_dto! { #[derive(Debug, Clone, Default, Serialize, Deserialize)] RefundResult => succeeded: bool, pending: bool, refund_no: String, gateway_refund_no: String, refunded_cents: i64, currency: String, raw: Map<String, Value> }
pub_dto! { #[derive(Debug, Clone, Serialize, Deserialize)] ChannelSummary => driver_id: String, name: String, provider: String, currency: String, @s sub_channel: String }

/// Resolves all enabled channels configured on a single Epay driver (`pay_types` + `custom_channels`,
/// falling back to legacy single `pay_type`).
pub fn epay_configured_channels(opts: &DriverOptions) -> Vec<(String, String)> {
    let builtin_label = |code: &str| -> String {
        match code {
            "alipay" => "Alipay".into(),
            "wxpay" => "WeChat Pay".into(),
            "qqpay" => "QQ Pay".into(),
            other => other.to_string(),
        }
    };
    let mut out: Vec<(String, String)> = Vec::new();
    let custom = opt_string_map(opts, "custom_channels", true).unwrap_or_default();
    let list = opt_string_slice(opts, "pay_types", &[]);
    if !list.is_empty() {
        for raw in list {
            let code = raw.trim().to_ascii_lowercase();
            if !code.is_empty() && !out.iter().any(|(c, _)| c == &code) {
                let lbl = custom
                    .get(&code)
                    .cloned()
                    .unwrap_or_else(|| builtin_label(&code));
                out.push((code, lbl));
            }
        }
    }
    for (k, v) in custom {
        let code = k.trim().to_ascii_lowercase();
        let lbl = if v.trim().is_empty() {
            builtin_label(&code)
        } else {
            v.trim().to_string()
        };
        if !code.is_empty() && !out.iter().any(|(c, _)| c == &code) {
            out.push((code, lbl));
        }
    }
    if out.is_empty() {
        let fallback = opt_string(opts, "pay_type", "alipay").to_ascii_lowercase();
        out.push((fallback.clone(), builtin_label(&fallback)));
    }
    out
}

#[async_trait]
pub trait PaymentGateway: Send + Sync {
    fn provider(&self) -> &'static str;
    async fn initiate(&self, req: &PayInitRequest) -> Result<PayInitResponse>;
    async fn initiate_for_channel(
        &self,
        req: &PayInitRequest,
        sub_channel: Option<&str>,
    ) -> Result<PayInitResponse> {
        let _ = sub_channel;
        self.initiate(req).await
    }
    async fn verify_webhook(&self, req: &WebhookRequest) -> Result<WebhookVerification>;
    async fn capture(&self, _gateway_trade_no: &str) -> Result<CaptureResult> {
        Err(DriverError::CaptureNotSupported)
    }
    async fn refund(&self, _req: &RefundRequest) -> Result<RefundResult> {
        Err(DriverError::RefundNotSupported)
    }
}

pub fn format_cents_yuan(cents: i64) -> String {
    format!("{}.{:02}", cents / 100, (cents % 100).abs())
}
pub fn convert_cents_with_exchange_rate(payable_cents: i64, opts: &DriverOptions) -> i64 {
    if payable_cents <= 0 {
        return 0;
    }
    let rate = opt_f64(opts, "exchange_rate", 1.0);
    if !rate.is_finite() || rate <= 0.0 || (rate - 1.0).abs() < f64::EPSILON {
        return payable_cents;
    }
    let s = (payable_cents as f64) * rate;
    if !s.is_finite() || s >= (i64::MAX as f64) {
        i64::MAX
    } else {
        s.round().max(1.0) as i64
    }
}
pub fn parse_decimal_amount_to_cents(raw: &str) -> Result<i64> {
    let s = raw.trim();
    let dig = |t: &str| !t.is_empty() && t.bytes().all(|b| b.is_ascii_digit());
    let bad = || inv_sig(format!("invalid decimal {raw:?}"));
    let (ws, f_opt) = s.split_once('.').map_or((s, None), |(w, f)| (w, Some(f)));
    ensure!(dig(ws), bad());
    let whole: u64 = ws.parse().map_err(|_| bad())?;
    let frac: u64 = match f_opt {
        None => 0,
        Some(f) if f.len() <= 2 && dig(f) => {
            let v: u64 = f.parse().map_err(|_| bad())?;
            if f.len() == 1 { v * 10 } else { v }
        }
        Some(_) => return Err(bad()),
    };
    whole
        .checked_mul(100)
        .and_then(|w| w.checked_add(frac))
        .and_then(|t| i64::try_from(t).ok())
        .ok_or_else(bad)
}
pub fn verify_unix_timestamp_window_at(ts_str: &str, now_ts: i64, tol: i64) -> Result<()> {
    let ts: i64 = ts_str
        .trim()
        .parse()
        .map_err(|_| inv_sig(format!("invalid ts {ts_str:?}")))?;
    bail_sig!(
        now_ts.saturating_sub(ts).abs() <= tol,
        "webhook timestamp outside tolerance window"
    );
    Ok(())
}
fn check_ts(ts: &str) -> Result<()> {
    verify_unix_timestamp_window_at(ts, Utc::now().timestamp(), WEBHOOK_TIMESTAMP_WINDOW_SECS)
}
fn check_ts_epoch(ts: i64, tol: i64, lbl: &str) -> Result<()> {
    bail_sig!(
        Utc::now().timestamp().saturating_sub(ts).abs() <= tol,
        "{lbl}: webhook timestamp outside tolerance window"
    );
    Ok(())
}
fn check_rfc3339_ts(raw: &str, tol: i64, lbl: &str) -> Result<()> {
    let dt = DateTime::parse_from_rfc3339(raw.trim())
        .map_err(|_| inv_sig(format!("{lbl}: invalid RFC3339 ts {raw:?}")))?;
    check_ts_epoch(dt.timestamp(), tol, lbl)
}
fn check_cst_ts(raw: &str, fmt: &str, tol: i64, lbl: &str) -> Result<()> {
    let s = raw.trim();
    bail_sig!(!s.is_empty(), "{lbl}: missing webhook timestamp");
    let naive = NaiveDateTime::parse_from_str(s, fmt)
        .map_err(|_| inv_sig(format!("{lbl}: invalid ts {raw:?}")))?;
    // Alipay notify_time and UnionPay txnTime are formatted in China Standard Time (UTC+8).
    check_ts_epoch(naive.and_utc().timestamp() - CST_OFFSET_SECS, tol, lbl)
}
pub fn alipay_sign_string(params: &BTreeMap<String, String>, ex_st: bool) -> String {
    sorted_kv(
        params,
        |k, v| k == "sign" || v.is_empty() || (ex_st && k == "sign_type"),
        false,
    )
}
pub fn unionpay_sign_string(params: &BTreeMap<String, String>) -> String {
    sorted_kv(params, |k, _| k == "signature", false)
}

#[inline]
fn hash_kv<D: md5::Digest>(
    params: &BTreeMap<String, String>,
    skip: impl Fn(&str, &str) -> bool,
    sfx: &[u8],
) -> D {
    let (mut h, mut first) = (D::new(), true);
    for (k, v) in params.iter().filter(|(k, v)| !skip(k, v)) {
        if !first {
            h.update(b"&");
        }
        first = false;
        h.update(k.as_bytes());
        h.update(b"=");
        h.update(v.as_bytes());
    }
    if !sfx.is_empty() {
        h.update(sfx);
    }
    h
}
#[inline]
fn epay_md5_raw(params: &BTreeMap<String, String>, key: &str) -> [u8; 16] {
    hash_kv::<Md5>(
        params,
        |k, v| k == "sign" || k == "sign_type" || v.trim().is_empty(),
        key.as_bytes(),
    )
    .finalize()
    .into()
}
pub fn epay_md5_sign(params: &BTreeMap<String, String>, key: &str) -> String {
    hex::encode(epay_md5_raw(params, key))
}

fn decrypt_wechat_with_cipher(
    cipher: &Aes256Gcm,
    nonce: &str,
    aad: &str,
    ct_b64: &str,
) -> Result<Vec<u8>> {
    let ct = B64_STD
        .decode(ct_b64.trim().as_bytes())
        .map_err(|e| DriverError::Crypto(format!("wechat b64: {e}")))?;
    let nonce_arr: [u8; 12] = nonce
        .as_bytes()
        .try_into()
        .map_err(|_| DriverError::Crypto(format!("invalid nonce len {}", nonce.len())))?;
    cipher
        .decrypt(
            &Nonce::from(nonce_arr),
            Payload {
                msg: &ct,
                aad: aad.as_bytes(),
            },
        )
        .map_err(|_| DriverError::Crypto("AES-256-GCM decryption failed".into()))
}

fn parse_form(req: &WebhookRequest) -> BTreeMap<String, String> {
    let mut m = BTreeMap::new();
    let qb = req.query.strip_prefix('?').unwrap_or(&req.query).as_bytes();
    for src in [req.body.as_slice(), qb]
        .into_iter()
        .filter(|b| !b.is_empty())
    {
        for (k, v) in url::form_urlencoded::parse(src) {
            m.entry(k.into_owned()).or_insert_with(|| v.into_owned());
        }
    }
    m
}
fn fg<'a>(m: &'a BTreeMap<String, String>, k: &str) -> &'a str {
    m.get(k).map_or("", |s| s.trim())
}
fn parse_amt(raw: &str, paid: bool, lbl: &str) -> Result<i64> {
    let t = raw.trim();
    if t.is_empty() && !paid {
        Ok(0)
    } else {
        parse_decimal_amount_to_cents(t).sig(lbl)
    }
}
fn enc_q(p: &BTreeMap<String, String>, skip_e: bool) -> String {
    let ps: Vec<_> = p
        .iter()
        .filter(|(_, v)| !skip_e || !v.is_empty())
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    qs(&ps)
}

fn write_escaped_html(out: &mut String, s: &str) {
    let mut last = 0;
    for (i, b) in s.bytes().enumerate() {
        let esc = match b {
            b'&' => "&amp;",
            b'<' => "&lt;",
            b'>' => "&gt;",
            b'"' => "&#34;",
            b'\'' => "&#39;",
            _ => continue,
        };
        out.push_str(&s[last..i]);
        out.push_str(esc);
        last = i + 1;
    }
    out.push_str(&s[last..]);
}

#[derive(Deserialize)]
struct OAuthTokenResp {
    #[serde(default)]
    access_token: Option<String>,
    #[serde(default)]
    expires_in: Option<i64>,
}

#[derive(Serialize)]
struct PpVerifyReq<'a> {
    auth_algo: &'a str,
    cert_url: &'a str,
    transmission_id: &'a str,
    transmission_sig: &'a str,
    transmission_time: &'a str,
    webhook_id: &'a str,
    webhook_event: &'a RawValue,
}

#[derive(Serialize)]
struct EmptyObj {}

#[derive(Deserialize)]
struct WeChatEnvelope {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    resource: Option<WeChatResource>,
}

#[derive(Deserialize, Default)]
struct WeChatResource {
    #[serde(default)]
    algorithm: Option<String>,
    #[serde(default)]
    nonce: Option<String>,
    #[serde(default)]
    associated_data: Option<String>,
    #[serde(default)]
    ciphertext: Option<String>,
}

struct UnionPayState {
    has_sign_cert: bool,
    serial: String,
    sign_key: Option<RsaPrivateKey>,
    mid: Option<ParsedCaCert>,
    root_validity: Option<(i64, i64)>,
    mid_root_err: Option<String>,
}
struct WeChatState {
    cipher: Aes256Gcm,
    priv_key: RsaPrivateKey,
    pub_key: RsaPublicKey,
    api: ApiClient,
}
impl WeChatState {
    async fn post_signed(
        &self,
        mch_id: &str,
        serial: &str,
        path: &str,
        pl: &Value,
    ) -> Result<Value> {
        let (body, ts, mut nb) = (self.api.to_vec(pl)?, Utc::now().timestamp(), [0u8; 16]);
        rand::rngs::SysRng
            .try_fill_bytes(&mut nb)
            .map_err(|e| DriverError::Crypto(format!("wechatpay rng: {e}")))?;
        let nonce = hex::encode(nb);
        let msg = format!(
            "POST\n{path}\n{ts}\n{nonce}\n{}\n",
            String::from_utf8_lossy(&body)
        );
        let sig = rsa_sha256_sign_b64(&self.priv_key, msg.as_bytes())?;
        let auth = format!(
            r#"WECHATPAY2-SHA256-RSA2048 mchid="{mch_id}",nonce_str="{nonce}",signature="{sig}",timestamp="{ts}",serial_no="{serial}""#
        );
        let hdrs = kv! { "Content-Type" => "application/json", "Accept" => "application/json", "Authorization" => auth.as_str() };
        self.api.json(
            &self
                .api
                .post(&format!("{}{path}", self.api.ep), body, &hdrs, 0)
                .await?,
        )
    }
}
enum PayKind {
    Alipay(Box<(RsaPrivateKey, RsaPublicKey, ApiClient)>),
    Epay,
    PayPal(ApiClient, TokenCache),
    Stripe(ApiClient, Box<HmacSha256>),
    UnionPay(Box<UnionPayState>),
    WeChat(Box<WeChatState>),
}
struct PaymentDriver {
    kind: PayKind,
    provider: &'static str,
    currency: String,
    cfg: Cfg,
}

pub fn build(provider: &str, opts: &DriverOptions) -> Result<Box<dyn PaymentGateway>> {
    let mut cfg = Cfg::from_opts(opts);
    let sb = opt_bool(opts, "sandbox", false);
    let cur = |c: &Cfg, d| c.d("currency", d).to_ascii_uppercase();
    let mk_api = |t, u| ApiClient::new(25, t, u, &[]);
    let rsa_pair = |p, c: &Cfg, pk| -> Result<(RsaPrivateKey, RsaPublicKey)> {
        let priv_k = parse_rsa_priv(c.g("private_key_pem"))
            .map_err(|e| inv_cfg(format!("{p} priv: {e}")))?;
        let pub_k = parse_rsa_pub(c.g(pk)).map_err(|e| inv_cfg(format!("{p} {pk}: {e}")))?;
        Ok((priv_k, pub_k))
    };
    let opt_ca = |c: &Cfg, k| -> Result<Option<(Vec<u8>, String, ParsedCaCert)>> {
        let pem = c.g(k);
        if pem.is_empty() {
            return Ok(None);
        }
        parse_x509_ca(pem)
            .map(Some)
            .map_err(|e| inv_cfg(format!("unionpay {k}: {e}")))
    };
    let (kind, prov, currency) = match provider.trim().to_ascii_lowercase().as_str() {
        "alipay" => {
            cfg.req("alipay", "app_id,private_key_pem,alipay_public_key_pem")?;
            let (priv_k, pub_k) = rsa_pair("alipay", &cfg, "alipay_public_key_pem")?;
            let u = cfg.sb_url(
                sb,
                "gateway_url",
                "https://openapi-sandbox.dl.alipaydev.com/gateway.do",
                "https://openapi.alipay.com/gateway.do",
            );
            let api = mk_api("alipay", u.clone())?;
            cfg.set("url", u);
            (
                PayKind::Alipay(Box::new((priv_k, pub_k, api))),
                "alipay",
                cur(&cfg, "CNY"),
            )
        }
        "epay" => {
            cfg.req("epay", "api_url,pid,key")?;
            cfg.set("url", cfg.ep("api_url", ""));
            (PayKind::Epay, "epay", cur(&cfg, "CNY"))
        }
        "paypal_v2" | "paypal" => {
            cfg.req("paypal_v2", "client_id,client_secret")?;
            let u = cfg.sb_url(
                sb,
                "api_url",
                "https://api-m.sandbox.paypal.com",
                "https://api-m.paypal.com",
            );
            (
                PayKind::PayPal(mk_api("paypal_v2", u)?, TokenCache::new()),
                "paypal_v2",
                cur(&cfg, "USD"),
            )
        }
        "stripe" => {
            cfg.req("stripe", "secret_key,webhook_secret")?;
            let api = mk_api("stripe", cfg.ep("api_url", "https://api.stripe.com"))?;
            let mac = <HmacSha256 as KeyInit>::new_from_slice(cfg.g("webhook_secret").as_bytes())
                .unwrap_or_else(|_| unreachable!());
            (
                PayKind::Stripe(api, Box::new(mac)),
                "stripe",
                cfg.d("currency", "usd").to_ascii_lowercase(),
            )
        }
        "unionpay" => {
            cfg.req("unionpay", "mer_id")?;
            let (has_sign_cert, serial) = opt_ca(&cfg, "sign_cert_pem")?
                .map_or((false, String::new()), |(_, s, _)| (true, s));
            let kp = cfg.g("sign_key_pem");
            let sk = (!kp.is_empty())
                .then(|| parse_rsa_priv(kp).map_err(|e| inv_cfg(format!("unionpay key: {e}"))))
                .transpose()?;
            let u = cfg.sb_url(
                sb,
                "gateway_url",
                "https://gateway.test.95516.com/gateway/api/frontTransReq.do",
                "https://gateway.95516.com/gateway/api/frontTransReq.do",
            );
            cfg.set("url", u);
            let mid_parsed = opt_ca(&cfg, "middle_cert_pem")?;
            let root_parsed = opt_ca(&cfg, "root_cert_pem")?;
            let (mid_root_err, root_validity) = match (&mid_parsed, &root_parsed) {
                (Some((mid_der, _, _)), Some((_, _, root))) => (
                    verify_ca_der_link(mid_der, root).err(),
                    Some((root.not_before, root.not_after)),
                ),
                _ => (None, None),
            };
            (
                PayKind::UnionPay(Box::new(UnionPayState {
                    has_sign_cert,
                    serial,
                    sign_key: sk,
                    mid: mid_parsed.map(|(_, _, ca)| ca),
                    root_validity,
                    mid_root_err,
                })),
                "unionpay",
                cur(&cfg, "CNY"),
            )
        }
        "wechat_v3" | "wechat" => {
            cfg.req(
                "wechat_v3",
                "mch_id,app_id,api_v3_key,cert_serial_no,private_key_pem,platform_cert_pem",
            )?;
            let cipher = <Aes256Gcm as KeyInit>::new_from_slice(cfg.g("api_v3_key").as_bytes())
                .map_err(|_| inv_cfg("wechat_v3: api_v3_key must be 32 bytes"))?;
            let (priv_key, pub_key) = rsa_pair("wechat_v3", &cfg, "platform_cert_pem")?;
            let api = mk_api(
                "wechat_v3",
                cfg.ep("api_url", "https://api.mch.weixin.qq.com"),
            )?;
            (
                PayKind::WeChat(Box::new(WeChatState {
                    cipher,
                    priv_key,
                    pub_key,
                    api,
                })),
                "wechat_v3",
                cur(&cfg, "CNY"),
            )
        }
        other => return Err(unknown_provider("payment", other)),
    };
    Ok(Box::new(PaymentDriver {
        kind,
        provider: prov,
        currency,
        cfg,
    }))
}

impl PaymentDriver {
    fn url_resp(&self, pno: &str, pay_url: String, gw: String) -> PayInitResponse {
        PayInitResponse {
            payment_no: pno.into(),
            channel: self.provider.into(),
            pay_url,
            gateway_trade_no: gw,
            ..Default::default()
        }
    }
    fn verified(
        &self,
        st: &str,
        ids: (&str, &str),
        cents: i64,
        cur: &str,
        raw: Value,
    ) -> WebhookVerification {
        let ack = match self.provider {
            "alipay" | "epay" => "success",
            "unionpay" => "ok",
            "paypal_v2" => r#"{"status":"ok"}"#,
            "stripe" => r#"{"received":true}"#,
            _ => r#"{"code":"SUCCESS","message":"OK"}"#,
        };
        let ct = if ack.starts_with('{') {
            "application/json"
        } else {
            "text/plain; charset=utf-8"
        };
        let currency = if cur.is_empty() {
            self.currency.clone()
        } else {
            cur.to_ascii_uppercase()
        };
        WebhookVerification {
            status: st.into(),
            payment_no: ids.0.into(),
            gateway_trade_no: ids.1.into(),
            actual_cents: cents,
            currency,
            needs_capture: false,
            ack_body: ack.into(),
            ack_content_type: ct.into(),
            raw: into_obj(raw),
        }
    }
    fn form_v(
        &self,
        st: &str,
        ks: (&str, &str),
        cents: i64,
        m: BTreeMap<String, String>,
    ) -> WebhookVerification {
        let (pno, gw) = (fg(&m, ks.0).to_owned(), fg(&m, ks.1).to_owned());
        let raw = Value::Object(m.into_iter().map(|(k, v)| (k, Value::String(v))).collect());
        self.verified(st, (&pno, &gw), cents, "", raw)
    }
    async fn pp_post<T: Serialize + Sync + ?Sized>(
        &self,
        api: &ApiClient,
        tok_cache: &TokenCache,
        path: &str,
        body: &T,
        req_id: Option<&str>,
    ) -> Result<Value> {
        let tok = tok_cache
            .get_or_refresh(|| async {
                let auth = basic_auth(self.cfg.g("client_id"), self.cfg.g("client_secret"));
                let tu = format!("{}/v1/oauth2/token", api.ep);
                let h = kv! { "Authorization" => auth.as_str(), "Accept" => "application/json" };
                let raw = api
                    .post_form(&tu, &[("grant_type", "client_credentials")], &h)
                    .await?;
                let tr: OAuthTokenResp = api.json(&raw)?;
                let t = api.need(
                    tr.access_token.as_deref().unwrap_or(""),
                    "missing access_token in oauth response",
                )?;
                let ttl_secs = match tr.expires_in.unwrap_or(0) {
                    e if e > 60 => (e - 60) as u64,
                    e if e > 0 => (e / 2).max(1) as u64,
                    _ => 300,
                };
                Ok((t, Duration::from_secs(ttl_secs)))
            })
            .await?;
        let ba = bearer(&tok);
        let mut hdrs = vec![("Authorization", ba.as_str())];
        if let Some(id) = req_id {
            hdrs.push(("PayPal-Request-Id", id));
        }
        api.post_json(&format!("{}{path}", api.ep), body, &hdrs, 0)
            .await
    }
}

#[async_trait]
impl PaymentGateway for PaymentDriver {
    fn provider(&self) -> &'static str {
        self.provider
    }

    async fn initiate(&self, r: &PayInitRequest) -> Result<PayInitResponse> {
        self.initiate_for_channel(r, None).await
    }

    async fn initiate_for_channel(
        &self,
        r: &PayInitRequest,
        sub_channel: Option<&str>,
    ) -> Result<PayInitResponse> {
        let c = &self.cfg;
        match &self.kind {
            PayKind::Alipay(k) => {
                let biz = json!({"out_trade_no": r.payment_no, "product_code": "FAST_INSTANT_TRADE_PAY", "total_amount": format_cents_yuan(r.amount_cents), "subject": r.subject});
                let mut p = hmap! { "app_id" => c.g("app_id"), "method" => "alipay.trade.page.pay", "format" => "JSON", "charset" => "utf-8", "sign_type" => "RSA2", "timestamp" => Utc::now().format("%Y-%m-%d %H:%M:%S"), "version" => "1.0", "biz_content" => biz };
                for (k, v) in kv! { "notify_url" => first_non_empty(&[&r.notify_url, c.g("notify_url")]), "return_url" => r.return_url.as_str() }
                {
                    if !v.is_empty() {
                        p.insert(k.into(), v.into());
                    }
                }
                p.insert(
                    "sign".into(),
                    rsa_sha256_sign_b64(&k.0, alipay_sign_string(&p, false).as_bytes())?,
                );
                Ok(self.url_resp(
                    &r.payment_no,
                    format!("{}?{}", c.g("url"), enc_q(&p, false)),
                    String::new(),
                ))
            }
            PayKind::Epay => {
                let chosen = sub_channel
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| c.d("pay_type", "alipay"));
                let mut p = hmap! { "pid" => c.g("pid"), "type" => chosen, "out_trade_no" => &r.payment_no, "notify_url" => &r.notify_url, "return_url" => &r.return_url, "name" => &r.subject, "money" => format_cents_yuan(r.amount_cents) };
                p.insert("sign".into(), epay_md5_sign(&p, c.g("key")));
                p.insert("sign_type".into(), "MD5".into());
                Ok(self.url_resp(
                    &r.payment_no,
                    format!("{}/submit.php?{}", c.g("url"), enc_q(&p, true)),
                    String::new(),
                ))
            }
            PayKind::PayPal(api, tok_cache) => {
                let cur = first_non_empty(&[&r.currency, &self.currency]).to_ascii_uppercase();
                let pl = json!({"intent": "CAPTURE", "purchase_units": [{"reference_id": r.payment_no, "custom_id": r.payment_no, "description": r.subject, "amount": {"currency_code": cur, "value": format_cents_yuan(r.amount_cents)}}], "application_context": {"return_url": r.return_url, "cancel_url": r.return_url}});
                let v = self
                    .pp_post(
                        api,
                        tok_cache,
                        "/v2/checkout/orders",
                        &pl,
                        Some(&r.payment_no),
                    )
                    .await?;
                let id = api.need(v.s("id"), "decode create order failed")?;
                let href = v
                    .arr("links")
                    .iter()
                    .find(|l| matches!(l.str_opt("rel"), Some("approve" | "payer-action")))
                    .map_or("", |l| l.trim("href"));
                Ok(self.url_resp(
                    &r.payment_no,
                    api.need(href, "missing approve link in create order response")?,
                    id,
                ))
            }
            PayKind::Stripe(api, _) => {
                let cur = first_non_empty(&[&r.currency, &self.currency]).to_ascii_lowercase();
                let amt = r.amount_cents.to_string();
                let mut form = kv! {
                    "mode" => "payment", "client_reference_id" => r.payment_no.as_str(), "metadata[payment_no]" => &r.payment_no,
                    "metadata[trade_no]" => &r.trade_no, "payment_intent_data[metadata][payment_no]" => &r.payment_no,
                    "payment_intent_data[metadata][trade_no]" => &r.trade_no, "line_items[0][quantity]" => "1",
                    "line_items[0][price_data][currency]" => &cur, "line_items[0][price_data][unit_amount]" => &amt,
                    "line_items[0][price_data][product_data][name]" => &r.subject,
                }.to_vec();
                if !r.return_url.is_empty() {
                    form.extend(kv! { "success_url" => r.return_url.as_str(), "cancel_url" => &r.return_url });
                }
                let auth = bearer(c.g("secret_key"));
                let ep = format!("{}/v1/checkout/sessions", api.ep);
                let h =
                    kv! { "Authorization" => auth.as_str(), "Idempotency-Key" => &r.payment_no };
                let v: Value = api.json(&api.post_form(&ep, &form, &h).await?)?;
                let id = api.need(v.s("id"), "decode checkout session failed")?;
                let url = api.need(v.trim("url"), "missing checkout session url")?;
                Ok(self.url_resp(&r.payment_no, url, id))
            }
            PayKind::UnionPay(u) => {
                let (true, Some(sk), Some(_)) =
                    (u.has_sign_cert, u.sign_key.as_ref(), u.mid.as_ref())
                else {
                    return Err(DriverError::MissingCertificates(
                        "unionpay requires sign_cert_pem, sign_key_pem, and middle_cert_pem".into(),
                    ));
                };
                let mut p = hmap! { "version" => "5.1.0", "encoding" => "UTF-8", "signMethod" => "01", "txnType" => "01", "txnSubType" => "01", "bizType" => "000201", "channelType" => "07", "accessType" => "0", "merId" => c.g("mer_id"), "orderId" => &r.payment_no, "txnTime" => Utc::now().format("%Y%m%d%H%M%S"), "txnAmt" => r.amount_cents, "currencyCode" => "156", "certId" => &u.serial, "backUrl" => &r.notify_url, "frontUrl" => &r.return_url };
                p.insert(
                    "signature".into(),
                    rsa_sha256_sign_b64(
                        sk,
                        sha256_hex(unionpay_sign_string(&p).as_bytes()).as_bytes(),
                    )?,
                );
                let action_url = c.g("url");
                let cap: usize = 160
                    + action_url.len()
                    + p.iter().map(|(k, v)| k.len() + v.len() + 44).sum::<usize>();
                let mut form_html = String::with_capacity(cap);
                form_html.push_str(r#"<form id="unionpay_form" method="POST" action=""#);
                write_escaped_html(&mut form_html, action_url);
                form_html.push_str(r#"">"#);
                for (k, v) in &p {
                    form_html.push_str(r#"<input type="hidden" name=""#);
                    write_escaped_html(&mut form_html, k);
                    form_html.push_str(r#"" value=""#);
                    write_escaped_html(&mut form_html, v);
                    form_html.push_str(r#"" />"#);
                }
                form_html.push_str(
                    "</form><script>document.getElementById('unionpay_form').submit();</script>",
                );
                Ok(PayInitResponse {
                    payment_no: r.payment_no.clone(),
                    channel: "unionpay".into(),
                    form_html,
                    ..Default::default()
                })
            }
            PayKind::WeChat(w) => {
                let nu = first_non_empty(&[&r.notify_url, c.g("notify_url")]);
                let pl = json!({"appid": c.g("app_id"), "mchid": c.g("mch_id"), "description": r.subject, "out_trade_no": r.payment_no, "notify_url": nu, "amount": {"total": r.amount_cents, "currency": self.currency}});
                let v = w
                    .post_signed(
                        c.g("mch_id"),
                        c.g("cert_serial_no"),
                        "/v3/pay/transactions/native",
                        &pl,
                    )
                    .await?;
                let qr_code = w.api.need(
                    v.trim("code_url"),
                    "missing native code_url in transaction response",
                )?;
                Ok(PayInitResponse {
                    payment_no: r.payment_no.clone(),
                    channel: "wechat_v3".into(),
                    qr_code,
                    ..Default::default()
                })
            }
        }
    }

    async fn verify_webhook(&self, req: &WebhookRequest) -> Result<WebhookVerification> {
        bail_sig!(
            req.body.len() <= WEBHOOK_MAX_BODY_BYTES,
            "webhook body exceeds limit"
        );
        let c = &self.cfg;
        match &self.kind {
            PayKind::Alipay(k) => {
                let m = parse_form(req);
                check_cst_ts(
                    fg(&m, "notify_time"),
                    "%Y-%m-%d %H:%M:%S",
                    FORM_WEBHOOK_TIMESTAMP_WINDOW_SECS,
                    "alipay notify_time",
                )?;
                let dig = hash_kv::<Sha256>(
                    &m,
                    |k, v| k == "sign" || k == "sign_type" || v.is_empty(),
                    &[],
                )
                .finalize();
                rsa_verify_digest_b64(&k.1, &dig, m.get("sign").map_or("", String::as_str))
                    .sig("alipay")?;
                bail_sig!(fg(&m, "app_id") == c.g("app_id"), "alipay app_id mismatch");
                let st = match fg(&m, "trade_status").to_ascii_uppercase().as_str() {
                    "TRADE_SUCCESS" | "TRADE_FINISHED" => VERIFY_STATUS_PAID,
                    "TRADE_CLOSED" => VERIFY_STATUS_CLOSED,
                    "WAIT_BUYER_PAY" => VERIFY_STATUS_PENDING,
                    _ => VERIFY_STATUS_FAILED,
                };
                let cents = parse_amt(
                    fg(&m, "total_amount"),
                    st == VERIFY_STATUS_PAID,
                    "alipay total_amount",
                )?;
                Ok(self.form_v(st, ("out_trade_no", "trade_no"), cents, m))
            }
            PayKind::Epay => {
                let m = parse_form(req);
                let (got_s, mut got_b, exp_b) =
                    (fg(&m, "sign"), [0u8; 16], epay_md5_raw(&m, c.g("key")));
                let ok = got_s.len() == 32
                    && hex::decode_to_slice(got_s, &mut got_b).is_ok()
                    && constant_time_eq(&got_b, &exp_b);
                bail_sig!(ok, "epay MD5 mismatch");
                bail_sig!(fg(&m, "pid") == c.g("pid"), "epay pid mismatch");
                let paid = fg(&m, "trade_status").eq_ignore_ascii_case("TRADE_SUCCESS");
                let st = if paid {
                    VERIFY_STATUS_PAID
                } else {
                    VERIFY_STATUS_FAILED
                };
                let cents = parse_amt(fg(&m, "money"), paid, "epay money")?;
                Ok(self.form_v(st, ("out_trade_no", "trade_no"), cents, m))
            }
            PayKind::PayPal(api, tok_cache) => {
                let wid = c.g("webhook_id");
                bail_sig!(!wid.is_empty(), "paypal_v2 webhook_id is required");
                let h = |k| req.header(k).map_or("", str::trim);
                let (algo, cert_url, tx_id, tx_sig, tx_time) = (
                    h("PAYPAL-AUTH-ALGO"),
                    h("PAYPAL-CERT-URL"),
                    h("PAYPAL-TRANSMISSION-ID"),
                    h("PAYPAL-TRANSMISSION-SIG"),
                    h("PAYPAL-TRANSMISSION-TIME"),
                );
                bail_sig!(
                    !algo.is_empty()
                        && !cert_url.is_empty()
                        && !tx_id.is_empty()
                        && !tx_sig.is_empty()
                        && !tx_time.is_empty(),
                    "missing PayPal webhook headers"
                );
                check_rfc3339_ts(
                    tx_time,
                    WEBHOOK_TIMESTAMP_WINDOW_SECS,
                    "paypal transmission_time",
                )?;
                let raw_ev: &RawValue =
                    serde_json::from_slice(&req.body).sig("malformed paypal JSON")?;
                bail_sig!(raw_ev.get().starts_with('{'), "malformed paypal JSON");
                let body = PpVerifyReq {
                    auth_algo: algo,
                    cert_url,
                    transmission_id: tx_id,
                    transmission_sig: tx_sig,
                    transmission_time: tx_time,
                    webhook_id: wid,
                    webhook_event: raw_ev,
                };
                let vr = self
                    .pp_post(
                        api,
                        tok_cache,
                        "/v1/notifications/verify-webhook-signature",
                        &body,
                        None,
                    )
                    .await
                    .sig("paypal verify")?;
                bail_sig!(
                    vr.s("verification_status") == "SUCCESS",
                    "paypal signature failed"
                );
                let ev: Value = serde_json::from_str(raw_ev.get()).sig("malformed paypal JSON")?;
                let res = ev.get("resource").unwrap_or(&Value::Null);
                let pu = |k| res.arr("purchase_units").first().map_or("", |u| u.s(k));
                let pno =
                    first_non_empty(&[res.s("custom_id"), pu("custom_id"), pu("reference_id")])
                        .to_owned();
                let (gw, cur) = (
                    res.s("id").to_owned(),
                    first_non_empty(&[res.s("amount.currency_code"), pu("amount.currency_code")])
                        .to_owned(),
                );
                let (mut st, mut cap, r_st) = (VERIFY_STATUS_IGNORED, false, res.s("status"));
                match ev.trim("event_type").to_ascii_uppercase().as_str() {
                    "CHECKOUT.ORDER.APPROVED" => {
                        st = VERIFY_STATUS_PENDING;
                        cap = true;
                    }
                    "PAYMENT.CAPTURE.COMPLETED"
                        if r_st.is_empty() || r_st.eq_ignore_ascii_case("COMPLETED") =>
                    {
                        st = VERIFY_STATUS_PAID;
                    }
                    "PAYMENT.CAPTURE.COMPLETED" if r_st.eq_ignore_ascii_case("PENDING") => {
                        st = VERIFY_STATUS_PENDING;
                    }
                    "PAYMENT.CAPTURE.PENDING" => {
                        st = VERIFY_STATUS_PENDING;
                    }
                    "PAYMENT.CAPTURE.DENIED" | "PAYMENT.CAPTURE.DECLINED" => {
                        st = VERIFY_STATUS_FAILED;
                    }
                    _ => {}
                }
                let cents = parse_amt(
                    first_non_empty(&[res.s("amount.value"), pu("amount.value")]),
                    st == VERIFY_STATUS_PAID,
                    "paypal amount",
                )?;
                let mut out = self.verified(st, (&pno, &gw), cents, &cur, ev);
                out.needs_capture = cap;
                Ok(out)
            }
            PayKind::Stripe(_, base_mac) => {
                let sig_hdr = req.header("Stripe-Signature").map_or("", str::trim);
                bail_sig!(!sig_hdr.is_empty(), "missing Stripe-Signature header");
                let (mut ts_str, mut v1s, mut n_v1) = ("", [""; 8], 0usize);
                for (k, v) in sig_hdr.split(',').filter_map(|p| p.trim().split_once('=')) {
                    if k == "t" {
                        ts_str = v;
                    } else if k == "v1" {
                        if n_v1 < v1s.len() {
                            v1s[n_v1] = v;
                        }
                        n_v1 += 1;
                    }
                }
                bail_sig!(n_v1 > 0, "malformed Stripe-Signature header");
                check_ts(ts_str)?;
                let mut mac = (**base_mac).clone();
                mac.update(ts_str.as_bytes());
                mac.update(b".");
                mac.update(&req.body);
                let exp: [u8; 32] = mac.finalize().into_bytes().into();
                let chk = |v: &str| {
                    let mut got = [0u8; 32];
                    v.len() == 64
                        && hex::decode_to_slice(v, &mut got).is_ok()
                        && constant_time_eq(&exp, &got)
                };
                let ok = if n_v1 <= v1s.len() {
                    v1s[..n_v1].iter().any(|v| chk(v))
                } else {
                    sig_hdr
                        .split(',')
                        .filter_map(|p| p.trim().split_once('='))
                        .any(|(k, v)| k == "v1" && chk(v))
                };
                bail_sig!(ok, "stripe HMAC-SHA256 mismatch");
                let evt: Value = from_json("stripe: decode event", &req.body)?;
                let obj = evt.pointer("/data/object").unwrap_or(&Value::Null);
                let at = obj.i64("amount_total");
                let cents = if at != 0 {
                    at
                } else {
                    obj.i64("amount_received")
                };
                let paid = obj.s("payment_status").eq_ignore_ascii_case("paid");
                let st = match evt.s("type") {
                    "checkout.session.completed" if paid => VERIFY_STATUS_PAID,
                    "checkout.session.completed" | "payment_intent.processing" => {
                        VERIFY_STATUS_PENDING
                    }
                    "checkout.session.async_payment_succeeded" | "payment_intent.succeeded" => {
                        VERIFY_STATUS_PAID
                    }
                    "checkout.session.expired" => VERIFY_STATUS_CLOSED,
                    "checkout.session.async_payment_failed" | "payment_intent.payment_failed" => {
                        VERIFY_STATUS_FAILED
                    }
                    _ => VERIFY_STATUS_IGNORED,
                };
                let pno =
                    first_non_empty(&[obj.s("metadata.payment_no"), obj.s("client_reference_id")])
                        .to_owned();
                let (gw, cur) = (obj.s("id").to_owned(), obj.s("currency").to_owned());
                Ok(self.verified(st, (&pno, &gw), cents, &cur, evt))
            }
            PayKind::UnionPay(u) => {
                let (true, Some(mid)) = (u.has_sign_cert, u.mid.as_ref()) else {
                    return Err(DriverError::MissingCertificates(
                        "unionpay middle_cert_pem and sign_cert_pem are mandatory".into(),
                    ));
                };
                let m = parse_form(req);
                check_cst_ts(
                    fg(&m, "txnTime"),
                    "%Y%m%d%H%M%S",
                    FORM_WEBHOOK_TIMESTAMP_WINDOW_SECS,
                    "unionpay txnTime",
                )?;
                let cb_pem = fg(&m, "signPubKeyCert");
                bail_sig!(
                    !cb_pem.is_empty(),
                    "unionpay callback missing signPubKeyCert"
                );
                let pub_key = verify_leaf_pem_chain(
                    cb_pem,
                    mid,
                    u.root_validity,
                    u.mid_root_err.as_deref(),
                    Utc::now(),
                )
                .sig("unionpay cert chain")?;
                let mut inner = [0u8; 64];
                hex::encode_to_slice(
                    hash_kv::<Sha256>(&m, |k, _| k == "signature", &[]).finalize(),
                    &mut inner,
                )
                .ok();
                rsa_verify_digest_b64(
                    &pub_key,
                    &Sha256::digest(inner),
                    m.get("signature").map_or("", String::as_str),
                )
                .sig("unionpay")?;
                bail_sig!(fg(&m, "merId") == c.g("mer_id"), "unionpay merId mismatch");
                let cur = fg(&m, "currencyCode");
                if !cur.is_empty() {
                    let exp = if self.currency.eq_ignore_ascii_case("CNY") {
                        "156"
                    } else {
                        &self.currency
                    };
                    bail_sig!(
                        cur == exp || cur.eq_ignore_ascii_case(&self.currency),
                        "unionpay currencyCode mismatch"
                    );
                }
                let cents = fg(&m, "txnAmt").parse::<i64>().unwrap_or(0);
                let st = if matches!(fg(&m, "respCode"), "00" | "A6") {
                    VERIFY_STATUS_PAID
                } else {
                    VERIFY_STATUS_FAILED
                };
                bail_sig!(
                    st != VERIFY_STATUS_PAID || cents > 0,
                    "unionpay paid missing positive txnAmt"
                );
                Ok(self.form_v(st, ("orderId", "queryId"), cents, m))
            }
            PayKind::WeChat(w) => {
                let WeChatState {
                    cipher, pub_key, ..
                } = w.as_ref();
                let h = |k: &str| req.header(k).map_or("", str::trim);
                let (ts, nonce, sign) = (
                    h("Wechatpay-Timestamp"),
                    h("Wechatpay-Nonce"),
                    h("Wechatpay-Signature"),
                );
                bail_sig!(
                    !ts.is_empty() && !nonce.is_empty() && !sign.is_empty(),
                    "missing Wechatpay headers"
                );
                check_ts(ts)?;
                let dig = sha256_parts(&[
                    ts.as_bytes(),
                    b"\n",
                    nonce.as_bytes(),
                    b"\n",
                    &req.body,
                    b"\n",
                ]);
                rsa_verify_digest_b64(pub_key, &dig, sign).sig("wechat_v3")?;
                let env: WeChatEnvelope =
                    serde_json::from_slice(&req.body).sig("invalid wechat_v3 JSON")?;
                let res = env.resource.unwrap_or_default();
                let alg = res.algorithm.as_deref().unwrap_or("");
                bail_sig!(
                    alg.is_empty() || alg == "AEAD_AES_256_GCM",
                    "unsupported alg {alg:?}"
                );
                let pt = decrypt_wechat_with_cipher(
                    cipher,
                    res.nonce.as_deref().unwrap_or(""),
                    res.associated_data.as_deref().unwrap_or(""),
                    res.ciphertext.as_deref().unwrap_or(""),
                )
                .sig("wechat_v3 decrypt")?;
                let tx: Value = from_json("wechat_v3: decode resource", &pt)?;
                bail_sig!(
                    tx.trim("mchid") == c.g("mch_id"),
                    "wechat_v3 mchid mismatch"
                );
                let aid = tx.trim("appid");
                bail_sig!(
                    aid.is_empty() || aid == c.g("app_id"),
                    "wechat_v3 appid mismatch"
                );
                let st = match tx.trim("trade_state").to_ascii_uppercase().as_str() {
                    "SUCCESS" => VERIFY_STATUS_PAID,
                    "CLOSED" | "REVOKED" => VERIFY_STATUS_CLOSED,
                    "PAYERROR" => VERIFY_STATUS_FAILED,
                    "NOTPAY" | "USERPAYING" | "ACCEPT" => VERIFY_STATUS_PENDING,
                    _ => VERIFY_STATUS_IGNORED,
                };
                let (pno, gw, cur) = (
                    tx.s("out_trade_no").to_owned(),
                    tx.s("transaction_id").to_owned(),
                    tx.s("amount.currency").to_owned(),
                );
                let total = tx.i64("amount.total");
                let mut out = self.verified(st, (&pno, &gw), total, &cur, tx);
                if let Some(eid) = env.id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                    out.raw.insert("event_id".into(), Value::String(eid.into()));
                }
                Ok(out)
            }
        }
    }

    async fn capture(&self, gw_no: &str) -> Result<CaptureResult> {
        let PayKind::PayPal(api, tok_cache) = &self.kind else {
            return Err(DriverError::CaptureNotSupported);
        };
        let gw_trim = gw_no.trim();
        bail_cfg!(!gw_trim.is_empty(), "paypal_v2: gatewayTradeNo is required");
        let path = format!(
            "/v2/checkout/orders/{}/capture",
            aliyun_percent_encode(gw_trim)
        );
        let req_id = format!("cap-{gw_trim}");
        let v = self
            .pp_post(api, tok_cache, &path, &EmptyObj {}, Some(&req_id))
            .await?;
        let (mut pno, mut cid, mut cur) = (String::new(), String::new(), String::new());
        let (mut cents, mut ok) = (0i64, v.s("status").eq_ignore_ascii_case("COMPLETED"));
        for pu in v.arr("purchase_units") {
            pno = first_non_empty(&[&pno, pu.s("custom_id"), pu.s("reference_id")]).into();
            for cp in pu.arr("payments.captures") {
                cid = first_non_empty(&[cp.s("id"), &cid]).into();
                pno = first_non_empty(&[cp.s("custom_id"), &pno]).into();
                cur = first_non_empty(&[cp.s("amount.currency_code"), &cur]).into();
                if let Some(vs) = cp.str_opt("amount.value").filter(|s| !s.is_empty()) {
                    cents = parse_decimal_amount_to_cents(vs)
                        .map_err(|e| perr("paypal_v2: capture", e.to_string()))?;
                }
                ok |= cp.s("status").eq_ignore_ascii_case("COMPLETED");
            }
        }
        Ok(CaptureResult {
            succeeded: ok,
            gateway_trade_no: first_non_empty(&[&cid, v.s("id")]).into(),
            payment_no: pno,
            actual_cents: cents,
            currency: cur.to_ascii_uppercase(),
            raw: into_obj(v),
        })
    }

    async fn refund(&self, r: &RefundRequest) -> Result<RefundResult> {
        if matches!(self.kind, PayKind::Epay | PayKind::UnionPay(_)) {
            return Err(DriverError::RefundNotSupported);
        }
        let rno = r.refund_no.trim();
        bail_cfg!(!rno.is_empty(), "{}: refund_no is required", self.provider);
        bail_cfg!(
            r.refund_cents > 0,
            "{}: refund_cents must be positive",
            self.provider
        );
        let c = &self.cfg;
        let (pno, gw, rsn) = (
            r.payment_no.trim(),
            r.gateway_trade_no.trim(),
            r.reason.trim(),
        );
        let cur = first_non_empty(&[&r.currency, &self.currency]).to_ascii_uppercase();
        match &self.kind {
            PayKind::Stripe(api, _) => {
                bail_cfg!(!gw.is_empty(), "stripe: gateway_trade_no is required");
                let auth = bearer(c.g("secret_key"));
                let (id_field, id_val) = if gw.starts_with("ch_") || gw.starts_with("py_") {
                    ("charge", gw.to_owned())
                } else if gw.starts_with("cs_") {
                    let su = format!(
                        "{}/v1/checkout/sessions/{}",
                        api.ep,
                        aliyun_percent_encode(gw)
                    );
                    let sv: Value = api.json(&api.get(&su, &[("Authorization", &auth)]).await?)?;
                    let pi = api.need(
                        first_non_empty(&[sv.trim("payment_intent"), sv.trim("payment_intent.id")]),
                        "missing payment_intent on checkout session",
                    )?;
                    ("payment_intent", pi)
                } else {
                    ("payment_intent", gw.to_owned())
                };
                let amt = r.refund_cents.to_string();
                let mut form = vec![
                    (id_field, id_val.as_str()),
                    ("amount", amt.as_str()),
                    ("metadata[refund_no]", rno),
                ];
                if !pno.is_empty() {
                    form.push(("metadata[payment_no]", pno));
                }
                if !rsn.is_empty() {
                    let std_rsn = match rsn {
                        "duplicate" | "fraudulent" | "requested_by_customer" => rsn,
                        _ => {
                            form.push(("metadata[reason]", rsn));
                            "requested_by_customer"
                        }
                    };
                    form.push(("reason", std_rsn));
                }
                let ep = format!("{}/v1/refunds", api.ep);
                let h = kv! { "Authorization" => auth.as_str(), "Idempotency-Key" => rno };
                let v: Value = api.json(&api.post_form(&ep, &form, &h).await?)?;
                let st = v.trim("status").to_ascii_lowercase();
                let refunded = match v.i64("amount") {
                    a if a > 0 => a,
                    _ => r.refund_cents,
                };
                Ok(RefundResult {
                    succeeded: st == "succeeded",
                    pending: matches!(st.as_str(), "pending" | "requires_action"),
                    refund_no: rno.into(),
                    gateway_refund_no: v.trim("id").into(),
                    refunded_cents: refunded,
                    currency: first_non_empty(&[v.trim("currency"), &cur]).to_ascii_uppercase(),
                    raw: into_obj(v),
                })
            }
            PayKind::PayPal(api, tok_cache) => {
                bail_cfg!(!gw.is_empty(), "paypal_v2: gateway_trade_no is required");
                let mut body = json!({
                    "invoice_id": rno,
                    "custom_id": rno,
                    "amount": {
                        "value": format_cents_yuan(r.refund_cents),
                        "currency_code": cur,
                    }
                });
                if !rsn.is_empty()
                    && let Some(m) = body.as_object_mut()
                {
                    m.insert("note_to_payer".into(), Value::String(rsn.into()));
                }
                let path = format!("/v2/payments/captures/{}/refund", aliyun_percent_encode(gw));
                let v = self
                    .pp_post(api, tok_cache, &path, &body, Some(rno))
                    .await?;
                let st = v.trim("status").to_ascii_uppercase();
                let refunded = v
                    .str_opt("amount.value")
                    .filter(|s| !s.is_empty())
                    .and_then(|s| parse_decimal_amount_to_cents(s).ok())
                    .unwrap_or(r.refund_cents);
                Ok(RefundResult {
                    succeeded: st == "COMPLETED",
                    pending: st == "PENDING",
                    refund_no: rno.into(),
                    gateway_refund_no: v.trim("id").into(),
                    refunded_cents: refunded,
                    currency: first_non_empty(&[v.trim("amount.currency_code"), &cur])
                        .to_ascii_uppercase(),
                    raw: into_obj(v),
                })
            }
            PayKind::Alipay(k) => {
                bail_cfg!(
                    !pno.is_empty() || !gw.is_empty(),
                    "alipay: payment_no or gateway_trade_no is required"
                );
                let mut biz = Map::new();
                biz.insert("out_request_no".into(), Value::String(rno.into()));
                biz.insert(
                    "refund_amount".into(),
                    Value::String(format_cents_yuan(r.refund_cents)),
                );
                if !pno.is_empty() {
                    biz.insert("out_trade_no".into(), Value::String(pno.into()));
                }
                if !gw.is_empty() {
                    biz.insert("trade_no".into(), Value::String(gw.into()));
                }
                if !rsn.is_empty() {
                    biz.insert("refund_reason".into(), Value::String(rsn.into()));
                }
                let biz_s =
                    serde_json::to_string(&biz).map_err(|e| dec_err("alipay", e.to_string()))?;
                let mut p = hmap! {
                    "app_id" => c.g("app_id"), "method" => "alipay.trade.refund", "format" => "JSON",
                    "charset" => "utf-8", "sign_type" => "RSA2",
                    "timestamp" => Utc::now().format("%Y-%m-%d %H:%M:%S"), "version" => "1.0",
                    "biz_content" => biz_s,
                };
                p.insert(
                    "sign".into(),
                    rsa_sha256_sign_b64(&k.0, alipay_sign_string(&p, false).as_bytes())?,
                );
                let form: Vec<(&str, &str)> =
                    p.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
                let v: Value = k.2.json(&k.2.post_form(&k.2.ep, &form, &[]).await?)?;
                let resp = v.get("alipay_trade_refund_response").unwrap_or(&v);
                let code = resp.trim("code");
                let refunded = resp
                    .str_opt("refund_fee")
                    .filter(|s| !s.is_empty())
                    .and_then(|s| parse_decimal_amount_to_cents(s).ok())
                    .unwrap_or(r.refund_cents);
                Ok(RefundResult {
                    succeeded: code == "10000",
                    pending: code == "20000",
                    refund_no: rno.into(),
                    gateway_refund_no: first_non_empty(&[resp.trim("trade_no"), gw, rno]).into(),
                    refunded_cents: refunded,
                    currency: cur,
                    raw: into_obj(v),
                })
            }
            PayKind::WeChat(w) => {
                bail_cfg!(
                    !pno.is_empty() || !gw.is_empty(),
                    "wechat_v3: payment_no or gateway_trade_no is required"
                );
                let mut body = json!({
                    "out_refund_no": rno,
                    "amount": {
                        "refund": r.refund_cents,
                        "total": r.total_cents.max(r.refund_cents),
                        "currency": cur,
                    }
                });
                if let Some(m) = body.as_object_mut() {
                    if !gw.is_empty() {
                        m.insert("transaction_id".into(), Value::String(gw.into()));
                    } else {
                        m.insert("out_trade_no".into(), Value::String(pno.into()));
                    }
                    if !rsn.is_empty() {
                        m.insert("reason".into(), Value::String(rsn.into()));
                    }
                }
                let v = w
                    .post_signed(
                        c.g("mch_id"),
                        c.g("cert_serial_no"),
                        "/v3/refund/domestic/refunds",
                        &body,
                    )
                    .await?;
                let st = v.trim("status").to_ascii_uppercase();
                let refunded = match v.i64("amount.refund") {
                    a if a > 0 => a,
                    _ => r.refund_cents,
                };
                Ok(RefundResult {
                    succeeded: st == "SUCCESS",
                    pending: st == "PROCESSING",
                    refund_no: rno.into(),
                    gateway_refund_no: first_non_empty(&[v.trim("refund_id"), rno]).into(),
                    refunded_cents: refunded,
                    currency: first_non_empty(&[v.trim("amount.currency"), &cur])
                        .to_ascii_uppercase(),
                    raw: into_obj(v),
                })
            }
            PayKind::Epay | PayKind::UnionPay(_) => Err(DriverError::RefundNotSupported),
        }
    }
}
