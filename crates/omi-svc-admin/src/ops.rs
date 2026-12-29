use std::str::FromStr;

use omi_core::model::{
    FEEDBACK_STATUS_PENDING as FB_PEND, FEEDBACK_STATUS_RESOLVED as FB_RES,
    FEEDBACK_STATUS_REVIEWED as FB_REV, Feedback, Notice, Notification, Page as OmiPage, PageType,
};
use omi_core::tiering::ensure_months;

use crate::util::*;

const PUBLIC_CACHE_TTL: Dur = Dur::from_secs(30);
const PUBLIC_PAGE_LIMIT: usize = 200;

sql_consts!(
    NOTICE_COLS = "id::text, title, content, is_pinned, is_popup, is_enabled, created_at",
    NOTICE_PUB = "SELECT id::text, title, content, is_pinned, is_popup, is_enabled, created_at FROM notices WHERE is_enabled = true ORDER BY is_pinned DESC, created_at DESC LIMIT 50",
    PAGE_COLS = "id::text, type, slug, name, icon, title, content, url, is_show, show_in_nav, show_in_footer, footer_group, sort_order, created_at",
    PAGE_PUB = "SELECT id::text, type, slug, name, icon, title, content, url, is_show, show_in_nav, show_in_footer, footer_group, sort_order, created_at FROM pages WHERE is_show = true ORDER BY sort_order ASC, created_at ASC LIMIT 200",
    PAGE_SLUG = "SELECT id::text, type, slug, name, icon, title, content, url, is_show, show_in_nav, show_in_footer, footer_group, sort_order, created_at FROM pages WHERE slug = $1 AND is_show = true",
    NOTIF_COLS = "id::text, user_id::text, type, data, read_at, created_at",
    NOTIF_INS = "INSERT INTO notifications_hot (user_id, type, data, created_at) VALUES ($1,$2,$3,$4) RETURNING id::text, user_id::text, type, data, read_at, created_at",
    NOTIF_UNREAD = "SELECT COUNT(*) FROM notifications_hot WHERE user_id = $1 AND read_at IS NULL",
    NOTIF_COLD = "SELECT id, user_id, type, data FROM v_notifications WHERE is_hot = false AND read_at IS NULL AND user_id = $1 AND ($2::uuid IS NULL OR id = $2)",
    NOTIF_READ1 = "UPDATE notifications_hot SET read_at = now() WHERE id = $1 AND user_id = $2 AND read_at IS NULL",
    NOTIF_READA =
        "UPDATE notifications_hot SET read_at = now() WHERE user_id = $1 AND read_at IS NULL",
    FB_INS = "INSERT INTO feedbacks_hot (user_id, contact, content, status, created_at) VALUES ($1,$2,$3,$4,$5) RETURNING id::text, user_id::text, contact, content, status, created_at",
    FB_UPD = "UPDATE feedbacks_hot SET status = $2 WHERE id = $1 RETURNING id::text, user_id::text, contact, content, status, created_at",
    TELEM_SQL = "WITH pal AS (SELECT COUNT(*) AS reqs, COALESCE(SUM(bytes_sent), 0)::bigint AS bytes FROM v_photo_access_logs WHERE accessed_at >= now() - interval '24 hours') SELECT (SELECT COUNT(*) FROM notices WHERE is_enabled = true), (SELECT COUNT(*) FROM pages WHERE is_show = true), (SELECT COUNT(*) FROM v_feedbacks WHERE status = 'pending'), (SELECT COUNT(*) FROM v_audit_logs WHERE occurred_at >= now() - interval '24 hours'), pal.reqs, pal.bytes, (SELECT COUNT(*) FROM jobs), (SELECT COUNT(*) FROM failed_jobs) FROM pal",
    COLD_INS = "INSERT INTO notifications_hot (id, user_id, type, data, read_at, created_at) SELECT id, uid, tp, dt, $5, $5 FROM unnest($1::uuid[], $2::uuid[], $3::text[], $4::jsonb[]) AS v(id, uid, tp, dt) ON CONFLICT DO NOTHING",
    COLD_TOMB = "INSERT INTO ducklake_catalog.tombstones (table_name, row_id, superseded_before) SELECT 'notifications', id, $2 FROM unnest($1::uuid[]) AS id ON CONFLICT (table_name, row_id) DO UPDATE SET superseded_before = GREATEST(ducklake_catalog.tombstones.superseded_before, EXCLUDED.superseded_before)",
);
const NOTICE_SPEC: UpsertSpec = (
    "notices",
    "title, content, is_pinned, is_popup, is_enabled",
    NOTICE_COLS,
    false,
);
const PAGE_SPEC: UpsertSpec = (
    "pages",
    "type, slug, name, icon, title, content, url, is_show, show_in_nav, show_in_footer, footer_group, sort_order",
    PAGE_COLS,
    false,
);
const FB_LIST_Q: PageSpec = (
    "v_feedbacks f LEFT JOIN users u ON u.id = f.user_id",
    "f.id::text, f.user_id::text, COALESCE(u.username, ''), f.contact, f.content, f.status, f.created_at",
    "f.created_at DESC",
);
const AUDIT_Q: PageSpec = (
    "v_audit_logs",
    "occurred_at, actor_id::text, actor_role, action, target_type, target_id, host(ip), detail, is_hot",
    "occurred_at DESC",
);

err_fns!(
    notice_nf => AppError::not_found("NOT_FOUND", "notice not found"),
    page_nf => AppError::not_found("NOT_FOUND", "page not found"),
    page_dup => AppError::slug_conflict("page slug already exists"),
    fb_nf => AppError::not_found("NOT_FOUND", "feedback not found"),
    notif_nf => AppError::not_found("NOT_FOUND", "notification not found"),
);

pub_dto! {
    #[derive(Default)] #[serde(default)] pub struct NoticeUpsertInput { pub title: String, pub content: String, pub is_pinned: Option<bool>, pub is_popup: Option<bool>, pub is_enabled: Option<bool> }
    #[derive(Default)] #[serde(default)] pub struct PageUpsertInput { #[serde(rename = "type")] pub page_type: String, pub slug: String, pub name: String, pub icon: String, pub title: String, pub content: String, pub url: String, pub is_show: Option<bool>, pub show_in_nav: Option<bool>, pub show_in_footer: Option<bool>, pub footer_group: Option<String>, pub sort_order: i32 }
    #[derive(PartialEq)] pub struct AuditLogItem { pub occurred_at: Ts, #[serde(default, skip_serializing_if = "Option::is_none")] pub actor_id: Option<String>, pub actor_role: String, pub action: String, pub target_type: String, pub target_id: String, #[serde(default, skip_serializing_if = "Option::is_none")] pub ip: Option<String>, pub detail: Value, pub is_hot: bool }
    #[derive(PartialEq, Eq)] pub struct OpsTelemetrySummary { pub active_notices: i64, pub visible_pages: i64, pub pending_feedbacks: i64, pub audit_logs_24h: i64, pub delivery_requests_24h: i64, pub delivery_bytes_24h: i64, pub queued_jobs: i64, pub failed_jobs: i64 }
}
data_structs! {
    struct OpsCache { notices: SnapCache<Vec<Notice>>, pages: SnapCache<Vec<OmiPage>> }
    #[derive(Clone)] pub struct OpsService { pool: PgPool, cache: Arc<OpsCache> }
}
impl_opaque_debug!(OpsService);

impl OpsService {
    pub fn new(pool: PgPool) -> Self {
        Self {
            pool,
            cache: Arc::new(OpsCache {
                notices: SnapCache::new(PUBLIC_CACHE_TTL),
                pages: SnapCache::new(PUBLIC_CACHE_TTL),
            }),
        }
    }

    crud_fwd!(get_notice => "notices", NOTICE_COLS, notice_nf, scan_notice; create_notice, update_notice => upsert_notice(NoticeUpsertInput) -> Notice);
    crud_fwd!(get_page => "pages", PAGE_COLS, page_nf, scan_page; create_page, update_page => upsert_page(PageUpsertInput) -> OmiPage);

    pub async fn delete_notice(&self, id: &str) -> Res {
        sql!(exec_req self.pool, notice_nf, "DELETE FROM notices WHERE id = $1", parse_uuid_or(id, notice_nf)?)?;
        self.cache.notices.invalidate();
        Ok(())
    }
    pub async fn delete_page(&self, id: &str) -> Res {
        sql!(exec_req self.pool, page_nf, "DELETE FROM pages WHERE id = $1", parse_uuid_or(id, page_nf)?)?;
        self.cache.pages.invalidate();
        Ok(())
    }

    pub async fn list_public_notices(&self) -> Res<Vec<Notice>> {
        let snap = self
            .cache
            .notices
            .get_or_load(false, || async {
                sql!(map self.pool, scan_notice, NOTICE_PUB)
            })
            .await?;
        Ok((*snap).clone())
    }
    pub async fn list_admin_notices(&self, pg: i64, pp: i64) -> Page<Notice> {
        let q = ("notices", NOTICE_COLS, "is_pinned DESC, created_at DESC");
        paged(&self.pool, q, &mut SqlParams::new(), (pg, pp), scan_notice).await
    }

    async fn upsert_notice(&self, eid: OptS<'_>, mut r: NoticeUpsertInput) -> Res<Notice> {
        let (d, pk) = match eid {
            None => {
                (r.title, r.content) = (r.title.trim().into(), r.content.trim().into());
                let ok = !r.title.is_empty() && r.title.len() <= 200 && !r.content.is_empty();
                chk(ok, "title (1..200) and content are required")?;
                ((false, false, true), None)
            }
            Some(id) => {
                let ex = self.get_notice(id).await?;
                (r.title, r.content) =
                    (str_or(&r.title, &ex.title), str_or(&r.content, &ex.content));
                (
                    (ex.is_pinned, ex.is_popup, ex.is_enabled),
                    Some(parse_uuid_or(id, notice_nf)?),
                )
            }
        };
        let (pin, pop, en) = (
            r.is_pinned.unwrap_or(d.0),
            r.is_popup.unwrap_or(d.1),
            r.is_enabled.unwrap_or(d.2),
        );
        let v = args!(r.title, r.content, pin, pop, en);
        let row = pool_upsert(&self.pool, pk, NOTICE_SPEC, v, (None, notice_nf)).await?;
        self.cache.notices.invalidate();
        Ok(scan_notice(&row))
    }

    pub async fn list_public_pages(&self) -> Res<Vec<OmiPage>> {
        let snap = self
            .cache
            .pages
            .get_or_load(false, || async { sql!(map self.pool, scan_page, PAGE_PUB) })
            .await?;
        Ok((*snap).clone())
    }
    pub async fn get_public_page_by_slug(&self, slug: &str) -> Res<OmiPage> {
        let slug = slug.trim();
        let (hit, truncated) = self
            .cache
            .pages
            .with_or_load(
                false,
                || async { sql!(map self.pool, scan_page, PAGE_PUB) },
                |pages| {
                    (
                        pages.iter().find(|p| p.slug == slug).cloned(),
                        pages.len() >= PUBLIC_PAGE_LIMIT,
                    )
                },
            )
            .await?;
        if let Some(page) = hit {
            return Ok(page);
        }
        ret_if!(!truncated, Err(page_nf()));
        sql!(req_map self.pool, page_nf, scan_page, PAGE_SLUG, slug)
    }
    pub async fn list_admin_pages(&self, pg: i64, pp: i64) -> Page<OmiPage> {
        let q = ("pages", PAGE_COLS, "sort_order ASC, created_at DESC");
        paged(&self.pool, q, &mut SqlParams::new(), (pg, pp), scan_page).await
    }

    async fn upsert_page(&self, eid: OptS<'_>, mut r: PageUpsertInput) -> Res<OmiPage> {
        let (mut def_show, mut def_nav, mut def_footer, mut def_grp, mut pk) =
            (true, false, true, String::new(), None);
        if let Some(id) = eid {
            let ex = self.get_page(id).await?;
            r.page_type = str_or(&r.page_type, &ex.page_type);
            (r.slug, r.name) = (str_or(&r.slug, &ex.slug), str_or(&r.name, &ex.name));
            (def_show, def_nav, def_footer, def_grp, pk) = (
                ex.is_show,
                ex.show_in_nav,
                ex.show_in_footer,
                ex.footer_group,
                Some(parse_uuid_or(id, page_nf)?),
            );
        }
        let pt_raw = str_or(
            &r.page_type.to_ascii_lowercase(),
            PageType::Internal.as_str(),
        );
        let page_type = PageType::from_str(&pt_raw)
            .map_err(|_| verr("page type must be 'internal' or 'external'"))?;
        r.page_type = page_type.as_str().into();
        r.slug = normalize_target(&r.slug).trim_matches('/').into();
        for s in [&mut r.name, &mut r.icon, &mut r.title, &mut r.url] {
            *s = s.trim().into();
        }
        if page_type == PageType::Internal {
            r.url.clear();
        }
        let ok = !r.slug.is_empty()
            && r.slug.len() <= 64
            && !r.name.is_empty()
            && (page_type != PageType::External || !r.url.is_empty());
        chk(ok, "invalid slug, name, or external url")?;
        if !r.url.is_empty() {
            let lo = r.url.to_ascii_lowercase();
            let safe = lo.starts_with("https://")
                || lo.starts_with("http://")
                || (r.url.starts_with('/') && !r.url.starts_with("//"));
            chk(safe, "page url must use http(s):// or relative /path")?;
        }
        let show = r.is_show.unwrap_or(def_show);
        let show_in_nav = r.show_in_nav.unwrap_or(def_nav);
        let show_in_footer = r.show_in_footer.unwrap_or(def_footer);
        let footer_group = if show_in_footer {
            truncate_utf8(r.footer_group.as_deref().unwrap_or(&def_grp).trim(), 64).to_string()
        } else {
            String::new()
        };
        chk(
            !footer_group.to_ascii_lowercase().contains("<script"),
            "unsafe footer_group",
        )?;
        let v = args!(
            r.page_type,
            r.slug,
            r.name,
            r.icon,
            r.title,
            r.content,
            r.url,
            show,
            show_in_nav,
            show_in_footer,
            footer_group,
            r.sort_order
        );
        let row = pool_upsert(&self.pool, pk, PAGE_SPEC, v, (Some(page_dup), page_nf)).await?;
        self.cache.pages.invalidate();
        Ok(scan_page(&row))
    }

    pub async fn create_feedback(
        &self,
        uid: OptS<'_>,
        contact: &str,
        content: &str,
    ) -> Res<Feedback> {
        let (c, body) = (truncate_utf8(contact.trim(), 128), content.trim());
        chk(!body.is_empty(), "feedback content is required")?;
        let (u, now) = (parse_optional_uuid(uid)?, Utc::now());
        ensure_months(&self.pool, now, &["feedbacks_hot"]).await?;
        Ok(scan_fb_hot(
            &sql!(one self.pool, FB_INS, u, c, body, FB_PEND, now)?,
        ))
    }
    pub async fn list_admin_feedbacks(&self, st: &str, pg: i64, pp: i64) -> Page<Feedback> {
        let mut p = SqlParams::new();
        p.push_nonempty(&st.to_ascii_lowercase(), |i| format!("f.status = ${i}"));
        paged(&self.pool, FB_LIST_Q, &mut p, (pg, pp), |r| {
            from_row!(Feedback, r, 0; id, user_id, username, contact, content, status, created_at)
        }).await
    }
    pub async fn update_feedback_status(&self, id: &str, status: &str) -> Res<Feedback> {
        let (fid, st) = (parse_uuid_or(id, fb_nf)?, normalize_target(status));
        let ok = matches!(st.as_str(), FB_PEND | FB_REV | FB_RES);
        ensure!(ok, verr(format!("invalid feedback status {st:?}")));
        sql!(req_map self.pool, fb_nf, scan_fb_hot, FB_UPD, fid, st)
    }
    pub async fn delete_feedback(&self, id: &str) -> Res {
        sql!(exec_req self.pool, fb_nf, "DELETE FROM feedbacks_hot WHERE id = $1", parse_uuid_or(id, fb_nf)?)
    }

    pub async fn create_notification(
        &self,
        uid: &str,
        typ: &str,
        data: Option<&JMap>,
    ) -> Res<Notification> {
        let (u, now) = (user_uuid(uid)?, Utc::now());
        let dv = data.map_or_else(|| json!({}), |m| Value::Object(m.clone()));
        ensure_months(&self.pool, now, &["notifications_hot"]).await?;
        Ok(scan_notif(
            &sql!(one self.pool, NOTIF_INS, u, typ, dv, now)?,
        ))
    }
    pub async fn count_unread_notifications(&self, uid: &str) -> Res<i64> {
        let u = user_uuid(uid)?;
        self.pool.q_val::<i64>(NOTIF_UNREAD, args!(u)).await
    }
    pub async fn list_notifications(
        &self,
        uid: &str,
        unread: bool,
        p: i64,
        pp: i64,
    ) -> Res<(Vec<Notification>, i64)> {
        let u = user_uuid(uid)?;
        let mut sp = SqlParams::new();
        sp.push(|i| format!("user_id = ${i}"), u);
        if unread {
            sp.push_raw("read_at IS NULL");
        }
        let q = ("v_notifications", NOTIF_COLS, "created_at DESC");
        paged(&self.pool, q, &mut sp, (p, pp), scan_notif).await
    }
    async fn mark_cold_read(&self, uid: Uuid, nid: Option<Uuid>) -> Res<i64> {
        let lk = format!("omi:cold_notif:{uid}");
        with_advisory_lock(&self.pool, &lk, || async {
            let rows = sql!(all self.pool, NOTIF_COLD, uid, nid)?;
            ret_if!(rows.is_empty(), Ok(0));
            let now = Utc::now();
            ensure_months(&self.pool, now, &["notifications_hot"]).await?;
            let (mut ids, mut uids, mut tps, mut dts) =
                (Vec::new(), Vec::new(), Vec::new(), Vec::new());
            for r in &rows {
                ids.push(r.get::<_, Uuid>(0));
                uids.push(r.get::<_, Uuid>(1));
                tps.push(r.get::<_, String>(2));
                dts.push(r.get::<_, Value>(3));
            }
            try_tx!(self.pool, |tx| {
                sql!(exec tx, COLD_INS, ids, uids, tps, dts, now)?;
                sql!(exec tx, COLD_TOMB, ids, now)?;
                Ok(ids.len() as i64)
            })
        })
        .await
    }
    pub async fn mark_notification_read(&self, uid: &str, nid: &str) -> Res {
        let (u, n) = (user_uuid(uid)?, parse_uuid_or(nid, notif_nf)?);
        if sql!(exec self.pool, NOTIF_READ1, n, u)? == 0 {
            self.mark_cold_read(u, Some(n)).await?;
        }
        Ok(())
    }
    pub async fn mark_all_notifications_read(&self, uid: &str) -> Res<i64> {
        let u = user_uuid(uid)?;
        Ok(sql!(exec self.pool, NOTIF_READA, u)? as i64 + self.mark_cold_read(u, None).await?)
    }

    pub async fn list_audit_logs(
        &self,
        act: OptS<'_>,
        a: OptS<'_>,
        t: OptS<'_>,
        p: i64,
        pp: i64,
    ) -> Page<AuditLogItem> {
        let mut sp = SqlParams::new();
        if let Some(u) = parse_optional_uuid(act)? {
            sp.push(|i| format!("actor_id = ${i}"), u);
        }
        sp.push_nonempty(a.unwrap_or(""), |i| format!("action = ${i}"));
        sp.push_nonempty(t.unwrap_or(""), |i| format!("target_type = ${i}"));
        paged(&self.pool, AUDIT_Q, &mut sp, (p, pp), |r| {
            from_row!(AuditLogItem, r, 0; occurred_at, actor_id, actor_role, action, target_type, target_id, ip, detail, is_hot)
        }).await
    }
    pub async fn get_ops_telemetry(&self) -> Res<OpsTelemetrySummary> {
        let r = sql!(one self.pool, TELEM_SQL)?;
        Ok(
            from_row!(OpsTelemetrySummary, &r, 0; active_notices, visible_pages, pending_feedbacks, audit_logs_24h, delivery_requests_24h, delivery_bytes_24h, queued_jobs, failed_jobs),
        )
    }
}

fn scan_notice(r: &Row) -> Notice {
    from_row!(Notice, r, 0; id, title, content, is_pinned, is_popup, is_enabled, created_at)
}
fn scan_page(r: &Row) -> OmiPage {
    from_row!(OmiPage, r, 0; id, page_type, slug, name, icon, title, content, url, is_show, show_in_nav, show_in_footer, footer_group, sort_order, created_at)
}
fn scan_fb_hot(r: &Row) -> Feedback {
    from_row!(Feedback, r, 0; id, user_id, contact, content, status, created_at; username: String::new())
}
fn scan_notif(r: &Row) -> Notification {
    from_row!(Notification, r, 0; id, user_id, notification_type, data, read_at, created_at)
}
