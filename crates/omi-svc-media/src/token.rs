use omi_core::model::PersonalAccessToken;

use sha2::{Digest as _, Sha256};

use crate::auth::AuthService;
use crate::common::*;

const PAT_COLS: &str = "id::text, user_id::text, name, last_used_at, expires_at, created_at";

priv_struct! { pub struct TokenService { pool: PgPool, auth_svc: Option<Arc<AuthService>> } }
impl_opaque_debug!(TokenService);

impl TokenService {
    pub fn with_auth_service(pool: PgPool, auth_svc: Arc<AuthService>) -> Self {
        Self {
            pool,
            auth_svc: Some(auth_svc),
        }
    }

    pub fn has_ability(abilities: &[String], required: &str) -> bool {
        let req = required.trim();
        ret_if!(req.is_empty(), false);
        let scope = req.find(':').filter(|&i| i > 0).map(|i| &req[..=i]);
        abilities.iter().any(|ab| {
            let a = ab.trim();
            a == "*" || a == req || a.strip_suffix('*').is_some_and(|p| scope == Some(p))
        })
    }

    pub async fn list(&self, uid_s: &str) -> Res<Vec<PersonalAccessToken>> {
        let q = format!(
            "SELECT {PAT_COLS}, abilities FROM personal_access_tokens WHERE user_id = $1 ORDER BY created_at DESC"
        );
        sql!(map self.pool, |r| from_row!(PersonalAccessToken, r, 0; id, user_id, name, last_used_at, expires_at, created_at; token_hash: String::new(), abilities: decode_string_slice_value(&r.get::<_, Value>(6))), &q, req_u(uid_s, "user_id")?)
    }

    pub async fn create(
        &self,
        uid_s: &str,
        name: &str,
        abilities: &[String],
        exp: Option<Ts>,
    ) -> Res<(PersonalAccessToken, String)> {
        let (uid, cname, clean) = (
            req_u(uid_s, "user_id")?,
            str_or(name, "API Token"),
            dedup_clean_ids(abilities),
        );
        ensure!(
            !clean.is_empty(),
            AppError::invalid_abilities("at least one explicit ability is required")
        );
        let (ab_j, plain) = (
            serde_json::to_value(&clean).map_err(json_err)?,
            format!("omi_{}", crypto::random_hex(24)?),
        );
        let q = format!(
            "INSERT INTO personal_access_tokens (user_id, name, token_hash, abilities, expires_at) VALUES ($1,$2,$3,$4,$5) RETURNING {PAT_COLS}"
        );
        let digest: [u8; 32] = Sha256::digest(plain.as_bytes()).into();
        let r = sql!(one self.pool, &q, uid, cname, hex::encode(digest), ab_j, exp)?;
        if let Some(ref auth) = self.auth_svc {
            auth.clear_pat_neg(&digest);
        }
        Ok((
            from_row!(PersonalAccessToken, &r, 0; id, user_id, name, last_used_at, expires_at, created_at; token_hash: String::new(), abilities: clean),
            plain,
        ))
    }

    pub async fn delete(&self, uid_s: &str, tid_s: &str) -> Res {
        sql!(exec_req self.pool, AppError::token_not_found, "DELETE FROM personal_access_tokens WHERE id = $1 AND user_id = $2", req_u(tid_s, "token_id")?, req_u(uid_s, "user_id")?)?;
        if let Some(ref auth) = self.auth_svc {
            auth.invalidate_user_pats(uid_s).await;
        }
        Ok(())
    }
}
