use omi_core::policy::Evaluator;

use crate::common::*;

sql_consts!(
    ALB_INS_Q = "INSERT INTO albums (user_id, name, intro, is_public) VALUES ($1,$2,$3,$4) RETURNING id::text, user_id::text, name, intro, cover_photo_id::text, is_public, (password_hash IS NOT NULL), photo_count, created_at, updated_at",
    ALB_UPD_Q = "UPDATE albums SET name = COALESCE($2, name), intro = COALESCE($3, intro), is_public = COALESCE($4, is_public), cover_photo_id = CASE WHEN $5 THEN $6 ELSE cover_photo_id END, updated_at = now() WHERE id = $1",
    ADD_LK_Q = "SELECT id FROM photo_routes WHERE id = ANY($1) AND user_id = $2 AND is_deleted = false ORDER BY id ASC FOR NO KEY UPDATE",
    ADD_INS_Q = "INSERT INTO album_photos (album_id, photo_id, sort_order) SELECT $1, x, 0 FROM UNNEST($2::uuid[]) AS x ON CONFLICT DO NOTHING RETURNING photo_id",
    ADM_FROM = "albums a JOIN users u ON u.id = a.user_id LEFT JOIN photo_routes pr ON pr.id = a.cover_photo_id AND pr.is_deleted = false LEFT JOIN file_blobs fb ON fb.id = pr.blob_id",
);

priv_struct! {
    #[derive(Clone)] pub struct AlbumService { pool: PgPool, settings: OptSt, evaluator: Evaluator, site_url: String, media_url: String }
}
impl_opaque_debug!(AlbumService, site_url);

impl AlbumService {
    pub fn new(
        pool: PgPool,
        settings: OptSt,
        evaluator: Evaluator,
        site_url: impl Into<String>,
    ) -> Self {
        Self {
            pool,
            settings,
            evaluator,
            site_url: trim_url(site_url),
            media_url: String::new(),
        }
    }
    pub fn with_media_url(mut self, url: impl Into<String>) -> Self {
        self.media_url = trim_url(url);
        self
    }
    async fn check_owner(db: &impl DbExt, aid: Uuid, u: &str, adm: bool, lk: bool) -> Res<Uuid> {
        own_id(
            db,
            "albums",
            aid,
            (u, adm, lk),
            (AppError::album_not_found, AppError::album_forbidden),
        )
        .await
    }
    async fn del_album_tx(tx: &Tx<'_>, aid: Uuid) -> Res {
        // CE-B10 + D5-01: Delete album (L8) & polymorphic links BEFORE decrementing tags (L9).
        sql!(exec tx, "DELETE FROM albums WHERE id = $1", aid)?;
        sql!(exec tx, "DELETE FROM shareables WHERE target_type = 'album' AND target_id = $1", aid)?;
        sql!(exec tx, "DELETE FROM likes WHERE target_type = 'album' AND target_id = $1", aid)?;
        dec_tags_tx(tx, &sql!(col tx, "DELETE FROM taggables WHERE target_type = 'album' AND target_id = $1 RETURNING tag_id", aid)?).await
    }
    async fn load_pw_hash(&self, aid_s: &str) -> Res<Option<String>> {
        sql!(req_val self.pool, AppError::album_not_found, "SELECT password_hash FROM albums WHERE id = $1", req_u(aid_s, "album_id")?)
    }
    async fn load_album_with_likes(&self, aid: Uuid, caller: &str) -> Res<(Album, String)> {
        let (base, vid) = (
            media_base_url(&self.settings, &self.media_url, &self.site_url).await,
            Uuid::parse_str(caller.trim()).ok(),
        );
        let q = format!(
            "SELECT {ALBUM_BASE_COLS}, {} FROM albums a{} WHERE a.id = $1",
            like_cols("album", "a.id"),
            album_cover_join(false, false)
        );
        let r = sql!(req self.pool, AppError::album_not_found, &q, aid, vid)?;
        let mut al = scan_album(&r, &base, None, (false, false));
        (al.likes_count, al.liked) = row_get!(r, 13; i64, bool);
        Ok((al, base))
    }

    pub async fn list_user_albums(&self, uid: &str, pg: i64, pp: i64, q: &str) -> Page<Album> {
        let mut p = SqlParams::new();
        p.push(|i| format!("a.user_id = ${i}"), req_u(uid, "user_id")?);
        push_ilike(&mut p, q, &["a.name", "a.intro"]);
        let (base, from) = (
            media_base_url(&self.settings, &self.media_url, &self.site_url).await,
            format!("albums a{}", album_cover_join(false, false)),
        );
        paged_albums(&self.pool, &base, &from, false, &mut p, (pg, pp)).await
    }

    pub async fn create_album(
        &self,
        uid: &str,
        name: &str,
        intro: &str,
        pub_f: bool,
    ) -> Res<Album> {
        let (uid, name) = (req_u(uid, "user_id")?, name.trim());
        chk(
            !name.is_empty() && name.len() <= 128,
            "album name must be 1..128 characters",
        )?;
        Ok(album_base(
            &sql!(one self.pool, ALB_INS_Q, uid, name, intro.trim(), pub_f)?,
        ))
    }

    pub async fn get_user_album(
        &self,
        aid_s: &str,
        caller: &str,
        adm: bool,
        pg: i64,
        pp: i64,
    ) -> Res<(Album, Vec<PhotoDTO>, i64)> {
        let (al, base) = self
            .load_album_with_likes(req_u(aid_s, "album_id")?, caller)
            .await?;
        ensure!(adm || al.user_id == caller, AppError::album_forbidden());
        let (photos, tot) =
            list_album_photos((&self.pool, &base, None, false), aid_s, (pg, pp)).await?;
        Ok((al, photos, tot))
    }

    #[expect(clippy::too_many_arguments)]
    pub async fn update_album(
        &self,
        aid_s: &str,
        caller: &str,
        adm: bool,
        name: OptS<'_>,
        intro: OptS<'_>,
        is_pub: Option<bool>,
        cover_id: OptS<'_>,
    ) -> Res<Album> {
        let aid = req_u(aid_s, "album_id")?;
        let name = name
            .map(str::trim)
            .map(|n| {
                chk(
                    !n.is_empty() && n.len() <= 128,
                    "album name must be 1..128 characters",
                )
                .map(|_| n)
            })
            .transpose()?;
        let intro = intro.map(str::trim);
        let cover_opt = match cover_id.map(str::trim) {
            None => None,
            Some("") => Some(None),
            Some(r) => Some(Some(req_u(r, "cover_photo_id")?)),
        };
        try_tx!(self.pool, |tx| {
            // CE-B4 + CE-B7: Lock L5(photo_routes) BEFORE L8(albums) when pinning a cover photo.
            let cover_own: Option<Option<Uuid>> = match cover_opt {
                Some(Some(cid)) => Some(sql!(opt_val tx, "SELECT user_id FROM photo_routes WHERE id = $1 AND is_deleted = false FOR NO KEY UPDATE", cid)?.ok_or_else(AppError::photo_forbidden)?),
                _ => None,
            };
            let oid = Self::check_owner(&tx, aid, caller, adm, true).await?;
            if let Some(Some(cid)) = cover_opt {
                ensure!(
                    cover_own == Some(Some(oid))
                        && sql!(val tx, "SELECT EXISTS(SELECT 1 FROM album_photos WHERE album_id = $1 AND photo_id = $2)", aid, cid)?,
                    AppError::photo_forbidden()
                );
            }
            if name.is_some() || intro.is_some() || is_pub.is_some() || cover_opt.is_some() {
                sql!(exec tx, ALB_UPD_Q, aid, name, intro, is_pub, cover_opt.is_some(), cover_opt.flatten())?;
            }
            Ok(())
        })?;
        Ok(self.load_album_with_likes(aid, caller).await?.0)
    }

    pub async fn delete_album(&self, aid_s: &str, caller: &str, adm: bool) -> Res {
        let aid = req_u(aid_s, "album_id")?;
        try_tx!(self.pool, |tx| {
            Self::check_owner(&tx, aid, caller, adm, false).await?;
            Self::del_album_tx(&tx, aid).await
        })
    }

    async fn update_pw(&self, aid_s: &str, caller: &str, adm: bool, pw: OptS<'_>) -> Res {
        let aid = req_u(aid_s, "album_id")?;
        Self::check_owner(&self.pool, aid, caller, adm, false).await?;
        let hash = match pw {
            Some(raw) => {
                if !adm {
                    ensure!(
                        self.evaluator
                            .resolve_for_user(caller)
                            .await?
                            .options
                            .allow_album_password,
                        AppError::album_password_forbidden(
                            "your role group does not permit album passwords"
                        )
                    );
                }
                Some(crypto::hash_password_async(raw.to_owned()).await?)
            }
            None => None,
        };
        sql!(exec self.pool, "UPDATE albums SET password_hash = $2, updated_at = now() WHERE id = $1", aid, hash)?;
        Ok(())
    }
    pub async fn set_password(&self, aid_s: &str, caller: &str, adm: bool, pw: &str) -> Res {
        let pw = pw.trim();
        chk(
            (4..=128).contains(&pw.len()),
            "album password must be 4..128 characters",
        )?;
        self.update_pw(aid_s, caller, adm, Some(pw)).await
    }
    pub async fn clear_password(&self, aid_s: &str, caller: &str, adm: bool) -> Res {
        self.update_pw(aid_s, caller, adm, None).await
    }

    pub async fn add_photos(
        &self,
        aid_s: &str,
        caller: &str,
        adm: bool,
        ids: &[String],
    ) -> Res<usize> {
        let aid = req_u(aid_s, "album_id")?;
        let cand = sort_dedup(
            dedup_clean_ids(ids)
                .into_iter()
                .filter_map(|r| Uuid::parse_str(&r).ok())
                .collect(),
        );
        let exp_own = if cand.is_empty() {
            None
        } else if !adm {
            Some(req_u(caller, "user_id")?)
        } else {
            Some(Self::check_owner(&self.pool, aid, caller, adm, false).await?)
        };
        try_tx!(self.pool, |tx| {
            // CE-B4 + CE-B7: L5(photo_routes ORDER BY id ASC FOR UPDATE) BEFORE L8(albums FOR UPDATE).
            let live: Vec<Uuid> = match exp_own {
                None => vec![],
                Some(own) => sql!(col tx, ADD_LK_Q, cand, own)?,
            };
            let oid = Self::check_owner(&tx, aid, caller, adm, true).await?;
            debug_assert!(exp_own.is_none_or(|o| o == oid));
            let inserted: Vec<Uuid> = if live.is_empty() {
                vec![]
            } else {
                sql!(col tx, ADD_INS_Q, aid, live)?
            };
            refresh_albums_tx(&tx, &[aid], inserted.first().copied()).await?;
            Ok(inserted.len())
        })
    }

    pub async fn remove_photos(
        &self,
        aid_s: &str,
        caller: &str,
        adm: bool,
        ids: &[String],
    ) -> Res<usize> {
        let (aid, pids) = (
            req_u(aid_s, "album_id")?,
            sort_dedup(req_us(&dedup_clean_ids(ids), "photo_id")?),
        );
        try_tx!(self.pool, |tx| {
            Self::check_owner(&tx, aid, caller, adm, true).await?;
            let n = sql!(exec tx, "DELETE FROM album_photos WHERE album_id = $1 AND photo_id = ANY($2)", aid, pids)?
                as usize;
            refresh_albums_tx(&tx, &[aid], None).await?;
            Ok(n)
        })
    }

    pub async fn verify_password(&self, aid: &str, pw: &str) -> Res<bool> {
        Ok(verify_opt_pw(self.load_pw_hash(aid).await?, pw).await)
    }
    /// CE-S1: Single-query password verification returning the hash prefix from the verified row.
    pub async fn verify_password_and_prefix(&self, aid: &str, pw: &str) -> Res<Option<String>> {
        Ok(verify_pw_pfx(self.load_pw_hash(aid).await?, pw).await)
    }

    pub async fn unlock_with_jwt(
        &self,
        sec: &[u8],
        aid: &str,
        pw: &str,
        ttl: Duration,
    ) -> Res<String> {
        let pref = self
            .verify_password_and_prefix(aid, pw)
            .await?
            .ok_or_else(|| {
                AppError::unauthorized("INVALID_UNLOCK_PASSWORD", "invalid album password")
            })?;
        Ok(crypto::issue_unlock_jwt(
            sec,
            vec![format!("{aid}:{pref}")],
            vec![],
            ttl,
        )?)
    }

    pub async fn admin_list_albums(
        &self,
        q: &str,
        uid: &str,
        has_pw: &str,
        is_pub: &str,
        pg: i64,
        pp: i64,
    ) -> Page<Album> {
        let mut p = SqlParams::new();
        push_ilike(&mut p, q, &["a.name", "a.intro", "u.username"]);
        push_opt_u(&mut p, uid, "a.user_id")?;
        push_bool_null(&mut p, has_pw, "a.password_hash");
        if let Some(ip) = parse_bool_filter(is_pub) {
            p.push(|i| format!("a.is_public = ${i}"), ip);
        }
        paged_albums(
            &self.pool,
            &media_base_url(&self.settings, &self.media_url, &self.site_url).await,
            ADM_FROM,
            true,
            &mut p,
            (pg, pp),
        )
        .await
    }
}
