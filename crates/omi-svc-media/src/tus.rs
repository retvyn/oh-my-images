use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64_STD;
use tokio::io::{AsyncSeekExt as _, AsyncWriteExt as _, SeekFrom};

use crate::common::*;
use crate::upload::{UploadRequest, UploadService};

pub const TUS_VERSION: &str = "1.0.0";
pub const TUS_EXTENSIONS: &str = "creation,termination,expiration";
const TUS_TTL_HOURS: i64 = 24;

pub_dto! {
    pub struct TusUploadInfo {
        pub id: String,
        pub upload_length: i64,
        pub upload_offset: i64,
        pub expires_at: Ts,
        pub status: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub photo: Option<PhotoDTO>,
    }
}

priv_struct! {
    #[derive(Clone)]
    pub struct TusUploadService {
        pool: PgPool,
        upload: Arc<UploadService>,
        tus_dir: PathBuf,
    }
}
impl_opaque_debug!(TusUploadService, tus_dir);

/// Parses `Upload-Metadata` header (`key base64val, key2 base64val2`) per tus 1.0.0 spec.
pub fn parse_tus_metadata(raw: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for pair in raw.split(',') {
        let p = pair.trim();
        if p.is_empty() {
            continue;
        }
        if let Some((k, v)) = p.split_once(' ') {
            let key = k.trim().to_ascii_lowercase();
            if let Ok(dec) = B64_STD.decode(v.trim())
                && let Ok(s) = String::from_utf8(dec)
            {
                map.insert(key, s);
            }
        } else {
            map.insert(p.to_ascii_lowercase(), String::new());
        }
    }
    map
}

impl TusUploadService {
    pub fn new(pool: PgPool, upload: Arc<UploadService>, data_dir: impl AsRef<Path>) -> Self {
        Self {
            pool,
            upload,
            tus_dir: data_dir.as_ref().join("tmp").join("tus"),
        }
    }

    pub fn max_size(&self) -> i64 {
        self.upload.max_upload_bytes_ceiling()
    }

    pub async fn create_upload(
        &self,
        uid_opt: Option<&str>,
        upload_length: i64,
        metadata_header: &str,
    ) -> Res<TusUploadInfo> {
        chk(upload_length > 0, "Upload-Length must be positive")?;
        ensure!(
            upload_length <= self.upload.max_upload_bytes_ceiling(),
            AppError::file_too_large()
        );
        let uid = uid_opt
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| req_u(s, "user_id"))
            .transpose()?;
        let meta = parse_tus_metadata(metadata_header);
        let sid = meta
            .get("storage_id")
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .map(|s| req_u(s, "storage_id"))
            .transpose()?;
        if let Some(s) = sid {
            let exists: bool = sql!(
                val bool;
                self.pool,
                "SELECT EXISTS(SELECT 1 FROM storages WHERE id = $1 AND is_enabled = true)",
                s
            )?;
            ensure!(exists, AppError::storage_not_found());
        }
        tokio::fs::create_dir_all(&self.tus_dir)
            .await
            .map_err(io_err)?;
        let id = Uuid::now_v7();
        let temp_path = self.tus_dir.join(format!("{id}.part"));
        tokio::fs::File::create(&temp_path).await.map_err(io_err)?;
        let expires_at = Utc::now() + Duration::hours(TUS_TTL_HOURS);
        let meta_val = serde_json::to_value(&meta).map_err(json_err)?;
        let path_s = temp_path.to_string_lossy().into_owned();
        if let Err(e) = sql!(
            exec self.pool,
            "INSERT INTO tus_uploads (id, user_id, storage_id, upload_length, upload_offset, metadata, temp_path, status, expires_at) VALUES ($1,$2,$3,$4,0,$5,$6,'active',$7)",
            id,
            uid,
            sid,
            upload_length,
            meta_val,
            path_s,
            expires_at
        ) {
            tokio::fs::remove_file(&temp_path).await.ok();
            return Err(e);
        }
        Ok(TusUploadInfo {
            id: id.to_string(),
            upload_length,
            upload_offset: 0,
            expires_at,
            status: "active".into(),
            photo: None,
        })
    }

    pub async fn head_upload(&self, id_s: &str, uid_opt: Option<&str>) -> Res<TusUploadInfo> {
        let id = req_u(id_s, "upload_id")?;
        let row = sql!(
            req self.pool,
            || AppError::not_found("TUS_NOT_FOUND", "tus upload session not found"),
            "SELECT id::text, user_id::text, upload_length, upload_offset, expires_at, status FROM tus_uploads WHERE id = $1",
            id
        )?;
        let owner: Option<String> = row.get(1);
        if let Some(ref own) = owner {
            ensure!(
                uid_opt == Some(own.as_str()),
                AppError::forbidden("FORBIDDEN", "tus upload belongs to another user")
            );
        }
        Ok(TusUploadInfo {
            id: row.get(0),
            upload_length: row.get(2),
            upload_offset: row.get(3),
            expires_at: row.get(4),
            status: row.get(5),
            photo: None,
        })
    }

    pub async fn append_chunk(
        &self,
        id_s: &str,
        uid_opt: Option<&str>,
        client_ip: &str,
        user_agent: &str,
        expected_offset: i64,
        chunk: &[u8],
    ) -> Res<TusUploadInfo> {
        let id = req_u(id_s, "upload_id")?;
        let chunk_len = chunk.len() as i64;
        // Lock the tus_uploads row for the duration of offset check + write + offset advance
        // so concurrent PATCH requests on the same upload session cannot interleave or double-append.
        let (owner, sid, total_len, new_off, meta_val, temp_path, expires_at): (
            Option<String>,
            Option<String>,
            i64,
            i64,
            Value,
            String,
            Ts,
        ) = try_tx!(self.pool, |tx| {
            let row = sql!(
                req tx,
                || AppError::not_found("TUS_NOT_FOUND", "tus upload session not found"),
                "SELECT user_id::text, storage_id::text, upload_length, upload_offset, metadata, temp_path, status, expires_at FROM tus_uploads WHERE id = $1 FOR UPDATE",
                id
            )?;
            let (owner, sid, total_len, cur_off, meta_val, temp_path, status, expires_at): (
                Option<String>,
                Option<String>,
                i64,
                i64,
                Value,
                String,
                String,
                Ts,
            ) = (
                row.get(0),
                row.get(1),
                row.get(2),
                row.get(3),
                row.get(4),
                row.get(5),
                row.get(6),
                row.get(7),
            );
            if let Some(ref own) = owner {
                ensure!(
                    uid_opt == Some(own.as_str()),
                    AppError::forbidden("FORBIDDEN", "tus upload belongs to another user")
                );
            }
            ensure!(
                status == "active",
                AppError::gone("TUS_INACTIVE", "tus upload is no longer active")
            );
            ensure!(
                expires_at > Utc::now(),
                AppError::gone("TUS_EXPIRED", "tus upload expired")
            );
            ensure!(
                cur_off == expected_offset,
                AppError::conflict(
                    "OFFSET_MISMATCH",
                    format!("expected Upload-Offset {cur_off}")
                )
            );
            let new_off = cur_off.saturating_add(chunk_len);
            ensure!(new_off <= total_len, AppError::file_too_large());

            let mut f = tokio::fs::OpenOptions::new()
                .write(true)
                .open(&temp_path)
                .await
                .map_err(io_err)?;
            f.seek(SeekFrom::Start(cur_off as u64))
                .await
                .map_err(io_err)?;
            f.write_all(chunk).await.map_err(io_err)?;
            f.flush().await.map_err(io_err)?;
            drop(f);

            let next_st = if new_off == total_len {
                "finalizing"
            } else {
                "active"
            };
            sql!(
                exec tx,
                "UPDATE tus_uploads SET upload_offset = $2, status = $3, updated_at = now() WHERE id = $1",
                id,
                new_off,
                next_st
            )?;
            Ok((
                owner, sid, total_len, new_off, meta_val, temp_path, expires_at,
            ))
        })?;

        let mut photo = None;
        let mut final_status = "active".to_string();
        if new_off == total_len {
            let bytes = tokio::fs::read(&temp_path).await.map_err(io_err)?;
            let meta_map: HashMap<String, String> =
                serde_json::from_value(meta_val).unwrap_or_default();
            let req = UploadRequest {
                user_id: owner.unwrap_or_default(),
                client_ip: client_ip.into(),
                user_agent: user_agent.into(),
                storage_id: sid.unwrap_or_default(),
                original_name: meta_map
                    .get("filename")
                    .cloned()
                    .unwrap_or_else(|| format!("tus-{id}.bin")),
                visibility: meta_map
                    .get("visibility")
                    .cloned()
                    .unwrap_or_else(|| "private".into()),
                album_id: meta_map.get("album_id").cloned().unwrap_or_default(),
                expires_hours: meta_map
                    .get("expires_hours")
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(0),
                idempotency_key: format!("tus:{id}"),
            };
            match self.upload.upload_bytes(req, bytes).await {
                Ok(uploaded) => {
                    tokio::fs::remove_file(&temp_path).await.ok();
                    sql!(
                        exec self.pool,
                        "UPDATE tus_uploads SET status = 'completed', updated_at = now() WHERE id = $1",
                        id
                    )?;
                    photo = Some(uploaded);
                    final_status = "completed".into();
                }
                Err(err) => {
                    tokio::fs::remove_file(&temp_path).await.ok();
                    sql!(
                        exec self.pool,
                        "UPDATE tus_uploads SET status = 'failed', updated_at = now() WHERE id = $1",
                        id
                    ).ok();
                    return Err(err);
                }
            }
        }

        Ok(TusUploadInfo {
            id: id.to_string(),
            upload_length: total_len,
            upload_offset: new_off,
            expires_at,
            status: final_status,
            photo,
        })
    }

    pub async fn cancel_upload(&self, id_s: &str, uid_opt: Option<&str>) -> Res {
        let id = req_u(id_s, "upload_id")?;
        let path: String = try_tx!(self.pool, |tx| {
            let row = sql!(
                req tx,
                || AppError::not_found("TUS_NOT_FOUND", "tus upload session not found"),
                "SELECT user_id::text, temp_path, status FROM tus_uploads WHERE id = $1 FOR UPDATE",
                id
            )?;
            let (owner, path, status): (Option<String>, String, String) =
                (row.get(0), row.get(1), row.get(2));
            if let Some(ref own) = owner {
                ensure!(
                    uid_opt == Some(own.as_str()),
                    AppError::forbidden("FORBIDDEN", "tus upload belongs to another user")
                );
            }
            ensure!(
                status == "active",
                AppError::conflict(
                    "TUS_NOT_CANCELLABLE",
                    "tus upload is already finalizing or finished"
                )
            );
            sql!(
                exec tx,
                "UPDATE tus_uploads SET status = 'cancelled', updated_at = now() WHERE id = $1",
                id
            )?;
            Ok(path)
        })?;
        tokio::fs::remove_file(path).await.ok();
        Ok(())
    }

    pub async fn cleanup_expired(&self) -> Res<usize> {
        let rows = sql!(
            all self.pool,
            "UPDATE tus_uploads SET status = 'expired', updated_at = now() WHERE status IN ('active', 'finalizing') AND expires_at <= now() RETURNING temp_path"
        )?;
        for r in &rows {
            let p: String = r.get(0);
            tokio::fs::remove_file(p).await.ok();
        }
        Ok(rows.len())
    }
}
