use std::io::Write as _;

use zip::write::SimpleFileOptions;

use crate::common::*;
use crate::factory::StorageFactory;

pub const DEFAULT_VOLUME_MAX_BYTES: i64 = 2 * 1024 * 1024 * 1024; // 2 GiB
pub const DEFAULT_VOLUME_MAX_PHOTOS: usize = 10_000;
const VOLUME_TTL_HOURS: i64 = 24;
const MAX_UNDOWNLOADED_STREAK: i16 = 2;

pub_dto! {
    pub struct UserExportVolumeDTO {
        pub id: String,
        pub volume_index: i32,
        pub status: String,
        pub photo_count: usize,
        pub size_bytes: i64,
        pub downloaded_at: Option<Ts>,
        pub expires_at: Option<Ts>,
    }
    pub struct UserExportJobDTO {
        pub id: String,
        pub status: String,
        pub total_photos: i32,
        pub total_volumes: i32,
        pub current_volume: i32,
        pub undownloaded_streak: i16,
        pub error_msg: String,
        pub created_at: Ts,
        pub volumes: Vec<UserExportVolumeDTO>,
    }
}

priv_struct! {
    #[derive(Clone)]
    pub struct UserExportService {
        pool: PgPool,
        storage_factory: Arc<StorageFactory>,
        export_dir: PathBuf,
    }
}
impl_opaque_debug!(UserExportService, export_dir);

impl UserExportService {
    pub fn new(
        pool: PgPool,
        storage_factory: Arc<StorageFactory>,
        data_dir: impl AsRef<Path>,
    ) -> Self {
        Self {
            pool,
            storage_factory,
            export_dir: data_dir.as_ref().join("tmp").join("user_exports"),
        }
    }

    /// Creates a user self-service sliding-window multi-volume export job.
    /// Partitions all live user photos into volumes (<= 2 GiB and <= 10,000 photos each)
    /// and immediately builds ONLY volume 1 (backpressure).
    pub async fn create_export(&self, uid_s: &str) -> Res<UserExportJobDTO> {
        let uid = req_u(uid_s, "user_id")?;
        let active: i64 = sql!(
            val self.pool,
            "SELECT COUNT(*) FROM user_export_jobs WHERE user_id = $1 AND status IN ('pending','running','waiting_download')",
            uid
        )?;
        ensure!(
            active == 0,
            AppError::conflict(
                "EXPORT_IN_PROGRESS",
                "you already have an active export job"
            )
        );
        let rows = sql!(
            all self.pool,
            "SELECT pr.id::text, pr.revision, fb.size_bytes FROM photo_routes pr JOIN file_blobs fb ON fb.id = pr.blob_id WHERE pr.user_id = $1 AND pr.is_deleted = false ORDER BY pr.created_at ASC, pr.id ASC",
            uid
        )?;
        chk(!rows.is_empty(), "no photos available to export")?;

        let mut vols: Vec<(Vec<String>, serde_json::Map<String, Value>)> = Vec::new();
        let mut cur_ids: Vec<String> = Vec::new();
        let mut cur_revs = serde_json::Map::new();
        let mut cur_bytes: i64 = 0;

        for r in &rows {
            let (pid, rev, sz): (String, i32, i64) = (r.get(0), r.get(1), r.get(2));
            if !cur_ids.is_empty()
                && (cur_ids.len() >= DEFAULT_VOLUME_MAX_PHOTOS
                    || cur_bytes.saturating_add(sz) > DEFAULT_VOLUME_MAX_BYTES)
            {
                vols.push((std::mem::take(&mut cur_ids), std::mem::take(&mut cur_revs)));
                cur_bytes = 0;
            }
            cur_ids.push(pid.clone());
            cur_revs.insert(pid, Value::from(rev));
            cur_bytes = cur_bytes.saturating_add(sz);
        }
        if !cur_ids.is_empty() {
            vols.push((cur_ids, cur_revs));
        }

        let total_photos = rows.len() as i32;
        let total_volumes = vols.len() as i32;
        let job_id: Uuid = try_tx!(self.pool, |tx| {
            let jid: Uuid = sql!(
                val tx,
                "INSERT INTO user_export_jobs (user_id, status, total_photos, total_volumes, current_volume) VALUES ($1, 'pending', $2, $3, 1) RETURNING id",
                uid,
                total_photos,
                total_volumes
            )?;
            for (idx, (pids, revs)) in vols.into_iter().enumerate() {
                let p_val = serde_json::to_value(pids).map_err(json_err)?;
                let r_val = Value::Object(revs);
                sql!(
                    exec tx,
                    "INSERT INTO user_export_volumes (job_id, volume_index, status, photo_ids, photo_revisions) VALUES ($1, $2, 'pending', $3, $4)",
                    jid,
                    (idx + 1) as i32,
                    p_val,
                    r_val
                )?;
            }
            Ok(jid)
        })?;

        // Build volume 1 immediately (sliding window size = 1).
        // If volume 1 build fails, mark job failed so the user is never locked out by an active-job check.
        if let Err(err) = self.build_volume(job_id, 1).await {
            let msg = truncate_utf8(&err.message, 500).to_string();
            sql!(
                exec self.pool,
                "UPDATE user_export_jobs SET status = 'failed', error_msg = $2, updated_at = now() WHERE id = $1",
                job_id,
                msg
            )
            .ok();
            return Err(err);
        }
        self.get_export(uid_s, &job_id.to_string()).await
    }

    async fn build_volume(&self, job_id: Uuid, vol_index: i32) -> Res {
        let row = sql!(
            req self.pool,
            || AppError::export_not_found("export volume not found"),
            "SELECT id, photo_ids FROM user_export_volumes WHERE job_id = $1 AND volume_index = $2",
            job_id,
            vol_index
        )?;
        let (vid, pids_val): (Uuid, Value) = (row.get(0), row.get(1));
        let pids = decode_string_slice_value(&pids_val);
        sql!(exec self.pool, "UPDATE user_export_volumes SET status = 'building' WHERE id = $1", vid)?;
        sql!(
            exec self.pool,
            "UPDATE user_export_jobs SET status = CASE WHEN status = 'completed' THEN 'completed' ELSE 'running' END, current_volume = GREATEST(current_volume, $2), updated_at = now() WHERE id = $1",
            job_id,
            vol_index
        )?;

        tokio::fs::create_dir_all(&self.export_dir)
            .await
            .map_err(io_err)?;
        let zip_path = self.export_dir.join(format!("{job_id}-vol{vol_index}.zip"));
        let uuids = req_us(&pids, "photo_id")?;
        let items = sql!(
            all self.pool,
            "SELECT pr.id::text, pr.short_key, pr.revision, fb.storage_id::text, fb.object_key, fb.ext FROM photo_routes pr JOIN file_blobs fb ON fb.id = pr.blob_id WHERE pr.id = ANY($1) AND pr.is_deleted = false ORDER BY pr.created_at ASC",
            uuids
        )?;

        let mut entries: Vec<(String, Vec<u8>)> = Vec::with_capacity(items.len());
        let mut latest_revs = serde_json::Map::new();
        for it in items {
            let (pid, sk, rev, sid, obj, ext): (String, String, i32, String, String, String) = (
                it.get(0),
                it.get(1),
                it.get(2),
                it.get(3),
                it.get(4),
                it.get(5),
            );
            latest_revs.insert(pid, Value::from(rev));
            if let Ok((drv, _)) = self.storage_factory.for_storage_id(&sid).await
                && let Ok((stream, _)) = drv.get(&obj).await
                && let Ok(bytes) = omi_storage::collect_stream_strict(stream, 128 << 20).await
            {
                let safe_ext = if ext.is_empty() { "bin" } else { ext.as_str() };
                entries.push((format!("{sk}.{safe_ext}"), bytes.to_vec()));
            }
        }

        let zp_clone = zip_path.clone();
        let size_bytes = tokio::task::spawn_blocking(move || -> Res<i64> {
            let file = std::fs::File::create(&zp_clone).map_err(io_err)?;
            let mut zw = zip::ZipWriter::new(file);
            let opts =
                SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
            for (name, data) in entries {
                zw.start_file(&name, opts)
                    .map_err(ierr("ZIP_WRITE_ERROR"))?;
                zw.write_all(&data).map_err(io_err)?;
            }
            let f = zw.finish().map_err(ierr("ZIP_FINISH_ERROR"))?;
            Ok(f.metadata().map(|m| m.len() as i64).unwrap_or(0))
        })
        .await
        .map_err(ierr("ZIP_TASK_ERROR"))??;

        let exp = Utc::now() + Duration::hours(VOLUME_TTL_HOURS);
        let path_s = zip_path.to_string_lossy().into_owned();
        let revs_val = Value::Object(latest_revs);
        sql!(
            exec self.pool,
            "UPDATE user_export_volumes SET status = 'ready', file_path = $2, size_bytes = $3, photo_revisions = $4, expires_at = $5 WHERE id = $1",
            vid,
            path_s,
            size_bytes,
            revs_val,
            exp
        )?;
        sql!(
            exec self.pool,
            "UPDATE user_export_jobs SET status = CASE WHEN status = 'completed' THEN 'completed' ELSE 'waiting_download' END, updated_at = now() WHERE id = $1",
            job_id
        )?;
        Ok(())
    }

    pub async fn list_exports(&self, uid_s: &str) -> Res<Vec<UserExportJobDTO>> {
        let uid = req_u(uid_s, "user_id")?;
        let jobs = sql!(
            all self.pool,
            "SELECT id::text, status, total_photos, total_volumes, current_volume, undownloaded_streak, error_msg, created_at FROM user_export_jobs WHERE user_id = $1 ORDER BY created_at DESC LIMIT 20",
            uid
        )?;
        let mut out = Vec::with_capacity(jobs.len());
        for r in jobs {
            let jid_s: String = r.get(0);
            let vols = self.load_volumes(req_u(&jid_s, "job_id")?).await?;
            out.push(UserExportJobDTO {
                id: jid_s,
                status: r.get(1),
                total_photos: r.get(2),
                total_volumes: r.get(3),
                current_volume: r.get(4),
                undownloaded_streak: r.get(5),
                error_msg: r.get(6),
                created_at: r.get(7),
                volumes: vols,
            });
        }
        Ok(out)
    }

    pub async fn get_export(&self, uid_s: &str, job_id_s: &str) -> Res<UserExportJobDTO> {
        let (uid, jid) = (req_u(uid_s, "user_id")?, req_u(job_id_s, "job_id")?);
        let r = sql!(
            req self.pool,
            || AppError::export_not_found("export job not found"),
            "SELECT id::text, status, total_photos, total_volumes, current_volume, undownloaded_streak, error_msg, created_at FROM user_export_jobs WHERE id = $1 AND user_id = $2",
            jid,
            uid
        )?;
        let vols = self.load_volumes(jid).await?;
        Ok(UserExportJobDTO {
            id: r.get(0),
            status: r.get(1),
            total_photos: r.get(2),
            total_volumes: r.get(3),
            current_volume: r.get(4),
            undownloaded_streak: r.get(5),
            error_msg: r.get(6),
            created_at: r.get(7),
            volumes: vols,
        })
    }

    async fn load_volumes(&self, jid: Uuid) -> Res<Vec<UserExportVolumeDTO>> {
        sql!(
            map self.pool,
            |r| UserExportVolumeDTO {
                id: r.get(0),
                volume_index: r.get(1),
                status: r.get(2),
                photo_count: decode_string_slice_value(&r.get::<_, Value>(3)).len(),
                size_bytes: r.get(4),
                downloaded_at: r.get(5),
                expires_at: r.get(6),
            },
            "SELECT id::text, volume_index, status, photo_ids, size_bytes, downloaded_at, expires_at FROM user_export_volumes WHERE job_id = $1 ORDER BY volume_index ASC",
            jid
        )
    }

    /// Downloads a volume; if any photo inside that volume changed or was deleted since packaging,
    /// re-packs ONLY this affected volume before serving. Also advances the sliding window to build the next volume.
    pub async fn download_volume(
        &self,
        uid_s: &str,
        job_id_s: &str,
        vol_index: i32,
    ) -> Res<(String, Vec<u8>)> {
        let (uid, jid) = (req_u(uid_s, "user_id")?, req_u(job_id_s, "job_id")?);
        let total_volumes: i32 = sql!(
            req_val self.pool,
            || AppError::export_not_found("export job not found"),
            "SELECT total_volumes FROM user_export_jobs WHERE id = $1 AND user_id = $2",
            jid,
            uid
        )?;
        let r = sql!(
            req self.pool,
            || AppError::export_not_found("export volume not found"),
            "SELECT id, status, file_path, photo_ids, photo_revisions FROM user_export_volumes WHERE job_id = $1 AND volume_index = $2",
            jid,
            vol_index
        )?;
        let (vid, status, mut file_path, pids_val, revs_val): (Uuid, String, String, Value, Value) =
            (r.get(0), r.get(1), r.get(2), r.get(3), r.get(4));
        ensure!(
            matches!(status.as_str(), "ready" | "downloaded" | "stale"),
            AppError::export_not_ready("volume is not ready for download")
        );

        // Check if any photo in this volume changed revision or was deleted since pack time.
        let pids = decode_string_slice_value(&pids_val);
        let uuids = req_us(&pids, "photo_id")?;
        let live_rows = sql!(
            all self.pool,
            "SELECT id::text, revision FROM photo_routes WHERE id = ANY($1) AND is_deleted = false",
            uuids
        )?;
        let mut stale = status == "stale" || !Path::new(&file_path).is_file();
        if !stale && let Some(prev_map) = revs_val.as_object() {
            if live_rows.len() != prev_map.len() {
                stale = true;
            } else {
                for lr in &live_rows {
                    let (id, rev): (String, i32) = (lr.get(0), lr.get(1));
                    if prev_map.get(&id).and_then(Value::as_i64) != Some(i64::from(rev)) {
                        stale = true;
                        break;
                    }
                }
            }
        }
        if stale {
            self.build_volume(jid, vol_index).await?;
            file_path = sql!(
                req_val self.pool,
                || AppError::export_not_found("volume file missing"),
                "SELECT file_path FROM user_export_volumes WHERE id = $1",
                vid
            )?;
        }

        let bytes = tokio::fs::read(&file_path).await.map_err(io_err)?;
        sql!(
            exec self.pool,
            "UPDATE user_export_volumes SET status = 'downloaded', downloaded_at = now() WHERE id = $1",
            vid
        )?;
        sql!(
            exec self.pool,
            "UPDATE user_export_jobs SET undownloaded_streak = 0, updated_at = now() WHERE id = $1",
            jid
        )?;

        if vol_index < total_volumes {
            let next_st: Option<String> = sql!(
                opt_val self.pool,
                "SELECT status FROM user_export_volumes WHERE job_id = $1 AND volume_index = $2",
                jid,
                vol_index + 1
            )?;
            if next_st.as_deref() == Some("pending")
                && let Err(e) = self.build_volume(jid, vol_index + 1).await
            {
                tracing::warn!(job_id = %jid, volume = vol_index + 1, err = %e, "build next export volume failed");
            }
        } else {
            sql!(
                exec self.pool,
                "UPDATE user_export_jobs SET status = 'completed', updated_at = now() WHERE id = $1",
                jid
            )?;
        }

        Ok((format!("oh-my-images-export-vol{vol_index}.zip"), bytes))
    }

    /// Expires un-downloaded volumes past TTL; aborts job after 2 consecutive undownloaded volumes.
    pub async fn advance_expired_volumes(&self) -> Res<usize> {
        let expired = sql!(
            all self.pool,
            "UPDATE user_export_volumes SET status = 'expired' WHERE status = 'ready' AND expires_at IS NOT NULL AND expires_at <= now() RETURNING job_id, volume_index, file_path"
        )?;
        for r in &expired {
            let (jid, vidx, fp): (Uuid, i32, String) = (r.get(0), r.get(1), r.get(2));
            tokio::fs::remove_file(&fp).await.ok();
            let row = sql!(
                opt self.pool,
                "UPDATE user_export_jobs SET undownloaded_streak = undownloaded_streak + 1, updated_at = now() WHERE id = $1 RETURNING undownloaded_streak, total_volumes",
                jid
            )?;
            if let Some(jr) = row {
                let (streak, total): (i16, i32) = (jr.get(0), jr.get(1));
                if streak >= MAX_UNDOWNLOADED_STREAK || vidx >= total {
                    sql!(
                        exec self.pool,
                        "UPDATE user_export_jobs SET status = 'aborted', error_msg = 'aborted after 2 consecutive undownloaded volumes', updated_at = now() WHERE id = $1",
                        jid
                    )?;
                } else if let Err(e) = self.build_volume(jid, vidx + 1).await {
                    tracing::warn!(job_id = %jid, volume = vidx + 1, err = %e, "advance export volume after expiry failed");
                }
            }
        }
        Ok(expired.len())
    }
}
