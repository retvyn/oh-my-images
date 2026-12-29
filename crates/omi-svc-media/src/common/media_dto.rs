use omi_core::model::PhotoVisibility;

use super::*;

pub fn fnv1a_64(input: &str) -> i64 {
    omi_core::db::fnv1a_64(input.as_bytes()) as i64
}
pub async fn resolve_base_url(settings: Option<&SettingsStore>, fallback: &str) -> String {
    if let Some(st) = settings {
        let v = st.get_string("site", "url", "").await;
        let t = v.trim().trim_end_matches('/');
        ret_if!(!t.is_empty(), t.into());
    }
    fallback.trim_end_matches('/').into()
}
pub async fn resolve_media_base_url(
    settings: Option<&SettingsStore>,
    media_fallback: &str,
    site_fallback: &str,
) -> String {
    if let Some(st) = settings {
        let v = st.get_string("site", "media_url", "").await;
        let t = v.trim().trim_end_matches('/');
        ret_if!(!t.is_empty(), t.into());
    }
    let mf = media_fallback.trim().trim_end_matches('/');
    ret_if!(!mf.is_empty(), mf.into());
    resolve_base_url(settings, site_fallback).await
}
pub fn escape_html_attr(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\r' | '\n' | '\0' => {}
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}
pub fn escape_markdown_alt(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\r' | '\n' | '\0' => out.push(' '),
            '\\' | '[' | ']' | '(' | ')' => {
                out.push('\\');
                out.push(ch);
            }
            c => out.push(c),
        }
    }
    out
}
pub fn strip_short_key_ext(sk: &str) -> &str {
    sk.split_once('.')
        .filter(|(a, _)| !a.is_empty())
        .map_or(sk, |(a, _)| a)
}
pub fn parse_bool_filter(v: &str) -> Option<bool> {
    match v.trim().to_ascii_lowercase().as_str() {
        "true" | "1" => Some(true),
        "false" | "0" => Some(false),
        _ => None,
    }
}
pub fn normalize_visibility(v: &str) -> &'static str {
    v.trim()
        .to_ascii_lowercase()
        .parse::<PhotoVisibility>()
        .unwrap_or(PhotoVisibility::Private)
        .as_str()
}
pub fn password_hash_prefix(hash: OptS<'_>) -> String {
    hash.filter(|s| !s.is_empty())
        .map_or_else(String::new, |s| {
            hex::encode(&Sha256::digest(s.as_bytes())[..8])
        })
}
pub(crate) fn encode_th(raw: Option<&[u8]>) -> String {
    raw.filter(|b| !b.is_empty())
        .map_or_else(String::new, |b| BASE64_STD.encode(b))
}
pub(crate) async fn hash_hex_async(data: Bytes) -> Res<(String, String)> {
    if data.len() > 256 * 1024 {
        tokio::task::spawn_blocking(move || hash_hex(&data))
            .await
            .map_err(ierr("HASH_ERROR"))
    } else {
        Ok(hash_hex(&data))
    }
}
pub(crate) fn hash_hex(b: &[u8]) -> (String, String) {
    (hex::encode(Sha256::digest(b)), hex::encode(Md5::digest(b)))
}
pub fn quarantine_key(key: &str) -> String {
    let c = key.trim_start_matches('/');
    if c.starts_with(QUARANTINE_PREFIX) {
        c.into()
    } else {
        format!("{QUARANTINE_PREFIX}{c}")
    }
}
pub fn build_delivery_url(base: &str, sk: &str, ext: &str, thumb: bool) -> String {
    format!(
        "{base}/i/{sk}{}{ext}{}",
        str_if(!ext.is_empty(), "."),
        str_if(thumb, "?thumb=1")
    )
}
pub(crate) fn signed_url(
    b: &str,
    sg: Option<&URLSigner>,
    sk: &str,
    ext: &str,
    pv: bool,
    th: bool,
) -> String {
    let Some(s) = sg.filter(|_| pv) else {
        return build_delivery_url(b, sk, ext, th);
    };
    let (exp, sig) = s.sign_private_url(sk, Utc::now() + Duration::seconds(3600));
    format!(
        "{b}/i/private/{sk}{}{ext}?exp={exp}&sig={sig}{}",
        str_if(!ext.is_empty(), "."),
        str_if(th, "&thumb=1")
    )
}
fn fill_links(base: &str, sg: Option<&URLSigner>, d: &mut PhotoDTO) {
    let is_private_signed = sg.is_some() && d.visibility == VISIBILITY_PRIVATE;
    let full = if is_private_signed {
        signed_url(base, sg, &d.short_key, &d.ext, true, false)
    } else {
        build_delivery_url(base, &d.short_key, &d.ext, false)
    };
    let th = if d.thumb_key.is_empty() {
        full.clone()
    } else if is_private_signed {
        format!("{full}&thumb=1")
    } else {
        format!("{full}?thumb=1")
    };
    let alt = str_or(&d.title, str_or(&d.original_name, &d.short_key));
    let html_alt = escape_html_attr(alt);
    let md_alt = escape_markdown_alt(alt);
    (d.url, d.thumbnail_url) = (full.clone(), th.clone());
    d.links = PhotoLinks {
        markdown: format!("![{md_alt}]({full})"),
        markdown_with_link: format!("[![{md_alt}]({th})]({full})"),
        html: format!(r#"<img src="{full}" alt="{html_alt}" />"#),
        bbcode: format!("[img]{full}[/img]"),
        url: full,
        thumbnail_url: th,
    };
}
pub fn sanitize_public_exif(raw: Option<Value>) -> Value {
    match raw {
        Some(Value::Object(src)) => Value::Object(omi_media::exif::sanitize_public_exif(&src)),
        _ => json!({}),
    }
}

pub(crate) fn mk_blob(
    sid: String,
    (sha, md5): (String, String),
    (obj, thumb): (String, String),
    (sz, w, h): (i64, i32, i32),
    (mime, ext): (String, String),
    (th, ph): (Vec<u8>, Option<i64>),
    now: Ts,
) -> FileBlob {
    FileBlob {
        id: String::new(),
        storage_id: sid,
        sha256: sha,
        md5,
        object_key: obj,
        thumb_key: thumb,
        size_bytes: sz,
        width: w,
        height: h,
        mime_type: mime,
        ext,
        thumbhash: th,
        phash: ph,
        ref_count: 1,
        status: "active".into(),
        created_at: now,
    }
}
pub(crate) async fn put_blob(
    (db, drv, st): (&PgPool, &Drv, &Storage),
    data: Bytes,
    (mime, ext): (String, String),
    (w, h, th, ph, tb): BlobDims,
    (nm, uid, now): (&str, &str, Ts),
) -> Res<(FileBlob, KeyReservation)> {
    let sz = data.len() as i64;
    let (sha, md5) = hash_hex_async(data.clone()).await?;
    let (key, res) = reserve_key((db, drv, st), (&sha, &md5), (nm, uid, &ext), now).await?;
    let (main_res, thumb) = tokio::join!(
        drv.put(&key, data, &mime),
        put_thumb(drv, st.enable_thumbnail, &key, tb),
    );
    if let Err(err) = main_res {
        if !thumb.is_empty() {
            drv.delete(&thumb).await.ok();
        }
        res.release_lease_best_effort(db).await;
        return Err(storage_put_err(err));
    }
    Ok((
        mk_blob(
            st.id.clone(),
            (sha, md5),
            (key, thumb),
            (sz, w, h),
            (mime, ext),
            (th, ph),
            now,
        ),
        res,
    ))
}
pub(crate) fn dto_from_blob(
    base: &str,
    sg: Option<&URLSigner>,
    pid: Uuid,
    b: &FileBlob,
    r: &RouteInsert,
) -> PhotoDTO {
    let mut dto = PhotoDTO {
        id: pid.to_string(),
        short_key: r.short_key.clone(),
        blob_id: b.id.clone(),
        storage_id: b.storage_id.clone(),
        user_id: r.user_id.map(|u| u.to_string()),
        group_id: r.group_id.to_string(),
        original_name: r.orig_name.clone(),
        visibility: r.visibility.clone(),
        scan_status: r.scan_status.into(),
        detail_tier: DETAIL_TIER_HOT.into(),
        object_key: b.object_key.clone(),
        thumb_key: b.thumb_key.clone(),
        size_bytes: b.size_bytes,
        width: b.width,
        height: b.height,
        mime_type: b.mime_type.clone(),
        ext: b.ext.clone(),
        sha256: b.sha256.clone(),
        md5: b.md5.clone(),
        thumbhash: encode_th((!b.thumbhash.is_empty()).then_some(&b.thumbhash)),
        phash: b.phash,
        raw_exif: Some(r.raw_exif.clone().unwrap_or_else(|| json!({}))),
        expires_at: r.expires_at,
        created_at: r.now,
        ..Default::default()
    };
    fill_links(base, sg, &mut dto);
    dto
}

pub(crate) fn owner_summary(
    b: &str,
    id: &str,
    un: &str,
    nk: &str,
    ak: &str,
) -> (PublicUserSummary, String) {
    let av = opt_url(b, ak);
    let s = PublicUserSummary {
        id: id.into(),
        username: un.into(),
        nickname: nk.into(),
        avatar_key: ak.into(),
        avatar_url: av.clone(),
    };
    (s, av)
}
pub(crate) fn set_album_owner(al: &mut Album, o: PublicUserSummary) {
    (al.username, al.owner_username, al.owner) = (o.username.clone(), o.username.clone(), Some(o));
}
pub(crate) fn apply_cover(
    b: &str,
    sg: Option<&URLSigner>,
    al: &mut Album,
    (k, v, e, t): (&str, &str, &str, Option<&[u8]>),
) {
    if !k.is_empty() {
        al.cover_url = signed_url(b, sg, k, e, v == VISIBILITY_PRIVATE, true);
        al.cover_thumbhash = encode_th(t);
    }
}
pub(crate) fn album_cover_join(pub_o: bool, pass_o: bool) -> String {
    let (pa, pu) = (
        str_if(pass_o, " AND pr.scan_status = 'passed'"),
        str_if(pub_o, " AND pr.visibility = 'public'"),
    );
    format!(
        " LEFT JOIN photo_routes pr ON pr.id = a.cover_photo_id AND pr.user_id = a.user_id AND pr.is_deleted = false{pa}{pu} AND EXISTS (SELECT 1 FROM album_photos cap WHERE cap.album_id = a.id AND cap.photo_id = pr.id) LEFT JOIN file_blobs fb ON fb.id = pr.blob_id"
    )
}
pub(crate) fn scan_photo(r: &Row, (_, b, sg, san): PhotoCtx<'_>) -> (PhotoDTO, bool) {
    let th: Option<Vec<u8>> = r.get(27);
    let mut dto = from_row!(PhotoDTO, r, 0; id, short_key, blob_id, storage_id, user_id, group_id, original_name, title, description, ai_description, visibility, scan_status, detail_tier, object_key, thumb_key, size_bytes, width, height, mime_type, ext, sha256, md5, phash, raw_exif, expires_at, created_at; thumbhash: encode_th(th.as_deref()), tags: Vec::new(), url: String::new(), thumbnail_url: String::new(), links: PhotoLinks::default());
    if san {
        dto.raw_exif = Some(sanitize_public_exif(dto.raw_exif.take()));
    }
    fill_links(b, sg, &mut dto);
    (dto, r.get(26))
}
pub(crate) fn album_base(r: &Row) -> Album {
    from_row!(Album, r, 0; id, user_id, name, intro, cover_photo_id, is_public, has_password, photo_count, created_at, updated_at; username: String::new(), cover_url: String::new(), cover_thumbhash: String::new(), likes_count: 0, liked: false, owner: None, owner_username: String::new())
}
pub(crate) fn scan_album(
    r: &Row,
    b: &str,
    sg: Option<&URLSigner>,
    (vis, own): (bool, bool),
) -> Album {
    let mut al = album_base(r);
    let (cv, i): (String, usize) = if vis {
        (r.get(11), 12)
    } else {
        (VISIBILITY_PUBLIC.into(), 11)
    };
    let (ck, ce, ct): (String, String, Option<Vec<u8>>) = (r.get(10), r.get(i), r.get(i + 1));
    apply_cover(b, sg, &mut al, (&ck, &cv, &ce, ct.as_deref()));
    if own {
        let (un, nk, av) = row_get!(r, i + 2; String, String, String);
        let o = owner_summary(b, &al.user_id, &un, &nk, &av).0;
        set_album_owner(&mut al, o);
    }
    al
}

pub(crate) async fn load_photo_tags(
    db: &PgPool,
    ids: &[String],
) -> Res<HashMap<String, Vec<String>>> {
    let mut out: HashMap<String, Vec<String>> = HashMap::with_capacity(ids.len());
    ret_if!(ids.is_empty(), Ok(out));
    let q = "SELECT tg.target_id::text, t.name FROM taggables tg JOIN tags t ON t.id = tg.tag_id WHERE tg.target_type = 'photo' AND tg.target_id = ANY($1) ORDER BY t.name ASC";
    for r in sql!(all db, q, req_us(ids, "photo_id")?)? {
        out.entry(r.get(0)).or_default().push(r.get(1));
    }
    Ok(out)
}
pub(crate) async fn hydrate_photos<T>(
    (db, b, sg, san): PhotoCtx<'_>,
    items: &mut [T],
    miss: &[String],
    tags: bool,
    mut get: impl FnMut(&mut T) -> &mut PhotoDTO,
) {
    let mut rem = sort_dedup(
        miss.iter()
            .filter_map(|s| Uuid::parse_str(s).ok())
            .collect(),
    );
    let tids: Vec<_> = if tags {
        items.iter_mut().map(|i| get(i).id.clone()).collect()
    } else {
        vec![]
    };
    let cfut = async {
        let mut m: HashMap<Uuid, ColdDetail> = HashMap::new();
        if rem.is_empty() {
            return m;
        }
        let Ok(c) = db.get().await else {
            return m;
        };
        for src in [
            "ducklake_catalog.read_photo_details_by_ids($1)",
            "v_photo_details WHERE photo_id = ANY($1)",
        ] {
            if rem.is_empty() {
                break;
            }
            let q = format!(
                "SELECT photo_id, COALESCE(original_name,''), COALESCE(title,''), COALESCE(description,''), COALESCE(ai_description,''), COALESCE(raw_exif,'{{}}'::jsonb) FROM {src}"
            );
            if let Ok(rows) = c.q_all(&q, &[&rem]).await {
                for r in rows {
                    m.insert(
                        r.get(0),
                        row_get!(r, 1; String, String, String, String, Option<Value>),
                    );
                }
                rem.retain(|id| !m.contains_key(id));
            }
        }
        m
    };
    let tfut = async {
        if tids.is_empty() {
            HashMap::new()
        } else {
            load_photo_tags(db, &tids).await.unwrap_or_default()
        }
    };
    let (mut cold, mut tmap) = tokio::join!(cfut, tfut);
    ret_if!(cold.is_empty() && tmap.is_empty());
    for item in items.iter_mut() {
        let d = get(item);
        if let Ok(u) = Uuid::parse_str(&d.id)
            && let Some((on, ti, de, ai, ex)) = cold.remove(&u)
        {
            (d.original_name, d.title, d.description, d.ai_description) = (on, ti, de, ai);
            d.raw_exif = Some(if san {
                sanitize_public_exif(ex)
            } else {
                ex.unwrap_or_else(|| json!({}))
            });
            fill_links(b, sg, d);
        }
        if let Some(ts) = tmap.remove(&d.id) {
            d.tags = ts;
        }
    }
}
pub(crate) async fn list_album_photos(
    ctx: PhotoCtx<'_>,
    aid: &str,
    pg: (i64, i64),
) -> Page<PhotoDTO> {
    let mut p = SqlParams::new();
    p.push_raw("pr.is_deleted = false");
    p.push(|i| format!("ap.album_id = ${i}"), req_u(aid, "album_id")?);
    if ctx.3 {
        p.push_raw(
            "pr.scan_status = 'passed' AND (pr.expires_at IS NULL OR pr.expires_at > now())",
        );
    }
    let fw = format!(
        "album_photos ap JOIN photo_routes pr ON pr.id = ap.photo_id JOIN file_blobs fb ON fb.id = pr.blob_id LEFT JOIN photo_details_hot pd ON pd.photo_id = pr.id {}",
        p.where_sql()
    );
    let q = (
        &*fw,
        PHOTO_LIST_COLS,
        "ap.sort_order ASC, ap.created_at DESC",
    );
    paged_photos(
        ctx,
        q,
        &mut p,
        (pg.0, pg.1, 20),
        (false, false),
        |d, _| d,
        |d| d,
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fill_links_uses_signed_urls_consistently_for_private_photos() {
        let signer = URLSigner::new(b"test-secret-key-at-least-32-bytes-long").unwrap();
        let mut dto = PhotoDTO {
            short_key: "AbCdEf1234".into(),
            ext: "png".into(),
            thumb_key: "thumbs/a.png.jpg".into(),
            original_name: "secret.png".into(),
            visibility: VISIBILITY_PRIVATE.into(),
            ..Default::default()
        };
        fill_links("https://img.example.com", Some(&signer), &mut dto);
        assert!(
            dto.url
                .starts_with("https://img.example.com/i/private/AbCdEf1234.png?exp=")
        );
        assert_eq!(dto.links.url, dto.url);
        assert_eq!(dto.links.thumbnail_url, dto.thumbnail_url);
        assert!(dto.links.thumbnail_url.ends_with("&thumb=1"));
        assert!(dto.links.markdown.contains(&dto.url));
        assert!(dto.links.html.contains(&dto.url));
        assert!(dto.links.bbcode.contains(&dto.url));
    }
}
