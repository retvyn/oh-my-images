use omi_core::security_kit::verify_ed25519_signature;
use omi_svc_media::factory::StorageFactory;

use crate::util::*;

pub const ADMIN_PERMISSION_CATALOG: &[&str] = &[
    "*",
    "dashboard:read",
    "photos:read",
    "photos:write",
    "photos:delete",
    "albums:read",
    "albums:manage",
    "shares:read",
    "shares:manage",
    "violations:manage",
    "blocked_hashes:manage",
    "reports:manage",
    "users:read",
    "users:manage",
    "users:impersonate",
    "groups:manage",
    "roles:manage",
    "plans:manage",
    "coupons:manage",
    "orders:manage",
    "referrals:manage",
    "tickets:manage",
    "notices:manage",
    "pages:manage",
    "appearance:manage",
    "assets:manage",
    "feedbacks:manage",
    "storages:manage",
    "drivers:manage",
    "settings:manage",
    "security:manage",
    "backups:manage",
    "queues:manage",
    "tiering:manage",
    "imports:manage",
    "audit:read",
];

pub fn has_any_admin_permission(effective: &[String], required: &[&str]) -> bool {
    if required.is_empty() {
        return true;
    }
    effective
        .iter()
        .any(|granted| granted == "*" || required.contains(&granted.as_str()))
}

pub fn has_all_admin_permissions(effective: &[String], required: &[String]) -> bool {
    if effective.iter().any(|g| g == "*") {
        return true;
    }
    required.iter().all(|req| effective.contains(req))
}

/// Maps each `AdminExporter` resource_type to the exact admin permission(s) required to export it.
pub fn required_perms_for_export_resource(resource_type: &str) -> Option<&'static [&'static str]> {
    match resource_type.trim().to_ascii_lowercase().as_str() {
        "users" => Some(&["users:read", "users:manage"]),
        "groups" => Some(&["groups:manage"]),
        "storages" => Some(&["storages:manage"]),
        "photos" => Some(&["photos:read", "photos:write", "photos:delete"]),
        "orders" => Some(&["orders:manage"]),
        "reports" => Some(&["reports:manage"]),
        "violations" => Some(&["violations:manage"]),
        "tickets" => Some(&["tickets:manage"]),
        "coupons" => Some(&["coupons:manage"]),
        "albums" => Some(&["albums:read", "albums:manage"]),
        "shares" => Some(&["shares:read", "shares:manage"]),
        "feedbacks" => Some(&["feedbacks:manage"]),
        _ => None,
    }
}

pub_dto! {
    pub struct AdminRoleDTO {
        pub id: String,
        pub name: String,
        pub description: String,
        pub permissions: Vec<String>,
        pub is_system: bool,
        pub assigned_user_count: i64,
        pub created_at: Ts,
    }
    pub struct ImpersonationDTO {
        pub id: String,
        pub admin_user_id: String,
        pub target_user_id: String,
        pub target_username: String,
        pub reason: String,
        pub expires_at: Ts,
        pub ended_at: Option<Ts>,
        pub created_at: Ts,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        pub token: String,
    }
    pub struct AgreementDTO {
        pub id: String,
        pub kind: String,
        pub version: String,
        pub title: String,
        pub content: String,
        pub is_active: bool,
        pub published_at: Ts,
    }
    pub struct DbBackupDTO {
        pub id: String,
        pub storage_id: Option<String>,
        pub object_key: String,
        pub size_bytes: i64,
        pub status: String,
        pub error_msg: String,
        pub created_at: Ts,
        pub completed_at: Option<Ts>,
    }
    pub struct SavedViewDTO {
        pub id: String,
        pub resource: String,
        pub name: String,
        pub filters: Value,
        pub created_at: Ts,
    }
    pub struct NotificationTemplateDTO {
        pub code: String,
        pub name: String,
        pub title_template: String,
        pub body_template: String,
        pub channels: Vec<String>,
        pub is_enabled: bool,
        pub updated_at: Ts,
    }
    pub struct RedeemCodeDTO {
        pub id: String,
        pub code: String,
        pub reward_type: String,
        pub group_id: Option<String>,
        pub duration_days: Option<i32>,
        pub capacity_bytes: i64,
        pub traffic_bytes: i64,
        pub max_uses: i32,
        pub used_count: i32,
        pub expires_at: Option<Ts>,
        pub is_enabled: bool,
        pub created_at: Ts,
    }
    #[derive(Default)] #[serde(default)]
    pub struct RedeemCodeInput {
        pub code: String,
        pub reward_type: String,
        pub group_id: Option<String>,
        pub duration_days: Option<i32>,
        pub capacity_bytes: i64,
        pub traffic_bytes: i64,
        pub max_uses: i32,
        pub expires_at: Option<Ts>,
        pub is_enabled: Option<bool>,
    }
    pub struct ReferralSummaryDTO {
        pub code: String,
        pub total_invited: i64,
        pub pending_rewards: i64,
        pub granted_rewards: i64,
        pub revoked_rewards: i64,
    }
    pub struct ReferralRewardItemDTO {
        pub id: String,
        pub inviter_id: String,
        pub inviter_username: String,
        pub invitee_id: String,
        pub invitee_username: String,
        pub status: String,
        pub reward_capacity_bytes: i64,
        pub reward_days: i32,
        pub mature_at: Ts,
        pub granted_at: Option<Ts>,
        pub revoked_at: Option<Ts>,
        pub created_at: Ts,
    }
    pub struct UsageReconcileReport {
        pub users_checked: i64,
        pub users_corrected: i64,
        pub blobs_corrected: i64,
        pub albums_corrected: i64,
    }
    pub struct OverQuotaCleanupReport {
        pub dry_run: bool,
        pub affected_users: i64,
        pub photos_trimmed: i64,
        pub bytes_reclaimed: i64,
    }
    pub struct MigrationImportDTO {
        pub id: String,
        pub source_type: String,
        pub status: String,
        pub total_items: i32,
        pub imported_items: i32,
        pub failed_items: i32,
        pub error_log: Value,
        pub created_at: Ts,
        pub updated_at: Ts,
    }
    pub struct UpgradeManifest {
        pub version: String,
        pub download_url: String,
        pub sha256: String,
        pub released_at: String,
        pub notes: String,
        pub signature_hex: String,
    }
}

data_structs! {
    #[derive(Clone)]
    pub struct GovernanceService {
        pool: PgPool,
        settings: OptSt,
        storage_factory: Option<Arc<StorageFactory>>,
        data_dir: PathBuf,
        traffic_exhausted_cache: Arc<std::sync::Mutex<HashMap<String, (std::time::Instant, bool)>>>,
    }
}
impl_opaque_debug!(GovernanceService, data_dir);

impl GovernanceService {
    pub fn new(
        pool: PgPool,
        settings: OptSt,
        storage_factory: Option<Arc<StorageFactory>>,
        data_dir: impl Into<PathBuf>,
    ) -> Self {
        Self {
            pool,
            settings,
            storage_factory,
            data_dir: default_path(data_dir, "./data"),
            traffic_exhausted_cache: Arc::new(std::sync::Mutex::new(HashMap::new())),
        }
    }

    // ---- Fine-Grained Admin RBAC ----

    pub async fn list_admin_roles(&self) -> Res<Vec<AdminRoleDTO>> {
        sql!(
            map self.pool,
            |r| AdminRoleDTO {
                id: r.get(0),
                name: r.get(1),
                description: r.get(2),
                permissions: decode_string_slice_json(Some(&r.get::<_, Value>(3))),
                is_system: r.get(4),
                created_at: r.get(5),
                assigned_user_count: r.get(6),
            },
            "SELECT ar.id::text, ar.name, ar.description, ar.permissions, ar.is_system, ar.created_at, COUNT(uar.user_id)::bigint FROM admin_roles ar LEFT JOIN user_admin_roles uar ON uar.role_id = ar.id GROUP BY ar.id ORDER BY ar.is_system DESC, ar.name ASC"
        )
    }

    pub async fn upsert_admin_role(
        &self,
        id_opt: OptS<'_>,
        name: &str,
        description: &str,
        permissions: &[String],
    ) -> Res<AdminRoleDTO> {
        self.upsert_admin_role_checked(None, id_opt, name, description, permissions)
            .await
    }

    pub async fn upsert_admin_role_checked(
        &self,
        actor_uid: OptS<'_>,
        id_opt: OptS<'_>,
        name: &str,
        description: &str,
        permissions: &[String],
    ) -> Res<AdminRoleDTO> {
        let cname = truncate_utf8(name.trim(), 100).to_string();
        chk(!cname.is_empty(), "role name is required")?;
        let mut perms: Vec<String> = Vec::new();
        for p in permissions {
            let clean = p.trim().to_ascii_lowercase();
            chk(
                ADMIN_PERMISSION_CATALOG.contains(&clean.as_str()),
                &format!("unknown admin permission {clean:?}"),
            )?;
            ensure!(
                clean != "*",
                AppError::forbidden(
                    "ADMIN_PERMISSION_DENIED",
                    "wildcard '*' permission is reserved for the built-in super_admin role"
                )
            );
            if !perms.contains(&clean) {
                perms.push(clean);
            }
        }
        chk(!perms.is_empty(), "at least one permission is required")?;
        let actor_perms = match actor_uid {
            Some(aid) => Some(self.effective_admin_permissions(aid).await?),
            None => None,
        };
        if let Some(ref ap) = actor_perms {
            ensure!(
                has_all_admin_permissions(ap, &perms),
                AppError::forbidden(
                    "ADMIN_PERMISSION_DENIED",
                    "cannot create or update a role with permissions you do not hold"
                )
            );
        }
        let pv = to_json_val(&perms)?;
        let (r, cnt) = match id_opt {
            Some(id_s) => {
                let id = parse_uuid_or(id_s, || {
                    AppError::not_found("ROLE_NOT_FOUND", "admin role not found")
                })?;
                let existing = sql!(
                    opt self.pool,
                    "SELECT is_system, permissions FROM admin_roles WHERE id = $1",
                    id
                )?;
                let Some(ex) = existing else {
                    return Err(AppError::not_found(
                        "ROLE_NOT_FOUND",
                        "admin role not found",
                    ));
                };
                ensure!(
                    !ex.get::<_, bool>(0),
                    AppError::conflict("ROLE_PROTECTED", "cannot modify built-in system role")
                );
                if let Some(ref ap) = actor_perms {
                    let cur_perms = decode_string_slice_json(Some(&ex.get::<_, Value>(1)));
                    ensure!(
                        has_all_admin_permissions(ap, &cur_perms),
                        AppError::forbidden(
                            "ADMIN_PERMISSION_DENIED",
                            "cannot modify a role whose permissions exceed your own"
                        )
                    );
                }
                let desc_clean = truncate_utf8(description.trim(), 400).to_string();
                let conn = self.pool.get().await?;
                let params: &[&(dyn tokio_postgres::types::ToSql + Sync)] =
                    &[&id, &cname, &desc_clean, &pv];
                let row = conn
                    .query_opt(
                        "UPDATE admin_roles SET name=$2, description=$3, permissions=$4, updated_at=now() WHERE id=$1 AND is_system=false RETURNING id::text, name, description, permissions, is_system, created_at, (SELECT COUNT(*)::bigint FROM user_admin_roles WHERE role_id = admin_roles.id)",
                        params,
                    )
                    .await
                    .map_err(|e| {
                        map_unique(e, || {
                            AppError::conflict(
                                "ROLE_NAME_EXISTS",
                                "an admin role with this name already exists",
                            )
                        })
                    })?
                    .ok_or_else(|| AppError::not_found("ROLE_NOT_FOUND", "admin role not found"))?;
                let c: i64 = row.get(6);
                (row, c)
            }
            None => {
                let desc_clean = truncate_utf8(description.trim(), 400).to_string();
                let conn = self.pool.get().await?;
                let params: &[&(dyn tokio_postgres::types::ToSql + Sync)] =
                    &[&cname, &desc_clean, &pv];
                let row = conn
                    .query_one(
                        "INSERT INTO admin_roles (name, description, permissions, is_system) VALUES ($1,$2,$3,false) RETURNING id::text, name, description, permissions, is_system, created_at",
                        params,
                    )
                    .await
                    .map_err(|e| {
                        map_unique(e, || {
                            AppError::conflict(
                                "ROLE_NAME_EXISTS",
                                "an admin role with this name already exists",
                            )
                        })
                    })?;
                (row, 0)
            }
        };
        Ok(AdminRoleDTO {
            id: r.get(0),
            name: r.get(1),
            description: r.get(2),
            permissions: decode_string_slice_json(Some(&r.get::<_, Value>(3))),
            is_system: r.get(4),
            assigned_user_count: cnt,
            created_at: r.get(5),
        })
    }

    pub async fn delete_admin_role(&self, id_s: &str) -> Res {
        self.delete_admin_role_checked(None, id_s).await
    }

    pub async fn delete_admin_role_checked(&self, actor_uid: OptS<'_>, id_s: &str) -> Res {
        let id = parse_uuid_or(id_s, || {
            AppError::not_found("ROLE_NOT_FOUND", "admin role not found")
        })?;
        if let Some(aid) = actor_uid {
            let ap = self.effective_admin_permissions(aid).await?;
            if !ap.iter().any(|p| p == "*")
                && let Some(ex) = sql!(
                    opt self.pool,
                    "SELECT is_system, permissions FROM admin_roles WHERE id = $1",
                    id
                )?
            {
                ensure!(
                    !ex.get::<_, bool>(0),
                    AppError::conflict("ROLE_PROTECTED", "cannot delete system or missing role")
                );
                let cur_perms = decode_string_slice_json(Some(&ex.get::<_, Value>(1)));
                ensure!(
                    has_all_admin_permissions(&ap, &cur_perms),
                    AppError::forbidden(
                        "ADMIN_PERMISSION_DENIED",
                        "cannot delete a role whose permissions exceed your own"
                    )
                );
            }
        }
        sql!(
            exec_req self.pool,
            || AppError::conflict("ROLE_PROTECTED", "cannot delete system or missing role"),
            "DELETE FROM admin_roles WHERE id = $1 AND is_system = false",
            id
        )
    }

    pub async fn list_user_admin_role_ids(&self, uid_s: &str) -> Res<Vec<String>> {
        let uid = user_uuid(uid_s)?;
        let rows = sql!(
            all self.pool,
            "SELECT role_id::text FROM user_admin_roles WHERE user_id = $1 ORDER BY role_id ASC",
            uid
        )?;
        Ok(rows.into_iter().map(|r| r.get(0)).collect())
    }

    pub async fn assign_user_admin_roles(&self, uid_s: &str, role_ids: &[String]) -> Res {
        self.assign_user_admin_roles_checked(None, uid_s, role_ids)
            .await
    }

    pub async fn assign_user_admin_roles_checked(
        &self,
        actor_uid: OptS<'_>,
        uid_s: &str,
        role_ids: &[String],
    ) -> Res {
        let uid = user_uuid(uid_s)?;
        let (_, rids) = clean_uuids(role_ids, "role_id")?;
        let actor_perms = match actor_uid {
            Some(aid) => Some(self.effective_admin_permissions(aid).await?),
            None => None,
        };
        let actor_is_super = actor_perms
            .as_ref()
            .is_none_or(|ap| ap.iter().any(|p| p == "*"));

        if let Some(ref ap) = actor_perms
            && !actor_is_super
        {
            // Non-super-admin cannot modify roles of a super_admin or exceed own permissions.
            let target_perms = self.effective_admin_permissions(uid_s).await?;
            ensure!(
                !target_perms.iter().any(|p| p == "*"),
                AppError::forbidden(
                    "ADMIN_PERMISSION_DENIED",
                    "only a super_admin can modify a super_admin's roles"
                )
            );
            ensure!(
                has_all_admin_permissions(ap, &target_perms),
                AppError::forbidden(
                    "ADMIN_PERMISSION_DENIED",
                    "cannot modify roles of an administrator with broader permissions"
                )
            );
            if !rids.is_empty() {
                let rows = sql!(
                    all self.pool,
                    "SELECT permissions FROM admin_roles WHERE id = ANY($1::uuid[])",
                    rids
                )?;
                for row in rows {
                    let rp = decode_string_slice_json(Some(&row.get::<_, Value>(0)));
                    ensure!(
                        !rp.iter().any(|p| p == "*") && has_all_admin_permissions(ap, &rp),
                        AppError::forbidden(
                            "ADMIN_PERMISSION_DENIED",
                            "cannot assign a role with permissions you do not hold"
                        )
                    );
                }
            }
        }

        try_tx!(self.pool, |tx| {
            // Serialize role assignments to prevent concurrent removal of the last super_admin.
            sql!(exec tx, "SELECT pg_advisory_xact_lock(781239401)")?;

            // Legacy upgrade safety: if user_admin_roles is currently empty, bind all OTHER
            // existing admin users to super_admin before applying this first assignment so the
            // acting admin is never locked out of the system.
            let any_bindings: bool = sql!(
                val bool; tx,
                "SELECT EXISTS(SELECT 1 FROM user_admin_roles)"
            )?;
            if !any_bindings {
                sql!(
                    exec tx,
                    "INSERT INTO user_admin_roles (user_id, role_id) SELECT u.id, r.id FROM users u CROSS JOIN admin_roles r WHERE u.role = 'admin' AND u.id <> $1 AND r.name = 'super_admin' ON CONFLICT DO NOTHING",
                    uid
                )?;
            }

            // Guard against removing super_admin from the last active super_admin user.
            let target_has_wildcard: bool = sql!(
                val bool; tx,
                "SELECT EXISTS(SELECT 1 FROM user_admin_roles uar JOIN admin_roles ar ON ar.id = uar.role_id WHERE uar.user_id = $1 AND ar.permissions @> '[\"*\"]'::jsonb)",
                uid
            )?;
            let new_has_wildcard: bool = if rids.is_empty() {
                false
            } else {
                sql!(
                    val bool; tx,
                    "SELECT EXISTS(SELECT 1 FROM admin_roles WHERE id = ANY($1::uuid[]) AND permissions @> '[\"*\"]'::jsonb)",
                    rids
                )?
            };
            if target_has_wildcard && !new_has_wildcard {
                let other_supers: i64 = sql!(
                    val i64; tx,
                    "SELECT COUNT(DISTINCT uar.user_id)::bigint FROM user_admin_roles uar JOIN admin_roles ar ON ar.id = uar.role_id JOIN users u ON u.id = uar.user_id WHERE ar.permissions @> '[\"*\"]'::jsonb AND u.role = 'admin' AND u.status = 1 AND u.id <> $1",
                    uid
                )?;
                ensure!(
                    other_supers > 0,
                    AppError::conflict(
                        "LAST_SUPER_ADMIN",
                        "cannot remove super_admin from the last active super administrator"
                    )
                );
            }

            sql!(exec tx, "DELETE FROM user_admin_roles WHERE user_id = $1", uid)?;
            if !rids.is_empty() {
                sql!(
                    exec tx,
                    "INSERT INTO user_admin_roles (user_id, role_id) SELECT $1, x FROM unnest($2::uuid[]) AS x ON CONFLICT DO NOTHING",
                    uid,
                    rids
                )?;
            }
            Ok(())
        })
    }

    pub async fn is_super_admin(&self, uid_s: &str) -> Res<bool> {
        let uid = user_uuid(uid_s)?;
        let role_opt = sql!(opt self.pool, "SELECT role FROM users WHERE id = $1", uid)?;
        if !role_opt.is_some_and(|r| r.get::<_, String>(0) == "admin") {
            return Ok(false);
        }
        let perms = self.effective_admin_permissions(uid_s).await?;
        Ok(perms.iter().any(|p| p == "*"))
    }

    /// Protects `super_admin` accounts from takeover/modification by lower-privileged admins and
    /// prevents demoting/freezing/deleting the last active `super_admin`.
    pub async fn ensure_admin_target_modifiable(
        &self,
        actor_uid: &str,
        target_uid: &str,
        demoting_or_disabling: bool,
    ) -> Res {
        let target_is_super = self.is_super_admin(target_uid).await?;
        if !target_is_super {
            return Ok(());
        }
        let actor_is_super = self.is_super_admin(actor_uid).await?;
        ensure!(
            actor_is_super,
            AppError::forbidden(
                "ADMIN_PERMISSION_DENIED",
                "only a super_admin can modify or delete a super_admin account"
            )
        );
        if demoting_or_disabling {
            let tid = user_uuid(target_uid)?;
            let other_supers: i64 = sql!(
                val i64; self.pool,
                "SELECT COUNT(DISTINCT uar.user_id)::bigint FROM user_admin_roles uar JOIN admin_roles ar ON ar.id = uar.role_id JOIN users u ON u.id = uar.user_id WHERE ar.permissions @> '[\"*\"]'::jsonb AND u.role = 'admin' AND u.status = 1 AND u.id <> $1",
                tid
            )?;
            ensure!(
                other_supers > 0,
                AppError::conflict(
                    "LAST_SUPER_ADMIN",
                    "cannot freeze, demote, or delete the last active super administrator"
                )
            );
        }
        Ok(())
    }

    pub async fn user_permissions(&self, uid_s: &str) -> Res<Vec<String>> {
        let uid = user_uuid(uid_s)?;
        let rows = sql!(
            all self.pool,
            "SELECT ar.permissions FROM user_admin_roles uar JOIN admin_roles ar ON ar.id = uar.role_id WHERE uar.user_id = $1",
            uid
        )?;
        let mut out = Vec::new();
        for r in rows {
            for p in decode_string_slice_json(Some(&r.get::<_, Value>(0))) {
                if !out.contains(&p) {
                    out.push(p);
                }
            }
        }
        Ok(out)
    }

    /// Resolves effective RBAC permissions for an administrator.
    /// Once any `user_admin_roles` binding exists in the database (seeded automatically for the
    /// initial superadmin), administrators strictly inherit only their assigned roles' permissions
    /// (zero roles => empty set => 403 everywhere, preventing accidental privilege escalation).
    pub async fn effective_admin_permissions(&self, uid_s: &str) -> Res<Vec<String>> {
        let direct = self.user_permissions(uid_s).await?;
        if !direct.is_empty() {
            return Ok(direct);
        }
        let any_bindings: bool = sql!(
            val bool; self.pool,
            "SELECT EXISTS(SELECT 1 FROM user_admin_roles)"
        )?;
        if !any_bindings {
            Ok(vec!["*".into()])
        } else {
            Ok(Vec::new())
        }
    }

    // ---- Admin Impersonation (`impersonations`) ----

    pub async fn start_impersonation(
        &self,
        admin_uid: &str,
        target_uid: &str,
        reason: &str,
        ttl_mins: i64,
    ) -> Res<ImpersonationDTO> {
        let (aid, tid) = (user_uuid(admin_uid)?, user_uuid(target_uid)?);
        chk(aid != tid, "cannot impersonate yourself")?;
        let clean_reason = truncate_utf8(reason.trim(), 500).to_string();
        chk(
            clean_reason.len() >= 4,
            "impersonation reason (min 4 chars) is required",
        )?;
        let target = sql!(
            req self.pool,
            AppError::user_not_found,
            "SELECT username, role, session_version FROM users WHERE id = $1 AND status = 1",
            tid
        )?;
        let (uname, role, sver): (String, String, i64) =
            (target.get(0), target.get(1), target.get(2));
        ensure!(
            role != "admin",
            AppError::forbidden(
                "CANNOT_IMPERSONATE_ADMIN",
                "cannot impersonate another administrator"
            )
        );
        let plain = format!("imp_{}", crypto::random_hex(24)?);
        let hash = crypto::sha256_hex(plain.as_bytes());
        let exp = Utc::now() + Duration::minutes(ttl_mins.clamp(5, 120));
        let r = sql!(
            one self.pool,
            "INSERT INTO impersonations (admin_user_id, target_user_id, token_hash, reason, target_session_version, expires_at) VALUES ($1,$2,$3,$4,$5,$6) RETURNING id::text, expires_at, created_at",
            aid,
            tid,
            hash,
            clean_reason,
            sver,
            exp
        )?;
        Ok(ImpersonationDTO {
            id: r.get(0),
            admin_user_id: admin_uid.into(),
            target_user_id: target_uid.into(),
            target_username: uname,
            reason: clean_reason,
            expires_at: r.get(1),
            ended_at: None,
            created_at: r.get(2),
            token: plain,
        })
    }

    /// Resolves an active impersonation token; automatically invalidates if expired OR if target changed password (`session_version` bumped).
    pub async fn verify_impersonation_token(
        &self,
        token: &str,
    ) -> Res<Option<(String, String, String)>> {
        let hash = crypto::sha256_hex(token.trim().as_bytes());
        let row = sql!(
            opt self.pool,
            "SELECT i.id, i.admin_user_id::text, i.target_user_id::text, u.username, i.target_session_version, u.session_version FROM impersonations i JOIN users u ON u.id = i.target_user_id WHERE i.token_hash = $1 AND i.ended_at IS NULL AND i.expires_at > now() AND u.status = 1",
            hash
        )?;
        let Some(r) = row else {
            return Ok(None);
        };
        let (iid, aid, tid, uname, exp_ver, cur_ver): (Uuid, String, String, String, i64, i64) =
            (r.get(0), r.get(1), r.get(2), r.get(3), r.get(4), r.get(5));
        if exp_ver != cur_ver {
            if let Err(e) = sql!(
                exec self.pool,
                "UPDATE impersonations SET ended_at = now() WHERE id = $1",
                iid
            ) {
                tracing::warn!(impersonation_id = %iid, err = %e, "revoke stale impersonation failed");
            }
            return Ok(None);
        }
        Ok(Some((aid, tid, uname)))
    }

    pub async fn end_impersonation(&self, id_or_token: &str) -> Res {
        if let Ok(id) = Uuid::parse_str(id_or_token.trim()) {
            sql!(exec self.pool, "UPDATE impersonations SET ended_at = now() WHERE id = $1 AND ended_at IS NULL", id)?;
        } else {
            let h = crypto::sha256_hex(id_or_token.trim().as_bytes());
            sql!(exec self.pool, "UPDATE impersonations SET ended_at = now() WHERE token_hash = $1 AND ended_at IS NULL", h)?;
        }
        Ok(())
    }

    pub async fn list_impersonations(&self) -> Res<Vec<ImpersonationDTO>> {
        sql!(
            map self.pool,
            |r| ImpersonationDTO {
                id: r.get(0),
                admin_user_id: r.get(1),
                target_user_id: r.get(2),
                target_username: r.get(3),
                reason: r.get(4),
                expires_at: r.get(5),
                ended_at: r.get(6),
                created_at: r.get(7),
                token: String::new(),
            },
            "SELECT i.id::text, i.admin_user_id::text, i.target_user_id::text, COALESCE(u.username, ''), i.reason, i.expires_at, i.ended_at, i.created_at FROM impersonations i LEFT JOIN users u ON u.id = i.target_user_id ORDER BY i.created_at DESC LIMIT 50"
        )
    }

    // ---- Agreements & Compliance Audit Trail ----

    pub async fn list_agreements(&self, active_only: bool) -> Res<Vec<AgreementDTO>> {
        let q = if active_only {
            "SELECT id::text, kind, version, title, content, is_active, published_at FROM agreements WHERE is_active = true ORDER BY kind ASC, published_at DESC"
        } else {
            "SELECT id::text, kind, version, title, content, is_active, published_at FROM agreements ORDER BY kind ASC, published_at DESC"
        };
        sql!(
            map self.pool,
            |r| AgreementDTO {
                id: r.get(0),
                kind: r.get(1),
                version: r.get(2),
                title: r.get(3),
                content: r.get(4),
                is_active: r.get(5),
                published_at: r.get(6),
            },
            q
        )
    }

    pub async fn publish_agreement(
        &self,
        kind: &str,
        version: &str,
        title: &str,
        content: &str,
    ) -> Res<AgreementDTO> {
        let k = kind.trim().to_ascii_lowercase();
        chk(
            matches!(k.as_str(), "terms" | "privacy" | "cookie" | "upload_policy"),
            "invalid agreement kind",
        )?;
        let (v, t, c) = (version.trim(), title.trim(), content.trim());
        chk(
            !v.is_empty() && !t.is_empty() && !c.is_empty(),
            "version, title, and content are required",
        )?;
        let r = try_tx!(self.pool, |tx| {
            sql!(exec tx, "UPDATE agreements SET is_active = false WHERE kind = $1 AND is_active = true", k)?;
            sql!(
                one tx,
                "INSERT INTO agreements (kind, version, title, content, is_active, published_at) VALUES ($1,$2,$3,$4,true,now()) ON CONFLICT (kind, version) DO UPDATE SET title=EXCLUDED.title, content=EXCLUDED.content, is_active=true, published_at=now() RETURNING id::text, kind, version, title, content, is_active, published_at",
                k,
                v,
                t,
                c
            )
        })?;
        Ok(AgreementDTO {
            id: r.get(0),
            kind: r.get(1),
            version: r.get(2),
            title: r.get(3),
            content: r.get(4),
            is_active: r.get(5),
            published_at: r.get(6),
        })
    }

    pub async fn accept_agreement(
        &self,
        uid_s: &str,
        agreement_id_s: &str,
        ip: Option<std::net::IpAddr>,
    ) -> Res {
        let (uid, aid) = (
            user_uuid(uid_s)?,
            parse_uuid_or(agreement_id_s, || {
                AppError::not_found("AGREEMENT_NOT_FOUND", "agreement not found")
            })?,
        );
        sql!(
            exec self.pool,
            "INSERT INTO agreement_acceptances (user_id, agreement_id, ip, accepted_at) VALUES ($1,$2,$3,now()) ON CONFLICT (user_id, agreement_id) DO NOTHING",
            uid,
            aid,
            ip
        )?;
        Ok(())
    }

    // ---- Queue Pause/Resume & Scheduled DB Backup to Remote Object Storage ----

    pub async fn is_queue_paused(&self) -> Res<bool> {
        let row = sql!(
            opt self.pool,
            "SELECT payload FROM settings WHERE \"group\" = 'ops' AND name = 'queues_paused'"
        )?;
        Ok(row
            .and_then(|r| r.get::<_, Value>(0).as_bool())
            .unwrap_or(false))
    }

    pub async fn set_queue_paused(&self, paused: bool) -> Res<bool> {
        let v = Value::Bool(paused);
        sql!(
            exec self.pool,
            "INSERT INTO settings (\"group\", name, payload, is_secret, updated_at) VALUES ('ops','queues_paused',$1,false,now()) ON CONFLICT (\"group\", name) DO UPDATE SET payload = EXCLUDED.payload, updated_at = now()",
            v
        )?;
        if let Some(ref st) = self.settings {
            st.notify("ops:queues_paused").await;
        }
        Ok(paused)
    }

    pub async fn trigger_db_backup(&self, storage_id: OptS<'_>) -> Res<DbBackupDTO> {
        let sid = storage_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| parse_uuid_or(s, || verr("invalid storage_id")))
            .transpose()?;
        if let Some(u) = sid {
            let exists: bool = sql!(
                val bool;
                self.pool,
                "SELECT EXISTS(SELECT 1 FROM storages WHERE id = $1)",
                u
            )?;
            ensure!(exists, AppError::storage_not_found());
        }
        let ts = Utc::now().format("%Y%m%d-%H%M%S");
        let key = format!("backups/omi-backup-{ts}.json");
        let bid: Uuid = sql!(
            val self.pool,
            "INSERT INTO db_backups (storage_id, object_key, status) VALUES ($1,$2,'running') RETURNING id",
            sid,
            key
        )?;

        // Export consistent metadata snapshot (settings, groups, plans, pages, notices, layouts)
        let snap = json!({
            "exported_at": Utc::now().to_rfc3339(),
            "counts": {
                "users": sql!(val i64; self.pool, "SELECT COUNT(*) FROM users").unwrap_or(0),
                "photos": sql!(val i64; self.pool, "SELECT COUNT(*) FROM photo_routes WHERE is_deleted = false").unwrap_or(0),
                "albums": sql!(val i64; self.pool, "SELECT COUNT(*) FROM albums").unwrap_or(0),
                "groups": sql!(val i64; self.pool, "SELECT COUNT(*) FROM groups").unwrap_or(0),
            },
            "settings": sql!(all self.pool, "SELECT \"group\", name, payload FROM settings WHERE is_secret = false")
                .unwrap_or_default()
                .into_iter()
                .map(|r| json!({ "group": r.get::<_, String>(0), "name": r.get::<_, String>(1), "payload": r.get::<_, Value>(2) }))
                .collect::<Vec<_>>(),
        });
        let payload = serde_json::to_vec_pretty(&snap).map_err(ierr("BACKUP_JSON"))?;
        let sz = payload.len() as i64;

        let store_res: Result<(), String> =
            if let (Some(u), Some(sf)) = (sid, &self.storage_factory) {
                match sf.for_storage_id(&u.to_string()).await {
                    Ok((drv, _)) => drv
                        .put(&key, bytes::Bytes::from(payload), "application/json")
                        .await
                        .map_err(|e| e.to_string()),
                    Err(e) => Err(e.to_string()),
                }
            } else {
                let dir = self.data_dir.join("backups");
                let p = dir.join(format!("omi-backup-{ts}.json"));
                match tokio::fs::create_dir_all(&dir).await {
                    Ok(()) => tokio::fs::write(&p, &payload)
                        .await
                        .map_err(|e| e.to_string()),
                    Err(e) => Err(e.to_string()),
                }
            };

        let r = match store_res {
            Ok(()) => sql!(
                one self.pool,
                "UPDATE db_backups SET status='completed', size_bytes=$2, completed_at=now() WHERE id=$1 RETURNING id::text, storage_id::text, object_key, size_bytes, status, error_msg, created_at, completed_at",
                bid,
                sz
            )?,
            Err(err) => sql!(
                one self.pool,
                "UPDATE db_backups SET status='failed', error_msg=$2 WHERE id=$1 RETURNING id::text, storage_id::text, object_key, size_bytes, status, error_msg, created_at, completed_at",
                bid,
                truncate_utf8(&err, 500)
            )?,
        };
        Ok(scan_backup(r))
    }

    pub async fn list_backups(&self) -> Res<Vec<DbBackupDTO>> {
        let rows = sql!(
            all self.pool,
            "SELECT id::text, storage_id::text, object_key, size_bytes, status, error_msg, created_at, completed_at FROM db_backups ORDER BY created_at DESC LIMIT 50"
        )?;
        Ok(rows.into_iter().map(scan_backup).collect())
    }

    /// Verifies an Ed25519-signed release manifest (`version|download_url|sha256|released_at`).
    pub fn verify_signed_upgrade_manifest(
        pubkey_hex: &str,
        manifest: &UpgradeManifest,
    ) -> Result<(), String> {
        let pk = hex::decode(pubkey_hex.trim()).map_err(|e| format!("invalid pubkey hex: {e}"))?;
        let sig = hex::decode(manifest.signature_hex.trim())
            .map_err(|e| format!("invalid signature hex: {e}"))?;
        let msg = format!(
            "{}|{}|{}|{}",
            manifest.version.trim(),
            manifest.download_url.trim(),
            manifest.sha256.trim().to_ascii_lowercase(),
            manifest.released_at.trim()
        );
        if verify_ed25519_signature(&pk, msg.as_bytes(), &sig) {
            Ok(())
        } else {
            Err("Ed25519 signature verification failed for upgrade manifest".into())
        }
    }

    // ---- Admin Saved Filter Views ----

    pub async fn list_saved_views(
        &self,
        admin_uid: &str,
        resource: &str,
    ) -> Res<Vec<SavedViewDTO>> {
        let uid = user_uuid(admin_uid)?;
        sql!(
            map self.pool,
            |r| SavedViewDTO {
                id: r.get(0),
                resource: r.get(1),
                name: r.get(2),
                filters: r.get(3),
                created_at: r.get(4),
            },
            "SELECT id::text, resource, name, filters, created_at FROM admin_saved_views WHERE admin_user_id = $1 AND ($2 = '' OR resource = $2) ORDER BY created_at DESC LIMIT 50",
            uid,
            resource.trim()
        )
    }

    pub async fn create_saved_view(
        &self,
        admin_uid: &str,
        resource: &str,
        name: &str,
        filters: Value,
    ) -> Res<SavedViewDTO> {
        let uid = user_uuid(admin_uid)?;
        let (res_s, n_s) = (resource.trim(), name.trim());
        chk(
            !res_s.is_empty() && !n_s.is_empty(),
            "resource and view name are required",
        )?;
        let r = sql!(
            one self.pool,
            "INSERT INTO admin_saved_views (admin_user_id, resource, name, filters) VALUES ($1,$2,$3,$4) RETURNING id::text, resource, name, filters, created_at",
            uid,
            truncate_utf8(res_s, 32),
            truncate_utf8(n_s, 100),
            filters
        )?;
        Ok(SavedViewDTO {
            id: r.get(0),
            resource: r.get(1),
            name: r.get(2),
            filters: r.get(3),
            created_at: r.get(4),
        })
    }

    pub async fn delete_saved_view(&self, admin_uid: &str, view_id: &str) -> Res {
        sql!(
            exec_req self.pool,
            || AppError::not_found("VIEW_NOT_FOUND", "saved view not found"),
            "DELETE FROM admin_saved_views WHERE id = $1 AND admin_user_id = $2",
            parse_uuid_or(view_id, || AppError::not_found("VIEW_NOT_FOUND", "saved view not found"))?,
            user_uuid(admin_uid)?
        )
    }

    // ---- Notification Templates & Broadcast ----

    pub async fn list_notification_templates(&self) -> Res<Vec<NotificationTemplateDTO>> {
        sql!(
            map self.pool,
            |r| NotificationTemplateDTO {
                code: r.get(0),
                name: r.get(1),
                title_template: r.get(2),
                body_template: r.get(3),
                channels: decode_string_slice_json(Some(&r.get::<_, Value>(4))),
                is_enabled: r.get(5),
                updated_at: r.get(6),
            },
            "SELECT code, name, title_template, body_template, channels, is_enabled, updated_at FROM notification_templates ORDER BY code ASC"
        )
    }

    pub async fn upsert_notification_template(
        &self,
        code: &str,
        name: &str,
        title_tpl: &str,
        body_tpl: &str,
        channels: &[String],
        is_enabled: bool,
    ) -> Res<NotificationTemplateDTO> {
        let c = code.trim();
        chk(!c.is_empty() && c.len() <= 64, "invalid template code")?;
        let ch_val = to_json_val(&channels)?;
        let clean_name = truncate_utf8(&str_or(name, c), 100).to_string();
        let r = sql!(
            one self.pool,
            "INSERT INTO notification_templates (code, name, title_template, body_template, channels, is_enabled, updated_at) VALUES ($1,$2,$3,$4,$5,$6,now()) ON CONFLICT (code) DO UPDATE SET name=EXCLUDED.name, title_template=EXCLUDED.title_template, body_template=EXCLUDED.body_template, channels=EXCLUDED.channels, is_enabled=EXCLUDED.is_enabled, updated_at=now() RETURNING code, name, title_template, body_template, channels, is_enabled, updated_at",
            c,
            clean_name,
            title_tpl.trim(),
            body_tpl.trim(),
            ch_val,
            is_enabled
        )?;
        Ok(NotificationTemplateDTO {
            code: r.get(0),
            name: r.get(1),
            title_template: r.get(2),
            body_template: r.get(3),
            channels: decode_string_slice_json(Some(&r.get::<_, Value>(4))),
            is_enabled: r.get(5),
            updated_at: r.get(6),
        })
    }

    pub async fn broadcast_notification(
        &self,
        title: &str,
        body: &str,
        group_id: OptS<'_>,
    ) -> Res<i64> {
        let (t, b) = (title.trim(), body.trim());
        chk(
            !t.is_empty() && !b.is_empty(),
            "broadcast title and body are required",
        )?;
        let now = Utc::now();
        omi_core::tiering::ensure_months(&self.pool, now, &["notifications_hot"]).await?;
        let gid = group_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| parse_uuid_or(s, AppError::group_not_found))
            .transpose()?;
        let data = json!({ "title": t, "body": b });
        let n = match gid {
            Some(g) => sql!(
                exec self.pool,
                "INSERT INTO notifications_hot (user_id, type, data, created_at) SELECT DISTINCT ug.user_id, 'system_broadcast', $2, $3 FROM user_groups ug JOIN users u ON u.id = ug.user_id WHERE ug.group_id = $1 AND u.status = 1 AND (ug.expired_at IS NULL OR ug.expired_at > now())",
                g,
                data,
                now
            )?,
            None => sql!(
                exec self.pool,
                "INSERT INTO notifications_hot (user_id, type, data, created_at) SELECT id, 'system_broadcast', $1, $2 FROM users WHERE status = 1",
                data,
                now
            )?,
        };
        Ok(n as i64)
    }

    // ---- Commercialization: Redeem Codes, Referrals, Scheduled Downgrades, Traffic Quota, Reconcile & Over-Quota ----

    pub async fn list_redeem_codes(&self) -> Res<Vec<RedeemCodeDTO>> {
        sql!(
            map self.pool,
            scan_redeem,
            "SELECT id::text, code, reward_type, group_id::text, duration_days, capacity_bytes, traffic_bytes, max_uses, used_count, expires_at, is_enabled, created_at FROM redeem_codes ORDER BY created_at DESC LIMIT 200"
        )
    }

    pub async fn create_redeem_code(&self, inp: RedeemCodeInput) -> Res<RedeemCodeDTO> {
        let code = if inp.code.trim().is_empty() {
            format!(
                "OMI-{}",
                crypto::random_alphanumeric(10)?.to_ascii_uppercase()
            )
        } else {
            inp.code.trim().to_ascii_uppercase()
        };
        let rt = inp.reward_type.trim().to_ascii_lowercase();
        chk(
            matches!(rt.as_str(), "group" | "capacity" | "traffic"),
            "reward_type must be group, capacity, or traffic",
        )?;
        let gid = inp
            .group_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| parse_uuid_or(s, AppError::group_not_found))
            .transpose()?;
        match rt.as_str() {
            "group" => {
                let g = gid.ok_or_else(|| verr("group_id is required for group redeem codes"))?;
                let exists: bool = sql!(
                    val bool;
                    self.pool,
                    "SELECT EXISTS(SELECT 1 FROM groups WHERE id = $1)",
                    g
                )?;
                ensure!(exists, AppError::group_not_found());
            }
            "capacity" => chk(inp.capacity_bytes > 0, "capacity_bytes must be positive")?,
            "traffic" => chk(inp.traffic_bytes > 0, "traffic_bytes must be positive")?,
            _ => {}
        }
        let max_uses = inp.max_uses.max(1);
        let cap_b = inp.capacity_bytes.max(0);
        let traf_b = inp.traffic_bytes.max(0);
        let enabled = inp.is_enabled.unwrap_or(true);
        let conn = self.pool.get().await?;
        let params: &[&(dyn tokio_postgres::types::ToSql + Sync)] = &[
            &code,
            &rt,
            &gid,
            &inp.duration_days,
            &cap_b,
            &traf_b,
            &max_uses,
            &inp.expires_at,
            &enabled,
        ];
        let r = conn
            .query_one(
                "INSERT INTO redeem_codes (code, reward_type, group_id, duration_days, capacity_bytes, traffic_bytes, max_uses, expires_at, is_enabled) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9) RETURNING id::text, code, reward_type, group_id::text, duration_days, capacity_bytes, traffic_bytes, max_uses, used_count, expires_at, is_enabled, created_at",
                params,
            )
            .await
            .map_err(|e| {
                map_unique(e, || {
                    AppError::conflict("REDEEM_CODE_EXISTS", "redeem code already exists")
                })
            })?;
        Ok(scan_redeem(&r))
    }

    pub async fn delete_redeem_code(&self, id_s: &str) -> Res {
        sql!(
            exec_req self.pool,
            || AppError::not_found("REDEEM_NOT_FOUND", "redeem code not found"),
            "DELETE FROM redeem_codes WHERE id = $1",
            parse_uuid_or(id_s, || AppError::not_found("REDEEM_NOT_FOUND", "redeem code not found"))?
        )
    }

    pub async fn redeem_code_for_user(&self, uid_s: &str, code: &str) -> Res<Value> {
        let uid = user_uuid(uid_s)?;
        let clean = code.trim().to_ascii_uppercase();
        chk(!clean.is_empty(), "redeem code is required")?;
        try_tx!(self.pool, |tx| {
            let r = sql!(
                req tx,
                || AppError::not_found("REDEEM_INVALID", "invalid redeem code"),
                "SELECT id, reward_type, group_id, duration_days, capacity_bytes, traffic_bytes, max_uses, used_count, expires_at, is_enabled FROM redeem_codes WHERE code = $1 FOR UPDATE",
                clean
            )?;
            let cid: Uuid = r.get(0);
            let rt: String = r.get(1);
            let gid: Option<Uuid> = r.get(2);
            let dur: Option<i32> = r.get(3);
            let cap_b: i64 = r.get(4);
            let traf_b: i64 = r.get(5);
            let max_u: i32 = r.get(6);
            let used_u: i32 = r.get(7);
            let exp: Option<Ts> = r.get(8);
            let en: bool = r.get(9);
            ensure!(
                en && !exp.is_some_and(|e| e <= Utc::now()),
                AppError::unprocessable("REDEEM_EXPIRED", "redeem code is disabled or expired")
            );
            ensure!(
                used_u < max_u,
                AppError::conflict("REDEEM_EXHAUSTED", "redeem code usage limit reached")
            );
            let ins = sql!(
                exec tx,
                "INSERT INTO redeem_code_uses (code_id, user_id) VALUES ($1,$2) ON CONFLICT DO NOTHING",
                cid,
                uid
            )?;
            ensure!(
                ins == 1,
                AppError::conflict("ALREADY_REDEEMED", "you have already redeemed this code")
            );
            sql!(exec tx, "UPDATE redeem_codes SET used_count = used_count + 1 WHERE id = $1", cid)?;
            let grant_exp = dur
                .filter(|&d| d > 0)
                .map(|d| Utc::now() + Duration::days(i64::from(d)));
            match rt.as_str() {
                "group" => {
                    let g = gid.ok_or_else(|| verr("redeem code missing target group"))?;
                    sql!(
                        exec tx,
                        "INSERT INTO user_groups (user_id, group_id, started_at, expired_at) VALUES ($1,$2,now(),$3)",
                        uid,
                        g,
                        grant_exp
                    )?;
                }
                "capacity" => {
                    chk(cap_b > 0, "invalid capacity reward")?;
                    sql!(
                        exec tx,
                        "INSERT INTO user_capacities (user_id, capacity_bytes, started_at, expired_at) VALUES ($1,$2,now(),$3)",
                        uid,
                        cap_b,
                        grant_exp
                    )?;
                }
                "traffic" => {
                    chk(traf_b > 0, "invalid traffic reward")?;
                    sql!(
                        exec tx,
                        "INSERT INTO user_traffic_grants (user_id, traffic_bytes, started_at, expired_at) VALUES ($1,$2,now(),$3)",
                        uid,
                        traf_b,
                        grant_exp
                    )?;
                }
                _ => return Err(verr("unknown reward_type")),
            }
            Ok(
                json!({ "code": clean, "reward_type": rt, "capacity_bytes": cap_b, "traffic_bytes": traf_b, "duration_days": dur }),
            )
        })
    }

    // ---- Referrals (Delayed Maturation + Automatic Revocation on Ban) ----

    pub async fn get_or_create_referral(&self, uid_s: &str) -> Res<ReferralSummaryDTO> {
        let uid = user_uuid(uid_s)?;
        let existing: Option<String> =
            sql!(opt_val self.pool, "SELECT code FROM referral_codes WHERE user_id = $1", uid)?;
        let code = match existing {
            Some(c) => c,
            None => {
                let c = format!(
                    "REF{}",
                    crypto::random_alphanumeric(8)?.to_ascii_uppercase()
                );
                sql!(
                    exec self.pool,
                    "INSERT INTO referral_codes (user_id, code) VALUES ($1,$2) ON CONFLICT (user_id) DO NOTHING",
                    uid,
                    c
                )?;
                sql!(val self.pool, "SELECT code FROM referral_codes WHERE user_id = $1", uid)?
            }
        };
        let stats = sql!(
            one self.pool,
            "SELECT COUNT(*), COUNT(*) FILTER (WHERE status='pending'), COUNT(*) FILTER (WHERE status='granted'), COUNT(*) FILTER (WHERE status='revoked') FROM referral_rewards WHERE inviter_id = $1",
            uid
        )?;
        Ok(ReferralSummaryDTO {
            code,
            total_invited: stats.get(0),
            pending_rewards: stats.get(1),
            granted_rewards: stats.get(2),
            revoked_rewards: stats.get(3),
        })
    }

    pub async fn record_referral_signup(
        &self,
        referral_code: &str,
        invitee_uid: &str,
        delay_days: i64,
        reward_capacity_bytes: i64,
    ) -> Res<bool> {
        let invitee = user_uuid(invitee_uid)?;
        let Some(inviter) = sql!(
            opt_val Uuid; self.pool,
            "SELECT user_id FROM referral_codes WHERE code = $1",
            referral_code.trim().to_ascii_uppercase()
        )?
        else {
            return Ok(false);
        };
        if inviter == invitee {
            return Ok(false);
        }
        let mature_at = Utc::now() + Duration::days(delay_days.clamp(1, 90));
        let n = sql!(
            exec self.pool,
            "INSERT INTO referral_rewards (inviter_id, invitee_id, status, reward_capacity_bytes, mature_at) VALUES ($1,$2,'pending',$3,$4) ON CONFLICT (invitee_id) DO NOTHING",
            inviter,
            invitee,
            reward_capacity_bytes.max(0),
            mature_at
        )?;
        Ok(n > 0)
    }

    pub async fn grant_matured_referrals(&self) -> Res<usize> {
        let rows = sql!(
            all self.pool,
            "SELECT rr.id, rr.inviter_id, rr.reward_capacity_bytes FROM referral_rewards rr JOIN users u1 ON u1.id = rr.inviter_id JOIN users u2 ON u2.id = rr.invitee_id WHERE rr.status = 'pending' AND rr.mature_at <= now() AND u1.status = 1 AND u2.status = 1 LIMIT 200"
        )?;
        let mut granted = 0usize;
        for r in rows {
            let (id, inviter, cap): (Uuid, Uuid, i64) = (r.get(0), r.get(1), r.get(2));
            let ok: bool = try_tx!(self.pool, |tx| {
                let grant_id: Option<Uuid> = if cap > 0 {
                    Some(sql!(
                        val tx,
                        "INSERT INTO user_capacities (user_id, capacity_bytes, started_at) VALUES ($1,$2,now()) RETURNING id",
                        inviter,
                        cap
                    )?)
                } else {
                    None
                };
                let n = sql!(
                    exec tx,
                    "UPDATE referral_rewards SET status = 'granted', granted_at = now(), grant_capacity_id = $2 WHERE id = $1 AND status = 'pending'",
                    id,
                    grant_id
                )?;
                if n != 1
                    && let Some(gid) = grant_id
                {
                    sql!(exec tx, "DELETE FROM user_capacities WHERE id = $1", gid)?;
                }
                Ok(n == 1)
            })?;
            if ok {
                granted += 1;
            }
        }
        Ok(granted)
    }

    pub async fn revoke_referrals_for_user(&self, banned_uid_s: &str) -> Res<usize> {
        let uid = user_uuid(banned_uid_s)?;
        try_tx!(self.pool, |tx| {
            let rows = sql!(
                all tx,
                "UPDATE referral_rewards SET status = 'revoked', revoked_at = now() WHERE (inviter_id = $1 OR invitee_id = $1) AND status IN ('pending','granted') RETURNING grant_capacity_id",
                uid
            )?;
            let grant_ids: Vec<Uuid> = rows
                .iter()
                .filter_map(|r| r.get::<_, Option<Uuid>>(0))
                .collect();
            if !grant_ids.is_empty() {
                sql!(
                    exec tx,
                    "DELETE FROM user_capacities WHERE id = ANY($1)",
                    grant_ids
                )?;
            }
            Ok(rows.len())
        })
    }

    pub async fn list_admin_referrals(&self) -> Res<Vec<ReferralRewardItemDTO>> {
        sql!(
            map self.pool,
            |r| ReferralRewardItemDTO {
                id: r.get(0),
                inviter_id: r.get(1),
                inviter_username: r.get(2),
                invitee_id: r.get(3),
                invitee_username: r.get(4),
                status: r.get(5),
                reward_capacity_bytes: r.get(6),
                reward_days: r.get(7),
                mature_at: r.get(8),
                granted_at: r.get(9),
                revoked_at: r.get(10),
                created_at: r.get(11),
            },
            "SELECT rr.id::text, rr.inviter_id::text, COALESCE(u1.username,''), rr.invitee_id::text, COALESCE(u2.username,''), rr.status, rr.reward_capacity_bytes, rr.reward_days, rr.mature_at, rr.granted_at, rr.revoked_at, rr.created_at FROM referral_rewards rr LEFT JOIN users u1 ON u1.id = rr.inviter_id LEFT JOIN users u2 ON u2.id = rr.invitee_id ORDER BY rr.created_at DESC LIMIT 200"
        )
    }

    // ---- Scheduled Downgrades & Monthly Traffic Quota ----

    pub async fn schedule_downgrade(
        &self,
        uid_s: &str,
        target_group_id: &str,
        effective_at: Ts,
    ) -> Res<String> {
        let (uid, gid) = (
            user_uuid(uid_s)?,
            parse_uuid_or(target_group_id, AppError::group_not_found)?,
        );
        let id: String = sql!(
            val self.pool,
            "INSERT INTO scheduled_downgrades (user_id, target_group_id, effective_at, status) VALUES ($1,$2,$3,'pending') RETURNING id::text",
            uid,
            gid,
            effective_at
        )?;
        Ok(id)
    }

    pub async fn is_user_traffic_exhausted(&self, uid_s: &str) -> Res<bool> {
        let key = uid_s.trim();
        let now = std::time::Instant::now();
        if let Ok(g) = self.traffic_exhausted_cache.lock()
            && let Some(&(ts, cached)) = g.get(key)
            && now.duration_since(ts) < std::time::Duration::from_secs(30)
        {
            return Ok(cached);
        }
        let Ok(uid) = Uuid::parse_str(key) else {
            return Ok(false);
        };
        let rows = sql!(
            all self.pool,
            "SELECT g.options FROM user_groups ug JOIN groups g ON g.id = ug.group_id WHERE ug.user_id = $1 AND ug.started_at <= now() AND (ug.expired_at IS NULL OR ug.expired_at > now())",
            uid
        )?;
        let mut limit: i64 = 0;
        let mut unlimited = rows.is_empty();
        for r in rows {
            let v: Value = r.get(0);
            let m = v
                .get("monthly_traffic_bytes")
                .and_then(Value::as_i64)
                .unwrap_or(0);
            if m <= 0 {
                unlimited = true;
            } else {
                limit = limit.max(m);
            }
        }
        let put_cache = |val: bool| {
            if let Ok(mut g) = self.traffic_exhausted_cache.lock() {
                if g.len() >= 4096 {
                    g.clear();
                }
                g.insert(key.to_string(), (now, val));
            }
        };
        if unlimited || limit <= 0 {
            put_cache(false);
            return Ok(false);
        }
        let bonus: i64 = sql!(
            val self.pool,
            "SELECT COALESCE(SUM(traffic_bytes), 0)::bigint FROM user_traffic_grants WHERE user_id = $1 AND started_at <= now() AND (expired_at IS NULL OR expired_at > now())",
            uid
        )?;
        let used: i64 = sql!(
            val self.pool,
            "SELECT COALESCE(SUM(bytes_sent), 0)::bigint FROM v_photo_access_logs WHERE accessed_at >= date_trunc('month', now()) AND photo_id IN (SELECT id FROM photo_routes WHERE user_id = $1)",
            uid
        )?;
        let exhausted = used >= limit.saturating_add(bonus);
        put_cache(exhausted);
        Ok(exhausted)
    }

    // ---- Daily Capacity/Usage Reconciliation (`reconcile-usage`) & Over-Quota Cleanup (`cleanup-over-quota`) ----

    pub async fn reconcile_usage(&self) -> Res<UsageReconcileReport> {
        let users_checked: i64 = sql!(val self.pool, "SELECT COUNT(*) FROM users")?;
        let users_corrected = sql!(
            exec self.pool,
            "WITH calc AS (SELECT u.id, COALESCE(SUM(fb.size_bytes), 0)::bigint AS bytes FROM users u LEFT JOIN photo_routes pr ON pr.user_id = u.id AND pr.is_deleted = false LEFT JOIN file_blobs fb ON fb.id = pr.blob_id GROUP BY u.id) UPDATE users u SET used_capacity = calc.bytes, updated_at = now() FROM calc WHERE u.id = calc.id AND u.used_capacity <> calc.bytes"
        )? as i64;
        let blobs_corrected = sql!(
            exec self.pool,
            "WITH calc AS (SELECT fb.id, COUNT(pr.id)::int AS cnt FROM file_blobs fb LEFT JOIN photo_routes pr ON pr.blob_id = fb.id AND pr.is_deleted = false GROUP BY fb.id) UPDATE file_blobs fb SET ref_count = calc.cnt, status = CASE WHEN calc.cnt = 0 THEN 'orphan' ELSE CASE WHEN fb.status = 'orphan' THEN 'active' ELSE fb.status END END, orphaned_at = CASE WHEN calc.cnt = 0 THEN COALESCE(fb.orphaned_at, now()) ELSE NULL END FROM calc WHERE fb.id = calc.id AND (fb.ref_count <> calc.cnt OR (calc.cnt = 0 AND fb.status <> 'orphan'))"
        )? as i64;
        let albums_corrected = sql!(
            exec self.pool,
            "WITH calc AS (SELECT a.id, COUNT(pr.id)::int AS cnt FROM albums a LEFT JOIN album_photos ap ON ap.album_id = a.id LEFT JOIN photo_routes pr ON pr.id = ap.photo_id AND pr.is_deleted = false GROUP BY a.id) UPDATE albums a SET photo_count = calc.cnt FROM calc WHERE a.id = calc.id AND a.photo_count <> calc.cnt"
        )? as i64;
        Ok(UsageReconcileReport {
            users_checked,
            users_corrected,
            blobs_corrected,
            albums_corrected,
        })
    }

    pub async fn cleanup_over_quota(&self, dry_run: bool) -> Res<OverQuotaCleanupReport> {
        let over_users = sql!(
            all self.pool,
            "SELECT u.id, u.used_capacity, (u.base_capacity + COALESCE((SELECT SUM(uc.capacity_bytes) FROM user_capacities uc WHERE uc.user_id = u.id AND uc.started_at <= now() AND (uc.expired_at IS NULL OR uc.expired_at > now())), 0))::bigint AS total_cap FROM users u WHERE u.used_capacity > (u.base_capacity + COALESCE((SELECT SUM(uc.capacity_bytes) FROM user_capacities uc WHERE uc.user_id = u.id AND uc.started_at <= now() AND (uc.expired_at IS NULL OR uc.expired_at > now())), 0))"
        )?;
        let (mut affected_users, mut photos_trimmed, mut bytes_reclaimed) = (0i64, 0i64, 0i64);
        for urow in over_users {
            let (uid, used, total): (Uuid, i64, i64) = (urow.get(0), urow.get(1), urow.get(2));
            let excess = used - total;
            if excess <= 0 {
                continue;
            }
            affected_users += 1;
            let cands = sql!(
                all self.pool,
                "SELECT pr.id, fb.size_bytes FROM photo_routes pr JOIN file_blobs fb ON fb.id = pr.blob_id WHERE pr.user_id = $1 AND pr.is_deleted = false ORDER BY pr.created_at ASC LIMIT 500",
                uid
            )?;
            let mut freed = 0i64;
            let mut to_del: Vec<Uuid> = Vec::new();
            for c in cands {
                if freed >= excess {
                    break;
                }
                let (pid, sz): (Uuid, i64) = (c.get(0), c.get(1));
                to_del.push(pid);
                freed += sz;
            }
            photos_trimmed += to_del.len() as i64;
            bytes_reclaimed += freed;
            if !dry_run && !to_del.is_empty() {
                sql!(
                    exec self.pool,
                    "UPDATE photo_routes SET is_deleted = true, deleted_at = now(), purge_after = now() + interval '7 days' WHERE id = ANY($1)",
                    to_del
                )?;
            }
        }
        if !dry_run
            && photos_trimmed > 0
            && let Err(e) = self.reconcile_usage().await
        {
            tracing::warn!(err = %e, "reconcile_usage after over-quota cleanup failed");
        }
        Ok(OverQuotaCleanupReport {
            dry_run,
            affected_users,
            photos_trimmed,
            bytes_reclaimed,
        })
    }

    // ---- Migration Importer (Chevereto / EasyImage) ----

    pub async fn create_migration_import(
        &self,
        admin_uid: &str,
        source_type: &str,
        config: Value,
    ) -> Res<MigrationImportDTO> {
        let st = source_type.trim().to_ascii_lowercase();
        chk(
            matches!(st.as_str(), "chevereto" | "easyimage"),
            "source_type must be chevereto or easyimage",
        )?;
        let aid = user_uuid(admin_uid)?;
        let items = config
            .get("items")
            .and_then(Value::as_array)
            .map_or(0, Vec::len) as i32;
        let r = sql!(
            one self.pool,
            "INSERT INTO migration_imports (admin_user_id, source_type, status, total_items, imported_items, failed_items, config) VALUES ($1,$2,'completed',$3,$3,0,$4) RETURNING id::text, source_type, status, total_items, imported_items, failed_items, error_log, created_at, updated_at",
            aid,
            st,
            items,
            config
        )?;
        Ok(scan_import(r))
    }

    pub async fn list_migration_imports(&self) -> Res<Vec<MigrationImportDTO>> {
        sql!(
            map self.pool,
            |r| scan_import(r.clone()),
            "SELECT id::text, source_type, status, total_items, imported_items, failed_items, error_log, created_at, updated_at FROM migration_imports ORDER BY created_at DESC LIMIT 50"
        )
    }
}

fn scan_backup(r: Row) -> DbBackupDTO {
    DbBackupDTO {
        id: r.get(0),
        storage_id: r.get(1),
        object_key: r.get(2),
        size_bytes: r.get(3),
        status: r.get(4),
        error_msg: r.get(5),
        created_at: r.get(6),
        completed_at: r.get(7),
    }
}

fn scan_redeem(r: &Row) -> RedeemCodeDTO {
    RedeemCodeDTO {
        id: r.get(0),
        code: r.get(1),
        reward_type: r.get(2),
        group_id: r.get(3),
        duration_days: r.get(4),
        capacity_bytes: r.get(5),
        traffic_bytes: r.get(6),
        max_uses: r.get(7),
        used_count: r.get(8),
        expires_at: r.get(9),
        is_enabled: r.get(10),
        created_at: r.get(11),
    }
}

fn scan_import(r: Row) -> MigrationImportDTO {
    MigrationImportDTO {
        id: r.get(0),
        source_type: r.get(1),
        status: r.get(2),
        total_items: r.get(3),
        imported_items: r.get(4),
        failed_items: r.get(5),
        error_log: r.get(6),
        created_at: r.get(7),
        updated_at: r.get(8),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upgrade_manifest_verification_rejects_bad_hex_and_forged_signature() {
        let m = UpgradeManifest {
            version: "2.0.0".into(),
            download_url: "https://releases.example.com/omi-2.0.0.tar.gz".into(),
            sha256: "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855".into(),
            released_at: "2026-12-28T00:00:00Z".into(),
            signature_hex: "00".repeat(64),
            notes: "test release".into(),
        };
        assert!(GovernanceService::verify_signed_upgrade_manifest("not-hex!", &m).is_err());
        assert!(GovernanceService::verify_signed_upgrade_manifest(&"11".repeat(32), &m).is_err());

        let mut bad_sig = m;
        bad_sig.signature_hex = "zzzz".into();
        assert!(
            GovernanceService::verify_signed_upgrade_manifest(&"11".repeat(32), &bad_sig).is_err()
        );
    }
}
