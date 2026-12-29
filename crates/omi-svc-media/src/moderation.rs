use futures_util::StreamExt;
use omi_core::model::{
    BLOB_STATUS_ACTIVE, BLOB_STATUS_QUARANTINED, SCAN_STATUS_BLOCKED, SCAN_STATUS_PASSED,
    SCAN_STATUS_PENDING, SCAN_STATUS_SUSPECT, Violation,
};
use omi_core::worker::QUEUE_MEDIA;
use omi_drivers::scan::{
    BLOCKED_ACTION_DELETE, MODE_ASYNC, MODE_SYNC, ScanPolicy, ScanResult, Scanner, Verdict,
};

use crate::common::*;
use crate::factory::{DriverFactory, StorageFactory};
use crate::photo::PhotoService;

sql_consts!(
    VERDICT_SCOPE = "photo_scan_verdict",
    INS_VIOL_Q = "INSERT INTO violations_hot (photo_id, user_id, driver_id, reason, confidence, raw_result, review_status, created_at) SELECT $1,$2,$3,$4,$5,$6,'pending',$7 WHERE NOT EXISTS (SELECT 1 FROM v_violations WHERE photo_id = $1 AND review_status = 'pending')",
    VIOL_COLS = "v.id::text, v.photo_id::text, COALESCE(pr.short_key, ''), v.user_id::text, COALESCE(u.username, ''), v.driver_id::text, COALESCE(d.name, ''), v.reason, v.confidence, v.raw_result, v.review_status, v.created_at, COALESCE(fb.ext, ''), COALESCE(fb.status, ''), COALESCE(pr.visibility, 'public'), COALESCE(pr.scan_status, ''), fb.thumbhash",
    SET_PEND_Q = "UPDATE photo_routes SET scan_status = 'pending' WHERE id = $1 AND scan_status = 'pending' AND is_deleted = false RETURNING short_key",
    DEL_PEND_SCAN_JOB_Q = "DELETE FROM jobs WHERE queue = 'media' AND job_type = 'photo_scan' AND idempotency_key = $1 AND reserved_at IS NULL",
    SCAN_LOAD_Q = "SELECT pr.short_key, fb.storage_id::text, fb.object_key, fb.ext, pr.is_deleted, pr.scan_status FROM photo_routes pr JOIN file_blobs fb ON fb.id = pr.blob_id WHERE pr.id = $1",
    PRE_TRANS_Q = "SELECT pr.is_deleted, fb.ref_count, fb.status FROM photo_routes pr JOIN file_blobs fb ON fb.id = pr.blob_id WHERE pr.id = $1",
    LK_PR_Q = "SELECT is_deleted, blob_id FROM photo_routes WHERE id = $1 FOR NO KEY UPDATE",
    LK_FB_Q = "SELECT ref_count, status FROM file_blobs WHERE id = $1 FOR UPDATE",
    VERD_SEL_Q = "SELECT pr.blob_id, fb.storage_id::text, fb.object_key, pr.short_key, pr.user_id FROM photo_routes pr JOIN file_blobs fb ON fb.id = pr.blob_id WHERE pr.id = $1",
    PREV_SEL_Q = "SELECT fb.storage_id::text, fb.object_key, fb.mime_type, fb.status FROM v_violations v JOIN photo_routes pr ON pr.id = v.photo_id JOIN file_blobs fb ON fb.id = pr.blob_id WHERE v.id = $1 LIMIT 1",
    REV_SEL_Q = "SELECT v.photo_id, pr.blob_id, fb.storage_id::text, fb.object_key, pr.short_key FROM violations_hot v JOIN photo_routes pr ON pr.id = v.photo_id JOIN file_blobs fb ON fb.id = pr.blob_id WHERE v.id = $1 LIMIT 1",
    CONF_VIOL_Q = "UPDATE violations_hot SET review_status = 'confirmed' WHERE id = $1 AND review_status = 'pending'",
    VIOL_ST_Q = "SELECT review_status FROM violations_hot WHERE id = $1",
);

priv_struct! {
    #[derive(Debug, Default, Serialize, Deserialize)] #[serde(default)]
    struct PhotoScanJobPayload { photo_id: String, driver_id: String, driver_ids: Vec<String>, prior_suspect_driver_id: String, prior_suspect_reason: String, prior_suspect_confidence: f32 }
    struct ViolationTarget { photo_id: Uuid, blob_id: Uuid, storage_id: String, object_key: String, short_key: String }
    struct NewViolation<'a> { pid: Uuid, user_id: Option<Uuid>, driver_id: Option<Uuid>, reason: &'a str, confidence: f32, raw_val: &'a Value, now: Ts }
    pub(crate) struct ScanPlan { pub chain: Vec<(Arc<dyn Scanner>, ScanPolicy)>, pub first_is_sync: bool, pub driver_ids: Vec<String> }
    pub struct ModerationService {
        pool: PgPool, settings: OptSt, drivers: Option<Arc<DriverFactory>>, storage_factory: Option<Arc<StorageFactory>>,
        photo_svc: Option<Arc<PhotoService>>, cloud_cache: Option<Arc<CloudCache>>, queue: Option<Arc<QueueClient>>,
        url_signer: Option<URLSigner>, site_url: String, media_url: String,
    }
}
impl_opaque_debug!(ModerationService, site_url);

enum BlobOp<'a> {
    QuarantineVerdict {
        ekey: &'a str,
        viol: NewViolation<'a>,
    },
    QuarantineConfirm(Uuid),
    Restore {
        vid: Uuid,
        delete_record: bool,
    },
}

fn verdict_status(v: Option<Value>, fb: &str) -> Option<String> {
    v.map(|j| {
        str_or(
            j.get("scan_status").and_then(Value::as_str).unwrap_or(""),
            fb,
        )
        .into()
    })
}
async fn claim_verdict_tx(tx: &Tx<'_>, ekey: &str, st: &str) -> Res<Option<String>> {
    ret_if!(
        ledger_claim(tx, VERDICT_SCOPE, ekey, &json!({ "scan_status": st })).await?,
        Ok(None)
    );
    Ok(Some(
        verdict_status(ledger_get(tx, VERDICT_SCOPE, ekey).await?, st).unwrap_or_else(|| st.into()),
    ))
}
async fn insert_violation_tx(tx: &Tx<'_>, v: &NewViolation<'_>) -> Res {
    // CE-B9 / DB Inv #18: never insert a duplicate pending violation for the same photo.
    sql!(exec tx, INS_VIOL_Q, v.pid, v.user_id, v.driver_id, v.reason, v.confidence, v.raw_val, v.now)?;
    Ok(())
}
fn pass_res() -> ScanResult {
    ScanResult {
        verdict: Verdict::Pass,
        reason: String::new(),
        confidence: 0.0,
        raw: None,
    }
}
fn fallback_pol(driver_id: String) -> ScanPolicy {
    ScanPolicy {
        driver_id,
        provider: String::new(),
        mode: MODE_ASYNC.into(),
        suspect_action: "manual_review".into(),
        blocked_action: "quarantine".into(),
        llm_review_driver_id: String::new(),
    }
}

impl ModerationService {
    #[expect(clippy::too_many_arguments)]
    pub fn new(
        pool: PgPool,
        settings: OptSt,
        cipher: Option<Cipher>,
        storage_factory: Option<Arc<StorageFactory>>,
        photo_svc: Option<Arc<PhotoService>>,
        cloud_cache: Option<Arc<CloudCache>>,
        queue: Option<Arc<QueueClient>>,
        url_signer: Option<URLSigner>,
        site_url: impl Into<String>,
    ) -> Self {
        Self {
            drivers: cipher.map(|c| Arc::new(DriverFactory::new(pool.clone(), c))),
            pool,
            settings,
            storage_factory,
            photo_svc,
            cloud_cache,
            queue,
            url_signer,
            site_url: trim_url(site_url),
            media_url: String::new(),
        }
    }
    pub fn with_media_url(mut self, url: impl Into<String>) -> Self {
        self.media_url = trim_url(url);
        self
    }
    with_opt!(with_driver_factory(drivers: Arc<DriverFactory>));
    worker_handler!(JOB_TYPE_PHOTO_SCAN, PhotoScanJobPayload, |s, p, _c| s
        .scan_photo_payload(p)
        .await);

    async fn evict_caches(&self, sk: &str) {
        inv_photo_caches(
            self.settings.as_deref(),
            self.cloud_cache.as_deref(),
            self.photo_svc.as_deref(),
            sk,
        )
        .await;
    }
    pub(crate) async fn resolve_scan_opt(
        this: &Option<Arc<Self>>,
        gids: &[String],
    ) -> (Option<ScanPlan>, &'static str, bool) {
        let Some(drv) = this.as_ref().and_then(|m| m.drivers.as_ref()) else {
            return (None, SCAN_STATUS_PASSED, false);
        };
        match drv.resolve_group_scans(gids).await {
            Ok(chain) if chain.is_empty() => (None, SCAN_STATUS_PASSED, false),
            Ok(chain) => {
                let (first_is_sync, driver_ids) = (
                    chain[0].1.mode == MODE_SYNC,
                    chain.iter().map(|(_, p)| p.driver_id.clone()).collect(),
                );
                (
                    Some(ScanPlan {
                        chain,
                        first_is_sync,
                        driver_ids,
                    }),
                    SCAN_STATUS_PENDING,
                    false,
                )
            }
            Err(_) => (None, SCAN_STATUS_PENDING, true),
        }
    }
    /// CE-B5: Enqueues the scan job INSIDE the upload/enhance tx.
    pub(crate) async fn enqueue_opt_tx(
        this: &Option<Arc<Self>>,
        tx: &Tx<'_>,
        pid: Uuid,
        plan: Option<&ScanPlan>,
    ) -> Res<bool> {
        let (Some(m), Some(plan)) = (this, plan) else {
            return Ok(false);
        };
        let Some(ref q) = m.queue else {
            return Ok(false);
        };
        let p = PhotoScanJobPayload {
            photo_id: pid.to_string(),
            driver_id: plan.driver_ids.first().cloned().unwrap_or_default(),
            driver_ids: plan.driver_ids.clone(),
            ..Default::default()
        };
        // D8-01: single idempotency key `photo_scan:{pid}` for both direct async and delayed sync fallback.
        let key = format!("photo_scan:{pid}");
        let avail = plan
            .first_is_sync
            .then(|| Utc::now() + Duration::seconds(30));
        enq_tx(q, tx, (QUEUE_MEDIA, JOB_TYPE_PHOTO_SCAN), key, avail, &p).await?;
        Ok(!plan.first_is_sync)
    }
    pub(crate) async fn run_post_upload_opt(
        this: &Option<Arc<Self>>,
        enq: bool,
        scan_err: bool,
        plan: Option<&ScanPlan>,
        dto: &mut PhotoDTO,
        bytes: &[u8],
    ) {
        if !enq
            && !scan_err
            && let (Some(m), Some(p)) = (this, plan)
            && !p.chain.is_empty()
        {
            let lock_key = format!("omi:photo_scan:{}", dto.id);
            let res = try_with_advisory_lock(&m.pool, &lock_key, || async {
                let Ok(pid) = Uuid::parse_str(dto.id.trim()) else {
                    return Ok(dto.scan_status.clone());
                };
                if let Some(r) = sql!(opt m.pool, SCAN_LOAD_Q, pid)? {
                    let del: bool = r.get(4);
                    let cur: String = r.get(5);
                    if del || cur != SCAN_STATUS_PENDING {
                        return Ok(cur);
                    }
                }
                m.run_scan_chain(&dto.id, &p.chain, &dto.url, bytes, true, None)
                    .await
            })
            .await;
            if let Ok(Some(st)) = res {
                dto.scan_status = st;
            }
        }
    }

    async fn run_scan_chain(
        &self,
        pid_s: &str,
        chain: &[(Arc<dyn Scanner>, ScanPolicy)],
        url: &str,
        bytes: &[u8],
        sync_only: bool,
        mut first_sus: Option<(ScanPolicy, ScanResult)>,
    ) -> Res<String> {
        let preview_owned: Option<Vec<u8>> = omi_media::sniff_image_format(bytes).and_then(|fmt| {
            omi_media::analysis::encode_moderation_preview(bytes, fmt, 100_000_000).ok()
        });
        let scan_bytes: &[u8] = preview_owned.as_deref().unwrap_or(bytes);
        let mut async_start = None;
        for (idx, (sc, pol)) in chain.iter().enumerate() {
            if sync_only && pol.mode != MODE_SYNC {
                async_start = Some(idx);
                break;
            }
            let res = match sc.scan(url, scan_bytes).await {
                Ok(r) => r,
                Err(err) if sync_only => {
                    warn!(photo_id = %pid_s, driver_id = %pol.driver_id, err = %err, "sync scan failed; manual review");
                    let raw = JMap::from_iter([("error".into(), Value::String(err.to_string()))]);
                    ScanResult {
                        verdict: Verdict::Suspect,
                        reason: format!("sync moderation error: {err}"),
                        confidence: 0.0,
                        raw: Some(raw),
                    }
                }
                Err(err) => return Err(AppError::bad_gateway("SCAN_ERROR", err.to_string())),
            };
            // Two-tier hybrid moderation: when cloud scanner returns Suspect and llm_review_driver_id
            // is configured, escalate to the LLM vision scanner on the 1536px JPEG preview.
            let res = if res.verdict == Verdict::Suspect
                && pol.suspect_action == "llm_review"
                && !pol.llm_review_driver_id.is_empty()
                && let Some(ref drv_f) = self.drivers
                && let Ok(llm_chain) = drv_f
                    .resolve_ordered_scans(std::slice::from_ref(&pol.llm_review_driver_id))
                    .await
                && let Some((llm_sc, _)) = llm_chain.first()
            {
                match llm_sc.scan(url, scan_bytes).await {
                    Ok(refined) => refined,
                    Err(_) => res,
                }
            } else {
                res
            };
            match res.verdict {
                Verdict::Blocked => return self.apply_verdict(pid_s, pol, &res).await,
                Verdict::Suspect if first_sus.is_none() => first_sus = Some((pol.clone(), res)),
                _ => {}
            }
        }
        if let Some(start) = async_start {
            let pid_u = req_u(pid_s, "photo_id")?;
            let rem: Vec<String> = chain[start..]
                .iter()
                .map(|(_, p)| p.driver_id.clone())
                .collect();
            let (pd, pr, pc) = first_sus.map_or_else(Default::default, |(p, r)| {
                (p.driver_id, r.reason, r.confidence)
            });
            let payload = PhotoScanJobPayload {
                photo_id: pid_s.into(),
                driver_id: rem.first().cloned().unwrap_or_default(),
                driver_ids: rem,
                prior_suspect_driver_id: pd,
                prior_suspect_reason: pr,
                prior_suspect_confidence: pc,
            };
            let jkey = format!("photo_scan:{pid_s}");
            // D8-01/D8-02: atomically guard pending+live status, replace fallback job, and enqueue remainder.
            let sk: Option<String> = try_tx!(self.pool, |tx| {
                let Some(sk) = sql!(opt_val String; tx, SET_PEND_Q, pid_u)? else {
                    return Ok(None);
                };
                sql!(exec tx, DEL_PEND_SCAN_JOB_Q, jkey)?;
                if let Some(ref queue) = self.queue {
                    enq_tx(
                        queue,
                        &tx,
                        (QUEUE_MEDIA, JOB_TYPE_PHOTO_SCAN),
                        jkey.clone(),
                        None,
                        &payload,
                    )
                    .await?;
                }
                Ok(Some(sk))
            })?;
            if let Some(sk) = sk {
                self.evict_caches(&sk).await;
            }
            return Ok(SCAN_STATUS_PENDING.into());
        }
        if let Some((pol, res)) = first_sus {
            return self.apply_verdict(pid_s, &pol, &res).await;
        }
        match chain.last() {
            Some((_, pol)) => self.apply_verdict(pid_s, pol, &pass_res()).await,
            None => Ok(SCAN_STATUS_PASSED.into()),
        }
    }

    async fn scan_photo_payload(&self, p: PhotoScanJobPayload) -> Res<String> {
        let pid = req_u(&p.photo_id, "photo_id")?;
        let lock_key = format!("omi:photo_scan:{pid}");
        try_with_advisory_lock(&self.pool, &lock_key, || {
            self.scan_photo_payload_locked(pid, p)
        })
        .await?
        .ok_or_else(|| AppError::conflict("SCAN_IN_PROGRESS", "photo scan is already in progress"))
    }
    async fn scan_photo_payload_locked(&self, pid: Uuid, p: PhotoScanJobPayload) -> Res<String> {
        let Some(r) = sql!(opt self.pool, SCAN_LOAD_Q, pid)? else {
            return Ok(String::new());
        };
        let (sk, sid, obj, ext, del, st) =
            row_get!(r; String, String, String, String, bool, String);
        ret_if!(del, Ok(String::new()));
        ret_if!(st != SCAN_STATUS_PENDING, Ok(st));
        let drv_f = req_dep(&self.drivers, AppError::driver_not_found)?;
        let ids: Vec<String> = if !p.driver_ids.is_empty() {
            p.driver_ids
        } else if !p.driver_id.trim().is_empty() {
            vec![p.driver_id]
        } else {
            vec![]
        };
        let chain = drv_f.resolve_ordered_scans(&ids).await?;
        let prior = (!p.prior_suspect_reason.is_empty()).then(|| {
            let sr = ScanResult {
                verdict: Verdict::Suspect,
                reason: p.prior_suspect_reason,
                confidence: p.prior_suspect_confidence,
                raw: None,
            };
            (fallback_pol(p.prior_suspect_driver_id.clone()), sr)
        });
        if chain.is_empty() {
            return match prior {
                Some((pol, res)) => self.apply_verdict(&p.photo_id, &pol, &res).await,
                None => {
                    self.apply_verdict(
                        &p.photo_id,
                        &fallback_pol(p.prior_suspect_driver_id),
                        &pass_res(),
                    )
                    .await
                }
            };
        }
        let sf = req_dep(&self.storage_factory, AppError::storage_unavailable)?;
        let (img_b, _, _) = read_storage(sf, &sid, &obj, 32 << 20).await?;
        let url = build_delivery_url(
            &media_base_url(&self.settings, &self.media_url, &self.site_url).await,
            &sk,
            &ext,
            false,
        );
        self.run_scan_chain(&p.photo_id, &chain, &url, &img_b, false, prior)
            .await
    }

    async fn copy_obj(&self, sid: &str, src: &str, dst: &str) -> Res<bool> {
        const MAX_COPY_BYTES: u64 = 128 << 20;
        let Some(ref sf) = self.storage_factory else {
            return Ok(false);
        };
        let (drv, _) = sf.for_storage_id_arc(sid).await?;
        let (stream, info) = match drv.get(src).await {
            Ok(p) => p,
            Err(e) if e.is_not_found() => {
                ensure!(drv.stat(dst).await.is_ok(), ierr("STORAGE_MOVE_ERROR")(e));
                return Ok(false);
            }
            Err(e) => return Err(ierr("STORAGE_MOVE_ERROR")(e)),
        };
        ensure!(
            info.size <= MAX_COPY_BYTES,
            storage_read_err("object exceeds maximum copy size")
        );
        let mut seen = 0u64;
        let capped: omi_storage::ByteStream = Box::pin(stream.map(move |item| {
            let chunk = item?;
            seen = seen.saturating_add(chunk.len() as u64);
            if seen > MAX_COPY_BYTES {
                return Err(omi_storage::StorageError::Io(std::io::Error::other(
                    "object exceeds maximum copy size",
                )));
            }
            Ok(chunk)
        }));
        drv.put_stream(
            dst,
            capped,
            (info.size > 0).then_some(info.size),
            str_or(&info.content_type, "application/octet-stream"),
        )
        .await
        .map_err(storage_put_err)?;
        Ok(true)
    }
    async fn del_best_effort(&self, sid: &str, key: &str) {
        if let Some(ref sf) = self.storage_factory
            && let Ok((drv, _)) = sf.for_storage_id_arc(sid).await
            && let Err(err) = drv.delete(key).await
            && !err.is_not_found()
        {
            warn!(storage_id = %sid, key = %key, err = %err, "moderation: post-commit delete failed");
        }
    }

    /// CE-B2: Unified quarantine & restore state machine serialized on per-blob advisory lock
    /// `omi:blob-mod:{blob_id}` (cancellation-safe `DiscardOnDrop`) with strict `copy(src->dst) -> DB commit -> delete(src)` ordering.
    async fn run_blob_transition(&self, t: &ViolationTarget, op: BlobOp<'_>) -> Res {
        with_advisory_lock(&self.pool, &format!("omi:blob-mod:{}", t.blob_id), || async {
            let (qk, is_rest) = (
                quarantine_key(&t.object_key),
                matches!(op, BlobOp::Restore { .. }),
            );
            let (src, dst) = if is_rest {
                (qk.as_str(), t.object_key.as_str())
            } else {
                (t.object_key.as_str(), qk.as_str())
            };
            let skip_copy = match op {
                BlobOp::QuarantineConfirm(vid) | BlobOp::Restore { vid, .. } => {
                    sql!(opt_val String; self.pool, VIOL_ST_Q, vid)?.as_deref() != Some("pending")
                }
                BlobOp::QuarantineVerdict { .. } => false,
            };
            let (del0, rc0, bs0) =
                row_get!(sql!(one self.pool, PRE_TRANS_Q, t.photo_id)?; bool, i32, String);
            let need_copy = !skip_copy
                && !del0
                && self.storage_factory.is_some()
                && ((is_rest && rc0 > 0 && bs0 == BLOB_STATUS_QUARANTINED)
                    || (!is_rest && rc0 == 1 && bs0 == BLOB_STATUS_ACTIVE));
            let copied = if need_copy {
                if is_rest {
                    Some(self.copy_obj(&t.storage_id, src, dst).await?)
                } else {
                    match self.copy_obj(&t.storage_id, src, dst).await {
                        Ok(c) => Some(c),
                        Err(err) => {
                            warn!(photo_id = %t.photo_id, object_key = %t.object_key, err = %err, "quarantine copy failed; keeping blob active");
                            None
                        }
                    }
                }
            } else {
                None
            };
            let tx_res: Res<bool> = try_tx!(self.pool, |tx| {
                // CE-B4: Strict L5(photo_routes) -> L6(file_blobs).
                let (del, bid) = row_get!(sql!(one tx, LK_PR_Q, t.photo_id)?; bool, Uuid);
                let (rc, bs) = row_get!(sql!(one tx, LK_FB_Q, bid)?; i32, String);
                match op {
                    BlobOp::Restore { vid, delete_record } => {
                        // F-02: guard review_status = 'pending' before mutating photo_routes/file_blobs.
                        let vq = if delete_record {
                            "DELETE FROM violations_hot WHERE id = $1 AND review_status = 'pending'"
                        } else {
                            "UPDATE violations_hot SET review_status = 'restored' WHERE id = $1 AND review_status = 'pending'"
                        };
                        if sql!(exec tx, vq, vid)? == 0 {
                            let cur = sql!(opt_val String; tx, VIOL_ST_Q, vid)?;
                            return match cur.as_deref() {
                                None if delete_record => Ok(false),
                                None => Err(AppError::violation_not_found()),
                                Some("restored") if !delete_record => Ok(false),
                                Some(_) => Err(AppError::conflict(
                                    "VIOLATION_ALREADY_REVIEWED",
                                    "violation has already been reviewed",
                                )),
                            };
                        }
                        let mut moved = false;
                        if !del {
                            sql!(exec tx, "UPDATE photo_routes SET scan_status = 'passed' WHERE id = $1", t.photo_id)?;
                            let can_move = self.storage_factory.is_none() || copied.is_some();
                            if bid == t.blob_id && rc > 0 && bs == BLOB_STATUS_QUARANTINED && can_move
                            {
                                // F-02: update locked `bid` (never stale `t.blob_id`).
                                sql!(exec tx, "UPDATE file_blobs SET status = 'active' WHERE id = $1", bid)?;
                                moved = copied.is_some();
                            }
                        }
                        Ok(moved)
                    }
                    op => {
                        match op {
                            BlobOp::QuarantineVerdict { ekey, viol } => {
                                ret_if!(
                                    claim_verdict_tx(&tx, ekey, SCAN_STATUS_BLOCKED)
                                        .await?
                                        .is_some(),
                                    Ok(false)
                                );
                                insert_violation_tx(&tx, &viol).await?;
                                let jkey = format!("photo_scan:{}", t.photo_id);
                                sql!(exec tx, DEL_PEND_SCAN_JOB_Q, jkey)?;
                            }
                            BlobOp::QuarantineConfirm(vid) => {
                                if sql!(exec tx, CONF_VIOL_Q, vid)? == 0 {
                                    let cur = sql!(opt_val String; tx, VIOL_ST_Q, vid)?;
                                    return match cur.as_deref() {
                                        None => Err(AppError::violation_not_found()),
                                        Some("confirmed") => Ok(false),
                                        Some(_) => Err(AppError::conflict(
                                            "VIOLATION_ALREADY_REVIEWED",
                                            "violation has already been reviewed",
                                        )),
                                    };
                                }
                            }
                            BlobOp::Restore { .. } => unreachable!(),
                        }
                        sql!(exec tx, "UPDATE photo_routes SET scan_status = 'blocked' WHERE id = $1", t.photo_id)?;
                        let moved = !del
                            && bid == t.blob_id
                            && rc == 1
                            && bs == BLOB_STATUS_ACTIVE
                            && copied.is_some();
                        if moved {
                            sql!(exec tx, "UPDATE file_blobs SET status = 'quarantined' WHERE id = $1", bid)?;
                        }
                        Ok(moved)
                    }
                }
            });
            if matches!(tx_res, Ok(true)) {
                self.del_best_effort(&t.storage_id, src).await;
            } else if copied == Some(true) {
                self.del_best_effort(&t.storage_id, dst).await;
            }
            tx_res.map(|_| ())
        })
        .await
    }

    pub async fn apply_verdict(
        &self,
        photo_id: &str,
        pol: &ScanPolicy,
        res: &ScanResult,
    ) -> Res<String> {
        let pid = req_u(photo_id, "photo_id")?;
        let r = sql!(req self.pool, AppError::photo_not_found, VERD_SEL_Q, pid)?;
        let target = from_row!(ViolationTarget, &r, 0; blob_id, storage_id, object_key, short_key; photo_id: pid);
        let raw_val = res
            .raw
            .as_ref()
            .map(|m| Value::Object(m.clone()))
            .unwrap_or_else(|| json!({}));
        let (now, ekey) = (Utc::now(), pid.to_string());
        if res.verdict != Verdict::Pass {
            tiering::ensure_months(&self.pool, now, &["violations_hot"]).await?;
        }
        let viol = NewViolation {
            pid,
            user_id: r.get(4),
            driver_id: Uuid::parse_str(pol.driver_id.trim()).ok(),
            reason: &res.reason,
            confidence: res.confidence,
            raw_val: &raw_val,
            now,
        };
        if res.verdict == Verdict::Blocked && pol.blocked_action != BLOCKED_ACTION_DELETE {
            if let Some(p) = verdict_status(
                ledger_get(&self.pool, VERDICT_SCOPE, &ekey).await?,
                SCAN_STATUS_BLOCKED,
            ) {
                return Ok(p);
            }
            self.run_blob_transition(&target, BlobOp::QuarantineVerdict { ekey: &ekey, viol })
                .await?;
            self.evict_caches(&target.short_key).await;
            return Ok(SCAN_STATUS_BLOCKED.into());
        }
        let target_st = match res.verdict {
            Verdict::Pass => SCAN_STATUS_PASSED,
            Verdict::Suspect => SCAN_STATUS_SUSPECT,
            Verdict::Blocked => SCAN_STATUS_BLOCKED,
        };
        let prev = try_tx!(self.pool, |tx| {
            if let Some(prev) = claim_verdict_tx(&tx, &ekey, target_st).await? {
                return Ok(Some(prev));
            }
            sql!(exec tx, "UPDATE photo_routes SET scan_status = $2 WHERE id = $1", pid, target_st)?;
            if res.verdict != Verdict::Pass {
                insert_violation_tx(&tx, &viol).await?;
            }
            let jkey = format!("photo_scan:{pid}");
            sql!(exec tx, DEL_PEND_SCAN_JOB_Q, jkey)?;
            // CE-B5 + D5-01: BLOCKED_ACTION_DELETE and orphan GC enqueue commit atomically inside verdict tx.
            if res.verdict == Verdict::Blocked
                && let Some(out) = PhotoService::delete_photos_tx(&tx, &[pid], None).await?
            {
                enqueue_orphans_tx(self.queue.as_deref(), &tx, &out.orphans).await?;
            }
            Ok(None)
        })?;
        if let Some(p) = prev {
            return Ok(p);
        }
        self.evict_caches(&target.short_key).await;
        Ok(target_st.into())
    }

    pub async fn list_violations(&self, pg: i64, pp: i64, rev: &str, q: &str) -> Page<Violation> {
        let mut p = SqlParams::new();
        p.push_nonempty(rev, |i| format!("v.review_status = ${i}"));
        push_ilike(&mut p, q, &["v.reason", "pr.short_key", "u.username"]);
        let (base, s) = (
            media_base_url(&self.settings, &self.media_url, &self.site_url).await,
            self.url_signer.as_ref(),
        );
        let fw = format!(
            "v_violations v LEFT JOIN photo_routes pr ON pr.id = v.photo_id LEFT JOIN file_blobs fb ON fb.id = pr.blob_id LEFT JOIN users u ON u.id = v.user_id LEFT JOIN drivers d ON d.id = v.driver_id {}",
            p.where_sql()
        );
        paged(&self.pool, (&fw, VIOL_COLS, "v.created_at DESC"), &mut p, (pg, pp, 20), |r| {
            let (id, sk) = (r.get::<_, String>(0), r.get::<_, String>(2));
            let (ext, bs, vis, ss, rt) = row_get!(r, 12; String, String, String, String, Option<Vec<u8>>);
            let (preview_url, thumbnail_url, photo_url) = if sk.is_empty() { Default::default() }
            else if bs == BLOB_STATUS_QUARANTINED || ss != SCAN_STATUS_PASSED {
                let u = format!("/api/v1/admin/violations/{id}/preview");
                (u.clone(), u.clone(), u)
            } else {
                let pv = vis == VISIBILITY_PRIVATE;
                let (prev, th) = (signed_url(&base, s, &sk, &ext, pv, false), signed_url(&base, s, &sk, &ext, pv, true));
                (prev.clone(), th, prev)
            };
            from_row!(Violation, r, 0; id, photo_id, short_key, user_id, username, driver_id, driver_name, reason, confidence, raw_result, review_status, created_at;
                preview_url: preview_url, thumbnail_url: thumbnail_url, photo_url: photo_url, thumbhash: encode_th(rt.as_deref()))
        }).await
    }
    pub async fn read_violation_preview(&self, vid_s: &str) -> Res<(Vec<u8>, String)> {
        let (sid, obj, mime, bs) = row_get!(sql!(req self.pool, AppError::violation_not_found, PREV_SEL_Q, req_u(vid_s, "violation_id")?)?; String, String, String, String);
        let (drv, _) = req_dep(&self.storage_factory, AppError::storage_unavailable)?
            .for_storage_id_arc(&sid)
            .await?;
        let bytes = read_obj(drv.as_ref(), &obj, bs == BLOB_STATUS_QUARANTINED, 64 << 20).await?;
        Ok((bytes, str_or(&mime, "application/octet-stream").into()))
    }
    async fn review_violation(&self, vid_s: &str, mk: impl FnOnce(Uuid) -> BlobOp<'static>) -> Res {
        let vid = req_u(vid_s, "violation_id")?;
        let r = sql!(req self.pool, AppError::violation_not_found, REV_SEL_Q, vid)?;
        let target =
            from_row!(ViolationTarget, &r, 0; photo_id, blob_id, storage_id, object_key, short_key);
        self.run_blob_transition(&target, mk(vid)).await?;
        self.evict_caches(&target.short_key).await;
        Ok(())
    }
    pub async fn confirm_violation(&self, vid: &str) -> Res {
        self.review_violation(vid, BlobOp::QuarantineConfirm).await
    }
    pub async fn restore_violation(&self, vid: &str, delete_record: bool) -> Res {
        self.review_violation(vid, |id| BlobOp::Restore {
            vid: id,
            delete_record,
        })
        .await
    }
}
