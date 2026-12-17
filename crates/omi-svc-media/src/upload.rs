use std::num::{NonZeroU8, NonZeroU32};

use futures_util::TryStreamExt;
use md5::{Digest as _, Md5};
use omi_core::policy::{EffectivePolicy, Evaluator as PolicyEvaluator};
use omi_drivers::DriverError;
use omi_drivers::http::SafeHttpClient;
use omi_drivers::util::{opt_bool, opt_f64, opt_i64, opt_string};
use omi_media::{
    FitMode, MediaError, OutputFormat, TransformOptions, WatermarkConfig, WatermarkPosition,
};
use omi_storage::{ByteStream, StorageError};
use sha2::Sha256;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio_util::io::ReaderStream;
use tracing::error;
use url::Url;

use crate::common::*;
use crate::factory::{DriverFactory, StorageFactory, default_handle_opts};
use crate::moderation::{ModerationService, ScanPlan};

const DEFAULT_MAX_BYTES: i64 = 50 << 20;
const IN_MEM_LIMIT: usize = 16 << 20;
const HASH_BLOCKING_THRESHOLD: usize = 256 * 1024;
const UPLOAD_IDEM_SCOPE: &str = "upload_photo";
const UPLOAD_IDEM_CONFLICT: &str = "Idempotency-Key already used with different upload parameters";
pub(crate) const DEFAULT_THUMBNAIL_MAX_DIM: u32 = 400;
static REMOTE_HTTP: LazyLock<Result<SafeHttpClient, String>> =
    LazyLock::new(|| SafeHttpClient::strict(StdDuration::from_secs(30)).map_err(|e| e.to_string()));

sql_consts!(
    ALB_LK_Q = "SELECT id FROM albums WHERE id = $1 AND user_id = $2 FOR UPDATE",
    ALB_INS_Q = "INSERT INTO album_photos (album_id, photo_id, sort_order) VALUES ($1, $2, 0) ON CONFLICT DO NOTHING",
    DEDUP_LK_Q = "SELECT fb.status, EXISTS (SELECT 1 FROM photo_routes pr WHERE pr.blob_id = fb.id AND pr.scan_status IN ('pending','suspect','blocked')) FROM file_blobs fb WHERE fb.id = $1 FOR UPDATE",
    INC_REF_Q = "UPDATE file_blobs SET ref_count = ref_count + 1 WHERE id = $1",
);

err_fns!(
    need_media => AppError::media_engine_unavailable("mandatory EXIF stripping or watermarking requires media engine"),
    bad_handle => AppError::media_engine_unavailable("failed resolving active image processing policy"),
    blob_unavail => AppError::conflict("BLOB_UNAVAILABLE", "dedup candidate blob is no longer active"),
    slot_busy => AppError::rate_limit_exceeded("concurrent upload limit exceeded"),
);

pub fn parse_handle_driver_options(raw: &JMap) -> TransformOptions {
    let s = |k, d| opt_string(raw, k, d);
    let f = |k, d| opt_f64(raw, k, d) as f32;
    let nz = |k| {
        u32::try_from(opt_i64(raw, k, 0))
            .ok()
            .and_then(NonZeroU32::new)
    };
    let pos = WatermarkPosition::parse_loose(&s("watermark_position", "bottom-right"))
        .unwrap_or_default();
    let (op, ang) = (f("watermark_opacity", 0.5), f("watermark_angle", -30.0));
    let wm = match s("watermark_type", "none").to_ascii_lowercase().as_str() {
        "text" => WatermarkConfig::new_text(
            s("watermark_text", ""),
            pos,
            op,
            ang,
            f("watermark_font_size", 24.0),
        ),
        "image" => WatermarkConfig::new_image(
            s("watermark_image_base64", ""),
            s("watermark_image_path", ""),
            pos,
            op,
            ang,
        ),
        _ => WatermarkConfig::None,
    };
    TransformOptions {
        width: nz("max_width"),
        height: nz("max_height"),
        fit: FitMode::parse_str(&s("fit", "scale-down")).unwrap_or_default(),
        format: OutputFormat::parse_str(&s("target_format", "").to_ascii_lowercase()),
        quality: NonZeroU8::new(opt_i64(raw, "quality", 75).clamp(1, 100) as u8),
        strip_exif: opt_bool(raw, "strip_exif", true),
        compute_hashes: true,
        thumbnail_max_dim: nz("thumbnail_max_dim"),
        watermark: wm,
    }
}

pub_dto! {
    #[derive(Default)] pub struct PrecheckRequest { pub user_id: String, pub client_ip: String, pub user_agent: String, pub storage_id: String, pub sha256: String, pub original_name: String, pub size_bytes: i64, pub visibility: String, pub album_id: String, pub expires_hours: i32, #[serde(default)] pub idempotency_key: String }
    #[derive(PartialEq)] pub struct PrecheckResult { pub hit: bool, #[serde(skip_serializing_if = "Option::is_none")] pub photo: Option<PhotoDTO> }
    #[derive(Default)] pub struct UploadRequest { pub user_id: String, pub client_ip: String, pub user_agent: String, pub storage_id: String, pub original_name: String, pub visibility: String, pub album_id: String, pub expires_hours: i32, #[serde(default)] pub idempotency_key: String }
}
priv_struct! {
    pub struct UploadStager { sha: Option<Sha256>, md5: Option<Md5>, written: i64, hdr: Vec<u8>, mem: Vec<u8>, file: Option<(PathBuf, tokio::fs::File)>, tmp: TempFile, spill_dir: PathBuf, max_b: i64, quota_b: Option<i64> }
    pub struct StagedUpload { mem: Option<Bytes>, path: PathBuf, written: i64, sha256: String, md5: String, hdr: Vec<u8>, tmp: TempFile }
    pub struct UploadService {
        pool: PgPool, settings: OptSt, evaluator: PolicyEvaluator, storage_factory: Arc<StorageFactory>,
        media_proc: Option<Arc<dyn MediaProcessor>>, max_pixels_eng: u64,
        drivers: Option<Arc<DriverFactory>>, moderation: Option<Arc<ModerationService>>,
        data_dir: String, site_url: String, media_url: String, url_signer: Option<URLSigner>,
        max_upload_bytes_ceiling: i64, allow_filename_naming_rule: bool,
        remote_http: Option<SafeHttpClient>,
        in_flight: Arc<Mutex<HashMap<String, usize>>>,
    }
}
impl_opaque_debug!(UploadService, data_dir, site_url);
impl_opaque_debug!(UploadStager, written, max_b);
impl_opaque_debug!(StagedUpload, written);

struct TempFile(Option<PathBuf>);
impl TempFile {
    async fn cleanup(mut self) {
        if let Some(p) = self.0.take() {
            let _ = tokio::fs::remove_file(p).await;
        }
    }
}
impl Drop for TempFile {
    fn drop(&mut self) {
        if let Some(p) = self.0.take() {
            if let Ok(h) = tokio::runtime::Handle::try_current() {
                h.spawn(async move {
                    let _ = tokio::fs::remove_file(p).await;
                });
            } else {
                let _ = std::fs::remove_file(p);
            }
        }
    }
}
pub struct SlotGuard(Arc<Mutex<HashMap<String, usize>>>, String);
impl Drop for SlotGuard {
    fn drop(&mut self) {
        let mut g = lock_m(&self.0);
        if let Some(n) = g.get_mut(&self.1) {
            if *n <= 1 {
                g.remove(&self.1);
            } else {
                *n -= 1;
            }
        }
    }
}

impl StagedUpload {
    pub fn written(&self) -> i64 {
        self.written
    }
    pub fn sha256(&self) -> &str {
        &self.sha256
    }
    pub async fn cleanup(self) {
        self.tmp.cleanup().await;
    }
}

impl UploadStager {
    pub fn new(spill_dir: PathBuf, max_b: i64) -> Self {
        Self {
            sha: Some(Sha256::new()),
            md5: Some(Md5::new()),
            written: 0,
            hdr: Vec::with_capacity(64),
            mem: vec![],
            file: None,
            tmp: TempFile(None),
            spill_dir,
            max_b,
            quota_b: None,
        }
    }
    pub fn with_quota_limit(mut self, quota_b: Option<i64>) -> Self {
        self.quota_b = quota_b;
        self
    }
    pub async fn abort(self) {
        drop(self.file);
        self.tmp.cleanup().await;
    }
    pub fn written(&self) -> i64 {
        self.written
    }
    pub fn max_bytes(&self) -> i64 {
        self.max_b
    }
    async fn stage_slice(&mut self, sl: &[u8]) -> Res {
        if let Some((_, ref mut f)) = self.file {
            f.write_all(sl).await.map_err(io_err)?;
        } else if self.mem.len().saturating_add(sl.len()) <= IN_MEM_LIMIT {
            self.mem.extend_from_slice(sl);
        } else {
            tokio::fs::create_dir_all(&self.spill_dir)
                .await
                .map_err(io_err)?;
            let p = self
                .spill_dir
                .join(format!("omi-up-{}.bin", crypto::random_hex(8)?));
            let mut fopts = tokio::fs::OpenOptions::new();
            fopts.write(true).create_new(true);
            #[cfg(unix)]
            fopts.mode(0o600);
            let mut f = fopts.open(&p).await.map_err(io_err)?;
            self.tmp.0 = Some(p.clone());
            if !self.mem.is_empty() {
                f.write_all(&self.mem).await.map_err(io_err)?;
                drop(std::mem::take(&mut self.mem));
            }
            f.write_all(sl).await.map_err(io_err)?;
            self.file = Some((p, f));
        }
        Ok(())
    }
    fn record_chunk_meta(&mut self, sl: &[u8]) -> Res {
        self.written = self.written.saturating_add(sl.len() as i64);
        ensure!(self.written <= self.max_b, AppError::file_too_large());
        if let Some(q) = self.quota_b {
            ensure!(self.written <= q, AppError::quota_exceeded());
        }
        if self.hdr.len() < 64 {
            self.hdr
                .extend_from_slice(&sl[..sl.len().min(64 - self.hdr.len())]);
        }
        Ok(())
    }
    fn hash_inline(&mut self, sl: &[u8]) {
        if let Some(ref mut sha) = self.sha {
            sha.update(sl);
        }
        if let Some(ref mut md5) = self.md5 {
            md5.update(sl);
        }
    }
    pub async fn push_bytes(&mut self, chunk: Bytes) -> Res {
        self.record_chunk_meta(&chunk)?;
        if chunk.len() > HASH_BLOCKING_THRESHOLD {
            let mut sha = self.sha.take().unwrap_or_default();
            let mut md5 = self.md5.take().unwrap_or_default();
            let c = chunk.clone();
            let (sha, md5) = tokio::task::spawn_blocking(move || {
                sha.update(&c);
                md5.update(&c);
                (sha, md5)
            })
            .await
            .map_err(ierr("HASH_TASK_ERROR"))?;
            self.sha = Some(sha);
            self.md5 = Some(md5);
        } else {
            self.hash_inline(&chunk);
        }
        self.stage_slice(&chunk).await
    }
    pub async fn push(&mut self, sl: &[u8]) -> Res {
        if sl.len() > HASH_BLOCKING_THRESHOLD {
            return self.push_bytes(Bytes::copy_from_slice(sl)).await;
        }
        self.record_chunk_meta(sl)?;
        self.hash_inline(sl);
        self.stage_slice(sl).await
    }
    pub async fn finish(self) -> Res<StagedUpload> {
        if self.written <= 0 {
            self.tmp.cleanup().await;
            return Err(AppError::unsupported_file_type());
        }
        let (mem, path) = match self.file {
            Some((p, mut f)) => {
                if let Err(e) = f.flush().await {
                    drop(f);
                    self.tmp.cleanup().await;
                    return Err(io_err(e));
                }
                (None, p)
            }
            None => (Some(Bytes::from(self.mem)), PathBuf::new()),
        };
        Ok(StagedUpload {
            mem,
            path,
            written: self.written,
            sha256: hex::encode(self.sha.unwrap_or_default().finalize()),
            md5: hex::encode(self.md5.unwrap_or_default().finalize()),
            hdr: self.hdr,
            tmp: self.tmp,
        })
    }
}

async fn read_staged_bytes(mem: &Option<Bytes>, path: &Path) -> Res<Bytes> {
    match mem {
        Some(b) => Ok(b.clone()),
        None => tokio::fs::read(path).await.map(Bytes::from).map_err(io_err),
    }
}
async fn take_staged_bytes(mem: &mut Option<Bytes>, path: &Path) -> Res<Bytes> {
    match mem.take() {
        Some(b) => Ok(b),
        None => tokio::fs::read(path).await.map(Bytes::from).map_err(io_err),
    }
}

type PreparedUpload = (
    EffectivePolicy,
    String,
    Option<SlotGuard>,
    Option<Uuid>,
    StagedUpload,
);

impl UploadService {
    pub fn new(
        pool: PgPool,
        settings: OptSt,
        evaluator: PolicyEvaluator,
        storage_factory: Arc<StorageFactory>,
        media_proc: Option<Arc<dyn MediaProcessor>>,
        data_dir: impl Into<String>,
        site_url: impl Into<String>,
    ) -> Self {
        let dd = data_dir.into();
        let max_pixels_eng = max_px(media_proc.as_ref());
        Self {
            pool,
            settings,
            evaluator,
            storage_factory,
            media_proc,
            max_pixels_eng,
            drivers: None,
            moderation: None,
            data_dir: str_or(&dd, "./data").into(),
            site_url: trim_url(site_url),
            media_url: String::new(),
            url_signer: None,
            max_upload_bytes_ceiling: omi_core::config::DEFAULT_MAX_UPLOAD_BYTES as i64,
            allow_filename_naming_rule: false,
            remote_http: None,
            in_flight: Arc::new(Mutex::new(HashMap::new())),
        }
    }
    with_opt!(
        with_driver_factory(drivers: Arc<DriverFactory>),
        with_moderation(moderation: Arc<ModerationService>),
        with_url_signer(url_signer: URLSigner),
        with_remote_http(remote_http: SafeHttpClient)
    );
    pub fn with_media_url(mut self, url: impl Into<String>) -> Self {
        self.media_url = trim_url(url);
        self
    }
    pub fn with_max_upload_bytes_ceiling(mut self, bytes: u64) -> Self {
        let clamped = bytes.clamp(1, omi_core::config::MAX_UPLOAD_BYTES_CEILING);
        self.max_upload_bytes_ceiling = clamped as i64;
        self
    }
    pub fn with_allow_filename_naming_rule(mut self, allow: bool) -> Self {
        self.allow_filename_naming_rule = allow;
        self
    }
    pub fn max_upload_bytes_ceiling(&self) -> i64 {
        self.max_upload_bytes_ceiling
    }

    async fn resolve_handle(
        &self,
        pol: &EffectivePolicy,
        sid: &str,
        th: bool,
    ) -> Res<(TransformOptions, bool)> {
        let Some(ref d) = self.drivers else {
            return Ok((default_handle_opts(th), false));
        };
        let o = &pol.options;
        d.resolve_handle_options(
            &o.handle_driver_id,
            &pol.group_ids,
            sid,
            o.skip_image_handle,
            th,
        )
        .await
    }
    async fn ensure_guest_ok(&self, uid: &str) -> Res {
        let ok =
            !uid.is_empty() || s_bool(&self.settings, "auth", "allow_guest_upload", false).await;
        ensure!(ok, AppError::guest_upload_disabled());
        Ok(())
    }
    fn acquire_slot(&self, req: &UploadRequest, pol: &EffectivePolicy) -> Res<Option<SlotGuard>> {
        let lim = pol.options.concurrent_upload_limit;
        ret_if!(lim <= 0, Ok(None));
        let uid = req.user_id.trim();
        let key = if uid.is_empty() {
            format!("guest:{}", req.client_ip.trim())
        } else {
            format!("user:{uid}")
        };
        let mut g = lock_m(&self.in_flight);
        let n = g.entry(key.clone()).or_insert(0);
        ensure!(*n < usize::try_from(lim).unwrap_or(1), slot_busy());
        *n += 1;
        Ok(Some(SlotGuard(Arc::clone(&self.in_flight), key)))
    }
    pub async fn effective_max_bytes(&self, pol: &EffectivePolicy) -> i64 {
        self.max_bytes(pol).await
    }
    async fn max_bytes(&self, pol: &EffectivePolicy) -> i64 {
        let g = if pol.options.max_file_size_bytes > 0 {
            pol.options.max_file_size_bytes
        } else {
            DEFAULT_MAX_BYTES
        };
        let capped = s_i64(&self.settings, "control", "max_upload_size_bytes")
            .await
            .filter(|&c| c > 0)
            .map_or(g, |c| g.min(c));
        capped.min(self.max_upload_bytes_ceiling)
    }
    async fn max_pixels(&self) -> u64 {
        let eng = self.max_pixels_eng;
        s_i64(&self.settings, "control", "max_image_pixels")
            .await
            .filter(|&c| c > 0)
            .map_or(eng, |c| (c as u64).min(eng))
    }
    async fn resolve_storage(&self, pol: &EffectivePolicy, req_sid: Option<Uuid>) -> Res<String> {
        if let Some(s) = req_sid {
            return Ok(s.to_string());
        }
        if let Some(def) = s_str(&self.settings, "storage", "default_storage_id").await
            && pol.allowed_storage_ids.iter().any(|id| id == &def)
        {
            return Ok(def);
        }
        pol.allowed_storage_ids
            .first()
            .cloned()
            .ok_or_else(AppError::storage_unavailable)
    }
    async fn find_dedup(&self, sid_s: &str, sha: &str, own: Option<Uuid>) -> Res<Option<FileBlob>> {
        let q = format!(
            "SELECT {FILE_BLOB_COLS} FROM file_blobs fb WHERE fb.storage_id = $1 AND fb.sha256 = $2 AND fb.status = 'active' AND NOT EXISTS (SELECT 1 FROM photo_routes pr WHERE pr.blob_id = fb.id AND pr.scan_status IN ('pending','suspect','blocked')) AND ($3::uuid IS NULL OR EXISTS (SELECT 1 FROM photo_routes own WHERE own.blob_id = fb.id AND own.user_id = $3 AND own.is_deleted = false)) ORDER BY fb.created_at ASC LIMIT 1"
        );
        let row = sql!(opt self.pool, &q, req_u(sid_s, "storage_id")?, sha, own)?;
        Ok(row.map(|r| from_row!(FileBlob, &r, 0; id, storage_id, sha256, md5, object_key, thumb_key, size_bytes, width, height, mime_type, ext, thumbhash, phash, ref_count, status, created_at)))
    }
    async fn build_route(
        &self,
        req: &UploadRequest,
        ext: &str,
        gid: Uuid,
        ss: &'static str,
        exif: Option<Value>,
    ) -> Res<RouteInsert> {
        let now = Utc::now();
        tiering::ensure_months(&self.pool, now, &["photo_details_hot"]).await?;
        let sk = crypto::random_alphanumeric(10)?;
        let fb = format!("{sk}.{ext}");
        let ip = req
            .client_ip
            .trim()
            .parse::<std::net::IpAddr>()
            .ok()
            .map(|i| i.to_string());
        let exp =
            (req.expires_hours > 0).then(|| now + Duration::hours(i64::from(req.expires_hours)));
        Ok(RouteInsert {
            short_key: sk,
            user_id: opt_u(&req.user_id)?,
            group_id: gid,
            visibility: normalize_visibility(&req.visibility).into(),
            scan_status: ss,
            expires_at: exp,
            orig_name: truncate_utf8(str_or(&req.original_name, &fb), 255).into(),
            raw_exif: exif,
            ip,
            ua: req.user_agent.clone(),
            now,
            ..Default::default()
        })
    }
    async fn finalize_dto(
        &self,
        pid: Uuid,
        b: &FileBlob,
        r: &RouteInsert,
        built: Option<Box<PhotoDTO>>,
        scan: (bool, bool, Option<&ScanPlan>, &[u8]),
    ) -> PhotoDTO {
        let mut dto = match built {
            Some(d) => *d,
            None => {
                let base = media_base_url(&self.settings, &self.media_url, &self.site_url).await;
                dto_from_blob(&base, self.url_signer.as_ref(), pid, b, r)
            }
        };
        ModerationService::run_post_upload_opt(
            &self.moderation,
            scan.0,
            scan.1,
            scan.2,
            &mut dto,
            scan.3,
        )
        .await;
        dto
    }

    pub async fn new_stager(&self, pol: &EffectivePolicy) -> UploadStager {
        let max_b = self.max_bytes(pol).await;
        let quota_b = (!pol.is_guest).then_some(pol.remaining_capacity.max(0));
        UploadStager::new(Path::new(&self.data_dir).join("tmp"), max_b).with_quota_limit(quota_b)
    }

    pub async fn preflight_upload_with_idem(
        &self,
        uid: &str,
        req_sid: &str,
        ip: &str,
        idem_key: &str,
    ) -> Res<(EffectivePolicy, String, Option<SlotGuard>)> {
        let uid = uid.trim();
        self.ensure_guest_ok(uid).await?;
        let peek = if !uid.is_empty() && !idem_key.trim().is_empty() {
            IdemCtx::peek_key(&self.pool, UPLOAD_IDEM_SCOPE, uid, idem_key).await?
        } else {
            IdemPeek::Missing
        };
        ensure!(
            peek != IdemPeek::InFlight,
            AppError::conflict(
                "IDEMPOTENCY_IN_PROGRESS",
                "a request with this Idempotency-Key is already in progress",
            )
        );
        let pol = self.evaluator.resolve_for_user(uid).await?;
        ensure!(
            !pol.primary_group_id.is_empty(),
            AppError::storage_unavailable()
        );
        let req_u = (!uid.is_empty())
            .then(|| opt_u(req_sid))
            .transpose()?
            .flatten();
        let sid = self.resolve_storage(&pol, req_u).await?;
        let slot = if peek != IdemPeek::Completed {
            self.evaluator
                .check_upload_allowed(&pol, uid, ip, &sid, "", 0)
                .await?;
            ensure!(
                uid.is_empty() || pol.remaining_capacity > 0,
                AppError::quota_exceeded()
            );
            let slot_req = UploadRequest {
                user_id: uid.to_string(),
                client_ip: ip.to_string(),
                ..Default::default()
            };
            self.acquire_slot(&slot_req, &pol)?
        } else {
            None
        };
        Ok((pol, sid, slot))
    }

    #[expect(clippy::too_many_arguments)]
    fn upload_idem(
        &self,
        uid: &str,
        key: &str,
        sid: &str,
        orig_name: &str,
        vis: &str,
        album_id: &str,
        expires_hours: i32,
        size_bytes: i64,
        sha256: &str,
        remote_url: &str,
    ) -> Res<Option<IdemCtx>> {
        let (clean_key, actor) = (key.trim(), uid.trim());
        // D1-03: never share an idempotency namespace across anonymous guests behind NAT.
        ret_if!(clean_key.is_empty() || actor.is_empty(), Ok(None));
        let body = json!({
            "storage_id": sid.trim(),
            "original_name": orig_name.trim(),
            "visibility": normalize_visibility(vis),
            "album_id": album_id.trim(),
            "expires_hours": expires_hours.max(0),
            "size_bytes": size_bytes.max(0),
            "sha256": sha256.trim().to_ascii_lowercase(),
            "remote_url": remote_url.trim(),
        });
        IdemCtx::parse(UPLOAD_IDEM_SCOPE, actor, Some(clean_key), &body, Utc::now())
    }

    pub async fn precheck(&self, mut req: PrecheckRequest) -> Res<PrecheckResult> {
        let (uid, miss) = (
            req.user_id.trim().to_string(),
            PrecheckResult {
                hit: false,
                photo: None,
            },
        );
        self.ensure_guest_ok(&uid).await?;
        ret_if!(
            uid.is_empty() || !s_bool(&self.settings, "storage", "dedup_enabled", true).await,
            Ok(miss)
        );
        let sha = req.sha256.trim().to_ascii_lowercase();
        chk(
            sha.len() == 64 && sha.bytes().all(|b| b.is_ascii_hexdigit()),
            "sha256 must be a 64-char hex digest",
        )?;
        chk(req.size_bytes > 0, "size_bytes must be positive")?;
        let pol = self.evaluator.resolve_for_user(&uid).await?;
        let sid = self.resolve_storage(&pol, opt_u(&req.storage_id)?).await?;
        ensure!(
            req.size_bytes <= self.max_bytes(&pol).await,
            AppError::file_too_large()
        );
        req.album_id = opt_u(&req.album_id)?
            .map(|u| u.to_string())
            .unwrap_or_default();
        let idem = self.upload_idem(
            &uid,
            &req.idempotency_key,
            &sid,
            &req.original_name,
            &req.visibility,
            &req.album_id,
            req.expires_hours,
            req.size_bytes,
            &sha,
            "",
        )?;
        if let Some(ref ic) = idem
            && let Some(cached) = ic
                .lookup::<PhotoDTO>(&self.pool, false, UPLOAD_IDEM_CONFLICT)
                .await?
        {
            return Ok(PrecheckResult {
                hit: true,
                photo: Some(cached),
            });
        }
        let ext = policy::sanitize_ext(
            Path::new(&req.original_name)
                .extension()
                .and_then(|s| s.to_str())
                .unwrap_or(""),
        );
        self.evaluator
            .check_upload_allowed(&pol, &uid, &req.client_ip, &sid, &ext, req.size_bytes)
            .await?;
        let (_, st) = self.storage_factory.for_storage_id_arc(&sid).await?;
        ensure!(st.is_enabled, AppError::storage_unavailable());
        // M02: enforce identical handle resolution & mandatory transform rules as run_pipeline.
        if !pol.options.skip_image_handle {
            let (o, has_h) = self
                .resolve_handle(&pol, &sid, st.enable_thumbnail)
                .await
                .map_err(|e| {
                    error!(err = %e, "precheck handle driver resolve failed");
                    bad_handle()
                })?;
            if has_h
                && (!matches!(o.watermark, WatermarkConfig::None)
                    || o.requires_mandatory_transform())
            {
                return Ok(miss);
            }
        }
        let Some(blob) = self
            .find_dedup(&sid, &sha, Some(req_u(&uid, "user_id")?))
            .await?
        else {
            return Ok(miss);
        };
        if req.size_bytes != blob.size_bytes {
            return Ok(miss);
        }
        pol.check_upload_limits(&uid, &sid, &blob.ext, blob.size_bytes)?;
        let ureq = UploadRequest {
            user_id: uid,
            client_ip: req.client_ip,
            user_agent: req.user_agent,
            storage_id: sid,
            original_name: req.original_name,
            visibility: req.visibility,
            album_id: req.album_id,
            expires_hours: req.expires_hours,
            idempotency_key: req.idempotency_key,
        };
        match self
            .attach_existing(
                &pol,
                &blob,
                ureq,
                true,
                idem.as_ref().map(|ic| (ic, None)),
                200,
            )
            .await
        {
            Ok(photo) => Ok(PrecheckResult {
                hit: true,
                photo: Some(photo),
            }),
            Err(e) if e.code == "BLOB_UNAVAILABLE" || e.status == 404 => Ok(miss),
            Err(e) => Err(e),
        }
    }

    pub async fn upload_bytes(&self, req: UploadRequest, bytes: Vec<u8>) -> Res<PhotoDTO> {
        self.upload_bytes_with(req, bytes, None, None).await
    }
    pub async fn upload_stream<R: AsyncRead + Unpin>(
        &self,
        mut req: UploadRequest,
        mut src: R,
    ) -> Res<PhotoDTO> {
        let (pol, sid, _slot, aid) = self.prepare_req(&mut req, None).await?;
        let mut stg = self.new_stager(&pol).await;
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            let n = match src.read(&mut buf).await {
                Ok(n) => n,
                Err(e) => {
                    stg.abort().await;
                    return Err(ierr("UPLOAD_READ_ERROR")(e));
                }
            };
            if n == 0 {
                break;
            }
            if let Err(e) = stg.push(&buf[..n]).await {
                stg.abort().await;
                return Err(e);
            }
        }
        let staged = stg.finish().await?;
        self.run_pipeline(&mut req, staged, &pol, &sid, aid, None)
            .await
    }
    /// Completes a pre-staged multipart upload using the preflight `EffectivePolicy` without
    /// repeating policy/rate DB queries or double-staging to disk, while still validating
    /// `req.storage_id` against `pol.allowed_storage_ids` and clamping size by `control.max_upload_size_bytes`.
    pub async fn upload_staged(
        &self,
        mut req: UploadRequest,
        staged: StagedUpload,
        pol: EffectivePolicy,
        slot: Option<SlotGuard>,
    ) -> Res<PhotoDTO> {
        let _slot = slot;
        if req.user_id.trim().is_empty() {
            (
                req.storage_id,
                req.visibility,
                req.album_id,
                req.expires_hours,
            ) = (String::new(), VISIBILITY_PUBLIC.into(), String::new(), 0);
        }
        let prep: Res<(String, Option<Uuid>)> = async {
            let req_u = (!req.user_id.trim().is_empty())
                .then(|| opt_u(&req.storage_id))
                .transpose()?
                .flatten();
            let sid = self.resolve_storage(&pol, req_u).await?;
            let max_b = self.max_bytes(&pol).await;
            ensure!(staged.written <= max_b, AppError::file_too_large());
            ensure!(staged.written > 0, AppError::unsupported_file_type());
            pol.check_upload_limits(&req.user_id, &sid, "", staged.written)?;
            let aid = opt_u(&req.album_id)?;
            req.album_id = aid.map(|u| u.to_string()).unwrap_or_default();
            Ok((sid, aid))
        }
        .await;
        let (sid, aid) = match prep {
            Ok(v) => v,
            Err(e) => {
                staged.cleanup().await;
                return Err(e);
            }
        };
        self.run_pipeline(&mut req, staged, &pol, &sid, aid, None)
            .await
    }

    async fn prepare_req(
        &self,
        req: &mut UploadRequest,
        pre: Option<(EffectivePolicy, String, Option<SlotGuard>)>,
    ) -> Res<(EffectivePolicy, String, Option<SlotGuard>, Option<Uuid>)> {
        if req.user_id.trim().is_empty() {
            (
                req.storage_id,
                req.visibility,
                req.album_id,
                req.expires_hours,
            ) = (String::new(), VISIBILITY_PUBLIC.into(), String::new(), 0);
        }
        let (pol, sid, slot) = match pre {
            Some(v) => v,
            None => {
                self.preflight_upload_with_idem(
                    &req.user_id,
                    &req.storage_id,
                    &req.client_ip,
                    &req.idempotency_key,
                )
                .await?
            }
        };
        let aid = opt_u(&req.album_id)?;
        req.album_id = aid.map(|u| u.to_string()).unwrap_or_default();
        Ok((pol, sid, slot, aid))
    }
    async fn upload_bytes_with(
        &self,
        mut req: UploadRequest,
        bytes: Vec<u8>,
        pre: Option<(EffectivePolicy, String, i64, Option<SlotGuard>)>,
        pre_idem: Option<(IdemCtx, IdemLease)>,
    ) -> Res<PhotoDTO> {
        let (pre_triple, pre_max) = match pre {
            Some((p, s, m, sl)) => (Some((p, s, sl)), Some(m)),
            None => (None, None),
        };
        let prep_res: Res<PreparedUpload> = async {
            let (pol, sid, slot, aid) = self.prepare_req(&mut req, pre_triple).await?;
            let written = bytes.len() as i64;
            let max_b = match pre_max {
                Some(m) => m,
                None => self.max_bytes(&pol).await,
            };
            ensure!(written <= max_b, AppError::file_too_large());
            ensure!(written > 0, AppError::unsupported_file_type());
            let data = Bytes::from(bytes);
            let hdr = data[..data.len().min(64)].to_vec();
            let (sha, md5) = hash_hex_async(data.clone()).await?;
            let staged = StagedUpload {
                mem: Some(data),
                path: PathBuf::new(),
                written,
                sha256: sha,
                md5,
                hdr,
                tmp: TempFile(None),
            };
            Ok((pol, sid, slot, aid, staged))
        }
        .await;
        let (pol, sid, _slot, aid, staged) = match prep_res {
            Ok(v) => v,
            Err(e) => {
                if let Some((ic, lease)) = pre_idem {
                    ic.release_in_flight(&self.pool, lease).await;
                }
                return Err(e);
            }
        };
        self.run_pipeline(&mut req, staged, &pol, &sid, aid, pre_idem)
            .await
    }
    async fn try_dedup(
        &self,
        pol: &EffectivePolicy,
        req: &mut UploadRequest,
        sid: &str,
        sha: &str,
        idem: Option<(&IdemCtx, Option<IdemLease>)>,
    ) -> Res<Option<PhotoDTO>> {
        let Some(ex) = self.find_dedup(sid, sha, None).await? else {
            return Ok(None);
        };
        req.storage_id = sid.into();
        match self
            .attach_existing(pol, &ex, req.clone(), false, idem, 201)
            .await
        {
            Ok(dto) => Ok(Some(dto)),
            Err(e) if e.code == "BLOB_UNAVAILABLE" || e.status == 404 => Ok(None),
            Err(e) => Err(e),
        }
    }

    async fn run_pipeline(
        &self,
        req: &mut UploadRequest,
        staged: StagedUpload,
        pol: &EffectivePolicy,
        sid: &str,
        aid: Option<Uuid>,
        pre_idem: Option<(IdemCtx, IdemLease)>,
    ) -> Res<PhotoDTO> {
        let StagedUpload {
            mut mem,
            mut path,
            written,
            sha256: sha_hex,
            md5: md5_hex,
            hdr,
            tmp,
        } = staged;
        let mut idem_pair: Option<(IdemCtx, IdemLease)> = pre_idem;
        let res = async {
            if idem_pair.is_none()
                && let Some(ic) = self.upload_idem(
                    &req.user_id,
                    &req.idempotency_key,
                    sid,
                    &req.original_name,
                    &req.visibility,
                    &req.album_id,
                    req.expires_hours,
                    written,
                    &sha_hex,
                    "",
                )?
            {
                match ic
                    .claim_in_flight::<PhotoDTO>(&self.pool, 60, UPLOAD_IDEM_CONFLICT)
                    .await?
                {
                    IdemClaim::Replayed(cached, _) => return Ok(cached),
                    IdemClaim::Claimed(lease) => idem_pair = Some((ic, lease)),
                }
            }
            let idem_ref = idem_pair.as_ref().map(|(ic, l)| (ic, Some(*l)));
            let (dm, de) = sniff_image_bytes(&hdr).ok_or_else(AppError::unsupported_file_type)?;
            pol.check_upload_limits(&req.user_id, sid, de, written)?;
            let (drv, st) = self.storage_factory.for_storage_id_arc(sid).await?;
            ensure!(st.is_enabled, AppError::storage_unavailable());
            let (opts, has_h) = self
                .resolve_handle(pol, sid, st.enable_thumbnail)
                .await
                .map_err(|e| {
                    error!(err = %e, "handle driver resolve failed");
                    bad_handle()
                })?;
            let (has_wm, mandatory) = (
                has_h && !matches!(opts.watermark, WatermarkConfig::None),
                has_h && opts.requires_mandatory_transform(),
            );
            let dedup = s_bool(&self.settings, "storage", "dedup_enabled", true).await && !has_wm;
            if dedup
                && !mandatory
                && let Some(dto) = self.try_dedup(pol, req, sid, &sha_hex, idem_ref).await?
            {
                return Ok(dto);
            }

            let (mut f_size, mut f_mime, mut f_ext, mut rewritten) =
                (written, dm.to_string(), de.to_string(), false);
            let (mut w, mut h, mut th, mut tb, mut ph, mut exif) =
                (0i32, 0i32, vec![], Bytes::new(), None, json!({}));
            let max_px_v = self.max_pixels().await;
            if let Some(ref mp) = self.media_proc {
                let strip = opts.strip_exif;
                let (raw_fb, proc_res) = if !path.as_os_str().is_empty() {
                    match mp.process_local_file(&path, opts.clone()).await {
                        Err(MediaError::ForbiddenPath(_)) => {
                            let raw = take_staged_bytes(&mut mem, &path).await?;
                            let fb = (!mandatory).then(|| raw.clone());
                            (fb, mp.process_bytes(raw, opts).await)
                        }
                        other => (None, other),
                    }
                } else {
                    let raw = take_staged_bytes(&mut mem, &path).await?;
                    let fb = (!mandatory).then(|| raw.clone());
                    (fb, mp.process_bytes(raw, opts).await)
                };
                match proc_res {
                    Ok(out) => {
                        if !out.output_bytes.is_empty() {
                            f_size = out.output_bytes.len() as i64;
                            if out.output_rewritten {
                                path.clear();
                                rewritten = true;
                            }
                            mem = Some(out.output_bytes);
                        } else {
                            mem = raw_fb;
                        }
                        (tb, th, ph) = (
                            out.thumb_bytes,
                            out.thumb_hash,
                            (out.p_hash != 0).then_some(out.p_hash),
                        );
                        (w, h) = (
                            if out.width > 0 { out.width as i32 } else { w },
                            if out.height > 0 { out.height as i32 } else { h },
                        );
                        f_mime = str_or(&out.mime, &f_mime).into();
                        if !out.ext.is_empty() {
                            f_ext = policy::sanitize_ext(&out.ext);
                        }
                        if !out.exif.is_empty() {
                            let v = Value::Object(out.exif);
                            exif = if strip {
                                sanitize_public_exif(Some(v))
                            } else {
                                v
                            };
                        }
                    }
                    Err(e @ MediaError::PixelLimitExceeded { .. }) => return Err(px_err(e)),
                    Err(MediaError::InvalidImage(_)) => {
                        return Err(AppError::unsupported_file_type());
                    }
                    Err(e) if mandatory => {
                        return Err(AppError::media_engine_unavailable(format!(
                            "mandatory image processing failed: {e}"
                        )));
                    }
                    Err(err) => {
                        mem = raw_fb;
                        warn!(err = %err, "media engine unavailable; falling back to probe");
                        (w, h) = probe_dims_fallback(&mem, &path, max_px_v).await?;
                    }
                }
            } else {
                ensure!(!mandatory, need_media());
                (w, h) = probe_dims_fallback(&mem, &path, max_px_v).await?;
            }
            ensure!(w > 0 && h > 0, AppError::unsupported_file_type());
            let px = (w.max(0) as u64).saturating_mul(h.max(0) as u64);
            ensure!(
                max_px_v == 0 || px <= max_px_v,
                px_err(format!(
                    "image dimensions {w}x{h} ({px} px) exceed max_image_pixels ({max_px_v})"
                ))
            );

            let (f_sha, f_md5) = if rewritten {
                hash_hex_async(read_staged_bytes(&mem, &path).await?).await?
            } else {
                (sha_hex, md5_hex)
            };
            if dedup
                && mandatory
                && let Some(dto) = self.try_dedup(pol, req, sid, &f_sha, idem_ref).await?
            {
                return Ok(dto);
            }

            let (key_res, (scan_plan, scan_st, scan_err)) = tokio::join!(
                reserve_key_with_policy(
                    (&self.pool, drv.as_ref(), &st),
                    (&f_sha, &f_md5),
                    (&req.original_name, &req.user_id, &f_ext),
                    Utc::now(),
                    self.allow_filename_naming_rule,
                ),
                ModerationService::resolve_scan_opt(&self.moderation, &pol.group_ids),
            );
            let (obj_key, key_guard) = key_res?;
            let sync_b = if scan_plan.as_ref().is_some_and(|p| p.first_is_sync) {
                read_staged_bytes(&mem, &path).await.unwrap_or_default()
            } else {
                Bytes::new()
            };
            let put_main = async {
                if !path.as_os_str().is_empty() {
                    if let Some(local) = drv.as_local() {
                        local
                            .put_local_file_move(&obj_key, &path)
                            .await
                            .map_err(storage_put_err)
                    } else {
                        let file = tokio::fs::File::open(&path).await.map_err(io_err)?;
                        let stream: ByteStream = Box::pin(
                            ReaderStream::with_capacity(file, 64 * 1024).map_err(StorageError::Io),
                        );
                        drv.put_stream(&obj_key, stream, Some(f_size.max(0) as u64), &f_mime)
                            .await
                            .map_err(storage_put_err)
                    }
                } else {
                    drv.put(&obj_key, take_staged_bytes(&mut mem, &path).await?, &f_mime)
                        .await
                        .map_err(storage_put_err)
                }
            };
            let (main_res, thumb_key) = tokio::join!(
                put_main,
                put_thumb(drv.as_ref(), st.enable_thumbnail, &obj_key, tb)
            );
            if let Err(err) = main_res {
                key_guard
                    .rollback_cleanup(&self.pool, drv.as_ref(), &thumb_key)
                    .await;
                return Err(err);
            }

            let base_opt = if idem_ref.is_some() {
                Some(media_base_url(&self.settings, &self.media_url, &self.site_url).await)
            } else {
                None
            };
            type PersistOut = Result<
                (Uuid, FileBlob, RouteInsert, bool, Option<Box<PhotoDTO>>, bool),
                Box<PhotoDTO>,
            >;
            let persist: Res<PersistOut> = async {
                let (sid_u, gid_u) = (
                    req_u(sid, "storage_id")?,
                    req_u(&pol.primary_group_id, "group_id")?,
                );
                let mut route = self
                    .build_route(req, &f_ext, gid_u, scan_st, Some(exif))
                    .await?;
                let mut blob = mk_blob(
                    sid.into(),
                    (f_sha, f_md5),
                    (obj_key.clone(), thumb_key.clone()),
                    (f_size, w, h),
                    (f_mime, f_ext),
                    (th, ph),
                    route.now,
                );
                let dedup_tx_q = format!(
                    "SELECT {FILE_BLOB_COLS} FROM file_blobs fb WHERE fb.storage_id = $1 AND fb.sha256 = $2 AND fb.status = 'active' AND NOT EXISTS (SELECT 1 FROM photo_routes pr WHERE pr.blob_id = fb.id AND pr.scan_status IN ('pending','suspect','blocked')) ORDER BY fb.created_at ASC LIMIT 1 FOR UPDATE"
                );
                let tx_out = try_tx!(self.pool, |mut tx| {
                    // Strict DAG: L_idem -> L_dedup -> L6(file_blobs) -> L7(users) -> L8(albums).
                    if let Some((ic, lease)) = idem_ref {
                        xact_lock_key(&tx, ic.lock_key_i64()).await?;
                        if lease.is_none()
                            && let Some(cached) = ic
                                .lookup::<PhotoDTO>(&tx, true, UPLOAD_IDEM_CONFLICT)
                                .await?
                        {
                            return Ok(Err(Box::new(cached)));
                        }
                    }
                    let existing_blob = if dedup {
                        xact_lock(&tx, &format!("omi:blob_dedup:{sid_u}:{}", blob.sha256)).await?;
                        sql!(opt tx, &dedup_tx_q, sid_u, blob.sha256)?.map(|r| {
                            from_row!(FileBlob, &r, 0; id, storage_id, sha256, md5, object_key, thumb_key, size_bytes, width, height, mime_type, ext, thumbhash, phash, ref_count, status, created_at)
                        })
                    } else {
                        None
                    };
                    let debit_sz = existing_blob.as_ref().map_or(f_size, |b| b.size_bytes);
                    if let Some(uid) = route.user_id {
                        debit_quota_tx(&tx, uid, debit_sz).await?;
                    }
                    let (bid, reused) = if let Some(ex) = existing_blob {
                        let ex_bid = req_u(&ex.id, "blob_id")?;
                        sql!(exec tx, INC_REF_Q, ex_bid)?;
                        blob = ex;
                        (ex_bid, true)
                    } else {
                        let bid = ins_blob_tx(&tx, sid_u, &blob).await?;
                        key_guard.release_lease_tx(&tx).await?;
                        blob.id = bid.to_string();
                        (bid, false)
                    };
                    let (pid, enq) = self
                        .finish_route_tx(&mut tx, bid, &mut route, aid, scan_plan.as_ref())
                        .await?;
                    let built =
                        if let (Some((ic, lease)), Some(base)) = (idem_ref, base_opt.as_deref()) {
                            let dto =
                                dto_from_blob(base, self.url_signer.as_ref(), pid, &blob, &route);
                            let dto_v = serde_json::to_value(&dto).map_err(json_err)?;
                            ic.store_with_status(&tx, &dto_v, 201, lease).await?;
                            Some(Box::new(dto))
                        } else {
                            None
                        };
                    Ok(Ok((bid, pid, enq, built, reused)))
                })?;
                match tx_out {
                    Ok((_, pid, enq, built, reused)) => {
                        Ok(Ok((pid, blob, route, enq, built, reused)))
                    }
                    Err(cached) => Ok(Err(cached)),
                }
            }
            .await;
            let (pid, blob, route, enq, built, reused) = match persist {
                Ok(Ok(v)) => v,
                Ok(Err(cached)) => {
                    key_guard
                        .rollback_cleanup(&self.pool, drv.as_ref(), &thumb_key)
                        .await;
                    return Ok(*cached);
                }
                Err(err) => {
                    key_guard
                        .rollback_cleanup(&self.pool, drv.as_ref(), &thumb_key)
                        .await;
                    return Err(err);
                }
            };
            if reused {
                key_guard
                    .rollback_cleanup(&self.pool, drv.as_ref(), &thumb_key)
                    .await;
            }
            let init_scan = route.scan_status;
            let dto = self
                .finalize_dto(
                    pid,
                    &blob,
                    &route,
                    built,
                    (enq, scan_err, scan_plan.as_ref(), &sync_b),
                )
                .await;
            if dto.scan_status != init_scan
                && let Some((ic, _)) = idem_ref
                && let Ok(v) = serde_json::to_value(&dto)
            {
                let _ = ic.refresh_response(&self.pool, &v).await;
            }
            Ok(dto)
        }
        .await;
        if res.is_err()
            && let Some((ic, lease)) = idem_pair
        {
            ic.release_in_flight(&self.pool, lease).await;
        }
        tmp.cleanup().await;
        res
    }

    async fn finish_route_tx(
        &self,
        tx: &mut Tx<'_>,
        bid: Uuid,
        route: &mut RouteInsert,
        aid: Option<Uuid>,
        sp: Option<&ScanPlan>,
    ) -> Res<(Uuid, bool)> {
        let pid = ins_route_tx(tx, bid, route).await?;
        let tx_ref: &Tx<'_> = tx;
        if let (Some(a), Some(u)) = (aid, route.user_id)
            && let Some(lid) = sql!(opt_val tx_ref, ALB_LK_Q, a, u)? as Option<Uuid>
        {
            sql!(exec tx_ref, ALB_INS_Q, lid, pid)?;
            refresh_albums_tx(tx_ref, &[lid], Some(pid)).await?;
        }
        // CE-B5: enqueue scan job INSIDE upload tx.
        Ok((
            pid,
            ModerationService::enqueue_opt_tx(&self.moderation, tx_ref, pid, sp).await?,
        ))
    }

    async fn attach_existing(
        &self,
        pol: &EffectivePolicy,
        blob: &FileBlob,
        req: UploadRequest,
        acq: bool,
        idem: Option<(&IdemCtx, Option<IdemLease>)>,
        http_status: i16,
    ) -> Res<PhotoDTO> {
        let (bid, gid, aid) = (
            req_u(&blob.id, "blob_id")?,
            req_u(&pol.primary_group_id, "group_id")?,
            opt_u(&req.album_id)?,
        );
        let _slot = if acq {
            self.acquire_slot(&req, pol)?
        } else {
            None
        };
        let (scan_plan, ss, scan_err) =
            ModerationService::resolve_scan_opt(&self.moderation, &pol.group_ids).await;
        let mut route = self.build_route(&req, &blob.ext, gid, ss, None).await?;
        let base_opt = if idem.is_some() {
            Some(media_base_url(&self.settings, &self.media_url, &self.site_url).await)
        } else {
            None
        };
        type UploadTxOut = Result<(Uuid, bool, Option<Box<PhotoDTO>>), Box<PhotoDTO>>;
        let tx_out: UploadTxOut = try_tx!(self.pool, |mut tx| {
            // Strict DAG: L_idem -> L_dedup -> L6(file_blobs) -> L7(users) -> L8(albums).
            if let Some((ic, lease)) = idem {
                xact_lock_key(&tx, ic.lock_key_i64()).await?;
                if lease.is_none()
                    && let Some(cached) = ic
                        .lookup::<PhotoDTO>(&tx, true, UPLOAD_IDEM_CONFLICT)
                        .await?
                {
                    return Ok(Err(Box::new(cached)));
                }
            }
            xact_lock(
                &tx,
                &format!("omi:blob_dedup:{}:{}", blob.storage_id, blob.sha256),
            )
            .await?;
            // CE-B4 + CE-B8: L6(file_blobs) -> L7(users) -> L8(albums); re-verify active + no unpassed routes.
            let (bs, unp) =
                row_get!(sql!(req tx, AppError::photo_not_found, DEDUP_LK_Q, bid)?; String, bool);
            ensure!(bs == "active" && !unp, blob_unavail());
            if let Some(uid) = route.user_id {
                debit_quota_tx(&tx, uid, blob.size_bytes).await?;
            }
            sql!(exec tx, INC_REF_Q, bid)?;
            let (pid, enq) = self
                .finish_route_tx(&mut tx, bid, &mut route, aid, scan_plan.as_ref())
                .await?;
            let built = if let (Some((ic, lease)), Some(base)) = (idem, base_opt.as_deref()) {
                let dto = dto_from_blob(base, self.url_signer.as_ref(), pid, blob, &route);
                let dto_v = serde_json::to_value(&dto).map_err(json_err)?;
                ic.store_with_status(&tx, &dto_v, http_status, lease)
                    .await?;
                Some(Box::new(dto))
            } else {
                None
            };
            Ok(Ok((pid, enq, built)))
        })?;
        let (pid, enq, built) = match tx_out {
            Ok(v) => v,
            Err(cached) => return Ok(*cached),
        };
        let sync_b = if !enq
            && !scan_err
            && scan_plan.as_ref().is_some_and(|p| p.first_is_sync)
            && let Ok((drv, _)) = self
                .storage_factory
                .for_storage_id_arc(&blob.storage_id)
                .await
        {
            drv.get_bytes(&blob.object_key)
                .await
                .map(|(b, _)| b)
                .unwrap_or_default()
        } else {
            Bytes::new()
        };
        let init_scan = route.scan_status;
        let dto = self
            .finalize_dto(
                pid,
                blob,
                &route,
                built,
                (enq, scan_err, scan_plan.as_ref(), &sync_b),
            )
            .await;
        if dto.scan_status != init_scan
            && let Some((ic, _)) = idem
            && let Ok(v) = serde_json::to_value(&dto)
        {
            let _ = ic.refresh_response(&self.pool, &v).await;
        }
        Ok(dto)
    }

    pub async fn upload_remote_url(&self, mut req: UploadRequest, raw_url: &str) -> Res<PhotoDTO> {
        self.ensure_guest_ok(req.user_id.trim()).await?;
        let blk = AppError::remote_url_blocked;
        let parsed = Url::parse(raw_url.trim()).map_err(|_| blk())?;
        ensure!(matches!(parsed.scheme(), "http" | "https"), blk());
        let safe = match self.remote_http.as_ref() {
            Some(c) => c,
            None => REMOTE_HTTP.as_ref().map_err(|_| blk())?,
        };
        safe.validate_url(parsed.as_str()).map_err(|_| blk())?;
        if req.original_name.trim().is_empty()
            && let Some(seg) = parsed
                .path_segments()
                .and_then(|mut s| s.next_back())
                .filter(|s| !s.is_empty())
        {
            req.original_name = truncate_utf8(seg, 255).into();
        }
        let aid = opt_u(&req.album_id)?;
        req.album_id = aid.map(|u| u.to_string()).unwrap_or_default();
        let idem_pair = if let Some(ic) = self.upload_idem(
            &req.user_id,
            &req.idempotency_key,
            req.storage_id.trim(),
            &req.original_name,
            &req.visibility,
            &req.album_id,
            req.expires_hours,
            0,
            "",
            parsed.as_str(),
        )? {
            match ic
                .claim_in_flight::<PhotoDTO>(&self.pool, 120, UPLOAD_IDEM_CONFLICT)
                .await?
            {
                IdemClaim::Replayed(cached, _) => return Ok(cached),
                IdemClaim::Claimed(lease) => Some((ic, lease)),
            }
        } else {
            None
        };
        let fetch_res: Res<(EffectivePolicy, String, Option<SlotGuard>, StagedUpload)> = async {
            let (pol, sid, slot) = self
                .preflight_upload_with_idem(&req.user_id, &req.storage_id, &req.client_ip, "")
                .await?;
            let max_b = self.max_bytes(&pol).await;
            let mut resp = safe
                .get_response(parsed.as_str(), "remote_upload")
                .await
                .map_err(|e| match e {
                    DriverError::SsrfBlocked(_) => blk(),
                    o => AppError::unprocessable(
                        "REMOTE_FETCH_FAILED",
                        format!("failed to fetch remote URL: {o}"),
                    ),
                })?;
            let st = resp.status();
            if !st.is_success() {
                return Err(AppError::unprocessable(
                    "REMOTE_FETCH_FAILED",
                    format!("remote URL returned HTTP {}", st.as_u16()),
                ));
            }
            if omi_drivers::http::check_content_length_cap(&resp, max_b.max(0) as usize).is_err() {
                return Err(AppError::file_too_large());
            }
            if !pol.is_guest
                && omi_drivers::http::check_content_length_cap(
                    &resp,
                    pol.remaining_capacity.max(0) as usize,
                )
                .is_err()
            {
                return Err(AppError::quota_exceeded());
            }
            let mut stager = self.new_stager(&pol).await;
            while let Some(chunk) = match resp.chunk().await {
                Ok(c) => c,
                Err(e) => {
                    stager.abort().await;
                    return Err(AppError::unprocessable(
                        "REMOTE_FETCH_FAILED",
                        format!("failed reading remote URL: {e}"),
                    ));
                }
            } {
                if let Err(e) = stager.push_bytes(chunk).await {
                    stager.abort().await;
                    return Err(e);
                }
            }
            let staged = stager.finish().await?;
            Ok((pol, sid, slot, staged))
        }
        .await;
        let (pol, sid, _slot, staged) = match fetch_res {
            Ok(v) => v,
            Err(e) => {
                if let Some((ic, lease)) = idem_pair {
                    ic.release_in_flight(&self.pool, lease).await;
                }
                return Err(e);
            }
        };
        let aid = if req.user_id.trim().is_empty() {
            (
                req.storage_id,
                req.visibility,
                req.album_id,
                req.expires_hours,
            ) = (String::new(), VISIBILITY_PUBLIC.into(), String::new(), 0);
            None
        } else {
            aid
        };
        self.run_pipeline(&mut req, staged, &pol, &sid, aid, idem_pair)
            .await
    }
}

async fn probe_dims_fallback(mem: &Option<Bytes>, path: &Path, max_px: u64) -> Res<(i32, i32)> {
    let bytes = read_staged_bytes(mem, path).await?;
    let px = if max_px > 0 {
        max_px
    } else {
        omi_media::DEFAULT_MAX_PIXELS
    };
    tokio::task::spawn_blocking(move || probe_dims(&bytes, px).map(|(w, h, _)| (w, h)))
        .await
        .map_err(ierr("PROBE_TASK_ERROR"))?
}
