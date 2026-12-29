use std::collections::BTreeMap;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64_URL;
use hmac::{Hmac, KeyInit, Mac};
use ring::signature::{ECDSA_P256_SHA256_ASN1, ED25519, UnparsedPublicKey};
use serde::{Deserialize, Serialize};
use sha1::Sha1;
use subtle::ConstantTimeEq;

use crate::crypto;

type HmacSha1 = Hmac<Sha1>;

pub const PHASH_SIMILAR_MAX_DISTANCE: u32 = 3;

/// Splits a 64-bit perceptual hash into four signed 16-bit bands (`i16`) for 4-band
/// Pigeonhole Multi-Index Hashing (MIH). Any two hashes with Hamming distance `d <= 3`
/// are mathematically guaranteed to share at least one identical 16-bit band.
#[inline]
pub fn phash_bands(phash: i64) -> [i16; 4] {
    let u = phash as u64;
    let to_i16 = |v: u64| ((v as u16) ^ 0x8000) as i16;
    [to_i16(u >> 48), to_i16(u >> 32), to_i16(u >> 16), to_i16(u)]
}

#[inline]
pub fn phash_hamming(a: i64, b: i64) -> u32 {
    ((a as u64) ^ (b as u64)).count_ones()
}

// ---- PAT Least-Privilege Scope Validation ----

pub const ALLOWED_PAT_ABILITIES: &[&str] = &[
    "photos:upload",
    "photos:read",
    "photos:write",
    "photos:delete",
    "albums:read",
    "albums:write",
    "albums:delete",
    "shares:read",
    "shares:write",
    "shares:delete",
    "profile:read",
    "orders:read",
    "plans:read",
    "tickets:read",
    "tickets:write",
    "notifications:read",
    "notifications:write",
    "social:write",
    "ai:read",
    "ai:write",
    "mcp:use",
];

/// Validates PAT abilities: strictly forbids wildcard `*`, `foo:*`, and any `admin:*` scopes.
pub fn validate_pat_abilities(abilities: &[String]) -> Result<Vec<String>, String> {
    if abilities.is_empty() {
        return Err("at least one explicit ability is required".into());
    }
    let mut out = Vec::with_capacity(abilities.len());
    for raw in abilities {
        let ab = raw.trim().to_ascii_lowercase();
        if ab.is_empty() {
            continue;
        }
        if ab.contains('*') {
            return Err("wildcard abilities ('*') are forbidden for personal access tokens".into());
        }
        if ab.starts_with("admin:") || ab == "admin" {
            return Err(
                "administrative abilities cannot be granted to personal access tokens".into(),
            );
        }
        if !ALLOWED_PAT_ABILITIES.contains(&ab.as_str()) {
            return Err(format!("unsupported personal access token ability: {ab}"));
        }
        if !out.contains(&ab) {
            out.push(ab);
        }
    }
    if out.is_empty() {
        return Err("at least one explicit ability is required".into());
    }
    Ok(out)
}

// ---- RFC 6238 TOTP & Recovery Codes ----

const BASE32_ALPHABET: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";

pub fn base32_encode(data: &[u8]) -> String {
    let mut out = String::with_capacity((data.len() * 8).div_ceil(5));
    let mut buf: u32 = 0;
    let mut bits: u32 = 0;
    for &b in data {
        buf = (buf << 8) + u32::from(b);
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            out.push(BASE32_ALPHABET[((buf >> bits) & 0x1f) as usize] as char);
        }
    }
    if bits > 0 {
        out.push(BASE32_ALPHABET[((buf << (5 - bits)) & 0x1f) as usize] as char);
    }
    out
}

pub fn base32_decode(encoded: &str) -> Result<Vec<u8>, String> {
    let mut out = Vec::with_capacity((encoded.len() * 5) / 8);
    let mut buf: u32 = 0;
    let mut bits: u32 = 0;
    for ch in encoded.bytes() {
        if ch == b'=' || ch.is_ascii_whitespace() || ch == b'-' {
            continue;
        }
        let val = match ch.to_ascii_uppercase() {
            b'A'..=b'Z' => u32::from(ch.to_ascii_uppercase() - b'A'),
            b'2'..=b'7' => u32::from(ch - b'2' + 26),
            _ => return Err("invalid base32 character in TOTP secret".into()),
        };
        buf = (buf << 5) + val;
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            out.push(((buf >> bits) & 0xff) as u8);
        }
    }
    if out.is_empty() {
        return Err("empty TOTP secret".into());
    }
    Ok(out)
}

pub fn generate_totp_secret_base32() -> Result<String, String> {
    let raw = hex::decode(crypto::random_hex(20).map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())?;
    Ok(base32_encode(&raw))
}

pub fn totp_otpauth_uri(issuer: &str, account: &str, secret_b32: &str) -> String {
    let enc = |s: &str| url::form_urlencoded::byte_serialize(s.as_bytes()).collect::<String>();
    let iss = enc(if issuer.trim().is_empty() {
        "Oh-My-Images"
    } else {
        issuer.trim()
    });
    let acc = enc(account.trim());
    format!(
        "otpauth://totp/{iss}:{acc}?secret={secret_b32}&issuer={iss}&algorithm=SHA1&digits=6&period=30"
    )
}

pub fn compute_totp_code(secret_bytes: &[u8], counter: u64) -> Result<String, String> {
    let mut mac = <HmacSha1 as KeyInit>::new_from_slice(secret_bytes)
        .map_err(|_| "invalid TOTP key".to_string())?;
    mac.update(&counter.to_be_bytes());
    let hash = mac.finalize().into_bytes();
    let offset = usize::from(hash[19] & 0x0f);
    let bin = u32::from_be_bytes([
        hash[offset] & 0x7f,
        hash[offset + 1],
        hash[offset + 2],
        hash[offset + 3],
    ]);
    Ok(format!("{:06}", bin % 1_000_000))
}

/// Verifies a 6-digit RFC 6238 TOTP code within ±1 time step (30s period) in constant time.
pub fn verify_totp_code(secret_b32: &str, code: &str, unix_secs: i64) -> bool {
    let clean: String = code.chars().filter(char::is_ascii_digit).collect();
    if clean.len() != 6 || unix_secs < 0 {
        return false;
    }
    let Ok(secret) = base32_decode(secret_b32) else {
        return false;
    };
    let step = (unix_secs as u64) / 30;
    let mut matched = 0u8;
    for delta in [step.saturating_sub(1), step, step.saturating_add(1)] {
        if let Ok(expected) = compute_totp_code(&secret, delta) {
            matched |= expected.as_bytes().ct_eq(clean.as_bytes()).unwrap_u8();
        }
    }
    matched == 1
}

/// Generates `count` human-friendly recovery codes (e.g. `ABCD-EFGH`) and their SHA-256 hashes.
pub fn generate_recovery_codes(count: usize) -> Result<Vec<(String, String)>, String> {
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        let a = crypto::random_alphanumeric(4)
            .map_err(|e| e.to_string())?
            .to_ascii_uppercase();
        let b = crypto::random_alphanumeric(4)
            .map_err(|e| e.to_string())?
            .to_ascii_uppercase();
        let plain = format!("{a}-{b}");
        let hash = crypto::sha256_hex(plain.as_bytes());
        out.push((plain, hash));
    }
    Ok(out)
}

// ---- Cryptographic Verification (Ed25519 Self-Upgrade & WebAuthn ES256 Passkey) ----

pub fn verify_ed25519_signature(
    public_key_bytes: &[u8],
    message: &[u8],
    signature_bytes: &[u8],
) -> bool {
    UnparsedPublicKey::new(&ED25519, public_key_bytes)
        .verify(message, signature_bytes)
        .is_ok()
}

/// Standard 26-byte DER ASN.1 SubjectPublicKeyInfo header for P-256 (prime256v1) keys
/// returned by WebAuthn `AuthenticatorAttestationResponse.getPublicKey()`.
const P256_SPKI_PREFIX: &[u8; 26] = &[
    0x30, 0x59, 0x30, 0x13, 0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01, 0x06, 0x08, 0x2a,
    0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07, 0x03, 0x42, 0x00,
];

/// Extracts raw 65-byte uncompressed SEC1 P-256 key (`0x04 || x || y`) from either raw SEC1
/// or 91-byte browser DER SubjectPublicKeyInfo bytes.
pub fn normalize_p256_public_key_sec1(raw: &[u8]) -> Option<&[u8]> {
    if raw.len() == 65 && raw[0] == 0x04 {
        Some(raw)
    } else if raw.len() == 91 && raw.starts_with(P256_SPKI_PREFIX) && raw[26] == 0x04 {
        Some(&raw[26..])
    } else {
        None
    }
}

/// Verifies a WebAuthn assertion using either uncompressed SEC1 P-256 public key (65 bytes)
/// or DER SubjectPublicKeyInfo (91 bytes from browser `getPublicKey()`)
/// over `authenticator_data || SHA-256(client_data_json)` with ASN.1 DER ECDSA signature.
pub fn verify_webauthn_es256_assertion(
    public_key_bytes: &[u8],
    authenticator_data: &[u8],
    client_data_json: &[u8],
    signature_der: &[u8],
) -> bool {
    let Some(public_key_sec1) = normalize_p256_public_key_sec1(public_key_bytes) else {
        return false;
    };
    let hash = sha2::Sha256::digest(client_data_json);
    let mut signed = Vec::with_capacity(authenticator_data.len() + hash.len());
    signed.extend_from_slice(authenticator_data);
    signed.extend_from_slice(&hash);
    UnparsedPublicKey::new(&ECDSA_P256_SHA256_ASN1, public_key_sec1)
        .verify(&signed, signature_der)
        .is_ok()
}

use sha2::Digest as _;

pub fn hmac_sha256_hex(secret: &[u8], data: &[u8]) -> Result<String, String> {
    let mut mac = <Hmac<sha2::Sha256> as KeyInit>::new_from_slice(secret)
        .map_err(|_| "invalid HMAC secret".to_string())?;
    mac.update(data);
    Ok(hex::encode(mac.finalize().into_bytes()))
}

pub fn b64url_encode(data: &[u8]) -> String {
    B64_URL.encode(data)
}

pub fn b64url_decode(raw: &str) -> Result<Vec<u8>, String> {
    B64_URL
        .decode(raw.trim().trim_end_matches('='))
        .map_err(|e| format!("invalid base64url: {e}"))
}

// ---- Built-in Disposable Email Domain Blocklist ----

const BUILTIN_DISPOSABLE_DOMAINS: &[&str] = &[
    "10minutemail.com",
    "10minutemail.net",
    "20minutemail.com",
    "33mail.com",
    "anonbox.net",
    "bccto.me",
    "burnermail.io",
    "chacuo.net",
    "dispostable.com",
    "dropmail.me",
    "emailondeck.com",
    "fakeinbox.com",
    "fakemail.net",
    "getairmail.com",
    "getnada.com",
    "guerrillamail.biz",
    "guerrillamail.com",
    "guerrillamail.de",
    "guerrillamail.info",
    "guerrillamail.net",
    "guerrillamail.org",
    "guerrillamailblock.com",
    "harakirimail.com",
    "incognitomail.org",
    "inboxbear.com",
    "jetable.org",
    "linshiyouxiang.net",
    "mailcatch.com",
    "maildrop.cc",
    "mailinator.com",
    "mailnesia.com",
    "mailsac.com",
    "mailtemp.net",
    "mintemail.com",
    "moakt.com",
    "mohmal.com",
    "mytemp.email",
    "nada.email",
    "nowmymail.com",
    "sharklasers.com",
    "spam4.me",
    "spambox.us",
    "spamgourmet.com",
    "temp-mail.io",
    "temp-mail.org",
    "tempail.com",
    "tempinbox.com",
    "tempmail.com",
    "tempmail.net",
    "tempmailo.com",
    "tempr.email",
    "throwawaymail.com",
    "tmpmail.net",
    "tmpmail.org",
    "trashmail.com",
    "trashmail.de",
    "trashmail.me",
    "trashmail.net",
    "yopmail.com",
    "yopmail.fr",
    "yopmail.net",
];

pub fn is_disposable_email(email: &str) -> bool {
    let Some((_, domain)) = email.trim().rsplit_once('@') else {
        return false;
    };
    let d = domain.trim().to_ascii_lowercase();
    BUILTIN_DISPOSABLE_DOMAINS
        .iter()
        .any(|&bad| d == bad || d.ends_with(&format!(".{bad}")))
}

// ---- Backend 3-Color Scheme Derivation + WCAG 2.1 Contrast Validator ----

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ColorSchemeInput {
    pub name: String,
    pub background: String,
    pub text: String,
    pub accent: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DerivedColorScheme {
    pub name: String,
    pub is_dark: bool,
    pub background: String,
    pub text: String,
    pub accent: String,
    pub text_contrast: f64,
    pub surface_text_contrast: f64,
    pub accent_contrast: f64,
    pub css_vars: BTreeMap<String, String>,
}

pub fn parse_hex_rgb(raw: &str) -> Result<(u8, u8, u8), String> {
    let s = raw.trim().strip_prefix('#').unwrap_or(raw.trim());
    let full = if s.len() == 3 && s.bytes().all(|b| b.is_ascii_hexdigit()) {
        let b = s.as_bytes();
        format!(
            "{}{}{}{}{}{}",
            b[0] as char, b[0] as char, b[1] as char, b[1] as char, b[2] as char, b[2] as char
        )
    } else if s.len() == 6 && s.bytes().all(|b| b.is_ascii_hexdigit()) {
        s.to_ascii_lowercase()
    } else {
        return Err(format!(
            "invalid hex color {raw:?}; expected #RGB or #RRGGBB"
        ));
    };
    let r = u8::from_str_radix(&full[0..2], 16).map_err(|_| "invalid hex")?;
    let g = u8::from_str_radix(&full[2..4], 16).map_err(|_| "invalid hex")?;
    let b = u8::from_str_radix(&full[4..6], 16).map_err(|_| "invalid hex")?;
    Ok((r, g, b))
}

#[inline]
fn fmt_hex((r, g, b): (u8, u8, u8)) -> String {
    format!("#{r:02x}{g:02x}{b:02x}")
}

#[inline]
fn blend(a: (u8, u8, u8), b: (u8, u8, u8), t: f64) -> (u8, u8, u8) {
    let mix = |x: u8, y: u8| -> u8 {
        ((f64::from(x) * (1.0 - t) + f64::from(y) * t)
            .round()
            .clamp(0.0, 255.0)) as u8
    };
    (mix(a.0, b.0), mix(a.1, b.1), mix(a.2, b.2))
}

pub fn relative_luminance((r, g, b): (u8, u8, u8)) -> f64 {
    let lin = |c: u8| {
        let s = f64::from(c) / 255.0;
        if s <= 0.03928 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * lin(r) + 0.7152 * lin(g) + 0.0722 * lin(b)
}

pub fn contrast_ratio(a: (u8, u8, u8), b: (u8, u8, u8)) -> f64 {
    let (la, lb) = (relative_luminance(a), relative_luminance(b));
    let (hi, lo) = if la >= lb { (la, lb) } else { (lb, la) };
    (hi + 0.05) / (lo + 0.05)
}

#[inline]
fn is_dark_luminance(lum: f64) -> bool {
    lum < 0.22
}

#[inline]
fn meets_wcag_aa_text(contrast: f64) -> bool {
    contrast >= 4.5
}

#[inline]
fn meets_wcag_ui_accent(contrast: f64) -> bool {
    contrast >= 3.0
}

/// Derives a complete accessible token set from 3 base colors (background, text, accent)
/// and enforces WCAG 2.1 contrast thresholds: text on background/surface >= 4.5:1, accent on background >= 3.0:1.
pub fn derive_and_validate_color_scheme(
    input: &ColorSchemeInput,
) -> Result<DerivedColorScheme, String> {
    let name = input.name.trim();
    if name.is_empty() || name.chars().count() > 40 {
        return Err("color scheme name must be 1..40 characters".into());
    }
    let bg = parse_hex_rgb(&input.background)?;
    let fg = parse_hex_rgb(&input.text)?;
    let accent = parse_hex_rgb(&input.accent)?;

    let is_dark = is_dark_luminance(relative_luminance(bg));
    let surface = if is_dark {
        blend(bg, (255, 255, 255), 0.04)
    } else {
        blend(bg, (0, 0, 0), 0.03)
    };
    let muted = if is_dark {
        blend(bg, (255, 255, 255), 0.07)
    } else {
        blend(bg, (0, 0, 0), 0.05)
    };
    let muted_fg = blend(fg, bg, 0.35);
    let border = if is_dark {
        blend(bg, (255, 255, 255), 0.14)
    } else {
        blend(bg, (0, 0, 0), 0.12)
    };

    let text_contrast = contrast_ratio(fg, bg);
    let surface_text_contrast = contrast_ratio(fg, surface);
    let accent_contrast = contrast_ratio(accent, bg);

    if !meets_wcag_aa_text(text_contrast) {
        return Err(format!(
            "scheme '{name}': text/background contrast {text_contrast:.2}:1 is below WCAG AA 4.5:1"
        ));
    }
    if !meets_wcag_aa_text(surface_text_contrast) {
        return Err(format!(
            "scheme '{name}': text/surface contrast {surface_text_contrast:.2}:1 is below WCAG AA 4.5:1"
        ));
    }
    if !meets_wcag_ui_accent(accent_contrast) {
        return Err(format!(
            "scheme '{name}': accent/background contrast {accent_contrast:.2}:1 is below WCAG 3.0:1"
        ));
    }

    let accent_fg =
        if contrast_ratio((255, 255, 255), accent) >= contrast_ratio((17, 17, 17), accent) {
            "#ffffff"
        } else {
            "#111111"
        };

    let sfx = if is_dark { "dark" } else { "light" };
    let mut css_vars = BTreeMap::new();
    css_vars.insert(format!("--omi-bg-{sfx}"), fmt_hex(bg));
    css_vars.insert(format!("--omi-surface-{sfx}"), fmt_hex(surface));
    css_vars.insert(format!("--omi-muted-{sfx}"), fmt_hex(muted));
    css_vars.insert(format!("--omi-fg-{sfx}"), fmt_hex(fg));
    css_vars.insert(format!("--omi-muted-fg-{sfx}"), fmt_hex(muted_fg));
    css_vars.insert(format!("--omi-border-{sfx}"), fmt_hex(border));
    css_vars.insert(format!("--omi-primary-{sfx}"), fmt_hex(accent));
    css_vars.insert(format!("--omi-primary-foreground-{sfx}"), accent_fg.into());

    Ok(DerivedColorScheme {
        name: name.into(),
        is_dark,
        background: fmt_hex(bg),
        text: fmt_hex(fg),
        accent: fmt_hex(accent),
        text_contrast: (text_contrast * 100.0).round() / 100.0,
        surface_text_contrast: (surface_text_contrast * 100.0).round() / 100.0,
        accent_contrast: (accent_contrast * 100.0).round() / 100.0,
        css_vars,
    })
}

/// Validates an IANA timezone name (e.g. `UTC`, `Asia/Shanghai`, `America/New_York`, `Etc/GMT-8`)
/// before passing it to PostgreSQL `AT TIME ZONE`.
pub fn sanitize_timezone(raw: &str) -> String {
    let t = raw.trim();
    let ok = !t.is_empty()
        && t.len() <= 64
        && t.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'_' | b'-' | b'+'));
    if ok { t.to_string() } else { "UTC".to_string() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phash_pigeonhole_guarantees_band_match_within_distance_3() {
        let base: i64 = 0x1234_5678_9abc_def0u64 as i64;
        let b0 = phash_bands(base);
        // Flip any 3 bits across different bands — at least 1 of 4 bands MUST remain equal.
        let flipped = ((base as u64) ^ (1u64 << 50) ^ (1u64 << 35) ^ (1u64 << 18)) as i64;
        assert_eq!(phash_hamming(base, flipped), 3);
        let b1 = phash_bands(flipped);
        assert!(b0.iter().zip(b1.iter()).any(|(x, y)| x == y));
    }

    #[test]
    fn pat_abilities_reject_wildcard_and_admin_scopes() {
        assert!(validate_pat_abilities(&["*".into()]).is_err());
        assert!(validate_pat_abilities(&["photos:*".into()]).is_err());
        assert!(validate_pat_abilities(&["admin:users".into()]).is_err());
        let ok = validate_pat_abilities(&["photos:upload".into(), "photos:read".into()]);
        assert_eq!(
            ok.as_deref().ok(),
            Some(["photos:upload".to_string(), "photos:read".to_string()].as_slice())
        );
    }

    #[test]
    fn totp_roundtrip_and_window_verification() {
        // RFC 6238 test vector secret: "12345678901234567890"
        let b32 = base32_encode(b"12345678901234567890");
        let code = compute_totp_code(b"12345678901234567890", 59 / 30).unwrap_or_default();
        assert_eq!(code, "287082");
        assert!(verify_totp_code(&b32, "287082", 59));
        assert!(verify_totp_code(&b32, "287082", 89)); // +1 step tolerance
        assert!(!verify_totp_code(&b32, "000000", 59));
    }

    #[test]
    fn color_scheme_wcag_validation_accepts_accessible_and_rejects_low_contrast() {
        let good = ColorSchemeInput {
            name: "Light".into(),
            background: "#ffffff".into(),
            text: "#1e1d1b".into(),
            accent: "#0a6c90".into(),
        };
        let derived = derive_and_validate_color_scheme(&good).expect("accessible scheme");
        assert!(!derived.is_dark);
        assert!(derived.text_contrast >= 4.5);
        assert!(derived.accent_contrast >= 3.0);

        let bad = ColorSchemeInput {
            name: "LowContrast".into(),
            background: "#ffffff".into(),
            text: "#cccccc".into(),
            accent: "#0a6c90".into(),
        };
        assert!(derive_and_validate_color_scheme(&bad).is_err());
    }

    #[test]
    fn disposable_email_detection_works() {
        assert!(is_disposable_email("test@mailinator.com"));
        assert!(is_disposable_email("foo@sub.yopmail.com"));
        assert!(!is_disposable_email("alice@gmail.com"));
    }

    #[test]
    fn webauthn_es256_verifies_both_raw_sec1_and_browser_spki_keys() {
        use ring::rand::SystemRandom;
        use ring::signature::{ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair, KeyPair};

        let rng = SystemRandom::new();
        let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng)
            .expect("generate p256 key");
        let kp = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, pkcs8.as_ref(), &rng)
            .expect("load p256 key");
        let sec1 = kp.public_key().as_ref();
        assert_eq!(sec1.len(), 65);

        let mut spki = Vec::with_capacity(91);
        spki.extend_from_slice(P256_SPKI_PREFIX);
        spki.extend_from_slice(sec1);
        assert_eq!(spki.len(), 91);

        let auth_data = b"0123456789abcdef0123456789abcdef\x01\x00\x00\x00\x01";
        let client_data = br#"{"type":"webauthn.get","challenge":"abc"}"#;
        let cd_hash = sha2::Sha256::digest(client_data);
        let mut msg = Vec::new();
        msg.extend_from_slice(auth_data);
        msg.extend_from_slice(&cd_hash);
        let sig = kp.sign(&rng, &msg).expect("sign assertion");

        assert!(verify_webauthn_es256_assertion(
            sec1,
            auth_data,
            client_data,
            sig.as_ref()
        ));
        assert!(verify_webauthn_es256_assertion(
            &spki,
            auth_data,
            client_data,
            sig.as_ref()
        ));
        assert!(!verify_webauthn_es256_assertion(
            &spki,
            auth_data,
            b"tampered",
            sig.as_ref()
        ));

        // Invalid key lengths/prefixes must be rejected by normalize_p256_public_key_sec1
        let mut bad_sec1 = sec1.to_vec();
        bad_sec1[0] = 0x02;
        assert!(normalize_p256_public_key_sec1(&bad_sec1).is_none());
        assert!(normalize_p256_public_key_sec1(&sec1[..64]).is_none());

        let mut bad_spki_prefix = spki.clone();
        bad_spki_prefix[0] ^= 0xff;
        assert!(normalize_p256_public_key_sec1(&bad_spki_prefix).is_none());

        let mut bad_spki_tag = spki.clone();
        bad_spki_tag[26] = 0x02;
        assert!(normalize_p256_public_key_sec1(&bad_spki_tag).is_none());
        assert!(normalize_p256_public_key_sec1(&spki[..90]).is_none());
    }

    #[test]
    fn phash_bands_and_pat_error_reasons_and_timezone() {
        assert_eq!(phash_bands(0), [-32768, -32768, -32768, -32768]);
        assert_eq!(phash_bands(-1), [32767, 32767, 32767, 32767]);
        assert_eq!(
            phash_bands(0x1234_5678_9abc_def0u64 as i64),
            [
                (0x1234i32 - 32768) as i16,
                (0x5678i32 - 32768) as i16,
                (0x9abci32 - 32768) as i16,
                (0xdef0i32 - 32768) as i16,
            ]
        );

        let w_err = validate_pat_abilities(&["photos:*".into()]).expect_err("wildcard");
        assert!(w_err.contains("wildcard"));
        let a1_err = validate_pat_abilities(&["admin".into()]).expect_err("admin");
        assert!(a1_err.contains("administrative"));
        let a2_err = validate_pat_abilities(&["admin:users".into()]).expect_err("admin:");
        assert!(a2_err.contains("administrative"));

        assert_eq!(sanitize_timezone("Asia/Shanghai"), "Asia/Shanghai");
        assert_eq!(sanitize_timezone("America/New_York"), "America/New_York");
        assert_eq!(sanitize_timezone("Etc/GMT-8"), "Etc/GMT-8");
        assert_eq!(sanitize_timezone("Etc/GMT+5"), "Etc/GMT+5");
        assert_eq!(sanitize_timezone(""), "UTC");
        assert_eq!(sanitize_timezone(&"A".repeat(64)), "A".repeat(64));
        assert_eq!(sanitize_timezone(&"A".repeat(65)), "UTC");
        assert_eq!(sanitize_timezone("UTC; DROP TABLE users"), "UTC");
    }

    #[test]
    fn base32_totp_recovery_hmac_ed25519_and_b64url() {
        // RFC 4648 base32 vectors (covers every remainder bit count 0..4 and high bits)
        for (plain, enc) in [
            (&b"f"[..], "MY"),
            (&b"fo"[..], "MZXQ"),
            (&b"foo"[..], "MZXW6"),
            (&b"foob"[..], "MZXW6YQ"),
            (&b"fooba"[..], "MZXW6YTB"),
            (&b"foobar"[..], "MZXW6YTBOI"),
            (&b"\xff"[..], "74"),
            (&b"\xff\xfe"[..], "777A"),
            (&b"\xab\xcd\xef"[..], "VPG66"),
        ] {
            assert_eq!(base32_encode(plain), enc);
            assert_eq!(base32_decode(enc).expect("decode"), plain);
        }
        // Padding, whitespace, hyphens, and digits '2'..'7'
        assert_eq!(base32_decode("MY======").expect("pad"), b"f");
        assert_eq!(base32_decode("M Z X Q").expect("ws"), b"fo");
        assert_eq!(base32_decode("MZ-XW-6").expect("dash"), b"foo");
        assert_eq!(
            base32_decode("27272727").expect("digits"),
            vec![0xd7, 0xf5, 0xfd, 0x7f, 0x5f]
        );

        let secret = generate_totp_secret_base32().expect("totp secret");
        assert_eq!(secret.len(), 32);
        assert_eq!(base32_decode(&secret).expect("decode secret").len(), 20);

        let uri = totp_otpauth_uri("My App", "alice@example.com", "JBSWY3DPEHPK3PXP");
        assert_eq!(
            uri,
            "otpauth://totp/My+App:alice%40example.com?secret=JBSWY3DPEHPK3PXP&issuer=My+App&algorithm=SHA1&digits=6&period=30"
        );
        assert!(totp_otpauth_uri("   ", "bob", "ABC").contains("Oh-My-Images:bob"));

        // TOTP boundary timestamps: unix_secs == 0 valid, unix_secs < 0 rejected even with wrapped counter code, short code rejected
        let b32 = base32_encode(b"12345678901234567890");
        let code0 = compute_totp_code(b"12345678901234567890", 0).expect("code0");
        let neg_wrapped_code =
            compute_totp_code(b"12345678901234567890", (-1i64 as u64) / 30).expect("neg code");
        assert!(verify_totp_code(&b32, &code0, 0));
        assert!(!verify_totp_code(&b32, &code0, -1));
        assert!(!verify_totp_code(&b32, &neg_wrapped_code, -1));
        assert!(!verify_totp_code(&b32, "12345", 0));

        // Recovery codes format & SHA-256 hash integrity
        let codes = generate_recovery_codes(4).expect("recovery codes");
        assert_eq!(codes.len(), 4);
        for (plain, hash) in &codes {
            assert_eq!(plain.len(), 9);
            assert_eq!(plain.as_bytes()[4], b'-');
            assert!(
                plain
                    .bytes()
                    .enumerate()
                    .all(|(i, b)| i == 4 || b.is_ascii_uppercase() || b.is_ascii_digit())
            );
            assert_eq!(hash, &crypto::sha256_hex(plain.as_bytes()));
        }

        // Ed25519 signature verification (valid, tampered, invalid lengths)
        use ring::rand::SystemRandom;
        use ring::signature::{Ed25519KeyPair, KeyPair};
        let rng = SystemRandom::new();
        let pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng).expect("ed25519 key");
        let kp = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).expect("load ed25519");
        let pubkey = kp.public_key().as_ref();
        let sig = kp.sign(b"release-v0.0.1");
        assert!(verify_ed25519_signature(
            pubkey,
            b"release-v0.0.1",
            sig.as_ref()
        ));
        assert!(!verify_ed25519_signature(pubkey, b"tampered", sig.as_ref()));
        assert!(!verify_ed25519_signature(
            &pubkey[..31],
            b"release-v0.0.1",
            sig.as_ref()
        ));
        assert!(!verify_ed25519_signature(
            pubkey,
            b"release-v0.0.1",
            &sig.as_ref()[..63]
        ));

        // HMAC-SHA256 RFC vector & base64url roundtrip
        assert_eq!(
            hmac_sha256_hex(b"key", b"The quick brown fox jumps over the lazy dog").expect("hmac"),
            "f7bc83f430538424b13298e6aa6fb143ef4d59a14946175997479dbc2d1a3cd8"
        );
        assert_eq!(b64url_encode(b"\xfb\xff\xfe"), "-__-");
        assert_eq!(b64url_decode("-__-==").expect("b64url"), b"\xfb\xff\xfe");
        assert!(b64url_decode("!!!").is_err());
    }

    #[test]
    fn color_math_and_wcag_scheme_derivation_cover_all_branches() {
        assert_eq!(parse_hex_rgb("#abc").expect("short"), (0xaa, 0xbb, 0xcc));
        assert_eq!(parse_hex_rgb("123456").expect("long"), (0x12, 0x34, 0x56));
        assert!(parse_hex_rgb("#ggg").is_err());
        assert!(parse_hex_rgb("#12345z").is_err());
        assert!(parse_hex_rgb("#1234").is_err());

        assert_eq!(fmt_hex((0x0a, 0x6c, 0x90)), "#0a6c90");
        assert_eq!(blend((10, 20, 30), (210, 120, 130), 0.25), (60, 45, 55));
        assert_eq!(blend((10, 20, 30), (210, 120, 130), 0.0), (10, 20, 30));
        assert_eq!(blend((10, 20, 30), (210, 120, 130), 1.0), (210, 120, 130));

        // Exact WCAG luminance & contrast references
        assert!((relative_luminance((0, 0, 0)) - 0.0).abs() < 1e-12);
        assert!((relative_luminance((255, 255, 255)) - 1.0).abs() < 1e-12);
        assert!((relative_luminance((255, 0, 0)) - 0.2126).abs() < 1e-12);
        assert!((relative_luminance((0, 255, 0)) - 0.7152).abs() < 1e-12);
        assert!((relative_luminance((0, 0, 255)) - 0.0722).abs() < 1e-12);
        let low_r = 0.2126 * ((10.0 / 255.0) / 12.92);
        assert!((relative_luminance((10, 0, 0)) - low_r).abs() < 1e-12);
        let mid_expected = 0.2126 * ((128.0 / 255.0 + 0.055) / 1.055_f64).powf(2.4)
            + 0.7152 * ((64.0 / 255.0 + 0.055) / 1.055_f64).powf(2.4)
            + 0.0722 * ((192.0 / 255.0 + 0.055) / 1.055_f64).powf(2.4);
        assert!((relative_luminance((128, 64, 192)) - mid_expected).abs() < 1e-12);

        assert!((contrast_ratio((255, 255, 255), (0, 0, 0)) - 21.0).abs() < 1e-9);
        assert!((contrast_ratio((128, 128, 128), (128, 128, 128)) - 1.0).abs() < 1e-9);

        // Exact threshold predicate boundaries
        assert!(is_dark_luminance(0.2199));
        assert!(!is_dark_luminance(0.22));
        assert!(meets_wcag_aa_text(4.5));
        assert!(!meets_wcag_aa_text(4.499));
        assert!(meets_wcag_ui_accent(3.0));
        assert!(!meets_wcag_ui_accent(2.999));

        // Name length bounds (empty rejected, 40 chars ok, 41 chars rejected)
        let ok_40 = derive_and_validate_color_scheme(&ColorSchemeInput {
            name: "a".repeat(40),
            background: "#ffffff".into(),
            text: "#1e1d1b".into(),
            accent: "#0a6c90".into(),
        })
        .expect("40-char name ok");
        assert_eq!(ok_40.background, "#ffffff");
        assert_eq!(ok_40.text, "#1e1d1b");
        assert_eq!(ok_40.accent, "#0a6c90");
        assert_eq!(
            ok_40
                .css_vars
                .get("--omi-primary-foreground-light")
                .map(String::as_str),
            Some("#ffffff")
        );
        assert_eq!(
            ok_40
                .css_vars
                .get("--omi-surface-light")
                .map(String::as_str),
            Some("#f7f7f7")
        );
        assert_eq!(ok_40.text_contrast, 16.84);
        assert_eq!(ok_40.surface_text_contrast, 15.72);
        assert_eq!(ok_40.accent_contrast, 5.9);

        assert!(
            derive_and_validate_color_scheme(&ColorSchemeInput {
                name: "   ".into(),
                background: "#ffffff".into(),
                text: "#1e1d1b".into(),
                accent: "#0a6c90".into(),
            })
            .is_err()
        );
        assert!(
            derive_and_validate_color_scheme(&ColorSchemeInput {
                name: "a".repeat(41),
                background: "#ffffff".into(),
                text: "#1e1d1b".into(),
                accent: "#0a6c90".into(),
            })
            .is_err()
        );

        // Dark scheme with bright accent selects dark accent foreground `#111111`
        let dark = derive_and_validate_color_scheme(&ColorSchemeInput {
            name: "Midnight".into(),
            background: "#111111".into(),
            text: "#f5f5f5".into(),
            accent: "#f5d030".into(),
        })
        .expect("dark scheme");
        assert!(dark.is_dark);
        assert_eq!(
            dark.css_vars
                .get("--omi-primary-foreground-dark")
                .map(String::as_str),
            Some("#111111")
        );

        // Text passes bg (>=4.5) but fails surface (<4.5)
        let surface_fail = derive_and_validate_color_scheme(&ColorSchemeInput {
            name: "EdgeSurface".into(),
            background: "#ffffff".into(),
            text: "#757575".into(),
            accent: "#0a6c90".into(),
        });
        assert!(
            surface_fail
                .expect_err("surface contrast too low")
                .contains("text/surface")
        );

        // Accent fails 3.0:1 while text passes
        let accent_fail = derive_and_validate_color_scheme(&ColorSchemeInput {
            name: "LowAccent".into(),
            background: "#ffffff".into(),
            text: "#111111".into(),
            accent: "#cccccc".into(),
        });
        assert!(
            accent_fail
                .expect_err("accent contrast too low")
                .contains("accent/background")
        );
    }
}
