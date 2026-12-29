use std::sync::atomic::AtomicI64;

use omi_core::crypto::SessionClaims;
use omi_core::model::{USER_STATUS_ACTIVE, User};
use omi_core::worker::QUEUE_CRITICAL;
use omi_drivers::error::DriverError;
use omi_drivers::mail::MailMessage;
use sha2::{Digest as _, Sha256};
use subtle::ConstantTimeEq;

use crate::common::*;
use crate::factory::DriverFactory;

pub(crate) const USER_SELECT_COLS: &str = "id::text, username, email, phone, role, status, nickname, bio, avatar_key, background_key, used_capacity, base_capacity, email_verified_at, phone_verified_at, last_login_at, session_version, created_at, updated_at";

sql_consts!(
    JOB_MAIL = "send_verify_mail",
    JOB_SMS = "send_verify_sms",
    JTI_SCOPE = "revoked_session_jti",
    JTI_ACTOR = "jti",
    JTI_LIST_Q = "SELECT idempotency_key, expires_at FROM idempotency_keys WHERE scope = $1 AND actor_key = $2 AND expires_at > now()",
    JTI_PUT_Q = "INSERT INTO idempotency_keys (scope, actor_key, idempotency_key, request_hash, expires_at) VALUES ($1,$2,$3,$4,$5) ON CONFLICT (scope, actor_key, idempotency_key) DO UPDATE SET expires_at = GREATEST(idempotency_keys.expires_at, EXCLUDED.expires_at)",
    CLAIM_VERIFY_Q = "UPDATE verify_codes SET dispatch_state = 'claimed', dispatch_claim_expires_at = GREATEST(clock_timestamp() + ($2::bigint * interval '1 second'), COALESCE(dispatch_claim_expires_at + interval '1 microsecond', clock_timestamp())) + (floor(random() * 999999)::bigint * interval '1 microsecond') WHERE id = $1 AND consumed_at IS NULL AND expires_at > now() AND dispatch_secret_enc IS NOT NULL AND (dispatch_state = 'pending' OR (dispatch_state = 'claimed' AND dispatch_claim_expires_at <= clock_timestamp())) RETURNING id, target, event, dispatch_secret_enc, dispatch_claim_expires_at",
    WIPE_EXPIRED_Q = "UPDATE verify_codes SET dispatch_secret_enc = NULL, dispatch_claim_expires_at = NULL, dispatch_state = CASE WHEN dispatch_state IN ('pending','claimed') THEN 'failed' ELSE dispatch_state END WHERE id = $1 AND (expires_at <= now() OR consumed_at IS NOT NULL) AND dispatch_secret_enc IS NOT NULL",
    COOL_Q = "SELECT 1 FROM verify_codes WHERE target = $1 AND last_sent_at > now() - interval '60 seconds' LIMIT 1",
    INV_PREV_Q = "UPDATE verify_codes SET expires_at = now(), dispatch_state = CASE WHEN dispatch_state IN ('pending','claimed') THEN 'failed' ELSE dispatch_state END, dispatch_secret_enc = NULL, dispatch_claim_expires_at = NULL WHERE target = $1 AND event = $2 AND consumed_at IS NULL AND expires_at > now()",
    INS_VC_Q = "INSERT INTO verify_codes (target, event, code_hash, attempts, last_sent_at, expires_at, dispatch_state) VALUES ($1,$2,$3,0,now(),now() + interval '10 minutes','pending') RETURNING id",
    SET_SEC_Q = "UPDATE verify_codes SET dispatch_secret_enc = $2, dispatch_state = 'pending' WHERE id = $1 AND consumed_at IS NULL AND expires_at > now() AND dispatch_state = 'pending' AND dispatched_at IS NULL",
    FAIL_ENQ_Q = "UPDATE verify_codes SET dispatch_state = CASE WHEN dispatch_state IN ('pending','claimed') THEN 'failed' ELSE dispatch_state END, dispatch_claim_expires_at = NULL, dispatch_secret_enc = NULL, last_sent_at = now() - interval '61 seconds' WHERE id = $1",
    SEL_VC_Q = "SELECT id, code_hash, attempts, expires_at FROM verify_codes WHERE target = $1 AND event = $2 AND consumed_at IS NULL ORDER BY created_at DESC LIMIT 1 FOR UPDATE",
    FAIL_ATT_Q = "UPDATE verify_codes SET attempts = $2, expires_at = CASE WHEN $2::smallint >= 5 THEN now() ELSE expires_at END, dispatch_state = CASE WHEN $2::smallint >= 5 AND dispatch_state IN ('pending','claimed') THEN 'failed' ELSE dispatch_state END, dispatch_secret_enc = CASE WHEN $2::smallint >= 5 THEN NULL ELSE dispatch_secret_enc END, dispatch_claim_expires_at = CASE WHEN $2::smallint >= 5 THEN NULL ELSE dispatch_claim_expires_at END WHERE id = $1",
    CONSUME_VC_Q = "UPDATE verify_codes SET consumed_at = now(), dispatch_state = CASE WHEN dispatch_state IN ('pending','claimed') THEN 'failed' ELSE dispatch_state END, dispatch_secret_enc = NULL, dispatch_claim_expires_at = NULL WHERE id = $1",
    LOGIN_UPD_Q = "UPDATE users SET last_login_at = $2, password_hash = COALESCE($3, password_hash), updated_at = CASE WHEN $3 IS NOT NULL THEN now() ELSE updated_at END WHERE id = $1",
    BUMP_VER_Q =
        "UPDATE users SET session_version = session_version + 1, updated_at = now() WHERE id = $1",
    ASSET_CNT_Q = "SELECT (SELECT COUNT(*) FROM photo_routes WHERE user_id = $1 AND is_deleted = false), (SELECT COUNT(*) FROM albums WHERE user_id = $1)",
    SESS_USR_Q = "SELECT username, role, status, session_version FROM users WHERE id = $1",
    PAT_SEL_Q = "SELECT t.id::text, t.user_id::text, t.expires_at, u.username, u.role, u.status, t.abilities FROM personal_access_tokens t JOIN users u ON u.id = t.user_id WHERE t.token_hash = $1",
    PAT_TOUCH_Q = "UPDATE personal_access_tokens SET last_used_at = now() WHERE id = $1",
);

err_fns!(
    cap_req => AppError::captcha_required("captcha_key and captcha_code are required"),
    v_enc => AppError::internal("VERIFY_ENCRYPT_ERROR", "failed encrypting verification retry secret"),
    v_unavail => AppError::service_unavailable("VERIFY_DISPATCH_UNAVAILABLE", "verification delivery is temporarily unavailable, please retry"),
    tok_rev => AppError::invalid_token("session has been revoked"),
    sess_inv => AppError::invalid_token("session invalidated or user frozen"),
    tok_nf => AppError::invalid_token("token not found"),
    tok_exp => AppError::invalid_token("token expired"),
);

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct RegisterRequest {
    pub username: String,
    pub email: String,
    pub phone: String,
    pub password: String,
    pub code: String,
    pub captcha_key: String,
    pub captcha_code: String,
}

impl std::fmt::Debug for RegisterRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RegisterRequest")
            .field("username", &self.username)
            .field("email", &self.email)
            .field("phone", &self.phone)
            .field("password", &"[REDACTED]")
            .field("code", &self.code)
            .field("captcha_key", &self.captcha_key)
            .field("captcha_code", &self.captcha_code)
            .finish()
    }
}

pub_dto! {
    pub struct AuthenticatedPat { pub user_id: String, pub username: String, pub role: String, pub token_id: String, pub abilities: Vec<String> }
}
priv_struct! {
    #[derive(Debug, Clone)] pub struct CachedSessionUser { pub username: String, pub role: String, status: i16, session_version: i64 }
    #[derive(Debug)] struct CachedPat { pat: Arc<AuthenticatedPat>, status: i16, expires_at: Option<Ts>, last_touch: AtomicI64 }
    #[derive(Debug, Default, Deserialize, Serialize)] #[serde(default)] struct VerifyJobPayload { verify_code_id: String, channel: String, event: String }
    pub struct AuthService {
        pool: PgPool, settings: OptSt, drivers: Option<Arc<DriverFactory>>, queue: Option<Arc<QueueClient>>,
        captcha_store: Cache<String, String>,
        session_cache: Cache<String, Arc<CachedSessionUser>>, session_sf: Singleflight<String>,
        auth_fence: StripedFence,
        pat_cache: Cache<[u8; 32], Arc<CachedPat>>, pat_neg_cache: Cache<[u8; 32], ()>,
        pat_sf: Singleflight<[u8; 32]>,
        pat_global_epoch: AtomicU64, pat_user_inv: AtomicU64,
        pat_slot_gen: Box<[AtomicU64]>,
        user_pats: Box<[Mutex<HashMap<String, HashSet<[u8; 32]>>>]>,
        revoked_pat_ver: Cache<String, u64>,
        jti_dirty_gen: AtomicU64, jti_synced_gen: AtomicU64,
        jti_sync_mu: tokio::sync::Mutex<()>,
        revoked_jtis: Cache<String, Ts>,
    }
}
impl_opaque_debug!(AuthService);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DispatchOutcome {
    Accepted,
    NotConfigured,
    Uncertain(&'static str),
    Retryable(&'static str),
    PermanentFailed(&'static str),
}

fn classify_err(err: &DriverError) -> DispatchOutcome {
    use DispatchOutcome::*;
    match err {
        DriverError::HttpRequest { .. } | DriverError::Smtp(_) => {
            Uncertain("provider_transport_uncertain")
        }
        DriverError::HttpStatus { status: 429, .. } => Retryable("provider_rate_limited"),
        DriverError::HttpStatus {
            status: 408 | 500..=599,
            ..
        } => Uncertain("provider_upstream_uncertain"),
        DriverError::HttpStatus {
            status: 400..=499, ..
        } => PermanentFailed("provider_rejected"),
        DriverError::InvalidConfig(_)
        | DriverError::UnknownProvider { .. }
        | DriverError::CapabilityDisabled(_)
        | DriverError::SsrfBlocked(_) => PermanentFailed("driver_config_error"),
        _ => PermanentFailed("provider_protocol_error"),
    }
}

fn pat_slot(d: &[u8; 32]) -> usize {
    (u64::from_le_bytes([d[0], d[1], d[2], d[3], d[4], d[5], d[6], d[7]]) as usize) & 4095
}
fn uid_stripe(uid: &str) -> usize {
    (omi_core::db::fnv1a_64(uid.as_bytes()) as usize) & 63
}
fn check_email_domain_list(email: &str, banned: &[String]) -> Res {
    let norm = normalize_target(email);
    let Some(dom) = norm
        .rsplit_once('@')
        .map(|(_, d)| d.trim().trim_end_matches('.'))
        .filter(|d| !d.is_empty())
    else {
        return Ok(());
    };
    for raw in banned {
        let b = raw.trim().to_ascii_lowercase();
        let b = b.trim_end_matches('.').trim_start_matches('@');
        ensure!(
            b.is_empty() || (dom != b && !dom.strip_suffix(b).is_some_and(|p| p.ends_with('.'))),
            AppError::email_domain_banned()
        );
    }
    ensure!(
        !omi_core::security_kit::is_disposable_email(email),
        AppError::email_domain_banned()
    );
    Ok(())
}

pub fn normalize_target(target: &str) -> String {
    let t = target.trim();
    if !t.is_empty()
        && !t.contains('@')
        && t.chars()
            .all(|c| c.is_ascii_digit() || matches!(c, '+' | '-' | ' ' | '(' | ')'))
    {
        let cleaned: String = t
            .chars()
            .filter(|c| c.is_ascii_digit() || *c == '+')
            .collect();
        if cleaned.bytes().filter(u8::is_ascii_digit).count() >= 6 {
            return cleaned;
        }
    }
    t.to_lowercase()
}
pub(crate) fn scan_user_row(r: &Row, o: usize) -> User {
    from_row!(User, r, o; id, username, email, phone, role, status, nickname, bio, avatar_key, background_key, used_capacity, base_capacity, email_verified_at, phone_verified_at, last_login_at, session_version, created_at, updated_at; password_hash: String::new())
}

impl AuthService {
    pub fn new(
        pool: PgPool,
        settings: OptSt,
        cipher: Option<Cipher>,
        queue: Option<Arc<QueueClient>>,
    ) -> Arc<Self> {
        let drv = cipher.map(|c| Arc::new(DriverFactory::new(pool.clone(), c)));
        Self::with_driver_factory(pool, settings, drv, queue)
    }
    pub fn with_driver_factory(
        pool: PgPool,
        settings: OptSt,
        drivers: Option<Arc<DriverFactory>>,
        queue: Option<Arc<QueueClient>>,
    ) -> Arc<Self> {
        let svc = Arc::new(Self {
            pool,
            settings: settings.clone(),
            drivers,
            queue,
            captcha_store: ttl_cache(32_768, 600),
            session_cache: ttl_cache(50_000, 300),
            session_sf: Singleflight::new(),
            auth_fence: StripedFence::new(),
            pat_cache: ttl_cache_k(50_000, 300),
            pat_neg_cache: ttl_cache_k(10_000, 8),
            pat_sf: Singleflight::new(),
            pat_global_epoch: AtomicU64::new(0),
            pat_user_inv: AtomicU64::new(0),
            pat_slot_gen: std::iter::repeat_with(|| AtomicU64::new(0))
                .take(4096)
                .collect(),
            user_pats: std::iter::repeat_with(Default::default).take(64).collect(),
            revoked_pat_ver: ttl_cache(100_000, 360),
            jti_dirty_gen: AtomicU64::new(1),
            jti_synced_gen: AtomicU64::new(0),
            jti_sync_mu: tokio::sync::Mutex::new(()),
            revoked_jtis: expiry_cache(100_000, |t: &Ts| *t),
        });
        svc.spawn_jti_resync();
        if let Some(ref st) = settings {
            let weak = Arc::downgrade(&svc);
            st.on_invalidate(move |key| {
                let Some(s) = weak.upgrade() else { return };
                if matches!(key, "" | "*" | "auth:*") {
                    s.evict_all_caches();
                    s.jti_dirty_gen.fetch_add(1, Ordering::AcqRel);
                    s.spawn_jti_resync();
                } else if let Some(uid) = key.strip_prefix("auth:user:") {
                    s.evict_user_auth(uid);
                } else if let Some(uid) = key.strip_prefix("auth:pat:") {
                    s.evict_user_pats(uid);
                } else if let Some(rest) = key.strip_prefix("auth:jti:") {
                    let p = rest.rsplit_once(':').and_then(|(j, ts)| {
                        ts.parse::<i64>()
                            .ok()
                            .and_then(|n| DateTime::from_timestamp(n, 0))
                            .map(|dt| (j, Some(dt)))
                    });
                    let (jti, exp) = p.unwrap_or((rest, None));
                    s.record_revoked_jti_local(jti, exp);
                }
            });
        }
        svc
    }
    fn spawn_jti_resync(self: &Arc<Self>) {
        if let Ok(h) = tokio::runtime::Handle::try_current() {
            let weak = Arc::downgrade(self);
            h.spawn(async move {
                if let Some(s) = weak.upgrade() {
                    let _ = s.sync_jtis().await;
                }
            });
        }
    }
    async fn sync_jtis(&self) -> bool {
        let tgt = self.jti_dirty_gen.load(Ordering::Acquire);
        if self.jti_synced_gen.load(Ordering::Acquire) >= tgt {
            return true;
        }
        let _g = self.jti_sync_mu.lock().await;
        let tgt = self.jti_dirty_gen.load(Ordering::Acquire);
        if self.jti_synced_gen.load(Ordering::Acquire) >= tgt {
            return true;
        }
        let Ok(rows) = sql!(all self.pool, JTI_LIST_Q, JTI_SCOPE, JTI_ACTOR) else {
            return false;
        };
        let now = Utc::now();
        for r in rows {
            let (jti, exp) = row_get!(r; String, Ts);
            if exp > now {
                self.revoked_jtis.insert(jti, exp);
            }
        }
        self.jti_synced_gen.fetch_max(tgt, Ordering::AcqRel);
        true
    }
    fn evict_all_caches(&self) {
        self.auth_fence.invalidate_all(|| {
            self.session_cache.invalidate_all();
        });
        let mut guards: Vec<_> = self.user_pats.iter().map(lock_m).collect();
        self.pat_global_epoch.fetch_add(1, Ordering::AcqRel);
        self.pat_user_inv.fetch_add(1, Ordering::AcqRel);
        for g in &mut guards {
            g.clear();
        }
        self.pat_cache.invalidate_all();
        self.pat_neg_cache.invalidate_all();
    }
    fn evict_user_pats(&self, uid: &str) {
        if uid.is_empty() || uid == "*" {
            let mut guards: Vec<_> = self.user_pats.iter().map(lock_m).collect();
            self.pat_global_epoch.fetch_add(1, Ordering::AcqRel);
            self.pat_user_inv.fetch_add(1, Ordering::AcqRel);
            for g in &mut guards {
                g.clear();
            }
            self.pat_cache.invalidate_all();
            return;
        }
        let mut g = lock_m(&self.user_pats[uid_stripe(uid)]);
        let ver = self.pat_user_inv.fetch_add(1, Ordering::AcqRel) + 1;
        self.revoked_pat_ver.insert(uid.to_owned(), ver);
        if let Some(keys) = g.remove(uid) {
            for k in keys {
                self.pat_cache.invalidate(&k);
            }
        }
    }
    fn evict_user_auth(&self, uid: &str) {
        if uid.is_empty() || uid == "*" {
            self.evict_all_caches();
            return;
        }
        let h = omi_core::db::fnv1a_64(uid.as_bytes());
        self.auth_fence.invalidate_key(h, || {
            self.session_cache.invalidate(uid);
        });
        self.evict_user_pats(uid);
    }
    pub(crate) fn clear_pat_neg(&self, digest: &[u8; 32]) {
        self.pat_neg_cache.invalidate(digest);
    }
    async fn notify_auth(&self, pfx: &str, uid: &str) {
        if let Some(ref st) = self.settings
            && !uid.is_empty()
        {
            st.notify(&format!("{pfx}{uid}")).await;
        }
    }
    pub fn close(&self) {
        self.evict_all_caches();
        self.captcha_store.invalidate_all();
    }
    pub fn auth_invalidation_epoch(&self) -> u64 {
        self.auth_fence.epoch()
    }
    pub fn invalidate_user_auth_local(&self, uid: &str) {
        self.evict_user_auth(uid);
    }
    pub async fn invalidate_user_auth(&self, uid: &str) {
        self.evict_user_auth(uid);
        self.notify_auth("auth:user:", uid).await;
    }
    pub(crate) async fn invalidate_user_pats(&self, uid: &str) {
        self.evict_user_pats(uid);
        self.notify_auth("auth:pat:", uid).await;
    }

    async fn claim_verify(
        &self,
        p: &VerifyJobPayload,
    ) -> Result<Option<(Uuid, String, String, String, Ts)>, String> {
        let Ok(vid) = Uuid::parse_str(p.verify_code_id.trim()) else {
            return Ok(None);
        };
        let drv = self.drivers.as_ref().ok_or("driver_factory_unavailable")?;
        // CE-A2 + CE-A3 + AUTH-01: monotonic microsecond-jittered CAS lease (>= 300s job lease).
        let Some(r) =
            sql!(opt self.pool, CLAIM_VERIFY_Q, vid, 360i64).map_err(|_| "db_claim_error")?
        else {
            sql!(exec self.pool, WIPE_EXPIRED_Q, vid).ok();
            return Ok(None);
        };
        let (id, tgt, ev, enc, ts) = row_get!(r; Uuid, String, String, Vec<u8>, Ts);
        let plain = drv
            .cipher()
            .decrypt(&enc)
            .map_err(|_| "verify_secret_decrypt_error")?;
        let code = String::from_utf8(plain).map_err(|_| "verify_secret_utf8_error")?;
        Ok(Some((id, tgt, ev, code, ts)))
    }
    async fn set_verify_state(
        &self,
        id: Uuid,
        fence: Option<Ts>,
        state: &str,
        wipe: bool,
        mark: bool,
    ) -> Res {
        const Q_F: [&str; 4] = [
            "UPDATE verify_codes SET dispatch_state = $2, dispatch_claim_expires_at = NULL WHERE id = $1 AND dispatch_state = 'claimed' AND dispatch_claim_expires_at = $3",
            "UPDATE verify_codes SET dispatch_state = $2, dispatch_claim_expires_at = NULL, dispatch_secret_enc = NULL WHERE id = $1 AND dispatch_state = 'claimed' AND dispatch_claim_expires_at = $3",
            "UPDATE verify_codes SET dispatch_state = $2, dispatch_claim_expires_at = NULL, dispatched_at = COALESCE(dispatched_at, now()) WHERE id = $1 AND dispatch_state = 'claimed' AND dispatch_claim_expires_at = $3",
            "UPDATE verify_codes SET dispatch_state = $2, dispatch_claim_expires_at = NULL, dispatched_at = COALESCE(dispatched_at, now()), dispatch_secret_enc = NULL WHERE id = $1 AND dispatch_state = 'claimed' AND dispatch_claim_expires_at = $3",
        ];
        const Q_P: [&str; 4] = [
            "UPDATE verify_codes SET dispatch_state = $2, dispatch_claim_expires_at = NULL WHERE id = $1 AND dispatch_state = 'pending'",
            "UPDATE verify_codes SET dispatch_state = $2, dispatch_claim_expires_at = NULL, dispatch_secret_enc = NULL WHERE id = $1 AND dispatch_state = 'pending'",
            "UPDATE verify_codes SET dispatch_state = $2, dispatch_claim_expires_at = NULL, dispatched_at = COALESCE(dispatched_at, now()) WHERE id = $1 AND dispatch_state = 'pending'",
            "UPDATE verify_codes SET dispatch_state = $2, dispatch_claim_expires_at = NULL, dispatched_at = COALESCE(dispatched_at, now()), dispatch_secret_enc = NULL WHERE id = $1 AND dispatch_state = 'pending'",
        ];
        let idx = usize::from(wipe) + usize::from(mark) * 2;
        match fence {
            Some(ts) => {
                sql!(exec self.pool, Q_F[idx], id, state, ts)?;
            }
            None => {
                sql!(exec self.pool, Q_P[idx], id, state)?;
            }
        }
        Ok(())
    }
    async fn dispatch_channel(&self, ch: &str, tgt: &str, ev: &str, code: &str) -> DispatchOutcome {
        use DispatchOutcome::*;
        let Some(ref drv) = self.drivers else {
            return NotConfigured;
        };
        let res = if ch == "mail" {
            let m = match drv.default_mailer().await {
                Ok(Some((m, _))) => m,
                Ok(None) => return NotConfigured,
                Err(_) => return Retryable("driver_load_error"),
            };
            let msg = MailMessage {
                to: tgt.into(),
                subject: "Oh-My-Images Verification Code".into(),
                html_body: String::new(),
                text_body: format!(
                    "Your verification code for {ev} is: {code} (valid for 10 minutes)."
                ),
            };
            m.send(&msg).await
        } else {
            let s = match drv.default_sms().await {
                Ok(Some((s, _))) => s,
                Ok(None) => return NotConfigured,
                Err(_) => return Retryable("driver_load_error"),
            };
            s.send_code(tgt, code, ev).await
        };
        res.map_or_else(|e| classify_err(&e), |_| Accepted)
    }
    pub fn register_verify_worker_handlers(self: &Arc<Self>, runner: &Runner) {
        for (jt, ch) in [(JOB_MAIL, "mail"), (JOB_SMS, "sms")] {
            let svc = Arc::clone(self);
            runner.register_fn(jt, move |job, cancel| {
                let svc = Arc::clone(&svc);
                async move {
                    ensure!(!cancel.is_cancelled(), "cancelled".into());
                    let p: VerifyJobPayload = serde_json::from_value(job.payload.clone()).map_err(|_| "invalid_verify_job_payload".to_string())?;
                    let Some((id, tgt, ev, code, ts)) = svc.claim_verify(&p).await? else { return Ok(()); };
                    let map_db = |_: AppError| "db_state_update_error".to_string();
                    if cancel.is_cancelled() {
                        svc.set_verify_state(id, Some(ts), "pending", false, false)
                            .await
                            .map_err(map_db)?;
                        return Err("cancelled".into());
                    }
                    let fin = job.attempts >= job.max_attempts;
                    let next = if fin { "failed" } else { "pending" };
                    match svc.dispatch_channel(ch, &tgt, &ev, &code).await {
                        DispatchOutcome::Accepted => {
                            svc.set_verify_state(id, Some(ts), "sent", true, true)
                                .await
                                .map_err(map_db)?;
                            Ok(())
                        }
                        DispatchOutcome::Uncertain(cls) => {
                            warn!(verify_code_id = %id, channel = %ch, event = %ev, err_class = %cls, "verify dispatch uncertain; suppressing resend");
                            svc.set_verify_state(id, Some(ts), "uncertain", true, true)
                                .await
                                .map_err(map_db)?;
                            Ok(())
                        }
                        DispatchOutcome::PermanentFailed(cls) => {
                            warn!(verify_code_id = %id, channel = %ch, event = %ev, err_class = %cls, "verify async dispatch permanently failed");
                            svc.set_verify_state(id, Some(ts), "failed", true, false)
                                .await
                                .map_err(map_db)?;
                            Ok(())
                        }
                        DispatchOutcome::NotConfigured => {
                            svc.set_verify_state(id, Some(ts), next, fin, false)
                                .await
                                .map_err(map_db)?;
                            Err(format!("no_enabled_{ch}_driver"))
                        }
                        DispatchOutcome::Retryable(cls) => {
                            warn!(verify_code_id = %id, channel = %ch, event = %ev, err_class = %cls, final_attempt = fin, "verify async dispatch failed");
                            svc.set_verify_state(id, Some(ts), next, fin, false)
                                .await
                                .map_err(map_db)?;
                            Err(cls.into())
                        }
                    }
                }
            });
        }
    }

    pub async fn generate_captcha(&self) -> Res<(String, String)> {
        let (code, uri) = tokio::task::spawn_blocking(|| {
            omi_media::captcha::generate_captcha().map(|c| {
                let uri = c.to_data_uri();
                (c.code, uri)
            })
        })
        .await
        .map_err(ierr("CAPTCHA_ERROR"))?
        .map_err(ierr("CAPTCHA_ERROR"))?;
        let key = crypto::random_hex(16)?;
        self.captcha_store.insert(key.clone(), code);
        Ok((key, uri))
    }
    pub fn verify_captcha(&self, key: &str, code: &str) -> Res {
        let (k, c) = (key.trim(), code.trim());
        ensure!(!k.is_empty() && !c.is_empty(), cap_req());
        let exp = self
            .captcha_store
            .remove(k)
            .ok_or_else(AppError::invalid_captcha)?;
        ensure!(
            bool::from(
                exp.to_ascii_lowercase()
                    .as_bytes()
                    .ct_eq(c.to_ascii_lowercase().as_bytes())
            ),
            AppError::invalid_captcha()
        );
        Ok(())
    }
    pub(crate) async fn check_email_domain(&self, email: &str) -> Res {
        let Some(ref st) = self.settings else {
            return Ok(());
        };
        let banned = st.get_string_slice("auth", "banned_email_domains").await;
        check_email_domain_list(email, &banned)
    }
    pub(crate) async fn check_registration_policy(&self, email: &str) -> Res {
        ensure!(
            s_bool(&self.settings, "auth", "allow_register", true).await,
            AppError::registration_disabled()
        );
        self.check_email_domain(email).await
    }

    pub async fn send_verify_code_verified(
        &self,
        ch: &str,
        target: &str,
        event: &str,
    ) -> Res<String> {
        let norm = normalize_target(target);
        chk(
            !norm.is_empty()
                && matches!(ch, "mail" | "sms")
                && matches!(event, "register" | "login" | "reset_password" | "bind"),
            "invalid channel, target, or event",
        )?;
        if event == "register" {
            self.check_registration_policy(if ch == "mail" { &norm } else { "" })
                .await?;
        } else if event == "bind" && ch == "mail" {
            self.check_email_domain(&norm).await?;
        }

        let code = crypto::random_numeric_code(6)?;
        let hash = crypto::sha256_hex(code.as_bytes());
        let vid: Uuid = try_tx!(self.pool, |tx| {
            xact_lock(&tx, &format!("omi:verify_code:{norm}")).await?;
            ensure!(
                sql!(opt tx, COOL_Q, norm)?.is_none(),
                AppError::code_cooldown()
            );
            sql!(exec tx, INV_PREV_Q, norm, event)?;
            sql!(val tx, INS_VC_Q, norm, event, hash)
        })?;

        match self.dispatch_channel(ch, &norm, event, &code).await {
            DispatchOutcome::Accepted => {
                self.set_verify_state(vid, None, "sent", true, true).await?;
            }
            DispatchOutcome::Uncertain(cls) => {
                warn!(verify_code_id = %vid, channel = %ch, event = %event, err_class = %cls, "verify sync dispatch uncertain; suppressing retry");
                self.set_verify_state(vid, None, "uncertain", true, true)
                    .await?;
            }
            DispatchOutcome::NotConfigured => {
                sql!(exec self.pool, FAIL_ENQ_Q, vid).ok();
                let (ecode, msg) = if ch == "mail" {
                    (
                        "MAIL_NOT_CONFIGURED",
                        "mail verification driver is not configured",
                    )
                } else {
                    (
                        "SMS_NOT_CONFIGURED",
                        "SMS verification driver is not configured",
                    )
                };
                return Err(AppError::service_unavailable(ecode, msg));
            }
            DispatchOutcome::PermanentFailed(cls) => {
                warn!(verify_code_id = %vid, channel = %ch, event = %event, err_class = %cls, "verify sync dispatch permanently failed");
                self.set_verify_state(vid, None, "failed", true, false)
                    .await?;
                return Err(AppError::bad_gateway(
                    "VERIFY_DISPATCH_FAILED",
                    format!("verification delivery rejected ({cls})"),
                ));
            }
            DispatchOutcome::Retryable(_) => {
                let Some(ref q) = self.queue else {
                    sql!(exec self.pool, FAIL_ENQ_Q, vid).ok();
                    return Err(v_unavail());
                };
                let enc = match self.drivers {
                    Some(ref drv) => {
                        Some(drv.cipher().encrypt(code.as_bytes()).map_err(|_| v_enc())?)
                    }
                    None => None,
                };
                let jt = if ch == "mail" { JOB_MAIL } else { JOB_SMS };
                let p = VerifyJobPayload {
                    verify_code_id: vid.to_string(),
                    channel: ch.into(),
                    event: event.into(),
                };
                let enq_res: Res<bool> = try_tx!(self.pool, |tx| {
                    if let Some(ref enc) = enc {
                        // CE-A3 + AUTH-01: write retry secret and enqueue atomically in one tx.
                        ret_if!(sql!(exec tx, SET_SEC_Q, vid, enc)? == 0, Ok(false));
                    }
                    enq_tx(
                        q,
                        &tx,
                        (QUEUE_CRITICAL, jt),
                        format!("verify:{ch}:{vid}"),
                        None,
                        &p,
                    )
                    .await?;
                    Ok(true)
                });
                if let Err(err) = enq_res {
                    warn!(verify_code_id = %vid, channel = %ch, event = %event, err = %err, "failed enqueuing verify retry job");
                    sql!(exec self.pool, FAIL_ENQ_Q, vid).ok();
                    return Err(v_unavail());
                }
            }
        }
        Ok(code)
    }
    pub async fn verify_and_consume_code(&self, target: &str, event: &str, code: &str) -> Res {
        let (norm, code, nf) = (
            normalize_target(target),
            code.trim(),
            AppError::code_invalid_or_expired,
        );
        ensure!(!norm.is_empty() && !code.is_empty(), nf());
        let hash = crypto::sha256_hex(code.as_bytes());
        let matched = try_tx!(self.pool, |tx| {
            let (id, stored, attempts, exp) =
                row_get!(sql!(req tx, nf, SEL_VC_Q, norm, event)?; Uuid, String, i16, Ts);
            ensure!(attempts < 5 && exp > Utc::now(), nf());
            if !crypto::constant_time_eq(hash.as_bytes(), stored.as_bytes()) {
                sql!(exec tx, FAIL_ATT_Q, id, attempts + 1)?;
                return Ok(false);
            }
            sql!(exec tx, CONSUME_VC_Q, id)?;
            Ok(true)
        })?;
        ensure!(matched, nf());
        Ok(())
    }

    pub(crate) async fn require_email_verify(&self) -> bool {
        s_bool(&self.settings, "auth", "require_email_verify", false).await
    }
    pub(crate) async fn default_user_capacity(&self) -> i64 {
        s_i64(&self.settings, "control", "default_capacity_bytes")
            .await
            .filter(|&n| n > 0)
            .unwrap_or(1_073_741_824)
    }
    pub(crate) async fn default_user_group_id(&self) -> Option<Uuid> {
        Uuid::parse_str(
            s_str(&self.settings, "control", "default_group_id")
                .await?
                .trim(),
        )
        .ok()
    }

    pub async fn register(&self, req: RegisterRequest) -> Res<User> {
        let (un, em, ph) = (
            req.username.trim().to_string(),
            normalize_target(&req.email),
            normalize_target(&req.phone),
        );
        let snap = match self.settings {
            Some(ref st) => st.snapshot().await,
            None => Default::default(),
        };
        ensure!(
            snap.get_bool("auth", "allow_register", true),
            AppError::registration_disabled()
        );
        check_email_domain_list(&em, snap.get_string_slice("auth", "banned_email_domains"))?;
        chk(
            (2..=64).contains(&un.len())
                && !(em.is_empty() && ph.is_empty())
                && req.password.len() >= 8,
            "invalid username, contact, or password (min 8 chars)",
        )?;
        // CE-A4: verify each required channel independently against its own target.
        let req_em = snap.get_bool("auth", "require_email_verify", false);
        let req_sms = snap.get_bool("auth", "require_sms_verify", false)
            || snap.get_bool("auth", "require_phone_verify", false);
        let (code, need_em, need_sms) = (
            req.code.trim(),
            !em.is_empty() && req_em,
            !ph.is_empty() && req_sms,
        );
        chk(
            !(need_em && need_sms),
            "cannot verify both email and phone in one registration; register with one contact and bind the other",
        )?;
        chk(
            !(need_em || need_sms) || !code.is_empty(),
            "verification code is required for registration",
        )?;
        let (mut em_v, mut ph_v) = (false, false);
        if need_em || (!need_sms && !code.is_empty() && !em.is_empty()) {
            self.verify_and_consume_code(&em, "register", code).await?;
            em_v = true;
        } else if need_sms || !code.is_empty() {
            self.verify_and_consume_code(&ph, "register", code).await?;
            ph_v = true;
        } else if snap.get_bool("auth", "captcha_enabled", true) {
            self.verify_captcha(&req.captcha_key, &req.captcha_code)?;
        }
        let (pw_h, now) = (crypto::hash_password_async(req.password).await?, Utc::now());
        let (em_ts, ph_ts, em_o, ph_o) = (
            em_v.then_some(now),
            ph_v.then_some(now),
            nil_if_empty(&em),
            nil_if_empty(&ph),
        );
        let cap = snap
            .get("control", "default_capacity_bytes")
            .and_then(val_as_i64)
            .filter(|&n| n > 0)
            .unwrap_or(1_073_741_824);
        let gid = Uuid::parse_str(snap.get_string("control", "default_group_id", "").trim()).ok();
        let q = format!(
            "INSERT INTO users (username, email, phone, password_hash, role, status, nickname, base_capacity, email_verified_at, phone_verified_at, last_login_at) VALUES ($1,$2,$3,$4,'user',1,$1,$5,$6,$7,now()) RETURNING {USER_SELECT_COLS}"
        );
        try_tx!(self.pool, |tx| {
            let r = map_uniq(
                tx.query_one_raw(&q, &[&un, &em_o, &ph_o, &pw_h, &cap, &em_ts, &ph_ts])
                    .await,
                |_| AppError::duplicate_account(),
            )?;
            let user = scan_user_row(&r, 0);
            assign_group_tx(&tx, req_u(&user.id, "user_id")?, gid).await?;
            Ok(user)
        })
    }

    pub async fn login(&self, account: &str, pw: &str, ck: &str, cc: &str, cap: bool) -> Res<User> {
        if cap && s_bool(&self.settings, "auth", "captcha_enabled", true).await {
            self.verify_captcha(ck, cc)?;
        }
        let (acct, inv) = (account.trim(), AppError::invalid_credentials);
        ensure!(!acct.is_empty() && !pw.is_empty(), inv());
        let norm = normalize_target(acct);
        let q = format!(
            "SELECT password_hash, {USER_SELECT_COLS} FROM users WHERE username = $1 OR lower(email) = $2 OR phone = $2 LIMIT 1"
        );
        let r = sql!(req self.pool, inv, &q, acct, norm)?;
        let (stored_h, mut user): (String, User) = (r.get(0), scan_user_row(&r, 1));
        ensure!(
            user.status == USER_STATUS_ACTIVE,
            AppError::account_frozen()
        );
        let need_rehash = crypto::needs_rehash(&stored_h);
        ensure!(
            crypto::verify_password_async(pw.to_owned(), stored_h)
                .await
                .unwrap_or(false),
            inv()
        );
        let (uid, now) = (req_u(&user.id, "user_id")?, Utc::now());
        let new_h = if need_rehash {
            crypto::hash_password_async(pw.to_owned()).await.ok()
        } else {
            None
        };
        sql!(exec self.pool, LOGIN_UPD_Q, uid, now, new_h).ok();
        user.last_login_at = Some(now);
        Ok(user)
    }

    async fn update_pw_and_revoke(
        &self,
        cond: &str,
        arg: &(dyn ToSql + Sync),
        pw: &str,
    ) -> Res<u64> {
        let hash = crypto::hash_password_async(pw.to_owned()).await?;
        let q = format!(
            "WITH u AS (UPDATE users SET password_hash = $2, session_version = session_version + 1, updated_at = now() WHERE {cond} RETURNING id), d AS (DELETE FROM personal_access_tokens WHERE user_id IN (SELECT id FROM u) RETURNING 1) SELECT u.id, (SELECT COUNT(*) FROM d) FROM u"
        );
        let (uid, revoked) = row_get!(self.pool.q_req(&q, &[arg, &hash], AppError::user_not_found).await?; Uuid, i64);
        self.invalidate_user_auth(&uid.to_string()).await;
        Ok(revoked as u64)
    }
    pub async fn reset_password_by_code(
        &self,
        ch: &str,
        tgt: &str,
        code: &str,
        new_pw: &str,
    ) -> Res<u64> {
        chk(new_pw.len() >= 8, "password must be at least 8 characters")?;
        let norm = normalize_target(tgt);
        self.verify_and_consume_code(&norm, "reset_password", code)
            .await?;
        let cond = if ch == "sms" {
            "phone = $1"
        } else {
            "lower(email) = $1"
        };
        self.update_pw_and_revoke(cond, &norm, new_pw).await
    }
    pub async fn change_password(&self, user_id: &str, old_pw: &str, new_pw: &str) -> Res {
        chk(
            new_pw.len() >= 8,
            "new password must be at least 8 characters",
        )?;
        let uid = req_u(user_id, "user_id")?;
        let cur: String = sql!(req_val self.pool, AppError::user_not_found, "SELECT password_hash FROM users WHERE id = $1", uid)?;
        ensure!(
            crypto::verify_password_async(old_pw.to_owned(), cur)
                .await
                .unwrap_or(false),
            AppError::invalid_credentials()
        );
        self.update_pw_and_revoke("id = $1", &uid, new_pw).await?;
        Ok(())
    }

    fn record_revoked_jti_local(&self, jti: &str, exp: Option<Ts>) -> Option<(String, Ts, i64)> {
        let (jti, now) = (jti.trim(), Utc::now());
        let exp = exp.unwrap_or_else(|| now + Duration::days(7));
        ret_if!(jti.is_empty() || exp <= now, None);
        self.revoked_jtis.insert(jti.into(), exp);
        Some((
            jti.into(),
            exp,
            exp.timestamp() + i64::from(exp.timestamp_subsec_nanos() > 0),
        ))
    }
    /// CE-A7: Linearizable JTI revocation check (fast atomic check; awaits coalesced DB resync on
    /// reconnect, failing closed on DB error per F-08).
    pub async fn is_session_jti_revoked_linearizable(&self, jti: &str) -> bool {
        let jti = jti.trim();
        ret_if!(jti.is_empty(), false);
        if !self.sync_jtis().await {
            return true;
        }
        self.revoked_jtis.get(jti).is_some_and(|exp| {
            if Utc::now() > exp {
                self.revoked_jtis.invalidate(jti);
                false
            } else {
                true
            }
        })
    }
    pub async fn logout(&self, uid: &str, jti: &str, exp: Option<Ts>, revoke_all: bool) -> Res {
        let (jti, now) = (jti.trim(), Utc::now());
        let jti_entry = if !jti.is_empty() {
            let exp_dt = exp.unwrap_or_else(|| now + Duration::days(7));
            if exp_dt > now {
                ensure!(
                    jti.len() <= 192,
                    AppError::bad_request("INVALID_SESSION", "invalid session identifier")
                );
                let ts = exp_dt.timestamp() + i64::from(exp_dt.timestamp_subsec_nanos() > 0);
                Some((jti, exp_dt, format!("auth:jti:{jti}:{ts}")))
            } else {
                None
            }
        } else {
            None
        };
        let rev_uid = revoke_all.then(|| req_u(uid, "user_id")).transpose()?;
        let uid_trim = uid.trim();
        let user_payload = revoke_all.then(|| format!("auth:user:{uid_trim}"));
        if jti_entry.is_some() || rev_uid.is_some() {
            try_tx!(self.pool, |tx| {
                if let Some((j, exp_dt, ref payload)) = jti_entry {
                    sql!(
                        exec tx,
                        JTI_PUT_Q,
                        JTI_SCOPE,
                        JTI_ACTOR,
                        j,
                        crypto::sha256_hex(j.as_bytes()),
                        exp_dt
                    )?;
                    // AUTH-01: emit pg_notify inside the same tx so peers observe revocation iff committed.
                    sql!(
                        exec tx,
                        "SELECT pg_notify('omi_settings_changed', $1)",
                        payload
                    )?;
                }
                if let Some(u) = rev_uid {
                    let updated = sql!(exec tx, BUMP_VER_Q, u)?;
                    ensure!(updated > 0, sess_inv());
                    if let Some(ref up) = user_payload {
                        sql!(exec tx, "SELECT pg_notify('omi_settings_changed', $1)", up)?;
                    }
                }
                Ok(())
            })?;
        }
        if let Some((j, exp_dt, ref payload)) = jti_entry {
            let _ = self.record_revoked_jti_local(j, Some(exp_dt));
            if let Some(ref st) = self.settings {
                st.invalidate(payload);
            }
        }
        if let Some(ref up) = user_payload {
            self.evict_user_auth(uid_trim);
            if let Some(ref st) = self.settings {
                st.invalidate(up);
            }
        }
        Ok(())
    }
    pub async fn verify_session_jwt(&self, secret: &[u8], raw: &str) -> Res<SessionClaims> {
        let mut claims = crypto::parse_session_jwt(secret, raw)?;
        let need_sync = claims.jti.trim().is_empty();
        ensure!(
            !self.is_session_jti_revoked_linearizable(&claims.jti).await,
            tok_rev()
        );
        let u = self
            .verify_session_user_arc_inner(&claims.sub, claims.session_version, need_sync)
            .await
            .ok_or_else(sess_inv)?;
        (claims.username, claims.role) = (u.username.clone(), u.role.clone());
        Ok(claims)
    }
    pub async fn bind_contact(&self, user_id: &str, ch: &str, target: &str, code: &str) -> Res {
        let (uid, norm) = (req_u(user_id, "user_id")?, normalize_target(target));
        chk(!norm.is_empty(), "target is required")?;
        if ch == "mail" {
            self.check_email_domain(&norm).await?;
        }
        self.verify_and_consume_code(&norm, "bind", code).await?;
        let col = if ch == "sms" {
            "phone = $2, phone_verified_at"
        } else {
            "email = $2, email_verified_at"
        };
        let q = format!("UPDATE users SET {col} = now(), updated_at = now() WHERE id = $1");
        map_uniq(
            self.pool.get().await?.execute_raw(&q, &[&uid, &norm]).await,
            |_| AppError::duplicate_account(),
        )?;
        Ok(())
    }
    pub async fn get_user_by_id(&self, uid_s: &str) -> Res<User> {
        let q = format!("SELECT {USER_SELECT_COLS} FROM users WHERE id = $1");
        sql!(req_map self.pool, AppError::user_not_found, |r| scan_user_row(r, 0), &q, req_u(uid_s, "user_id")?)
    }
    pub async fn touch_last_login(&self, uid_s: &str) {
        if let Ok(uid) = Uuid::parse_str(uid_s.trim()) {
            sql!(
                exec self.pool,
                "UPDATE users SET last_login_at = now() WHERE id = $1",
                uid
            )
            .ok();
        }
    }
    async fn validate_profile_media_key(&self, uid: Uuid, field: &str, raw: &str) -> Res {
        if raw.is_empty() {
            return Ok(());
        }
        chk(
            is_valid_profile_media_key(raw),
            &format!("invalid {field} format"),
        )?;
        let sk = strip_short_key_ext(raw);
        let ok: bool = sql!(
            val bool;
            self.pool,
            "SELECT EXISTS(SELECT 1 FROM photo_routes WHERE short_key = $1 AND is_deleted = false AND (user_id = $2 OR (visibility = 'public' AND scan_status = 'passed')))",
            sk,
            uid
        )?;
        chk(
            ok,
            &format!("{field} references a missing or inaccessible photo"),
        )
    }
    pub async fn update_profile(
        &self,
        uid: &str,
        nick: &str,
        bio: &str,
        av: &str,
        bg: &str,
    ) -> Res<User> {
        let uid_u = req_u(uid, "user_id")?;
        let (av, bg) = (av.trim(), bg.trim());
        self.validate_profile_media_key(uid_u, "avatar_key", av)
            .await?;
        self.validate_profile_media_key(uid_u, "background_key", bg)
            .await?;
        let q = format!(
            "UPDATE users SET nickname=$2, bio=$3, avatar_key=$4, background_key=$5, updated_at=now() WHERE id=$1 RETURNING {USER_SELECT_COLS}"
        );
        sql!(req_map self.pool, AppError::user_not_found, |r| scan_user_row(r, 0), &q, uid_u, nick.trim(), bio.trim(), av, bg)
    }
    pub async fn get_user_asset_counts(&self, uid_s: &str) -> (i64, i64) {
        let Ok(uid) = Uuid::parse_str(uid_s.trim()) else {
            return (0, 0);
        };
        sql!(one self.pool, ASSET_CNT_Q, uid)
            .map(|r| row_get!(r; i64, i64))
            .unwrap_or((0, 0))
    }

    pub(crate) async fn verify_session_user_arc(
        &self,
        uid_s: &str,
        ver: i64,
    ) -> Option<Arc<CachedSessionUser>> {
        self.verify_session_user_arc_inner(uid_s, ver, true).await
    }
    async fn verify_session_user_arc_inner(
        &self,
        uid_s: &str,
        ver: i64,
        sync_jti: bool,
    ) -> Option<Arc<CachedSessionUser>> {
        if sync_jti && !self.sync_jtis().await {
            return None;
        }
        let exp = ver.max(1);
        let cached = loop {
            if let Some(c) = self.session_cache.get(uid_s) {
                break c;
            }
            let uid = Uuid::parse_str(uid_s.trim()).ok()?;
            match self.session_sf.acquire(uid_s.to_owned()) {
                SfRole::Follower(w) => {
                    w.wait().await;
                    continue;
                }
                SfRole::Leader(_guard) => {
                    if let Some(c) = self.session_cache.get(uid_s) {
                        break c;
                    }
                    let h = omi_core::db::fnv1a_64(uid_s.as_bytes());
                    let tok = self.auth_fence.read_token(h);
                    let row = match sql!(opt self.pool, SESS_USR_Q, uid) {
                        Ok(r) => r,
                        Err(e) => {
                            tracing::warn!(error = %e, "session user lookup failed; failing closed");
                            return None;
                        }
                    };
                    let Some(r) = row else {
                        if self.session_cache.remove(uid_s).is_some() {
                            self.evict_user_auth(uid_s);
                        }
                        return None;
                    };
                    let e = Arc::new(
                        from_row!(CachedSessionUser, &r, 0; username, role, status, session_version),
                    );
                    if e.status != USER_STATUS_ACTIVE || e.session_version != exp {
                        if self.session_cache.remove(uid_s).is_some() {
                            self.evict_user_auth(uid_s);
                        }
                    } else {
                        self.auth_fence.insert_with_token(h, tok, || {
                            self.session_cache.insert(uid_s.to_owned(), Arc::clone(&e));
                        });
                    }
                    break e;
                }
            }
        };
        (cached.status == USER_STATUS_ACTIVE && cached.session_version == exp).then_some(cached)
    }
    pub async fn verify_session_user(&self, uid_s: &str, ver: i64) -> Option<(String, String)> {
        self.verify_session_user_arc(uid_s, ver)
            .await
            .map(|c| (c.username.clone(), c.role.clone()))
    }
    pub async fn authenticate_pat_arc(&self, raw_token: &str) -> Res<Arc<AuthenticatedPat>> {
        let digest: [u8; 32] = Sha256::digest(raw_token.as_bytes()).into();
        let cached = loop {
            if let Some(hit) = self.pat_cache.get(&digest) {
                break hit;
            }
            if self.pat_neg_cache.get(&digest).is_some() {
                return Err(tok_nf());
            }
            match self.pat_sf.acquire(digest) {
                SfRole::Follower(w) => {
                    w.wait().await;
                    continue;
                }
                SfRole::Leader(_guard) => {
                    if let Some(hit) = self.pat_cache.get(&digest) {
                        break hit;
                    }
                    if self.pat_neg_cache.get(&digest).is_some() {
                        return Err(tok_nf());
                    }
                    let slot = pat_slot(&digest);
                    let start_global = self.pat_global_epoch.load(Ordering::Acquire);
                    let start_user_inv = self.pat_user_inv.load(Ordering::Acquire);
                    let start_gen = self.pat_slot_gen[slot].load(Ordering::Acquire);
                    let hash_hex = hex::encode(digest);
                    let Some(r) = sql!(opt self.pool, PAT_SEL_Q, hash_hex)? else {
                        self.pat_cache.invalidate(&digest);
                        self.pat_neg_cache.insert(digest, ());
                        return Err(tok_nf());
                    };
                    let (token_id, user_id, expires_at, username, role, status, ab_v) =
                        row_get!(r; String, String, Option<Ts>, String, String, i16, Value);
                    let pat = Arc::new(AuthenticatedPat {
                        token_id,
                        user_id,
                        username,
                        role,
                        abilities: dedup_clean_ids(&decode_string_slice_value(&ab_v)),
                    });
                    let e = Arc::new(CachedPat {
                        pat,
                        expires_at,
                        status,
                        last_touch: AtomicI64::new(0),
                    });
                    if e.status != USER_STATUS_ACTIVE
                        || e.expires_at.is_some_and(|exp| exp <= Utc::now())
                    {
                        self.pat_cache.invalidate(&digest);
                        if e.status != USER_STATUS_ACTIVE {
                            self.evict_user_auth(&e.pat.user_id);
                        }
                    } else {
                        let uid = &e.pat.user_id;
                        let mut g = lock_m(&self.user_pats[uid_stripe(uid)]);
                        if self.pat_global_epoch.load(Ordering::Acquire) == start_global
                            && self
                                .revoked_pat_ver
                                .get(uid)
                                .is_none_or(|v| v <= start_user_inv)
                            && self.pat_slot_gen[slot]
                                .compare_exchange(
                                    start_gen,
                                    start_gen.wrapping_add(1),
                                    Ordering::AcqRel,
                                    Ordering::Acquire,
                                )
                                .is_ok()
                        {
                            if g.len() > 1024 {
                                g.retain(|_, set| {
                                    set.retain(|k| self.pat_cache.contains_key(k));
                                    !set.is_empty()
                                });
                            }
                            g.entry(uid.clone()).or_default().insert(digest);
                            self.pat_cache.insert(digest, Arc::clone(&e));
                        }
                    }
                    break e;
                }
            }
        };
        ensure!(
            cached.status == USER_STATUS_ACTIVE,
            AppError::account_frozen()
        );
        ensure!(
            !cached.expires_at.is_some_and(|e| e <= Utc::now()),
            tok_exp()
        );
        let (now_s, prev) = (
            Utc::now().timestamp(),
            cached.last_touch.load(Ordering::Relaxed),
        );
        if (prev == 0 || now_s - prev >= 60)
            && cached
                .last_touch
                .compare_exchange(prev, now_s, Ordering::Relaxed, Ordering::Relaxed)
                .is_ok()
            && let Ok(tid) = Uuid::parse_str(&cached.pat.token_id)
        {
            let pool = self.pool.clone();
            tokio::spawn(async move {
                if let Ok(Ok(c)) = tokio::time::timeout(StdDuration::from_secs(3), pool.get()).await
                {
                    sql!(exec c, PAT_TOUCH_Q, tid).ok();
                }
            });
        }
        Ok(Arc::clone(&cached.pat))
    }
    pub async fn authenticate_pat(&self, raw_token: &str) -> Res<AuthenticatedPat> {
        Ok((*self.authenticate_pat_arc(raw_token).await?).clone())
    }
}

/// Validates ASCII `^[A-Za-z0-9_-]{6,32}(\.[a-z0-9]{1,8})?$` for profile `avatar_key`/`background_key`.
pub fn is_valid_profile_media_key(s: &str) -> bool {
    if !s.is_ascii() {
        return false;
    }
    let (stem, ext) = match s.split_once('.') {
        Some((a, b)) => (a, Some(b)),
        None => (s, None),
    };
    let stem_ok = (6..=32).contains(&stem.len())
        && stem
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'));
    let ext_ok = ext.is_none_or(|e| {
        (1..=8).contains(&e.len())
            && e.bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
    });
    stem_ok && ext_ok
}
