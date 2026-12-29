use std::str::FromStr;

use omi_core::db::try_with_advisory_lock;
use omi_core::model::{FileChangeState, StorageMigrationStatus};
use omi_drivers::http::SafeHttpClient;
use omi_svc_media::factory::StorageFactory;

use crate::util::*;

pub_dto! {
    pub struct ImagePresetDTO {
        pub id: String,
        pub slug: String,
        pub name: String,
        pub options: Value,
        pub revision: i32,
        pub is_enabled: bool,
        pub created_at: Ts,
        pub updated_at: Ts,
    }
    #[derive(Default)] #[serde(default)]
    pub struct ImagePresetInput {
        pub slug: String,
        pub name: String,
        pub options: Value,
        pub is_enabled: Option<bool>,
    }
    pub struct StorageDomainDTO {
        pub id: String,
        pub storage_id: String,
        pub domain: String,
        pub access_mode: String, // proxy | signed | direct
        pub is_default: bool,
        pub is_enabled: bool,
        pub cdn_provider: String,
        pub created_at: Ts,
        pub updated_at: Ts,
    }
    #[derive(Default)] #[serde(default)]
    pub struct StorageDomainInput {
        pub storage_id: String,
        pub domain: String,
        pub access_mode: String,
        pub is_default: bool,
        pub is_enabled: Option<bool>,
        pub cdn_provider: String,
        pub cdn_config: Option<Value>,
    }
    pub struct CdnRefreshDTO {
        pub id: String,
        pub domain_id: Option<String>,
        pub provider: String,
        pub urls: Vec<String>,
        pub status: String,
        pub attempts: i16,
        pub max_attempts: i16,
        pub last_error: String,
        pub completed_at: Option<Ts>,
        pub created_at: Ts,
    }
    pub struct StorageMigrationDTO {
        pub id: String,
        pub source_storage_id: String,
        pub target_storage_id: String,
        pub status: String,
        pub total_blobs: i32,
        pub migrated_blobs: i32,
        pub failed_blobs: i32,
        pub delete_source: bool,
        pub error_msg: String,
        pub created_at: Ts,
        pub updated_at: Ts,
    }
    pub struct ImagePlaceholderDTO {
        pub kind: String,
        pub mime_type: String,
        pub asset_url: String,
        pub size_bytes: usize,
        pub updated_at: Ts,
    }
}

data_structs! {
    #[derive(Clone)]
    pub struct DeliveryOpsService {
        pool: PgPool,
        cipher: Option<Cipher>,
        storage_factory: Option<Arc<StorageFactory>>,
        settings: OptSt,
    }
}
impl_opaque_debug!(DeliveryOpsService);

impl DeliveryOpsService {
    pub fn new(
        pool: PgPool,
        cipher: Option<Cipher>,
        storage_factory: Option<Arc<StorageFactory>>,
        settings: OptSt,
    ) -> Self {
        Self {
            pool,
            cipher,
            storage_factory,
            settings,
        }
    }

    // ---- Named Image Presets (`/i/{key}/{preset}?revision=N&preset_revision=M`) ----

    pub async fn list_presets(&self) -> Res<Vec<ImagePresetDTO>> {
        sql!(
            map self.pool,
            |r| ImagePresetDTO {
                id: r.get(0),
                slug: r.get(1),
                name: r.get(2),
                options: r.get(3),
                revision: r.get(4),
                is_enabled: r.get(5),
                created_at: r.get(6),
                updated_at: r.get(7),
            },
            "SELECT id::text, slug, name, options, revision, is_enabled, created_at, updated_at FROM image_presets ORDER BY slug ASC"
        )
    }

    pub async fn get_preset_by_slug(&self, slug: &str) -> Res<Option<ImagePresetDTO>> {
        let row = sql!(
            opt self.pool,
            "SELECT id::text, slug, name, options, revision, is_enabled, created_at, updated_at FROM image_presets WHERE slug = $1 AND is_enabled = true",
            slug.trim()
        )?;
        Ok(row.map(|r| ImagePresetDTO {
            id: r.get(0),
            slug: r.get(1),
            name: r.get(2),
            options: r.get(3),
            revision: r.get(4),
            is_enabled: r.get(5),
            created_at: r.get(6),
            updated_at: r.get(7),
        }))
    }

    pub async fn upsert_preset(
        &self,
        id_opt: OptS<'_>,
        inp: ImagePresetInput,
    ) -> Res<ImagePresetDTO> {
        let slug = inp.slug.trim().to_ascii_lowercase();
        chk(
            !slug.is_empty()
                && slug.len() <= 64
                && slug.bytes().all(|b| {
                    b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_')
                }),
            "preset slug must be 1..64 lowercase alphanumeric/dash/underscore chars",
        )?;
        let name = truncate_utf8(&str_or(&inp.name, &slug), 100).to_string();
        chk(
            inp.options.is_object(),
            "preset options must be a JSON object",
        )?;
        let enabled = inp.is_enabled.unwrap_or(true);
        let r = match id_opt {
            Some(id_s) => {
                let id = parse_uuid_or(id_s, || {
                    AppError::not_found("PRESET_NOT_FOUND", "preset not found")
                })?;
                let conn = self.pool.get().await?;
                let params: &[&(dyn tokio_postgres::types::ToSql + Sync)] =
                    &[&id, &slug, &name, &inp.options, &enabled];
                conn.query_opt(
                    "UPDATE image_presets SET slug=$2, name=$3, options=$4, is_enabled=$5, revision=revision+1, updated_at=now() WHERE id=$1 RETURNING id::text, slug, name, options, revision, is_enabled, created_at, updated_at",
                    params,
                )
                .await
                .map_err(|e| {
                    map_unique(e, || {
                        AppError::conflict(
                            "PRESET_SLUG_EXISTS",
                            "an image preset with this slug already exists",
                        )
                    })
                })?
                .ok_or_else(|| AppError::not_found("PRESET_NOT_FOUND", "preset not found"))?
            }
            None => {
                let conn = self.pool.get().await?;
                let params: &[&(dyn tokio_postgres::types::ToSql + Sync)] =
                    &[&slug, &name, &inp.options, &enabled];
                conn.query_one(
                    "INSERT INTO image_presets (slug, name, options, is_enabled) VALUES ($1,$2,$3,$4) RETURNING id::text, slug, name, options, revision, is_enabled, created_at, updated_at",
                    params,
                )
                .await
                .map_err(|e| {
                    map_unique(e, || {
                        AppError::conflict(
                            "PRESET_SLUG_EXISTS",
                            "an image preset with this slug already exists",
                        )
                    })
                })?
            }
        };
        Ok(ImagePresetDTO {
            id: r.get(0),
            slug: r.get(1),
            name: r.get(2),
            options: r.get(3),
            revision: r.get(4),
            is_enabled: r.get(5),
            created_at: r.get(6),
            updated_at: r.get(7),
        })
    }

    pub async fn delete_preset(&self, id_s: &str) -> Res {
        sql!(
            exec_req self.pool,
            || AppError::not_found("PRESET_NOT_FOUND", "preset not found"),
            "DELETE FROM image_presets WHERE id = $1",
            parse_uuid_or(id_s, || AppError::not_found("PRESET_NOT_FOUND", "preset not found"))?
        )
    }

    // ---- Multi-Domain Delivery (`storage_domains` + `group_domains`, proxy / signed / direct) ----

    pub async fn list_domains(&self, storage_id: OptS<'_>) -> Res<Vec<StorageDomainDTO>> {
        let sid = storage_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| parse_uuid_or(s, || verr("invalid storage_id")))
            .transpose()?;
        let rows = match sid {
            Some(u) => sql!(
                all self.pool,
                "SELECT id::text, storage_id::text, domain, access_mode, is_default, is_enabled, cdn_provider, created_at, updated_at FROM storage_domains WHERE storage_id = $1 ORDER BY is_default DESC, domain ASC",
                u
            )?,
            None => sql!(
                all self.pool,
                "SELECT id::text, storage_id::text, domain, access_mode, is_default, is_enabled, cdn_provider, created_at, updated_at FROM storage_domains ORDER BY is_default DESC, domain ASC"
            )?,
        };
        Ok(rows.into_iter().map(scan_domain).collect())
    }

    pub async fn resolve_default_domain(
        &self,
        storage_id_s: &str,
    ) -> Res<Option<StorageDomainDTO>> {
        let Ok(sid) = Uuid::parse_str(storage_id_s.trim()) else {
            return Ok(None);
        };
        let row = sql!(
            opt self.pool,
            "SELECT id::text, storage_id::text, domain, access_mode, is_default, is_enabled, cdn_provider, created_at, updated_at FROM storage_domains WHERE storage_id = $1 AND is_enabled = true ORDER BY is_default DESC, created_at ASC LIMIT 1",
            sid
        )?;
        Ok(row.map(scan_domain))
    }

    pub async fn upsert_domain(
        &self,
        id_opt: OptS<'_>,
        inp: StorageDomainInput,
    ) -> Res<StorageDomainDTO> {
        let sid = parse_uuid_or(&inp.storage_id, || verr("invalid storage_id"))?;
        let dom = inp.domain.trim().trim_end_matches('/').to_string();
        chk(
            !dom.is_empty() && dom.len() <= 255,
            "valid domain URL is required",
        )?;
        omi_core::config::validate_http_url_str(&dom)
            .map_err(|e| verr(format!("domain must be a valid http(s) URL: {e}")))?;
        let st_exists: bool = sql!(
            val bool;
            self.pool,
            "SELECT EXISTS(SELECT 1 FROM storages WHERE id = $1)",
            sid
        )?;
        ensure!(st_exists, AppError::storage_not_found());
        let mode = match inp.access_mode.trim().to_ascii_lowercase().as_str() {
            "signed" => "signed",
            "direct" => "direct",
            _ => "proxy",
        };
        let enabled = inp.is_enabled.unwrap_or(true);
        let cdn_prov =
            truncate_utf8(inp.cdn_provider.trim().to_ascii_lowercase().as_str(), 32).to_string();
        let enc_cdn = match (&self.cipher, &inp.cdn_config) {
            (Some(c), Some(v)) => Some(c.encrypt_json(v).map_err(ierr("CDN_CFG_ENC"))?),
            _ => None,
        };
        let r = try_tx!(self.pool, |tx| {
            if inp.is_default {
                sql!(
                    exec tx,
                    "UPDATE storage_domains SET is_default = false WHERE storage_id = $1 AND is_default = true",
                    sid
                )?;
            }
            match id_opt {
                Some(id_s) => {
                    let id = parse_uuid_or(id_s, || {
                        AppError::not_found("DOMAIN_NOT_FOUND", "domain not found")
                    })?;
                    let params: &[&(dyn tokio_postgres::types::ToSql + Sync)] = &[
                        &id,
                        &sid,
                        &dom,
                        &mode,
                        &inp.is_default,
                        &enabled,
                        &cdn_prov,
                        &enc_cdn,
                    ];
                    tx.query_opt(
                        "UPDATE storage_domains SET storage_id=$2, domain=$3, access_mode=$4, is_default=$5, is_enabled=$6, cdn_provider=$7, cdn_config_encrypted=COALESCE($8, cdn_config_encrypted), updated_at=now() WHERE id=$1 RETURNING id::text, storage_id::text, domain, access_mode, is_default, is_enabled, cdn_provider, created_at, updated_at",
                        params,
                    )
                    .await
                    .map_err(|e| {
                        map_unique(e, || {
                            AppError::conflict(
                                "STORAGE_DOMAIN_EXISTS",
                                "this domain is already registered for the storage",
                            )
                        })
                    })?
                    .ok_or_else(|| AppError::not_found("DOMAIN_NOT_FOUND", "domain not found"))
                }
                None => {
                    let params: &[&(dyn tokio_postgres::types::ToSql + Sync)] = &[
                        &sid,
                        &dom,
                        &mode,
                        &inp.is_default,
                        &enabled,
                        &cdn_prov,
                        &enc_cdn,
                    ];
                    tx.query_one(
                        "INSERT INTO storage_domains (storage_id, domain, access_mode, is_default, is_enabled, cdn_provider, cdn_config_encrypted) VALUES ($1,$2,$3,$4,$5,$6,$7) RETURNING id::text, storage_id::text, domain, access_mode, is_default, is_enabled, cdn_provider, created_at, updated_at",
                        params,
                    )
                    .await
                    .map_err(|e| {
                        map_unique(e, || {
                            AppError::conflict(
                                "STORAGE_DOMAIN_EXISTS",
                                "this domain is already registered for the storage",
                            )
                        })
                    })
                }
            }
        })?;
        Ok(scan_domain(r))
    }

    pub async fn delete_domain(&self, id_s: &str) -> Res {
        sql!(
            exec_req self.pool,
            || AppError::not_found("DOMAIN_NOT_FOUND", "storage domain not found"),
            "DELETE FROM storage_domains WHERE id = $1",
            parse_uuid_or(id_s, || AppError::not_found("DOMAIN_NOT_FOUND", "domain not found"))?
        )
    }

    pub async fn sync_group_domains(&self, group_id_s: &str, domain_ids: &[String]) -> Res {
        let gid = parse_uuid_or(group_id_s, AppError::group_not_found)?;
        let (_, uuids) = clean_uuids(domain_ids, "domain_id")?;
        try_tx!(self.pool, |tx| {
            sql!(exec tx, "DELETE FROM group_domains WHERE group_id = $1", gid)?;
            if !uuids.is_empty() {
                sql!(
                    exec tx,
                    "INSERT INTO group_domains (group_id, domain_id) SELECT $1, x FROM unnest($2::uuid[]) AS x ON CONFLICT DO NOTHING",
                    gid,
                    uuids
                )?;
            }
            Ok(())
        })
    }

    // ---- CDN Refresh Queue (`cdn_refreshes`: Cloudflare / Aliyun / Tencent / Qiniu / Generic HTTP) ----

    pub async fn enqueue_cdn_refresh(
        &self,
        domain_id: OptS<'_>,
        provider: &str,
        urls: &[String],
    ) -> Res<CdnRefreshDTO> {
        let did = domain_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| parse_uuid_or(s, || verr("invalid domain_id")))
            .transpose()?;
        let prov = truncate_utf8(&str_or(provider, "http"), 32).to_string();
        let clean: Vec<String> = urls
            .iter()
            .map(|u| u.trim().to_string())
            .filter(|u| u.starts_with("http://") || u.starts_with("https://"))
            .collect();
        chk(!clean.is_empty(), "at least one http(s) URL is required")?;
        let urls_val = to_json_val(&clean)?;
        let r = sql!(
            one self.pool,
            "INSERT INTO cdn_refreshes (domain_id, provider, urls, status) VALUES ($1,$2,$3,'pending') RETURNING id::text, domain_id::text, provider, urls, status, attempts, max_attempts, last_error, completed_at, created_at",
            did,
            prov,
            urls_val
        )?;
        Ok(scan_cdn_refresh(r))
    }

    pub async fn list_cdn_refreshes(&self, limit: i64) -> Res<Vec<CdnRefreshDTO>> {
        let rows = sql!(
            all self.pool,
            "SELECT id::text, domain_id::text, provider, urls, status, attempts, max_attempts, last_error, completed_at, created_at FROM cdn_refreshes ORDER BY created_at DESC LIMIT $1",
            limit.clamp(1, 200)
        )?;
        Ok(rows.into_iter().map(scan_cdn_refresh).collect())
    }

    pub async fn process_pending_cdn_refreshes(&self, limit: i64) -> Res<usize> {
        let rows = sql!(
            all self.pool,
            "SELECT id, domain_id, provider, urls, attempts, max_attempts FROM cdn_refreshes WHERE status = 'pending' AND next_retry_at <= now() ORDER BY created_at ASC LIMIT $1",
            limit.clamp(1, 50)
        )?;
        let mut processed = 0usize;
        for r in rows {
            let (id, did, prov, urls_v, attempts, max_att): (
                Uuid,
                Option<Uuid>,
                String,
                Value,
                i16,
                i16,
            ) = (r.get(0), r.get(1), r.get(2), r.get(3), r.get(4), r.get(5));
            let urls = decode_string_slice_json(Some(&urls_v));
            let cfg: Value = if let (Some(d), Some(c)) = (did, &self.cipher)
                && let Ok(Some(enc)) = sql!(opt_val Vec<u8>; self.pool, "SELECT cdn_config_encrypted FROM storage_domains WHERE id = $1", d)
            {
                c.decrypt_json::<Value>(&enc).unwrap_or_else(|_| json!({}))
            } else {
                json!({})
            };
            let res = dispatch_cdn_purge(&prov, &cfg, &urls).await;
            match res {
                Ok(()) => {
                    sql!(
                        exec self.pool,
                        "UPDATE cdn_refreshes SET status='completed', attempts=attempts+1, completed_at=now(), last_error='' WHERE id=$1",
                        id
                    )?;
                }
                Err(err) => {
                    let next_att = attempts + 1;
                    let backoff_secs = 30i64.saturating_mul(1i64 << next_att.min(6));
                    let next_st = if next_att >= max_att {
                        "failed"
                    } else {
                        "pending"
                    };
                    let next_at = Utc::now() + Duration::seconds(backoff_secs);
                    sql!(
                        exec self.pool,
                        "UPDATE cdn_refreshes SET status=$2, attempts=$3, next_retry_at=$4, last_error=$5 WHERE id=$1",
                        id,
                        next_st,
                        next_att,
                        next_at,
                        truncate_utf8(&err, 500)
                    )?;
                }
            }
            processed += 1;
        }
        Ok(processed)
    }

    // ---- Pausable Online Storage Migration (`storage_migrations` + `photo_file_changes`) ----

    pub async fn create_migration(
        &self,
        admin_uid: &str,
        source_storage_id: &str,
        target_storage_id: &str,
        delete_source: bool,
        filter: Value,
    ) -> Res<StorageMigrationDTO> {
        let src = parse_uuid_or(source_storage_id, || verr("invalid source_storage_id"))?;
        let dst = parse_uuid_or(target_storage_id, || verr("invalid target_storage_id"))?;
        chk(src != dst, "source and target storages must differ")?;
        let total: i64 = sql!(
            val self.pool,
            "SELECT COUNT(*) FROM file_blobs WHERE storage_id = $1 AND ref_count > 0",
            src
        )?;
        let aid = Uuid::parse_str(admin_uid.trim()).ok();
        let r = sql!(
            one self.pool,
            "INSERT INTO storage_migrations (source_storage_id, target_storage_id, filter, status, total_blobs, delete_source, created_by) VALUES ($1,$2,$3,'running',$4,$5,$6) RETURNING id::text, source_storage_id::text, target_storage_id::text, status, total_blobs, migrated_blobs, failed_blobs, delete_source, error_msg, created_at, updated_at",
            src,
            dst,
            filter,
            total as i32,
            delete_source,
            aid
        )?;
        Ok(scan_migration(r))
    }

    pub async fn list_migrations(&self) -> Res<Vec<StorageMigrationDTO>> {
        let rows = sql!(
            all self.pool,
            "SELECT id::text, source_storage_id::text, target_storage_id::text, status, total_blobs, migrated_blobs, failed_blobs, delete_source, error_msg, created_at, updated_at FROM storage_migrations ORDER BY created_at DESC LIMIT 50"
        )?;
        Ok(rows.into_iter().map(scan_migration).collect())
    }

    pub async fn set_migration_status(&self, id_s: &str, next: &str) -> Res<StorageMigrationDTO> {
        let id = parse_uuid_or(id_s, || {
            AppError::not_found("MIGRATION_NOT_FOUND", "migration not found")
        })?;
        let target = StorageMigrationStatus::from_str(next.trim())
            .map_err(|_| verr("status must be paused, running, or cancelled"))?;
        chk(
            matches!(
                target,
                StorageMigrationStatus::Paused
                    | StorageMigrationStatus::Running
                    | StorageMigrationStatus::Cancelled
            ),
            "status must be paused, running, or cancelled",
        )?;
        let cur_s: String = sql!(
            req_val self.pool,
            || AppError::not_found("MIGRATION_NOT_FOUND", "migration not found"),
            "SELECT status FROM storage_migrations WHERE id = $1",
            id
        )?;
        let cur =
            StorageMigrationStatus::from_str(&cur_s).unwrap_or(StorageMigrationStatus::Failed);
        ensure!(
            cur == target || cur.can_transition_to(target),
            AppError::conflict(
                "MIGRATION_INVALID_TRANSITION",
                format!("cannot transition storage migration from {cur} to {target}")
            )
        );
        let r = sql!(
            req self.pool,
            || AppError::conflict(
                "MIGRATION_INVALID_TRANSITION",
                "storage migration status changed concurrently"
            ),
            "UPDATE storage_migrations SET status = $2, updated_at = now() WHERE id = $1 AND status = $3 RETURNING id::text, source_storage_id::text, target_storage_id::text, status, total_blobs, migrated_blobs, failed_blobs, delete_source, error_msg, created_at, updated_at",
            id,
            target.as_str(),
            cur.as_str()
        )?;
        Ok(scan_migration(r))
    }

    /// Executes a bounded batch of blobs for a running migration using crash-safe `photo_file_changes`.
    /// Serialized per migration via a non-blocking session advisory lock (`omi:storage_migration:{id}`).
    pub async fn step_migration(&self, id_s: &str, batch_size: i64) -> Res<StorageMigrationDTO> {
        let id = parse_uuid_or(id_s, || {
            AppError::not_found("MIGRATION_NOT_FOUND", "migration not found")
        })?;
        try_with_advisory_lock(&self.pool, &format!("omi:storage_migration:{id}"), || {
            self.step_migration_locked(id, batch_size)
        })
        .await?
        .ok_or_else(|| {
            AppError::conflict(
                "MIGRATION_IN_PROGRESS",
                "storage migration is currently running on another worker",
            )
        })
    }

    async fn step_migration_locked(&self, id: Uuid, batch_size: i64) -> Res<StorageMigrationDTO> {
        let sf = self
            .storage_factory
            .as_ref()
            .ok_or_else(AppError::storage_unavailable)?;
        let mrow = sql!(
            req self.pool,
            || AppError::not_found("MIGRATION_NOT_FOUND", "migration not found"),
            "SELECT source_storage_id, target_storage_id, status, delete_source, last_blob_id, failed_blobs FROM storage_migrations WHERE id = $1",
            id
        )?;
        let (src, dst, status, del_src, mut last_bid, existing_failed): (
            Uuid,
            Uuid,
            String,
            bool,
            Option<Uuid>,
            i32,
        ) = (
            mrow.get(0),
            mrow.get(1),
            mrow.get(2),
            mrow.get(3),
            mrow.get(4),
            mrow.get(5),
        );
        let cur_status =
            StorageMigrationStatus::from_str(&status).unwrap_or(StorageMigrationStatus::Failed);
        if cur_status != StorageMigrationStatus::Running {
            return self.get_migration(id).await;
        }
        let (src_drv, _) = sf.for_storage_id(&src.to_string()).await?;
        let (dst_drv, _) = sf.for_storage_id(&dst.to_string()).await?;

        // Crash recovery: reconcile any stale `'staged'` (pre-commit crash) or `'committed'`
        // (post-commit pre-source-cleanup crash) `photo_file_changes` rows before stepping forward.
        let (mut any_mutated, uncleaned_committed) = self
            .reconcile_migration_changes(
                id,
                src,
                dst,
                del_src,
                src_drv.as_ref(),
                dst_drv.as_ref(),
                &mut last_bid,
            )
            .await?;

        let blobs = sql!(
            all self.pool,
            "SELECT id, object_key, thumb_key, original_object_key, original_mime_type, mime_type FROM file_blobs WHERE storage_id = $1 AND ref_count > 0 AND ($2::uuid IS NULL OR id > $2) ORDER BY id ASC LIMIT $3",
            src,
            last_bid,
            batch_size.clamp(1, 50)
        )?;
        if blobs.is_empty() {
            if del_src && uncleaned_committed > 0 {
                let err_msg = format!(
                    "source cleanup incomplete for {uncleaned_committed} committed blob(s); retry step"
                );
                sql!(
                    exec self.pool,
                    "UPDATE storage_migrations SET error_msg = $2, updated_at = now() WHERE id = $1 AND status = 'running'",
                    id,
                    err_msg
                )?;
                if any_mutated && let Some(ref st) = self.settings {
                    st.notify("photo:*").await;
                }
                return self.get_migration(id).await;
            }
            let final_status = if existing_failed > 0 {
                StorageMigrationStatus::Failed
            } else {
                StorageMigrationStatus::Completed
            };
            debug_assert!(cur_status.can_transition_to(final_status));
            sql!(
                exec self.pool,
                "UPDATE storage_migrations SET status = $2, updated_at = now() WHERE id = $1 AND status = 'running'",
                id,
                final_status.as_str()
            )?;
            if any_mutated && let Some(ref st) = self.settings {
                st.notify("photo:*").await;
            }
            return self.get_migration(id).await;
        }

        for b in blobs {
            let (bid, obj_key, thumb_key, orig_key, orig_mime, mime): (
                Uuid,
                String,
                String,
                String,
                String,
                String,
            ) = (b.get(0), b.get(1), b.get(2), b.get(3), b.get(4), b.get(5));
            let change_id: Uuid = sql!(
                val self.pool,
                "INSERT INTO photo_file_changes (blob_id, migration_id, op_type, old_storage_id, old_object_key, new_storage_id, new_object_key, state) VALUES ($1,$2,'migration',$3,$4,$5,$4,'staged') RETURNING id",
                bid,
                id,
                src,
                obj_key,
                dst
            )?;
            let mut copied_keys: Vec<&str> = Vec::with_capacity(3);
            let copy_ok: Result<(), String> = async {
                let (stream, _) = src_drv
                    .get(&obj_key)
                    .await
                    .map_err(|e| format!("read object {obj_key}: {e}"))?;
                let data = omi_storage::collect_stream_strict(stream, 256 << 20)
                    .await
                    .map_err(|e| format!("stream object {obj_key}: {e}"))?;
                dst_drv
                    .put(&obj_key, data, &mime)
                    .await
                    .map_err(|e| format!("write object {obj_key}: {e}"))?;
                copied_keys.push(obj_key.as_str());
                if !thumb_key.is_empty() && thumb_key != obj_key {
                    let (ts, _) = src_drv
                        .get(&thumb_key)
                        .await
                        .map_err(|e| format!("read thumbnail {thumb_key}: {e}"))?;
                    let tdata = omi_storage::collect_stream_strict(ts, 32 << 20)
                        .await
                        .map_err(|e| format!("stream thumbnail {thumb_key}: {e}"))?;
                    dst_drv
                        .put(&thumb_key, tdata, "image/webp")
                        .await
                        .map_err(|e| format!("write thumbnail {thumb_key}: {e}"))?;
                    copied_keys.push(thumb_key.as_str());
                }
                if !orig_key.is_empty() && orig_key != obj_key {
                    let (os, _) = src_drv
                        .get(&orig_key)
                        .await
                        .map_err(|e| format!("read original {orig_key}: {e}"))?;
                    let odata = omi_storage::collect_stream_strict(os, 256 << 20)
                        .await
                        .map_err(|e| format!("stream original {orig_key}: {e}"))?;
                    let om = if orig_mime.is_empty() {
                        mime.as_str()
                    } else {
                        orig_mime.as_str()
                    };
                    dst_drv
                        .put(&orig_key, odata, om)
                        .await
                        .map_err(|e| format!("write original {orig_key}: {e}"))?;
                    copied_keys.push(orig_key.as_str());
                }
                Ok(())
            }
            .await;
            match copy_ok {
                Ok(()) => {
                    // Atomically commit blob pointer swap + change state + progress counters
                    // (lock order: L1 omi:storage_migration -> L2 file_blobs -> photo_file_changes -> storage_migrations).
                    let committed: Res<bool> = try_tx!(self.pool, |tx| {
                        let moved = sql!(
                            exec tx,
                            "UPDATE file_blobs SET storage_id = $2 WHERE id = $1 AND storage_id = $3",
                            bid,
                            dst,
                            src
                        )?;
                        if moved != 1 {
                            return Ok(false);
                        }
                        debug_assert!(
                            FileChangeState::Staged.can_transition_to(FileChangeState::Committed)
                        );
                        sql!(
                            exec tx,
                            "UPDATE photo_file_changes SET state = $2, updated_at = now() WHERE id = $1",
                            change_id,
                            FileChangeState::Committed.as_str()
                        )?;
                        sql!(
                            exec tx,
                            "UPDATE storage_migrations SET migrated_blobs = migrated_blobs + 1, total_blobs = GREATEST(total_blobs, migrated_blobs + 1 + failed_blobs), last_blob_id = $2, updated_at = now() WHERE id = $1",
                            id,
                            bid
                        )?;
                        Ok(true)
                    });
                    match committed {
                        Ok(true) => {
                            any_mutated = true;
                            if del_src {
                                let _cleaned = self
                                    .cleanup_committed_source(
                                        change_id,
                                        src,
                                        src_drv.as_ref(),
                                        &obj_key,
                                        &thumb_key,
                                        &orig_key,
                                    )
                                    .await;
                            }
                        }
                        Ok(false) => {
                            self.rollback_staged_blob(
                                id,
                                bid,
                                change_id,
                                dst,
                                dst_drv.as_ref(),
                                &copied_keys,
                                format!("commit blob {bid}: source storage changed concurrently"),
                            )
                            .await?;
                        }
                        Err(e) => {
                            self.rollback_staged_blob(
                                id,
                                bid,
                                change_id,
                                dst,
                                dst_drv.as_ref(),
                                &copied_keys,
                                format!("commit blob {bid}: {e}"),
                            )
                            .await?;
                        }
                    }
                }
                Err(err) => {
                    self.rollback_staged_blob(
                        id,
                        bid,
                        change_id,
                        dst,
                        dst_drv.as_ref(),
                        &copied_keys,
                        err,
                    )
                    .await?;
                }
            }
        }
        if any_mutated && let Some(ref st) = self.settings {
            st.notify("photo:*").await;
        }
        self.get_migration(id).await
    }

    #[expect(clippy::too_many_arguments)]
    async fn reconcile_migration_changes(
        &self,
        mig_id: Uuid,
        src: Uuid,
        dst: Uuid,
        del_src: bool,
        src_drv: &dyn omi_storage::StorageDriver,
        dst_drv: &dyn omi_storage::StorageDriver,
        last_bid: &mut Option<Uuid>,
    ) -> Res<(bool, usize)> {
        let mut mutated = false;
        let staged_rows = sql!(
            all self.pool,
            "SELECT pfc.id, pfc.blob_id, pfc.old_object_key, fb.storage_id, COALESCE(fb.object_key, ''), COALESCE(fb.thumb_key, ''), COALESCE(fb.original_object_key, '') FROM photo_file_changes pfc LEFT JOIN file_blobs fb ON fb.id = pfc.blob_id WHERE pfc.migration_id = $1 AND pfc.state = 'staged' ORDER BY pfc.created_at ASC",
            mig_id
        )?;
        for r in staged_rows {
            let (cid, bid, pfc_key, cur_sid, obj_key, thumb_key, orig_key): (
                Uuid,
                Uuid,
                String,
                Option<Uuid>,
                String,
                String,
                String,
            ) = (
                r.get(0),
                r.get(1),
                r.get(2),
                r.get(3),
                r.get(4),
                r.get(5),
                r.get(6),
            );
            let eff_obj = if obj_key.is_empty() { pfc_key } else { obj_key };
            if cur_sid == Some(dst) {
                // Prior crash happened after blob storage_id moved to dst but before marking committed.
                // Promote to `'committed'` here; the `if del_src` loop below performs source cleanup once.
                try_tx!(self.pool, |tx| {
                    let upd = sql!(
                        exec tx,
                        "UPDATE photo_file_changes SET state = 'committed', updated_at = now() WHERE id = $1 AND state = 'staged'",
                        cid
                    )?;
                    if upd == 1 {
                        sql!(
                            exec tx,
                            "UPDATE storage_migrations SET migrated_blobs = migrated_blobs + 1, total_blobs = GREATEST(total_blobs, migrated_blobs + 1 + failed_blobs), last_blob_id = CASE WHEN last_blob_id IS NULL OR $2 > last_blob_id THEN $2 ELSE last_blob_id END, updated_at = now() WHERE id = $1",
                            mig_id,
                            bid
                        )?;
                    }
                    Ok(())
                })?;
                if last_bid.is_none_or(|cur| bid > cur) {
                    *last_bid = Some(bid);
                }
                mutated = true;
            } else {
                // Prior crash happened before DB commit: safely purge any unreferenced target copy and roll back change row so batch retries blob.
                if !orig_key.is_empty() && orig_key != eff_obj && orig_key != thumb_key {
                    let _ = safe_delete_unreferenced_key(&self.pool, dst_drv, dst, &orig_key).await;
                }
                if !thumb_key.is_empty() && thumb_key != eff_obj {
                    let _ =
                        safe_delete_unreferenced_key(&self.pool, dst_drv, dst, &thumb_key).await;
                }
                let _ = safe_delete_unreferenced_key(&self.pool, dst_drv, dst, &eff_obj).await;
                sql!(
                    exec self.pool,
                    "UPDATE photo_file_changes SET state = 'rolled_back', updated_at = now() WHERE id = $1 AND state = 'staged'",
                    cid
                )?;
            }
        }
        let mut uncleaned_committed = 0usize;
        if del_src {
            let uncleaned = sql!(
                all self.pool,
                "SELECT pfc.id, pfc.old_object_key, COALESCE(fb.object_key, ''), COALESCE(fb.thumb_key, ''), COALESCE(fb.original_object_key, '') FROM photo_file_changes pfc LEFT JOIN file_blobs fb ON fb.id = pfc.blob_id WHERE pfc.migration_id = $1 AND pfc.state = 'committed' ORDER BY pfc.created_at ASC",
                mig_id
            )?;
            for r in uncleaned {
                let (cid, pfc_key, obj_key, thumb_key, orig_key): (
                    Uuid,
                    String,
                    String,
                    String,
                    String,
                ) = (r.get(0), r.get(1), r.get(2), r.get(3), r.get(4));
                let eff_obj = if obj_key.is_empty() { pfc_key } else { obj_key };
                if !self
                    .cleanup_committed_source(cid, src, src_drv, &eff_obj, &thumb_key, &orig_key)
                    .await
                {
                    uncleaned_committed += 1;
                }
            }
        }
        Ok((mutated, uncleaned_committed))
    }

    async fn cleanup_committed_source(
        &self,
        change_id: Uuid,
        src: Uuid,
        src_drv: &dyn omi_storage::StorageDriver,
        obj_key: &str,
        thumb_key: &str,
        orig_key: &str,
    ) -> bool {
        let mut all_del = safe_delete_unreferenced_key(&self.pool, src_drv, src, obj_key).await;
        if !thumb_key.is_empty() && thumb_key != obj_key {
            all_del &= safe_delete_unreferenced_key(&self.pool, src_drv, src, thumb_key).await;
        }
        if !orig_key.is_empty() && orig_key != obj_key && orig_key != thumb_key {
            all_del &= safe_delete_unreferenced_key(&self.pool, src_drv, src, orig_key).await;
        }
        if !all_del {
            return false;
        }
        debug_assert!(FileChangeState::Committed.can_transition_to(FileChangeState::Cleaned));
        match sql!(
            exec self.pool,
            "UPDATE photo_file_changes SET state = $2, updated_at = now() WHERE id = $1",
            change_id,
            FileChangeState::Cleaned.as_str()
        ) {
            Ok(_) => true,
            Err(e) => {
                tracing::warn!(change_id = %change_id, err = %e, "mark photo_file_changes cleaned failed");
                false
            }
        }
    }

    #[expect(clippy::too_many_arguments)]
    async fn rollback_staged_blob(
        &self,
        mig_id: Uuid,
        bid: Uuid,
        change_id: Uuid,
        dst: Uuid,
        dst_drv: &dyn omi_storage::StorageDriver,
        copied_keys: &[&str],
        err_msg: String,
    ) -> Res {
        for key in copied_keys.iter().rev() {
            let _ = safe_delete_unreferenced_key(&self.pool, dst_drv, dst, key).await;
        }
        let err_snip = truncate_utf8(&err_msg, 500).to_string();
        try_tx!(self.pool, |tx| {
            sql!(
                exec tx,
                "UPDATE photo_file_changes SET state = 'rolled_back', updated_at = now() WHERE id = $1",
                change_id
            )?;
            sql!(
                exec tx,
                "UPDATE storage_migrations SET failed_blobs = failed_blobs + 1, total_blobs = GREATEST(total_blobs, migrated_blobs + failed_blobs + 1), last_blob_id = $2, error_msg = $3, updated_at = now() WHERE id = $1",
                mig_id,
                bid,
                err_snip
            )?;
            Ok(())
        })
    }

    async fn get_migration(&self, id: Uuid) -> Res<StorageMigrationDTO> {
        let r = sql!(
            req self.pool,
            || AppError::not_found("MIGRATION_NOT_FOUND", "migration not found"),
            "SELECT id::text, source_storage_id::text, target_storage_id::text, status, total_blobs, migrated_blobs, failed_blobs, delete_source, error_msg, created_at, updated_at FROM storage_migrations WHERE id = $1",
            id
        )?;
        Ok(scan_migration(r))
    }

    // ---- Custom Status Placeholder Images (`image_placeholders`) ----

    pub async fn list_placeholders(&self) -> Res<Vec<ImagePlaceholderDTO>> {
        let rows = sql!(
            all self.pool,
            "SELECT kind, mime_type, asset_url, octet_length(data), updated_at FROM image_placeholders ORDER BY kind ASC"
        )?;
        Ok(rows
            .into_iter()
            .map(|r| ImagePlaceholderDTO {
                kind: r.get(0),
                mime_type: r.get(1),
                asset_url: r.get(2),
                size_bytes: r.get::<_, i32>(3).max(0) as usize,
                updated_at: r.get(4),
            })
            .collect())
    }

    pub async fn set_placeholder(
        &self,
        kind: &str,
        mime_type: &str,
        data: &[u8],
        asset_url: &str,
    ) -> Res<ImagePlaceholderDTO> {
        let k = kind.trim().to_ascii_lowercase();
        chk(
            matches!(
                k.as_str(),
                "blocked" | "hotlink" | "quota_exceeded" | "not_found"
            ),
            "placeholder kind must be blocked, hotlink, quota_exceeded, or not_found",
        )?;
        chk(
            !data.is_empty() && data.len() <= (2 << 20),
            "placeholder image must be 1B..2MiB",
        )?;
        let sniffed =
            omi_media::sniff_image_format(data).ok_or_else(AppError::unsupported_file_type)?;
        let _ = mime_type;
        let clean_mime = sniffed.mime().to_string();
        let r = sql!(
            one self.pool,
            "INSERT INTO image_placeholders (kind, mime_type, data, asset_url, updated_at) VALUES ($1,$2,$3,$4,now()) ON CONFLICT (kind) DO UPDATE SET mime_type=EXCLUDED.mime_type, data=EXCLUDED.data, asset_url=EXCLUDED.asset_url, updated_at=now() RETURNING kind, mime_type, asset_url, octet_length(data), updated_at",
            k,
            clean_mime,
            data,
            truncate_utf8(asset_url.trim(), 512)
        )?;
        Ok(ImagePlaceholderDTO {
            kind: r.get(0),
            mime_type: r.get(1),
            asset_url: r.get(2),
            size_bytes: r.get::<_, i32>(3).max(0) as usize,
            updated_at: r.get(4),
        })
    }

    pub async fn get_placeholder(&self, kind: &str) -> Res<Option<(String, Vec<u8>)>> {
        let row = sql!(
            opt self.pool,
            "SELECT mime_type, data FROM image_placeholders WHERE kind = $1",
            kind.trim()
        )?;
        Ok(row.map(|r| (r.get(0), r.get(1))))
    }

    pub async fn delete_placeholder(&self, kind: &str) -> Res {
        sql!(
            exec self.pool,
            "DELETE FROM image_placeholders WHERE kind = $1",
            kind.trim()
        )?;
        Ok(())
    }
}

async fn dispatch_cdn_purge(provider: &str, cfg: &Value, urls: &[String]) -> Result<(), String> {
    let client = SafeHttpClient::strict(Dur::from_secs(15)).map_err(|e| e.to_string())?;
    let mut hdrs = BTreeMap::new();
    hdrs.insert("Content-Type".into(), "application/json".into());
    match provider.trim().to_ascii_lowercase().as_str() {
        "cloudflare" => {
            let zone = cfg
                .get("zone_id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            let tok = cfg.get("api_token").and_then(Value::as_str).unwrap_or("");
            if zone.is_empty() || tok.is_empty() {
                return Err("cloudflare zone_id and api_token are required".into());
            }
            if !zone
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
            {
                return Err("invalid cloudflare zone_id".into());
            }
            hdrs.insert("Authorization".into(), format!("Bearer {tok}"));
            let ep = format!("https://api.cloudflare.com/client/v4/zones/{zone}/purge_cache");
            let body = serde_json::to_vec(&json!({ "files": urls })).map_err(|e| e.to_string())?;
            let (st, _) = client
                .post_raw(&ep, body, &hdrs, 32 * 1024, "cloudflare purge")
                .await
                .map_err(|e| e.to_string())?;
            if (200..300).contains(&st) {
                Ok(())
            } else {
                Err(format!("cloudflare purge returned HTTP {st}"))
            }
        }
        "aliyun" | "tencent" | "qiniu" | "http" => {
            let ep = cfg.get("endpoint").and_then(Value::as_str).unwrap_or("");
            if ep.is_empty() {
                // No remote endpoint configured: mark complete when used in dry/local setups.
                return Ok(());
            }
            if let Some(tok) = cfg.get("auth_header").and_then(Value::as_str)
                && !tok.is_empty()
            {
                hdrs.insert("Authorization".into(), tok.into());
            }
            let body = serde_json::to_vec(&json!({ "provider": provider, "urls": urls }))
                .map_err(|e| e.to_string())?;
            let (st, _) = client
                .post_raw(ep, body, &hdrs, 32 * 1024, "cdn purge")
                .await
                .map_err(|e| e.to_string())?;
            if (200..300).contains(&st) {
                Ok(())
            } else {
                Err(format!("cdn purge returned HTTP {st}"))
            }
        }
        other => Err(format!("unsupported CDN provider {other:?}")),
    }
}

async fn safe_delete_unreferenced_key(
    pool: &PgPool,
    drv: &dyn omi_storage::StorageDriver,
    storage_id: Uuid,
    key: &str,
) -> bool {
    if key.is_empty() {
        return true;
    }
    let referenced: i64 = match sql!(
        val pool,
        "SELECT COUNT(*) FROM file_blobs WHERE storage_id = $1 AND (object_key = $2 OR thumb_key = $2 OR original_object_key = $2)",
        storage_id,
        key
    ) {
        Ok(n) => n,
        Err(e) => {
            tracing::warn!(storage_id = %storage_id, key, err = %e, "storage migration ref check failed; skipping delete");
            return false;
        }
    };
    if referenced != 0 {
        return false;
    }
    match drv.delete(key).await {
        Ok(()) => true,
        Err(e) => {
            tracing::warn!(storage_id = %storage_id, key, err = %e, "storage migration key delete failed");
            false
        }
    }
}

fn scan_domain(r: Row) -> StorageDomainDTO {
    StorageDomainDTO {
        id: r.get(0),
        storage_id: r.get(1),
        domain: r.get(2),
        access_mode: r.get(3),
        is_default: r.get(4),
        is_enabled: r.get(5),
        cdn_provider: r.get(6),
        created_at: r.get(7),
        updated_at: r.get(8),
    }
}

fn scan_cdn_refresh(r: Row) -> CdnRefreshDTO {
    CdnRefreshDTO {
        id: r.get(0),
        domain_id: r.get(1),
        provider: r.get(2),
        urls: decode_string_slice_json(Some(&r.get::<_, Value>(3))),
        status: r.get(4),
        attempts: r.get(5),
        max_attempts: r.get(6),
        last_error: r.get(7),
        completed_at: r.get(8),
        created_at: r.get(9),
    }
}

fn scan_migration(r: Row) -> StorageMigrationDTO {
    StorageMigrationDTO {
        id: r.get(0),
        source_storage_id: r.get(1),
        target_storage_id: r.get(2),
        status: r.get(3),
        total_blobs: r.get(4),
        migrated_blobs: r.get(5),
        failed_blobs: r.get(6),
        delete_source: r.get(7),
        error_msg: r.get(8),
        created_at: r.get(9),
        updated_at: r.get(10),
    }
}
