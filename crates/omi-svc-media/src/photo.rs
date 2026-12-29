use std::collections::{BTreeMap, BTreeSet};

use async_trait::async_trait;
use omi_core::config::SnapCache;
use omi_core::crypto::CryptoError;
use omi_core::model::{
    ApiSuccessEnvelope, BLOB_STATUS_ACTIVE, DETAIL_TIER_COLD, PhotoCleaner, SCAN_STATUS_BLOCKED,
    SCAN_STATUS_PASSED, SCAN_STATUS_PENDING, SCAN_STATUS_SUSPECT,
};
use sha2::{Digest as _, Sha256};

use crate::common::*;
use crate::factory::StorageFactory;

sql_consts!(
    DELIVERY_Q = "SELECT pr.id::text, pr.short_key, fb.storage_id::text, pr.user_id::text, pr.group_id::text, fb.object_key, fb.thumb_key, fb.mime_type, fb.ext, fb.size_bytes, pr.visibility, pr.scan_status, fb.status, pr.expires_at FROM photo_routes pr JOIN file_blobs fb ON fb.id = pr.blob_id WHERE pr.short_key = $1 AND pr.is_deleted = false",
    UPD_SEL_LOCK_Q = "SELECT user_id::text, short_key, detail_tier FROM photo_routes WHERE id = $1 AND is_deleted = false FOR NO KEY UPDATE",
    UPD_HOT_Q = "UPDATE photo_details_hot SET title = COALESCE($2, title), description = COALESCE($3, description) WHERE photo_id = $1",
    DEL_TAGS_ONE_Q =
        "DELETE FROM taggables WHERE target_type = 'photo' AND target_id = $1 RETURNING tag_id",
    MOVE_PR_Q = "SELECT id, user_id FROM photo_routes WHERE id = ANY($1) AND ($2::uuid IS NULL OR user_id = $2) AND is_deleted = false ORDER BY id ASC FOR NO KEY UPDATE",
    MOVE_ALB_Q = "SELECT id, user_id FROM albums WHERE id = ANY($1) ORDER BY id ASC FOR UPDATE",
    MOVE_INS_Q = "INSERT INTO album_photos (album_id, photo_id, sort_order) SELECT $1, x, 0 FROM UNNEST($2::uuid[]) AS x ON CONFLICT DO NOTHING",
    BATCH_VIS_Q = "WITH lk AS (SELECT id FROM photo_routes WHERE id = ANY($2) AND ($3::uuid IS NULL OR user_id = $3) AND is_deleted = false ORDER BY id ASC FOR NO KEY UPDATE) UPDATE photo_routes SET visibility = $1 FROM lk WHERE photo_routes.id = lk.id RETURNING photo_routes.short_key",
    DEL_PR_Q = "SELECT id, short_key, blob_id, user_id FROM photo_routes WHERE id = ANY($1) AND ($2::uuid IS NULL OR user_id = $2) AND is_deleted = false ORDER BY id ASC FOR NO KEY UPDATE",
    DEL_FB_Q =
        "SELECT id, size_bytes FROM file_blobs WHERE id = ANY($1) ORDER BY id ASC FOR UPDATE",
    REFUND_Q = "UPDATE users u SET used_capacity = GREATEST(0, u.used_capacity - v.r), updated_at = now() FROM unnest($1::uuid[], $2::bigint[]) AS v(id, r) WHERE u.id = v.id",
    DEL_ALB_Q = "WITH del AS (DELETE FROM album_photos WHERE photo_id = ANY($1) RETURNING album_id) SELECT DISTINCT id FROM (SELECT album_id AS id FROM del UNION SELECT id FROM albums WHERE cover_photo_id = ANY($1)) a ORDER BY id ASC",
    DEL_TAGS_MANY_Q = "DELETE FROM taggables WHERE target_type = 'photo' AND target_id = ANY($1) RETURNING tag_id",
    HDEL_SEL_Q = "SELECT pr.id, pr.short_key, pr.blob_id FROM photo_routes pr WHERE pr.id = ANY($1) AND ($2::uuid IS NULL OR pr.user_id = $2) AND pr.is_deleted = true ORDER BY pr.id ASC FOR UPDATE",
    HDEL_PR_Q = "WITH d AS (DELETE FROM photo_routes WHERE id = ANY($1) RETURNING id) DELETE FROM photo_details_hot WHERE photo_id IN (SELECT id FROM d)",
    HDEL_FB_Q = "SELECT fb.id, fb.storage_id::text, fb.object_key, fb.thumb_key FROM file_blobs fb WHERE fb.id = ANY($1) AND fb.ref_count <= 0 AND NOT EXISTS(SELECT 1 FROM photo_routes pr WHERE pr.blob_id = fb.id) ORDER BY fb.id ASC FOR UPDATE",
    MARK_ORPH_Q = "UPDATE file_blobs SET status = 'orphan', orphaned_at = COALESCE(orphaned_at, now()) WHERE id = ANY($1)",
    EXPIRED_Q = "SELECT id::text FROM photo_routes WHERE is_deleted = false AND expires_at IS NOT NULL AND expires_at <= now() ORDER BY expires_at ASC LIMIT $1",
    RM_TAG_Q = "DELETE FROM taggables tg USING tags t WHERE tg.tag_id = t.id AND tg.target_type = 'photo' AND tg.target_id = $1 AND LOWER(t.name) = LOWER($2) RETURNING tg.tag_id",
    STATS_Q = "SELECT (SELECT COUNT(*) FROM photo_routes WHERE is_deleted = false), (SELECT COUNT(*) FROM photo_routes WHERE is_deleted = false AND visibility = 'public' AND scan_status = 'passed'), (SELECT COUNT(*) FROM users), (SELECT COUNT(*) FROM albums WHERE is_public = true), (SELECT COALESCE(SUM(size_bytes), 0)::bigint FROM file_blobs WHERE ref_count > 0), (SELECT COUNT(*) FROM photo_routes WHERE is_deleted = false AND created_at >= date_trunc('day', now() AT TIME ZONE 'UTC') AT TIME ZONE 'UTC')",
    SCAN_UPD_Q = "UPDATE photo_routes SET scan_status = $1 WHERE id = $2 AND is_deleted = false RETURNING short_key, user_id",
    SCAN_VIOL_Q = "INSERT INTO violations_hot (photo_id, user_id, reason, confidence, raw_result, review_status, created_at) SELECT $1, $2, 'admin_manual_review', 1.0::real, '{}'::jsonb, 'pending', $3 WHERE NOT EXISTS (SELECT 1 FROM v_violations WHERE photo_id = $1 AND review_status = 'pending')",
    INS_TAGS_Q = "INSERT INTO tags (name, usage_count) SELECT x, 0 FROM unnest($1::text[]) AS x ON CONFLICT (name) DO NOTHING",
    LK_TAGS_Q = "SELECT id FROM tags WHERE name = ANY($1) ORDER BY id ASC FOR NO KEY UPDATE",
    LK_REPL_TAGS_Q = "SELECT id, (name = ANY($2)) FROM tags WHERE id = ANY($1) OR name = ANY($2) ORDER BY id ASC FOR NO KEY UPDATE",
    LINK_TAGS_Q = "WITH ins AS (INSERT INTO taggables (tag_id, target_type, target_id) SELECT x, 'photo', $2 FROM unnest($1::uuid[]) AS x ON CONFLICT DO NOTHING RETURNING tag_id) UPDATE tags SET usage_count = usage_count + 1 WHERE id IN (SELECT tag_id FROM ins)",
);

pub_dto! {
    #[derive(Default)] pub struct PhotoListFilter { pub page: i64, pub per_page: i64, pub album_id: String, pub tag: String, pub visibility: String, pub scan_status: String, pub query: String, pub storage_id: String, pub sort_by: String, pub sort_dir: String }
    #[derive(Default)] pub struct PhotoUpdatePatch { pub title: Option<String>, pub description: Option<String>, pub visibility: Option<String>, pub tags: Option<Vec<String>> }
    pub struct DeliveryRecord { pub photo_id: String, pub short_key: String, pub storage_id: String, pub user_id: Option<String>, pub group_id: String, pub object_key: String, pub thumb_key: String, pub mime_type: String, pub ext: String, pub size_bytes: i64, pub visibility: String, pub scan_status: String, pub blob_status: String, pub expires_at: Option<Ts> }
    #[derive(Default, PartialEq, Eq)] pub struct PublicStats { pub total_photos: i64, pub public_photos: i64, pub total_users: i64, pub total_albums: i64, pub total_bytes: i64, pub total_storage_bytes: i64, pub today_uploads: i64 }
    #[derive(PartialEq)] pub struct AdminPhotoItem { #[serde(flatten)] pub photo: PhotoDTO, pub username: String, pub storage_name: String }
    #[derive(Default)] pub struct AdminPhotoFilter { pub page: i64, pub per_page: i64, pub user_id: String, pub storage_id: String, pub visibility: String, pub scan_status: String, pub query: String, pub sort_by: String, pub sort_dir: String }
}
priv_struct! {
    struct CachedStats { stats: PublicStats, json: Bytes, etag: Arc<str> }
    pub struct PhotoService {
        pool: PgPool, settings: OptSt, storage_factory: Option<Arc<StorageFactory>>,
        cloud_cache: Option<Arc<CloudCache>>, queue: Option<Arc<QueueClient>>,
        url_signer: Option<URLSigner>, site_url: String, media_url: String,
        delivery_cache: Cache<String, Arc<DeliveryRecord>>,
        delivery_neg_cache: Cache<String, ()>,
        delivery_sf: Singleflight<String>,
        delivery_fence: StripedFence,
        stats_cache: SnapCache<CachedStats>,
    }
    pub(crate) struct DeleteTxOutcome { pub count: usize, pub keys: Vec<String>, pub orphans: Vec<OrphanBlobTarget> }
}
impl_opaque_debug!(PhotoService, site_url);

fn clean_keys(keys: &[String]) -> impl Iterator<Item = &str> {
    keys.iter()
        .map(|r| strip_short_key_ext(r.trim()))
        .filter(|k| !k.is_empty())
}
fn photo_sort(by: &str, dir: &str) -> &'static str {
    match (
        by.trim().to_ascii_lowercase().as_str(),
        dir.eq_ignore_ascii_case("asc"),
    ) {
        ("size_bytes" | "size", true) => "fb.size_bytes ASC",
        ("size_bytes" | "size", false) => "fb.size_bytes DESC",
        (_, true) => "pr.created_at ASC",
        (_, false) => "pr.created_at DESC",
    }
}

impl PhotoService {
    pub fn new(
        pool: PgPool,
        settings: OptSt,
        storage_factory: Option<Arc<StorageFactory>>,
        cloud_cache: Option<Arc<CloudCache>>,
        queue: Option<Arc<QueueClient>>,
        url_signer: Option<URLSigner>,
        site_url: impl Into<String>,
    ) -> Self {
        Self {
            pool,
            settings,
            storage_factory,
            cloud_cache,
            queue,
            url_signer,
            site_url: trim_url(site_url),
            media_url: String::new(),
            delivery_cache: ttl_cache(65_536, 300),
            delivery_neg_cache: ttl_cache(32_768, 8),
            delivery_sf: Singleflight::new(),
            delivery_fence: StripedFence::new(),
            stats_cache: SnapCache::new(StdDuration::from_secs(30)),
        }
    }

    pub fn with_media_url(mut self, url: impl Into<String>) -> Self {
        self.media_url = trim_url(url);
        self
    }

    fn evict_local(&self, keys: Option<&[&str]>, cloud: bool) {
        match keys {
            Some(ks) => {
                if ks.is_empty() {
                    return;
                }
                for &k in ks {
                    let h = omi_core::db::fnv1a_64(k.as_bytes());
                    self.delivery_fence.invalidate_key(h, || {
                        self.delivery_cache.invalidate(k);
                        self.delivery_neg_cache.invalidate(k);
                    });
                }
            }
            None => {
                self.delivery_fence.invalidate_all(|| {
                    self.delivery_cache.invalidate_all();
                    self.delivery_neg_cache.invalidate_all();
                });
                self.stats_cache.invalidate();
            }
        }
        if cloud && let Some(ref cc) = self.cloud_cache {
            match keys {
                Some(ks) => ks.iter().for_each(|k| {
                    cc.invalidate_photo(k).ok();
                }),
                None => cc.invalidate_all(),
            }
        }
    }
    pub fn enable_delivery_cache(self: &Arc<Self>) {
        let Some(ref st) = self.settings else { return };
        let weak = Arc::downgrade(self);
        st.on_invalidate(move |p| {
            let Some(s) = weak.upgrade() else { return };
            if matches!(p, "*" | "photo:*") {
                s.evict_local(None, true);
            } else if let Some(k) = p.strip_prefix("photo:") {
                let c = strip_short_key_ext(k);
                if !c.is_empty() {
                    s.evict_local(Some(&[c]), true);
                }
            }
        });
    }
    pub fn delivery_invalidation_epoch(&self) -> u64 {
        self.delivery_fence.epoch()
    }
    pub fn evict_delivery(&self, keys: &[String]) {
        let ks: Vec<&str> = clean_keys(keys).collect();
        self.evict_local(Some(&ks), true);
    }
    async fn evict_and_notify(&self, short_keys: &[String], cloud: bool) {
        let mut seen = HashSet::with_capacity(short_keys.len());
        let uniq: Vec<&str> = clean_keys(short_keys).filter(|k| seen.insert(*k)).collect();
        // CE-G1: evict_local evicts delivery_cache BEFORE cloud_cache.
        self.evict_local(Some(&uniq), cloud);
        if let Some(ref st) = self.settings {
            if uniq.len() > 16 {
                st.notify("photo:*").await;
            } else {
                for k in &uniq {
                    st.notify(&format!("photo:{k}")).await;
                }
            }
        }
    }
    pub async fn invalidate_delivery(&self, short_keys: &[String]) {
        self.evict_and_notify(short_keys, false).await;
    }
    async fn invalidate_photos(&self, short_keys: &[String]) {
        self.evict_and_notify(short_keys, true).await;
    }
    fn require_signer(&self, verify: bool) -> Res<&URLSigner> {
        let m = "URL signer is not configured";
        self.url_signer.as_ref().ok_or_else(|| {
            if verify {
                AppError::invalid_signature(m)
            } else {
                AppError::internal("URL_SIGNER_UNAVAILABLE", m)
            }
        })
    }
    fn parse_batch(ids: &[String], actor: &str, adm: bool) -> Res<(Vec<Uuid>, Option<Uuid>)> {
        let clean = dedup_clean_ids(ids);
        ret_if!(clean.is_empty(), Ok((vec![], None)));
        let act = (!adm).then(|| req_u(actor, "user_id")).transpose()?;
        Ok((sort_dedup(req_us(&clean, "photo_id")?), act))
    }

    async fn list_paged<T>(
        &self,
        p: &mut SqlParams,
        flt: (&str, &str, &str, &str, &[&str]),
        (ej, ec, sb, sd): (&str, &str, &str, &str),
        pg: (i64, i64),
        wrap: impl FnMut(PhotoDTO, &Row) -> T,
        get: impl FnMut(&mut T) -> &mut PhotoDTO,
    ) -> Page<T> {
        push_opt_u(p, flt.0, "fb.storage_id")?;
        p.push_nonempty(flt.1, |i| format!("pr.visibility = ${i}"));
        p.push_nonempty(flt.2, |i| format!("pr.scan_status = ${i}"));
        push_ilike(p, flt.3, flt.4);
        let has_q = !flt.3.trim().is_empty();
        let (base, fw, cols) = (
            media_base_url(&self.settings, &self.media_url, &self.site_url).await,
            photo_from(has_q, ej, p),
            format!("{PHOTO_LIST_COLS}{ec}"),
        );
        let ctx = (&self.pool, base.as_str(), self.url_signer.as_ref(), false);
        paged_photos(
            ctx,
            (&fw, &cols, photo_sort(sb, sd)),
            p,
            (pg.0, pg.1, 20),
            (has_q, true),
            wrap,
            get,
        )
        .await
    }
    pub async fn list_user_photos(&self, uid: &str, f: PhotoListFilter) -> Page<PhotoDTO> {
        let mut p = SqlParams::new();
        p.push_raw("pr.is_deleted = false");
        p.push(|i| format!("pr.user_id = ${i}"), req_u(uid, "user_id")?);
        if let Some(aid) = opt_u(&f.album_id)? {
            p.push(|i| format!("EXISTS (SELECT 1 FROM album_photos ap WHERE ap.album_id = ${i} AND ap.photo_id = pr.id)"), aid);
        }
        push_tag_filter(&mut p, &f.tag);
        let qc = [
            "pd.title",
            "pd.original_name",
            "pd.description",
            "pr.short_key",
        ];
        let flt = (
            &*f.storage_id,
            &*f.visibility,
            &*f.scan_status,
            &*f.query,
            qc.as_slice(),
        );
        self.list_paged(
            &mut p,
            flt,
            ("", "", &f.sort_by, &f.sort_dir),
            (f.page, f.per_page),
            |d, _| d,
            |d| d,
        )
        .await
    }
    pub async fn get_photo(&self, pid_s: &str, actor: &str, adm: bool) -> Res<PhotoDTO> {
        let (pid, nf) = (req_u(pid_s, "photo_id")?, AppError::photo_not_found);
        let q = format!(
            "SELECT {PHOTO_BASE_SELECT_COLS}, COALESCE(ARRAY(SELECT t.name FROM taggables tg JOIN tags t ON t.id = tg.tag_id WHERE tg.target_type = 'photo' AND tg.target_id = pr.id ORDER BY t.name ASC), ARRAY[]::text[]) FROM {PHOTO_JOIN} WHERE pr.id = $1 AND pr.is_deleted = false"
        );
        let row = sql!(req self.pool, nf, &q, pid)?;
        let (base, sg) = (
            media_base_url(&self.settings, &self.media_url, &self.site_url).await,
            self.url_signer.as_ref(),
        );
        let (mut dto, has_d) = scan_photo(&row, (&self.pool, &base, sg, false));
        dto.tags = row.get(28);
        let own = !actor.trim().is_empty() && dto.user_id.as_deref() == Some(actor.trim());
        if !adm && !own {
            ensure!(
                dto.visibility == VISIBILITY_PUBLIC && dto.scan_status == SCAN_STATUS_PASSED,
                AppError::photo_forbidden()
            );
            ensure!(!dto.expires_at.is_some_and(|e| e <= Utc::now()), nf());
            dto.raw_exif = Some(sanitize_public_exif(dto.raw_exif.take()));
        }
        if !has_d {
            let (miss, mut s) = ([dto.id.clone()], [dto]);
            hydrate_photos(
                (&self.pool, &base, sg, !adm && !own),
                &mut s,
                &miss,
                false,
                |it| it,
            )
            .await;
            let [hydrated] = s;
            return Ok(hydrated);
        }
        Ok(dto)
    }

    pub async fn lookup_delivery(&self, sk: &str) -> Res<DeliveryRecord> {
        Ok((*self.lookup_delivery_arc(sk).await?).clone())
    }
    pub async fn lookup_delivery_arc(&self, sk: &str) -> Res<Arc<DeliveryRecord>> {
        let key = strip_short_key_ext(sk.trim());
        ensure!(!key.is_empty(), AppError::photo_not_found());
        loop {
            if let Some(c) = self.delivery_cache.get(key) {
                return Ok(c);
            }
            if self.delivery_neg_cache.get(key).is_some() {
                return Err(AppError::photo_not_found());
            }
            match self.delivery_sf.acquire(key.to_owned()) {
                SfRole::Follower(w) => {
                    w.wait().await;
                    continue;
                }
                SfRole::Leader(_guard) => {
                    if let Some(c) = self.delivery_cache.get(key) {
                        return Ok(c);
                    }
                    if self.delivery_neg_cache.get(key).is_some() {
                        return Err(AppError::photo_not_found());
                    }
                    let h = omi_core::db::fnv1a_64(key.as_bytes());
                    let tok = self.delivery_fence.read_token(h);
                    let Some(r) = sql!(opt self.pool, DELIVERY_Q, key)? else {
                        if self.delivery_cache.remove(key).is_some() {
                            self.evict_local(Some(&[key]), true);
                        }
                        self.delivery_neg_cache.insert(key.to_owned(), ());
                        return Err(AppError::photo_not_found());
                    };
                    let rec = Arc::new(
                        from_row!(DeliveryRecord, &r, 0; photo_id, short_key, storage_id, user_id, group_id, object_key, thumb_key, mime_type, ext, size_bytes, visibility, scan_status, blob_status, expires_at),
                    );
                    let ok = rec.visibility == VISIBILITY_PUBLIC
                        && rec.scan_status == SCAN_STATUS_PASSED
                        && rec.blob_status == BLOB_STATUS_ACTIVE
                        && !rec.expires_at.is_some_and(|e| e <= Utc::now());
                    if ok {
                        self.delivery_fence.insert_with_token(h, tok, || {
                            self.delivery_neg_cache.invalidate(key);
                            self.delivery_cache.insert(key.to_owned(), Arc::clone(&rec));
                        });
                    } else {
                        let had_cached = self.delivery_cache.remove(key).is_some()
                            || self.cloud_cache.as_ref().is_some_and(|cc| {
                                cc.get_hot_asset(key, false, &rec.object_key).is_some()
                                    || (!rec.thumb_key.is_empty()
                                        && cc.get_hot_asset(key, true, &rec.thumb_key).is_some())
                            });
                        if had_cached {
                            self.evict_local(Some(&[key]), true);
                        }
                    }
                    return Ok(rec);
                }
            }
        }
    }
    pub fn insert_delivery_fenced(&self, sk: &str, rec: Arc<DeliveryRecord>, ep: u64) -> bool {
        let key = strip_short_key_ext(sk.trim());
        let h = omi_core::db::fnv1a_64(key.as_bytes());
        self.delivery_fence.insert_at_epoch(h, ep, || {
            self.delivery_neg_cache.invalidate(key);
            self.delivery_cache.insert(key.to_owned(), rec);
        })
    }

    pub async fn update_photo(
        &self,
        pid_s: &str,
        actor: &str,
        adm: bool,
        patch: PhotoUpdatePatch,
    ) -> Res<PhotoDTO> {
        let pid = req_u(pid_s, "photo_id")?;
        let vis = patch.visibility.as_deref().map(normalize_visibility);
        let title = patch.title.as_deref().map(|s| s.trim().to_string());
        let desc = patch.description.as_deref().map(|s| s.trim().to_string());
        let want_detail = title.is_some() || desc.is_some();
        let clean_tags = patch.tags.as_deref().map(norm_tags);

        // M05: lock directly inside the atomic tx; if details live in DuckLake cold tier, release
        // the tx without mutating anything, perform a lossless no-op promotion, and retry once.
        let mut rehydrated = false;
        let sk = loop {
            let attempt: Option<String> = try_tx!(self.pool, |tx| {
                let (tx_own, tx_sk, tx_tier) = row_get!(
                    sql!(req tx, AppError::photo_not_found, UPD_SEL_LOCK_Q, pid)?;
                    Option<String>, String, String
                );
                ensure!(
                    adm || tx_own.as_deref() == Some(actor.trim()),
                    AppError::photo_forbidden()
                );
                if want_detail && tx_tier == DETAIL_TIER_COLD && !rehydrated {
                    return Ok(None);
                }
                if let Some(v) = vis {
                    sql!(
                        exec tx,
                        "UPDATE photo_routes SET visibility = $1 WHERE id = $2",
                        v,
                        pid
                    )?;
                }
                if want_detail {
                    let updated = sql!(exec tx, UPD_HOT_Q, pid, title, desc)?;
                    ensure!(
                        updated > 0,
                        AppError::conflict(
                            "PHOTO_DETAIL_NOT_HOT",
                            "photo details are not in hot tier; retry update",
                        )
                    );
                }
                if let Some(ref clean) = clean_tags {
                    replace_photo_tags_tx(&tx, pid, clean).await?;
                }
                Ok(Some(tx_sk))
            })?;
            if let Some(sk) = attempt {
                break sk;
            }
            rehydrated = true;
            rehydrate(&self.pool, pid_s, PhotoDetailPatch::default(), false).await?;
        };
        if vis.is_some() {
            self.invalidate_photos(&[sk]).await;
        }
        self.get_photo(pid_s, actor, adm).await
    }

    pub async fn move_photos_to_album(
        &self,
        ids: &[String],
        target: OptS<'_>,
        actor: &str,
        adm: bool,
    ) -> Res<usize> {
        let (pids, actor) = Self::parse_batch(ids, actor, adm)?;
        ret_if!(pids.is_empty(), Ok(0));
        let target_aid = target.map(opt_u).transpose()?.flatten();
        try_tx!(self.pool, |tx| {
            // CE-B4: Strict L5(photo_routes ORDER BY id ASC) -> L8(ALL affected albums ORDER BY id ASC).
            let rows = sql!(all tx, MOVE_PR_Q, pids, actor)?;
            ret_if!(rows.is_empty(), Ok(0));
            let owned: Vec<Uuid> = rows.iter().map(|r| r.get(0)).collect();
            let mut aff: BTreeSet<Uuid> = sql!(col tx, "SELECT DISTINCT album_id FROM album_photos WHERE photo_id = ANY($1)", owned)?.into_iter().collect();
            if let Some(aid) = target_aid {
                aff.insert(aid);
            }
            let aids: Vec<Uuid> = aff.into_iter().collect();
            if !aids.is_empty() {
                let locked: HashMap<Uuid, Uuid> = sql!(all tx, MOVE_ALB_Q, aids)?
                    .into_iter()
                    .map(|r| row_get!(r; Uuid, Uuid))
                    .collect();
                if let Some(aid) = target_aid {
                    let a_own = *locked.get(&aid).ok_or_else(AppError::album_not_found)?;
                    ensure!(
                        actor.is_none_or(|u| u == a_own)
                            && rows
                                .iter()
                                .all(|r| r.get::<_, Option<Uuid>>(1) == Some(a_own)),
                        AppError::album_forbidden()
                    );
                }
            }
            sql!(exec tx, "DELETE FROM album_photos WHERE photo_id = ANY($1)", owned)?;
            if let Some(aid) = target_aid {
                sql!(exec tx, MOVE_INS_Q, aid, owned)?;
            }
            refresh_albums_tx(&tx, &aids, None).await?;
            Ok(owned.len())
        })
    }

    pub async fn batch_update_visibility(
        &self,
        ids: &[String],
        actor: &str,
        adm: bool,
        vis: &str,
    ) -> Res<i64> {
        let (pids, actor) = Self::parse_batch(ids, actor, adm)?;
        ret_if!(pids.is_empty(), Ok(0));
        let keys: Vec<String> =
            sql!(col self.pool, BATCH_VIS_Q, normalize_visibility(vis), pids, actor)?;
        if !keys.is_empty() {
            self.invalidate_photos(&keys).await;
        }
        Ok(keys.len() as i64)
    }

    /// Strict lock DAG `L5(photo_routes) -> L6(file_blobs) -> L7(users) -> L8(albums) -> L9(tags)`.
    pub(crate) async fn delete_photos_tx(
        tx: &Tx<'_>,
        pids: &[Uuid],
        actor: Option<Uuid>,
    ) -> Res<Option<DeleteTxOutcome>> {
        ret_if!(pids.is_empty(), Ok(None));
        let pr_rows = sql!(all tx, DEL_PR_Q, pids, actor)?;
        ret_if!(pr_rows.is_empty(), Ok(None));
        let blob_ids = sort_dedup(pr_rows.iter().map(|r| r.get::<_, Uuid>(2)).collect());
        let fb_map: HashMap<Uuid, i64> = sql!(all tx, DEL_FB_Q, blob_ids)?
            .into_iter()
            .map(|r| row_get!(r; Uuid, i64))
            .collect();
        let (mut live, mut keys) = (
            Vec::with_capacity(pr_rows.len()),
            Vec::with_capacity(pr_rows.len()),
        );
        let (mut blobs, mut users): (BTreeMap<Uuid, i32>, BTreeMap<Uuid, i64>) = Default::default();
        for r in &pr_rows {
            let (id, sk, bid, uid) = row_get!(r; Uuid, String, Uuid, Option<Uuid>);
            let Some(&sz) = fb_map.get(&bid) else {
                continue;
            };
            live.push(id);
            keys.push(sk);
            *blobs.entry(bid).or_insert(0) += 1;
            if let Some(u) = uid {
                *users.entry(u).or_insert(0) += sz;
            }
        }
        ret_if!(live.is_empty(), Ok(None));
        sql!(exec tx, "UPDATE photo_routes SET is_deleted = true WHERE id = ANY($1)", live)?;
        let orphans = release_blobs_tx(tx, &blobs.into_iter().collect::<Vec<_>>()).await?;
        let (u_ids, refunds): (Vec<Uuid>, Vec<i64>) =
            users.into_iter().filter(|(_, r)| *r > 0).unzip();
        if !u_ids.is_empty() {
            lock_asc(tx, LockTable::Users, &u_ids).await?;
            sql!(exec tx, REFUND_Q, u_ids, refunds)?;
        }
        let aids: Vec<Uuid> = sql!(col tx, DEL_ALB_Q, live)?;
        if !aids.is_empty() {
            lock_asc(tx, LockTable::Albums, &aids).await?;
            refresh_albums_tx(tx, &aids, None).await?;
        }
        sql!(exec tx, "DELETE FROM shareables WHERE target_type = 'photo' AND target_id = ANY($1)", live)?;
        sql!(exec tx, "DELETE FROM likes WHERE target_type = 'photo' AND target_id = ANY($1)", live)?;
        dec_tags_tx(tx, &sql!(col tx, DEL_TAGS_MANY_Q, live)?).await?;
        Ok(Some(DeleteTxOutcome {
            count: live.len(),
            keys,
            orphans,
        }))
    }

    pub async fn delete_photos(&self, ids: &[String], actor: &str, adm: bool) -> Res<usize> {
        let (pids, actor) = Self::parse_batch(ids, actor, adm)?;
        ret_if!(pids.is_empty(), Ok(0));
        let Some(out) = try_tx!(self.pool, |tx| {
            let Some(out) = Self::delete_photos_tx(&tx, &pids, actor).await? else {
                return Ok(None);
            };
            // D5-01: enqueue orphan GC jobs atomically inside the delete tx.
            enqueue_orphans_tx(self.queue.as_deref(), &tx, &out.orphans).await?;
            Ok(Some(out))
        })?
        else {
            return Ok(0);
        };
        self.invalidate_photos(&out.keys).await;
        Ok(out.count)
    }

    pub async fn hard_delete_photos(&self, ids: &[String], actor: &str, adm: bool) -> Res<usize> {
        let clean = dedup_clean_ids(ids);
        ret_if!(clean.is_empty(), Ok(0));
        let _ = self.delete_photos(&clean, actor, adm).await?;
        let (pids, actor) = Self::parse_batch(&clean, actor, adm)?;
        ret_if!(pids.is_empty(), Ok(0));
        let (count, keys, purged) = try_tx!(self.pool, |tx| {
            let rows = sql!(all tx, HDEL_SEL_Q, pids, actor)?;
            ret_if!(rows.is_empty(), Ok((0, vec![], vec![])));
            let (tpids, keys): (Vec<Uuid>, Vec<String>) =
                rows.iter().map(|r| row_get!(r; Uuid, String)).unzip();
            let cand = sort_dedup(rows.iter().map(|r| r.get::<_, Uuid>(2)).collect());
            sql!(exec tx, HDEL_PR_Q, tpids)?;
            let br = sql!(all tx, HDEL_FB_Q, cand)?;
            let oids: Vec<Uuid> = br.iter().map(|r| r.get(0)).collect();
            if !oids.is_empty() {
                sql!(exec tx, MARK_ORPH_Q, oids)?;
            }
            let mut purged = Vec::with_capacity(br.len());
            for r in br {
                let (bid, sid, obj, th) = row_get!(r; Uuid, String, String, String);
                let lease = match Uuid::parse_str(sid.trim()).ok() {
                    Some(sid_u) => acquire_gc_lease(&tx, sid_u, bid, &obj).await?,
                    None => None,
                };
                purged.push((bid, sid, obj, th, lease));
            }
            Ok((tpids.len(), keys, purged))
        })?;
        for (bid, sid, obj, th, lease) in purged {
            purge_orphan(
                &self.pool,
                self.storage_factory.as_deref(),
                bid,
                (&sid, &obj, &th),
                false,
                lease,
            )
            .await
            .ok();
        }
        if !keys.is_empty() {
            self.invalidate_photos(&keys).await;
        }
        Ok(count)
    }

    pub async fn delete_all_user_photos(&self, uid: &str) -> Res<usize> {
        const CHUNK: &str = "SELECT id::text FROM photo_routes WHERE user_id = $1 AND is_deleted = false ORDER BY id ASC LIMIT 500";
        let u = req_u(uid, "user_id")?;
        let mut total = 0usize;
        loop {
            let batch: Vec<String> = sql!(col self.pool, CHUNK, u)?;
            if batch.is_empty() {
                break;
            }
            let deleted = self.delete_photos(&batch, uid, true).await?;
            total += deleted;
            if batch.len() < 500 || deleted == 0 {
                break;
            }
        }
        Ok(total)
    }
    pub async fn cleanup_expired_photos(&self, limit: i64) -> Res<usize> {
        self.delete_photos(
            &sql!(col self.pool, EXPIRED_Q, clamp_lim(limit, 500, 5000))?,
            "",
            true,
        )
        .await
    }

    pub fn verify_private_url(&self, sk: &str, exp: i64, sig: &str) -> Res {
        self.require_signer(true)?
            .verify_private_url(strip_short_key_ext(sk.trim()), exp, sig, Utc::now())
            .map_err(map_sig_err)
    }
    pub async fn generate_cloud_url(
        &self,
        sk: &str,
        ext: &str,
        query: &str,
        ttl: Duration,
    ) -> Res<String> {
        let s = self.require_signer(false)?;
        let secs = if ttl.num_seconds() > 0 {
            ttl.num_seconds()
        } else {
            3600
        };
        let (key, ce) = (
            strip_short_key_ext(sk.trim()),
            ext.trim().trim_start_matches('.'),
        );
        let (exp, sig) = s.sign_cloud_process(key, query, Utc::now() + Duration::seconds(secs));
        let base = media_base_url(&self.settings, &self.media_url, &self.site_url).await;
        Ok(format!(
            "{base}/i/{key}{}{ce}?{query}{}exp={exp}&sig={sig}",
            str_if(!ce.is_empty(), "."),
            str_if(!query.is_empty(), "&")
        ))
    }
    pub fn verify_cloud_url(&self, sk: &str, query: &str, exp: i64, sig: &str) -> Res {
        self.require_signer(true)?
            .verify_cloud_process(strip_short_key_ext(sk.trim()), query, exp, sig, Utc::now())
            .map_err(map_sig_err)
    }

    async fn reload_tags(&self, pid_s: &str) -> Res<Vec<String>> {
        Ok(load_photo_tags(&self.pool, &[pid_s.into()])
            .await?
            .remove(pid_s)
            .unwrap_or_default())
    }
    pub async fn add_tags(
        &self,
        pid_s: &str,
        actor: &str,
        adm: bool,
        tags: &[String],
    ) -> Res<Vec<String>> {
        let pid = req_u(pid_s, "photo_id")?;
        owner_photo(&self.pool, pid, actor, adm).await?;
        let clean = norm_tags(tags);
        if !clean.is_empty() {
            try_tx!(self.pool, |tx| upsert_photo_tags_tx(&tx, pid, &clean).await)?;
        }
        self.reload_tags(pid_s).await
    }
    pub async fn remove_tag(
        &self,
        pid_s: &str,
        actor: &str,
        adm: bool,
        tag: &str,
    ) -> Res<Vec<String>> {
        let pid = req_u(pid_s, "photo_id")?;
        owner_photo(&self.pool, pid, actor, adm).await?;
        let t = tag.trim();
        if !t.is_empty() {
            try_tx!(self.pool, |tx| dec_tags_tx(
                &tx,
                &sql!(col tx, RM_TAG_Q, pid, t)?
            )
            .await)?;
        }
        self.reload_tags(pid_s).await
    }

    async fn load_cached_stats(&self) -> Res<Arc<CachedStats>> {
        self.stats_cache
            .get_or_load(false, || async {
                let r = sql!(one self.pool, STATS_Q)?;
                let tb: i64 = r.get(4);
                let stats = from_row!(PublicStats, &r, 0; total_photos, public_photos, total_users, total_albums; total_bytes: tb, total_storage_bytes: tb, today_uploads: r.get(5));
                let raw = serde_json::to_vec(&ApiSuccessEnvelope::ok(stats.clone()))
                    .map_err(json_err)?;
                let etag: Arc<str> = format!("\"{}\"", hex::encode(&Sha256::digest(&raw)[..8])).into();
                Ok(CachedStats {
                    stats,
                    json: Bytes::from(raw),
                    etag,
                })
            })
            .await
    }
    pub async fn public_stats(&self) -> Res<PublicStats> {
        Ok(self.load_cached_stats().await?.stats.clone())
    }
    /// Returns the cached `ApiSuccessEnvelope<PublicStats>` JSON payload and quoted ETag (30s TTL).
    pub async fn public_stats_json(&self) -> Res<(Bytes, Arc<str>)> {
        let c = self.load_cached_stats().await?;
        Ok((c.json.clone(), Arc::clone(&c.etag)))
    }
    pub async fn admin_list_photos(&self, f: AdminPhotoFilter) -> Page<AdminPhotoItem> {
        let mut p = SqlParams::new();
        p.push_raw("pr.is_deleted = false");
        push_opt_u(&mut p, &f.user_id, "pr.user_id")?;
        let qc = ["pd.title", "pd.original_name", "pr.short_key", "u.username"];
        let (ej, ec) = (
            " LEFT JOIN users u ON u.id = pr.user_id LEFT JOIN storages s ON s.id = fb.storage_id",
            ", COALESCE(u.username, ''), COALESCE(s.name, '')",
        );
        let flt = (
            &*f.storage_id,
            &*f.visibility,
            &*f.scan_status,
            &*f.query,
            qc.as_slice(),
        );
        let map = |photo, r: &Row| AdminPhotoItem {
            photo,
            username: r.get(28),
            storage_name: r.get(29),
        };
        self.list_paged(
            &mut p,
            flt,
            (ej, ec, &f.sort_by, &f.sort_dir),
            (f.page, f.per_page),
            map,
            |x| &mut x.photo,
        )
        .await
    }
    pub async fn admin_update_scan_status(&self, photo_id: &str, status: &str) -> Res {
        let norm = status.trim().to_ascii_lowercase();
        ensure!(
            matches!(
                norm.as_str(),
                SCAN_STATUS_PENDING
                    | SCAN_STATUS_PASSED
                    | SCAN_STATUS_SUSPECT
                    | SCAN_STATUS_BLOCKED
            ),
            verr(format!("invalid scan_status {status:?}"))
        );
        let (pid, needs_v, now) = (
            req_u(photo_id, "photo_id")?,
            matches!(norm.as_str(), SCAN_STATUS_SUSPECT | SCAN_STATUS_BLOCKED),
            Utc::now(),
        );
        if needs_v {
            tiering::ensure_months(&self.pool, now, &["violations_hot"]).await?;
        }
        let sk: String = try_tx!(self.pool, |tx| {
            let (sk, owner) = row_get!(sql!(req tx, AppError::photo_not_found, SCAN_UPD_Q, norm, pid)?; String, Option<Uuid>);
            if needs_v {
                sql!(exec tx, SCAN_VIOL_Q, pid, owner, now)?;
            }
            Ok(sk)
        })?;
        self.invalidate_photos(&[sk]).await;
        Ok(())
    }
}

#[async_trait]
impl PhotoCleaner for PhotoService {
    async fn delete_photos(&self, ids: &[String], actor: &str, is_admin: bool) -> Res<usize> {
        PhotoService::delete_photos(self, ids, actor, is_admin).await
    }
}

async fn replace_photo_tags_tx(tx: &Tx<'_>, pid: Uuid, clean: &[String]) -> Res {
    let mut sorted = clean.to_vec();
    sorted.sort();
    if !sorted.is_empty() {
        sql!(exec tx, INS_TAGS_Q, sorted)?;
    }
    let old: Vec<Uuid> = sql!(col tx, DEL_TAGS_ONE_Q, pid)?;
    if old.is_empty() && sorted.is_empty() {
        return Ok(());
    }
    let rows = sql!(all tx, LK_REPL_TAGS_Q, old, sorted)?;
    apply_dec_tags_unlocked_tx(tx, &old).await?;
    let new_tids: Vec<Uuid> = rows
        .into_iter()
        .filter_map(|r| {
            let (id, is_new): (Uuid, bool) = (r.get(0), r.get(1));
            is_new.then_some(id)
        })
        .collect();
    if !new_tids.is_empty() {
        sql!(exec tx, LINK_TAGS_Q, new_tids, pid)?;
    }
    Ok(())
}
async fn upsert_photo_tags_tx(tx: &Tx<'_>, pid: Uuid, clean: &[String]) -> Res {
    ret_if!(clean.is_empty(), Ok(()));
    let mut sorted = clean.to_vec();
    sorted.sort();
    sql!(exec tx, INS_TAGS_Q, sorted)?;
    let tids: Vec<Uuid> = sql!(col tx, LK_TAGS_Q, sorted)?;
    if !tids.is_empty() {
        sql!(exec tx, LINK_TAGS_Q, tids, pid)?;
    }
    Ok(())
}
fn norm_tags(tags: &[String]) -> Vec<String> {
    let mut seen = HashSet::new();
    tags.iter()
        .map(|r| r.trim().chars().take(64).collect::<String>())
        .filter(|c| !c.is_empty() && seen.insert(c.to_ascii_lowercase()))
        .collect()
}
fn map_sig_err(err: CryptoError) -> AppError {
    match err {
        CryptoError::UrlExpired => AppError::url_expired("signed URL has expired"),
        _ => AppError::invalid_signature("invalid URL signature"),
    }
}
