use omi_core::security_kit::{
    b64url_decode, b64url_encode, generate_recovery_codes, generate_totp_secret_base32,
    hmac_sha256_hex, normalize_p256_public_key_sec1, totp_otpauth_uri, verify_totp_code,
    verify_webauthn_es256_assertion,
};
use omi_drivers::http::SafeHttpClient;
use sha2::{Digest as _, Sha256};

use crate::common::*;
use crate::token::TokenService;

const COOLING_OFF_DAYS: i64 = 7;
const MAX_COPY_TEMPLATES: usize = 10;
const MAX_USER_WEBHOOKS: i64 = 10;

pub_dto! {
    pub struct TotpSetupResponse { pub secret: String, pub otpauth_uri: String }
    pub struct TotpStatusResponse { pub enabled: bool, pub recovery_codes_remaining: i64, pub verified_at: Option<Ts> }
    pub struct PasskeyItem { pub id: String, pub credential_id: String, pub name: String, pub transports: Vec<String>, pub last_used_at: Option<Ts>, pub created_at: Ts }
    pub struct PasskeyChallenge { pub challenge_id: String, pub challenge: String, pub rp_id: String, pub rp_name: String, pub timeout_ms: u32 }
    pub struct LoginLogItem { pub id: String, pub ip: Option<String>, pub user_agent: String, pub method: String, pub succeeded: bool, pub created_at: Ts }
    pub struct DeletionStatusResponse { pub pending: bool, pub reason: String, pub requested_at: Option<Ts>, pub execute_after: Option<Ts> }
    #[derive(Default)] #[serde(default)]
    pub struct CopyTemplate {
        pub id: String,
        pub name: String,
        #[serde(alias = "pattern")]
        pub template: String,
    }
    #[derive(Default)] #[serde(default)]
    pub struct UserPreferencesDTO {
        pub default_storage_id: Option<String>,
        pub default_album_id: Option<String>,
        pub default_visibility: String,
        pub duplicate_strategy: String,
        pub auto_copy_format: String,
        pub auto_ai_on_upload: bool,
        pub copy_templates: Vec<CopyTemplate>,
        pub notification_channels: Value,
    }
    pub struct UserWebhookDTO {
        pub id: String, pub name: String, pub url: String, pub events: Vec<String>,
        pub is_enabled: bool, pub created_at: Ts, pub updated_at: Ts,
        #[serde(default, skip_serializing_if = "String::is_empty")] pub secret: String,
    }
    pub struct WebhookDeliveryDTO {
        pub id: String, pub webhook_id: String, pub event: String, pub payload: Value,
        pub response_status: Option<i32>, pub response_body: String, pub duration_ms: i32,
        pub succeeded: bool, pub created_at: Ts,
    }
    pub struct ClientConfigExportResponse {
        pub client: String, pub filename: String, pub content_type: String,
        pub content: String, pub token_id: String, pub token_name: String,
    }
}

priv_struct! {
    #[derive(Clone)] struct StoredChallenge { user_id: Option<String>, challenge_b64: String, rp_id: String }
    #[derive(Clone)]
    pub struct AccountSecurityService {
        pool: PgPool,
        cipher: Option<Cipher>,
        tokens: Arc<TokenService>,
        site_url: String,
        challenges: Cache<String, StoredChallenge>,
    }
}
impl_opaque_debug!(AccountSecurityService, site_url);

fn rp_id_from_site_url(site_url: &str) -> String {
    url::Url::parse(site_url)
        .ok()
        .and_then(|u| u.host_str().map(str::to_string))
        .unwrap_or_else(|| "localhost".into())
}

fn require_cipher(c: &Option<Cipher>) -> Res<&Cipher> {
    c.as_ref()
        .ok_or_else(|| AppError::internal("CIPHER_UNAVAILABLE", "encryption key is not configured"))
}

impl AccountSecurityService {
    pub fn new(
        pool: PgPool,
        cipher: Option<Cipher>,
        tokens: Arc<TokenService>,
        site_url: impl Into<String>,
    ) -> Self {
        Self {
            pool,
            cipher,
            tokens,
            site_url: trim_url(site_url),
            challenges: ttl_cache(4096, 300),
        }
    }

    // ---- TOTP + Recovery Codes ----

    pub async fn totp_status(&self, uid_s: &str) -> Res<TotpStatusResponse> {
        let uid = req_u(uid_s, "user_id")?;
        let row = sql!(
            opt self.pool,
            "SELECT enabled, verified_at, (SELECT COUNT(*) FROM user_recovery_codes WHERE user_id = $1 AND used_at IS NULL) FROM user_totp WHERE user_id = $1",
            uid
        )?;
        Ok(match row {
            Some(r) => TotpStatusResponse {
                enabled: r.get(0),
                verified_at: r.get(1),
                recovery_codes_remaining: r.get(2),
            },
            None => TotpStatusResponse {
                enabled: false,
                recovery_codes_remaining: 0,
                verified_at: None,
            },
        })
    }

    pub async fn start_totp(
        &self,
        uid_s: &str,
        account: &str,
        issuer: &str,
    ) -> Res<TotpSetupResponse> {
        let uid = req_u(uid_s, "user_id")?;
        let cipher = require_cipher(&self.cipher)?;
        let secret = generate_totp_secret_base32().map_err(verr)?;
        let enc = cipher
            .encrypt(secret.as_bytes())
            .map_err(ierr("TOTP_ENCRYPT_FAILED"))?;
        let affected = sql!(
            exec self.pool,
            "INSERT INTO user_totp (user_id, secret_encrypted, enabled, verified_at) VALUES ($1, $2, false, NULL) ON CONFLICT (user_id) DO UPDATE SET secret_encrypted = EXCLUDED.secret_encrypted, enabled = false, verified_at = NULL WHERE user_totp.enabled = false",
            uid,
            enc
        )?;
        ensure!(
            affected > 0,
            AppError::conflict(
                "TOTP_ALREADY_ENABLED",
                "two-factor authentication is already enabled; disable it first"
            )
        );
        Ok(TotpSetupResponse {
            otpauth_uri: totp_otpauth_uri(issuer, account, &secret),
            secret,
        })
    }

    pub async fn verify_and_enable_totp(&self, uid_s: &str, code: &str) -> Res<Vec<String>> {
        let uid = req_u(uid_s, "user_id")?;
        let cipher = require_cipher(&self.cipher)?;
        let enc: Vec<u8> = sql!(
            req_val self.pool,
            || AppError::not_found("TOTP_NOT_INITIALIZED", "TOTP setup has not been started"),
            "SELECT secret_encrypted FROM user_totp WHERE user_id = $1",
            uid
        )?;
        let secret_bytes = cipher.decrypt(&enc).map_err(ierr("TOTP_DECRYPT_FAILED"))?;
        let secret = String::from_utf8(secret_bytes).map_err(ierr("TOTP_DECODE_FAILED"))?;
        ensure!(
            verify_totp_code(&secret, code, Utc::now().timestamp()),
            AppError::unprocessable("INVALID_TOTP_CODE", "invalid verification code")
        );
        let pairs = generate_recovery_codes(10).map_err(ierr("RECOVERY_GEN_FAILED"))?;
        let hashes: Vec<String> = pairs.iter().map(|(_, h)| h.clone()).collect();
        let plains: Vec<String> = pairs.into_iter().map(|(p, _)| p).collect();
        try_tx!(self.pool, |tx| {
            sql!(
                exec tx,
                "UPDATE user_totp SET enabled = true, verified_at = now() WHERE user_id = $1",
                uid
            )?;
            sql!(
                exec tx,
                "DELETE FROM user_recovery_codes WHERE user_id = $1",
                uid
            )?;
            sql!(
                exec tx,
                "INSERT INTO user_recovery_codes (user_id, code_hash) SELECT $1, x FROM unnest($2::text[]) AS x",
                uid,
                hashes
            )?;
            Ok(())
        })?;
        Ok(plains)
    }

    pub async fn disable_totp(&self, uid_s: &str, code: &str) -> Res {
        let ok = self.verify_totp_or_recovery(uid_s, code).await?;
        ensure!(
            ok,
            AppError::unprocessable("INVALID_TOTP_CODE", "invalid TOTP or recovery code")
        );
        let uid = req_u(uid_s, "user_id")?;
        try_tx!(self.pool, |tx| {
            sql!(exec tx, "DELETE FROM user_totp WHERE user_id = $1", uid)?;
            sql!(exec tx, "DELETE FROM user_recovery_codes WHERE user_id = $1", uid)?;
            Ok(())
        })
    }

    pub async fn verify_totp_or_recovery(&self, uid_s: &str, code: &str) -> Res<bool> {
        let uid = req_u(uid_s, "user_id")?;
        let Some(row) = sql!(
            opt self.pool,
            "SELECT secret_encrypted, enabled FROM user_totp WHERE user_id = $1",
            uid
        )?
        else {
            return Ok(true); // TOTP not enrolled
        };
        let (enc, enabled): (Vec<u8>, bool) = (row.get(0), row.get(1));
        if !enabled {
            return Ok(true);
        }
        let cipher = require_cipher(&self.cipher)?;
        let secret = String::from_utf8(cipher.decrypt(&enc).map_err(ierr("TOTP_DECRYPT_FAILED"))?)
            .map_err(ierr("TOTP_DECODE_FAILED"))?;
        if verify_totp_code(&secret, code, Utc::now().timestamp()) {
            return Ok(true);
        }
        // Fallback: single-use recovery code
        let norm = code.trim().to_ascii_uppercase();
        let hash = crypto::sha256_hex(norm.as_bytes());
        let consumed = sql!(
            exec self.pool,
            "UPDATE user_recovery_codes SET used_at = now() WHERE user_id = $1 AND code_hash = $2 AND used_at IS NULL",
            uid,
            hash
        )?;
        Ok(consumed > 0)
    }

    // ---- Passkeys (WebAuthn) ----

    pub fn begin_passkey_challenge(
        &self,
        uid_opt: Option<&str>,
        rp_name: &str,
    ) -> Res<PasskeyChallenge> {
        self.begin_passkey_challenge_for_origin(uid_opt, rp_name, &self.site_url)
    }

    pub fn begin_passkey_challenge_for_origin(
        &self,
        uid_opt: Option<&str>,
        rp_name: &str,
        origin_url: &str,
    ) -> Res<PasskeyChallenge> {
        let raw = hex::decode(crypto::random_hex(32)?).map_err(ierr("HEX_ERR"))?;
        let challenge = b64url_encode(&raw);
        let challenge_id = crypto::random_hex(16)?;
        let eff_origin = if origin_url.trim().is_empty() {
            self.site_url.as_str()
        } else {
            origin_url.trim()
        };
        let rp_id = rp_id_from_site_url(eff_origin);
        self.challenges.insert(
            challenge_id.clone(),
            StoredChallenge {
                user_id: uid_opt.map(str::to_string),
                challenge_b64: challenge.clone(),
                rp_id: rp_id.clone(),
            },
        );
        Ok(PasskeyChallenge {
            challenge_id,
            challenge,
            rp_id,
            rp_name: str_or(rp_name, "Oh-My-Images").into(),
            timeout_ms: 60_000,
        })
    }

    pub async fn finish_passkey_register(
        &self,
        uid_s: &str,
        challenge_id: &str,
        name: &str,
        credential_id: &str,
        public_key_b64url: &str,
        transports: &[String],
    ) -> Res<PasskeyItem> {
        let uid = req_u(uid_s, "user_id")?;
        let stored = self.challenges.remove(challenge_id.trim()).ok_or_else(|| {
            AppError::bad_request("INVALID_CHALLENGE", "expired or unknown WebAuthn challenge")
        })?;
        ensure!(
            stored.user_id.as_deref() == Some(uid_s),
            AppError::forbidden("FORBIDDEN", "challenge belongs to another user")
        );
        let cid = credential_id.trim();
        chk(!cid.is_empty() && cid.len() <= 512, "invalid credential_id")?;
        let pk_bytes = b64url_decode(public_key_b64url).map_err(verr)?;
        chk(
            normalize_p256_public_key_sec1(&pk_bytes).is_some(),
            "public_key must be a valid ES256 P-256 SPKI or uncompressed SEC1 key",
        )?;
        let clean_name = truncate_utf8(str_or(name, "Passkey"), 100).to_string();
        let tr_json = serde_json::to_value(dedup_clean_ids(transports)).map_err(json_err)?;
        let row = map_uniq(
            self.pool
                .get()
                .await?
                .query_one_raw(
                    "INSERT INTO user_passkeys (user_id, credential_id, name, public_key_cose, transports) VALUES ($1, $2, $3, $4, $5) RETURNING id::text, credential_id, name, transports, last_used_at, created_at",
                    &[&uid, &cid, &clean_name, &pk_bytes, &tr_json],
                )
                .await,
            |_| AppError::conflict("PASSKEY_EXISTS", "this passkey credential is already registered"),
        )?;
        Ok(PasskeyItem {
            id: row.get(0),
            credential_id: row.get(1),
            name: row.get(2),
            transports: decode_string_slice_value(&row.get::<_, Value>(3)),
            last_used_at: row.get(4),
            created_at: row.get(5),
        })
    }

    pub async fn verify_passkey_assertion(
        &self,
        challenge_id: &str,
        credential_id: &str,
        authenticator_data_b64: &str,
        client_data_b64: &str,
        signature_b64: &str,
    ) -> Res<String> {
        let stored = self.challenges.remove(challenge_id.trim()).ok_or_else(|| {
            AppError::unauthorized("INVALID_CHALLENGE", "expired WebAuthn challenge")
        })?;
        let auth_data = b64url_decode(authenticator_data_b64).map_err(verr)?;
        let client_data = b64url_decode(client_data_b64).map_err(verr)?;
        let sig = b64url_decode(signature_b64).map_err(verr)?;
        let cd_json: Value = serde_json::from_slice(&client_data).map_err(|_| {
            AppError::bad_request("INVALID_CLIENT_DATA", "malformed clientDataJSON")
        })?;
        ensure!(
            cd_json.get("type").and_then(Value::as_str) == Some("webauthn.get"),
            AppError::unauthorized(
                "INVALID_CLIENT_DATA_TYPE",
                "WebAuthn type must be webauthn.get"
            )
        );
        let origin_ok = cd_json
            .get("origin")
            .and_then(Value::as_str)
            .and_then(|o| url::Url::parse(o).ok())
            .filter(|u| matches!(u.scheme(), "https" | "http"))
            .and_then(|u| u.host_str().map(str::to_string))
            .is_some_and(|h| {
                let hl = h.to_ascii_lowercase();
                let rp = stored.rp_id.to_ascii_lowercase();
                hl == rp || hl.strip_suffix(&rp).is_some_and(|p| p.ends_with('.'))
            });
        ensure!(
            origin_ok,
            AppError::unauthorized(
                "ORIGIN_MISMATCH",
                "WebAuthn origin does not match relying party"
            )
        );
        let got_chal = cd_json
            .get("challenge")
            .and_then(Value::as_str)
            .unwrap_or("");
        ensure!(
            crypto::constant_time_eq(got_chal.as_bytes(), stored.challenge_b64.as_bytes()),
            AppError::unauthorized("CHALLENGE_MISMATCH", "WebAuthn challenge mismatch")
        );
        ensure!(
            auth_data.len() >= 37,
            AppError::bad_request("INVALID_AUTH_DATA", "authenticatorData too short")
        );
        ensure!(
            (auth_data[32] & 0x01) != 0,
            AppError::unauthorized("USER_NOT_PRESENT", "WebAuthn user presence flag not set")
        );
        let rp_hash = Sha256::digest(stored.rp_id.as_bytes());
        ensure!(
            crypto::constant_time_eq(&auth_data[..32], rp_hash.as_slice()),
            AppError::unauthorized("RP_ID_MISMATCH", "WebAuthn rpIdHash mismatch")
        );
        let row = sql!(
            req self.pool,
            || AppError::unauthorized("PASSKEY_NOT_FOUND", "unknown passkey credential"),
            "SELECT id, user_id::text, public_key_cose, sign_count FROM user_passkeys WHERE credential_id = $1",
            credential_id.trim()
        )?;
        let (pk_id, uid_s, pk_bytes, old_cnt): (Uuid, String, Vec<u8>, i64) =
            (row.get(0), row.get(1), row.get(2), row.get(3));
        let new_cnt = i64::from(u32::from_be_bytes([
            auth_data[33],
            auth_data[34],
            auth_data[35],
            auth_data[36],
        ]));
        ensure!(
            old_cnt == 0 || new_cnt == 0 || new_cnt > old_cnt,
            AppError::unauthorized("PASSKEY_CLONED", "passkey sign counter regression detected")
        );
        ensure!(
            verify_webauthn_es256_assertion(&pk_bytes, &auth_data, &client_data, &sig),
            AppError::unauthorized(
                "INVALID_PASSKEY_SIGNATURE",
                "passkey signature verification failed"
            )
        );
        sql!(
            exec self.pool,
            "UPDATE user_passkeys SET sign_count = GREATEST(sign_count, $2), last_used_at = now() WHERE id = $1",
            pk_id,
            new_cnt
        )?;
        Ok(uid_s)
    }

    pub async fn list_passkeys(&self, uid_s: &str) -> Res<Vec<PasskeyItem>> {
        let uid = req_u(uid_s, "user_id")?;
        sql!(
            map self.pool,
            |r| PasskeyItem {
                id: r.get(0),
                credential_id: r.get(1),
                name: r.get(2),
                transports: decode_string_slice_value(&r.get::<_, Value>(3)),
                last_used_at: r.get(4),
                created_at: r.get(5),
            },
            "SELECT id::text, credential_id, name, transports, last_used_at, created_at FROM user_passkeys WHERE user_id = $1 ORDER BY created_at DESC",
            uid
        )
    }

    pub async fn delete_passkey(&self, uid_s: &str, pid_s: &str) -> Res {
        sql!(
            exec_req self.pool,
            || AppError::not_found("PASSKEY_NOT_FOUND", "passkey not found"),
            "DELETE FROM user_passkeys WHERE id = $1 AND user_id = $2",
            req_u(pid_s, "passkey_id")?,
            req_u(uid_s, "user_id")?
        )
    }

    // ---- Personal Login Logs ----

    pub async fn record_login(
        &self,
        uid_s: &str,
        ip: Option<std::net::IpAddr>,
        ua: &str,
        method: &str,
        succeeded: bool,
    ) {
        let Ok(uid) = Uuid::parse_str(uid_s.trim()) else {
            return;
        };
        if let Err(e) = sql!(
            exec self.pool,
            "INSERT INTO user_login_logs (user_id, ip, user_agent, method, succeeded) VALUES ($1, $2, $3, $4, $5)",
            uid,
            ip,
            truncate_utf8(ua, 512),
            truncate_utf8(method, 32),
            succeeded
        ) {
            tracing::warn!(user_id = %uid, method, err = %e, "record login log failed");
        }
    }

    pub async fn list_login_logs(&self, uid_s: &str, limit: i64) -> Res<Vec<LoginLogItem>> {
        let uid = req_u(uid_s, "user_id")?;
        let lim = clamp_lim(limit, 30, 100);
        sql!(
            map self.pool,
            |r| LoginLogItem {
                id: r.get(0),
                ip: r.get(1),
                user_agent: r.get(2),
                method: r.get(3),
                succeeded: r.get(4),
                created_at: r.get(5),
            },
            "SELECT id::text, host(ip), user_agent, method, succeeded, created_at FROM user_login_logs WHERE user_id = $1 ORDER BY created_at DESC LIMIT $2",
            uid,
            lim
        )
    }

    // ---- 7-Day Cooling-Off Self-Deletion ----

    pub async fn get_deletion_status(&self, uid_s: &str) -> Res<DeletionStatusResponse> {
        let uid = req_u(uid_s, "user_id")?;
        let row = sql!(
            opt self.pool,
            "SELECT reason, requested_at, execute_after FROM account_deletion_requests WHERE user_id = $1 AND cancelled_at IS NULL",
            uid
        )?;
        Ok(match row {
            Some(r) => DeletionStatusResponse {
                pending: true,
                reason: r.get(0),
                requested_at: Some(r.get(1)),
                execute_after: Some(r.get(2)),
            },
            None => DeletionStatusResponse {
                pending: false,
                reason: String::new(),
                requested_at: None,
                execute_after: None,
            },
        })
    }

    pub async fn request_account_deletion(
        &self,
        uid_s: &str,
        reason: &str,
    ) -> Res<DeletionStatusResponse> {
        let uid = req_u(uid_s, "user_id")?;
        let exec_at = Utc::now() + Duration::days(COOLING_OFF_DAYS);
        let clean_reason = truncate_utf8(reason.trim(), 500).to_string();
        let row = sql!(
            one self.pool,
            "INSERT INTO account_deletion_requests (user_id, reason, requested_at, execute_after, cancelled_at) VALUES ($1, $2, now(), $3, NULL) ON CONFLICT (user_id) DO UPDATE SET reason = EXCLUDED.reason, requested_at = now(), execute_after = EXCLUDED.execute_after, cancelled_at = NULL RETURNING requested_at, execute_after",
            uid,
            clean_reason,
            exec_at
        )?;
        Ok(DeletionStatusResponse {
            pending: true,
            reason: clean_reason,
            requested_at: Some(row.get(0)),
            execute_after: Some(row.get(1)),
        })
    }

    pub async fn cancel_account_deletion(&self, uid_s: &str) -> Res {
        let uid = req_u(uid_s, "user_id")?;
        sql!(
            exec self.pool,
            "UPDATE account_deletion_requests SET cancelled_at = now() WHERE user_id = $1 AND cancelled_at IS NULL",
            uid
        )?;
        Ok(())
    }

    pub async fn list_due_deletion_user_ids(&self, limit: i64) -> Res<Vec<String>> {
        sql!(
            col self.pool,
            "SELECT user_id::text FROM account_deletion_requests WHERE cancelled_at IS NULL AND execute_after <= now() ORDER BY execute_after ASC LIMIT $1",
            clamp_lim(limit, 50, 200)
        )
    }

    // ---- Server-Persisted User Preferences & Custom Copy Templates (max 10) ----

    pub async fn get_preferences(&self, uid_s: &str) -> Res<UserPreferencesDTO> {
        let uid = req_u(uid_s, "user_id")?;
        let row = sql!(
            opt self.pool,
            "SELECT default_storage_id::text, default_album_id::text, default_visibility, duplicate_strategy, auto_copy_format, auto_ai_on_upload, copy_templates, notification_channels FROM user_preferences WHERE user_id = $1",
            uid
        )?;
        Ok(match row {
            Some(r) => UserPreferencesDTO {
                default_storage_id: r.get(0),
                default_album_id: r.get(1),
                default_visibility: r.get(2),
                duplicate_strategy: r.get(3),
                auto_copy_format: r.get(4),
                auto_ai_on_upload: r.get(5),
                copy_templates: serde_json::from_value(r.get::<_, Value>(6)).unwrap_or_default(),
                notification_channels: r.get(7),
            },
            None => UserPreferencesDTO {
                default_visibility: "public".into(),
                duplicate_strategy: "ask".into(),
                auto_copy_format: "url".into(),
                notification_channels: json!({ "in_app": true, "email": true }),
                ..Default::default()
            },
        })
    }

    pub async fn update_preferences(
        &self,
        uid_s: &str,
        mut inp: UserPreferencesDTO,
    ) -> Res<UserPreferencesDTO> {
        let uid = req_u(uid_s, "user_id")?;
        let sid = inp
            .default_storage_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| req_u(s, "default_storage_id"))
            .transpose()?;
        if let Some(s) = sid {
            let ok: bool = sql!(
                val bool;
                self.pool,
                "SELECT EXISTS(SELECT 1 FROM storages st WHERE st.id = $1 AND st.is_enabled = true AND (NOT EXISTS (SELECT 1 FROM user_groups ug JOIN group_storages gs ON gs.group_id = ug.group_id WHERE ug.user_id = $2 AND ug.started_at <= now() AND (ug.expired_at IS NULL OR ug.expired_at > now())) OR EXISTS (SELECT 1 FROM user_groups ug JOIN group_storages gs ON gs.group_id = ug.group_id WHERE ug.user_id = $2 AND ug.started_at <= now() AND (ug.expired_at IS NULL OR ug.expired_at > now()) AND gs.storage_id = $1)))",
                s,
                uid
            )?;
            chk(
                ok,
                "default_storage_id is missing or not accessible to your account",
            )?;
        }
        let aid = inp
            .default_album_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| req_u(s, "default_album_id"))
            .transpose()?;
        if let Some(a) = aid {
            let ok: bool = sql!(
                val bool;
                self.pool,
                "SELECT EXISTS(SELECT 1 FROM albums WHERE id = $1 AND user_id = $2)",
                a,
                uid
            )?;
            chk(
                ok,
                "default_album_id does not exist or does not belong to you",
            )?;
        }
        chk(
            inp.copy_templates.len() <= MAX_COPY_TEMPLATES,
            "at most 10 custom copy templates are allowed",
        )?;
        for t in &mut inp.copy_templates {
            t.name = truncate_utf8(t.name.trim(), 60).to_string();
            t.template = truncate_utf8(t.template.trim(), 512).to_string();
            if t.id.trim().is_empty() {
                t.id = crypto::random_hex(6)?;
            }
            chk(
                !t.name.is_empty() && !t.template.is_empty(),
                "template name and body are required",
            )?;
        }
        let vis = match inp.default_visibility.trim().to_ascii_lowercase().as_str() {
            "private" => "private",
            _ => "public",
        };
        let dup = match inp.duplicate_strategy.trim().to_ascii_lowercase().as_str() {
            "reuse" => "reuse",
            "allow" => "allow",
            _ => "ask",
        };
        let fmt = truncate_utf8(str_or(&inp.auto_copy_format, "url"), 32).to_string();
        let tpl_val = serde_json::to_value(&inp.copy_templates).map_err(json_err)?;
        let ch_val = if inp.notification_channels.is_object() {
            inp.notification_channels.clone()
        } else {
            json!({ "in_app": true, "email": true })
        };
        sql!(
            exec self.pool,
            "INSERT INTO user_preferences (user_id, default_storage_id, default_album_id, default_visibility, duplicate_strategy, auto_copy_format, auto_ai_on_upload, copy_templates, notification_channels, updated_at) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,now()) ON CONFLICT (user_id) DO UPDATE SET default_storage_id=EXCLUDED.default_storage_id, default_album_id=EXCLUDED.default_album_id, default_visibility=EXCLUDED.default_visibility, duplicate_strategy=EXCLUDED.duplicate_strategy, auto_copy_format=EXCLUDED.auto_copy_format, auto_ai_on_upload=EXCLUDED.auto_ai_on_upload, copy_templates=EXCLUDED.copy_templates, notification_channels=EXCLUDED.notification_channels, updated_at=now()",
            uid,
            sid,
            aid,
            vis,
            dup,
            fmt,
            inp.auto_ai_on_upload,
            tpl_val,
            ch_val
        )?;
        self.get_preferences(uid_s).await
    }

    // ---- User Webhooks (HMAC-SHA256 Signing, Rotate, Test, Delivery History) ----

    pub async fn list_webhooks(&self, uid_s: &str) -> Res<Vec<UserWebhookDTO>> {
        let uid = req_u(uid_s, "user_id")?;
        sql!(
            map self.pool,
            |r| UserWebhookDTO {
                id: r.get(0),
                name: r.get(1),
                url: r.get(2),
                events: decode_string_slice_value(&r.get::<_, Value>(3)),
                is_enabled: r.get(4),
                created_at: r.get(5),
                updated_at: r.get(6),
                secret: String::new(),
            },
            "SELECT id::text, name, url, events, is_enabled, created_at, updated_at FROM user_webhooks WHERE user_id = $1 ORDER BY created_at DESC",
            uid
        )
    }

    pub async fn create_webhook(
        &self,
        uid_s: &str,
        name: &str,
        url_s: &str,
        events: &[String],
    ) -> Res<UserWebhookDTO> {
        let uid = req_u(uid_s, "user_id")?;
        let cipher = require_cipher(&self.cipher)?;
        let cnt: i64 =
            sql!(val self.pool, "SELECT COUNT(*) FROM user_webhooks WHERE user_id = $1", uid)?;
        chk(cnt < MAX_USER_WEBHOOKS, "maximum 10 webhooks per user")?;
        let clean_url = validate_webhook_url(url_s)?;
        let clean_name = truncate_utf8(str_or(name, "Webhook"), 100).to_string();
        let clean_events = dedup_clean_ids(events);
        chk(
            !clean_events.is_empty(),
            "at least one webhook event is required",
        )?;
        let secret = format!("whsec_{}", crypto::random_hex(24)?);
        let enc = cipher
            .encrypt(secret.as_bytes())
            .map_err(ierr("WEBHOOK_ENC"))?;
        let ev_val = serde_json::to_value(&clean_events).map_err(json_err)?;
        let r = sql!(
            one self.pool,
            "INSERT INTO user_webhooks (user_id, name, url, secret_encrypted, events, is_enabled) VALUES ($1,$2,$3,$4,$5,true) RETURNING id::text, name, url, events, is_enabled, created_at, updated_at",
            uid,
            clean_name,
            clean_url,
            enc,
            ev_val
        )?;
        Ok(UserWebhookDTO {
            id: r.get(0),
            name: r.get(1),
            url: r.get(2),
            events: decode_string_slice_value(&r.get::<_, Value>(3)),
            is_enabled: r.get(4),
            created_at: r.get(5),
            updated_at: r.get(6),
            secret,
        })
    }

    pub async fn update_webhook(
        &self,
        uid_s: &str,
        wid_s: &str,
        name: OptS<'_>,
        url_s: OptS<'_>,
        events: Option<&[String]>,
        enabled: Option<bool>,
    ) -> Res<UserWebhookDTO> {
        let (uid, wid) = (req_u(uid_s, "user_id")?, req_u(wid_s, "webhook_id")?);
        let clean_url = url_s.map(validate_webhook_url).transpose()?;
        let ev_val = match events {
            Some(e) => {
                let clean = dedup_clean_ids(e);
                chk(!clean.is_empty(), "at least one webhook event is required")?;
                Some(serde_json::to_value(clean).map_err(json_err)?)
            }
            None => None,
        };
        let clean_name = match name {
            Some(n) => {
                let t = truncate_utf8(n.trim(), 100).to_string();
                chk(!t.is_empty(), "webhook name cannot be empty")?;
                Some(t)
            }
            None => None,
        };
        let r = sql!(
            req self.pool,
            || AppError::not_found("WEBHOOK_NOT_FOUND", "webhook not found"),
            "UPDATE user_webhooks SET name = COALESCE($3, name), url = COALESCE($4, url), events = COALESCE($5, events), is_enabled = COALESCE($6, is_enabled), updated_at = now() WHERE id = $1 AND user_id = $2 RETURNING id::text, name, url, events, is_enabled, created_at, updated_at",
            wid,
            uid,
            clean_name,
            clean_url,
            ev_val,
            enabled
        )?;
        Ok(UserWebhookDTO {
            id: r.get(0),
            name: r.get(1),
            url: r.get(2),
            events: decode_string_slice_value(&r.get::<_, Value>(3)),
            is_enabled: r.get(4),
            created_at: r.get(5),
            updated_at: r.get(6),
            secret: String::new(),
        })
    }

    pub async fn rotate_webhook_secret(&self, uid_s: &str, wid_s: &str) -> Res<String> {
        let (uid, wid) = (req_u(uid_s, "user_id")?, req_u(wid_s, "webhook_id")?);
        let cipher = require_cipher(&self.cipher)?;
        let secret = format!("whsec_{}", crypto::random_hex(24)?);
        let enc = cipher
            .encrypt(secret.as_bytes())
            .map_err(ierr("WEBHOOK_ENC"))?;
        sql!(
            exec_req self.pool,
            || AppError::not_found("WEBHOOK_NOT_FOUND", "webhook not found"),
            "UPDATE user_webhooks SET secret_encrypted = $3, updated_at = now() WHERE id = $1 AND user_id = $2",
            wid,
            uid,
            enc
        )?;
        Ok(secret)
    }

    pub async fn delete_webhook(&self, uid_s: &str, wid_s: &str) -> Res {
        sql!(
            exec_req self.pool,
            || AppError::not_found("WEBHOOK_NOT_FOUND", "webhook not found"),
            "DELETE FROM user_webhooks WHERE id = $1 AND user_id = $2",
            req_u(wid_s, "webhook_id")?,
            req_u(uid_s, "user_id")?
        )
    }

    pub async fn test_webhook(&self, uid_s: &str, wid_s: &str) -> Res<WebhookDeliveryDTO> {
        let (uid, wid) = (req_u(uid_s, "user_id")?, req_u(wid_s, "webhook_id")?);
        let r = sql!(
            req self.pool,
            || AppError::not_found("WEBHOOK_NOT_FOUND", "webhook not found"),
            "SELECT url, secret_encrypted FROM user_webhooks WHERE id = $1 AND user_id = $2",
            wid,
            uid
        )?;
        let (url, enc): (String, Vec<u8>) = (r.get(0), r.get(1));
        let payload = json!({
            "event": "webhook.test",
            "timestamp": Utc::now().to_rfc3339(),
            "message": "Oh-My-Images webhook verification ping",
        });
        self.deliver_once(wid, &url, &enc, "webhook.test", payload)
            .await
    }

    pub async fn dispatch_event(&self, uid_s: &str, event: &str, payload: Value) {
        let Ok(uid) = Uuid::parse_str(uid_s.trim()) else {
            return;
        };
        let Ok(rows) = sql!(
            all self.pool,
            "SELECT id, url, secret_encrypted, events FROM user_webhooks WHERE user_id = $1 AND is_enabled = true",
            uid
        ) else {
            return;
        };
        for r in rows {
            let (wid, url, enc, ev_val): (Uuid, String, Vec<u8>, Value) =
                (r.get(0), r.get(1), r.get(2), r.get(3));
            let evs = decode_string_slice_value(&ev_val);
            if evs.iter().any(|e| e == "*" || e == event)
                && let Err(e) = self
                    .deliver_once(wid, &url, &enc, event, payload.clone())
                    .await
            {
                tracing::warn!(webhook_id = %wid, event, err = %e, "webhook delivery failed");
            }
        }
    }

    async fn deliver_once(
        &self,
        wid: Uuid,
        url: &str,
        enc_secret: &[u8],
        event: &str,
        payload: Value,
    ) -> Res<WebhookDeliveryDTO> {
        let cipher = require_cipher(&self.cipher)?;
        let secret = cipher.decrypt(enc_secret).unwrap_or_default();
        let body = serde_json::to_vec(&payload).map_err(json_err)?;
        let ts = Utc::now().timestamp().to_string();
        let mut msg = Vec::with_capacity(ts.len() + 1 + body.len());
        msg.extend_from_slice(ts.as_bytes());
        msg.push(b'.');
        msg.extend_from_slice(&body);
        let mac_hex = hmac_sha256_hex(&secret, &msg)
            .map_err(|_| AppError::internal("HMAC_ERR", "invalid webhook secret"))?;
        let sig = format!("t={ts},v1={mac_hex}");

        let t0 = std::time::Instant::now();
        let client = SafeHttpClient::strict(StdDuration::from_secs(10))
            .map_err(|e| AppError::bad_gateway("WEBHOOK_HTTP", e.to_string()))?;
        let mut hdrs = BTreeMap::new();
        hdrs.insert("Content-Type".into(), "application/json".into());
        hdrs.insert("X-OMI-Event".into(), event.into());
        hdrs.insert("X-OMI-Signature".into(), sig);
        let (status, resp_body, ok) = match client
            .post_raw(url, body, &hdrs, 64 * 1024, "user webhook")
            .await
        {
            Ok((st, bytes)) => (
                Some(i32::from(st)),
                truncate_utf8(&String::from_utf8_lossy(&bytes), 1024).to_string(),
                (200..300).contains(&st),
            ),
            Err(err) => (
                None,
                truncate_utf8(&err.to_string(), 1024).to_string(),
                false,
            ),
        };
        let dur_ms = t0.elapsed().as_millis().min(i32::MAX as u128) as i32;
        let row = sql!(
            one self.pool,
            "INSERT INTO user_webhook_deliveries (webhook_id, event, payload, response_status, response_body, duration_ms, succeeded) VALUES ($1,$2,$3,$4,$5,$6,$7) RETURNING id::text, webhook_id::text, event, payload, response_status, response_body, duration_ms, succeeded, created_at",
            wid,
            event,
            payload,
            status,
            resp_body,
            dur_ms,
            ok
        )?;
        Ok(WebhookDeliveryDTO {
            id: row.get(0),
            webhook_id: row.get(1),
            event: row.get(2),
            payload: row.get(3),
            response_status: row.get(4),
            response_body: row.get(5),
            duration_ms: row.get(6),
            succeeded: row.get(7),
            created_at: row.get(8),
        })
    }

    pub async fn list_webhook_deliveries(
        &self,
        uid_s: &str,
        wid_s: &str,
        limit: i64,
    ) -> Res<Vec<WebhookDeliveryDTO>> {
        let (uid, wid) = (req_u(uid_s, "user_id")?, req_u(wid_s, "webhook_id")?);
        let lim = clamp_lim(limit, 30, 100);
        sql!(
            map self.pool,
            |r| WebhookDeliveryDTO {
                id: r.get(0),
                webhook_id: r.get(1),
                event: r.get(2),
                payload: r.get(3),
                response_status: r.get(4),
                response_body: r.get(5),
                duration_ms: r.get(6),
                succeeded: r.get(7),
                created_at: r.get(8),
            },
            "SELECT d.id::text, d.webhook_id::text, d.event, d.payload, d.response_status, d.response_body, d.duration_ms, d.succeeded, d.created_at FROM user_webhook_deliveries d JOIN user_webhooks w ON w.id = d.webhook_id WHERE d.webhook_id = $1 AND w.user_id = $2 ORDER BY d.created_at DESC LIMIT $3",
            wid,
            uid,
            lim
        )
    }

    // ---- One-Click Upload Client Config Export (ShareX / PicGo / uPic / Flameshot) ----

    pub async fn generate_client_config(
        &self,
        uid_s: &str,
        client: &str,
        site_base: &str,
        storage_id: OptS<'_>,
    ) -> Res<ClientConfigExportResponse> {
        let cli = client.trim().to_ascii_lowercase();
        let base = trim_url(if site_base.trim().is_empty() {
            &self.site_url
        } else {
            site_base
        });
        let base = if base.is_empty() {
            "http://127.0.0.1:8080".to_string()
        } else {
            omi_core::config::validate_http_url_str(&base).map_err(verr)?;
            chk(
                !base
                    .bytes()
                    .any(|b| b <= 0x20 || matches!(b, b'"' | b'\'' | b'$' | b'`' | b'\\' | b';')),
                "site base URL contains unsafe characters",
            )?;
            base
        };
        let upload_url = format!("{base}/api/v1/upload");
        let ts_tag = Utc::now().format("%Y%m%d-%H%M");
        let token_name = match cli.as_str() {
            "sharex" => format!("ShareX ({ts_tag})"),
            "picgo" => format!("PicGo ({ts_tag})"),
            "upic" => format!("uPic ({ts_tag})"),
            "flameshot" => format!("Flameshot ({ts_tag})"),
            _ => {
                return Err(verr(
                    "unsupported client; expected sharex, picgo, upic, or flameshot",
                ));
            }
        };
        let sid_owned = storage_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| req_u(s, "storage_id").map(|u| u.to_string()))
            .transpose()?;
        let sid = sid_owned.as_deref();
        // Auto-issue a dedicated upload-only PAT so each exported client can be revoked independently.
        let (tok, plain) = self
            .tokens
            .create_scoped(uid_s, &token_name, &["photos:upload".into()], None)
            .await?;

        let (filename, content_type, content) = match cli.as_str() {
            "sharex" => {
                let mut args = json!({ "on_duplicate": "reuse" });
                if let Some(s) = sid {
                    args["storage_id"] = json!(s);
                }
                let doc = json!({
                    "Version": "16.1.0",
                    "Name": "Oh-My-Images",
                    "DestinationType": "ImageUploader",
                    "RequestMethod": "POST",
                    "RequestURL": upload_url,
                    "Headers": {
                        "Authorization": format!("Bearer {plain}"),
                        "Accept": "application/json"
                    },
                    "Body": "MultipartFormData",
                    "Arguments": args,
                    "FileFormName": "file",
                    "URL": "{json:data.url}",
                    "ThumbnailURL": "{json:data.thumbnail_url}",
                    "ErrorMessage": "{json:message}"
                });
                (
                    "oh-my-images.sxcu".into(),
                    "application/json".into(),
                    serde_json::to_string_pretty(&doc).map_err(json_err)?,
                )
            }
            "picgo" => {
                let mut custom_body = json!({ "on_duplicate": "reuse" });
                if let Some(s) = sid {
                    custom_body["storage_id"] = json!(s);
                }
                let doc = json!({
                    "picBed": {
                        "uploader": "web-uploader",
                        "current": "web-uploader",
                        "web-uploader": {
                            "url": upload_url,
                            "paramName": "file",
                            "jsonPath": "data.url",
                            "customHeader": serde_json::to_string(&json!({
                                "Authorization": format!("Bearer {plain}"),
                                "Accept": "application/json"
                            })).unwrap_or_default(),
                            "customBody": serde_json::to_string(&custom_body).unwrap_or_default()
                        }
                    }
                });
                (
                    "oh-my-images-picgo.json".into(),
                    "application/json".into(),
                    serde_json::to_string_pretty(&doc).map_err(json_err)?,
                )
            }
            "upic" => {
                let mut other_fields = vec![json!({ "key": "on_duplicate", "value": "reuse" })];
                if let Some(s) = sid {
                    other_fields.push(json!({ "key": "storage_id", "value": s }));
                }
                let doc = json!({
                    "name": "Oh-My-Images",
                    "url": upload_url,
                    "method": "POST",
                    "field": "file",
                    "headers": [
                        { "key": "Authorization", "value": format!("Bearer {plain}") },
                        { "key": "Accept", "value": "application/json" }
                    ],
                    "otherFields": other_fields,
                    "resultPath": "data.url"
                });
                (
                    "oh-my-images-upic.json".into(),
                    "application/json".into(),
                    serde_json::to_string_pretty(&doc).map_err(json_err)?,
                )
            }
            _ => {
                let sid_flag = sid
                    .map(|s| format!(" \\\n  -F \"storage_id={s}\""))
                    .unwrap_or_default();
                let script = format!(
                    "#!/usr/bin/env bash\nset -euo pipefail\nTMP=$(mktemp /tmp/omi-shot-XXXXXX.png)\ntrap 'rm -f \"$TMP\"' EXIT\nflameshot gui --raw > \"$TMP\"\nRESP=$(curl -fsS -X POST \"{upload_url}\" \\\n  -H \"Authorization: Bearer {plain}\" \\\n  -H \"Accept: application/json\" \\\n  -F \"file=@$TMP\" \\\n  -F \"on_duplicate=reuse\"{sid_flag})\nURL=$(printf '%s' \"$RESP\" | python3 -c 'import sys,json; print(json.load(sys.stdin)[\"data\"][\"url\"])')\nprintf '%s' \"$URL\" | (pbcopy 2>/dev/null || xclip -selection clipboard 2>/dev/null || wl-copy 2>/dev/null || true)\necho \"$URL\"\n"
                );
                (
                    "oh-my-images-flameshot.sh".into(),
                    "text/x-shellscript".into(),
                    script,
                )
            }
        };

        Ok(ClientConfigExportResponse {
            client: cli,
            filename,
            content_type,
            content,
            token_id: tok.id,
            token_name,
        })
    }
}

fn validate_webhook_url(raw: &str) -> Res<String> {
    let trimmed = raw.trim();
    omi_core::config::validate_http_url_str(trimmed).map_err(verr)?;
    let parsed = url::Url::parse(trimmed).map_err(|e| verr(format!("invalid webhook URL: {e}")))?;
    omi_drivers::http::validate_target_url(&parsed, true, &[])
        .map_err(|e| verr(format!("webhook URL is not allowed: {e}")))?;
    if let Some(host) = parsed.host_str()
        && omi_drivers::http::is_localhost_name(host)
    {
        return Err(verr("webhook URL cannot target localhost"));
    }
    Ok(trimmed.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn webhook_url_validation_rejects_ssrf_targets_and_accepts_public_https() {
        for bad in [
            "http://127.0.0.1:18080/healthz",
            "http://[::1]:80/",
            "http://169.254.169.254/latest/meta-data/",
            "http://10.0.0.1/hook",
            "http://192.168.1.5/hook",
            "http://localhost:8080/hook",
            "http://sub.localhost/hook",
            "http://metadata.google.internal/computeMetadata/v1/",
            "file:///etc/passwd",
        ] {
            assert!(
                validate_webhook_url(bad).is_err(),
                "expected SSRF webhook URL to be rejected: {bad}"
            );
        }
        assert_eq!(
            validate_webhook_url("  https://example.com/hook  ").unwrap(),
            "https://example.com/hook"
        );
    }

    #[test]
    fn passkey_public_key_normalization_rejects_malformed_and_accepts_sec1_and_spki() {
        assert!(normalize_p256_public_key_sec1(b"not-a-valid-key").is_none());
        assert!(normalize_p256_public_key_sec1(&[0x03; 65]).is_none());
        assert!(normalize_p256_public_key_sec1(&[0x04; 64]).is_none());

        let mut sec1 = [0x11u8; 65];
        sec1[0] = 0x04;
        assert_eq!(normalize_p256_public_key_sec1(&sec1), Some(sec1.as_slice()));

        let mut spki = vec![
            0x30, 0x59, 0x30, 0x13, 0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01, 0x06,
            0x08, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07, 0x03, 0x42, 0x00,
        ];
        spki.extend_from_slice(&sec1);
        assert_eq!(normalize_p256_public_key_sec1(&spki), Some(sec1.as_slice()));
    }
}
