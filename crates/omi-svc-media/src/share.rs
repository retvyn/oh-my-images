use std::sync::atomic::AtomicUsize;

use omi_core::db::clamp_page;
use omi_core::model::{Share, ShareViewResult};

use crate::common::*;

sql_consts!(
    SHARE_COLS = "sh.id::text, sh.slug, sh.user_id::text, sh.title, (sh.password_hash IS NOT NULL), sh.views, sh.expires_at, sh.created_at, COALESCE(ARRAY(SELECT sb.target_id::text FROM shareables sb WHERE sb.share_id = sh.id AND sb.target_type = 'photo'), ARRAY[]::text[]), COALESCE(ARRAY(SELECT sb.target_id::text FROM shareables sb WHERE sb.share_id = sh.id AND sb.target_type = 'album'), ARRAY[]::text[])",
    SHARE_VIEW_PRED = "pr.is_deleted = false AND pr.scan_status = 'passed' AND (pr.expires_at IS NULL OR pr.expires_at > now()) AND (EXISTS (SELECT 1 FROM shareables sb WHERE sb.share_id = $1 AND sb.target_type = 'photo' AND sb.target_id = pr.id) OR EXISTS (SELECT 1 FROM shareables sb JOIN album_photos ap ON ap.album_id = sb.target_id WHERE sb.share_id = $1 AND sb.target_type = 'album' AND ap.photo_id = pr.id))",
    INS_SHARE_Q = "INSERT INTO shares (slug, user_id, title, password_hash, expires_at) VALUES ($1,$2,$3,$4,$5) RETURNING id, id::text, slug, user_id::text, title, (password_hash IS NOT NULL), views, expires_at, created_at",
    UPD_SHARE_Q = "UPDATE shares SET title = COALESCE($2, title), password_hash = CASE WHEN $3 THEN NULL ELSE COALESCE($4, password_hash) END, expires_at = CASE WHEN $5 THEN NULL ELSE COALESCE($6, expires_at) END WHERE id = $1",
    ADMIN_SHARE_COLS = "sh.id::text, sh.slug, sh.user_id::text, sh.title, (sh.password_hash IS NOT NULL), sh.views, sh.expires_at, sh.created_at, u.username, u.nickname, u.avatar_key, (SELECT COUNT(*) FROM shareables sb WHERE sb.share_id = sh.id AND sb.target_type = 'photo')::int, (SELECT COUNT(*) FROM shareables sb WHERE sb.share_id = sh.id AND sb.target_type = 'album')::int",
    FLUSH_VIEWS_Q = "UPDATE shares s SET views = s.views + v.d FROM unnest($1::uuid[], $2::bigint[]) AS v(id, d) WHERE s.id = v.id",
);

const VIEW_FLUSH_THRESHOLD: usize = 64;
const VIEW_BUF_CAP: usize = 16_384;

struct ShareViewBuffer {
    pool: PgPool,
    pending: Mutex<HashMap<Uuid, i64>>,
    total: AtomicUsize,
    scheduled: AtomicBool,
}
impl ShareViewBuffer {
    fn new(pool: PgPool) -> Self {
        Self {
            pool,
            pending: Mutex::new(HashMap::new()),
            total: AtomicUsize::new(0),
            scheduled: AtomicBool::new(false),
        }
    }
    fn record(self: &Arc<Self>, id: Uuid) -> i64 {
        let (delta, distinct) = {
            let mut g = lock_m(&self.pending);
            let e = g.entry(id).or_insert(0);
            *e += 1;
            (*e, g.len())
        };
        let tot = self.total.fetch_add(1, Ordering::Relaxed) + 1;
        if let Ok(h) = tokio::runtime::Handle::try_current() {
            if tot >= VIEW_FLUSH_THRESHOLD || distinct >= VIEW_FLUSH_THRESHOLD {
                let buf = Arc::clone(self);
                h.spawn(async move {
                    let _ = buf.flush().await;
                });
            } else if !self.scheduled.swap(true, Ordering::AcqRel) {
                let weak = Arc::downgrade(self);
                h.spawn(async move {
                    tokio::time::sleep(StdDuration::from_secs(5)).await;
                    if let Some(buf) = weak.upgrade() {
                        buf.scheduled.store(false, Ordering::Release);
                        let _ = buf.flush().await;
                    }
                });
            }
        }
        delta
    }
    fn pending_for(&self, id: Uuid) -> i64 {
        if self.total.load(Ordering::Relaxed) == 0 {
            return 0;
        }
        lock_m(&self.pending).get(&id).copied().unwrap_or(0)
    }
    fn remove(&self, id: Uuid) {
        if self.total.load(Ordering::Relaxed) == 0 {
            return;
        }
        if let Some(d) = lock_m(&self.pending).remove(&id) {
            let _ = self
                .total
                .try_update(Ordering::Relaxed, Ordering::Relaxed, |cur| {
                    Some(cur.saturating_sub(d.max(0) as usize))
                });
        }
    }
    fn apply_to_slice(&self, items: &mut [Share]) {
        if items.is_empty() || self.total.load(Ordering::Relaxed) == 0 {
            return;
        }
        let g = lock_m(&self.pending);
        if g.is_empty() {
            return;
        }
        for sh in items {
            if let Ok(id) = Uuid::parse_str(&sh.id)
                && let Some(&d) = g.get(&id)
            {
                sh.views += d;
            }
        }
    }
    async fn flush(&self) -> Res<usize> {
        let batch: BTreeMap<Uuid, i64> = {
            let mut g = lock_m(&self.pending);
            if g.is_empty() {
                self.total.store(0, Ordering::Relaxed);
                return Ok(0);
            }
            self.total.store(0, Ordering::Relaxed);
            g.drain().collect()
        };
        let n = batch.len();
        let (ids, deltas): (Vec<Uuid>, Vec<i64>) = batch.iter().map(|(&k, &v)| (k, v)).unzip();
        if let Err(err) = sql!(exec self.pool, FLUSH_VIEWS_Q, ids, deltas) {
            let mut g = lock_m(&self.pending);
            let mut restored = 0usize;
            for (k, v) in batch {
                if g.len() < VIEW_BUF_CAP || g.contains_key(&k) {
                    *g.entry(k).or_insert(0) += v;
                    restored = restored.saturating_add(v.max(0) as usize);
                }
            }
            self.total.fetch_add(restored, Ordering::Relaxed);
            return Err(err);
        }
        Ok(n)
    }
}

pub_dto! {
    #[derive(Default)]
    pub struct ShareUpsertRequest {
        #[serde(default)] pub title: String, #[serde(default)] pub password: Option<String>,
        #[serde(default)] pub clear_password: bool, #[serde(default)] pub clear_expiry: bool,
        #[serde(default)] pub expires_at: Option<Ts>, #[serde(default)] pub photo_ids: Option<Vec<String>>,
        #[serde(default)] pub album_ids: Option<Vec<String>>,
    }
}
priv_struct! {
    #[derive(Clone)] pub struct ShareService {
        pool: PgPool, settings: OptSt, url_signer: Option<URLSigner>, site_url: String, media_url: String,
        views: Arc<ShareViewBuffer>,
    }
}
impl_opaque_debug!(ShareService, site_url);

fn scan_share_base(base: &str, r: &Row, o: usize) -> Share {
    let mut sh = from_row!(Share, r, o; id, slug, user_id, title, has_password, views, expires_at, created_at;
        share_url: String::new(), username: String::new(), likes_count: 0, liked: false,
        photo_count: 0, album_count: 0, photo_ids: vec![], album_ids: vec![], owner: None, owner_username: String::new());
    sh.share_url = format!("{base}/s/{}", sh.slug);
    sh
}
fn scan_user_share(base: &str, r: &Row) -> Share {
    let mut sh = scan_share_base(base, r, 0);
    let (pids, aids) = row_get!(r, 8; Vec<String>, Vec<String>);
    (sh.photo_count, sh.album_count, sh.photo_ids, sh.album_ids) =
        (pids.len() as i32, aids.len() as i32, pids, aids);
    sh
}

async fn ins_targets_tx(
    tx: &Tx<'_>,
    (sid, oid): (Uuid, Uuid),
    (tt, sel): (&str, &str),
    ids: &[String],
    strict: bool,
) -> Res<Vec<String>> {
    let mut cand = Vec::new();
    for raw in dedup_clean_ids(ids) {
        match Uuid::parse_str(&raw) {
            Ok(u) => cand.push(u),
            Err(_) if strict => return Err(AppError::share_forbidden()),
            Err(_) => {}
        }
    }
    ret_if!(cand.is_empty(), Ok(vec![]));
    let owned: HashSet<Uuid> = sql!(col tx, sel, cand, oid)?.into_iter().collect();
    ensure!(
        !strict || owned.len() == cand.len(),
        AppError::share_forbidden()
    );
    let ord: Vec<Uuid> = cand.into_iter().filter(|u| owned.contains(u)).collect();
    if !ord.is_empty() {
        let q = "INSERT INTO shareables (share_id, target_type, target_id) SELECT $1, $2, x FROM unnest($3::uuid[]) AS x ON CONFLICT DO NOTHING";
        sql!(exec tx, q, sid, tt, ord)?;
    }
    Ok(ord.into_iter().map(|u| u.to_string()).collect())
}
async fn ins_shareables_tx(
    tx: &Tx<'_>,
    ids: (Uuid, Uuid),
    pids: &[String],
    aids: &[String],
    strict: bool,
) -> Res<(Vec<String>, Vec<String>)> {
    let pq =
        "SELECT id FROM photo_routes WHERE id = ANY($1) AND user_id = $2 AND is_deleted = false";
    let aq = "SELECT id FROM albums WHERE id = ANY($1) AND user_id = $2";
    let op = ins_targets_tx(tx, ids, ("photo", pq), pids, strict).await?;
    let oa = ins_targets_tx(tx, ids, ("album", aq), aids, strict).await?;
    chk(
        !op.is_empty() || !oa.is_empty(),
        "at least one valid owned photo or album is required",
    )?;
    Ok((op, oa))
}

impl ShareService {
    pub fn new(
        pool: PgPool,
        settings: OptSt,
        url_signer: Option<URLSigner>,
        site_url: impl Into<String>,
    ) -> Self {
        let views = Arc::new(ShareViewBuffer::new(pool.clone()));
        Self {
            pool,
            settings,
            url_signer,
            site_url: trim_url(site_url),
            media_url: String::new(),
            views,
        }
    }
    pub fn with_media_url(mut self, url: impl Into<String>) -> Self {
        self.media_url = trim_url(url);
        self
    }
    pub async fn flush_views(&self) -> Res<usize> {
        self.views.flush().await
    }
    async fn check_owner(db: &impl DbExt, sid: Uuid, u: &str, adm: bool, lk: bool) -> Res<Uuid> {
        own_id(
            db,
            "shares",
            sid,
            (u, adm, lk),
            (AppError::share_not_found, AppError::share_forbidden),
        )
        .await
    }

    pub async fn list_user_shares(&self, uid: &str, pg: i64, pp: i64, q: &str) -> Page<Share> {
        let mut p = SqlParams::new();
        p.push(|i| format!("sh.user_id = ${i}"), req_u(uid, "user_id")?);
        push_ilike(&mut p, q, &["sh.title", "sh.slug"]);
        let (base, fw) = (
            base_url(&self.settings, &self.site_url).await,
            format!("shares sh {}", p.where_sql()),
        );
        let (mut items, tot) = paged(
            &self.pool,
            (&fw, SHARE_COLS, "sh.created_at DESC"),
            &mut p,
            (pg, pp, 20),
            |r| scan_user_share(&base, r),
        )
        .await?;
        self.views.apply_to_slice(&mut items);
        Ok((items, tot))
    }

    pub async fn create_share(&self, uid_s: &str, req: ShareUpsertRequest) -> Res<Share> {
        let (uid, pids, aids) = (
            req_u(uid_s, "user_id")?,
            req.photo_ids.as_deref().unwrap_or(&[]),
            req.album_ids.as_deref().unwrap_or(&[]),
        );
        chk(
            !pids.is_empty() || !aids.is_empty(),
            "at least one photo_id or album_id is required",
        )?;
        let slug = crypto::random_alphanumeric(10)?;
        let pw_h = match req
            .password
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(pw) => Some(crypto::hash_password_async(pw.to_owned()).await?),
            None => None,
        };
        let title = str_or(&req.title, "Shared Gallery");
        let (r, op, oa) = try_tx!(self.pool, |tx| {
            let r = sql!(one tx, INS_SHARE_Q, slug, uid, title, pw_h, req.expires_at)?;
            let (op, oa) = ins_shareables_tx(&tx, (r.get(0), uid), pids, aids, false).await?;
            Ok((r, op, oa))
        })?;
        let mut sh = scan_share_base(&base_url(&self.settings, &self.site_url).await, &r, 1);
        (sh.photo_count, sh.album_count, sh.photo_ids, sh.album_ids) =
            (op.len() as i32, oa.len() as i32, op, oa);
        Ok(sh)
    }

    pub async fn get_user_share(&self, sid_s: &str, caller: &str, adm: bool) -> Res<Share> {
        let (sid, base) = (
            req_u(sid_s, "share_id")?,
            base_url(&self.settings, &self.site_url).await,
        );
        let q = format!("SELECT {SHARE_COLS} FROM shares sh WHERE sh.id = $1");
        let mut sh = sql!(req_map self.pool, AppError::share_not_found, |r| scan_user_share(&base, r), &q, sid)?;
        ensure!(adm || sh.user_id == caller, AppError::share_forbidden());
        sh.views += self.views.pending_for(sid);
        Ok(sh)
    }

    pub async fn update_share(
        &self,
        sid_s: &str,
        caller: &str,
        adm: bool,
        req: ShareUpsertRequest,
    ) -> Res<Share> {
        let sid = req_u(sid_s, "share_id")?;
        Self::check_owner(&self.pool, sid, caller, adm, false).await?;
        let title = nil_if_empty(&req.title);
        let pw_h = if !req.clear_password {
            match req
                .password
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                Some(pw) => Some(crypto::hash_password_async(pw.to_owned()).await?),
                None => None,
            }
        } else {
            None
        };
        try_tx!(self.pool, |tx| {
            // D9-13: lock shares FOR UPDATE even when only replacing shareables.
            let oid = Self::check_owner(&tx, sid, caller, adm, true).await?;
            if title.is_some()
                || req.clear_password
                || pw_h.is_some()
                || req.clear_expiry
                || req.expires_at.is_some()
            {
                sql!(exec tx, UPD_SHARE_Q, sid, title, req.clear_password, pw_h, req.clear_expiry, req.expires_at)?;
            }
            if req.photo_ids.is_some() || req.album_ids.is_some() {
                sql!(exec tx, "DELETE FROM shareables WHERE share_id = $1", sid)?;
                ins_shareables_tx(
                    &tx,
                    (sid, oid),
                    req.photo_ids.as_deref().unwrap_or(&[]),
                    req.album_ids.as_deref().unwrap_or(&[]),
                    true,
                )
                .await?;
            }
            Ok(())
        })?;
        self.get_user_share(sid_s, caller, true).await
    }

    pub async fn delete_share(&self, sid_s: &str, caller: &str, adm: bool) -> Res {
        let sid = req_u(sid_s, "share_id")?;
        try_tx!(self.pool, |tx| {
            Self::check_owner(&tx, sid, caller, adm, true).await?;
            sql!(exec tx, "DELETE FROM likes WHERE target_type = 'share' AND target_id = $1", sid)?;
            sql!(exec tx, "DELETE FROM shareables WHERE share_id = $1", sid)?;
            sql!(exec tx, "DELETE FROM shares WHERE id = $1", sid)?;
            Ok(())
        })?;
        self.views.remove(sid);
        Ok(())
    }

    async fn load_pw(&self, slug: &str) -> Res<(String, Option<String>)> {
        let q = "SELECT id::text, password_hash, expires_at FROM shares WHERE slug = $1";
        let (id, h, exp) = row_get!(sql!(req self.pool, AppError::share_not_found, q, slug.trim())?; String, Option<String>, Option<Ts>);
        ensure!(
            !exp.is_some_and(|e| e <= Utc::now()),
            AppError::share_expired()
        );
        Ok((id, h))
    }
    pub async fn verify_password(&self, slug: &str, pw: &str) -> Res<(String, bool)> {
        let (id, h) = self.load_pw(slug).await?;
        Ok((id, verify_opt_pw(h, pw).await))
    }
    /// CE-S1: Single-query password verification returning the hash prefix from the verified row.
    pub async fn verify_password_and_prefix(&self, slug: &str, pw: &str) -> Res<Option<String>> {
        Ok(verify_pw_pfx(self.load_pw(slug).await?.1, pw).await)
    }

    #[expect(clippy::too_many_arguments)]
    pub async fn view_share(
        &self,
        slug: &str,
        vid: &str,
        adm: bool,
        has_unlock: bool,
        seen: bool,
        pg: i64,
        pp: i64,
    ) -> Res<(ShareViewResult, bool)> {
        self.view_inner(slug, vid, adm, Some(has_unlock), &[], seen, (pg, pp))
            .await
    }
    /// CE-S1: Visitor share view with atomic same-row unlock key verification.
    #[expect(clippy::too_many_arguments)]
    pub async fn view_share_with_unlocks(
        &self,
        slug: &str,
        vid: &str,
        adm: bool,
        keys: &[String],
        seen: bool,
        pg: i64,
        pp: i64,
    ) -> Res<(ShareViewResult, bool)> {
        self.view_inner(slug, vid, adm, None, keys, seen, (pg, pp))
            .await
    }

    #[expect(clippy::too_many_arguments)]
    async fn view_inner(
        &self,
        slug: &str,
        vid: &str,
        adm: bool,
        exp_u: Option<bool>,
        keys: &[String],
        seen: bool,
        (pg, pp): (i64, i64),
    ) -> Res<(ShareViewResult, bool)> {
        let ((pg, pp), vid_u) = (
            clamp_page(pg, pp, 20, 100),
            Uuid::parse_str(vid.trim()).ok(),
        );
        let off = (pg - 1) * pp;
        let sel = format!(
            "SELECT sh.id, sh.id::text, sh.slug, sh.user_id::text, sh.title, (sh.password_hash IS NOT NULL AND sh.password_hash <> ''), sh.views, sh.expires_at, sh.created_at, u.id::text, u.username, u.nickname, u.avatar_key, {}, sh.password_hash FROM shares sh JOIN users u ON u.id = sh.user_id WHERE sh.slug = $1",
            like_cols("share", "sh.id")
        );
        let r = sql!(req self.pool, AppError::share_not_found, &sel, slug.trim(), vid_u)?;
        let su: Uuid = r.get(0);
        ensure!(
            !r.get::<_, Option<Ts>>(7).is_some_and(|e| e <= Utc::now()),
            AppError::share_expired()
        );
        let (base, media_base) = tokio::join!(
            base_url(&self.settings, &self.site_url),
            media_base_url(&self.settings, &self.media_url, &self.site_url),
        );
        let (uid_s, on, ok, oa, lc, lk, pw_h) =
            row_get!(r, 9; String, String, String, String, i64, bool, Option<String>);
        let owner = owner_summary(&media_base, &uid_s, &on, &ok, &oa).0;
        let mut sh = scan_share_base(&base, &r, 1);
        (
            sh.username,
            sh.owner_username,
            sh.owner,
            sh.likes_count,
            sh.liked,
        ) = (on.clone(), on, Some(owner.clone()), lc, lk);
        let is_own = !vid.is_empty() && vid == sh.user_id;
        let unlocked = exp_u.unwrap_or_else(|| matches_unlock(keys, &sh.slug, pw_h.as_deref()));
        ret_if!(
            sh.has_password && !is_own && !adm && !unlocked,
            Ok((ShareViewResult::locked(Some(sh), lc, lk), false))
        );

        let csql =
            format!("SELECT COUNT(DISTINCT pr.id) FROM photo_routes pr WHERE {SHARE_VIEW_PRED}");
        let psql = format!(
            "SELECT DISTINCT ON (pr.created_at, pr.id) {PHOTO_LIST_COLS} FROM {PHOTO_JOIN} WHERE {SHARE_VIEW_PRED} ORDER BY pr.created_at DESC, pr.id DESC LIMIT $2 OFFSET $3"
        );
        let asql = format!(
            "SELECT a.id::text, a.user_id::text, a.name, a.intro, a.cover_photo_id::text, a.is_public, (a.password_hash IS NOT NULL), a.photo_count, a.created_at, a.updated_at, COALESCE(pr.short_key, ''), COALESCE(pr.visibility, 'public'), COALESCE(fb.ext, ''), fb.thumbhash FROM shareables sb JOIN albums a ON a.id = sb.target_id{} WHERE sb.share_id = $1 AND sb.target_type = 'album' ORDER BY a.created_at DESC",
            album_cover_join(false, true)
        );
        let (su_a, p_a): (SqlArgs<'_>, SqlArgs<'_>) = (&[&su], &[&su, &pp, &off]);
        let (tot, p_rows, a_rows) = tokio::try_join!(
            self.pool.q_val::<i64>(&csql, su_a),
            self.pool.q_all(&psql, p_a),
            async { Ok(self.pool.q_all(&asql, su_a).await.unwrap_or_default()) },
        )?;
        let inc_d = if pg <= 1 && !seen {
            sh.views += self.views.record(su);
            true
        } else {
            sh.views += self.views.pending_for(su);
            false
        };
        sh.photo_count = tot as i32;
        let sn = self.url_signer.as_ref();
        let photos = scan_hydrate(
            (&self.pool, &media_base, sn, true),
            &p_rows,
            false,
            |d, _| d,
            |d| d,
        )
        .await;
        let albums: Vec<Album> = a_rows
            .iter()
            .map(|r| {
                let mut al = scan_album(r, &media_base, sn, (true, false));
                set_album_owner(&mut al, owner.clone());
                al
            })
            .collect();
        sh.album_count = albums.len() as i32;
        Ok((
            ShareViewResult::unlocked(Some(sh), photos, albums, tot, lc, lk),
            inc_d,
        ))
    }

    pub async fn resolve_share_id_by_slug(&self, slug: &str) -> Res<String> {
        sql!(req_val self.pool, AppError::share_not_found, "SELECT id::text FROM shares WHERE slug = $1", slug.trim())
    }

    pub async fn admin_list_shares(&self, q: &str, has_pw: &str, pg: i64, pp: i64) -> Page<Share> {
        let mut p = SqlParams::new();
        push_ilike(&mut p, q, &["sh.title", "sh.slug", "u.username"]);
        push_bool_null(&mut p, has_pw, "sh.password_hash");
        let (base, fw) = (
            base_url(&self.settings, &self.site_url).await,
            format!(
                "shares sh JOIN users u ON u.id = sh.user_id {}",
                p.where_sql()
            ),
        );
        let (mut items, tot) = paged(
            &self.pool,
            (&fw, ADMIN_SHARE_COLS, "sh.created_at DESC"),
            &mut p,
            (pg, pp, 20),
            |r| {
                let mut sh = scan_share_base(&base, r, 0);
                let (un, nk, av, pc, ac) = row_get!(r, 8; String, String, String, i32, i32);
                (
                    sh.username,
                    sh.owner_username,
                    sh.photo_count,
                    sh.album_count,
                ) = (un.clone(), un.clone(), pc, ac);
                sh.owner = Some(PublicUserSummary {
                    id: sh.user_id.clone(),
                    username: un,
                    nickname: nk,
                    avatar_key: av,
                    avatar_url: String::new(),
                });
                sh
            },
        )
        .await?;
        self.views.apply_to_slice(&mut items);
        Ok((items, tot))
    }
}
