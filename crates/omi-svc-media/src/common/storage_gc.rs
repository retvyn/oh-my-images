use super::*;

pub(crate) async fn assign_group_tx(tx: &Tx<'_>, uid: Uuid, gid: Option<Uuid>) -> Res {
    sql!(exec tx, ASSIGN_GRP_Q, uid, gid)?;
    Ok(())
}
/// CE-B8: Debits/refunds quota under `users FOR UPDATE`, checking active status & capacity in 1 SELECT.
pub(crate) async fn debit_quota_tx(tx: &Tx<'_>, uid: Uuid, delta: i64) -> Res {
    let q =
        format!("SELECT used_capacity, {USER_CAP_SQL}, status FROM users WHERE id = $1 FOR UPDATE");
    let (used, cap, st) = row_get!(sql!(req tx, AppError::user_not_found, &q, uid)?; i64, i64, i16);
    ensure!(st == USER_STATUS_ACTIVE, AppError::account_frozen());
    ensure!(
        delta <= 0 || used.saturating_add(delta) <= cap,
        AppError::quota_exceeded()
    );
    if delta != 0 {
        sql!(exec tx, QUOTA_UPD_Q, uid, delta)?;
    }
    Ok(())
}
/// Decrement `tags.usage_count` for tag IDs whose `tags` rows are already locked in `id ASC` order.
pub(crate) async fn apply_dec_tags_unlocked_tx(tx: &Tx<'_>, tag_ids: &[Uuid]) -> Res {
    ret_if!(tag_ids.is_empty(), Ok(()));
    let mut counts: BTreeMap<Uuid, i32> = BTreeMap::new();
    for &tid in tag_ids {
        *counts.entry(tid).or_insert(0) += 1;
    }
    let (ids, decs): (Vec<Uuid>, Vec<i32>) = counts.into_iter().unzip();
    sql!(exec tx, DEC_TAGS_Q, ids, decs)?;
    Ok(())
}
/// CE-B4/CE-B10: Batch tag decrement following strict L9 (`tags ORDER BY id ASC FOR NO KEY UPDATE`).
pub(crate) async fn dec_tags_tx(tx: &Tx<'_>, tag_ids: &[Uuid]) -> Res {
    ret_if!(tag_ids.is_empty(), Ok(()));
    let ids = sort_dedup(tag_ids.to_vec());
    sql!(
        all tx,
        "SELECT id FROM tags WHERE id = ANY($1) ORDER BY id ASC FOR NO KEY UPDATE",
        ids
    )?;
    apply_dec_tags_unlocked_tx(tx, tag_ids).await
}
pub(crate) async fn ins_blob_tx(tx: &Tx<'_>, sid: Uuid, b: &FileBlob) -> Res<Uuid> {
    let th = (!b.thumbhash.is_empty()).then_some(b.thumbhash.as_slice());
    sql!(val tx, INS_BLOB_Q, sid, b.sha256, b.md5, b.object_key, b.thumb_key, b.size_bytes, b.width, b.height, b.mime_type, b.ext, th, b.phash)
}
/// Single-CTE insert into `photo_routes` + `photo_details_hot` (-1 DB round-trip per upload/enhance),
/// retrying `short_key` unique collisions (`23505`) via a savepoint (D1-02).
pub(crate) async fn ins_route_tx(tx: &mut Tx<'_>, bid: Uuid, r: &mut RouteInsert) -> Res<Uuid> {
    let def = json!({});
    let exif = r.raw_exif.as_ref().unwrap_or(&def);
    for attempt in 0..5 {
        let sp = tx.savepoint("ins_route_sk").await?;
        let res = sp
            .query_one_raw(
                INS_ROUTE_Q,
                &[
                    &r.short_key,
                    &bid,
                    &r.user_id,
                    &r.group_id,
                    &r.visibility,
                    &r.scan_status,
                    &r.expires_at,
                    &r.now,
                    &r.orig_name,
                    &r.title,
                    &exif,
                    &r.ip,
                    &r.ua,
                ],
            )
            .await;
        match res {
            Ok(row) => {
                sp.commit().await?;
                return Ok(row.get(0));
            }
            Err(e)
                if attempt < 4
                    && is_pg_unique(&e)
                    && pg_constraint_name(&e).contains("short_key") =>
            {
                sp.rollback().await?;
                r.short_key = crypto::random_alphanumeric(10)?;
            }
            Err(e) => {
                sp.rollback().await.ok();
                return Err(e.into());
            }
        }
    }
    Err(AppError::internal(
        "SHORT_KEY_EXHAUSTED",
        "unable to allocate unique short_key after retries",
    ))
}
/// CE-B7 / DB Inv #11: Batch-refreshes `photo_count` & ensures `cover_photo_id` references a live member.
pub(crate) async fn refresh_albums_tx(tx: &Tx<'_>, aids: &[Uuid], cov: Option<Uuid>) -> Res {
    ret_if!(aids.is_empty(), Ok(()));
    const Q: &str = "WITH agg AS (\
        SELECT ap.album_id, COUNT(*)::int AS cnt, \
               BOOL_OR(a.cover_photo_id IS NOT NULL AND ap.photo_id = a.cover_photo_id) AS has_cur, \
               BOOL_OR($2::uuid IS NOT NULL AND ap.photo_id = $2) AS has_new, \
               (ARRAY_AGG(ap.photo_id ORDER BY ap.sort_order ASC, ap.created_at DESC))[1] AS first_pid \
        FROM albums a \
        JOIN album_photos ap ON ap.album_id = a.id \
        JOIN photo_routes pr ON pr.id = ap.photo_id \
        WHERE a.id = ANY($1) AND pr.is_deleted = false \
        GROUP BY ap.album_id\
    ) UPDATE albums a \
      SET photo_count = COALESCE(agg.cnt, 0), \
          cover_photo_id = CASE \
              WHEN COALESCE(agg.has_cur, false) THEN a.cover_photo_id \
              WHEN COALESCE(agg.has_new, false) THEN $2 \
              ELSE agg.first_pid \
          END, \
          updated_at = now() \
      FROM (SELECT DISTINCT id FROM unnest($1::uuid[]) AS x(id)) u \
      LEFT JOIN agg ON agg.album_id = u.id \
      WHERE a.id = u.id";
    sql!(exec tx, Q, aids, cov)?;
    Ok(())
}
/// Batch-decrements `file_blobs.ref_count` (caller holds L6 `ORDER BY id ASC FOR UPDATE` locks).
pub(crate) async fn release_blobs_tx(
    tx: &Tx<'_>,
    blobs: &[(Uuid, i32)],
) -> Res<Vec<OrphanBlobTarget>> {
    ret_if!(blobs.is_empty(), Ok(vec![]));
    let (ids, decs): (Vec<Uuid>, Vec<i32>) = blobs.iter().map(|&(id, d)| (id, d.max(1))).unzip();
    let rows = sql!(all tx, REL_BLOBS_Q, ids, decs)?;
    let map =
        |r: Row| from_row!(OrphanBlobTarget, &r, 1; blob_id, storage_id, object_key, thumb_key);
    Ok(rows
        .into_iter()
        .filter(|r| r.get::<_, i32>(0) == 0)
        .map(map)
        .collect())
}
/// D5-03/D5-04: Holds `object_key_lease` across storage deletion until `DEL_ORPHAN_Q` commits in the
/// same transaction, preventing deterministic-key upload ABA races and cross-blob thumbnail deletion.
pub(crate) async fn purge_orphan(
    db: &PgPool,
    sf: Option<&StorageFactory>,
    bid: Uuid,
    (sid, obj, th): (&str, &str, &str),
    strict: bool,
    lease: Option<GcLease>,
) -> Res {
    let sid_u = Uuid::parse_str(sid.trim()).ok();
    let mut skip_main_del = false;
    let lease = match (lease, sid_u) {
        (Some(l), _) => Some(l),
        (None, Some(s)) if !obj.is_empty() => match acquire_gc_lease(db, s, bid, obj).await? {
            Some(l) => Some(l),
            None => {
                let exists: bool =
                    sql!(val db, "SELECT EXISTS(SELECT 1 FROM file_blobs WHERE id = $1)", bid)?;
                ret_if!(!exists, Ok(()));
                if matches!(
                    sql!(val bool; db, OBJ_OTHER_REF_EXISTS_Q, s, obj, bid),
                    Ok(true)
                ) {
                    skip_main_del = true;
                    None
                } else {
                    return if strict {
                        Err(AppError::conflict(
                            "ORPHAN_GC_IN_PROGRESS",
                            "orphan object key lease is currently held",
                        ))
                    } else {
                        Ok(())
                    };
                }
            }
        },
        (None, _) => None,
    };
    if let Some(sf) = sf {
        if let Some(ref l) = lease
            && !l.is_owned(db).await
        {
            return if strict {
                Err(AppError::conflict(
                    "ORPHAN_GC_IN_PROGRESS",
                    "orphan object key lease expired before storage delete",
                ))
            } else {
                Ok(())
            };
        }
        let mut fail = None;
        match sf.for_storage_id_arc(sid).await {
            Ok((drv, _)) => {
                let mut keys: Vec<String> = Vec::with_capacity(3);
                if !skip_main_del && !obj.is_empty() {
                    keys.push(obj.to_owned());
                    let qk = quarantine_key(obj);
                    if !qk.is_empty() && qk != obj {
                        keys.push(qk);
                    }
                }
                if !th.is_empty() {
                    let can_del_th = match sid_u {
                        Some(s) => {
                            matches!(
                                sql!(val bool; db, THUMB_OTHER_REF_EXISTS_Q, s, th, bid),
                                Ok(false)
                            )
                        }
                        None => false,
                    };
                    if can_del_th {
                        keys.push(th.to_owned());
                    }
                }
                for k in &keys {
                    if let Err(de) = drv.delete(k).await
                        && !de.is_not_found()
                    {
                        fail = Some(AppError::internal(
                            "STORAGE_DELETE_ERROR",
                            format!("delete {k}: {de}"),
                        ));
                        break;
                    }
                }
            }
            Err(e) if e.status != 404 => fail = Some(e),
            Err(_) => {}
        }
        if let Some(e) = fail {
            if let Some(ref l) = lease {
                l.release(db).await.ok();
            }
            warn!(blob_id = %bid, storage_id = %sid, err = %e, "orphan GC deferred due to storage error");
            return if strict { Err(e) } else { Ok(()) };
        }
    }
    let res = try_tx!(db, |tx| {
        sql!(exec tx, DEL_ORPHAN_Q, bid)?;
        if let Some(ref l) = lease {
            l.release(&tx).await?;
        }
        Ok(())
    });
    if strict {
        res?;
    }
    Ok(())
}
pub(crate) async fn enqueue_orphans_tx(
    q: Option<&QueueClient>,
    tx: &Tx<'_>,
    targets: &[OrphanBlobTarget],
) -> Res {
    let Some(q) = q.filter(|_| !targets.is_empty()) else {
        return Ok(());
    };
    for t in targets {
        enq_tx(
            q,
            tx,
            (QUEUE_DEFAULT, JOB_TYPE_DELETE_ORPHAN_BLOB),
            format!("delete_orphan_blob:{}", t.blob_id),
            None,
            t,
        )
        .await?;
    }
    Ok(())
}
pub(crate) async fn enqueue_orphans(q: Option<&QueueClient>, targets: &[OrphanBlobTarget]) -> Res {
    let Some(q) = q.filter(|_| !targets.is_empty()) else {
        return Ok(());
    };
    let k: Vec<_> = targets
        .iter()
        .map(|t| (t, format!("delete_orphan_blob:{}", t.blob_id)))
        .collect();
    q.enqueue_batch_keyed(QUEUE_DEFAULT, JOB_TYPE_DELETE_ORPHAN_BLOB, &k, None)
        .await?;
    Ok(())
}

pub fn sniff_image_bytes(h: &[u8]) -> Option<(&'static str, &'static str)> {
    omi_media::sniff_image_format(h).map(|f| (f.mime(), f.ext()))
}
fn naming_rule_is_random(rule: &str) -> bool {
    let eff = if rule.trim().is_empty() {
        policy::DEFAULT_NAMING_RULE
    } else {
        rule
    };
    eff.contains("{uniqid}") || eff.contains("{str-random-16}")
}
pub async fn reserve_key(
    (db, drv, st): (&PgPool, &Drv, &Storage),
    (sha, md5): (&str, &str),
    (nm, uid, ext): (&str, &str, &str),
    now: Ts,
) -> Res<(String, KeyReservation)> {
    reserve_key_with_policy((db, drv, st), (sha, md5), (nm, uid, ext), now, false).await
}
pub async fn reserve_key_with_policy(
    (db, drv, st): (&PgPool, &Drv, &Storage),
    (sha, md5): (&str, &str),
    (nm, uid, ext): (&str, &str, &str),
    now: Ts,
    allow_filename: bool,
) -> Res<(String, KeyReservation)> {
    let nc = NamingContext {
        now: Some(now),
        sha256: sha.into(),
        md5: md5.into(),
        original_name: nm.into(),
        user_id: uid.into(),
        ext: ext.into(),
    };
    let eff_rule: std::borrow::Cow<'_, str> =
        if !allow_filename && st.naming_rule.contains("{filename}") {
            std::borrow::Cow::Owned(st.naming_rule.replace("{filename}", "{uniqid}"))
        } else {
            std::borrow::Cow::Borrowed(&st.naming_rule)
        };
    let base = policy::render_naming_rule(&eff_rule, &nc);
    let sid_u = Uuid::parse_str(st.id.trim()).ok();
    let is_random = naming_rule_is_random(&eff_rule);
    let mut cand = base.clone();
    let lease_token = if !is_random && sid_u.is_some() {
        crypto::random_hex(32)?
    } else {
        String::new()
    };
    for _ in 0..12 {
        let claim = format!("{}\0{cand}", st.id);
        if lock_m(&ACTIVE_KEYS).insert(claim.clone()) {
            if is_random {
                return Ok((
                    cand.clone(),
                    KeyReservation {
                        claim,
                        storage_id: sid_u,
                        object_key: cand,
                        lease_key: String::new(),
                        lease_token: String::new(),
                        has_pg_lease: false,
                    },
                ));
            }
            let lease_key = crypto::sha256_hex(cand.as_bytes());
            let leased = match sid_u {
                Some(s) => {
                    sql!(
                        exec db,
                        OBJ_LEASE_ACQ_Q,
                        OBJ_LEASE_SCOPE,
                        s,
                        lease_key,
                        lease_token,
                        cand
                    )? > 0
                }
                None => true,
            };
            if leased {
                match drv.stat(&cand).await {
                    Err(e) if e.is_not_found() => {
                        return Ok((
                            cand.clone(),
                            KeyReservation {
                                claim,
                                storage_id: sid_u,
                                object_key: cand,
                                lease_key,
                                lease_token,
                                has_pg_lease: sid_u.is_some(),
                            },
                        ));
                    }
                    Ok(_) => {}
                    Err(e) => {
                        if let Some(s) = sid_u {
                            sql!(
                                exec db,
                                OBJ_LEASE_REL_Q,
                                OBJ_LEASE_SCOPE,
                                s,
                                lease_key,
                                lease_token
                            )
                            .ok();
                        }
                        lock_m(&ACTIVE_KEYS).remove(&claim);
                        return Err(storage_read_err(e));
                    }
                }
                if let Some(s) = sid_u {
                    sql!(
                        exec db,
                        OBJ_LEASE_REL_Q,
                        OBJ_LEASE_SCOPE,
                        s,
                        lease_key,
                        lease_token
                    )
                    .ok();
                }
            }
            lock_m(&ACTIVE_KEYS).remove(&claim);
        }
        let sfx = crypto::random_hex(4)?;
        let dot = base
            .rfind('.')
            .filter(|&i| base[i..].len() > 1 && !base[i..].contains('/'));
        cand = match dot {
            Some(i) => format!("{}_{}{}", &base[..i], sfx, &base[i..]),
            None => format!("{base}_{sfx}"),
        };
    }
    Err(AppError::internal(
        "OBJECT_KEY_EXHAUSTED",
        "upload: unable to allocate unique object key after retries",
    ))
}
pub(crate) async fn put_thumb(drv: &Drv, en: bool, obj: &str, bytes: Bytes) -> String {
    ret_if!(!en || bytes.is_empty(), String::new());
    let (mime, ext) = sniff_image_bytes(&bytes).unwrap_or(("image/webp", "webp"));
    let key = policy::thumbnail_key(obj, ext);
    if let Err(err) = drv.put(&key, bytes, mime).await {
        warn!(key = %key, err = %err, "failed uploading thumbnail, continuing with main object");
        return String::new();
    }
    key
}
pub(crate) async fn del_keys(drv: &Drv, keys: &[&str]) {
    for k in keys.iter().filter(|k| !k.is_empty()) {
        drv.delete(k).await.ok();
    }
}
pub(crate) async fn read_obj(drv: &Drv, obj: &str, quar: bool, limit: usize) -> Res<Vec<u8>> {
    let qk = quarantine_key(obj);
    let prim = if quar { qk.as_str() } else { obj };
    let got = match drv.get(prim).await {
        Ok(p) => Ok(p),
        Err(_) if prim != obj => drv.get(obj).await,
        Err(e) => Err(e),
    };
    let (st, _) = match got {
        Ok(p) => p,
        Err(e) if !quar && e.is_not_found() => return Err(AppError::photo_not_found()),
        Err(e) => return Err(storage_read_err(e)),
    };
    let bytes = collect_stream_strict(st, limit)
        .await
        .map_err(|e| match e {
            StorageError::TooLarge { .. } => AppError::file_too_large(),
            other => storage_read_err(other),
        })?;
    Ok(Vec::from(bytes))
}
pub(crate) async fn read_storage(
    sf: &StorageFactory,
    sid: &str,
    obj: &str,
    lim: usize,
) -> Res<(Vec<u8>, Arc<Drv>, Arc<Storage>)> {
    let (drv, st) = sf.for_storage_id_arc(sid).await?;
    Ok((read_obj(drv.as_ref(), obj, false, lim).await?, drv, st))
}
pub(crate) async fn inv_photo_caches(
    st: Option<&SettingsStore>,
    cc: Option<&CloudCache>,
    ps: Option<&crate::photo::PhotoService>,
    sk: &str,
) {
    let clean = strip_short_key_ext(sk.trim());
    ret_if!(clean.is_empty());
    // CE-G1: evict delivery_cache BEFORE cloud_cache.
    if let Some(p) = ps {
        p.invalidate_delivery(&[clean.into()]).await;
    } else if let Some(s) = st {
        s.notify(&format!("photo:{clean}")).await;
    }
    if let Some(c) = cc {
        c.invalidate_photo_async(clean).await.ok();
    }
}
