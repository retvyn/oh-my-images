use std::cell::RefCell;
use std::sync::{Arc, LazyLock};

use aes_gcm::aead::{Aead, AeadInOut, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};
use argon2::password_hash::phc::PasswordHash;
use argon2::password_hash::{PasswordHasher, PasswordVerifier};
use argon2::{Algorithm, Argon2, Params, Version};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64_URL;
use chrono::{DateTime, Duration, Utc};
use hmac::{Hmac, Mac};
use rand::{Rng, TryRng, rngs::SysRng};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use tokio::sync::Semaphore;

/// Installs the process-default `rustls` `ring` `CryptoProvider` once.
/// Required by `reqwest` 0.13 when built with `rustls-no-provider`.
pub fn install_default_tls_provider() {
    static INIT: std::sync::Once = std::sync::Once::new();
    INIT.call_once(|| {
        #[expect(
            deprecated,
            reason = "rustls 0.23.48 deprecated ring for lack of PQ; tracked for rustls 0.24"
        )]
        rustls::crypto::ring::default_provider()
            .install_default()
            .ok();
    });
}

pub const AES256_KEY_SIZE: usize = 32;
pub const AES_GCM_NONCE_SIZE: usize = 12;
pub const AES_GCM_TAG_SIZE: usize = 16;
pub const JWT_ISSUER: &str = "oh-my-images";

const ARGON2_PREFIX: &str = "$argon2id$v=19$m=65536,t=3,p=2$";
const HS256_HDR_A: &str = "eyJ0eXAiOiJKV1QiLCJhbGciOiJIUzI1NiJ9";
const HS256_HDR_B: &str = "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9";

type HmacSha256 = Hmac<Sha256>;
type Res<T = ()> = Result<T, CryptoError>;
type Ts = DateTime<Utc>;

static PASSWORD_SEMAPHORE: LazyLock<Arc<Semaphore>> = LazyLock::new(|| {
    let permits = std::thread::available_parallelism().map_or(2, |n| n.get().clamp(1, 4));
    Arc::new(Semaphore::new(permits))
});

crate::def_err! {
    pub enum CryptoError {
        #[error("crypto: invalid HMAC signature")] InvalidSignature,
        #[error("crypto: signed URL has expired")] UrlExpired,
        #[error("crypto: password must not be empty")] EmptyPassword,
        #[error("crypto: invalid password hash format")] InvalidPasswordHash,
        #[error("auth: invalid JWT: {0}")] InvalidJwt(String),
        #[error("crypto: {0}")] Other(String),
    }
    from_str: [hex::FromHexError, serde_json::Error];
    to_app(e): {
        CryptoError::UrlExpired => Self::url_expired("signed URL has expired"),
        CryptoError::InvalidSignature => Self::invalid_signature("invalid HMAC signature"),
        CryptoError::InvalidJwt(_) => Self::invalid_token(e.to_string()),
        o => Self::internal("CRYPTO_ERROR", o.to_string()),
    }
}

fn c_err(m: impl std::fmt::Display) -> CryptoError {
    CryptoError::Other(m.to_string())
}
fn j_err(e: impl std::fmt::Display) -> CryptoError {
    CryptoError::InvalidJwt(e.to_string())
}

#[derive(Clone)]
pub struct Cipher {
    aead: Aes256Gcm,
}
crate::impl_opaque_debug!(Cipher);

impl Cipher {
    pub fn new(key: &[u8]) -> Res<Self> {
        let aead = <Aes256Gcm as KeyInit>::new_from_slice(key)
            .map_err(|_| c_err("AES-256 key must be 32 bytes"))?;
        Ok(Self { aead })
    }
    pub fn from_hex(hex_key: &str) -> Res<Self> {
        Self::new(&hex::decode(hex_key.trim())?)
    }
    fn seal_in_place(&self, mut out: Vec<u8>) -> Res<Vec<u8>> {
        let (n, b) = out.split_at_mut(AES_GCM_NONCE_SIZE);
        let nonce = Nonce::try_from(&*n).map_err(|_| c_err("invalid nonce"))?;
        let tag = self
            .aead
            .encrypt_inout_detached(&nonce, b"", b.into())
            .map_err(|_| c_err("encrypt failed"))?;
        out.extend_from_slice(&tag);
        Ok(out)
    }
    pub fn encrypt(&self, pt: &[u8]) -> Res<Vec<u8>> {
        let mut out = Vec::with_capacity(AES_GCM_NONCE_SIZE + pt.len() + AES_GCM_TAG_SIZE);
        out.resize(AES_GCM_NONCE_SIZE, 0);
        rand::rng().fill_bytes(&mut out);
        out.extend_from_slice(pt);
        self.seal_in_place(out)
    }
    pub fn decrypt(&self, ct: &[u8]) -> Res<Vec<u8>> {
        if ct.len() < AES_GCM_NONCE_SIZE + AES_GCM_TAG_SIZE {
            return Err(c_err("ciphertext too short"));
        }
        let (n, b) = ct.split_at(AES_GCM_NONCE_SIZE);
        let nonce = Nonce::try_from(n).map_err(|_| c_err("invalid nonce"))?;
        self.aead
            .decrypt(&nonce, b)
            .map_err(|_| c_err("decrypt failed"))
    }
    pub fn encrypt_json<T: Serialize>(&self, v: &T) -> Res<Vec<u8>> {
        let mut out = Vec::with_capacity(AES_GCM_NONCE_SIZE + 128 + AES_GCM_TAG_SIZE);
        out.resize(AES_GCM_NONCE_SIZE, 0);
        rand::rng().fill_bytes(&mut out);
        serde_json::to_writer(&mut out, v)?;
        self.seal_in_place(out)
    }
    pub fn decrypt_json<T: DeserializeOwned>(&self, ct: &[u8]) -> Res<T> {
        Ok(serde_json::from_slice(&self.decrypt(ct)?)?)
    }
}

#[derive(Clone)]
pub struct URLSigner {
    mac: HmacSha256,
}
crate::impl_opaque_debug!(URLSigner);

impl URLSigner {
    pub fn new(sec: &[u8]) -> Res<Self> {
        if sec.is_empty() {
            return Err(c_err("HMAC secret must not be empty"));
        }
        Ok(Self {
            mac: <HmacSha256 as KeyInit>::new_from_slice(sec).map_err(|_| c_err("empty secret"))?,
        })
    }
    fn mac(&self, purpose: &str, key: &str, query: &str, exp: i64) -> [u8; 32] {
        let mut m = self.mac.clone();
        for p in [purpose.as_bytes(), key.as_bytes(), query.as_bytes()] {
            m.update(p);
            m.update(&[0]);
        }
        let mut buf = core::fmt::NumBuffer::new();
        m.update(exp.format_into(&mut buf).as_bytes());
        m.finalize().into_bytes().into()
    }
    fn verify(&self, k: &str, q: &str, exp: i64, sig: &str, now: Ts, allow0: bool) -> Res {
        if (!allow0 || exp > 0) && exp <= now.timestamp() {
            return Err(CryptoError::UrlExpired);
        }
        let mut got = [0u8; 32];
        hex::decode_to_slice(sig, &mut got).map_err(|_| CryptoError::InvalidSignature)?;
        let p = if allow0 { "process" } else { "private" };
        constant_time_eq(&self.mac(p, k, q, exp), &got)
            .then_some(())
            .ok_or(CryptoError::InvalidSignature)
    }
    pub fn sign_private_url(&self, k: &str, exp: Ts) -> (i64, String) {
        let e = exp.timestamp();
        (e, hex::encode(self.mac("private", k, "", e)))
    }
    pub fn verify_private_url(&self, k: &str, exp: i64, sig: &str, now: Ts) -> Res {
        self.verify(k, "", exp, sig, now, false)
    }
    pub fn sign_cloud_process(&self, k: &str, q: &str, exp: Ts) -> (i64, String) {
        let e = exp.timestamp();
        (e, hex::encode(self.mac("process", k, q, e)))
    }
    pub fn verify_cloud_process(&self, k: &str, q: &str, exp: i64, sig: &str, now: Ts) -> Res {
        self.verify(k, q, exp, sig, now, true)
    }
}

pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && bool::from(a.ct_eq(b))
}
pub fn sha256_hex(data: &[u8]) -> String {
    hex::encode(Sha256::digest(data))
}
pub fn generate_key_hex() -> Res<String> {
    let mut b = [0u8; AES256_KEY_SIZE];
    SysRng.try_fill_bytes(&mut b).map_err(c_err)?;
    Ok(hex::encode(b))
}
pub fn random_hex(n: usize) -> Res<String> {
    if n == 0 {
        return Err(c_err("random length must be positive"));
    }
    if n <= 64 {
        let mut s = [0u8; 64];
        rand::rng().fill_bytes(&mut s[..n]);
        return Ok(hex::encode(&s[..n]));
    }
    let mut b = vec![0u8; n];
    rand::rng().fill_bytes(&mut b);
    Ok(hex::encode(b))
}
pub(crate) fn push_random_hex(out: &mut String, n: usize) {
    let n = n.min(32);
    let mut b = [0u8; 32];
    let mut h = [0u8; 64];
    rand::rng().fill_bytes(&mut b[..n]);
    hex::encode_to_slice(&b[..n], &mut h[..n * 2]).ok();
    if let Ok(s) = std::str::from_utf8(&h[..n * 2]) {
        out.push_str(s);
    }
}

fn rand_alpha(len: usize, alpha: &[u8]) -> Res<String> {
    if len == 0 {
        return Err(c_err("random length must be positive"));
    }
    let lim = (256 / alpha.len()) * alpha.len();
    let (mut out, mut pool, mut rng) = (String::with_capacity(len), [0u8; 64], rand::rng());
    while out.len() < len {
        rng.fill_bytes(&mut pool);
        for &b in pool
            .iter()
            .filter(|&&b| (b as usize) < lim)
            .take(len - out.len())
        {
            out.push(alpha[(b as usize) % alpha.len()] as char);
        }
    }
    Ok(out)
}
pub fn random_alphanumeric(len: usize) -> Res<String> {
    const A: &[u8] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
    rand_alpha(len, A)
}
pub fn random_numeric_code(digits: usize) -> Res<String> {
    rand_alpha(digits, b"0123456789")
}
pub fn decode_secret_bytes(raw: &str) -> Vec<u8> {
    let t = raw.trim();
    if t.is_empty() {
        return Vec::new();
    }
    let dec = hex::decode(t).ok().filter(|d| !d.is_empty());
    dec.unwrap_or_else(|| t.as_bytes().to_vec())
}

pub fn hash_password(pw: &str) -> Res<String> {
    if pw.is_empty() {
        return Err(CryptoError::EmptyPassword);
    }
    let p = Params::new(64 * 1024, 3, 2, Some(32)).map_err(c_err)?;
    let a2 = Argon2::new(Algorithm::Argon2id, Version::V0x13, p);
    let hash: PasswordHash = a2.hash_password(pw.as_bytes()).map_err(c_err)?;
    Ok(hash.to_string())
}

pub fn verify_password(pw: &str, enc: &str) -> Res<bool> {
    if pw.is_empty() || enc.is_empty() {
        return Ok(false);
    }
    let bad = || CryptoError::InvalidPasswordHash;
    if enc.starts_with("$argon2id$") {
        let parsed = PasswordHash::new(enc).map_err(|_| bad())?;
        if parsed.algorithm != Algorithm::Argon2id.ident()
            || parsed.version != Some(Version::V0x13 as u32)
            || parsed.salt.is_none()
            || parsed.hash.is_none()
        {
            return Err(bad());
        }
        return match Argon2::default().verify_password(pw.as_bytes(), &parsed) {
            Ok(()) => Ok(true),
            Err(argon2::password_hash::Error::PasswordInvalid) => Ok(false),
            Err(e) => Err(c_err(e)),
        };
    }
    if enc.starts_with("$2a$") || enc.starts_with("$2b$") || enc.starts_with("$2y$") {
        return bcrypt::verify(pw, enc).map_err(c_err);
    }
    Err(bad())
}

/// CPU- and memory-bounded asynchronous Argon2id password hashing offloaded via `spawn_blocking`.
pub async fn hash_password_async(pw: impl Into<String>) -> Res<String> {
    let pw = pw.into();
    if pw.is_empty() {
        return Err(CryptoError::EmptyPassword);
    }
    let _permit = Arc::clone(&*PASSWORD_SEMAPHORE)
        .acquire_owned()
        .await
        .map_err(|_| c_err("password hash semaphore closed"))?;
    tokio::task::spawn_blocking(move || hash_password(&pw))
        .await
        .map_err(|e| c_err(format!("password hash task failed: {e}")))?
}

/// CPU- and memory-bounded asynchronous Argon2id/bcrypt password verification offloaded via `spawn_blocking`.
pub async fn verify_password_async(pw: impl Into<String>, enc: impl Into<String>) -> Res<bool> {
    let (pw, enc) = (pw.into(), enc.into());
    if pw.is_empty() || enc.is_empty() {
        return Ok(false);
    }
    let _permit = Arc::clone(&*PASSWORD_SEMAPHORE)
        .acquire_owned()
        .await
        .map_err(|_| c_err("password verify semaphore closed"))?;
    tokio::task::spawn_blocking(move || verify_password(&pw, &enc))
        .await
        .map_err(|e| c_err(format!("password verify task failed: {e}")))?
}

#[inline]
pub fn needs_rehash(enc: &str) -> bool {
    enc.strip_prefix(ARGON2_PREFIX)
        .is_none_or(|r| !matches!(r.split_once('$'), Some((_, t)) if !t.contains('$')))
}

crate::dto! {
    #[derive(Eq)] pub struct SessionClaims { username: String, role: String, #[serde(rename = "ver", default, skip_serializing_if = "crate::model::is_default")] session_version: i64, jti: String => str, sub: String, iss: String => str, iat: i64, exp: i64, }
    #[derive(Default, Eq)] pub struct UnlockClaims { albums: Vec<String> => vec, shares: Vec<String> => vec, iat: i64, exp: i64, }
}

thread_local! {
    static JWT_HMAC_CACHE: RefCell<Vec<(Box<[u8]>, HmacSha256)>> = const { RefCell::new(Vec::new()) };
}

fn cached_hmac(sec: &[u8]) -> Res<HmacSha256> {
    if sec.is_empty() {
        return Err(j_err("empty secret"));
    }
    JWT_HMAC_CACHE.with(|cell| {
        if let Some((_, mac)) = cell.borrow().iter().find(|(k, _)| constant_time_eq(k, sec)) {
            return Ok(mac.clone());
        }
        let mac = <HmacSha256 as KeyInit>::new_from_slice(sec).map_err(j_err)?;
        let mut cache = cell.borrow_mut();
        if cache.len() >= 4 {
            cache.remove(0);
        }
        cache.push((sec.into(), mac.clone()));
        Ok(mac)
    })
}

/// Pre-keyed HS256 JWT issuer/verifier avoiding per-call HMAC key scheduling.
#[derive(Clone)]
pub struct JwtCodec {
    mac: HmacSha256,
}
crate::impl_opaque_debug!(JwtCodec);

impl JwtCodec {
    pub fn new(sec: &[u8]) -> Res<Self> {
        if sec.is_empty() {
            return Err(j_err("empty secret"));
        }
        Ok(Self {
            mac: <HmacSha256 as KeyInit>::new_from_slice(sec).map_err(j_err)?,
        })
    }
    pub fn issue_session_with_version(
        &self,
        uid: &str,
        uname: &str,
        role: &str,
        ver: i64,
        ttl: Duration,
    ) -> Res<String> {
        encode_hs256_mac(
            self.mac.clone(),
            &build_session_claims(uid, uname, role, ver, ttl)?,
        )
    }
    pub fn parse_session(&self, raw: &str) -> Res<SessionClaims> {
        validate_session_claims(decode_hs256_mac(
            self.mac.clone(),
            raw,
            |x: &SessionClaims| x.exp,
        )?)
    }
}

fn encode_hs256_mac<T: Serialize>(mut mac: HmacSha256, claims: &T) -> Res<String> {
    let body = serde_json::to_vec(claims)?;
    let mut out = String::with_capacity(HS256_HDR_A.len() + 45 + (body.len() * 4 / 3 + 4));
    out.push_str(HS256_HDR_A);
    out.push('.');
    B64_URL.encode_string(&body, &mut out);
    mac.update(out.as_bytes());
    let sig = mac.finalize().into_bytes();
    out.push('.');
    B64_URL.encode_string(sig, &mut out);
    Ok(out)
}

fn decode_hs256_mac<T: DeserializeOwned>(
    mut mac: HmacSha256,
    raw: &str,
    exp_of: fn(&T) -> i64,
) -> Res<T> {
    let parts = raw
        .split_once('.')
        .and_then(|(h, r)| r.split_once('.').map(|(p, s)| (h, p, s)));
    let (h, p, sig) = parts
        .filter(|(_, _, s)| !s.is_empty() && !s.contains('.'))
        .ok_or_else(|| j_err("malformed"))?;
    if h != HS256_HDR_A && h != HS256_HDR_B {
        #[derive(Deserialize)]
        struct Hdr {
            alg: String,
        }
        let hb = B64_URL.decode(h).map_err(j_err)?;
        if serde_json::from_slice::<Hdr>(&hb).map_err(j_err)?.alg != "HS256" {
            return Err(j_err("unsupported alg"));
        }
    }
    if sig.len() != 43 {
        return Err(j_err("invalid signature"));
    }
    let mut got_sig = [0u8; 33];
    if B64_URL.decode_slice(sig, &mut got_sig).ok() != Some(32) {
        return Err(j_err("invalid signature"));
    }
    let msg = &raw.as_bytes()[..h.len() + 1 + p.len()];
    mac.update(msg);
    let expected = mac.finalize().into_bytes();
    if !constant_time_eq(&expected, &got_sig[..32]) {
        return Err(j_err("invalid signature"));
    }
    let claims: T = if p.len() <= 680 {
        let mut pb = [0u8; 513];
        let n = B64_URL.decode_slice(p, &mut pb).map_err(j_err)?;
        serde_json::from_slice(&pb[..n]).map_err(j_err)?
    } else {
        serde_json::from_slice(&B64_URL.decode(p).map_err(j_err)?).map_err(j_err)?
    };
    if exp_of(&claims) <= Utc::now().timestamp() {
        return Err(j_err("expired"));
    }
    Ok(claims)
}

fn encode_hs256<T: Serialize>(sec: &[u8], claims: &T) -> Res<String> {
    encode_hs256_mac(cached_hmac(sec)?, claims)
}

fn decode_hs256<T: DeserializeOwned>(sec: &[u8], raw: &str, exp_of: fn(&T) -> i64) -> Res<T> {
    decode_hs256_mac(cached_hmac(sec)?, raw, exp_of)
}

fn jwt_ts(ttl: Duration, def: i64) -> (i64, i64) {
    let (now, s) = (Utc::now().timestamp(), ttl.num_seconds());
    (now, now + if s <= 0 { def } else { s })
}

fn build_session_claims(
    uid: &str,
    uname: &str,
    role: &str,
    ver: i64,
    ttl: Duration,
) -> Res<SessionClaims> {
    let (iat, exp) = jwt_ts(ttl, 7 * 86_400);
    Ok(SessionClaims {
        username: uname.into(),
        role: role.into(),
        session_version: ver.max(1),
        jti: random_hex(16)?,
        sub: uid.into(),
        iss: JWT_ISSUER.into(),
        iat,
        exp,
    })
}

fn validate_session_claims(c: SessionClaims) -> Res<SessionClaims> {
    if c.sub.is_empty() {
        return Err(j_err("missing sub"));
    }
    if c.iss != JWT_ISSUER {
        return Err(j_err("invalid iss"));
    }
    Ok(c)
}

pub fn issue_session_jwt_with_version(
    sec: &[u8],
    uid: &str,
    uname: &str,
    role: &str,
    ver: i64,
    ttl: Duration,
) -> Res<String> {
    encode_hs256(sec, &build_session_claims(uid, uname, role, ver, ttl)?)
}
pub fn parse_session_jwt(sec: &[u8], raw: &str) -> Res<SessionClaims> {
    validate_session_claims(decode_hs256(sec, raw, |x: &SessionClaims| x.exp)?)
}
pub fn issue_unlock_jwt(
    sec: &[u8],
    albums: Vec<String>,
    shares: Vec<String>,
    ttl: Duration,
) -> Res<String> {
    let (iat, exp) = jwt_ts(ttl, 86_400);
    let c = UnlockClaims {
        albums,
        shares,
        iat,
        exp,
    };
    encode_hs256(sec, &c)
}
pub fn parse_unlock_jwt(sec: &[u8], raw: &str) -> Res<UnlockClaims> {
    decode_hs256(sec, raw, |x: &UnlockClaims| x.exp)
}
