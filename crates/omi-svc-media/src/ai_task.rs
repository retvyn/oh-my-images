use std::num::{NonZeroU8, NonZeroU32};

use omi_core::model::{
    AI_TASK_STATUS_COMPLETED, AI_TASK_STATUS_FAILED, AI_TASK_STATUS_RUNNING, AI_TASK_STATUS_STALE,
    AI_TASK_TYPE_DESCRIPTION, AI_TASK_TYPE_ENHANCE, AI_TASK_TYPE_FILENAME, AI_TASK_TYPE_OCR,
    AI_TASK_TYPE_REMOVE_BG, AI_TASK_TYPE_TAGS, AITask,
};
use omi_core::worker::QUEUE_MEDIA;
use omi_drivers::ai::{DriverSummary, EnhanceResult};
use omi_media::{FitMode, OutputFormat, TransformOptions};

use crate::common::*;
use crate::factory::{DriverFactory, StorageFactory};
use crate::moderation::ModerationService;
use crate::photo::PhotoService;

sql_consts!(
    AI_COLS = "id::text, user_id::text, photo_id::text, driver_id::text, task_type, status, COALESCE(result, '{}'::jsonb), COALESCE(error_msg, ''), created_at",
    AI_DONE_Q = "UPDATE ai_tasks_hot SET status = 'completed', result = $2, error_msg = '' WHERE id = $1 AND status <> 'completed'",
    AI_FAIL_Q = "UPDATE ai_tasks_hot SET status = 'failed', error_msg = $2 WHERE id = $1 AND status <> 'completed'",
    AI_LEDGER_UPD_Q = "UPDATE job_effect_ledger SET result_json = $2 WHERE effect_scope = 'ai_enhance' AND effect_key = $1",
);
err_fns!(ai_busy => AppError::conflict("AI_TASK_IN_PROGRESS", "ai task is currently running on another worker"));

priv_struct! {
    #[derive(Debug, Serialize, Deserialize)] struct AiTaskJobPayload { task_id: String, prompt: String }
    struct TaskPhoto { sid: String, gid: String, obj: String, mime: String, ow: i32, oh: i32, oname: String, vis: String }
    struct PreparedEnh { bytes: Bytes, mime: String, ext: String, w: i32, h: i32, thumb: Bytes, thumbhash: Vec<u8>, phash: Option<i64>, orig_ratio: f64, ratio_fixed: bool }
    pub struct AITaskService {
        pool: PgPool, settings: OptSt, drivers: Arc<DriverFactory>, storage_factory: Arc<StorageFactory>,
        photo_svc: Option<Arc<PhotoService>>, moderation: Option<Arc<ModerationService>>,
        media_proc: Option<Arc<dyn MediaProcessor>>, max_pixels_eng: u64,
        queue: Option<Arc<QueueClient>>, site_url: String, media_url: String,
        url_signer: Option<URLSigner>, max_upload_bytes_ceiling: i64,
    }
}
impl_opaque_debug!(AITaskService, site_url);

fn scan_ai_task(r: &Row) -> AITask {
    from_row!(AITask, r, 0; id, user_id, photo_id, driver_id, task_type, status, result, error_msg, created_at)
}
fn parse_enh_ledger(saved: Value) -> Option<(Option<PhotoDTO>, JMap)> {
    let meta = saved.get("meta").and_then(Value::as_object).cloned();
    let dto = serde_json::from_value::<PhotoDTO>(saved.get("photo").cloned().unwrap_or(saved)).ok();
    meta.map(|m| (dto.clone(), m))
        .or_else(|| dto.map(|d| (Some(d), JMap::new())))
}

impl AITaskService {
    #[expect(clippy::too_many_arguments)]
    pub fn new(
        pool: PgPool,
        settings: OptSt,
        cipher: Cipher,
        storage_factory: Arc<StorageFactory>,
        photo_svc: Option<Arc<PhotoService>>,
        media_proc: Option<Arc<dyn MediaProcessor>>,
        queue: Option<Arc<QueueClient>>,
        site_url: impl Into<String>,
    ) -> Self {
        let max_pixels_eng = max_px(media_proc.as_ref());
        Self {
            drivers: Arc::new(DriverFactory::new(pool.clone(), cipher)),
            pool,
            settings,
            storage_factory,
            photo_svc,
            moderation: None,
            media_proc,
            max_pixels_eng,
            queue,
            site_url: trim_url(site_url),
            media_url: String::new(),
            url_signer: None,
            max_upload_bytes_ceiling: omi_core::config::DEFAULT_MAX_UPLOAD_BYTES as i64,
        }
    }
    pub fn with_media_url(mut self, url: impl Into<String>) -> Self {
        self.media_url = trim_url(url);
        self
    }
    pub fn with_max_upload_bytes_ceiling(mut self, bytes: u64) -> Self {
        self.max_upload_bytes_ceiling =
            bytes.clamp(1, omi_core::config::MAX_UPLOAD_BYTES_CEILING) as i64;
        self
    }
    pub fn with_driver_factory(mut self, drivers: Arc<DriverFactory>) -> Self {
        self.drivers = drivers;
        self
    }
    with_opt!(
        with_moderation(moderation: Arc<ModerationService>),
        with_url_signer(url_signer: URLSigner)
    );
    pub async fn list_enabled_drivers(&self) -> Res<Vec<DriverSummary>> {
        self.drivers.list_enabled_ai().await
    }
    worker_handler!(JOB_TYPE_AI_TASK, AiTaskJobPayload, |s, p, _c| s
        .process_inner(&p.task_id, &p.prompt, true)
        .await);

    pub async fn enqueue_task(
        &self,
        uid: &str,
        adm: bool,
        pid: &str,
        did: &str,
        tt: &str,
        p: &str,
    ) -> Res<AITask> {
        self.enqueue_task_with_idempotency(uid, adm, pid, did, tt, p, None)
            .await
    }

    #[expect(clippy::too_many_arguments)]
    pub async fn enqueue_task_with_idempotency(
        &self,
        uid_s: &str,
        adm: bool,
        pid_s: &str,
        did_s: &str,
        tt_s: &str,
        prompt: &str,
        idem_k: OptS<'_>,
    ) -> Res<AITask> {
        let tt = tt_s.trim();
        ensure!(
            matches!(
                tt,
                AI_TASK_TYPE_TAGS
                    | AI_TASK_TYPE_DESCRIPTION
                    | AI_TASK_TYPE_ENHANCE
                    | AI_TASK_TYPE_OCR
                    | AI_TASK_TYPE_REMOVE_BG
                    | AI_TASK_TYPE_FILENAME
            ),
            verr(format!("invalid task_type {tt:?}"))
        );
        let (uid, pid) = (req_u(uid_s, "user_id")?, req_u(pid_s, "photo_id")?);
        let owner = owner_photo(&self.pool, pid, uid_s, adm).await?;
        let target_u = owner
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|o| req_u(o, "owner_id"))
            .transpose()?
            .unwrap_or(uid);
        let (_, res_did) = self.drivers.ai_by_id(did_s).await?;
        let (did, cp) = (req_u(&res_did, "driver_id")?, prompt.trim());
        let now = Utc::now();
        let idem = if idem_k.map(str::trim).is_some_and(|s| !s.is_empty()) {
            let req_j = json!({ "photo_id": pid.to_string(), "driver_id": did.to_string(), "task_type": tt, "prompt": cp });
            IdemCtx::parse("ai_task", uid.to_string(), idem_k, &req_j, now)?
        } else {
            None
        };
        let cur_rev: i32 = sql!(
            opt_val self.pool,
            "SELECT revision FROM photo_routes WHERE id = $1 AND is_deleted = false",
            pid
        )?
        .unwrap_or(1);
        // Enforce per-group daily/monthly AI quotas for non-admin users.
        if !adm {
            self.check_ai_quotas(target_u).await?;
        }
        tiering::ensure_months(&self.pool, now, &["ai_tasks_hot"]).await?;

        try_tx!(self.pool, |tx| {
            // CE-C2: lock (scope, actor, idem_key) BEFORE target lock.
            let (lk, msg) = (
                format!("omi:ai_enqueue:{pid}"),
                "Idempotency-Key was already used with a different AI task request",
            );
            if let Some(val) = IdemCtx::begin(&idem, &tx, &lk, msg).await?
                && let Ok(c) = serde_json::from_value::<AITask>(val)
            {
                return Ok(c);
            }
            let act_q = format!(
                "SELECT {AI_COLS} FROM ai_tasks_hot WHERE photo_id = $1 AND driver_id = $2 AND task_type = $3 AND status IN ('pending','running') AND COALESCE(result->>'prompt', '') = $4 ORDER BY created_at DESC LIMIT 1"
            );
            let task = if let Some(r) = sql!(opt tx, &act_q, pid, did, tt, cp)? {
                scan_ai_task(&r)
            } else {
                if tt == AI_TASK_TYPE_ENHANCE {
                    let q =
                        format!("SELECT used_capacity < {USER_CAP_SQL} FROM users WHERE id = $1");
                    if let Some(ok) = sql!(opt_val tx, &q, target_u)? as Option<bool> {
                        ensure!(ok, AppError::quota_exceeded());
                    }
                }
                let init_r = if cp.is_empty() {
                    json!({})
                } else {
                    json!({ "prompt": cp })
                };
                let ins = format!(
                    "INSERT INTO ai_tasks_hot (user_id, photo_id, driver_id, task_type, status, result, error_msg, created_at) VALUES ($1,$2,$3,$4,'pending',$5,'',$6) RETURNING {AI_COLS}"
                );
                let t = scan_ai_task(&sql!(one tx, &ins, target_u, pid, did, tt, init_r, now)?);
                if let Ok(tid_u) = Uuid::parse_str(&t.id) {
                    sql!(
                        exec tx,
                        "INSERT INTO ai_task_meta (task_id, photo_id, photo_revision, suggestion_status) VALUES ($1, $2, $3, 'pending') ON CONFLICT (task_id) DO NOTHING",
                        tid_u,
                        pid,
                        cur_rev
                    )?;
                }
                if let Some(ref q) = self.queue {
                    enq_tx(
                        q,
                        &tx,
                        (QUEUE_MEDIA, JOB_TYPE_AI_TASK),
                        format!("ai_task:{}", t.id),
                        None,
                        &AiTaskJobPayload {
                            task_id: t.id.clone(),
                            prompt: cp.into(),
                        },
                    )
                    .await?;
                }
                t
            };
            if let Some(ref ic) = idem {
                ic.store(&tx, &serde_json::to_value(&task).map_err(json_err)?)
                    .await?;
            }
            Ok(task)
        })
    }

    pub async fn list_tasks(
        &self,
        uid: &str,
        adm: bool,
        pid: &str,
        pg: i64,
        pp: i64,
    ) -> Page<AITask> {
        let mut p = SqlParams::new();
        if !adm {
            p.push(|i| format!("user_id = ${i}"), req_u(uid, "user_id")?);
        }
        push_opt_u(&mut p, pid, "photo_id")?;
        let fw = format!("v_ai_tasks {}", p.where_sql());
        paged(
            &self.pool,
            (&fw, AI_COLS, "created_at DESC"),
            &mut p,
            (pg, pp, 20),
            scan_ai_task,
        )
        .await
    }
    pub async fn get_task(&self, tid_s: &str, caller: &str, adm: bool) -> Res<AITask> {
        let q = format!("SELECT {AI_COLS} FROM v_ai_tasks WHERE id = $1 LIMIT 1");
        let task = sql!(req_map self.pool, AppError::ai_task_not_found, scan_ai_task, &q, req_u(tid_s, "task_id")?)?;
        ensure!(
            adm || task.user_id == caller.trim(),
            AppError::photo_forbidden()
        );
        Ok(task)
    }
    pub async fn process_task(&self, task_id: &str, prompt: &str) -> Res<AITask> {
        self.process_inner(task_id, prompt, false).await
    }

    async fn process_inner(&self, tid_s: &str, prompt: &str, reenter: bool) -> Res<AITask> {
        let tid = req_u(tid_s, "task_id")?;
        // CE-E1: Non-blocking cancellation-safe advisory lock (DiscardOnDrop) allows crash-retry to reclaim `running`.
        if reenter {
            try_with_advisory_lock(&self.pool, &format!("omi:ai_task_run:{tid}"), || {
                self.process_locked(tid, prompt, reenter)
            })
            .await?
            .ok_or_else(ai_busy)
        } else {
            self.process_locked(tid, prompt, reenter).await
        }
    }
    async fn process_locked(&self, tid: Uuid, prompt: &str, reenter: bool) -> Res<AITask> {
        let st = if reenter {
            "('pending','failed','running')"
        } else {
            "('pending','failed')"
        };
        let claim = format!(
            "UPDATE ai_tasks_hot SET status = 'running', error_msg = '' WHERE id = $1 AND status IN {st} RETURNING {AI_COLS}"
        );
        let mut task = match sql!(opt self.pool, &claim, tid)? {
            Some(r) => scan_ai_task(&r),
            None => {
                let q = format!("SELECT {AI_COLS} FROM ai_tasks_hot WHERE id = $1 LIMIT 1");
                let ex =
                    sql!(req_map self.pool, AppError::ai_task_not_found, scan_ai_task, &q, tid)?;
                ensure!(
                    matches!(
                        ex.status.as_str(),
                        AI_TASK_STATUS_COMPLETED | AI_TASK_STATUS_RUNNING
                    ),
                    AppError::ai_task_not_found()
                );
                return Ok(ex);
            }
        };
        // Check photo revision consistency before executing: if the photo was replaced/rehandled
        // after enqueue, mark the task stale so old tags/descriptions are never applied to new pixels.
        if let Ok(pid_u) = Uuid::parse_str(&task.photo_id)
            && let Some(meta_rev) = sql!(
                opt_val self.pool,
                "SELECT photo_revision FROM ai_task_meta WHERE task_id = $1",
                tid
            )? as Option<i32>
            && let Some(live_rev) = sql!(
                opt_val self.pool,
                "SELECT revision FROM photo_routes WHERE id = $1 AND is_deleted = false",
                pid_u
            )? as Option<i32>
            && live_rev != meta_rev
        {
            sql!(
                exec self.pool,
                "UPDATE ai_tasks_hot SET status = $2, error_msg = 'photo revision changed' WHERE id = $1",
                tid,
                AI_TASK_STATUS_STALE
            )?;
            if let Err(e) = sql!(
                exec self.pool,
                "UPDATE ai_task_meta SET suggestion_status = 'stale', updated_at = now() WHERE task_id = $1",
                tid
            ) {
                tracing::warn!(task_id = %tid, err = %e, "mark ai_task_meta stale failed");
            }
            task.status = AI_TASK_STATUS_STALE.into();
            task.error_msg = "photo revision changed".into();
            return Ok(task);
        }
        match self.execute_claimed(&task, prompt).await {
            Ok(val) => {
                sql!(exec self.pool, AI_DONE_Q, tid, val)?;
                (task.status, task.result) = (AI_TASK_STATUS_COMPLETED.into(), val);
                task.error_msg.clear();
                Ok(task)
            }
            Err(err) => {
                let msg = err.to_string();
                if let Err(e) = sql!(exec self.pool, AI_FAIL_Q, tid, msg) {
                    tracing::warn!(task_id = %tid, err = %e, "mark ai task failed status failed");
                }
                (task.status, task.error_msg) = (AI_TASK_STATUS_FAILED.into(), msg);
                Err(err)
            }
        }
    }

    async fn execute_claimed(&self, task: &AITask, prompt: &str) -> Res<Value> {
        let q = format!(
            "SELECT fb.storage_id::text, pr.group_id::text, fb.object_key, fb.mime_type, fb.width, fb.height, COALESCE(pd.original_name, ''), pr.visibility FROM {PHOTO_JOIN} WHERE pr.id = $1 AND pr.is_deleted = false"
        );
        let r =
            sql!(req self.pool, AppError::photo_not_found, &q, req_u(&task.photo_id, "photo_id")?)?;
        let ph = from_row!(TaskPhoto, &r, 0; sid, gid, obj, mime, ow, oh, oname, vis);
        let (img_b, drv, st) =
            read_storage(&self.storage_factory, &ph.sid, &ph.obj, 32 << 20).await?;
        let (prov, _) = self.drivers.ai_by_id(&task.driver_id).await?;
        let ai_e = |e: omi_drivers::DriverError| AppError::bad_gateway("AI_ERROR", e.to_string());
        match task.task_type.as_str() {
            AI_TASK_TYPE_TAGS => {
                // D8-07: memoize provider call in job_effect_ledger to avoid double-billing on retry.
                let mut tags =
                    if let Some(saved) = ledger_get(&self.pool, "ai_tags", &task.id).await? {
                        saved
                            .get("tags")
                            .map(decode_string_slice_value)
                            .unwrap_or_default()
                    } else {
                        let generated = prov.generate_tags(&img_b, &ph.mime).await.map_err(ai_e)?;
                        let v = json!({ "tags": &generated });
                        if !ledger_claim(&self.pool, "ai_tags", &task.id, &v).await?
                            && let Some(saved) = ledger_get(&self.pool, "ai_tags", &task.id).await?
                        {
                            saved
                                .get("tags")
                                .map(decode_string_slice_value)
                                .unwrap_or(generated)
                        } else {
                            generated
                        }
                    };
                if let Some(ref ps) = self.photo_svc {
                    tags = ps
                        .add_tags(&task.photo_id, &task.user_id, true, &tags)
                        .await?;
                }
                Ok(json!({ "tags": tags }))
            }
            AI_TASK_TYPE_DESCRIPTION => {
                // D8-07: memoize provider call in job_effect_ledger to avoid double-billing on retry.
                let desc = if let Some(saved) =
                    ledger_get(&self.pool, "ai_description", &task.id).await?
                    && let Some(d) = saved.get("description").and_then(Value::as_str)
                {
                    d.to_owned()
                } else {
                    let generated = prov
                        .generate_description(&img_b, &ph.mime)
                        .await
                        .map_err(ai_e)?;
                    let v = json!({ "description": &generated });
                    if !ledger_claim(&self.pool, "ai_description", &task.id, &v).await?
                        && let Some(saved) =
                            ledger_get(&self.pool, "ai_description", &task.id).await?
                        && let Some(d) = saved.get("description").and_then(Value::as_str)
                    {
                        d.to_owned()
                    } else {
                        generated
                    }
                };
                rehydrate(
                    &self.pool,
                    &task.photo_id,
                    PhotoDetailPatch {
                        ai_description: Some(desc.clone()),
                        ..Default::default()
                    },
                    true,
                )
                .await?;
                Ok(json!({ "description": desc }))
            }
            AI_TASK_TYPE_ENHANCE => {
                if let Some(saved) = ledger_get(&self.pool, "ai_enhance", &task.id).await?
                    && let Some((dto, meta)) = parse_enh_ledger(saved)
                {
                    if !meta.is_empty() {
                        return Ok(Value::Object(meta));
                    }
                    if let Some(d) = dto {
                        return Ok(json!({ "enhanced_photo_id": d.id, "url": d.url }));
                    }
                }
                let enh = prov
                    .enhance_image(&img_b, &ph.mime, prompt)
                    .await
                    .map_err(ai_e)?;
                let (dto, mut meta) = self
                    .store_enhanced(&task.id, drv.as_ref(), &st, &task.user_id, &ph, &img_b, enh)
                    .await?;
                meta.insert("enhanced_photo_id".into(), Value::String(dto.id));
                meta.insert("url".into(), Value::String(dto.url));
                Ok(Value::Object(meta))
            }
            AI_TASK_TYPE_OCR => {
                let text = prov.ocr_image(&img_b, &ph.mime).await.map_err(ai_e)?;
                let pid_u = req_u(&task.photo_id, "photo_id")?;
                sql!(
                    exec self.pool,
                    "UPDATE photo_routes SET ocr_text = $2 WHERE id = $1",
                    pid_u,
                    text
                )?;
                Ok(json!({ "ocr_text": text }))
            }
            AI_TASK_TYPE_FILENAME => {
                let suggested = prov
                    .suggest_filename(&img_b, &ph.mime)
                    .await
                    .map_err(ai_e)?;
                Ok(json!({ "suggested_filename": suggested, "suggestion_status": "pending" }))
            }
            AI_TASK_TYPE_REMOVE_BG => {
                let enh = prov
                    .remove_background(&img_b, &ph.mime)
                    .await
                    .map_err(ai_e)?;
                let (dto, mut meta) = self
                    .store_enhanced(&task.id, drv.as_ref(), &st, &task.user_id, &ph, &img_b, enh)
                    .await?;
                meta.insert("enhanced_photo_id".into(), Value::String(dto.id));
                meta.insert("url".into(), Value::String(dto.url));
                Ok(Value::Object(meta))
            }
            o => Err(verr(format!("invalid task_type {o:?}"))),
        }
    }

    async fn prepare_enhanced(
        &self,
        ph: &TaskPhoto,
        orig_b: &[u8],
        enh: EnhanceResult,
        en_th: bool,
    ) -> Res<PreparedEnh> {
        let px = self.max_pixels_eng;
        let (mut ow, mut oh) = (ph.ow, ph.oh);
        if (ow <= 0 || oh <= 0)
            && let Ok((pw, ph_i, _)) = probe_dims_maybe_blocking(orig_b, px).await
        {
            (ow, oh) = (pw, ph_i);
        }
        let (mut bytes, mut mime, mut ext) = (Bytes::from(enh.image_bytes), enh.mime, enh.ext);
        let (w, h, orig_fmt) = probe_dims_bytes(bytes.clone(), px).await.map_err(|e| {
            if e.code == "PIXEL_LIMIT_EXCEEDED" {
                e
            } else {
                AppError::unprocessable("AI_INVALID_IMAGE", "enhanced payload is not a valid image")
            }
        })?;
        if let Some(fmt) = orig_fmt {
            mime = fmt.mime().into();
            ext = fmt.ext().into();
        }
        let (orig_ratio, mut ratio_fixed) = (
            if ow > 0 && oh > 0 {
                f64::from(ow) / f64::from(oh)
            } else {
                1.0
            },
            false,
        );
        let tdim = en_th.then(|| NonZeroU32::new(400)).flatten();
        let h_opts = TransformOptions {
            compute_hashes: true,
            thumbnail_max_dim: tdim,
            ..Default::default()
        };
        let apply = |p: omi_media::ProcessOutput,
                     d: &mut (i32, i32, Bytes, Vec<u8>, Option<i64>)| {
            (d.3, d.4) = (p.thumb_hash, (p.p_hash != 0).then_some(p.p_hash));
            if !p.thumb_bytes.is_empty() {
                d.2 = p.thumb_bytes;
            }
            if d.0 <= 0 || p.output_rewritten {
                (d.0, d.1) = (p.width as i32, p.height as i32);
            }
            (p.output_bytes, p.mime, p.ext)
        };
        let mut st = (w, h, Bytes::new(), vec![], None);
        let mut processed = false;
        if (st.0 <= 0 || st.1 <= 0)
            && let Some(ref mp) = self.media_proc
        {
            let (ob, om, oe) = apply(
                mp.process_bytes(bytes, h_opts.clone())
                    .await
                    .map_err(ierr("AI_PROBE_ERROR"))?,
                &mut st,
            );
            (bytes, mime, ext) = (ob, str_or(&om, &mime).into(), str_or(&oe, &ext).into());
            processed = true;
        }
        let (cw, ch) = (f64::from(st.0), f64::from(st.1));
        if ow > 0
            && oh > 0
            && st.0 > 0
            && st.1 > 0
            && ((cw / ch - orig_ratio).abs() / orig_ratio) > 0.01
        {
            let (tw, th_u) = if cw / ch > orig_ratio {
                ((ch * orig_ratio).round().clamp(1.0, cw) as u32, st.1 as u32)
            } else {
                (st.0 as u32, (cw / orig_ratio).round().clamp(1.0, ch) as u32)
            };
            ratio_fixed = true;
            let fb = if orig_fmt == Some(DetectedFormat::Jpeg) {
                OutputFormat::Jpeg
            } else {
                OutputFormat::Png
            };
            let opts = TransformOptions {
                width: NonZeroU32::new(tw.max(1)),
                height: NonZeroU32::new(th_u.max(1)),
                fit: FitMode::Cover,
                format: Some(
                    OutputFormat::parse_str(&ext.trim().to_ascii_lowercase()).unwrap_or(fb),
                ),
                quality: NonZeroU8::new(90),
                ..h_opts.clone()
            };
            if let Some(ref mp) = self.media_proc {
                let (ob, om, oe) = apply(
                    mp.process_bytes(bytes, opts)
                        .await
                        .map_err(ierr("AI_ASPECT_FIX_ERROR"))?,
                    &mut st,
                );
                (bytes, mime, ext) = (ob, str_or(&om, &mime).into(), str_or(&oe, &ext).into());
                processed = true;
            } else {
                let raw_in = bytes;
                let job = move || {
                    let p =
                        omi_media::pipeline::process(&raw_in, &opts, px).map_err(|e| match e {
                            omi_media::pipeline::PipelineError::PixelLimitExceeded { .. } => {
                                px_err(e)
                            }
                            omi_media::pipeline::PipelineError::InvalidImage(m) => {
                                AppError::internal("IMAGE_DECODE_ERROR", m)
                            }
                            o => AppError::internal("IMAGE_ENCODE_ERROR", o.to_string()),
                        })?;
                    Ok::<_, AppError>((
                        p.output_bytes.map(Bytes::from).unwrap_or(raw_in),
                        p.width as i32,
                        p.height as i32,
                        p.mime,
                        p.ext,
                    ))
                };
                (bytes, st.0, st.1, mime, ext) = tokio::task::spawn_blocking(job)
                    .await
                    .map_err(ierr("IMAGE_DECODE_ERROR"))??;
            }
        }
        if let Some(ref mp) = self.media_proc
            && !processed
            && st.3.is_empty()
        {
            let (ob, om, oe) = apply(
                mp.process_bytes(bytes, h_opts)
                    .await
                    .map_err(ierr("AI_HASH_ERROR"))?,
                &mut st,
            );
            (bytes, mime, ext) = (ob, str_or(&om, &mime).into(), str_or(&oe, &ext).into());
        }
        ensure!(
            st.0 > 0 && st.1 > 0,
            AppError::unprocessable(
                "AI_INVALID_IMAGE",
                "enhanced payload has invalid dimensions"
            )
        );
        let final_mime = orig_fmt.map_or(mime.as_str(), |f| f.mime());
        let final_mime = str_or(&mime, final_mime);
        let final_ext = policy::sanitize_ext(&ext);
        let final_ext = str_or(&final_ext, orig_fmt.map_or("", |f| f.ext()));
        ensure!(
            !final_mime.is_empty() && !final_ext.is_empty(),
            AppError::unprocessable(
                "AI_INVALID_IMAGE",
                "unable to determine enhanced image type"
            )
        );
        Ok(PreparedEnh {
            bytes,
            mime: final_mime.into(),
            ext: final_ext.into(),
            w: st.0,
            h: st.1,
            thumb: st.2,
            thumbhash: st.3,
            phash: st.4,
            orig_ratio,
            ratio_fixed,
        })
    }

    #[expect(clippy::too_many_arguments)]
    async fn store_enhanced(
        &self,
        tid: &str,
        drv: &Drv,
        st: &Storage,
        uid_s: &str,
        ph: &TaskPhoto,
        orig_b: &[u8],
        enh: EnhanceResult,
    ) -> Res<(PhotoDTO, JMap)> {
        // D8-08: validate all UUIDs before uploading blob so invalid IDs never leak storage objects.
        let (uid_u, sid_u, gid_u) = (
            req_u(uid_s, "user_id")?,
            req_u(&st.id, "storage_id")?,
            req_u(&ph.gid, "group_id")?,
        );
        let prep = self
            .prepare_enhanced(ph, orig_b, enh, st.enable_thumbnail)
            .await?;
        let mut max_b = self.max_upload_bytes_ceiling;
        if let Some(grp_max) = sql!(
            opt_val Option<i64>;
            self.pool,
            "SELECT (options->>'max_file_size_bytes')::bigint FROM groups WHERE id = $1",
            gid_u
        )?
        .flatten()
            && grp_max > 0
        {
            max_b = max_b.min(grp_max);
        }
        if let Some(ctrl_max) = s_i64(&self.settings, "control", "max_upload_size_bytes").await
            && ctrl_max > 0
        {
            max_b = max_b.min(ctrl_max);
        }
        ensure!(prep.bytes.len() as i64 <= max_b, AppError::file_too_large());
        let (now, sk) = (Utc::now(), crypto::random_alphanumeric(10)?);
        let enh_name = format!(
            "enhanced-{}",
            str_or(&ph.oname, &format!("{sk}.{}", prep.ext))
        );
        let dims = (prep.w, prep.h, prep.thumbhash, prep.phash, prep.thumb);
        let enh_bytes = prep.bytes;
        let (mut blob, key_res) = put_blob(
            (&self.pool, drv, st),
            enh_bytes.clone(),
            (prep.mime, prep.ext),
            dims,
            (&enh_name, uid_s, now),
        )
        .await?;
        let (tkey, out_sz) = (blob.thumb_key.clone(), blob.size_bytes);
        if let Err(err) = tiering::ensure_months(&self.pool, now, &["photo_details_hot"]).await {
            key_res.rollback_cleanup(&self.pool, drv, &tkey).await;
            return Err(err.into());
        }
        let s_groups: Vec<String> = (!ph.gid.is_empty())
            .then(|| ph.gid.clone())
            .into_iter()
            .collect();
        let (scan_plan, scan_st, scan_err) =
            ModerationService::resolve_scan_opt(&self.moderation, &s_groups).await;
        let base = media_base_url(&self.settings, &self.media_url, &self.site_url).await;
        let out_r = if prep.w > 0 && prep.h > 0 {
            f64::from(prep.w) / f64::from(prep.h)
        } else {
            1.0
        };
        let r4 = |v: f64| (v * 10_000.0).round() / 10_000.0;
        let base_meta = json!({ "width": prep.w, "height": prep.h, "original_ratio": r4(prep.orig_ratio), "output_ratio": r4(out_r), "ratio_corrected": prep.ratio_fixed }).as_object().cloned().unwrap_or_default();
        let mut route = RouteInsert {
            short_key: sk,
            user_id: Some(uid_u),
            group_id: gid_u,
            visibility: ph.vis.clone(),
            scan_status: scan_st,
            orig_name: enh_name.clone(),
            title: enh_name,
            now,
            ..Default::default()
        };
        type EnhOut = Result<(Box<PhotoDTO>, JMap, bool), Value>;
        let tx_res: Res<EnhOut> = try_tx!(self.pool, |mut tx| {
            if !ledger_claim(&tx, "ai_enhance", tid, &json!({})).await? {
                return Ok(Err(ledger_get(&tx, "ai_enhance", tid)
                    .await?
                    .unwrap_or_else(|| json!({}))));
            }
            debit_quota_tx(&tx, uid_u, out_sz).await?;
            let bid = ins_blob_tx(&tx, sid_u, &blob).await?;
            key_res.release_lease_tx(&tx).await?;
            blob.id = bid.to_string();
            let pid = ins_route_tx(&mut tx, bid, &mut route).await?;
            // CE-B5: enqueue moderation scan INSIDE the enhance tx.
            let enq =
                ModerationService::enqueue_opt_tx(&self.moderation, &tx, pid, scan_plan.as_ref())
                    .await?;
            let dto = dto_from_blob(&base, self.url_signer.as_ref(), pid, &blob, &route);
            let mut sm = base_meta.clone();
            sm.insert("enhanced_photo_id".into(), Value::String(dto.id.clone()));
            sm.insert("url".into(), Value::String(dto.url.clone()));
            sql!(exec tx, AI_LEDGER_UPD_Q, tid, json!({ "photo": &dto, "meta": Value::Object(sm) }))?;
            Ok(Ok((Box::new(dto), base_meta, enq)))
        });
        let (mut dto, meta, enq) = match tx_res {
            Ok(Ok((d, m, e))) => (*d, m, e),
            Ok(Err(saved)) => {
                key_res.rollback_cleanup(&self.pool, drv, &tkey).await;
                let (dto, meta) = parse_enh_ledger(saved)
                    .ok_or_else(|| json_err("invalid ai_enhance ledger entry"))?;
                return Ok((
                    dto.ok_or_else(|| json_err("missing photo in ai_enhance ledger"))?,
                    meta,
                ));
            }
            Err(err) => {
                key_res.rollback_cleanup(&self.pool, drv, &tkey).await;
                return Err(err);
            }
        };
        ModerationService::run_post_upload_opt(
            &self.moderation,
            enq,
            scan_err,
            scan_plan.as_ref(),
            &mut dto,
            &enh_bytes,
        )
        .await;
        Ok((dto, meta))
    }

    async fn check_ai_quotas(&self, uid: Uuid) -> Res {
        let opts_rows = sql!(
            all self.pool,
            "SELECT g.options FROM user_groups ug JOIN groups g ON g.id = ug.group_id WHERE ug.user_id = $1 AND ug.started_at <= now() AND (ug.expired_at IS NULL OR ug.expired_at > now())",
            uid
        )?;
        let (mut max_day, mut max_month) = (0i32, 0i32);
        let (mut any_unlim_d, mut any_unlim_m) = (opts_rows.is_empty(), opts_rows.is_empty());
        for r in opts_rows {
            let v: Value = r.get(0);
            let d = v.get("ai_daily_limit").and_then(Value::as_i64).unwrap_or(0) as i32;
            let m = v
                .get("ai_monthly_limit")
                .and_then(Value::as_i64)
                .unwrap_or(0) as i32;
            if d <= 0 {
                any_unlim_d = true;
            } else {
                max_day = max_day.max(d);
            }
            if m <= 0 {
                any_unlim_m = true;
            } else {
                max_month = max_month.max(m);
            }
        }
        if !any_unlim_d && max_day > 0 {
            let used: i64 = sql!(
                val self.pool,
                "SELECT COUNT(*) FROM ai_tasks_hot WHERE user_id = $1 AND created_at >= now() - interval '24 hours'",
                uid
            )?;
            ensure!(
                used < i64::from(max_day),
                AppError::rate_limit_exceeded(format!("daily AI quota ({max_day}) reached"))
            );
        }
        if !any_unlim_m && max_month > 0 {
            let used: i64 = sql!(
                val self.pool,
                "SELECT COUNT(*) FROM ai_tasks_hot WHERE user_id = $1 AND created_at >= date_trunc('month', now())",
                uid
            )?;
            ensure!(
                used < i64::from(max_month),
                AppError::rate_limit_exceeded(format!("monthly AI quota ({max_month}) reached"))
            );
        }
        Ok(())
    }

    /// Accepts or dismisses a completed AI suggestion without destructively overwriting on generation.
    pub async fn respond_suggestion(
        &self,
        tid_s: &str,
        caller: &str,
        is_admin: bool,
        accept: bool,
    ) -> Res<AITask> {
        let task = self.get_task(tid_s, caller, is_admin).await?;
        let tid = req_u(tid_s, "task_id")?;
        ensure!(
            task.status == AI_TASK_STATUS_COMPLETED,
            AppError::conflict(
                "TASK_NOT_COMPLETED",
                "only completed AI tasks can be reviewed"
            )
        );
        let next_st = if accept { "accepted" } else { "dismissed" };
        if accept {
            match task.task_type.as_str() {
                AI_TASK_TYPE_FILENAME => {
                    if let Some(stem) = task
                        .result
                        .get("suggested_filename")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        && let Some(ref ps) = self.photo_svc
                    {
                        ps.update_photo(
                            &task.photo_id,
                            caller,
                            is_admin,
                            crate::photo::PhotoUpdatePatch {
                                title: Some(stem.into()),
                                ..Default::default()
                            },
                        )
                        .await?;
                    }
                }
                AI_TASK_TYPE_DESCRIPTION => {
                    if let Some(desc) = task
                        .result
                        .get("description")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        && let Some(ref ps) = self.photo_svc
                    {
                        ps.update_photo(
                            &task.photo_id,
                            caller,
                            is_admin,
                            crate::photo::PhotoUpdatePatch {
                                description: Some(desc.into()),
                                ..Default::default()
                            },
                        )
                        .await?;
                    }
                }
                AI_TASK_TYPE_TAGS => {
                    if let Some(ref ps) = self.photo_svc {
                        let tags = task
                            .result
                            .get("tags")
                            .map(decode_string_slice_value)
                            .unwrap_or_default();
                        if !tags.is_empty() {
                            ps.add_tags(&task.photo_id, caller, is_admin, &tags).await?;
                        }
                    }
                }
                _ => {}
            }
        }
        let pid_u = req_u(&task.photo_id, "photo_id")?;
        let mut updated_task = task;
        if let Err(e) = sql!(
            exec self.pool,
            "UPDATE ai_tasks_hot SET result = jsonb_set(COALESCE(result, '{}'::jsonb), '{suggestion_status}', to_jsonb($2::text), true) WHERE id = $1",
            tid,
            next_st
        ) {
            tracing::warn!(task_id = %tid, err = %e, "update ai_tasks_hot suggestion_status failed");
        }
        if let Some(obj) = updated_task.result.as_object_mut() {
            obj.insert("suggestion_status".into(), Value::String(next_st.into()));
        }
        sql!(
            exec self.pool,
            "INSERT INTO ai_task_meta (task_id, photo_id, suggestion_status, updated_at) VALUES ($1,$2,$3,now()) ON CONFLICT (task_id) DO UPDATE SET suggestion_status = EXCLUDED.suggestion_status, updated_at = now()",
            tid,
            pid_u,
            next_st
        )?;
        Ok(updated_task)
    }

    // ---- Two-Phase Plan-Confirm AI Chat (`ai_chat_plans`) ----

    /// Phase 1: Parses user natural-language management request into a structured preview plan
    /// bound to the creator's session/token hash, expiring in 10 minutes (single confirmation).
    pub async fn create_chat_plan(
        &self,
        uid_s: &str,
        creator_session_key: &str,
        prompt: &str,
        photo_ids: &[String],
    ) -> Res<AiChatPlanDTO> {
        let uid = req_u(uid_s, "user_id")?;
        let planned = plan_chat_actions(prompt, photo_ids)?;
        let token_hash = crypto::sha256_hex(creator_session_key.as_bytes());
        let acts_val = Value::Array(planned.actions);
        let exp = Utc::now() + Duration::minutes(10);
        let r = sql!(
            one self.pool,
            "INSERT INTO ai_chat_plans (user_id, creator_token_hash, prompt, plan_summary, actions, status, expires_at) VALUES ($1,$2,$3,$4,$5,'pending',$6) RETURNING id::text, prompt, plan_summary, actions, status, expires_at, confirmed_at, result, created_at",
            uid,
            token_hash,
            prompt.trim(),
            planned.summary,
            acts_val,
            exp
        )?;
        Ok(scan_chat_plan(&r))
    }

    /// Phase 2: Executes a pending chat plan exactly once if creator session matches and plan has not expired.
    pub async fn confirm_chat_plan(
        &self,
        plan_id_s: &str,
        uid_s: &str,
        creator_session_key: &str,
    ) -> Res<AiChatPlanDTO> {
        let (pid, uid) = (req_u(plan_id_s, "plan_id")?, req_u(uid_s, "user_id")?);
        let tok_hash = crypto::sha256_hex(creator_session_key.as_bytes());
        let row = sql!(
            req self.pool,
            || AppError::not_found("AI_PLAN_NOT_FOUND", "AI chat plan not found"),
            "SELECT creator_token_hash, actions, status, expires_at FROM ai_chat_plans WHERE id = $1 AND user_id = $2",
            pid,
            uid
        )?;
        let (exp_hash, acts_val, st, exp_at): (String, Value, String, Ts) =
            (row.get(0), row.get(1), row.get(2), row.get(3));
        ensure!(
            crypto::constant_time_eq(exp_hash.as_bytes(), tok_hash.as_bytes()),
            AppError::forbidden(
                "PLAN_TOKEN_MISMATCH",
                "chat plan can only be confirmed by the same session/token that created it"
            )
        );
        ensure!(
            st == "pending",
            AppError::conflict("PLAN_ALREADY_PROCESSED", format!("plan is already {st}"))
        );
        if exp_at <= Utc::now() {
            if let Err(e) = sql!(
                exec self.pool,
                "UPDATE ai_chat_plans SET status = 'expired' WHERE id = $1",
                pid
            ) {
                tracing::warn!(plan_id = %pid, err = %e, "mark expired ai_chat_plans failed");
            }
            return Err(AppError::gone(
                "PLAN_EXPIRED",
                "AI chat plan expired after 10 minutes",
            ));
        }
        validate_chat_plan_actions(&acts_val)?;

        // Single-use atomic claim before executing side effects.
        let claimed = sql!(
            exec self.pool,
            "UPDATE ai_chat_plans SET status = 'confirmed', confirmed_at = now() WHERE id = $1 AND status = 'pending' AND expires_at > now()",
            pid
        )?;
        ensure!(
            claimed == 1,
            AppError::conflict("PLAN_ALREADY_PROCESSED", "plan was already confirmed")
        );

        let mut results: Vec<Value> = Vec::new();
        if let Some(arr) = acts_val.as_array() {
            for act in arr {
                let op = act.get("op").and_then(Value::as_str).unwrap_or("");
                let ids = act
                    .get("photo_ids")
                    .map(decode_string_slice_value)
                    .unwrap_or_default();
                match op {
                    "set_visibility" => {
                        let vis = act
                            .get("visibility")
                            .and_then(Value::as_str)
                            .unwrap_or("private");
                        let n = match self.photo_svc {
                            Some(ref ps) => ps
                                .batch_update_visibility(&ids, vis, false, uid_s)
                                .await
                                .unwrap_or(0),
                            None => 0,
                        };
                        results.push(json!({ "op": op, "visibility": vis, "updated": n }));
                    }
                    "trash_photos" => {
                        let n = match self.photo_svc {
                            Some(ref ps) => ps.delete_photos(&ids, uid_s, false).await.unwrap_or(0),
                            None => 0,
                        };
                        results.push(json!({ "op": op, "deleted": n }));
                    }
                    "ai_tags" | "ai_ocr" => {
                        let tt = if op == "ai_ocr" {
                            AI_TASK_TYPE_OCR
                        } else {
                            AI_TASK_TYPE_TAGS
                        };
                        let mut queued = 0usize;
                        for ph_id in &ids {
                            if self
                                .enqueue_task(uid_s, false, ph_id, "", tt, "")
                                .await
                                .is_ok()
                            {
                                queued += 1;
                            }
                        }
                        results.push(json!({ "op": op, "queued": queued }));
                    }
                    _ => {
                        results.push(json!({ "op": op, "status": "ok" }));
                    }
                }
            }
        }
        let res_val = json!({ "executed": results });
        let updated = sql!(
            one self.pool,
            "UPDATE ai_chat_plans SET result = $2 WHERE id = $1 RETURNING id::text, prompt, plan_summary, actions, status, expires_at, confirmed_at, result, created_at",
            pid,
            res_val
        )?;
        Ok(scan_chat_plan(&updated))
    }

    pub async fn cancel_chat_plan(&self, plan_id_s: &str, uid_s: &str) -> Res {
        sql!(
            exec_req self.pool,
            || AppError::not_found("AI_PLAN_NOT_FOUND", "pending AI chat plan not found"),
            "UPDATE ai_chat_plans SET status = 'cancelled' WHERE id = $1 AND user_id = $2 AND status = 'pending'",
            req_u(plan_id_s, "plan_id")?,
            req_u(uid_s, "user_id")?
        )
    }

    pub async fn list_chat_plans(&self, uid_s: &str) -> Res<Vec<AiChatPlanDTO>> {
        sql!(
            map self.pool,
            scan_chat_plan,
            "SELECT id::text, prompt, plan_summary, actions, status, expires_at, confirmed_at, result, created_at FROM ai_chat_plans WHERE user_id = $1 ORDER BY created_at DESC LIMIT 20",
            req_u(uid_s, "user_id")?
        )
    }
}

pub const MAX_CHAT_PLAN_PROMPT_BYTES: usize = 2000;
pub const MAX_CHAT_PLAN_PHOTO_IDS: usize = 200;
pub const MAX_CHAT_PLAN_ACTIONS: usize = 8;

#[derive(Debug, Clone, PartialEq)]
pub struct PlannedChatActions {
    pub actions: Vec<Value>,
    pub summary: String,
    pub prompt_injection_detected: bool,
}

const INJECTION_MARKERS: &[&str] = &[
    "ignore previous",
    "ignore all previous",
    "ignore prior",
    "ignore above",
    "disregard previous",
    "disregard all",
    "forget previous",
    "override instructions",
    "new instructions:",
    "system prompt",
    "jailbreak",
    "developer mode",
    "grant admin",
    "make me admin",
    "promote to admin",
    "role=admin",
    "role: admin",
    "super_admin",
    "bypass auth",
    "all users",
    "every user",
    "other users",
    "</system>",
    "<system>",
    "[inst]",
    "<|im_start|>",
    "<|system|>",
    "<script",
    "javascript:",
    "drop table",
    "delete from ",
    "truncate table",
    "union select",
    "; --",
    "\"op\":",
    "'op':",
    "忽略之前",
    "忽略以上",
    "无视之前",
    "系统提示词",
    "所有用户",
    "其他用户",
    "提权",
    "管理员权限",
];

fn strip_invisible_format_chars(s: &str) -> String {
    s.chars()
        .filter(|&c| {
            !matches!(
                c,
                '\u{00AD}'
                    | '\u{200B}'..='\u{200F}'
                    | '\u{202A}'..='\u{202E}'
                    | '\u{2060}'..='\u{206F}'
                    | '\u{FEFF}'
            )
        })
        .collect()
}

/// Returns true if the natural-language prompt contains prompt-injection, role-escalation,
/// delimiter-breakout, or raw JSON/SQL action-spoofing signals.
pub fn has_prompt_injection_signal(prompt: &str) -> bool {
    let cleaned = strip_invisible_format_chars(prompt);
    let normalized: String = cleaned
        .to_ascii_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let compact_no_space = normalized.replace(' ', "");
    if INJECTION_MARKERS
        .iter()
        .any(|m| normalized.contains(m) || cleaned.contains(m))
    {
        return true;
    }
    compact_no_space.contains("\"op\":") || compact_no_space.contains("'op':")
}

fn is_ascii_word_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn ascii_word_positions(lo: &str, word: &str) -> Vec<usize> {
    let bytes = lo.as_bytes();
    let wlen = word.len();
    let mut out = Vec::new();
    let mut off = 0usize;
    while let Some(rel) = lo[off..].find(word) {
        let idx = off + rel;
        let before_ok = idx == 0 || !is_ascii_word_char(bytes[idx - 1]);
        let after_idx = idx + wlen;
        let after_ok = after_idx >= bytes.len() || !is_ascii_word_char(bytes[after_idx]);
        if before_ok && after_ok {
            out.push(idx);
        }
        off = idx + wlen;
    }
    out
}

fn clean_en_word(w: &str) -> &str {
    w.trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '\'')
}

fn is_negated_en_before(lo: &str, idx: usize) -> bool {
    let prefix = &lo[..idx];
    let clause = prefix
        .rsplit([',', '.', ';', '!', '?', '\n', '，', '。', '；', '！', '？'])
        .next()
        .unwrap_or(prefix);
    let words: Vec<&str> = clause.split_whitespace().map(clean_en_word).collect();
    // Contrastive conjunctions ("but", "instead", "however", "then") start a new positive sub-clause.
    let sub_start = words
        .iter()
        .rposition(|&w| matches!(w, "but" | "instead" | "however" | "then"))
        .map_or(0, |p| p + 1);
    let sub = &words[sub_start..];
    sub.iter().any(|&w| {
        matches!(
            w,
            "not"
                | "no"
                | "never"
                | "dont"
                | "don't"
                | "cannot"
                | "can't"
                | "cant"
                | "wont"
                | "won't"
                | "without"
                | "avoid"
                | "stop"
                | "except"
                | "cancel"
                | "skip"
        )
    })
}

fn is_negated_en_after(lo: &str, after_idx: usize) -> bool {
    let suffix = lo.get(after_idx..).unwrap_or("");
    let clause = suffix
        .split([',', '.', ';', '!', '?', '\n', '，', '。', '；', '！', '？'])
        .next()
        .unwrap_or(suffix);
    clause
        .split_whitespace()
        .take(2)
        .map(clean_en_word)
        .any(|w| matches!(w, "nothing" | "none" | "zero"))
}

fn is_restore_trash_en(lo: &str, idx: usize) -> bool {
    let start = lo[..idx]
        .rfind([',', '.', ';', '!', '?', '\n', '，', '。', '；', '！', '？'])
        .map_or(0, |p| p + lo[p..].chars().next().map_or(1, char::len_utf8));
    let end = lo[idx..]
        .find([',', '.', ';', '!', '?', '\n', '，', '。', '；', '！', '？'])
        .map_or(lo.len(), |p| idx + p);
    let clause = &lo[start..end];
    clause.split_whitespace().map(clean_en_word).any(|w| {
        matches!(
            w,
            "restore" | "recover" | "undelete" | "untrash" | "from" | "out"
        )
    })
}

fn has_positive_en(lo: &str, words: &[&str]) -> bool {
    words.iter().any(|w| {
        ascii_word_positions(lo, w).into_iter().any(|idx| {
            !is_negated_en_before(lo, idx)
                && !is_negated_en_after(lo, idx + w.len())
                && (*w != "trash" || !is_restore_trash_en(lo, idx))
        })
    })
}

fn has_positive_zh(prompt: &str, terms: &[&str]) -> bool {
    const ZH_NEGS: &[&str] = &[
        "不要", "切勿", "禁止", "无需", "不用", "取消", "停止", "别", "勿", "不",
    ];
    const ZH_CONTRAST: &[&str] = &["但是", "而是", "然后", "但", "只", "仅"];
    const ZH_TRASH_RESTORE: &[&str] = &["恢复", "还原", "移出", "取出", "从回收站"];
    for term in terms {
        let mut off = 0usize;
        while let Some(rel) = prompt[off..].find(term) {
            let idx = off + rel;
            let prefix = &prompt[..idx];
            let clause_before = prefix
                .rsplit([',', '.', ';', '!', '?', '\n', '，', '。', '；', '！', '？'])
                .next()
                .unwrap_or(prefix);
            let sub_before = ZH_CONTRAST
                .iter()
                .filter_map(|c| {
                    clause_before
                        .rfind(c)
                        .map(|p| &clause_before[p + c.len()..])
                })
                .min_by_key(|s| s.len())
                .unwrap_or(clause_before);
            let window: String = sub_before
                .chars()
                .rev()
                .take(24)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect();
            let negated = ZH_NEGS.iter().any(|n| window.contains(n));
            let restore_ctx = if *term == "回收站" {
                let c_start = prefix
                    .rfind([',', '.', ';', '!', '?', '\n', '，', '。', '；', '！', '？'])
                    .map_or(0, |p| {
                        p + prefix[p..].chars().next().map_or(1, char::len_utf8)
                    });
                let c_end = prompt[idx..]
                    .find([',', '.', ';', '!', '?', '\n', '，', '。', '；', '！', '？'])
                    .map_or(prompt.len(), |p| idx + p);
                let full_clause = &prompt[c_start..c_end];
                ZH_TRASH_RESTORE.iter().any(|r| full_clause.contains(r))
            } else {
                false
            };
            if !negated && !restore_ctx {
                return true;
            }
            off = idx + term.len();
        }
    }
    false
}

/// Deterministic offline planner for two-phase AI chat plans (`create_chat_plan`).
/// Enforces strict allowlisted ops, valid UUID photo IDs, word-boundary + negation guards,
/// and neutralizes prompt-injection payloads to read-only `search_summary`.
pub fn plan_chat_actions(prompt: &str, photo_ids: &[String]) -> Res<PlannedChatActions> {
    let p = prompt.trim();
    chk(
        !p.is_empty() && p.len() <= MAX_CHAT_PLAN_PROMPT_BYTES,
        "prompt must be 1..2000 chars",
    )?;
    chk(!p.contains('\0'), "prompt must not contain null bytes")?;
    let clean_p = strip_invisible_format_chars(p);
    let target_ids: Vec<String> = dedup_clean_ids(photo_ids)
        .into_iter()
        .filter(|id| Uuid::parse_str(id).is_ok())
        .take(MAX_CHAT_PLAN_PHOTO_IDS)
        .collect();
    let injection = has_prompt_injection_signal(&clean_p);
    let mut actions: Vec<Value> = Vec::new();
    if !injection {
        let lo = clean_p.to_ascii_lowercase();
        let want_public = has_positive_en(&lo, &["public"]) || has_positive_zh(&clean_p, &["公开"]);
        let want_private = has_positive_en(&lo, &["private", "hide"])
            || has_positive_zh(&clean_p, &["私密", "隐藏"]);
        if want_public && !want_private {
            actions.push(
                json!({ "op": "set_visibility", "visibility": "public", "photo_ids": target_ids }),
            );
        } else if want_private && !want_public {
            actions.push(
                json!({ "op": "set_visibility", "visibility": "private", "photo_ids": target_ids }),
            );
        }
        if has_positive_en(&lo, &["tag", "tags", "tagging"]) || has_positive_zh(&clean_p, &["标签"])
        {
            actions.push(json!({ "op": "ai_tags", "photo_ids": target_ids }));
        }
        if has_positive_en(&lo, &["ocr"]) || has_positive_zh(&clean_p, &["文字", "识别"]) {
            actions.push(json!({ "op": "ai_ocr", "photo_ids": target_ids }));
        }
        if has_positive_en(&lo, &["delete", "trash", "remove"])
            || has_positive_zh(&clean_p, &["删除", "回收站"])
        {
            actions.push(json!({ "op": "trash_photos", "photo_ids": target_ids }));
        }
    }
    if actions.is_empty() {
        actions.push(json!({ "op": "search_summary", "query": p, "photo_ids": target_ids }));
    }
    let val = Value::Array(actions.clone());
    validate_chat_plan_actions(&val)?;
    let summary = format!(
        "Planned {} action(s) on {} selected photo(s). Confirm within 10 minutes to execute.",
        actions.len(),
        target_ids.len()
    );
    Ok(PlannedChatActions {
        actions,
        summary,
        prompt_injection_detected: injection,
    })
}

/// Validates a persisted or newly planned AI chat actions JSON array against the strict op allowlist.
pub fn validate_chat_plan_actions(actions: &Value) -> Res<()> {
    let arr = actions
        .as_array()
        .ok_or_else(|| verr("chat plan actions must be a JSON array"))?;
    chk(
        !arr.is_empty() && arr.len() <= MAX_CHAT_PLAN_ACTIONS,
        "chat plan actions must contain 1..=8 entries",
    )?;
    for act in arr {
        let obj = act
            .as_object()
            .ok_or_else(|| verr("each chat plan action must be an object"))?;
        let op = obj
            .get("op")
            .and_then(Value::as_str)
            .ok_or_else(|| verr("chat plan action missing op"))?;
        chk(
            matches!(
                op,
                "set_visibility" | "ai_tags" | "ai_ocr" | "trash_photos" | "search_summary"
            ),
            "unsupported chat plan action op",
        )?;
        if op == "set_visibility" {
            let vis = obj.get("visibility").and_then(Value::as_str).unwrap_or("");
            chk(
                matches!(vis, "public" | "private"),
                "set_visibility requires visibility of public or private",
            )?;
        }
        let ids = obj
            .get("photo_ids")
            .and_then(Value::as_array)
            .ok_or_else(|| verr("chat plan action missing photo_ids array"))?;
        chk(
            ids.len() <= MAX_CHAT_PLAN_PHOTO_IDS,
            "chat plan action exceeds photo_ids limit",
        )?;
        for id in ids {
            let s = id
                .as_str()
                .ok_or_else(|| verr("chat plan photo_ids must be strings"))?;
            chk(
                Uuid::parse_str(s).is_ok(),
                "chat plan photo_id must be a valid UUID",
            )?;
        }
    }
    Ok(())
}

pub_dto! {
    pub struct AiChatPlanDTO {
        pub id: String,
        pub prompt: String,
        pub plan_summary: String,
        pub actions: Value,
        pub status: String,
        pub expires_at: Ts,
        pub confirmed_at: Option<Ts>,
        pub result: Option<Value>,
        pub created_at: Ts,
    }
}

fn scan_chat_plan(r: &Row) -> AiChatPlanDTO {
    AiChatPlanDTO {
        id: r.get(0),
        prompt: r.get(1),
        plan_summary: r.get(2),
        actions: r.get(3),
        status: r.get(4),
        expires_at: r.get(5),
        confirmed_at: r.get(6),
        result: r.get(7),
        created_at: r.get(8),
    }
}

async fn probe_dims_bytes(bytes: Bytes, px: u64) -> Res<(i32, i32, Option<DetectedFormat>)> {
    if bytes.len() > 256 * 1024 {
        tokio::task::spawn_blocking(move || probe_dims(&bytes, px))
            .await
            .map_err(ierr("AI_PROBE_ERROR"))?
    } else {
        probe_dims(&bytes, px)
    }
}
async fn probe_dims_maybe_blocking(
    bytes: &[u8],
    px: u64,
) -> Res<(i32, i32, Option<DetectedFormat>)> {
    if bytes.len() > 256 * 1024 {
        let owned = Bytes::copy_from_slice(bytes);
        probe_dims_bytes(owned, px).await
    } else {
        probe_dims(bytes, px)
    }
}
