use crate::common::*;
use crate::factory::StorageFactory;

sql_consts!(
    ORPH_PR5_Q = "SELECT is_deleted, (deleted_at IS NOT NULL AND purge_after IS NOT NULL AND purge_after > now()) FROM photo_routes WHERE blob_id = $1 ORDER BY id ASC FOR UPDATE",
    ORPH_FB6_Q = "SELECT storage_id::text, object_key, thumb_key, ref_count FROM file_blobs WHERE id = $1 FOR UPDATE",
    ORPH_LIVE_Q = "SELECT EXISTS(SELECT 1 FROM photo_routes WHERE blob_id = $1 AND (is_deleted = false OR (deleted_at IS NOT NULL AND purge_after IS NOT NULL AND purge_after > now())))",
    ORPH_CTE_Q = "WITH d AS (DELETE FROM photo_routes WHERE blob_id = $1 AND is_deleted = true AND (purge_after IS NULL OR purge_after <= now()) RETURNING id), h AS (DELETE FROM photo_details_hot WHERE photo_id IN (SELECT id FROM d)) UPDATE file_blobs SET status = 'orphan', orphaned_at = COALESCE(orphaned_at, now()) WHERE id = $1 AND ref_count <= 0",
    ORPH_FIND_Q = "SELECT fb.id::text, fb.storage_id::text, fb.object_key, fb.thumb_key FROM file_blobs fb WHERE fb.ref_count = 0 AND NOT EXISTS (SELECT 1 FROM photo_routes pr WHERE pr.blob_id = fb.id AND pr.deleted_at IS NOT NULL AND pr.purge_after IS NOT NULL AND pr.purge_after > now()) AND ($2::bigint <= 0 OR COALESCE(fb.orphaned_at, fb.created_at) <= now() - ($2::bigint * interval '1 second')) ORDER BY COALESCE(fb.orphaned_at, fb.created_at) ASC LIMIT $1",
);

priv_struct! { pub struct OrphanService { pool: PgPool, storage_factory: Option<Arc<StorageFactory>>, queue: Option<Arc<QueueClient>> } }
impl_opaque_debug!(OrphanService);

impl OrphanService {
    pub fn new(
        pool: PgPool,
        storage_factory: Option<Arc<StorageFactory>>,
        queue: Option<Arc<QueueClient>>,
    ) -> Self {
        Self {
            pool,
            storage_factory,
            queue,
        }
    }
    worker_handler!(JOB_TYPE_DELETE_ORPHAN_BLOB, OrphanBlobTarget, |s, p, _c| s
        .delete_orphan_blob(&p.blob_id)
        .await);

    /// Strict lock DAG `L5(photo_routes ORDER BY id ASC) -> L6(file_blobs)` + 1-CTE cleanup.
    pub async fn delete_orphan_blob(&self, blob_id: &str) -> Res {
        let bid = req_u(blob_id, "blob_id")?;
        let claimed: Option<(String, String, String, Option<GcLease>)> =
            try_tx!(self.pool, |tx| {
                // CE-B4: Lock L5(photo_routes ORDER BY id ASC) BEFORE L6(file_blobs).
                ret_if!(
                    sql!(all tx, ORPH_PR5_Q, bid)?
                        .iter()
                        .any(|r| !r.get::<_, bool>(0) || r.get::<_, bool>(1)),
                    Ok(None)
                );
                let Some(r) = sql!(opt tx, ORPH_FB6_Q, bid)? else {
                    return Ok(None);
                };
                let (sid, obj, th, rc) = row_get!(r; String, String, String, i32);
                ret_if!(rc > 0 || sql!(val tx, ORPH_LIVE_Q, bid)?, Ok(None));
                sql!(exec tx, ORPH_CTE_Q, bid)?;
                // D5-03: acquire object_key_lease atomically inside the orphan claim tx.
                let lease = match Uuid::parse_str(sid.trim()).ok() {
                    Some(sid_u) => acquire_gc_lease(&tx, sid_u, bid, &obj).await?,
                    None => None,
                };
                Ok(Some((sid, obj, th, lease)))
            })?;
        if let Some((sid, obj, th, lease)) = claimed {
            purge_orphan(
                &self.pool,
                self.storage_factory.as_deref(),
                bid,
                (&sid, &obj, &th),
                true,
                lease,
            )
            .await?;
        }
        Ok(())
    }

    pub async fn scan_and_enqueue_orphans(&self, limit: i64) -> Res<usize> {
        self.scan_and_enqueue_orphans_older_than(limit, None).await
    }
    pub async fn scan_and_enqueue_orphans_older_than(
        &self,
        limit: i64,
        older_than: Option<StdDuration>,
    ) -> Res<usize> {
        let targets = self.find_targets(limit, older_than).await?;
        ret_if!(targets.is_empty(), Ok(0));
        if self.queue.is_some() {
            enqueue_orphans(self.queue.as_deref(), &targets).await?;
            return Ok(targets.len());
        }
        self.delete_targets(&targets).await
    }
    pub async fn sweep_orphans(&self, limit: i64) -> Res<usize> {
        let targets = self.find_targets(limit, None).await?;
        self.delete_targets(&targets).await
    }
    async fn delete_targets(&self, targets: &[OrphanBlobTarget]) -> Res<usize> {
        for t in targets {
            self.delete_orphan_blob(&t.blob_id).await?;
        }
        Ok(targets.len())
    }

    async fn find_targets(
        &self,
        limit: i64,
        older: Option<StdDuration>,
    ) -> Res<Vec<OrphanBlobTarget>> {
        let age = older.map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX));
        sql!(map self.pool, |r| from_row!(OrphanBlobTarget, r, 0; blob_id, storage_id, object_key, thumb_key), ORPH_FIND_Q, clamp_lim(limit, 500, 5000), age)
    }
}
