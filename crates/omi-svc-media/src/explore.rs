use omi_core::config::SnapCache;
use omi_core::db::clamp_page;
use omi_core::model::AlbumDetailResult;

use crate::common::*;

sql_consts!(
    LIKES_BATCH_Q = "SELECT target_id::text, COUNT(*), COALESCE(BOOL_OR(user_id = $3), false) FROM likes WHERE target_type = $1 AND target_id = ANY($2) GROUP BY target_id",
    PROFILE_USR_Q = "SELECT id::text, username, nickname, bio, avatar_key, background_key, created_at FROM users WHERE username = $1 AND status = 1",
    LIKE_PHOTO_Q = "SELECT EXISTS(SELECT 1 FROM photo_routes pr WHERE pr.id = $1 AND pr.is_deleted = false AND (pr.user_id = $2 OR (pr.visibility = 'public' AND pr.scan_status = 'passed' AND (pr.expires_at IS NULL OR pr.expires_at > now()))))",
    LIKE_ALBUM_Q = "SELECT EXISTS(SELECT 1 FROM albums a WHERE a.id = $1 AND (a.user_id = $2 OR (a.is_public = true AND a.password_hash IS NULL)))",
    LIKE_SHARE_Q = "SELECT EXISTS(SELECT 1 FROM shares s WHERE s.id = $1 AND (s.user_id = $2 OR (s.expires_at IS NULL OR s.expires_at > now())))",
    LIKE_ADD_Q = "WITH m AS (INSERT INTO likes (user_id, target_type, target_id) VALUES ($1,$2,$3) ON CONFLICT DO NOTHING RETURNING 1) SELECT (SELECT COUNT(*) FROM likes WHERE target_type = $2 AND target_id = $3) + (SELECT COUNT(*) FROM m)",
    LIKE_DEL_Q = "WITH m AS (DELETE FROM likes WHERE user_id = $1 AND target_type = $2 AND target_id = $3 RETURNING 1) SELECT GREATEST(0, (SELECT COUNT(*) FROM likes WHERE target_type = $2 AND target_id = $3) - (SELECT COUNT(*) FROM m))",
    LIKE_TRY_DEL_Q = "WITH m AS (DELETE FROM likes WHERE user_id = $1 AND target_type = $2 AND target_id = $3 RETURNING 1) SELECT EXISTS(SELECT 1 FROM m), GREATEST(0, (SELECT COUNT(*) FROM likes WHERE target_type = $2 AND target_id = $3) - (SELECT COUNT(*) FROM m))",
);

pub_dto! {
    #[derive(PartialEq)]
    pub struct ExplorePhotoItem {
        #[serde(flatten)] pub photo: PhotoDTO,
        #[serde(default, skip_serializing_if = "String::is_empty")] pub username: String,
        #[serde(default, skip_serializing_if = "String::is_empty")] pub nickname: String,
        #[serde(default, skip_serializing_if = "String::is_empty")] pub avatar_url: String,
        pub likes_count: i64, pub liked: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")] pub owner: Option<PublicUserSummary>,
    }
    #[derive(PartialEq, Eq)] pub struct PopularTag { pub id: String, pub name: String, pub usage_count: i64 }
    #[derive(PartialEq, Eq)]
    pub struct ActiveAuthorItem {
        pub id: String,
        pub username: String,
        pub nickname: String,
        #[serde(default, skip_serializing_if = "String::is_empty")] pub avatar_url: String,
        #[serde(default, skip_serializing_if = "String::is_empty")] pub bio: String,
        pub photo_count: i64,
        pub likes_count: i64,
    }
    #[derive(PartialEq, Eq)] pub struct PublicProfileUser { pub id: String, pub username: String, pub nickname: String, pub bio: String, pub avatar_key: String, pub background_key: String, pub created_at: Ts }
    #[derive(Default, PartialEq, Eq)] pub struct PublicProfileStats { pub public_photos: i64, pub public_albums: i64, pub total_likes: i64 }
    #[derive(PartialEq)]
    pub struct UserPublicProfile {
        pub id: String, pub username: String, pub nickname: String, pub bio: String,
        #[serde(default, skip_serializing_if = "String::is_empty")] pub avatar_url: String,
        #[serde(default, skip_serializing_if = "String::is_empty")] pub background_url: String,
        pub photo_count: i64, pub album_count: i64, pub created_at: Ts,
        pub user: PublicProfileUser, pub stats: PublicProfileStats,
        pub photos: Vec<ExplorePhotoItem>, pub photos_total: i64, pub albums: Vec<Album>, pub albums_total: i64,
    }
}
priv_struct! {
    #[derive(Clone)] pub struct ExploreService {
        pool: PgPool, settings: OptSt, url_signer: Option<URLSigner>, site_url: String, media_url: String,
        tags_cache: Arc<SnapCache<Vec<PopularTag>>>,
        popular_cache: Cache<(i64, i64, String), Arc<(Vec<ExplorePhotoItem>, i64)>>,
    }
}
impl_opaque_debug!(ExploreService, site_url);

fn parse_like_ids(uid: &str, tt: &str, tid: &str) -> Res<(Uuid, Uuid)> {
    chk(
        matches!(tt, "photo" | "album" | "share"),
        "invalid like target_type",
    )?;
    Ok((req_u(uid, "user_id")?, req_u(tid, "target_id")?))
}

impl ExploreService {
    pub fn new(
        pool: PgPool,
        settings: OptSt,
        url_signer: Option<URLSigner>,
        site_url: impl Into<String>,
    ) -> Self {
        Self {
            pool,
            settings,
            url_signer,
            site_url: trim_url(site_url),
            media_url: String::new(),
            tags_cache: Arc::new(SnapCache::new(StdDuration::from_secs(60))),
            popular_cache: ttl_cache_k(64, 30),
        }
    }

    pub fn with_media_url(mut self, url: impl Into<String>) -> Self {
        self.media_url = trim_url(url);
        self
    }

    async fn load_likes(
        &self,
        tt: &str,
        vid: &str,
        tids: &[String],
    ) -> HashMap<String, (i64, bool)> {
        let Ok(uu) = req_us(tids, "target_id") else {
            return HashMap::new();
        };
        ret_if!(uu.is_empty(), HashMap::new());
        let vid_u = Uuid::parse_str(vid.trim()).ok();
        sql!(all self.pool, LIKES_BATCH_Q, tt, uu, vid_u)
            .unwrap_or_default()
            .into_iter()
            .map(|r| (r.get(0), row_get!(r, 1; i64, bool)))
            .collect()
    }
    async fn attach_likes(&self, vid: &str, items: &mut [ExplorePhotoItem], keep: bool) {
        ret_if!(items.is_empty() || (keep && vid.trim().is_empty()));
        let ids: Vec<_> = items.iter().map(|it| it.photo.id.clone()).collect();
        let map = self.load_likes("photo", vid, &ids).await;
        for it in items {
            let (cnt, lk) = map.get(&it.photo.id).copied().unwrap_or((0, false));
            it.liked = lk;
            if !keep {
                it.likes_count = cnt;
            }
        }
    }
    async fn ensure_enabled(&self, vid: &str, scope: &str) -> Res {
        let key = if scope == "profile" {
            "profile_visibility"
        } else {
            "explore_visibility"
        };
        if let Some(mode) = s_str(&self.settings, "auth", key).await {
            match mode.trim().to_ascii_lowercase().as_str() {
                "off" | "disabled" => {
                    return Err(AppError::forbidden(
                        "EXPLORE_DISABLED",
                        "this section is disabled by site policy",
                    ));
                }
                "auth_only" | "authenticated" => {
                    ensure!(
                        !vid.trim().is_empty(),
                        AppError::unauthorized(
                            "AUTH_REQUIRED",
                            "please sign in to view this section"
                        )
                    );
                    return Ok(());
                }
                "public" => return Ok(()),
                _ => {}
            }
        }
        ensure!(
            s_bool(&self.settings, "auth", "allow_public_explore", true).await,
            AppError::forbidden("EXPLORE_DISABLED", "public explore gallery is disabled")
        );
        Ok(())
    }

    pub async fn list_photos(
        &self,
        vid: &str,
        pg: i64,
        pp: i64,
        tag: &str,
        q: &str,
        sort: &str,
    ) -> Page<ExplorePhotoItem> {
        self.ensure_enabled(vid, "explore").await?;
        let pop = matches!(
            sort.trim().to_ascii_lowercase().as_str(),
            "popular" | "likes"
        );
        let base = media_base_url(&self.settings, &self.media_url, &self.site_url).await;
        let cache_key = if pop
            && vid.trim().is_empty()
            && tag.trim().is_empty()
            && q.trim().is_empty()
            && (1..=5).contains(&pg.max(1))
        {
            let (cp, cpp) = clamp_page(pg, pp, 24, 100);
            let k = (cp, cpp, base.clone());
            if let Some(hit) = self.popular_cache.get(&k) {
                return Ok((*hit).clone());
            }
            Some(k)
        } else {
            None
        };
        let mut p = SqlParams::new();
        p.push_raw(STRICT_PUBLIC_PHOTO_FILTER);
        push_tag_filter(&mut p, tag);
        let has_q = !q.trim().is_empty();
        push_ilike(
            &mut p,
            q,
            &["pd.title", "pd.original_name", "pd.description"],
        );
        let (ord, lcol, extra) = if pop {
            (
                "COALESCE(lc.cnt, 0) DESC, pr.created_at DESC",
                "COALESCE(lc.cnt, 0)::bigint AS likes_count",
                " LEFT JOIN users u ON u.id = pr.user_id LEFT JOIN (SELECT target_id, COUNT(*)::bigint AS cnt FROM likes WHERE target_type = 'photo' GROUP BY target_id) lc ON lc.target_id = pr.id",
            )
        } else {
            (
                "pr.created_at DESC",
                "0::bigint AS likes_count",
                " LEFT JOIN users u ON u.id = pr.user_id",
            )
        };
        let fw = photo_from(has_q, extra, &p);
        let cols = format!(
            "{PHOTO_LIST_COLS}, {lcol}, COALESCE(u.username, ''), COALESCE(u.nickname, ''), COALESCE(u.avatar_key, '')"
        );
        let wrap = |photo: PhotoDTO, r: &Row| {
            let (lc, un, nk, av) = row_get!(r, 28; i64, String, String, String);
            let (username, nickname, avatar_url, owner) = if !un.is_empty() {
                let (c, au) =
                    owner_summary(&base, photo.user_id.as_deref().unwrap_or(""), &un, &nk, &av);
                (un, nk, au, Some(c))
            } else {
                Default::default()
            };
            ExplorePhotoItem {
                photo,
                username,
                nickname,
                avatar_url,
                likes_count: lc,
                liked: false,
                owner,
            }
        };
        let (mut items, tot) = paged_photos(
            (&self.pool, &base, None, true),
            (&fw, &cols, ord),
            &mut p,
            (pg, pp, 24),
            (false, true),
            wrap,
            |x| &mut x.photo,
        )
        .await?;
        self.attach_likes(vid, &mut items, pop).await;
        if let Some(k) = cache_key {
            self.popular_cache.insert(k, Arc::new((items.clone(), tot)));
        }
        Ok((items, tot))
    }

    pub async fn list_albums(&self, vid: &str, pg: i64, pp: i64, q: &str) -> Page<Album> {
        self.ensure_enabled(vid, "explore").await?;
        let mut p = SqlParams::new();
        p.push_raw("a.is_public = true AND a.password_hash IS NULL");
        push_ilike(&mut p, q, &["a.name", "a.intro"]);
        let (base, from) = (
            media_base_url(&self.settings, &self.media_url, &self.site_url).await,
            format!(
                "albums a JOIN users u ON u.id = a.user_id{}",
                album_cover_join(true, true)
            ),
        );
        let (mut items, tot) =
            paged_albums(&self.pool, &base, &from, true, &mut p, (pg, pp)).await?;
        if !items.is_empty() {
            let ids: Vec<_> = items.iter().map(|a| a.id.clone()).collect();
            let map = self.load_likes("album", vid, &ids).await;
            for al in &mut items {
                (al.likes_count, al.liked) = map.get(&al.id).copied().unwrap_or((0, false));
            }
        }
        Ok((items, tot))
    }

    pub async fn get_album_detail(
        &self,
        aid: &str,
        vid: &str,
        adm: bool,
        unlock: bool,
        pg: i64,
        pp: i64,
    ) -> Res<AlbumDetailResult> {
        self.album_detail_inner(aid, vid, adm, Some(unlock), &[], (pg, pp))
            .await
    }
    /// CE-S1: Fetches album detail with atomic same-row unlock token verification.
    pub async fn get_album_detail_with_unlocks(
        &self,
        aid: &str,
        vid: &str,
        adm: bool,
        keys: &[String],
        pg: i64,
        pp: i64,
    ) -> Res<AlbumDetailResult> {
        self.album_detail_inner(aid, vid, adm, None, keys, (pg, pp))
            .await
    }

    async fn album_detail_inner(
        &self,
        aid_s: &str,
        vid: &str,
        adm: bool,
        exp_u: Option<bool>,
        keys: &[String],
        pg: (i64, i64),
    ) -> Res<AlbumDetailResult> {
        if !adm {
            self.ensure_enabled(vid, "explore").await?;
        }
        let (aid, vid_u) = (req_u(aid_s, "album_id")?, Uuid::parse_str(vid.trim()).ok());
        let q = format!(
            "SELECT a.id::text, a.user_id::text, a.name, a.intro, a.cover_photo_id::text, a.is_public, (a.password_hash IS NOT NULL AND a.password_hash <> ''), a.photo_count, a.created_at, a.updated_at, COALESCE(pr.short_key, ''), COALESCE(pr.visibility, 'public'), COALESCE(fb.ext, ''), fb.thumbhash, u.username, u.nickname, u.avatar_key, {}, a.password_hash FROM albums a JOIN users u ON u.id = a.user_id{} WHERE a.id = $1",
            like_cols("album", "a.id"),
            album_cover_join(false, true)
        );
        let r = sql!(req self.pool, AppError::album_not_found, &q, aid, vid_u)?;
        let base = media_base_url(&self.settings, &self.media_url, &self.site_url).await;
        let mut al = album_base(&r);
        let (ck, cv, ce, ct, un, nk, av, lc, lk, pw_h) = row_get!(r, 10; String, String, String, Option<Vec<u8>>, String, String, String, i64, bool, Option<String>);
        let o = owner_summary(&base, &al.user_id, &un, &nk, &av).0;
        set_album_owner(&mut al, o);
        let is_own = !vid.is_empty() && vid == al.user_id;
        ensure!(al.is_public || is_own || adm, AppError::album_forbidden());
        (al.likes_count, al.liked) = (lc, lk);
        let unlocked = exp_u.unwrap_or_else(|| matches_unlock(keys, &al.id, pw_h.as_deref()));
        if al.has_password && !is_own && !adm && !unlocked {
            al.cover_photo_id = None;
            return Ok(AlbumDetailResult::locked(Some(al), lc, lk));
        }
        let sn = self.url_signer.as_ref();
        apply_cover(&base, sn, &mut al, (&ck, &cv, &ce, ct.as_deref()));
        let (photos, tot) =
            list_album_photos((&self.pool, &base, sn, !is_own && !adm), aid_s, pg).await?;
        Ok(AlbumDetailResult::unlocked(Some(al), photos, tot, lc, lk))
    }

    pub async fn popular_tags(&self, vid: &str, lim: i64) -> Res<Vec<PopularTag>> {
        self.ensure_enabled(vid, "explore").await?;
        let take = clamp_lim(lim, 30, 100) as usize;
        self.tags_cache
            .with_or_load(
                false,
                || async {
                    let q = format!(
                        "SELECT t.id::text, t.name, COUNT(DISTINCT pr.id) AS visible_count FROM tags t JOIN taggables tg ON tg.tag_id = t.id AND tg.target_type = 'photo' JOIN photo_routes pr ON pr.id = tg.target_id WHERE {STRICT_PUBLIC_PHOTO_FILTER} GROUP BY t.id, t.name HAVING COUNT(DISTINCT pr.id) > 0 ORDER BY visible_count DESC, t.name ASC LIMIT 100"
                    );
                    sql!(map self.pool, |r| from_row!(PopularTag, r, 0; id, name, usage_count), &q)
                },
                |all| all.iter().take(take).cloned().collect(),
            )
            .await
    }

    pub async fn active_authors(&self, vid: &str, lim: i64) -> Res<Vec<ActiveAuthorItem>> {
        self.ensure_enabled(vid, "explore").await?;
        self.ensure_enabled(vid, "profile").await?;
        let take = clamp_lim(lim, 8, 24);
        let base = media_base_url(&self.settings, &self.media_url, &self.site_url).await;
        let q = format!(
            "SELECT u.id::text, u.username, COALESCE(u.nickname, ''), COALESCE(u.avatar_key, ''), COALESCE(u.bio, ''), COUNT(DISTINCT pr.id)::bigint AS photo_count, COALESCE(SUM(lc.cnt), 0)::bigint AS likes_count FROM users u JOIN photo_routes pr ON pr.user_id = u.id LEFT JOIN (SELECT target_id, COUNT(*)::bigint AS cnt FROM likes WHERE target_type = 'photo' GROUP BY target_id) lc ON lc.target_id = pr.id WHERE u.status = 1 AND {STRICT_PUBLIC_PHOTO_FILTER} GROUP BY u.id, u.username, u.nickname, u.avatar_key, u.bio HAVING COUNT(DISTINCT pr.id) > 0 ORDER BY photo_count DESC, likes_count DESC, u.username ASC LIMIT $1"
        );
        let rows = sql!(all self.pool, &q, take)?;
        Ok(rows
            .into_iter()
            .map(|r| {
                let (id, username, nickname, avatar_key, bio, photo_count, likes_count) =
                    row_get!(r, 0; String, String, String, String, String, i64, i64);
                let (_, avatar_url) = owner_summary(&base, &id, &username, &nickname, &avatar_key);
                ActiveAuthorItem {
                    id,
                    username,
                    nickname,
                    avatar_url,
                    bio,
                    photo_count,
                    likes_count,
                }
            })
            .collect())
    }

    pub async fn get_user_public_profile(
        &self,
        un: &str,
        vid: &str,
        pg: i64,
        pp: i64,
    ) -> Res<UserPublicProfile> {
        self.ensure_enabled(vid, "profile").await?;
        let (pg, pp) = clamp_page(pg, pp, 24, 100);
        let off = (pg - 1) * pp;
        let u = sql!(req_map self.pool, AppError::user_not_found, |r| from_row!(PublicProfileUser, r, 0; id, username, nickname, bio, avatar_key, background_key, created_at), PROFILE_USR_Q, un.trim())?;
        let (uid, base) = (
            req_u(&u.id, "user_id")?,
            media_base_url(&self.settings, &self.media_url, &self.site_url).await,
        );
        let ((card, av_u), bg_u) = (
            owner_summary(&base, &u.id, &u.username, &u.nickname, &u.avatar_key),
            opt_url(&base, &u.background_key),
        );
        let st_q = format!(
            "SELECT (SELECT COUNT(*) FROM photo_routes pr WHERE pr.user_id = $1 AND {STRICT_PUBLIC_PHOTO_FILTER}), (SELECT COUNT(*) FROM albums a WHERE a.user_id = $1 AND a.is_public = true AND a.password_hash IS NULL), (SELECT COUNT(*) FROM likes l JOIN photo_routes pr ON l.target_type = 'photo' AND l.target_id = pr.id WHERE pr.user_id = $1 AND {STRICT_PUBLIC_PHOTO_FILTER})"
        );
        let p_q = format!(
            "SELECT {PHOTO_LIST_COLS} FROM {PHOTO_JOIN} WHERE pr.user_id = $1 AND {STRICT_PUBLIC_PHOTO_FILTER} ORDER BY pr.created_at DESC LIMIT $2 OFFSET $3"
        );
        let a_q = format!(
            "SELECT {ALBUM_BASE_COLS} FROM albums a{} WHERE a.user_id = $1 AND a.is_public = true AND a.password_hash IS NULL ORDER BY a.created_at DESC LIMIT 50",
            album_cover_join(true, true)
        );
        let st_fut = async {
            Ok(sql!(one self.pool, &st_q, uid).map(|r| from_row!(PublicProfileStats, &r, 0; public_photos, public_albums, total_likes)).unwrap_or_default())
        };
        let (u_a, p_a): (SqlArgs<'_>, SqlArgs<'_>) = (&[&uid], &[&uid, &pp, &off]);
        let (st, p_rows, a_rows) = tokio::try_join!(
            st_fut,
            self.pool.q_all(&p_q, p_a),
            self.pool.q_all(&a_q, u_a)
        )?;
        let mut photos = scan_hydrate(
            (&self.pool, &base, None, true),
            &p_rows,
            false,
            |photo, _| ExplorePhotoItem {
                photo,
                username: u.username.clone(),
                nickname: u.nickname.clone(),
                avatar_url: av_u.clone(),
                likes_count: 0,
                liked: false,
                owner: Some(card.clone()),
            },
            |x| &mut x.photo,
        )
        .await;
        self.attach_likes(vid, &mut photos, false).await;
        let albums = a_rows
            .iter()
            .map(|r| {
                let mut al = scan_album(r, &base, None, (false, false));
                set_album_owner(&mut al, card.clone());
                al
            })
            .collect();
        Ok(UserPublicProfile {
            id: u.id.clone(),
            username: u.username.clone(),
            nickname: u.nickname.clone(),
            bio: u.bio.clone(),
            avatar_url: av_u,
            background_url: bg_u,
            photo_count: st.public_photos,
            album_count: st.public_albums,
            created_at: u.created_at,
            user: u,
            photos_total: st.public_photos,
            albums_total: st.public_albums,
            stats: st,
            photos,
            albums,
        })
    }

    pub async fn set_like(&self, uid: &str, tt: &str, tid_s: &str, like: bool) -> Res<(i64, bool)> {
        let ((uid, tid), c) = (parse_like_ids(uid, tt, tid_s)?, self.pool.get().await?);
        if like {
            let (chk_q, nf): (&str, ErrFn) = match tt {
                "photo" => (LIKE_PHOTO_Q, AppError::photo_not_found),
                "album" => (LIKE_ALBUM_Q, AppError::album_not_found),
                _ => (LIKE_SHARE_Q, AppError::share_not_found),
            };
            ensure!(sql!(val c, chk_q, tid, uid)?, nf());
        }
        let q = if like { LIKE_ADD_Q } else { LIKE_DEL_Q };
        let cnt = sql!(val c, q, uid, tt, tid).unwrap_or(0);
        if tt == "photo" {
            self.popular_cache.invalidate_all();
        }
        Ok((cnt, like))
    }
    pub async fn toggle_like(&self, uid: &str, tt: &str, tid_s: &str) -> Res<(i64, bool)> {
        let (uid_u, tid) = parse_like_ids(uid, tt, tid_s)?;
        let (chk_q, nf): (&str, ErrFn) = match tt {
            "photo" => (LIKE_PHOTO_Q, AppError::photo_not_found),
            "album" => (LIKE_ALBUM_Q, AppError::album_not_found),
            _ => (LIKE_SHARE_Q, AppError::share_not_found),
        };
        let res = try_tx!(self.pool, |tx| {
            xact_lock(&tx, &format!("omi:like:{uid_u}:{tt}:{tid}")).await?;
            let (deleted, cnt) = row_get!(sql!(one tx, LIKE_TRY_DEL_Q, uid_u, tt, tid)?; bool, i64);
            if deleted {
                return Ok((cnt, false));
            }
            ensure!(sql!(val tx, chk_q, tid, uid_u)?, nf());
            let next_cnt: i64 = sql!(val tx, LIKE_ADD_Q, uid_u, tt, tid)?;
            Ok((next_cnt, true))
        })?;
        if tt == "photo" {
            self.popular_cache.invalidate_all();
        }
        Ok(res)
    }
}
