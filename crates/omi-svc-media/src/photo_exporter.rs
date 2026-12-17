use std::fs::{self, File};
use std::io::{self, BufWriter, SeekFrom, Write};

use futures_util::TryStreamExt;
use omi_core::model::{
    BLOB_STATUS_QUARANTINED, ExportCompletedPart, PHOTO_EXPORT_STATUS_COMPLETED,
    PHOTO_EXPORT_STATUS_FAILED, PHOTO_EXPORT_STATUS_PENDING, PHOTO_EXPORT_STATUS_RUNNING,
    PHOTO_EXPORT_STATUS_UPLOADING, PhotoExport, PhotoExportCheckpoint, PhotoExportManifestRow,
    SCAN_STATUS_BLOCKED,
};
use omi_core::worker::QUEUE_PHOTO_EXPORT_UPLOAD;
use omi_storage::{ByteStream, CompletedPart, MultipartUploader, StorageError};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
use tokio_util::io::{ReaderStream, StreamReader};
use tokio_util::sync::CancellationToken;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

use crate::common::*;
use crate::factory::{StorageFactory, map_storage_err};

pub const DEFAULT_CHECKPOINT_INTERVAL: usize = 50;
pub const DEFAULT_MULTIPART_PART_SIZE: usize = 8 << 20;
const QJ_EXPORT: Qj = (QUEUE_PHOTO_EXPORT_UPLOAD, JOB_TYPE_PHOTO_EXPORT);
const DEL_EXPORT_JOB_Q: &str = "DELETE FROM jobs WHERE queue = $1 AND job_type = $2 AND idempotency_key = $3 AND reserved_at IS NULL";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ExportStage {
    Staging,
    Uploading,
}
impl ExportStage {
    fn from_cp(cp: &PhotoExportCheckpoint) -> Self {
        if cp.zip_completed {
            Self::Uploading
        } else {
            Self::Staging
        }
    }
}

sql_consts!(
    EXP_COLS = "pe.id::text, pe.admin_user_id::text, pe.target_user_id::text, COALESCE(u.username, ''), pe.storage_id::text, COALESCE(s.name, ''), pe.status, pe.total_photos, pe.processed_photos, pe.failed_photos, COALESCE(pe.archive_object_key, ''), pe.archive_size_bytes, COALESCE(pe.error_msg, ''), pe.created_at, COALESCE(pe.checkpoint, '{}'::jsonb)",
    EXP_FROM = "v_photo_exports pe LEFT JOIN users u ON u.id = pe.target_user_id LEFT JOIN storages s ON s.id = pe.storage_id",
    EXP_CHK_Q = "SELECT EXISTS(SELECT 1 FROM users WHERE id = $1), ($2::uuid IS NULL OR EXISTS(SELECT 1 FROM storages WHERE id = $2 AND is_enabled = true)), now()",
    EXP_ACT_Q = "SELECT id::text FROM photo_exports_hot WHERE admin_user_id = $1 AND target_user_id = $2 AND storage_id IS NOT DISTINCT FROM $3 AND status IN ('pending','running','uploading') ORDER BY created_at DESC LIMIT 1",
    EXP_CNT_Q = "SELECT COUNT(*) FROM photo_routes WHERE user_id = $1 AND is_deleted = false AND created_at <= $2",
    EXP_INS_Q = "INSERT INTO photo_exports_hot (admin_user_id, target_user_id, storage_id, status, total_photos, checkpoint, created_at) VALUES ($1,$2,$3,$4,$5,'{}'::jsonb,$6) RETURNING id::text",
    EXP_RETRY_Q = "UPDATE photo_exports_hot SET status = $2, error_msg = '' WHERE id = $1 AND status NOT IN ('completed','running','uploading')",
    EXP_CLAIM_Q = "UPDATE photo_exports_hot SET status = $2, error_msg = '' WHERE id = $1 AND status IN ('pending','failed','running','uploading')",
    EXP_CP_Q = "UPDATE photo_exports_hot SET status = $2, total_photos = GREATEST(total_photos, $3::int + $4::int), processed_photos = $3, failed_photos = $4, checkpoint = $5, archive_object_key = CASE WHEN $6::text <> '' THEN $6::text ELSE archive_object_key END, archive_size_bytes = CASE WHEN $7::bigint > 0 THEN $7::bigint ELSE archive_size_bytes END, error_msg = $8 WHERE id = $1 AND status <> 'completed'",
    EXP_PHOTOS_Q = "SELECT pr.id::text, pr.short_key, fb.storage_id::text, fb.object_key, fb.status, COALESCE(pd.original_name, ''), fb.mime_type, fb.ext, fb.size_bytes, pr.visibility, pr.scan_status, fb.sha256, pr.created_at FROM photo_routes pr JOIN file_blobs fb ON fb.id = pr.blob_id LEFT JOIN v_photo_details pd ON pd.photo_id = pr.id WHERE pr.user_id = $1 AND pr.is_deleted = false AND pr.created_at <= $3 AND ($2::uuid IS NULL OR pr.id > $2) ORDER BY pr.id ASC LIMIT 500",
    EXP_PHOTO_ONE_Q = "SELECT pr.id::text, pr.short_key, fb.storage_id::text, fb.object_key, fb.status, COALESCE(pd.original_name, ''), fb.mime_type, fb.ext, fb.size_bytes, pr.visibility, pr.scan_status, fb.sha256, pr.created_at FROM photo_routes pr JOIN file_blobs fb ON fb.id = pr.blob_id LEFT JOIN v_photo_details pd ON pd.photo_id = pr.id WHERE pr.id = $1 AND pr.is_deleted = false LIMIT 1",
    EXP_TOT_Q = "UPDATE photo_exports_hot SET total_photos = $2 WHERE id = $1",
);

err_fns!(
    export_nf => AppError::export_not_found("photo export not found"),
    export_done => AppError::export_already_completed("export is already completed"),
    export_busy => AppError::conflict("EXPORT_IN_PROGRESS", "export is currently running"),
    export_wbusy => AppError::conflict("EXPORT_IN_PROGRESS", "photo export is currently running on another worker"),
    export_not_ready => AppError::export_not_ready("export is not completed yet"),
    export_missing => AppError::export_not_ready("export archive file not found on disk"),
    export_cancel => AppError::internal("EXPORT_CANCELLED", "photo export cancelled"),
    target_user_nf => AppError::not_found("USER_NOT_FOUND", "target user not found"),
);

pub type StageCheckpointHook = Arc<dyn Fn(usize) -> Result<(), String> + Send + Sync>;
pub type UploadPartHook = Arc<dyn Fn(u32) -> Result<(), String> + Send + Sync>;

priv_struct! {
    #[derive(Debug, Serialize, Deserialize)] struct PhotoExportJobPayload { export_id: String }
    struct ExportPhotoRow {
        photo_id: String, short_key: String, storage_id: String, object_key: String, blob_status: String,
        original_name: String, mime_type: String, ext: String, size_bytes: i64, visibility: String,
        scan_status: String, sha256: String, created_at: Ts,
    }
    pub struct PhotoExporter {
        pool: PgPool, storage_factory: Arc<StorageFactory>, queue: Option<Arc<QueueClient>>, data_dir: String,
        pub checkpoint_interval: usize, pub part_size: usize,
        pub on_after_stage_checkpoint: Option<StageCheckpointHook>, pub on_after_upload_part: Option<UploadPartHook>,
    }
}
impl_opaque_debug!(PhotoExporter, data_dir, checkpoint_interval, part_size);

pub enum DownloadTarget {
    LocalFile {
        path: PathBuf,
        filename: String,
        size_bytes: i64,
    },
    Redirect {
        url: String,
        filename: String,
        size_bytes: i64,
    },
    Stream {
        stream: ByteStream,
        filename: String,
        size_bytes: i64,
    },
}
impl std::fmt::Debug for DownloadTarget {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::LocalFile {
                path,
                filename,
                size_bytes,
            } => write!(f, "LocalFile({path:?}, {filename:?}, {size_bytes})"),
            Self::Redirect {
                url,
                filename,
                size_bytes,
            } => write!(f, "Redirect({url:?}, {filename:?}, {size_bytes})"),
            Self::Stream {
                filename,
                size_bytes,
                ..
            } => write!(f, "Stream({filename:?}, {size_bytes}, ..)"),
        }
    }
}

impl PhotoExporter {
    pub fn new(
        pool: PgPool,
        sf: Arc<StorageFactory>,
        queue: Option<Arc<QueueClient>>,
        data_dir: impl Into<String>,
    ) -> Self {
        let dd = data_dir.into();
        Self {
            pool,
            storage_factory: sf,
            queue,
            data_dir: str_or(&dd, "./data").into(),
            checkpoint_interval: DEFAULT_CHECKPOINT_INTERVAL,
            part_size: DEFAULT_MULTIPART_PART_SIZE,
            on_after_stage_checkpoint: None,
            on_after_upload_part: None,
        }
    }
    worker_handler!(JOB_TYPE_PHOTO_EXPORT, PhotoExportJobPayload, |s, p, c| s
        .run_export_cancel(&p.export_id, c)
        .await);
    fn work_dir(&self, id: &str) -> PathBuf {
        Path::new(&self.data_dir).join("exports/photos").join(id)
    }
    pub async fn create_export(&self, adm: &str, tgt: &str, sid: OptS<'_>) -> Res<PhotoExport> {
        self.create_export_with_idempotency(adm, tgt, sid, None)
            .await
    }

    pub async fn create_export_with_idempotency(
        &self,
        adm_s: &str,
        tgt_s: &str,
        sid_opt: OptS<'_>,
        idem_k: OptS<'_>,
    ) -> Res<PhotoExport> {
        let (adm_u, tgt_u, stor_u) = (
            req_u(adm_s, "admin_user_id")?,
            req_u(tgt_s, "target_user_id")?,
            sid_opt.map(opt_u).transpose()?.flatten(),
        );
        let req_j = json!({ "target_user_id": tgt_u.to_string(), "storage_id": stor_u.map(|u| u.to_string()).unwrap_or_default() });
        let idem = IdemCtx::parse(
            "photo_export",
            adm_u.to_string(),
            idem_k,
            &req_j,
            Utc::now(),
        )?;
        let (u_ok, s_ok, pg_now) =
            row_get!(sql!(one self.pool, EXP_CHK_Q, tgt_u, stor_u)?; bool, bool, Ts);
        ensure!(u_ok, target_user_nf());
        ensure!(s_ok, AppError::storage_not_found());
        tiering::ensure_months(&self.pool, pg_now, &["photo_exports_hot"]).await?;

        let export_id: String = try_tx!(self.pool, |tx| {
            // CE-C2: lock (scope, actor, idem_key) BEFORE target lock.
            let (lk, msg) = (
                format!("omi:photo_export:{adm_u}:{tgt_u}"),
                "Idempotency-Key was already used with a different photo export request",
            );
            if let Some(val) = IdemCtx::begin(&idem, &tx, &lk, msg).await?
                && let Some(eid) = val.get("export_id").and_then(Value::as_str)
            {
                return Ok(eid.to_string());
            }
            let eid: String = if let Some(eid) = sql!(opt_val tx, EXP_ACT_Q, adm_u, tgt_u, stor_u)?
            {
                eid
            } else {
                let total: i64 = sql!(val tx, EXP_CNT_Q, tgt_u, pg_now)?;
                let eid: String = sql!(val tx, EXP_INS_Q, adm_u, tgt_u, stor_u, PHOTO_EXPORT_STATUS_PENDING, total as i32, pg_now)?;
                if let Some(ref q) = self.queue {
                    enq_tx(
                        q,
                        &tx,
                        QJ_EXPORT,
                        format!("photo_export:{eid}"),
                        None,
                        &PhotoExportJobPayload {
                            export_id: eid.clone(),
                        },
                    )
                    .await?;
                }
                eid
            };
            IdemCtx::finish(&idem, &tx, &json!({ "export_id": eid })).await?;
            Ok(eid)
        })?;
        self.get_export(&export_id).await
    }

    pub async fn retry_export(&self, eid_s: &str) -> Res<PhotoExport> {
        let cur = self.get_export(eid_s).await?;
        ensure!(cur.status != PHOTO_EXPORT_STATUS_COMPLETED, export_done());
        // CE-E1: Reject manual retry while actively running/uploading.
        ensure!(
            !matches!(
                cur.status.as_str(),
                PHOTO_EXPORT_STATUS_RUNNING | PHOTO_EXPORT_STATUS_UPLOADING
            ),
            export_busy()
        );
        let eid = req_u(eid_s, "export_id")?;
        let eid_norm = eid.to_string();
        // M07: status reset and job enqueue commit or roll back atomically in one transaction.
        try_tx!(self.pool, |tx| {
            sql!(
                exec_req tx,
                export_done,
                EXP_RETRY_Q,
                eid,
                PHOTO_EXPORT_STATUS_PENDING
            )?;
            if let Some(ref q) = self.queue {
                enq_tx(
                    q,
                    &tx,
                    QJ_EXPORT,
                    format!("photo_export:{eid_norm}"),
                    None,
                    &PhotoExportJobPayload {
                        export_id: eid_norm.clone(),
                    },
                )
                .await?;
            }
            Ok(())
        })?;
        self.get_export(&eid_norm).await
    }

    pub async fn list_exports(&self, uid: &str, pg: i64, pp: i64) -> Page<PhotoExport> {
        let mut p = SqlParams::new();
        push_opt_u(&mut p, uid, "pe.target_user_id")?;
        let fw = format!("{EXP_FROM} {}", p.where_sql());
        paged(
            &self.pool,
            (&fw, EXP_COLS, "pe.created_at DESC"),
            &mut p,
            (pg, pp, 20),
            scan_export,
        )
        .await
    }
    pub async fn get_export(&self, eid_s: &str) -> Res<PhotoExport> {
        let q = format!(
            "SELECT {EXP_COLS} FROM {EXP_FROM} WHERE pe.id = $1 ORDER BY pe.created_at DESC LIMIT 1"
        );
        let mut exp =
            sql!(req_map self.pool, export_nf, scan_export, &q, req_u(eid_s, "export_id")?)?;
        if exp.checkpoint.manifest_rows.is_empty()
            && exp.processed_photos > 0
            && let Some(mp) = manifest_ndjson_path(&exp.checkpoint)
        {
            exp.checkpoint.manifest_rows = load_manifest_rows(&mp).await;
        }
        Ok(exp)
    }
    pub async fn delete_export(&self, eid_s: &str) -> Res {
        let eid = req_u(eid_s, "export_id")?;
        let eid_norm = eid.to_string();
        let lock_key = format!("omi:photo_export_run:{eid}");
        // D7-08: serialize deletion against active run_export worker and cancel any unreserved job.
        try_with_advisory_lock(&self.pool, &lock_key, || async {
            let exp = self.get_export(&eid_norm).await?;
            ensure!(
                !matches!(
                    exp.status.as_str(),
                    PHOTO_EXPORT_STATUS_RUNNING | PHOTO_EXPORT_STATUS_UPLOADING
                ),
                export_busy()
            );
            let jkey = format!("photo_export:{eid_norm}");
            sql!(
                exec self.pool,
                DEL_EXPORT_JOB_Q,
                QUEUE_PHOTO_EXPORT_UPLOAD,
                JOB_TYPE_PHOTO_EXPORT,
                jkey
            )?;
            // M08: clean remote multipart/object and local workspace BEFORE deleting DB locator row;
            // propagate non-NotFound cleanup errors so the locator row is retained for retry.
            if let Some(sid) = exp.storage_id.as_deref().filter(|s| !s.is_empty())
                && (!exp.archive_object_key.is_empty()
                    || (!exp.checkpoint.multipart_id.is_empty()
                        && exp.status != PHOTO_EXPORT_STATUS_COMPLETED))
            {
                let (drv, _) = self.storage_factory.for_storage_id_arc(sid).await?;
                if !exp.checkpoint.multipart_id.is_empty()
                    && exp.status != PHOTO_EXPORT_STATUS_COMPLETED
                    && let Some(mu) = drv.as_multipart()
                {
                    let rk = remote_key(&exp.target_user_id, &exp.id);
                    match mu
                        .abort_multipart(
                            str_or(&exp.archive_object_key, &rk),
                            &exp.checkpoint.multipart_id,
                        )
                        .await
                    {
                        Ok(()) | Err(StorageError::NotFound) => {}
                        Err(e) => return Err(map_storage_err(e)),
                    }
                }
                if !exp.archive_object_key.is_empty() {
                    match drv.delete(&exp.archive_object_key).await {
                        Ok(()) | Err(StorageError::NotFound) => {}
                        Err(e) => return Err(map_storage_err(e)),
                    }
                }
            }
            match tokio::fs::remove_dir_all(self.work_dir(&eid_norm)).await {
                Ok(()) => {}
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(io_err(e)),
            }
            sql!(exec_req self.pool, export_nf, "DELETE FROM photo_exports_hot WHERE id = $1", eid)?;
            Ok(())
        })
        .await?
        .ok_or_else(export_busy)
    }

    pub async fn open_download(&self, eid_s: &str, admin_id: &str) -> Res<DownloadTarget> {
        let exp = self.get_export(eid_s).await?;
        ensure!(
            exp.admin_user_id == admin_id.trim(),
            AppError::export_forbidden()
        );
        ensure!(
            exp.status == PHOTO_EXPORT_STATUS_COMPLETED,
            export_not_ready()
        );
        let filename = format!(
            "oh-my-images-export-{}.zip",
            exp.id.chars().take(8).collect::<String>()
        );
        let rsid = exp.storage_id.as_deref().map(str::trim).unwrap_or("");
        if rsid.is_empty() {
            let raw_path = PathBuf::from(str_or(
                &exp.archive_object_key,
                &exp.checkpoint.local_zip_path,
            ));
            let exports_root = Path::new(&self.data_dir).join("exports");
            let path = omi_core::config::ensure_path_under_bases(&raw_path, &[exports_root], true)
                .map_err(|_| export_missing())?;
            let meta = tokio::fs::metadata(&path)
                .await
                .map_err(|_| export_missing())?;
            ensure!(meta.is_file(), export_missing());
            let size_bytes = meta.len() as i64;
            return Ok(DownloadTarget::LocalFile {
                path,
                filename,
                size_bytes,
            });
        }
        let (drv, _) = self.storage_factory.for_storage_id_arc(rsid).await?;
        if let Ok(url) = drv
            .presign_get(&exp.archive_object_key, StdDuration::from_secs(900))
            .await
            && (url.starts_with("http://") || url.starts_with("https://"))
        {
            return Ok(DownloadTarget::Redirect {
                url,
                filename,
                size_bytes: exp.archive_size_bytes,
            });
        }
        let (stream, info) = drv
            .get(&exp.archive_object_key)
            .await
            .map_err(storage_read_err)?;
        let size_bytes = if info.size > 0 {
            info.size as i64
        } else {
            exp.archive_size_bytes
        };
        Ok(DownloadTarget::Stream {
            stream,
            filename,
            size_bytes,
        })
    }

    pub async fn run_export(&self, eid_s: &str) -> Res {
        self.run_export_cancel(eid_s, CancellationToken::new())
            .await
    }
    async fn run_export_cancel(&self, eid_s: &str, cancel: CancellationToken) -> Res {
        let eid = req_u(eid_s, "export_id")?;
        let eid_norm = eid.to_string();
        // CE-E1: Cancellation-safe non-blocking advisory lock (DiscardOnDrop); return Conflict while another worker holds it.
        try_with_advisory_lock(&self.pool, &format!("omi:photo_export_run:{eid}"), || {
            self.run_export_locked(&eid_norm, eid, cancel)
        })
        .await?
        .ok_or_else(export_wbusy)
    }
    async fn run_export_locked(&self, eid_s: &str, eid: Uuid, cancel: CancellationToken) -> Res {
        let claimed = sql!(exec self.pool, EXP_CLAIM_Q, eid, PHOTO_EXPORT_STATUS_RUNNING)?;
        let exp = self.get_export(eid_s).await?;
        ret_if!(claimed == 0, Ok(()));
        let (work_dir, mut cp) = (self.work_dir(eid_s), exp.checkpoint.clone());
        if cp.staged_dir.is_empty() {
            cp.staged_dir = work_dir.join("staged").to_string_lossy().into_owned();
        }
        if cp.local_zip_path.is_empty() {
            cp.local_zip_path = work_dir
                .join(format!("export_{eid_s}.zip"))
                .to_string_lossy()
                .into_owned();
        }
        if let Err(err) = self
            .execute_export(eid_s, eid, &exp, &work_dir, &mut cp, &cancel)
            .await
        {
            if let Some(mp) = manifest_ndjson_path(&cp) {
                let _ = rewrite_manifest_rows(&mp, &cp.manifest_rows).await;
            }
            let _ = self
                .save_cp(
                    eid,
                    PHOTO_EXPORT_STATUS_FAILED,
                    &mut cp,
                    ("", 0, &err.to_string()),
                )
                .await;
            return Err(err);
        }
        Ok(())
    }
    async fn cp_run(&self, eid: Uuid, cp: &mut PhotoExportCheckpoint, sz: i64) -> Res {
        self.save_cp(eid, PHOTO_EXPORT_STATUS_RUNNING, cp, ("", sz, ""))
            .await
    }
    async fn cp_up(&self, eid: Uuid, cp: &mut PhotoExportCheckpoint, key: &str, sz: i64) -> Res {
        self.save_cp(eid, PHOTO_EXPORT_STATUS_UPLOADING, cp, (key, sz, ""))
            .await
    }
    async fn save_cp(
        &self,
        eid: Uuid,
        st: &str,
        cp: &mut PhotoExportCheckpoint,
        (key, sz, err): (&str, i64, &str),
    ) -> Res {
        let (pn, fn_) = (cp.manifest_rows.len() as i32, cp.error_lines.len() as i32);
        // Keep manifest_rows in local NDJSON to avoid O(N^2) JSONB serialization/WAL writes.
        let rows = std::mem::take(&mut cp.manifest_rows);
        let cp_v = serde_json::to_value(&*cp).map_err(json_err);
        cp.manifest_rows = rows;
        let cp_v = cp_v?;
        sql!(exec self.pool, EXP_CP_Q, eid, st, pn, fn_, cp_v, key, sz, err)?;
        Ok(())
    }

    async fn abort_and_reset_multipart(
        &self,
        rsid: &str,
        key: &str,
        cp: &mut PhotoExportCheckpoint,
    ) {
        if !cp.multipart_id.is_empty()
            && !rsid.is_empty()
            && let Ok((drv, _)) = self.storage_factory.for_storage_id_arc(rsid).await
            && let Some(mu) = drv.as_multipart()
        {
            let _ = mu.abort_multipart(key, &cp.multipart_id).await;
        }
        cp.multipart_id.clear();
        cp.parts.clear();
        cp.uploaded_offset = 0;
    }

    async fn execute_export(
        &self,
        eid_s: &str,
        eid: Uuid,
        exp: &PhotoExport,
        work_dir: &Path,
        cp: &mut PhotoExportCheckpoint,
        cancel: &CancellationToken,
    ) -> Res {
        tokio::fs::create_dir_all(&cp.staged_dir)
            .await
            .map_err(io_err)?;
        let mp = work_dir.join("manifest.ndjson");
        if !cp.manifest_rows.is_empty() && !tokio::fs::try_exists(&mp).await.unwrap_or(false) {
            rewrite_manifest_rows(&mp, &cp.manifest_rows).await?;
        }
        let mut flushed_rows = cp.manifest_rows.len();
        self.cp_run(eid, cp, 0).await?;
        let rsid = exp.storage_id.as_deref().map(str::trim).unwrap_or("");
        let key = remote_key(&exp.target_user_id, eid_s);
        let eff_key = str_or(&exp.archive_object_key, &key).to_owned();
        if matches!(ExportStage::from_cp(cp), ExportStage::Staging) {
            // D7-09: never mix a rebuilt ZIP64 with multipart upload state from an earlier ZIP.
            if !cp.multipart_id.is_empty() || !cp.parts.is_empty() || cp.uploaded_offset != 0 {
                self.abort_and_reset_multipart(rsid, &eff_key, cp).await;
            }
            let (uid, mut last_u) = (
                req_u(&exp.target_user_id, "target_user_id")?,
                opt_u(&cp.last_photo_id)?,
            );
            if cp.last_photo_id.is_empty() {
                let total: i64 = sql!(val self.pool, EXP_CNT_Q, uid, exp.created_at)?;
                let _ = sql!(exec self.pool, EXP_TOT_Q, eid, total as i32);
            }
            let scan = |r: &Row| from_row!(ExportPhotoRow, r, 0; photo_id, short_key, storage_id, object_key, blob_status, original_name, mime_type, ext, size_bytes, visibility, scan_status, sha256, created_at);
            let (iv, mut since_cp) = (self.checkpoint_interval.max(1), 0usize);
            let mut used: HashSet<String> = cp
                .manifest_rows
                .iter()
                .map(|r| r.archive_path.clone())
                .collect();
            loop {
                let photos: Vec<ExportPhotoRow> =
                    sql!(map self.pool, scan, EXP_PHOTOS_Q, uid, last_u, exp.created_at)?;
                let batch_len = photos.len();
                if batch_len == 0 {
                    break;
                }
                for ph in photos {
                    ensure!(!cancel.is_cancelled(), export_cancel());
                    let archive_path = unique_archive_path(&ph, &used);
                    used.insert(archive_path.clone());
                    let dest = Path::new(&cp.staged_dir).join(&archive_path);
                    if let Some(p) = dest.parent() {
                        tokio::fs::create_dir_all(p).await.map_err(io_err)?;
                    }
                    match self.stage_photo(&ph, &dest).await {
                        Ok(()) => cp.manifest_rows.push(PhotoExportManifestRow {
                            photo_id: ph.photo_id.clone(),
                            short_key: ph.short_key,
                            archive_path,
                            original_name: ph.original_name,
                            mime_type: ph.mime_type,
                            size_bytes: ph.size_bytes,
                            visibility: ph.visibility,
                            scan_status: ph.scan_status,
                            sha256: ph.sha256,
                            created_at: ph.created_at.to_rfc3339(),
                        }),
                        Err(e) => cp.error_lines.push(format!(
                            "{} | photo_id={} | key={} | {e}",
                            ph.short_key, ph.photo_id, ph.object_key
                        )),
                    }
                    last_u = Uuid::parse_str(&ph.photo_id).ok();
                    cp.last_photo_id = ph.photo_id;
                    since_cp += 1;
                    if since_cp >= iv {
                        since_cp = 0;
                        if cp.manifest_rows.len() > flushed_rows {
                            append_manifest_rows(&mp, &cp.manifest_rows[flushed_rows..]).await?;
                            flushed_rows = cp.manifest_rows.len();
                        }
                        self.cp_run(eid, cp, 0).await?;
                        if let Some(ref hook) = self.on_after_stage_checkpoint {
                            hook(cp.manifest_rows.len()).map_err(ierr("STAGE_HOOK_ERROR"))?;
                        }
                    }
                }
                if batch_len < 500 {
                    break;
                }
            }
            // M06: verify every resumed/staged manifest row exists on disk; re-stage if missing,
            // or move unrecoverable rows into error_lines before packaging.
            let prev_len = cp.manifest_rows.len();
            let mut verified_rows = Vec::with_capacity(prev_len);
            for row in std::mem::take(&mut cp.manifest_rows) {
                let dest = Path::new(&cp.staged_dir).join(&row.archive_path);
                if tokio::fs::try_exists(&dest).await.unwrap_or(false) {
                    verified_rows.push(row);
                    continue;
                }
                let restaged = if let Ok(pid_u) = req_u(&row.photo_id, "photo_id")
                    && let Ok(Some(ph_row)) = sql!(opt self.pool, EXP_PHOTO_ONE_Q, pid_u)
                {
                    let ph = scan(&ph_row);
                    if let Some(p) = dest.parent() {
                        let _ = tokio::fs::create_dir_all(p).await;
                    }
                    self.stage_photo(&ph, &dest).await
                } else {
                    Err(AppError::photo_not_found())
                };
                match restaged {
                    Ok(()) => verified_rows.push(row),
                    Err(e) => cp.error_lines.push(format!(
                        "{} | photo_id={} | missing staged file could not be re-staged: {e}",
                        row.short_key, row.photo_id
                    )),
                }
            }
            cp.manifest_rows = verified_rows;
            if cp.manifest_rows.len() != prev_len {
                rewrite_manifest_rows(&mp, &cp.manifest_rows).await?;
            } else if cp.manifest_rows.len() > flushed_rows {
                append_manifest_rows(&mp, &cp.manifest_rows[flushed_rows..]).await?;
            }
            self.cp_run(eid, cp, 0).await?;
            let (zp, sd, rows, errs) = (
                PathBuf::from(&cp.local_zip_path),
                PathBuf::from(&cp.staged_dir),
                cp.manifest_rows.clone(),
                cp.error_lines.clone(),
            );
            let pre_zip_len = cp.manifest_rows.len();
            let (zip_sz, written_rows, final_errs) =
                tokio::task::spawn_blocking(move || build_zip64(&zp, &sd, &rows, &errs))
                    .await
                    .map_err(ierr("ZIP64_JOIN_ERROR"))?
                    .map_err(ierr("ZIP64_BUILD_ERROR"))?;
            cp.manifest_rows = written_rows;
            cp.error_lines = final_errs;
            if cp.manifest_rows.len() != pre_zip_len {
                rewrite_manifest_rows(&mp, &cp.manifest_rows).await?;
            }
            if cp.manifest_rows.is_empty() && !cp.error_lines.is_empty() {
                let msg = "all photos failed to package into zip64 archive";
                let _ = self
                    .save_cp(eid, PHOTO_EXPORT_STATUS_FAILED, cp, ("", 0, msg))
                    .await;
                return Err(AppError::internal("ZIP64_ALL_FAILED", msg));
            }
            cp.zip_completed = true;
            self.cp_run(eid, cp, zip_sz).await?;
        }
        let zip_sz = match tokio::fs::metadata(&cp.local_zip_path).await {
            Ok(m) => m.len() as i64,
            Err(e) => {
                // D7-09: probe remote archive in case a previous worker crashed after upload & cleanup.
                if !rsid.is_empty()
                    && let Ok((drv, _)) = self.storage_factory.for_storage_id_arc(rsid).await
                    && let Ok(info) = drv.stat(&eff_key).await
                {
                    let final_sz = if info.size > 0 {
                        info.size as i64
                    } else {
                        exp.archive_size_bytes
                    };
                    cp.multipart_id.clear();
                    cp.parts.clear();
                    self.save_cp(
                        eid,
                        PHOTO_EXPORT_STATUS_COMPLETED,
                        cp,
                        (&eff_key, final_sz, ""),
                    )
                    .await?;
                    let _ = tokio::fs::remove_dir_all(work_dir).await;
                    return Ok(());
                }
                self.abort_and_reset_multipart(rsid, &eff_key, cp).await;
                cp.zip_completed = false;
                return Err(AppError::internal(
                    "ZIP64_MISSING",
                    format!("missing local zip64 archive: {e}"),
                ));
            }
        };
        if rsid.is_empty() {
            let lk = cp.local_zip_path.clone();
            // D7-09: commit COMPLETED checkpoint before deleting staged files.
            self.save_cp(eid, PHOTO_EXPORT_STATUS_COMPLETED, cp, (&lk, zip_sz, ""))
                .await?;
            let _ = tokio::fs::remove_dir_all(&cp.staged_dir).await;
            let _ = tokio::fs::remove_file(&mp).await;
            return Ok(());
        }
        self.cp_up(eid, cp, &key, zip_sz).await?;
        let (drv, _) = self.storage_factory.for_storage_id_arc(rsid).await?;
        if let Some(mu) = drv.as_multipart() {
            self.upload_multipart(eid, cp, mu, &key, zip_sz, cancel)
                .await?;
        } else {
            // M09: stream local zip64 archive without loading the entire file into RAM.
            let file = tokio::fs::File::open(&cp.local_zip_path)
                .await
                .map_err(io_err)?;
            let stream: ByteStream =
                Box::pin(ReaderStream::with_capacity(file, 64 * 1024).map_err(StorageError::Io));
            drv.put_stream(&key, stream, Some(zip_sz as u64), "application/zip")
                .await
                .map_err(storage_put_err)?;
        }
        // D7-09: commit COMPLETED checkpoint before removing work_dir so crashes never lose the ZIP.
        self.save_cp(eid, PHOTO_EXPORT_STATUS_COMPLETED, cp, (&key, zip_sz, ""))
            .await?;
        let _ = tokio::fs::remove_dir_all(work_dir).await;
        Ok(())
    }

    async fn stage_photo(&self, ph: &ExportPhotoRow, dest: &Path) -> Res {
        let (drv, _) = self
            .storage_factory
            .for_storage_id_arc(&ph.storage_id)
            .await?;
        let quar =
            ph.blob_status == BLOB_STATUS_QUARANTINED || ph.scan_status == SCAN_STATUS_BLOCKED;
        let qk = quarantine_key(&ph.object_key);
        let prim = if quar { qk.as_str() } else { &ph.object_key };
        let got = match drv.get(prim).await {
            Ok(p) => Ok(p),
            Err(_) if prim != ph.object_key => drv.get(&ph.object_key).await,
            Err(e) => Err(e),
        };
        let (stream, _) = match got {
            Ok(p) => p,
            Err(e) if !quar && e.is_not_found() => return Err(AppError::photo_not_found()),
            Err(e) => return Err(storage_read_err(e)),
        };
        let tmp = dest.with_extension("tmp");
        let mut reader = StreamReader::new(stream.map_err(io::Error::other));
        let mut out = tokio::fs::File::create(&tmp).await.map_err(io_err)?;
        if let Err(e) = tokio::io::copy(&mut reader, &mut out).await {
            drop(out);
            let _ = tokio::fs::remove_file(&tmp).await;
            return Err(io_err(e));
        }
        out.flush().await.map_err(io_err)?;
        drop(out);
        tokio::fs::rename(&tmp, dest).await.map_err(io_err)
    }

    async fn upload_multipart(
        &self,
        eid: Uuid,
        cp: &mut PhotoExportCheckpoint,
        mu: &dyn MultipartUploader,
        key: &str,
        zip_sz: i64,
        cancel: &CancellationToken,
    ) -> Res {
        if cp.multipart_id.is_empty() {
            cp.multipart_id = mu
                .initiate_multipart(key, "application/zip")
                .await
                .map_err(ierr("MULTIPART_INIT_ERROR"))?;
            self.cp_up(eid, cp, key, zip_sz).await?;
        }
        let ps = (if self.part_size == 0 {
            DEFAULT_MULTIPART_PART_SIZE
        } else {
            self.part_size
        }) as i64;
        // D7-09: resume from persisted uploaded_offset (not parts.len() * part_size) in case part_size changed.
        let (mut off, mut part_num) = (
            cp.uploaded_offset.max(0),
            cp.parts
                .iter()
                .map(|p| p.part_number.max(0) as u32)
                .max()
                .unwrap_or(0)
                + 1,
        );
        let mut file = tokio::fs::File::open(&cp.local_zip_path)
            .await
            .map_err(io_err)?;
        if off > 0 {
            file.seek(SeekFrom::Start(off as u64))
                .await
                .map_err(io_err)?;
        }
        while off < zip_sz || (zip_sz == 0 && part_num == 1) {
            ensure!(!cancel.is_cancelled(), export_cancel());
            let len = ps.min((zip_sz - off).max(0)) as usize;
            let mut chunk = vec![0u8; len];
            if len > 0 {
                file.read_exact(&mut chunk).await.map_err(io_err)?;
            }
            let etag = mu
                .upload_part(key, &cp.multipart_id, part_num, Bytes::from(chunk))
                .await
                .map_err(ierr("MULTIPART_UPLOAD_ERROR"))?;
            off += len as i64;
            cp.parts.push(ExportCompletedPart {
                part_number: part_num as i32,
                etag,
            });
            cp.uploaded_offset = off;
            self.cp_up(eid, cp, key, zip_sz).await?;
            if let Some(ref hook) = self.on_after_upload_part {
                hook(part_num).map_err(ierr("UPLOAD_PART_HOOK_ERROR"))?;
            }
            if zip_sz == 0 {
                break;
            }
            part_num += 1;
        }
        let done: Vec<_> = cp
            .parts
            .iter()
            .map(|p| CompletedPart {
                part_number: p.part_number as u32,
                etag: p.etag.clone(),
            })
            .collect();
        mu.complete_multipart(key, &cp.multipart_id, &done)
            .await
            .map_err(ierr("MULTIPART_COMPLETE_ERROR"))
    }
}

fn manifest_ndjson_path(cp: &PhotoExportCheckpoint) -> Option<PathBuf> {
    if cp.staged_dir.is_empty() {
        return None;
    }
    Path::new(&cp.staged_dir)
        .parent()
        .map(|p| p.join("manifest.ndjson"))
}
async fn load_manifest_rows(path: &Path) -> Vec<PhotoExportManifestRow> {
    let Ok(txt) = tokio::fs::read_to_string(path).await else {
        return vec![];
    };
    txt.lines()
        .filter(|l| !l.trim().is_empty())
        .filter_map(|l| serde_json::from_str::<PhotoExportManifestRow>(l).ok())
        .collect()
}
async fn write_ndjson_lines(f: &mut tokio::fs::File, rows: &[PhotoExportManifestRow]) -> Res {
    let mut buf = Vec::with_capacity(rows.len().saturating_mul(256).min(1 << 20));
    for r in rows {
        serde_json::to_writer(&mut buf, r).map_err(json_err)?;
        buf.push(b'\n');
        if buf.len() >= 256 * 1024 {
            f.write_all(&buf).await.map_err(io_err)?;
            buf.clear();
        }
    }
    if !buf.is_empty() {
        f.write_all(&buf).await.map_err(io_err)?;
    }
    f.flush().await.map_err(io_err)
}
async fn append_manifest_rows(path: &Path, rows: &[PhotoExportManifestRow]) -> Res {
    if rows.is_empty() {
        return Ok(());
    }
    let mut f = tokio::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .await
        .map_err(io_err)?;
    write_ndjson_lines(&mut f, rows).await
}
async fn rewrite_manifest_rows(path: &Path, rows: &[PhotoExportManifestRow]) -> Res {
    if rows.is_empty() {
        let _ = tokio::fs::remove_file(path).await;
        return Ok(());
    }
    if let Some(p) = path.parent() {
        tokio::fs::create_dir_all(p).await.map_err(io_err)?;
    }
    let tmp = path.with_extension("ndjson.tmp");
    let mut f = tokio::fs::File::create(&tmp).await.map_err(io_err)?;
    write_ndjson_lines(&mut f, rows).await?;
    drop(f);
    tokio::fs::rename(&tmp, path).await.map_err(io_err)
}

fn scan_export(r: &Row) -> PhotoExport {
    from_row!(PhotoExport, r, 0; id, admin_user_id, target_user_id, target_username, storage_id, storage_name, status, total_photos, processed_photos, failed_photos, archive_object_key, archive_size_bytes, error_msg, created_at;
        checkpoint: serde_json::from_value(r.get(14)).unwrap_or_default())
}
fn remote_key(uid: &str, eid: &str) -> String {
    format!("exports/photos/{uid}/{eid}.zip")
}
fn unique_archive_path(ph: &ExportPhotoRow, used: &HashSet<String>) -> String {
    let pref = ph.created_at.format("%Y/%m");
    let raw_ext = policy::sanitize_ext(&ph.ext);
    let ext = str_or(&raw_ext, "bin");
    let sk: String = ph
        .short_key
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
        .collect();
    let sk = str_or(&sk, "photo");
    let mut cand = format!("photos/{pref}/{sk}.{ext}");
    for seq in 1u32.. {
        if !used.contains(&cand) {
            break;
        }
        cand = format!("photos/{pref}/{sk}_{seq}.{ext}");
    }
    cand
}
pub fn sanitize_csv_cell(raw: &str) -> String {
    let sp =
        raw.trim_start_matches(|c: char| c.is_whitespace() && !matches!(c, '\t' | '\r' | '\n'));
    let bad = matches!(sp.chars().next(), Some('\t' | '\r' | '\n'))
        || matches!(
            raw.trim_start().chars().next(),
            Some('=' | '+' | '-' | '@' | '|')
        );
    if bad { format!("'{raw}") } else { raw.into() }
}
fn build_zip64(
    zip_path: &Path,
    staged_dir: &Path,
    rows: &[PhotoExportManifestRow],
    init_errs: &[String],
) -> io::Result<(i64, Vec<PhotoExportManifestRow>, Vec<String>)> {
    if let Some(p) = zip_path.parent() {
        fs::create_dir_all(p)?;
    }
    let (tmp, mut errs) = (zip_path.with_extension("zip.tmp"), init_errs.to_vec());
    let mut written_rows = Vec::with_capacity(rows.len());
    {
        let mut zw = ZipWriter::new(BufWriter::new(File::create(&tmp)?));
        let opt = |m| {
            SimpleFileOptions::default()
                .compression_method(m)
                .large_file(true)
        };
        let (store, deflate) = (
            opt(CompressionMethod::Stored),
            opt(CompressionMethod::Deflated),
        );
        for r in rows {
            match File::open(staged_dir.join(&r.archive_path)) {
                Ok(mut sf) => {
                    zw.start_file(&r.archive_path, store)
                        .map_err(io::Error::other)?;
                    io::copy(&mut sf, &mut zw)?;
                    written_rows.push(r.clone());
                }
                Err(e) => errs.push(format!(
                    "{} | photo_id={} | staged file missing: {e}",
                    r.short_key, r.photo_id
                )),
            }
        }
        zw.start_file("manifest.csv", deflate)
            .map_err(io::Error::other)?;
        zw.write_all(&[0xEF, 0xBB, 0xBF])?;
        {
            let mut cw = csv::WriterBuilder::new()
                .terminator(csv::Terminator::CRLF)
                .from_writer(&mut zw);
            cw.write_record([
                "photo_id",
                "short_key",
                "archive_path",
                "original_name",
                "mime_type",
                "size_bytes",
                "visibility",
                "scan_status",
                "sha256",
                "created_at",
            ])
            .map_err(io::Error::other)?;
            let mut safe = Vec::with_capacity(10);
            for r in &written_rows {
                let sz = r.size_bytes.to_string();
                let fields = [
                    r.photo_id.as_str(),
                    r.short_key.as_str(),
                    r.archive_path.as_str(),
                    r.original_name.as_str(),
                    r.mime_type.as_str(),
                    sz.as_str(),
                    r.visibility.as_str(),
                    r.scan_status.as_str(),
                    r.sha256.as_str(),
                    r.created_at.as_str(),
                ];
                safe.clear();
                safe.extend(fields.into_iter().map(sanitize_csv_cell));
                cw.write_record(&safe).map_err(io::Error::other)?;
            }
            cw.flush().map_err(io::Error::other)?;
        }
        zw.start_file("errors.txt", deflate)
            .map_err(io::Error::other)?;
        let txt = if errs.is_empty() {
            "No errors encountered during export.\n".into()
        } else {
            format!("{}\n", errs.join("\n"))
        };
        zw.write_all(txt.as_bytes())?;
        let mut bw = zw.finish().map_err(io::Error::other)?;
        bw.flush()?;
    }
    fs::rename(&tmp, zip_path)?;
    Ok((fs::metadata(zip_path)?.len() as i64, written_rows, errs))
}
