use std::num::{NonZeroU8, NonZeroU32};

use omi_core::model::{
    AI_TASK_STATUS_COMPLETED, AI_TASK_STATUS_FAILED, AI_TASK_STATUS_RUNNING,
    AI_TASK_TYPE_DESCRIPTION, AI_TASK_TYPE_ENHANCE, AI_TASK_TYPE_TAGS, AITask,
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
                AI_TASK_TYPE_TAGS | AI_TASK_TYPE_DESCRIPTION | AI_TASK_TYPE_ENHANCE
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
        match self.execute_claimed(&task, prompt).await {
            Ok(val) => {
                sql!(exec self.pool, AI_DONE_Q, tid, val)?;
                (task.status, task.result) = (AI_TASK_STATUS_COMPLETED.into(), val);
                task.error_msg.clear();
                Ok(task)
            }
            Err(err) => {
                let msg = err.to_string();
                let _ = sql!(exec self.pool, AI_FAIL_Q, tid, msg);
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
