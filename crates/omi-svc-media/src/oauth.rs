use omi_core::model::{OAuthIdentity, USER_STATUS_ACTIVE, User};
use omi_drivers::oauth::{self, UserProfile};

use crate::auth::{AuthService, USER_SELECT_COLS, normalize_target, scan_user_row};
use crate::common::*;
use crate::factory::DriverFactory;

const OAUTH_MAX_ATTEMPTS: usize = 5;

sql_consts!(
    OAUTH_FIND_Q =
        "SELECT user_id::text FROM oauth_identities WHERE driver_id = $1 AND provider_uid = $2",
    OAUTH_EX_Q =
        "SELECT EXISTS(SELECT 1 FROM oauth_identities WHERE driver_id = $1 AND provider_uid = $2)",
    OAUTH_INS_Q = "INSERT INTO oauth_identities (user_id, driver_id, provider_uid, profile) VALUES ($1,$2,$3,$4)",
    OAUTH_LK_Q = "SELECT user_id::text FROM oauth_identities WHERE (driver_id = $1 AND provider_uid = $2) OR (user_id = $3 AND driver_id = $1) LIMIT 1 FOR UPDATE",
    OAUTH_LIST_Q = "SELECT oi.id::text, oi.user_id::text, oi.driver_id::text, COALESCE(d.name, ''), COALESCE(d.provider, ''), oi.provider_uid, oi.profile, oi.created_at FROM oauth_identities oi LEFT JOIN drivers d ON d.id = oi.driver_id WHERE oi.user_id = $1 ORDER BY oi.created_at DESC",
    OAUTH_DEL_Q = "DELETE FROM oauth_identities WHERE user_id = $1 AND (driver_id = $2 OR id = $2)",
);

err_fns!(
    already_bound => AppError::oauth_already_bound("this third-party identity or provider is already bound"),
    no_uid => AppError::bad_gateway("OAUTH_MISSING_UID", "provider userinfo missing unique user identifier"),
    bad_tkt => AppError::invalid_oauth_ticket("invalid or expired pending bind ticket"),
    tkt_locked => AppError::oauth_bind_locked("too many failed password attempts for this bind ticket"),
    bind_nf => AppError::oauth_bind_not_found("third-party account binding not found"),
);
fn gw_err(c: &'static str) -> impl FnOnce(omi_drivers::DriverError) -> AppError {
    move |e| AppError::bad_gateway(c, e.to_string())
}

pub_dto! {
    pub struct OAuthCallbackOutcome {
        pub status: String,
        #[serde(default, skip_serializing_if = "Option::is_none")] pub user: Option<User>,
        #[serde(default, skip_serializing_if = "String::is_empty")] pub ticket: String,
        pub driver_id: String, pub driver_name: String, pub provider: String,
        #[serde(default, skip_serializing_if = "String::is_empty")] pub return_to: String,
    }
    #[derive(Default)]
    pub struct OAuthCompleteRequest {
        pub ticket: String, pub action: String,
        #[serde(default)] pub username: String, #[serde(default)] pub email: String,
        #[serde(default)] pub account: String, #[serde(default)] pub password: String,
    }
}
priv_struct! {
    #[derive(Debug, Clone)] struct OAuthState { driver_id: String, mode: String, user_id: String, code_verifier: String, return_to: String, callback_url: String, locked_type: Option<String> }
    #[derive(Debug, Clone)] struct PendingTicket { driver_id: String, profile: UserProfile, expires_at: Ts, failed_attempts: usize }
    pub struct OAuthService { pool: PgPool, drivers: Arc<DriverFactory>, auth_svc: Arc<AuthService>, states: Cache<String, OAuthState>, tickets: Cache<String, PendingTicket> }
}
impl_opaque_debug!(OAuthService);

impl OAuthService {
    pub fn with_driver_factory(
        pool: PgPool,
        drivers: Arc<DriverFactory>,
        auth_svc: Arc<AuthService>,
    ) -> Self {
        Self {
            pool,
            drivers,
            auth_svc,
            states: ttl_cache(10_000, 600),
            tickets: expiry_cache(4096, |t: &PendingTicket| t.expires_at),
        }
    }

    fn put_ticket(&self, key: String, t: PendingTicket) {
        ret_if!(t.expires_at <= Utc::now() || t.failed_attempts >= OAUTH_MAX_ATTEMPTS);
        self.tickets.insert(key, t);
    }

    #[cfg(any(test, feature = "test-utils"))]
    #[doc(hidden)]
    pub fn seed_pending_ticket_for_test(
        &self,
        tkt: &str,
        did: &str,
        puid: &str,
        email: &str,
        un: &str,
    ) {
        let profile = UserProfile {
            provider_uid: puid.into(),
            email: email.into(),
            username: un.into(),
            nickname: un.into(),
            ..Default::default()
        };
        self.put_ticket(
            tkt.into(),
            PendingTicket {
                driver_id: did.into(),
                expires_at: Utc::now() + Duration::minutes(30),
                failed_attempts: 0,
                profile,
            },
        );
    }

    pub async fn start_redirect(
        &self,
        did: &str,
        mode: &str,
        uid: &str,
        ret: &str,
        cb: &str,
    ) -> Res<(String, String)> {
        self.start_redirect_with_type(did, mode, uid, ret, cb, None)
            .await
    }

    pub async fn start_redirect_with_type(
        &self,
        did: &str,
        mode: &str,
        uid: &str,
        ret: &str,
        cb: &str,
        login_type: Option<&str>,
    ) -> Res<(String, String)> {
        let m = if mode.trim().eq_ignore_ascii_case("bind") {
            "bind"
        } else {
            "login"
        };
        ensure!(
            m != "bind" || !uid.trim().is_empty(),
            AppError::unauthorized("UNAUTHORIZED", "authenticated user required for bind mode")
        );
        let (prov, rec) = self.drivers.oauth_by_id(did).await?;
        let locked_type = if rec.provider.eq_ignore_ascii_case("rainbow") {
            let allowed = omi_drivers::oauth::rainbow_configured_types(&rec.options);
            let picked = login_type
                .map(|s| s.trim().to_ascii_lowercase())
                .filter(|s| !s.is_empty());
            if let Some(ref p) = picked {
                ensure!(
                    allowed.iter().any(|a| a == p),
                    AppError::bad_request(
                        "INVALID_OAUTH_TYPE",
                        format!("rainbow login type {p:?} is not enabled on this driver")
                    )
                );
            }
            picked.or_else(|| allowed.into_iter().next())
        } else {
            None
        };
        let (state, (ver, chal)) = (crypto::random_hex(24)?, oauth::generate_pkce());
        let url = prov
            .auth_url_with_type(&state, &chal, cb, locked_type.as_deref())
            .await
            .map_err(gw_err("OAUTH_ERROR"))?;
        self.states.insert(
            state.clone(),
            OAuthState {
                driver_id: did.into(),
                mode: m.into(),
                user_id: uid.into(),
                code_verifier: ver,
                return_to: ret.trim().into(),
                callback_url: cb.into(),
                locked_type,
            },
        );
        Ok((url, state))
    }

    pub async fn handle_callback(
        &self,
        sp: &str,
        sc: &str,
        code: &str,
    ) -> Res<OAuthCallbackOutcome> {
        let (sp, sc, code) = (sp.trim(), sc.trim(), code.trim());
        let bad = || AppError::invalid_oauth_state("invalid or expired state parameter");
        ensure!(
            !sp.is_empty()
                && !sc.is_empty()
                && crypto::constant_time_eq(sp.as_bytes(), sc.as_bytes()),
            bad()
        );
        chk(!code.is_empty(), "missing authorization code")?;
        let ent = self.states.remove(sp).ok_or_else(bad)?;
        let (prov, rec) = self.drivers.oauth_by_id(&ent.driver_id).await?;
        let tok = prov
            .exchange_with_type(
                code,
                &ent.code_verifier,
                &ent.callback_url,
                ent.locked_type.as_deref(),
            )
            .await
            .map_err(gw_err("OAUTH_EXCHANGE_ERROR"))?;
        let prof = prov
            .user_info_with_type(&tok, ent.locked_type.as_deref())
            .await
            .map_err(gw_err("OAUTH_USERINFO_ERROR"))?;
        ensure!(!prof.provider_uid.is_empty(), no_uid());
        let mut out = OAuthCallbackOutcome {
            status: String::new(),
            user: None,
            ticket: String::new(),
            driver_id: rec.id.clone(),
            driver_name: rec.name,
            provider: rec.provider,
            return_to: ent.return_to,
        };
        if ent.mode == "bind" {
            self.bind_identity(&ent.user_id, &rec.id, &prof).await?;
            out.status = "bound".into();
            return Ok(out);
        }
        let did = req_u(&rec.id, "driver_id")?;
        if let Some(uid_s) =
            sql!(opt_val self.pool, OAUTH_FIND_Q, did, prof.provider_uid)? as Option<String>
        {
            let user = self.auth_svc.get_user_by_id(&uid_s).await?;
            ensure!(
                user.status == USER_STATUS_ACTIVE,
                AppError::account_frozen()
            );
            if let Ok(u) = Uuid::parse_str(&user.id) {
                sql!(exec self.pool, "UPDATE users SET last_login_at = now(), updated_at = now() WHERE id = $1", u).ok();
            }
            (out.status, out.user) = ("success".into(), Some(user));
            return Ok(out);
        }
        let tkt = crypto::random_hex(24)?;
        self.put_ticket(
            tkt.clone(),
            PendingTicket {
                driver_id: rec.id,
                profile: prof,
                expires_at: Utc::now() + Duration::minutes(30),
                failed_attempts: 0,
            },
        );
        (out.status, out.ticket) = ("pending_bind".into(), tkt);
        Ok(out)
    }

    pub async fn complete_pending_bind(&self, req: OAuthCompleteRequest) -> Res<User> {
        let (key, now) = (req.ticket.trim(), Utc::now());
        ensure!(!key.is_empty(), bad_tkt());
        // CE-A5: atomically check out ticket BEFORE slow Argon2id/DB work.
        let mut pend = self
            .tickets
            .remove(key)
            .filter(|t| t.expires_at > now)
            .ok_or_else(bad_tkt)?;
        ensure!(pend.failed_attempts < OAUTH_MAX_ATTEMPTS, tkt_locked());
        let res = match req.action.trim().to_ascii_lowercase().as_str() {
            "register" => self.complete_register(&req, &pend).await,
            "bind" => self.complete_bind(&req, &mut pend).await,
            _ => Err(verr("action must be 'register' or 'bind'")),
        };
        if let Err(ref e) = res
            && !matches!(e.code.as_str(), "OAUTH_BIND_LOCKED" | "OAUTH_ALREADY_BOUND")
        {
            self.put_ticket(key.into(), pend);
        }
        res
    }

    async fn complete_register(&self, req: &OAuthCompleteRequest, p: &PendingTicket) -> Res<User> {
        let (er, ep) = (
            normalize_target(&req.email),
            normalize_target(&p.profile.email),
        );
        let mut em = str_or(&er, &ep).to_string();
        let ver = p
            .profile
            .raw
            .as_ref()
            .and_then(|m| m.get("email_verified"))
            .and_then(Value::as_bool)
            .unwrap_or(false)
            && !ep.is_empty()
            && em == ep;
        if self.auth_svc.require_email_verify().await && !em.is_empty() && !ver {
            chk(
                er.is_empty(),
                "unverified email cannot be attached while email verification is required",
            )?;
            em.clear();
        }
        self.auth_svc.check_registration_policy(&em).await?;
        let un = str_or(&req.username, &p.profile.username).to_string();
        chk(
            (3..=64).contains(&un.len()),
            "username must be 3..64 characters",
        )?;
        let raw_pw = if req.password.is_empty() {
            crypto::random_hex(24)?
        } else {
            chk(
                req.password.len() >= 8,
                "password must be at least 8 characters",
            )?;
            req.password.clone()
        };
        let (pw_h, did, pj) = (
            crypto::hash_password_async(raw_pw).await?,
            req_u(&p.driver_id, "driver_id")?,
            serde_json::to_value(&p.profile).unwrap_or_else(|_| json!({})),
        );
        let (nick, em_o) = (
            str_or(&p.profile.nickname, &un).to_string(),
            nil_if_empty(&em),
        );
        let (cap, gid) = (
            self.auth_svc.default_user_capacity().await,
            self.auth_svc.default_user_group_id().await,
        );
        let ins_u = format!(
            "INSERT INTO users (username, email, password_hash, role, status, nickname, base_capacity, last_login_at) VALUES ($1,$2,$3,'user',1,$4,$5,now()) RETURNING {USER_SELECT_COLS}"
        );
        try_tx!(self.pool, |tx| {
            ensure!(
                !sql!(val tx, OAUTH_EX_Q, did, p.profile.provider_uid)?,
                already_bound()
            );
            let user = scan_user_row(
                &map_uniq(
                    tx.query_one_raw(&ins_u, &[&un, &em_o, &pw_h, &nick, &cap])
                        .await,
                    |_| AppError::duplicate_account(),
                )?,
                0,
            );
            let uid = req_u(&user.id, "user_id")?;
            assign_group_tx(&tx, uid, gid).await?;
            map_uniq(
                tx.execute_raw(OAUTH_INS_Q, &[&uid, &did, &p.profile.provider_uid, &pj])
                    .await,
                |e| {
                    if pg_constraint_name(e).contains("oauth_identities") {
                        already_bound()
                    } else {
                        AppError::duplicate_account()
                    }
                },
            )?;
            Ok(user)
        })
    }

    async fn complete_bind(&self, req: &OAuthCompleteRequest, p: &mut PendingTicket) -> Res<User> {
        let acct = req.account.trim();
        chk(
            !acct.is_empty() && !req.password.is_empty(),
            "account and password are required to bind",
        )?;
        let user = match self
            .auth_svc
            .login(acct, &req.password, "", "", false)
            .await
        {
            Ok(u) => u,
            Err(e) if e.code == "INVALID_CREDENTIALS" => {
                p.failed_attempts += 1;
                ensure!(p.failed_attempts < OAUTH_MAX_ATTEMPTS, tkt_locked());
                return Err(e);
            }
            Err(e) => return Err(e),
        };
        self.bind_identity(&user.id, &p.driver_id, &p.profile)
            .await?;
        Ok(user)
    }

    pub async fn bind_identity(&self, uid: &str, did: &str, prof: &UserProfile) -> Res {
        ensure!(!prof.provider_uid.is_empty(), no_uid());
        let (uid, did, pj) = (
            req_u(uid, "user_id")?,
            req_u(did, "driver_id")?,
            serde_json::to_value(prof).unwrap_or_else(|_| json!({})),
        );
        try_tx!(self.pool, |tx| {
            ensure!(
                sql!(opt tx, OAUTH_LK_Q, did, prof.provider_uid, uid)?.is_none(),
                already_bound()
            );
            map_uniq(
                tx.execute_raw(OAUTH_INS_Q, &[&uid, &did, &prof.provider_uid, &pj])
                    .await,
                |_| already_bound(),
            )?;
            Ok(())
        })
    }

    pub async fn list_user_binds(&self, uid_s: &str) -> Res<Vec<OAuthIdentity>> {
        sql!(map self.pool, |r| from_row!(OAuthIdentity, r, 0; id, user_id, driver_id, driver_name, provider, provider_uid, profile, created_at), OAUTH_LIST_Q, req_u(uid_s, "user_id")?)
    }
    pub async fn unbind(&self, uid_s: &str, tid_s: &str) -> Res {
        sql!(exec_req self.pool, bind_nf, OAUTH_DEL_Q, req_u(uid_s, "user_id")?, req_u(tid_s, "driver_or_identity_id")?)
    }
}
