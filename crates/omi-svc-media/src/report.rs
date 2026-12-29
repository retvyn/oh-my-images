use omi_core::model::{
    REPORT_STATUS_DISMISSED, REPORT_STATUS_PENDING, REPORT_STATUS_RESOLVED, REPORT_TARGET_ALBUM,
    REPORT_TARGET_PHOTO, REPORT_TARGET_SHARE, REPORT_TARGET_USER, Report,
};

use crate::common::*;

sql_consts!(
    REP_SHARE_SLUG_Q = "SELECT id, user_id FROM shares WHERE slug = $1 AND (expires_at IS NULL OR expires_at > now()) LIMIT 1",
    REP_SHARE_ID_Q = "SELECT id, user_id FROM shares WHERE (slug = $1 OR id = $2) AND (expires_at IS NULL OR expires_at > now()) LIMIT 1",
    REP_PHOTO_Q = "SELECT id, user_id FROM photo_routes WHERE id = $1 AND is_deleted = false AND visibility = 'public' AND scan_status = 'passed' AND (expires_at IS NULL OR expires_at > now())",
    REP_ALBUM_Q = "SELECT id, user_id FROM albums WHERE id = $1 AND is_public = true",
    REP_USER_Q = "SELECT id, id FROM users WHERE id = $1",
    REP_INS_Q = "INSERT INTO reports_hot (reporter_user_id, target_user_id, target_type, target_id, reason, status, created_at) VALUES ($1,$2,$3,$4,$5,'pending',$6) RETURNING id::text, reporter_user_id::text, target_user_id::text, target_type, target_id::text, reason, status, created_at",
    REP_COLS = "r.id::text, r.reporter_user_id::text, COALESCE(ru.username, ''), r.target_user_id::text, COALESCE(tu.username, ''), r.target_type, r.target_id::text, r.reason, r.status, r.created_at, 1::bigint",
    REP_USER_CNT_Q = "SELECT target_user_id::text, COUNT(*)::bigint FROM v_reports WHERE target_user_id = ANY($1) GROUP BY target_user_id",
);

priv_struct! { #[derive(Clone)] pub struct ReportService { pool: PgPool } }
impl_opaque_debug!(ReportService);

impl ReportService {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    pub async fn create_report(
        &self,
        rep_uid: OptS<'_>,
        tt: &str,
        target: &str,
        reason: &str,
    ) -> Res<Report> {
        let reason = reason.trim();
        chk(!reason.is_empty(), "report reason is required")?;
        let (rep_u, tt, targ) = (
            parse_optional_uuid(rep_uid)?,
            tt.trim().to_ascii_lowercase(),
            target.trim(),
        );
        let r = match tt.as_str() {
            REPORT_TARGET_SHARE => match Uuid::parse_str(targ) {
                Ok(id) => sql!(req self.pool, AppError::share_not_found, REP_SHARE_ID_Q, targ, id)?,
                Err(_) => sql!(req self.pool, AppError::share_not_found, REP_SHARE_SLUG_Q, targ)?,
            },
            REPORT_TARGET_PHOTO | REPORT_TARGET_ALBUM | REPORT_TARGET_USER => {
                let (q, nf): (&str, ErrFn) = match tt.as_str() {
                    REPORT_TARGET_PHOTO => (REP_PHOTO_Q, AppError::photo_not_found),
                    REPORT_TARGET_ALBUM => (REP_ALBUM_Q, AppError::album_not_found),
                    _ => (REP_USER_Q, AppError::user_not_found),
                };
                sql!(req self.pool, nf, q, req_u(targ, "target_id")?)?
            }
            _ => return Err(verr(format!("invalid report target_type {tt:?}"))),
        };
        let (rtid, tuid, now) = (r.get::<_, Uuid>(0), r.get::<_, Option<Uuid>>(1), Utc::now());
        tiering::ensure_months(&self.pool, now, &["reports_hot"]).await?;
        let row = sql!(one self.pool, REP_INS_Q, rep_u, tuid, tt, rtid, reason, now)?;
        Ok(
            from_row!(Report, &row, 0; id, reporter_user_id, target_user_id, target_type, target_id, reason, status, created_at;
            reporter_username: String::new(), target_username: String::new(), target_user_report_count: 1),
        )
    }

    pub async fn list_admin_reports(
        &self,
        pg: i64,
        pp: i64,
        st: &str,
        tt: &str,
        q: &str,
    ) -> Page<Report> {
        let mut p = SqlParams::new();
        push_ilike(&mut p, q, &["r.reason", "tu.username", "ru.username"]);
        p.push_nonempty(st, |i| format!("r.status = ${i}"));
        p.push_nonempty(tt, |i| format!("r.target_type = ${i}"));
        let fw = format!(
            "v_reports r LEFT JOIN users ru ON ru.id = r.reporter_user_id LEFT JOIN users tu ON tu.id = r.target_user_id {}",
            p.where_sql()
        );
        let (mut items, tot) = paged(&self.pool, (&fw, REP_COLS, "r.created_at DESC"), &mut p, (pg, pp, 20), |r| {
            from_row!(Report, r, 0; id, reporter_user_id, reporter_username, target_user_id, target_username, target_type, target_id, reason, status, created_at, target_user_report_count)
        })
        .await?;
        let tuids: Vec<Uuid> = sort_dedup(
            items
                .iter()
                .filter_map(|it| it.target_user_id.as_deref())
                .filter_map(|s| Uuid::parse_str(s).ok())
                .collect(),
        );
        if !tuids.is_empty() {
            let counts: HashMap<String, i64> = sql!(all self.pool, REP_USER_CNT_Q, tuids)?
                .into_iter()
                .map(|r| row_get!(r; String, i64))
                .collect();
            for item in &mut items {
                if let Some(ref uid) = item.target_user_id {
                    item.target_user_report_count = counts.get(uid).copied().unwrap_or(0);
                }
            }
        }
        Ok((items, tot))
    }

    pub async fn update_status(&self, rid_s: &str, status: &str) -> Res {
        let st = status.trim();
        ensure!(
            matches!(
                st,
                REPORT_STATUS_PENDING | REPORT_STATUS_RESOLVED | REPORT_STATUS_DISMISSED
            ),
            verr(format!("invalid report status {st:?}"))
        );
        sql!(exec_req self.pool, AppError::report_not_found, "UPDATE reports_hot SET status = $2 WHERE id = $1", req_u(rid_s, "report_id")?, st)
    }

    pub async fn delete(&self, rid_s: &str) -> Res {
        sql!(exec_req self.pool, AppError::report_not_found, "DELETE FROM reports_hot WHERE id = $1", req_u(rid_s, "report_id")?)
    }
}
