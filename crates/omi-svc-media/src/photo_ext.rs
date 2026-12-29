use omi_core::model::{AI_TASK_STATUS_STALE, BLOB_STATUS_ACTIVE, BLOB_STATUS_ORPHAN};
use omi_core::security_kit::{PHASH_SIMILAR_MAX_DISTANCE, phash_bands, phash_hamming};
use omi_media::analysis::{ImageVisualAnalysis, analyze_image_bytes};
use omi_media::sniff_image_format;
use sha2::{Digest as _, Sha256};

use crate::common::*;
use crate::factory::StorageFactory;
use crate::photo::PhotoService;

pub_dto! {
    pub struct BlockedHashDTO {
        pub id: String,
        pub phash: String,
        pub source_photo_id: Option<String>,
        pub reason: String,
        pub created_by: Option<String>,
        pub created_at: Ts,
    }
    pub struct TrashedPhotoDTO {
        #[serde(flatten)] pub photo: PhotoDTO,
        pub deleted_at: Option<Ts>,
        pub purge_after: Option<Ts>,
    }
    pub struct PhotoDailyStatDTO {
        pub date: String,
        pub requests: i64,
        pub bytes_sent: i64,
    }
    pub struct PhotoExtendedMetaDTO {
        pub photo_id: String,
        pub short_key: String,
        pub revision: i32,
        pub dominant_colors: Vec<String>,
        pub rgb_histogram: Option<Value>,
        pub has_gps: bool,
        pub taken_at: Option<Ts>,
        pub ocr_text: String,
        pub has_original: bool,
        pub aigc_metadata: Option<Value>,
    }
    pub struct GuestDeletionInfoDTO {
        pub short_key: String,
        pub original_name: String,
        pub thumbnail_url: String,
        pub created_at: Ts,
        pub expires_at: Option<Ts>,
    }
    pub struct DuplicateConflictDTO {
        pub code: String,
        pub message: String,
        pub existing_photo: PhotoDTO,
    }
    pub struct ReplacePhotoResult {
        pub photo: PhotoDTO,
        pub revision: i32,
        pub stale_ai_tasks: i64,
    }
}

priv_struct! {
    #[derive(Clone)]
    pub struct PhotoExtService {
        pool: PgPool,
        settings: OptSt,
        storage_factory: Option<Arc<StorageFactory>>,
        photo_svc: Arc<PhotoService>,
        url_signer: Option<URLSigner>,
        site_url: String,
        media_url: String,
    }
}
impl_opaque_debug!(PhotoExtService, site_url);

impl PhotoExtService {
    pub fn new(
        pool: PgPool,
        settings: OptSt,
        storage_factory: Option<Arc<StorageFactory>>,
        photo_svc: Arc<PhotoService>,
        url_signer: Option<URLSigner>,
        site_url: impl Into<String>,
        media_url: impl Into<String>,
    ) -> Self {
        Self {
            pool,
            settings,
            storage_factory,
            photo_svc,
            url_signer,
            site_url: trim_url(site_url),
            media_url: trim_url(media_url),
        }
    }

    // ---- 1. Explicit Duplicate Strategy (ask | allow | reuse) ----

    pub async fn find_user_duplicate_by_sha256(
        &self,
        uid_s: &str,
        sha256: &str,
    ) -> Res<Option<PhotoDTO>> {
        let Ok(uid) = Uuid::parse_str(uid_s.trim()) else {
            return Ok(None);
        };
        let pid_opt: Option<String> = sql!(
            opt_val self.pool,
            "SELECT pr.id::text FROM photo_routes pr JOIN file_blobs fb ON fb.id = pr.blob_id WHERE pr.user_id = $1 AND fb.sha256 = $2 AND pr.is_deleted = false ORDER BY pr.created_at DESC LIMIT 1",
            uid,
            sha256.trim()
        )?;
        match pid_opt {
            Some(pid) => self.photo_svc.get_photo(&pid, uid_s, false).await.map(Some),
            None => Ok(None),
        }
    }

    // ---- 2. 4-Band MIH Blocked Perceptual Hash Blacklist ----

    pub async fn check_phash_blocked(&self, phash: i64) -> Res<Option<String>> {
        let [b0, b1, b2, b3] = phash_bands(phash);
        let cands = sql!(
            all self.pool,
            "SELECT phash, reason FROM blocked_hashes WHERE band_0 = $1 OR band_1 = $2 OR band_2 = $3 OR band_3 = $4 LIMIT 256",
            b0,
            b1,
            b2,
            b3
        )?;
        for r in cands {
            let (cand_hash, reason): (i64, String) = (r.get(0), r.get(1));
            if phash_hamming(phash, cand_hash) <= PHASH_SIMILAR_MAX_DISTANCE {
                return Ok(Some(if reason.is_empty() {
                    "blocked perceptual hash match".into()
                } else {
                    reason
                }));
            }
        }
        Ok(None)
    }

    pub async fn ban_photo_hash(
        &self,
        photo_id_s: &str,
        admin_uid: &str,
        reason: &str,
    ) -> Res<BlockedHashDTO> {
        let pid = req_u(photo_id_s, "photo_id")?;
        let aid = Uuid::parse_str(admin_uid.trim()).ok();
        let phash: i64 = sql!(
            req_val self.pool,
            || AppError::unprocessable("PHASH_MISSING", "photo does not have a computed perceptual hash"),
            "SELECT fb.phash FROM photo_routes pr JOIN file_blobs fb ON fb.id = pr.blob_id WHERE pr.id = $1 AND fb.phash IS NOT NULL",
            pid
        )?;
        let [b0, b1, b2, b3] = phash_bands(phash);
        let row = sql!(
            one self.pool,
            "INSERT INTO blocked_hashes (phash, band_0, band_1, band_2, band_3, source_photo_id, reason, created_by) VALUES ($1,$2,$3,$4,$5,$6,$7,$8) ON CONFLICT (phash) DO UPDATE SET reason = EXCLUDED.reason RETURNING id::text, phash::text, source_photo_id::text, reason, created_by::text, created_at",
            phash,
            b0,
            b1,
            b2,
            b3,
            Some(pid),
            truncate_utf8(reason.trim(), 300),
            aid
        )?;
        Ok(BlockedHashDTO {
            id: row.get(0),
            phash: row.get(1),
            source_photo_id: row.get(2),
            reason: row.get(3),
            created_by: row.get(4),
            created_at: row.get(5),
        })
    }

    pub async fn list_blocked_hashes(&self, limit: i64) -> Res<Vec<BlockedHashDTO>> {
        sql!(
            map self.pool,
            |r| BlockedHashDTO {
                id: r.get(0),
                phash: r.get(1),
                source_photo_id: r.get(2),
                reason: r.get(3),
                created_by: r.get(4),
                created_at: r.get(5),
            },
            "SELECT id::text, phash::text, source_photo_id::text, reason, created_by::text, created_at FROM blocked_hashes ORDER BY created_at DESC LIMIT $1",
            clamp_lim(limit, 50, 200)
        )
    }

    pub async fn delete_blocked_hash(&self, id_s: &str) -> Res {
        sql!(
            exec_req self.pool,
            || AppError::not_found("BLOCKED_HASH_NOT_FOUND", "blocked hash not found"),
            "DELETE FROM blocked_hashes WHERE id = $1",
            req_u(id_s, "blocked_hash_id")?
        )
    }

    // ---- 3. 4-Band MIH Similar Photo Detection ----

    pub async fn find_similar_photos(
        &self,
        photo_id_s: &str,
        actor: &str,
        is_admin: bool,
        limit: usize,
    ) -> Res<Vec<PhotoDTO>> {
        let pid = req_u(photo_id_s, "photo_id")?;
        let row = sql!(
            req self.pool,
            AppError::photo_not_found,
            "SELECT pr.user_id::text, fb.phash FROM photo_routes pr JOIN file_blobs fb ON fb.id = pr.blob_id WHERE pr.id = $1 AND pr.is_deleted = false",
            pid
        )?;
        let (owner_opt, phash_opt): (Option<String>, Option<i64>) = (row.get(0), row.get(1));
        if !is_admin && owner_opt.as_deref() != Some(actor.trim()) {
            return Err(AppError::photo_forbidden());
        }
        let Some(phash) = phash_opt else {
            return Ok(Vec::new());
        };
        let [b0, b1, b2, b3] = phash_bands(phash);
        let owner_u = owner_opt.as_deref().and_then(|s| Uuid::parse_str(s).ok());
        let cands = sql!(
            all self.pool,
            "SELECT pr.id::text, fb.phash FROM photo_routes pr JOIN file_blobs fb ON fb.id = pr.blob_id WHERE pr.id <> $1 AND pr.is_deleted = false AND ($2::uuid IS NULL OR pr.user_id = $2) AND fb.phash IS NOT NULL AND (fb.phash_band_0 = $3 OR fb.phash_band_1 = $4 OR fb.phash_band_2 = $5 OR fb.phash_band_3 = $6) LIMIT 200",
            pid,
            owner_u,
            b0,
            b1,
            b2,
            b3
        )?;
        let mut ranked: Vec<(u32, String)> = cands
            .into_iter()
            .filter_map(|r| {
                let id: String = r.get(0);
                let ch: i64 = r.get(1);
                let dist = phash_hamming(phash, ch);
                (dist <= PHASH_SIMILAR_MAX_DISTANCE).then_some((dist, id))
            })
            .collect();
        ranked.sort_by_key(|(d, _)| *d);
        ranked.truncate(limit.clamp(1, 20));
        let mut out = Vec::with_capacity(ranked.len());
        for (_, cid) in ranked {
            if let Ok(dto) = self.photo_svc.get_photo(&cid, actor, is_admin).await {
                out.push(dto);
            }
        }
        Ok(out)
    }

    pub async fn find_top_similar_key(
        &self,
        uid_s: &str,
        exclude_pid: &str,
        phash: i64,
    ) -> Option<String> {
        let uid = Uuid::parse_str(uid_s.trim()).ok()?;
        let ex_pid = Uuid::parse_str(exclude_pid.trim()).ok()?;
        let [b0, b1, b2, b3] = phash_bands(phash);
        let rows = sql!(
            all self.pool,
            "SELECT pr.short_key, fb.phash FROM photo_routes pr JOIN file_blobs fb ON fb.id = pr.blob_id WHERE pr.user_id = $1 AND pr.id <> $2 AND pr.is_deleted = false AND fb.phash IS NOT NULL AND (fb.phash_band_0 = $3 OR fb.phash_band_1 = $4 OR fb.phash_band_2 = $5 OR fb.phash_band_3 = $6) LIMIT 64",
            uid,
            ex_pid,
            b0,
            b1,
            b2,
            b3
        )
        .ok()?;
        rows.into_iter()
            .filter_map(|r| {
                let sk: String = r.get(0);
                let ch: i64 = r.get(1);
                let d = phash_hamming(phash, ch);
                (d <= PHASH_SIMILAR_MAX_DISTANCE).then_some((d, sk))
            })
            .min_by_key(|(d, _)| *d)
            .map(|(_, sk)| sk)
    }

    /// Synchronously writes the 4-band MIH pHash columns so similarity search works immediately
    /// after upload without waiting for background visual analysis.
    pub async fn write_phash_bands(&self, blob_id_s: &str, phash: i64) {
        let Ok(bid) = Uuid::parse_str(blob_id_s.trim()) else {
            return;
        };
        let [b0, b1, b2, b3] = phash_bands(phash);
        if let Err(e) = sql!(
            exec self.pool,
            "UPDATE file_blobs SET phash_band_0 = $2, phash_band_1 = $3, phash_band_2 = $4, phash_band_3 = $5 WHERE id = $1 AND phash_band_0 IS NULL",
            bid,
            b0,
            b1,
            b2,
            b3
        ) {
            tracing::warn!(blob_id = %bid, err = %e, "write phash bands failed");
        }
    }

    // ---- 4. Persist Blob 4-Band pHash, Visual Analysis, AIGC & keep_original ----

    pub async fn enrich_uploaded_photo(
        &self,
        photo_id_s: &str,
        blob_id_s: &str,
        raw_bytes: &[u8],
        phash: Option<i64>,
        raw_exif: Option<&serde_json::Map<String, Value>>,
        original_key: Option<(&str, i64, &str)>,
    ) {
        let Ok(bid) = Uuid::parse_str(blob_id_s.trim()) else {
            return;
        };
        let Ok(pid) = Uuid::parse_str(photo_id_s.trim()) else {
            return;
        };
        let analysis: ImageVisualAnalysis = match sniff_image_format(raw_bytes) {
            Some(fmt) => {
                let b_owned = raw_bytes.to_vec();
                let ex_owned = raw_exif.cloned();
                tokio::task::spawn_blocking(move || {
                    analyze_image_bytes(&b_owned, fmt, ex_owned.as_ref(), 64_000_000)
                })
                .await
                .unwrap_or_default()
            }
            None => ImageVisualAnalysis::default(),
        };
        let bands = phash.map(phash_bands);
        let (b0, b1, b2, b3) = bands.map_or((None, None, None, None), |b| {
            (Some(b[0]), Some(b[1]), Some(b[2]), Some(b[3]))
        });
        let colors_v =
            serde_json::to_value(&analysis.dominant_colors).unwrap_or_else(|_| json!([]));
        let hist_v = analysis
            .rgb_histogram
            .as_ref()
            .and_then(|h| serde_json::to_value(h).ok());
        let taken_ts = analysis
            .taken_at
            .as_deref()
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            .map(|dt| dt.with_timezone(&Utc));
        let (ok_key, ok_sz, ok_mime) = original_key.unwrap_or(("", 0, ""));

        if let Err(e) = sql!(
            exec self.pool,
            "UPDATE file_blobs SET phash_band_0 = COALESCE($2, phash_band_0), phash_band_1 = COALESCE($3, phash_band_1), phash_band_2 = COALESCE($4, phash_band_2), phash_band_3 = COALESCE($5, phash_band_3), dominant_colors = $6, rgb_histogram = COALESCE($7, rgb_histogram), has_gps = $8, taken_at = COALESCE($9, taken_at), original_object_key = CASE WHEN $10::text <> '' THEN $10::text ELSE original_object_key END, original_size_bytes = CASE WHEN $11::bigint > 0 THEN $11::bigint ELSE original_size_bytes END, original_mime_type = CASE WHEN $12::text <> '' THEN $12::text ELSE original_mime_type END WHERE id = $1",
            bid,
            b0,
            b1,
            b2,
            b3,
            colors_v,
            hist_v,
            analysis.has_gps,
            taken_ts,
            ok_key,
            ok_sz,
            ok_mime
        ) {
            tracing::warn!(blob_id = %bid, err = %e, "enrich uploaded photo blob failed");
        }

        if let Some(aigc) = analysis.aigc_metadata {
            let raw_v: Value = serde_json::from_str(&aigc.raw_json).unwrap_or_else(|_| json!({}));
            if let Err(e) = sql!(
                exec self.pool,
                "INSERT INTO photo_aigc_metadata (photo_id, label, content_producer, produce_id, raw_metadata) VALUES ($1,$2,$3,$4,$5) ON CONFLICT (photo_id) DO UPDATE SET label=EXCLUDED.label, content_producer=EXCLUDED.content_producer, produce_id=EXCLUDED.produce_id, raw_metadata=EXCLUDED.raw_metadata",
                pid,
                aigc.label,
                aigc.content_producer,
                aigc.produce_id,
                raw_v
            ) {
                tracing::warn!(photo_id = %pid, err = %e, "persist photo AIGC metadata failed");
            }
        }
    }

    pub async fn get_photo_extended_meta(
        &self,
        photo_id_s: &str,
        actor: &str,
        is_admin: bool,
    ) -> Res<PhotoExtendedMetaDTO> {
        let pid = req_u(photo_id_s, "photo_id")?;
        let r = sql!(
            req self.pool,
            AppError::photo_not_found,
            "SELECT pr.id::text, pr.short_key, pr.user_id::text, pr.visibility, pr.scan_status, pr.revision, pr.ocr_text, fb.dominant_colors, fb.rgb_histogram, fb.has_gps, fb.taken_at, (fb.original_object_key <> ''), (SELECT row_to_json(a) FROM photo_aigc_metadata a WHERE a.photo_id = pr.id) FROM photo_routes pr JOIN file_blobs fb ON fb.id = pr.blob_id WHERE pr.id = $1 AND pr.is_deleted = false",
            pid
        )?;
        let owner: Option<String> = r.get(2);
        let vis: String = r.get(3);
        let scan: String = r.get(4);
        let is_own = !actor.trim().is_empty() && owner.as_deref() == Some(actor.trim());
        if !is_admin && !is_own {
            ensure!(
                vis == "public" && scan == "passed",
                AppError::photo_forbidden()
            );
        }
        Ok(PhotoExtendedMetaDTO {
            photo_id: r.get(0),
            short_key: r.get(1),
            revision: r.get(5),
            ocr_text: r.get(6),
            dominant_colors: decode_string_slice_value(&r.get::<_, Value>(7)),
            rgb_histogram: r.get(8),
            has_gps: r.get(9),
            taken_at: r.get(10),
            has_original: r.get(11),
            aigc_metadata: r.get(12),
        })
    }

    // ---- 5. Guest Self-Deletion Link ----

    pub async fn issue_guest_deletion_token(&self, photo_id_s: &str) -> Res<String> {
        let pid = req_u(photo_id_s, "photo_id")?;
        let plain = crypto::random_hex(24)?;
        let hash = crypto::sha256_hex(plain.as_bytes());
        let exp = Utc::now() + Duration::days(30);
        sql!(
            exec self.pool,
            "INSERT INTO guest_deletion_tokens (token_hash, photo_id, expires_at) VALUES ($1, $2, $3)",
            hash,
            pid,
            exp
        )?;
        Ok(plain)
    }

    pub async fn get_guest_deletion_info(&self, token: &str) -> Res<GuestDeletionInfoDTO> {
        let hash = crypto::sha256_hex(token.trim().as_bytes());
        let row = sql!(
            req self.pool,
            || AppError::not_found("GUEST_TOKEN_INVALID", "deletion link is invalid or already used"),
            "SELECT pr.short_key, COALESCE(pd.original_name, ''), pr.created_at, gdt.expires_at, fb.ext FROM guest_deletion_tokens gdt JOIN photo_routes pr ON pr.id = gdt.photo_id JOIN file_blobs fb ON fb.id = pr.blob_id LEFT JOIN photo_details_hot pd ON pd.photo_id = pr.id WHERE gdt.token_hash = $1 AND gdt.consumed_at IS NULL AND pr.is_deleted = false AND (gdt.expires_at IS NULL OR gdt.expires_at > now())",
            hash
        )?;
        let sk: String = row.get(0);
        let ext: String = row.get(4);
        let base = media_base_url(&self.settings, &self.media_url, &self.site_url).await;
        Ok(GuestDeletionInfoDTO {
            thumbnail_url: format!("{base}/i/{sk}.{ext}?thumb=1"),
            short_key: sk,
            original_name: row.get(1),
            created_at: row.get(2),
            expires_at: row.get(3),
        })
    }

    pub async fn confirm_guest_deletion(&self, token: &str) -> Res<String> {
        let hash = crypto::sha256_hex(token.trim().as_bytes());
        let pid: String = sql!(
            req_val self.pool,
            || AppError::not_found("GUEST_TOKEN_INVALID", "deletion link is invalid or already used"),
            "UPDATE guest_deletion_tokens SET consumed_at = now() WHERE token_hash = $1 AND consumed_at IS NULL AND (expires_at IS NULL OR expires_at > now()) RETURNING photo_id::text",
            hash
        )?;
        self.photo_svc
            .delete_photos(std::slice::from_ref(&pid), "", true)
            .await?;
        Ok(pid)
    }

    // ---- 6. Recycle Bin (Soft-Trash, List, Restore, Purge, Empty) ----

    pub async fn soft_trash_photos(
        &self,
        ids: &[String],
        actor: &str,
        is_admin: bool,
        retention_days: i32,
    ) -> Res<usize> {
        let days = retention_days.clamp(1, 365);
        let purge_after = Utc::now() + Duration::days(i64::from(days));
        let clean = dedup_clean_ids(ids);
        let uuids = req_us(&clean, "photo_id")?;
        let count = self.photo_svc.delete_photos(ids, actor, is_admin).await?;
        if count > 0 {
            sql!(
                exec self.pool,
                "UPDATE photo_routes SET deleted_at = COALESCE(deleted_at, now()), purge_after = $2 WHERE id = ANY($1) AND is_deleted = true",
                uuids,
                purge_after
            )?;
        }
        Ok(count)
    }

    pub async fn list_trash(
        &self,
        uid_s: &str,
        pg: i64,
        pp: i64,
    ) -> Res<(Vec<TrashedPhotoDTO>, i64)> {
        let uid = req_u(uid_s, "user_id")?;
        let (pg, pp) = omi_core::db::clamp_page(pg, pp, 24, 100);
        let off = (pg - 1) * pp;
        let tot: i64 = sql!(
            val self.pool,
            "SELECT COUNT(*) FROM photo_routes WHERE user_id = $1 AND is_deleted = true AND deleted_at IS NOT NULL",
            uid
        )?;
        let q = format!(
            "SELECT {PHOTO_LIST_COLS}, pr.deleted_at, pr.purge_after FROM {PHOTO_JOIN} WHERE pr.user_id = $1 AND pr.is_deleted = true AND pr.deleted_at IS NOT NULL ORDER BY pr.deleted_at DESC LIMIT $2 OFFSET $3"
        );
        let rows = sql!(all self.pool, &q, uid, pp, off)?;
        let base = media_base_url(&self.settings, &self.media_url, &self.site_url).await;
        let items = scan_hydrate(
            (&self.pool, base.as_str(), self.url_signer.as_ref(), false),
            &rows,
            false,
            |photo, r| TrashedPhotoDTO {
                photo,
                deleted_at: r.get(28),
                purge_after: r.get(29),
            },
            |it| &mut it.photo,
        )
        .await;
        Ok((items, tot))
    }

    /// Restores trashed photos while preserving ALL 24 DB relational invariants
    /// (`file_blobs.ref_count`, `status`, `orphaned_at`, `users.used_capacity`).
    pub async fn restore_photos(&self, uid_s: &str, ids: &[String], is_admin: bool) -> Res<usize> {
        let uuids = sort_dedup(req_us(&dedup_clean_ids(ids), "photo_id")?);
        ret_if!(uuids.is_empty(), Ok(0));
        let act = (!is_admin).then(|| req_u(uid_s, "user_id")).transpose()?;
        let (restored, keys): (usize, Vec<String>) = try_tx!(self.pool, |tx| {
            let rows = sql!(
                all tx,
                "SELECT id, short_key, blob_id, user_id FROM photo_routes WHERE id = ANY($1) AND ($2::uuid IS NULL OR user_id = $2) AND is_deleted = true AND deleted_at IS NOT NULL ORDER BY id ASC FOR UPDATE",
                uuids,
                act
            )?;
            ret_if!(rows.is_empty(), Ok((0, Vec::new())));
            let mut pids = Vec::with_capacity(rows.len());
            let mut keys = Vec::with_capacity(rows.len());
            let mut blob_counts: BTreeMap<Uuid, i32> = BTreeMap::new();
            let mut user_blobs: Vec<(Option<Uuid>, Uuid)> = Vec::with_capacity(rows.len());
            for r in &rows {
                let (pid, sk, bid, own): (Uuid, String, Uuid, Option<Uuid>) =
                    (r.get(0), r.get(1), r.get(2), r.get(3));
                pids.push(pid);
                keys.push(sk);
                *blob_counts.entry(bid).or_insert(0) += 1;
                user_blobs.push((own, bid));
            }
            let bids: Vec<Uuid> = blob_counts.keys().copied().collect();
            let fb_rows = sql!(
                all tx,
                "SELECT id, size_bytes, status FROM file_blobs WHERE id = ANY($1) ORDER BY id ASC FOR UPDATE",
                bids
            )?;
            let mut sz_map: HashMap<Uuid, i64> = HashMap::with_capacity(fb_rows.len());
            for r in fb_rows {
                let (bid, sz, st): (Uuid, i64, String) = (r.get(0), r.get(1), r.get(2));
                ensure!(
                    st == BLOB_STATUS_ACTIVE || st == BLOB_STATUS_ORPHAN,
                    AppError::gone(
                        "BLOB_PURGED",
                        "underlying photo blob is no longer restorable"
                    )
                );
                sz_map.insert(bid, sz);
            }
            let mut user_add: BTreeMap<Uuid, i64> = BTreeMap::new();
            for (own, bid) in user_blobs {
                if let (Some(u), Some(&sz)) = (own, sz_map.get(&bid)) {
                    *user_add.entry(u).or_insert(0) += sz;
                }
            }
            // Lock order: L5 photo_routes -> L6 file_blobs -> L7 users (ORDER BY id ASC).
            if !user_add.is_empty() {
                let uids: Vec<Uuid> = user_add.keys().copied().collect();
                let urows = sql!(
                    all tx,
                    "SELECT users.id, users.used_capacity, users.base_capacity + COALESCE((SELECT SUM(capacity_bytes) FROM user_capacities WHERE user_id = users.id AND started_at <= now() AND (expired_at IS NULL OR expired_at > now())), 0)::bigint FROM users WHERE users.id = ANY($1) ORDER BY users.id ASC FOR UPDATE",
                    uids
                )?;
                if !is_admin {
                    for ur in &urows {
                        let (u, used, cap): (Uuid, i64, i64) = (ur.get(0), ur.get(1), ur.get(2));
                        let add_b = user_add.get(&u).copied().unwrap_or(0);
                        ensure!(
                            used.saturating_add(add_b) <= cap,
                            AppError::quota_exceeded()
                        );
                    }
                }
            }
            for (bid, delta) in &blob_counts {
                sql!(
                    exec tx,
                    "UPDATE file_blobs SET ref_count = ref_count + $2, status = CASE WHEN status = $3 THEN $4 ELSE status END, orphaned_at = NULL WHERE id = $1",
                    bid,
                    delta,
                    BLOB_STATUS_ORPHAN,
                    BLOB_STATUS_ACTIVE
                )?;
            }
            sql!(
                exec tx,
                "UPDATE photo_routes SET is_deleted = false, deleted_at = NULL, purge_after = NULL WHERE id = ANY($1)",
                pids
            )?;
            for (u, add_b) in user_add {
                sql!(
                    exec tx,
                    "UPDATE users SET used_capacity = used_capacity + $2, updated_at = now() WHERE id = $1",
                    u,
                    add_b
                )?;
            }
            Ok((pids.len(), keys))
        })?;
        if !keys.is_empty() {
            self.photo_svc.invalidate_delivery(&keys).await;
        }
        Ok(restored)
    }

    pub async fn purge_trash(&self, uid_s: &str, ids: &[String], is_admin: bool) -> Res<usize> {
        let uuids = sort_dedup(req_us(&dedup_clean_ids(ids), "photo_id")?);
        ret_if!(uuids.is_empty(), Ok(0));
        let act = (!is_admin).then(|| req_u(uid_s, "user_id")).transpose()?;
        let n = sql!(
            exec self.pool,
            "UPDATE photo_routes SET deleted_at = NULL, purge_after = NULL WHERE id = ANY($1) AND ($2::uuid IS NULL OR user_id = $2) AND is_deleted = true AND deleted_at IS NOT NULL",
            uuids,
            act
        )?;
        Ok(n as usize)
    }

    pub async fn empty_trash(&self, uid_s: &str) -> Res<usize> {
        let uid = req_u(uid_s, "user_id")?;
        let n = sql!(
            exec self.pool,
            "UPDATE photo_routes SET deleted_at = NULL, purge_after = NULL WHERE user_id = $1 AND is_deleted = true AND deleted_at IS NOT NULL",
            uid
        )?;
        Ok(n as usize)
    }

    pub async fn read_trashed_preview(
        &self,
        photo_id_s: &str,
        actor: &str,
        is_admin: bool,
    ) -> Res<(String, Bytes)> {
        let pid = req_u(photo_id_s, "photo_id")?;
        let row = sql!(
            req self.pool,
            AppError::photo_not_found,
            "SELECT pr.user_id::text, fb.storage_id::text, fb.object_key, fb.thumb_key, fb.mime_type FROM photo_routes pr JOIN file_blobs fb ON fb.id = pr.blob_id WHERE pr.id = $1 AND pr.is_deleted = true AND pr.deleted_at IS NOT NULL",
            pid
        )?;
        let (owner, sid, obj_key, thumb_key, mime): (
            Option<String>,
            String,
            String,
            String,
            String,
        ) = (row.get(0), row.get(1), row.get(2), row.get(3), row.get(4));
        if !is_admin && owner.as_deref() != Some(actor.trim()) {
            return Err(AppError::photo_forbidden());
        }
        let sf = req_dep(&self.storage_factory, AppError::storage_unavailable)?;
        let (drv, _) = sf.for_storage_id(&sid).await?;
        let key = if !thumb_key.is_empty() {
            thumb_key
        } else {
            obj_key
        };
        let (stream, _) = drv
            .get(&key)
            .await
            .map_err(|_| AppError::photo_not_found())?;
        let data = omi_storage::collect_stream_strict(stream, 32 << 20)
            .await
            .map_err(|_| AppError::photo_not_found())?;
        let ct = omi_media::sniff_image_format(&data)
            .map(|f| f.mime().to_string())
            .unwrap_or(mime);
        Ok((ct, data))
    }

    pub async fn cleanup_expired_trash(&self) -> Res<usize> {
        let n = sql!(
            exec self.pool,
            "UPDATE photo_routes SET deleted_at = NULL, purge_after = NULL WHERE is_deleted = true AND deleted_at IS NOT NULL AND purge_after IS NOT NULL AND purge_after <= now()"
        )?;
        Ok(n as usize)
    }

    // ---- 7. In-Place Photo Replacement (keep short_key, bump revision, mark AI stale) ----

    pub async fn replace_photo(
        &self,
        photo_id_s: &str,
        actor: &str,
        is_admin: bool,
        new_bytes: &[u8],
    ) -> Res<ReplacePhotoResult> {
        let pid = req_u(photo_id_s, "photo_id")?;
        chk(!new_bytes.is_empty(), "replacement image payload is empty")?;
        let fmt = sniff_image_format(new_bytes).ok_or_else(AppError::unsupported_file_type)?;
        let probe = omi_media::protocol::probe_and_guard_image(new_bytes, 100_000_000)
            .map_err(|_| AppError::unsupported_file_type())?;

        // Compute pHash before writing to storage and enforce blocked perceptual hash blacklist!
        let new_bytes_owned = new_bytes.to_vec();
        let computed_phash: Option<i64> = tokio::task::spawn_blocking(move || {
            omi_media::analysis::compute_phash_from_bytes(&new_bytes_owned, fmt, 100_000_000)
        })
        .await
        .ok()
        .flatten();
        if let Some(ph) = computed_phash
            && self.check_phash_blocked(ph).await?.is_some()
        {
            return Err(AppError::content_blocked_hash());
        }
        let bands = computed_phash.map(phash_bands);
        let (b0, b1, b2, b3) = bands.map_or((None, None, None, None), |b| {
            (Some(b[0]), Some(b[1]), Some(b[2]), Some(b[3]))
        });

        let pre_row = sql!(
            req self.pool,
            AppError::photo_not_found,
            "SELECT pr.short_key, pr.user_id::text, fb.storage_id::text, fb.size_bytes FROM photo_routes pr JOIN file_blobs fb ON fb.id = pr.blob_id WHERE pr.id = $1 AND pr.is_deleted = false",
            pid
        )?;
        let (pre_sk, pre_own_opt, sid_s, pre_old_sz): (String, Option<String>, String, i64) = (
            pre_row.get(0),
            pre_row.get(1),
            pre_row.get(2),
            pre_row.get(3),
        );
        if !is_admin && pre_own_opt.as_deref() != Some(actor.trim()) {
            return Err(AppError::photo_forbidden());
        }
        let new_sz = new_bytes.len() as i64;
        if !is_admin
            && new_sz > pre_old_sz
            && let Some(ref own_s) = pre_own_opt
            && let Ok(own_u) = Uuid::parse_str(own_s)
        {
            let delta = new_sz - pre_old_sz;
            let q =
                format!("SELECT (used_capacity + $2) <= {USER_CAP_SQL} FROM users WHERE id = $1");
            if let Some(ok) = sql!(opt_val self.pool, &q, own_u, delta)? as Option<bool> {
                ensure!(ok, AppError::quota_exceeded());
            }
        }
        let sf = req_dep(&self.storage_factory, AppError::storage_unavailable)?;
        let (drv, st) = sf.for_storage_id(&sid_s).await?;
        let sid_u = req_u(&sid_s, "storage_id")?;

        let sha = hex::encode(Sha256::digest(new_bytes));
        let md5_s = hex::encode(md5::Md5::digest(new_bytes));
        let new_key = format!(
            "replaced/{}/{}-{}.{}",
            Utc::now().format("%Y/%m"),
            pre_sk,
            crypto::random_hex(6)?,
            fmt.ext()
        );
        drv.put(&new_key, Bytes::copy_from_slice(new_bytes), fmt.mime())
            .await
            .map_err(|e| AppError::bad_gateway("STORAGE_WRITE_FAILED", e.to_string()))?;

        // Lock order: L5 photo_routes -> L6 file_blobs -> L7 users (prevents concurrent replace_photo corruption).
        let tx_res: Res<(String, Uuid, i32, i64)> = try_tx!(self.pool, |tx| {
            let pr_row = sql!(
                req tx,
                AppError::photo_not_found,
                "SELECT short_key, user_id, blob_id, revision FROM photo_routes WHERE id = $1 AND is_deleted = false FOR UPDATE",
                pid
            )?;
            let (sk, own_u_opt, old_bid, old_rev): (String, Option<Uuid>, Uuid, i32) =
                (pr_row.get(0), pr_row.get(1), pr_row.get(2), pr_row.get(3));
            if !is_admin && own_u_opt.map(|u| u.to_string()).as_deref() != Some(actor.trim()) {
                return Err(AppError::photo_forbidden());
            }
            let fb_row = sql!(
                req tx,
                AppError::photo_not_found,
                "SELECT storage_id, object_key, size_bytes FROM file_blobs WHERE id = $1 FOR UPDATE",
                old_bid
            )?;
            let (old_sid, old_obj, old_sz): (Uuid, String, i64) =
                (fb_row.get(0), fb_row.get(1), fb_row.get(2));
            let delta = new_sz - old_sz;
            if let Some(own_u) = own_u_opt {
                let uq = format!(
                    "SELECT used_capacity, {USER_CAP_SQL} FROM users WHERE id = $1 FOR UPDATE"
                );
                let ur = sql!(req tx, AppError::user_not_found, &uq, own_u)?;
                let (used, cap): (i64, i64) = (ur.get(0), ur.get(1));
                if !is_admin && delta > 0 {
                    ensure!(
                        used.saturating_add(delta) <= cap,
                        AppError::quota_exceeded()
                    );
                }
            }
            let new_bid: Uuid = sql!(
                val tx,
                "INSERT INTO file_blobs (storage_id, sha256, md5, object_key, thumb_key, size_bytes, width, height, mime_type, ext, phash, phash_band_0, phash_band_1, phash_band_2, phash_band_3, ref_count, status) VALUES ($1,$2,$3,$4,'',$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,1,'active') RETURNING id",
                sid_u,
                sha,
                md5_s,
                new_key,
                new_sz,
                probe.width as i32,
                probe.height as i32,
                fmt.mime(),
                fmt.ext(),
                computed_phash,
                b0,
                b1,
                b2,
                b3
            )?;
            let new_rev = old_rev + 1;
            sql!(
                exec tx,
                "UPDATE photo_routes SET blob_id = $2, revision = $3 WHERE id = $1",
                pid,
                new_bid,
                new_rev
            )?;
            sql!(
                exec tx,
                "UPDATE file_blobs SET ref_count = GREATEST(0, ref_count - 1), status = CASE WHEN ref_count - 1 <= 0 THEN 'orphan' ELSE status END, orphaned_at = CASE WHEN ref_count - 1 <= 0 THEN COALESCE(orphaned_at, now()) ELSE orphaned_at END WHERE id = $1",
                old_bid
            )?;
            if let Some(own_u) = own_u_opt {
                sql!(
                    exec tx,
                    "UPDATE users SET used_capacity = GREATEST(0, used_capacity + $2), updated_at = now() WHERE id = $1",
                    own_u,
                    delta
                )?;
            }
            sql!(
                exec tx,
                "INSERT INTO photo_file_changes (blob_id, op_type, old_storage_id, old_object_key, new_storage_id, new_object_key, state) VALUES ($1, 'replacement', $2, $3, $4, $5, 'committed')",
                new_bid,
                old_sid,
                old_obj,
                sid_u,
                new_key
            )?;
            let stale_cnt = sql!(
                exec tx,
                "UPDATE ai_tasks_hot SET status = $2, result = jsonb_set(COALESCE(result, '{}'::jsonb), '{suggestion_status}', '\"stale\"'::jsonb, true) WHERE photo_id = $1 AND status IN ('pending','running')",
                pid,
                AI_TASK_STATUS_STALE
            )? as i64;
            sql!(
                exec tx,
                "UPDATE ai_tasks_hot SET result = jsonb_set(COALESCE(result, '{}'::jsonb), '{suggestion_status}', '\"stale\"'::jsonb, true) WHERE photo_id = $1 AND status = 'completed'",
                pid
            )?;
            sql!(
                exec tx,
                "UPDATE ai_task_meta SET suggestion_status = 'stale', updated_at = now() WHERE photo_id = $1 AND photo_revision < $2",
                pid,
                new_rev
            )?;
            Ok((sk, new_bid, new_rev, stale_cnt))
        });
        let (sk, new_bid, new_rev, stale_cnt) = match tx_res {
            Ok(v) => v,
            Err(err) => {
                if let Err(de) = drv.delete(&new_key).await {
                    tracing::warn!(key = %new_key, err = %de, "cleanup replaced object after tx failure failed");
                }
                return Err(err);
            }
        };

        let _ = st;
        self.enrich_uploaded_photo(
            &pid.to_string(),
            &new_bid.to_string(),
            new_bytes,
            computed_phash,
            None,
            None,
        )
        .await;
        self.photo_svc.invalidate_delivery(&[sk]).await;
        let dto = self
            .photo_svc
            .get_photo(photo_id_s, actor, is_admin)
            .await?;
        Ok(ReplacePhotoResult {
            photo: dto,
            revision: new_rev,
            stale_ai_tasks: stale_cnt,
        })
    }

    // ---- 8. Per-Photo Daily Visit Stats ----

    pub async fn get_photo_daily_stats(
        &self,
        photo_id_s: &str,
        actor: &str,
        is_admin: bool,
        days: i32,
        timezone: &str,
    ) -> Res<Vec<PhotoDailyStatDTO>> {
        let pid = req_u(photo_id_s, "photo_id")?;
        let owner: Option<String> = sql!(
            req_val self.pool,
            AppError::photo_not_found,
            "SELECT user_id::text FROM photo_routes WHERE id = $1 AND is_deleted = false",
            pid
        )?;
        if !is_admin && owner.as_deref() != Some(actor.trim()) {
            return Err(AppError::photo_forbidden());
        }
        let d = days.clamp(1, 90);
        let tz = omi_core::security_kit::sanitize_timezone(timezone);
        let rows = sql!(
            all self.pool,
            "SELECT to_char((accessed_at AT TIME ZONE $3)::date, 'YYYY-MM-DD'), COUNT(*)::bigint, COALESCE(SUM(bytes_sent), 0)::bigint FROM v_photo_access_logs WHERE photo_id = $1 AND accessed_at >= now() - ($2::int * interval '1 day') GROUP BY 1 ORDER BY 1 ASC",
            pid,
            d,
            tz
        )?;
        Ok(rows
            .into_iter()
            .map(|r| PhotoDailyStatDTO {
                date: r.get(0),
                requests: r.get(1),
                bytes_sent: r.get(2),
            })
            .collect())
    }

    // ---- 9. 3D Photo Count Quota & OCR Search ----

    pub async fn check_photo_count_quota(&self, uid_s: &str, max_count: i64) -> Res {
        if max_count <= 0 || uid_s.trim().is_empty() {
            return Ok(());
        }
        let uid = req_u(uid_s, "user_id")?;
        let cur: i64 = sql!(
            val self.pool,
            "SELECT COUNT(*) FROM photo_routes WHERE user_id = $1 AND is_deleted = false",
            uid
        )?;
        ensure!(cur < max_count, AppError::photo_count_quota_exceeded());
        Ok(())
    }

    pub async fn search_photos_ocr(
        &self,
        uid_s: &str,
        query: &str,
        pg: i64,
        pp: i64,
    ) -> Page<PhotoDTO> {
        let uid = req_u(uid_s, "user_id")?;
        let q = query.trim();
        chk(!q.is_empty(), "search query is required")?;
        let mut p = SqlParams::new();
        p.push_raw("pr.is_deleted = false");
        p.push(|i| format!("pr.user_id = ${i}"), uid);
        p.push(
            |i| format!("(pr.ocr_text ILIKE ${i} OR to_tsvector('simple', pr.ocr_text) @@ plainto_tsquery('simple', ${i}))"),
            format!("%{q}%"),
        );
        let base = media_base_url(&self.settings, &self.media_url, &self.site_url).await;
        let fw = photo_from(false, "", &p);
        paged_photos(
            (&self.pool, base.as_str(), self.url_signer.as_ref(), false),
            (&fw, PHOTO_LIST_COLS, "pr.created_at DESC"),
            &mut p,
            (pg, pp, 24),
            (false, true),
            |d, _| d,
            |d| d,
        )
        .await
    }
}
