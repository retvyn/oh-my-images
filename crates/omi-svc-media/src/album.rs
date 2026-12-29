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
    #[derive(Clone)] pub struct AlbumService { pool: PgPool, settings: OptSt, evaluator: Evaluator, url_signer: Option<URLSigner>, site_url: String, media_url: String }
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
            url_signer: None,
            site_url: trim_url(site_url),
            media_url: String::new(),
        }
    }
    pub fn with_media_url(mut self, url: impl Into<String>) -> Self {
        self.media_url = trim_url(url);
        self
    }
    pub fn with_url_signer(mut self, signer: Option<URLSigner>) -> Self {
        self.url_signer = signer;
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
        let aid = req_u(aid_s, "album_id")?;
        let is_smart: bool = sql!(
            opt_val bool;
            self.pool,
            "SELECT is_smart FROM albums WHERE id = $1",
            aid
        )?
        .unwrap_or(false);
        if is_smart {
            let (al, _, photos, tot) = self
                .evaluate_smart_album(aid_s, caller, adm, pg, pp)
                .await?;
            return Ok((al, photos, tot));
        }
        let (al, base) = self.load_album_with_likes(aid, caller).await?;
        ensure!(adm || al.user_id == caller, AppError::album_forbidden());
        let (photos, tot) = list_album_photos(
            (&self.pool, &base, self.url_signer.as_ref(), false),
            aid_s,
            (pg, pp),
        )
        .await?;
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

    /// Persists manual drag-and-drop photo ordering inside an album (`PUT /albums/{id}/order`).
    pub async fn update_photo_order(
        &self,
        aid_s: &str,
        caller: &str,
        adm: bool,
        ordered_photo_ids: &[String],
    ) -> Res<usize> {
        let aid = req_u(aid_s, "album_id")?;
        let pids = req_us(&dedup_clean_ids(ordered_photo_ids), "photo_id")?;
        ret_if!(pids.is_empty(), Ok(0));
        let orders: Vec<i32> = (1..=pids.len()).map(|i| i as i32).collect();
        try_tx!(self.pool, |tx| {
            Self::check_owner(&tx, aid, caller, adm, true).await?;
            let n = sql!(
                exec tx,
                "UPDATE album_photos ap SET sort_order = v.ord FROM unnest($2::uuid[], $3::int[]) AS v(pid, ord) WHERE ap.album_id = $1 AND ap.photo_id = v.pid",
                aid,
                pids,
                orders
            )? as usize;
            sql!(exec tx, "UPDATE albums SET updated_at = now() WHERE id = $1", aid)?;
            Ok(n)
        })
    }

    /// Creates or updates a smart album backed by JSON filter rules.
    pub async fn upsert_smart_album(
        &self,
        uid: &str,
        aid_opt: Option<&str>,
        name: &str,
        intro: &str,
        is_pub: bool,
        rules: Value,
    ) -> Res<Album> {
        let (uid, name) = (req_u(uid, "user_id")?, name.trim());
        chk(
            !name.is_empty() && name.len() <= 128,
            "album name must be 1..128 characters",
        )?;
        chk(rules.is_object(), "smart_rules must be a JSON object")?;
        let r = if let Some(aid_s) = aid_opt {
            let aid = req_u(aid_s, "album_id")?;
            Self::check_owner(&self.pool, aid, &uid.to_string(), false, false).await?;
            sql!(
                one self.pool,
                "UPDATE albums SET name = $2, intro = $3, is_public = $4, is_smart = true, smart_rules = $5, updated_at = now() WHERE id = $1 RETURNING id::text, user_id::text, name, intro, cover_photo_id::text, is_public, (password_hash IS NOT NULL), photo_count, created_at, updated_at",
                aid,
                name,
                intro.trim(),
                is_pub,
                rules
            )?
        } else {
            sql!(
                one self.pool,
                "INSERT INTO albums (user_id, name, intro, is_public, is_smart, smart_rules) VALUES ($1,$2,$3,$4,true,$5) RETURNING id::text, user_id::text, name, intro, cover_photo_id::text, is_public, (password_hash IS NOT NULL), photo_count, created_at, updated_at",
                uid,
                name,
                intro.trim(),
                is_pub,
                rules
            )?
        };
        Ok(album_base(&r))
    }

    /// Evaluates a smart album's JSON rules (tags, visibility, ext/mime, min/max bytes, has_gps, query, days) dynamically.
    pub async fn evaluate_smart_album(
        &self,
        aid_s: &str,
        caller: &str,
        adm: bool,
        pg: i64,
        pp: i64,
    ) -> Res<(Album, Value, Vec<PhotoDTO>, i64)> {
        let aid = req_u(aid_s, "album_id")?;
        let (al, base) = self.load_album_with_likes(aid, caller).await?;
        ensure!(adm || al.user_id == caller, AppError::album_forbidden());
        let meta = sql!(
            req self.pool,
            AppError::album_not_found,
            "SELECT is_smart, COALESCE(smart_rules, '{}'::jsonb) FROM albums WHERE id = $1",
            aid
        )?;
        let (is_smart, rules): (bool, Value) = (meta.get(0), meta.get(1));
        if !is_smart {
            let (photos, tot) = list_album_photos(
                (&self.pool, &base, self.url_signer.as_ref(), false),
                aid_s,
                (pg, pp),
            )
            .await?;
            return Ok((al, rules, photos, tot));
        }
        let owner_u = req_u(&al.user_id, "user_id")?;
        let mut p = SqlParams::new();
        p.push_raw("pr.is_deleted = false");
        p.push(|i| format!("pr.user_id = ${i}"), owner_u);
        if let Some(vis) = rules.get("visibility").and_then(Value::as_str)
            && matches!(vis, "public" | "private")
        {
            p.push(|i| format!("pr.visibility = ${i}"), vis.to_string());
        }
        if let Some(ext) = rules.get("ext").and_then(Value::as_str).map(str::trim)
            && !ext.is_empty()
        {
            p.push(
                |i| format!("LOWER(fb.ext) = ${i}"),
                ext.to_ascii_lowercase(),
            );
        }
        if let Some(mp) = rules
            .get("mime_prefix")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let esc = mp
                .to_ascii_lowercase()
                .replace('\\', "\\\\")
                .replace('%', "\\%")
                .replace('_', "\\_");
            p.push(
                |i| format!("LOWER(fb.mime_type) LIKE ${i} ESCAPE '\\'"),
                format!("{esc}%"),
            );
        }
        if let Some(tag) = rules.get("tag").and_then(Value::as_str) {
            push_tag_filter(&mut p, tag);
        }
        if let Some(arr) = rules.get("tags").and_then(Value::as_array) {
            let clean_tags: Vec<String> = arr
                .iter()
                .filter_map(Value::as_str)
                .map(|s| s.trim().to_ascii_lowercase())
                .filter(|s| !s.is_empty())
                .collect();
            if !clean_tags.is_empty() {
                p.push(
                    |i| format!("EXISTS(SELECT 1 FROM taggables tg JOIN tags t ON t.id = tg.tag_id WHERE tg.target_type = 'photo' AND tg.target_id = pr.id AND LOWER(t.name) = ANY(${i}))"),
                    clean_tags,
                );
            }
        }
        if let Some(min_b) = rules.get("min_size_bytes").and_then(Value::as_i64)
            && min_b > 0
        {
            p.push(|i| format!("fb.size_bytes >= ${i}"), min_b);
        }
        if let Some(max_b) = rules.get("max_size_bytes").and_then(Value::as_i64)
            && max_b > 0
        {
            p.push(|i| format!("fb.size_bytes <= ${i}"), max_b);
        }
        if rules.get("has_gps").and_then(Value::as_bool) == Some(true) {
            p.push_raw("fb.has_gps = true");
        }
        if let Some(days) = rules.get("within_days").and_then(Value::as_i64)
            && days > 0
        {
            p.push(
                |i| format!("pr.created_at >= now() - (${i}::bigint * interval '1 day')"),
                days,
            );
        }
        let q = rules.get("query").and_then(Value::as_str).unwrap_or("");
        push_ilike(
            &mut p,
            q,
            &["pd.title", "pd.original_name", "pd.description"],
        );
        let has_q = !q.trim().is_empty();
        let fw = photo_from(has_q, "", &p);
        let (photos, tot) = paged_photos(
            (&self.pool, base.as_str(), self.url_signer.as_ref(), false),
            (&fw, PHOTO_LIST_COLS, "pr.created_at DESC"),
            &mut p,
            (pg, pp, 24),
            (has_q, true),
            |d, _| d,
            |d| d,
        )
        .await?;
        Ok((al, rules, photos, tot))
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
