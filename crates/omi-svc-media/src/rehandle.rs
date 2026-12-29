use omi_core::model::{BLOB_STATUS_ACTIVE, DRIVER_CATEGORY_HANDLE};
use omi_core::policy::{EffectivePolicy, Evaluator as PolicyEvaluator};
use omi_core::worker::QUEUE_MEDIA;
use omi_media::MediaError;

use crate::common::*;
use crate::factory::{DriverFactory, StorageFactory, default_handle_opts};
use crate::photo::PhotoService;

const BATCH_SCOPE: &str = "rehandle_batch";
const BATCH_ACTOR: &str = "batch";

sql_consts!(
    HDL_ADM_Q = "SELECT id::text, name, provider, is_default FROM drivers WHERE category = $1 AND is_enabled = true ORDER BY is_default DESC, created_at ASC",
    HDL_ANY_Q = "SELECT id::text, name, provider, is_default FROM drivers WHERE category = $1 AND is_enabled = true AND id = ANY($2)",
    HDL_USR_Q = "SELECT id::text, name, provider, is_default FROM drivers d WHERE d.category = $1 AND d.is_enabled = true AND (d.is_default = true OR EXISTS (SELECT 1 FROM group_drivers gd WHERE gd.driver_id = d.id AND gd.group_id = ANY($2)) OR EXISTS (SELECT 1 FROM storage_drivers sd WHERE sd.driver_id = d.id AND sd.storage_id = ANY($3))) ORDER BY d.is_default DESC, d.created_at ASC",
    HDL_EX_Q = "SELECT EXISTS(SELECT 1 FROM drivers WHERE id = $1 AND category = $2 AND is_enabled = true)",
    HDL_ONE_Q = "SELECT id::text, options_encrypted FROM drivers WHERE category = $1 AND is_enabled = true AND ($2::uuid IS NULL OR id = $2) ORDER BY is_default DESC, created_at ASC LIMIT 1",
    BATCH_VAL_Q = "SELECT id::text FROM photo_routes WHERE id = ANY($1) AND ($2::uuid IS NULL OR user_id = $2) AND is_deleted = false",
    BATCH_INS_Q = "INSERT INTO idempotency_keys (scope, actor_key, idempotency_key, request_hash, response_json, expires_at) VALUES ($1,$2,$3,$4,$5,$6) ON CONFLICT (scope, actor_key, idempotency_key) DO UPDATE SET response_json = EXCLUDED.response_json, expires_at = EXCLUDED.expires_at",
    BATCH_UPD_Q = "UPDATE idempotency_keys SET response_json = $4 WHERE scope = $1 AND actor_key = $2 AND idempotency_key = $3",
    BATCH_GET_Q = "SELECT response_json FROM idempotency_keys WHERE scope = $1 AND actor_key = $2 AND idempotency_key = $3 AND expires_at > now()",
    BATCH_PROG_Q = "SELECT (SELECT COUNT(*) FROM job_effect_ledger WHERE effect_scope = 'photo_rehandle' AND result_json->>'batch_id' = $1), (SELECT COUNT(*) FROM jobs WHERE job_type = 'photo_rehandle' AND payload->>'batch_id' = $1 AND reserved_at IS NULL), (SELECT COUNT(*) FROM jobs WHERE job_type = 'photo_rehandle' AND payload->>'batch_id' = $1 AND reserved_at IS NOT NULL), (SELECT COUNT(DISTINCT payload->>'photo_id') FROM failed_jobs WHERE job_type = 'photo_rehandle' AND payload->>'batch_id' = $1), COALESCE(ARRAY(SELECT COALESCE(payload->>'photo_id', '') || ': ' || exception FROM failed_jobs WHERE job_type = 'photo_rehandle' AND payload->>'batch_id' = $1 ORDER BY failed_at ASC, id ASC LIMIT 50), ARRAY[]::text[])",
    LK_PR5_Q = "SELECT blob_id FROM photo_routes WHERE id = $1 AND is_deleted = false AND scan_status <> 'blocked' FOR NO KEY UPDATE",
    LK_FB6_Q = "SELECT size_bytes, status FROM file_blobs WHERE id = $1 FOR UPDATE",
);

pub_dto! {
    #[derive(PartialEq, Eq)] pub struct AvailableHandleDriver { pub id: String, pub name: String, pub provider: String, pub is_default: bool }
    #[derive(PartialEq, Eq)] pub struct RehandleBatchStatus { pub batch_id: String, pub total: usize, pub processed: usize, pub failed: usize, pub status: String, #[serde(default, skip_serializing_if = "Vec::is_empty")] pub errors: Vec<String> }
    #[derive(Default, PartialEq, Eq)] pub struct PhotoRehandleJobPayload { #[serde(default)] pub batch_id: String, pub photo_id: String, #[serde(default)] pub handle_driver_id: String }
}
priv_struct! {
    #[derive(Debug, Default, Serialize, Deserialize)] #[serde(default)] struct BatchMeta { owner_user_id: String, is_admin_batch: bool, total: usize, inline_failed: usize, inline_errors: Vec<String> }
    struct RehandlePhoto { old_blob_id: Uuid, short_key: String, user_id: Option<Uuid>, storage_uuid: Uuid, old_key: String, old_ext: String, orig_name: String }
    pub struct RehandleService {
        pool: PgPool, settings: OptSt, drivers: Option<Arc<DriverFactory>>, storage_factory: Option<Arc<StorageFactory>>,
        media_proc: Option<Arc<dyn MediaProcessor>>, policy_eval: PolicyEvaluator,
        cloud_cache: Option<Arc<CloudCache>>, photo_svc: Option<Arc<PhotoService>>, queue: Option<Arc<QueueClient>>,
    }
}
impl_opaque_debug!(RehandleService);

impl RehandleService {
    #[expect(clippy::too_many_arguments)]
    pub fn new(
        pool: PgPool,
        settings: OptSt,
        cipher: Option<Cipher>,
        storage_factory: Option<Arc<StorageFactory>>,
        media_proc: Option<Arc<dyn MediaProcessor>>,
        policy_eval: PolicyEvaluator,
        cloud_cache: Option<Arc<CloudCache>>,
        photo_svc: Option<Arc<PhotoService>>,
        queue: Option<Arc<QueueClient>>,
    ) -> Self {
        Self {
            drivers: cipher.map(|c| Arc::new(DriverFactory::new(pool.clone(), c))),
            pool,
            settings,
            storage_factory,
            media_proc,
            policy_eval,
            cloud_cache,
            photo_svc,
            queue,
        }
    }
    with_opt!(with_driver_factory(drivers: Arc<DriverFactory>));
    worker_handler!(
        JOB_TYPE_PHOTO_REHANDLE,
        PhotoRehandleJobPayload,
        |s, p, _c| {
            let bid = p.batch_id.trim();
            if bid.is_empty() {
                Err(verr("photo_rehandle job requires non-empty batch_id"))
            } else {
                s.rehandle_inner(Some(bid), &p.photo_id, &p.handle_driver_id)
                    .await
            }
        }
    );

    pub async fn list_available_handle_drivers_with_policy(
        &self,
        pol: &EffectivePolicy,
    ) -> Res<Vec<AvailableHandleDriver>> {
        let scan = |r: &Row| from_row!(AvailableHandleDriver, r, 0; id, name, provider, is_default);
        ret_if!(!pol.options.allow_rehandle, Ok(vec![]));
        if !pol.options.rehandle_driver_ids.is_empty() {
            let ord = dedup_clean_ids(&pol.options.rehandle_driver_ids);
            let uu = req_us(&ord, "handle_driver_id")?;
            ret_if!(uu.is_empty(), Ok(vec![]));
            let mut by_id: HashMap<String, _> =
                sql!(all self.pool, HDL_ANY_Q, DRIVER_CATEGORY_HANDLE, uu)?
                    .iter()
                    .map(|r| {
                        let d = scan(r);
                        (d.id.clone(), d)
                    })
                    .collect();
            return Ok(ord.into_iter().filter_map(|id| by_id.remove(&id)).collect());
        }
        let (gids, sids) = (
            req_us(&pol.group_ids, "group_id").unwrap_or_default(),
            req_us(&pol.allowed_storage_ids, "storage_id").unwrap_or_default(),
        );
        sql!(map self.pool, scan, HDL_USR_Q, DRIVER_CATEGORY_HANDLE, gids, sids)
    }

    pub async fn list_available_handle_drivers(
        &self,
        uid: &str,
        adm: bool,
    ) -> Res<Vec<AvailableHandleDriver>> {
        let scan = |r: &Row| from_row!(AvailableHandleDriver, r, 0; id, name, provider, is_default);
        if adm {
            return sql!(map self.pool, scan, HDL_ADM_Q, DRIVER_CATEGORY_HANDLE);
        }
        let pol = self.policy_eval.resolve_for_user(uid).await?;
        self.list_available_handle_drivers_with_policy(&pol).await
    }

    async fn resolve_batch_driver(&self, uid: &str, adm: bool, did_s: &str) -> Res<String> {
        let req = did_s.trim();
        if adm {
            if !req.is_empty() {
                ensure!(
                    sql!(val self.pool, HDL_EX_Q, req_u(req, "handle_driver_id")?, DRIVER_CATEGORY_HANDLE)?,
                    AppError::driver_not_found()
                );
            }
            return Ok(req.into());
        }
        let pol = self.policy_eval.resolve_for_user(uid).await?;
        ensure!(
            pol.options.allow_rehandle,
            AppError::rehandle_forbidden("rehandle is not permitted for your role group")
        );
        let avail = self.list_available_handle_drivers_with_policy(&pol).await?;
        if !req.is_empty() {
            let norm = req_u(req, "handle_driver_id")?.to_string();
            ensure!(
                avail.iter().any(|d| d.id == norm),
                AppError::rehandle_forbidden(
                    "requested handle driver is not permitted for your role group"
                )
            );
            return Ok(norm);
        }
        if !pol.options.rehandle_driver_ids.is_empty() {
            return avail
                .into_iter()
                .next()
                .map(|d| d.id)
                .ok_or_else(AppError::driver_not_found);
        }
        let pref = pol.options.handle_driver_id.trim();
        Ok(if !pref.is_empty() && avail.iter().any(|d| d.id == pref) {
            pref.into()
        } else {
            String::new()
        })
    }

    pub async fn start_batch(
        &self,
        uid: &str,
        adm: bool,
        ids: &[String],
        did_s: &str,
    ) -> Res<RehandleBatchStatus> {
        self.start_batch_with_idempotency(uid, adm, ids, did_s, None)
            .await
    }

    pub async fn start_batch_with_idempotency(
        &self,
        uid: &str,
        adm: bool,
        ids: &[String],
        did_s: &str,
        idem_k: OptS<'_>,
    ) -> Res<RehandleBatchStatus> {
        const IDEM_MSG: &str =
            "Idempotency-Key was already used with a different rehandle batch request";
        let driver_id = self.resolve_batch_driver(uid, adm, did_s).await?;
        let clean = dedup_clean_ids(ids);
        chk(!clean.is_empty(), "photo_ids must not be empty")?;
        let (pids, owner) = (
            sort_dedup(req_us(&clean, "photo_id")?),
            (!adm).then(|| req_u(uid, "user_id")).transpose()?,
        );
        let sorted_ids: Vec<String> = pids.iter().map(Uuid::to_string).collect();
        let actor = if adm {
            format!("admin:{}", uid.trim())
        } else {
            uid.trim().to_string()
        };
        let req_j = json!({ "photo_ids": sorted_ids, "driver_id": &driver_id, "is_admin": adm });
        let idem = IdemCtx::parse("rehandle_start", actor, idem_k, &req_j, Utc::now())?;
        if let Some(ref ic) = idem
            && let Some(cached) = ic
                .lookup::<RehandleBatchStatus>(&self.pool, false, IDEM_MSG)
                .await?
        {
            return Ok(cached);
        }
        if let Some(ref queue) = self.queue {
            // D3-04: idempotency check, batch row, and keyed job enqueues commit atomically in one tx.
            return try_tx!(self.pool, |tx| {
                let lk = format!("omi:rehandle_start:{}:{driver_id}", uid.trim());
                if let Some(val) = IdemCtx::begin(&idem, &tx, &lk, IDEM_MSG).await? {
                    return serde_json::from_value(val).map_err(|e| {
                        AppError::internal("IDEMPOTENCY_REPLAY_UNSERIALIZABLE", e.to_string())
                    });
                }
                let valid: Vec<String> = sql!(col tx, BATCH_VAL_Q, pids, owner)?;
                ensure!(!valid.is_empty(), AppError::photo_not_found());
                let bid = crypto::random_hex(12)?;
                let meta = BatchMeta {
                    owner_user_id: uid.trim().into(),
                    is_admin_batch: adm,
                    total: valid.len(),
                    inline_failed: 0,
                    inline_errors: vec![],
                };
                let meta_v = serde_json::to_value(&meta).map_err(json_err)?;
                let exp = Utc::now() + Duration::hours(24);
                let bid_hash = crypto::sha256_hex(bid.as_bytes());
                sql!(exec tx, BATCH_INS_Q, BATCH_SCOPE, BATCH_ACTOR, bid, bid_hash, meta_v, exp)?;
                for pid in &valid {
                    let payload = PhotoRehandleJobPayload {
                        batch_id: bid.clone(),
                        photo_id: pid.clone(),
                        handle_driver_id: driver_id.clone(),
                    };
                    let jkey = format!("rehandle:{bid}:{pid}");
                    enq_tx(
                        queue,
                        &tx,
                        (QUEUE_MEDIA, JOB_TYPE_PHOTO_REHANDLE),
                        jkey,
                        None,
                        &payload,
                    )
                    .await?;
                }
                let out = RehandleBatchStatus {
                    batch_id: bid,
                    total: valid.len(),
                    processed: 0,
                    failed: 0,
                    status: "pending".into(),
                    errors: vec![],
                };
                if let Some(ref ic) = idem {
                    let out_v = serde_json::to_value(&out).map_err(json_err)?;
                    ic.store_with_status(&tx, &out_v, 202, None).await?;
                }
                Ok(out)
            });
        }
        let lease = if let Some(ref ic) = idem {
            match ic
                .claim_in_flight::<RehandleBatchStatus>(&self.pool, 300, IDEM_MSG)
                .await?
            {
                IdemClaim::Replayed(cached, _) => return Ok(cached),
                IdemClaim::Claimed(l) => Some(l),
            }
        } else {
            None
        };
        let inline_res: Res<RehandleBatchStatus> = async {
            let valid: Vec<String> = sql!(col self.pool, BATCH_VAL_Q, pids, owner)?;
            ensure!(!valid.is_empty(), AppError::photo_not_found());
            let bid = crypto::random_hex(12)?;
            let mut meta = BatchMeta {
                owner_user_id: uid.trim().into(),
                is_admin_batch: adm,
                total: valid.len(),
                inline_failed: 0,
                inline_errors: vec![],
            };
            let meta_v = serde_json::to_value(&meta).map_err(json_err)?;
            let exp = Utc::now() + Duration::hours(24);
            let bid_hash = crypto::sha256_hex(bid.as_bytes());
            sql!(
                exec self.pool,
                BATCH_INS_Q,
                BATCH_SCOPE,
                BATCH_ACTOR,
                bid,
                bid_hash,
                meta_v,
                exp
            )?;
            for pid in &valid {
                if let Err(err) = self.rehandle_inner(Some(&bid), pid, &driver_id).await {
                    meta.inline_failed += 1;
                    if meta.inline_errors.len() < 50 {
                        meta.inline_errors.push(format!("{pid}: {err}"));
                    }
                }
            }
            if meta.inline_failed > 0 {
                let upd_v = serde_json::to_value(&meta).map_err(json_err)?;
                sql!(exec self.pool, BATCH_UPD_Q, BATCH_SCOPE, BATCH_ACTOR, bid, upd_v)?;
            }
            let out = self.get_status(&bid).await?;
            if let Some(ref ic) = idem {
                let out_v = serde_json::to_value(&out).map_err(json_err)?;
                ic.store_with_status(&self.pool, &out_v, 202, lease).await?;
            }
            Ok(out)
        }
        .await;
        if inline_res.is_err()
            && let (Some(ic), Some(l)) = (idem.as_ref(), lease)
        {
            ic.release_in_flight(&self.pool, l).await;
        }
        inline_res
    }

    pub async fn get_status(&self, bid: &str) -> Res<RehandleBatchStatus> {
        self.get_status_for_actor(bid, "", true).await
    }
    pub async fn get_status_for_actor(
        &self,
        bid: &str,
        actor: &str,
        adm: bool,
    ) -> Res<RehandleBatchStatus> {
        let clean_bid = bid.trim();
        ensure!(!clean_bid.is_empty(), AppError::rehandle_job_not_found());
        let raw: Option<Value> = sql!(
            opt_val self.pool,
            BATCH_GET_Q,
            BATCH_SCOPE,
            BATCH_ACTOR,
            clean_bid
        )?
        .flatten();
        let meta: BatchMeta = raw
            .and_then(|v| serde_json::from_value(v).ok())
            .ok_or_else(AppError::rehandle_job_not_found)?;
        ensure!(
            adm || (!meta.is_admin_batch && meta.owner_user_id == actor.trim()),
            AppError::rehandle_job_not_found()
        );
        let r = sql!(one self.pool, BATCH_PROG_Q, clean_bid)?;
        let (ok_cnt, pend_cnt, run_cnt, fail_cnt, mut job_errs) =
            row_get!(r; i64, i64, i64, i64, Vec<String>);
        let mut errors = meta.inline_errors;
        if errors.len() < 50 {
            errors.extend(job_errs.drain(..).take(50 - errors.len()));
        }
        let total = meta.total;
        let ok = (ok_cnt.max(0) as usize).min(total);
        let active = (pend_cnt.max(0) as usize) + (run_cnt.max(0) as usize);
        let recorded_failed =
            ((fail_cnt.max(0) as usize) + meta.inline_failed).min(total.saturating_sub(ok));
        // M11: when no pending/running jobs remain, never drop unaccounted failures;
        // keep processed == ok + failed == total and preserve failed outcome.
        let failed = if active == 0 {
            recorded_failed.max(total.saturating_sub(ok))
        } else {
            recorded_failed
        };
        let processed = (ok + failed).min(total);
        let status = if processed == 0 && run_cnt == 0 && pend_cnt > 0 {
            "pending"
        } else if active > 0 {
            "running"
        } else if failed == total && total > 0 {
            "failed"
        } else {
            "completed"
        }
        .into();
        Ok(RehandleBatchStatus {
            batch_id: clean_bid.into(),
            total,
            processed,
            failed,
            status,
            errors,
        })
    }

    async fn load_handle_opts(&self, did_s: &str, en_th: bool) -> Res<omi_media::TransformOptions> {
        let did = opt_u(did_s)?;
        let Some(r) = sql!(opt self.pool, HDL_ONE_Q, DRIVER_CATEGORY_HANDLE, did)? else {
            ensure!(did.is_none(), AppError::driver_not_found());
            return Ok(default_handle_opts(en_th));
        };
        let (id, enc) = row_get!(r; String, Vec<u8>);
        match &self.drivers {
            Some(drv) => drv.decrypt_handle_cached(&id, &enc, en_th),
            None => Ok(default_handle_opts(en_th)),
        }
    }

    pub async fn rehandle_photo(&self, photo_id: &str, handle_driver_id: &str) -> Res {
        self.rehandle_inner(None, photo_id, handle_driver_id).await
    }

    async fn rehandle_inner(&self, bid: OptS<'_>, pid_s: &str, did: &str) -> Res {
        let mp = self.media_proc.as_ref().ok_or_else(|| {
            AppError::media_engine_unavailable("media engine is required for rehandle")
        })?;
        let sf = req_dep(&self.storage_factory, AppError::storage_unavailable)?;
        let pid = req_u(pid_s, "photo_id")?;
        let lock_key = format!("omi:rehandle:{pid}");
        with_advisory_lock(&self.pool, &lock_key, || async {
            self.rehandle_locked(mp.as_ref(), sf, bid, pid, did).await
        })
        .await
    }

    async fn rehandle_locked(
        &self,
        mp: &dyn MediaProcessor,
        sf: &StorageFactory,
        bid: OptS<'_>,
        pid: Uuid,
        did: &str,
    ) -> Res {
        let c = self.pool.get().await?;
        let ekey = bid.map(|b| format!("{b}:{pid}"));
        if let Some(ref k) = ekey
            && ledger_get(&c, "photo_rehandle", k).await?.is_some()
        {
            return Ok(());
        }
        // CE-B3: pre-filter blocked routes and non-active blobs before decode/upload I/O.
        let sel = format!(
            "SELECT pr.blob_id, pr.short_key, pr.user_id, fb.storage_id, fb.object_key, fb.ext, COALESCE(pd.original_name, '') FROM {PHOTO_JOIN} WHERE pr.id = $1 AND pr.is_deleted = false AND pr.scan_status <> 'blocked' AND fb.status = 'active'"
        );
        let r = sql!(req c, AppError::photo_not_found, &sel, pid)?;
        drop(c);

        let ph = from_row!(RehandlePhoto, &r, 0; old_blob_id, short_key, user_id, storage_uuid, old_key, old_ext, orig_name);
        let (drv, st) = sf.for_storage_id_arc(&ph.storage_uuid.to_string()).await?;
        let opts = self.load_handle_opts(did, st.enable_thumbnail).await?;
        let strip = opts.strip_exif;
        let local_res = if let Some(local) = drv.as_local()
            && let Ok(lp) = local.local_path_async(&ph.old_key).await
        {
            match mp.process_local_file(&lp, opts.clone()).await {
                Err(MediaError::ForbiddenPath(_)) => None,
                other => Some(other),
            }
        } else {
            None
        };
        let proc = match local_res {
            Some(res) => res,
            None => {
                let src_b = read_obj(drv.as_ref(), &ph.old_key, false, 128 << 20).await?;
                mp.process_bytes(src_b.into(), opts).await
            }
        }
        .map_err(|e| {
            AppError::media_engine_unavailable(format!("rehandle transform failed: {e}"))
        })?;
        ensure!(
            !proc.output_bytes.is_empty(),
            AppError::media_engine_unavailable("rehandle produced empty output")
        );

        let (ext, mime) = (
            policy::sanitize_ext(str_or(&proc.ext, &ph.old_ext)),
            str_or(&proc.mime, "application/octet-stream").to_string(),
        );
        let new_exif = Value::Object(if strip {
            omi_media::exif::sanitize_public_exif(&proc.exif)
        } else {
            proc.exif
        });
        let uid_s = ph.user_id.map(|u| u.to_string()).unwrap_or_default();
        let dims = (
            proc.width as i32,
            proc.height as i32,
            proc.thumb_hash,
            (proc.p_hash != 0).then_some(proc.p_hash),
            proc.thumb_bytes,
        );
        let (new_blob, key_res) = put_blob(
            (&self.pool, drv.as_ref(), &st),
            proc.output_bytes,
            (mime, ext),
            dims,
            (&ph.orig_name, &uid_s, Utc::now()),
        )
        .await?;
        let (nkey, nthumb, nsz) = (
            new_blob.object_key.clone(),
            new_blob.thumb_key.clone(),
            new_blob.size_bytes,
        );

        let tx_res = try_tx!(self.pool, |tx| {
            // CE-B3 + CE-B4 + D3-06: Strict L5 -> L6 -> L7, rejecting blocked/non-active and CAS-checking blob_id.
            let cur_bid: Uuid = sql!(req_val tx, AppError::photo_not_found, LK_PR5_Q, pid)?;
            ensure!(
                cur_bid == ph.old_blob_id,
                AppError::conflict(
                    "REHANDLE_CONCURRENT_MODIFIED",
                    "photo blob was modified concurrently during rehandle",
                )
            );
            let (cur_sz, cur_st) =
                row_get!(sql!(req tx, AppError::photo_not_found, LK_FB6_Q, cur_bid)?; i64, String);
            ensure!(
                cur_st == BLOB_STATUS_ACTIVE,
                AppError::conflict("BLOB_UNAVAILABLE", "photo blob is not active")
            );
            if let Some(ref k) = ekey {
                let meta = json!({ "batch_id": bid.unwrap_or_default(), "photo_id": pid.to_string(), "new_object_key": &nkey });
                ret_if!(
                    !ledger_claim(&tx, "photo_rehandle", k, &meta).await?,
                    Ok(None)
                );
            }
            if let Some(uid) = ph.user_id {
                debit_quota_tx(&tx, uid, nsz - cur_sz).await?;
            }
            let new_bid = ins_blob_tx(&tx, ph.storage_uuid, &new_blob).await?;
            key_res.release_lease_tx(&tx).await?;
            sql!(exec tx, "UPDATE photo_routes SET blob_id = $1 WHERE id = $2", new_bid, pid)?;
            let need_rehyd = sql!(exec tx, "UPDATE photo_details_hot SET raw_exif = $1 WHERE photo_id = $2", new_exif, pid)?
                == 0;
            let orphans = release_blobs_tx(&tx, &[(cur_bid, 1)]).await?;
            // D5-01: enqueue orphan GC job atomically inside rehandle commit tx.
            enqueue_orphans_tx(self.queue.as_deref(), &tx, &orphans).await?;
            Ok(Some(need_rehyd))
        });
        let need_rehyd = match tx_res {
            Ok(Some(v)) => v,
            Ok(None) => {
                key_res
                    .rollback_cleanup(&self.pool, drv.as_ref(), &nthumb)
                    .await;
                return Ok(());
            }
            Err(e) => {
                key_res
                    .rollback_cleanup(&self.pool, drv.as_ref(), &nthumb)
                    .await;
                return Err(e);
            }
        };
        if need_rehyd {
            rehydrate(
                &self.pool,
                &pid.to_string(),
                PhotoDetailPatch {
                    raw_exif: Some(new_exif),
                    ..Default::default()
                },
                true,
            )
            .await
            .ok();
        }
        inv_photo_caches(
            self.settings.as_deref(),
            self.cloud_cache.as_deref(),
            self.photo_svc.as_deref(),
            &ph.short_key,
        )
        .await;
        Ok(())
    }

    /// Scans all active photos via keyset pagination and enqueues idempotent `photo_rehandle` jobs.
    pub async fn enqueue_all_active_photos(pool: &PgPool, batch_id: &str) -> Res<u64> {
        const CHUNK: i64 = 500;
        const FIRST_PAGE_SQL: &str = "SELECT created_at, id FROM photo_routes WHERE is_deleted = false ORDER BY created_at ASC, id ASC LIMIT $1";
        const NEXT_PAGE_SQL: &str = "SELECT created_at, id FROM photo_routes WHERE is_deleted = false AND (created_at, id) > ($1, $2) ORDER BY created_at ASC, id ASC LIMIT $3";
        let bid = batch_id.trim();
        let key_prefix = if bid.is_empty() {
            "rehandle:cli".to_string()
        } else {
            format!("rehandle:{bid}")
        };
        let qc = QueueClient::new(pool.clone());
        let mut cursor: Option<(Ts, Uuid)> = None;
        let mut total: u64 = 0;
        loop {
            let rows = match cursor {
                None => sql!(all pool, FIRST_PAGE_SQL, CHUNK)?,
                Some((ts, id)) => sql!(all pool, NEXT_PAGE_SQL, ts, id, CHUNK)?,
            };
            if rows.is_empty() {
                break;
            }
            if let Some(last) = rows.last() {
                cursor = Some((last.get(0), last.get(1)));
            }
            let keyed: Vec<(PhotoRehandleJobPayload, String)> = rows
                .iter()
                .map(|r| {
                    let id = r.get::<_, Uuid>(1).to_string();
                    let key = format!("{key_prefix}:{id}");
                    (
                        PhotoRehandleJobPayload {
                            batch_id: bid.to_string(),
                            photo_id: id,
                            handle_driver_id: String::new(),
                        },
                        key,
                    )
                })
                .collect();
            total += qc
                .enqueue_batch_keyed(QUEUE_MEDIA, JOB_TYPE_PHOTO_REHANDLE, &keyed, None)
                .await?;
            if (rows.len() as i64) < CHUNK {
                break;
            }
        }
        Ok(total)
    }
}
