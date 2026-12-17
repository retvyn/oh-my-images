use omi_core::model::{
    TICKET_STATUS_CLOSED as TK_CLOSED, TICKET_STATUS_OPEN as TK_OPEN,
    TICKET_STATUS_REPLIED as TK_REP, Ticket, TicketReply,
};
use omi_core::tiering::{Rehydrator, TicketPatch, TieringError, ensure_months};

use crate::util::*;

const TK_LIST_Q: PageSpec = (
    "v_tickets t LEFT JOIN users u ON u.id = t.user_id",
    "t.id::text, t.issue_no, t.user_id::text, COALESCE(u.username, ''), COALESCE(u.email, ''), t.subject, t.content, t.status, t.closed_at, t.created_at, t.is_hot",
    "t.created_at DESC",
);
const TK_SRCH: &[&str] = &["t.issue_no", "t.subject", "COALESCE(u.username, '')"];
macro_rules! tk_get_sql {
    ($cond:literal) => {
        concat!(
            "SELECT t.id::text, t.issue_no, t.user_id::text, COALESCE(u.username, ''), COALESCE(u.email, ''), t.subject, t.content, t.status, t.closed_at, t.created_at, t.is_hot, ",
            "COALESCE((SELECT json_agg(json_build_object('id', r.id::text, 'ticket_id', r.ticket_id::text, 'user_id', r.user_id::text, 'username', COALESCE(ru.username, ''), 'is_admin', r.is_admin, 'content', r.content, 'created_at', r.created_at) ORDER BY r.created_at ASC) FROM v_ticket_replies r LEFT JOIN users ru ON ru.id = r.user_id WHERE r.ticket_id = t.id), '[]'::json) ",
            "FROM v_tickets t LEFT JOIN users u ON u.id = t.user_id WHERE ",
            $cond,
            " ORDER BY t.created_at DESC LIMIT 1"
        )
    };
}
const TK_GET_ID: &str = tk_get_sql!("t.id = $1");
const TK_GET_NO: &str = tk_get_sql!("t.issue_no = $1");
sql_consts!(
    TK_CREATE = "WITH ins AS (INSERT INTO tickets_hot (issue_no, user_id, subject, content, status, created_at) VALUES ($1,$2,$3,$4,$5,$6) RETURNING *, true AS is_hot) SELECT t.id::text, t.issue_no, t.user_id::text, COALESCE(u.username, ''), COALESCE(u.email, ''), t.subject, t.content, t.status, t.closed_at, t.created_at, t.is_hot FROM ins t LEFT JOIN users u ON u.id = t.user_id",
    TK_META_ID = "SELECT id::text, issue_no, user_id::text, subject FROM v_tickets WHERE id = $1 ORDER BY created_at DESC LIMIT 1",
    TK_META_NO = "SELECT id::text, issue_no, user_id::text, subject FROM v_tickets WHERE issue_no = $1 ORDER BY created_at DESC LIMIT 1",
    TK_ST = "SELECT status FROM v_tickets WHERE id = $1 ORDER BY created_at DESC LIMIT 1",
    TK_REPLY = "INSERT INTO ticket_replies_hot (ticket_id, user_id, is_admin, content, created_at) VALUES ($1,$2,$3,$4,$5)",
);

err_fns!(ticket_nf => AppError::ticket_not_found("ticket not found"));

data_structs! { #[derive(Clone)] pub struct TicketService { pool: PgPool, rehydrator: Rehydrator } }
impl_opaque_debug!(TicketService);

impl TicketService {
    pub fn new(pool: PgPool) -> Self {
        Self {
            rehydrator: Rehydrator::new(pool.clone()),
            pool,
        }
    }

    pub async fn create_ticket(&self, uid: &str, subj: &str, content: &str) -> Res<Ticket> {
        let (u, s, body, now) = (user_uuid(uid)?, subj.trim(), content.trim(), Utc::now());
        chk(
            !s.is_empty() && s.len() <= 200 && !body.is_empty(),
            "subject (1..200) and content are required",
        )?;
        ensure_months(&self.pool, now, &["tickets_hot"]).await?;
        let no = generate_prefixed_no("TKT", now, "%Y%m%d", 4);
        let row = sql!(one self.pool, TK_CREATE, no, u, s, body, TK_OPEN, now)?;
        Ok(scan_ticket(&row, Vec::new()))
    }

    pub async fn list_user_tickets(&self, uid: &str, st: &str, p: i64, pp: i64) -> Page<Ticket> {
        self.list_tickets(uid, st, "", p, pp).await
    }
    pub async fn list_admin_tickets(&self, st: &str, q: &str, p: i64, pp: i64) -> Page<Ticket> {
        self.list_tickets("", st, q, p, pp).await
    }
    async fn list_tickets(&self, uid: &str, st: &str, q: &str, p: i64, pp: i64) -> Page<Ticket> {
        let mut sp = SqlParams::new();
        push_ilike(&mut sp, q, TK_SRCH);
        if !uid.trim().is_empty() {
            sp.push(|i| format!("t.user_id = ${i}"), user_uuid(uid)?);
        }
        sp.push_nonempty(&st.to_ascii_lowercase(), |i| format!("t.status = ${i}"));
        paged(&self.pool, TK_LIST_Q, &mut sp, (p, pp), |r| {
            scan_ticket(r, Vec::new())
        })
        .await
    }

    pub async fn get_ticket(&self, key: &str, viewer: &str, adm: bool) -> Res<Ticket> {
        let r = if let Ok(tid) = Uuid::parse_str(key) {
            sql!(req self.pool, ticket_nf, TK_GET_ID, tid)?
        } else {
            sql!(req self.pool, ticket_nf, TK_GET_NO, key)?
        };
        let tk = scan_ticket(
            &r,
            serde_json::from_value(r.get::<_, Value>(11)).unwrap_or_default(),
        );
        ensure!(
            adm || tk.user_id == viewer,
            AppError::forbidden("FORBIDDEN", "forbidden")
        );
        Ok(tk)
    }

    async fn mutate_ticket(
        &self,
        (key, actor, adm): (&str, &str, bool),
        ev: &str,
        rep: Option<(Uuid, String)>,
        patch: TicketPatch,
        now: Ts,
    ) -> Res<Ticket> {
        let r = if let Ok(tid) = Uuid::parse_str(key) {
            sql!(req self.pool, ticket_nf, TK_META_ID, tid)?
        } else {
            sql!(req self.pool, ticket_nf, TK_META_NO, key)?
        };
        let (tk_id, issue_no, owner, subj): (String, String, String, String) =
            (r.get(0), r.get(1), r.get(2), r.get(3));
        ensure!(
            adm || owner == actor,
            AppError::forbidden("FORBIDDEN", "forbidden")
        );
        let tid = parse_uuid_or(&tk_id, ticket_nf)?;
        let lk = format!("omi:ticket:{tk_id}");
        let notified = with_advisory_lock(&self.pool, &lk, || async {
            if sql!(req_val String; self.pool, ticket_nf, TK_ST, tid)? == TK_CLOSED {
                ensure!(
                    rep.is_none(),
                    AppError::ticket_closed("ticket is already closed")
                );
                return Ok(false);
            }
            // CE-F4: Rehydrate/patch ticket row BEFORE inserting into `ticket_replies_hot`.
            self.rehydrator
                .rehydrate_ticket(&tk_id, patch)
                .await
                .map_err(|e| match e {
                    TieringError::RowNotFound => ticket_nf(),
                    other => other.into(),
                })?;
            if let Some((au, body)) = &rep {
                sql!(exec self.pool, TK_REPLY, tid, au, adm, body, now)?;
            }
            Ok(true)
        })
        .await?;
        if notified
            && adm
            && owner != actor
            && let Ok(ow) = Uuid::parse_str(&owner)
        {
            let d = json!({ "issue_no": issue_no, "subject": subj });
            insert_notification_best_effort(&self.pool, ow, ev, &d, now).await;
        }
        self.get_ticket(&issue_no, actor, adm).await
    }

    pub async fn reply_ticket(&self, k: &str, act: &str, adm: bool, content: &str) -> Res<Ticket> {
        let body = content.trim().to_string();
        chk(!body.is_empty(), "reply content is required")?;
        let (au, now) = (user_uuid(act)?, Utc::now());
        ensure_months(&self.pool, now, &["ticket_replies_hot"]).await?;
        let patch = TicketPatch {
            status: Some(if adm { TK_REP } else { TK_OPEN }.into()),
            ..Default::default()
        };
        self.mutate_ticket(
            (k, act, adm),
            "ticket_replied",
            Some((au, body)),
            patch,
            now,
        )
        .await
    }

    pub async fn close_ticket(&self, k: &str, act: &str, adm: bool) -> Res<Ticket> {
        let now = Utc::now();
        let patch = TicketPatch {
            status: Some(TK_CLOSED.into()),
            closed_at: Some(now),
            ..Default::default()
        };
        self.mutate_ticket((k, act, adm), "ticket_closed", None, patch, now)
            .await
    }
}

fn scan_ticket(r: &Row, replies: Vec<TicketReply>) -> Ticket {
    from_row!(Ticket, r, 0; id, issue_no, user_id, username, email, subject, content, status, closed_at, created_at, is_hot; replies: replies)
}
