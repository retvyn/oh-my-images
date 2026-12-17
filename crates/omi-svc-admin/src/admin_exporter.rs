use std::fmt::Write as _;
use std::fs::{self, File};
use std::io::{BufWriter, Cursor, Seek, Write};

use omi_core::model::{
    ADMIN_EXPORT_STATUS_COMPLETED as ST_DONE, ADMIN_EXPORT_STATUS_EXPIRED as ST_EXP,
    ADMIN_EXPORT_STATUS_FAILED as ST_FAIL, ADMIN_EXPORT_STATUS_PENDING as ST_PEND,
    ADMIN_EXPORT_STATUS_RUNNING as ST_RUN, AdminExport,
};
use omi_core::tiering::ensure_months;
use omi_core::worker::{EnqueueOptions, QUEUE_DEFAULT, QueueClient};
use tokio::sync::mpsc;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

use crate::util::*;

pub const JOB_TYPE_ADMIN_EXPORT: &str = "admin_export";
pub const ADMIN_EXPORT_TTL_DAYS: i64 = 7;

const EXP_LIST_Q: PageSpec = (
    "v_admin_exports",
    "id::text, admin_user_id::text, resource_type, format, file_path, status, expires_at, created_at",
    "created_at DESC",
);
sql_consts!(
    EXP_GET = "SELECT id::text, admin_user_id::text, resource_type, format, file_path, status, expires_at, created_at FROM v_admin_exports WHERE id = $1 ORDER BY created_at DESC LIMIT 1",
    EXP_ACT = "SELECT id::text, admin_user_id::text, resource_type, format, file_path, status, expires_at, created_at FROM admin_exports_hot WHERE admin_user_id=$1 AND resource_type=$2 AND format=$3 AND status IN ('pending','running') AND expires_at > now() ORDER BY created_at DESC LIMIT 1",
    EXP_INS = "INSERT INTO admin_exports_hot (admin_user_id, resource_type, format, status, expires_at, created_at) VALUES ($1,$2,$3,$4,$5,$6) RETURNING id::text, admin_user_id::text, resource_type, format, file_path, status, expires_at, created_at",
    EXP_CLAIM = "UPDATE admin_exports_hot SET status = $2, file_path = '' WHERE id = $1 AND status IN ('pending','failed','running') AND expires_at > now() RETURNING id::text, admin_user_id::text, resource_type, format, file_path, status, expires_at, created_at",
    EXP_ST = "SELECT status FROM admin_exports_hot WHERE id = $1 ORDER BY created_at DESC LIMIT 1",
    EXP_DONE = "UPDATE admin_exports_hot SET status = $2, file_path = $3 WHERE id = $1 AND status <> 'expired'",
    EXP_FAIL = "UPDATE admin_exports_hot SET status = $2 WHERE id = $1 AND status <> 'expired'",
    EXP_EXP_SEL = "SELECT id FROM admin_exports_hot WHERE expires_at <= now() AND (status != $1 OR COALESCE(file_path, '') <> '')",
    EXP_EXP_ONE = "SELECT COALESCE(file_path, ''), status FROM admin_exports_hot WHERE id = $1 AND expires_at <= now() AND (status != $2 OR COALESCE(file_path, '') <> '') ORDER BY created_at DESC LIMIT 1",
    EXP_EXP_CLEAR = "UPDATE admin_exports_hot SET status = $2, file_path = '' WHERE id = $1",
    EXP_EXP_KEEP = "UPDATE admin_exports_hot SET status = $2 WHERE id = $1",
);

err_fns!(export_nf => AppError::export_not_found("export task not found"));

struct ExportSpec {
    resource_type: &'static str,
    from_sql: &'static str,
    select_sql: &'static str,
    created_col: &'static str,
    headers: &'static [&'static str],
}

const EXPORT_SPECS: &[ExportSpec] = &[
    ExportSpec {
        resource_type: "users",
        from_sql: "users",
        select_sql: "id::text, username, COALESCE(email,''), COALESCE(phone,''), role, status::text, base_capacity::text, used_capacity::text",
        created_col: "created_at",
        headers: &[
            "id",
            "username",
            "email",
            "phone",
            "role",
            "status",
            "base_capacity",
            "used_capacity",
            "created_at",
        ],
    },
    ExportSpec {
        resource_type: "groups",
        from_sql: "groups",
        select_sql: "id::text, name, is_default::text, is_guest::text",
        created_col: "created_at",
        headers: &["id", "name", "is_default", "is_guest", "created_at"],
    },
    ExportSpec {
        resource_type: "storages",
        from_sql: "storages",
        select_sql: "id::text, name, prefix, provider, is_enabled::text",
        created_col: "created_at",
        headers: &[
            "id",
            "name",
            "prefix",
            "provider",
            "is_enabled",
            "created_at",
        ],
    },
    ExportSpec {
        resource_type: "photos",
        from_sql: "photo_routes pr JOIN file_blobs fb ON fb.id = pr.blob_id WHERE pr.is_deleted = false",
        select_sql: "pr.id::text, pr.short_key, COALESCE(pr.user_id::text,''), pr.visibility, pr.scan_status, fb.mime_type, fb.size_bytes::text, fb.width::text, fb.height::text",
        created_col: "pr.created_at",
        headers: &[
            "id",
            "short_key",
            "user_id",
            "visibility",
            "scan_status",
            "mime_type",
            "size_bytes",
            "width",
            "height",
            "created_at",
        ],
    },
    ExportSpec {
        resource_type: "orders",
        from_sql: "v_orders",
        select_sql: r#"id::text, trade_no, user_id::text, plan_id::text, amount_cents::text, discount_cents::text, payable_cents::text, currency, status, COALESCE(to_char(paid_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS"Z"'), '')"#,
        created_col: "created_at",
        headers: &[
            "id",
            "trade_no",
            "user_id",
            "plan_id",
            "amount_cents",
            "discount_cents",
            "payable_cents",
            "currency",
            "status",
            "paid_at",
            "created_at",
        ],
    },
    ExportSpec {
        resource_type: "reports",
        from_sql: "v_reports",
        select_sql: "id::text, COALESCE(reporter_user_id::text,''), COALESCE(target_user_id::text,''), target_type, target_id::text, reason, status",
        created_col: "created_at",
        headers: &[
            "id",
            "reporter_user_id",
            "target_user_id",
            "target_type",
            "target_id",
            "reason",
            "status",
            "created_at",
        ],
    },
    ExportSpec {
        resource_type: "violations",
        from_sql: "v_violations",
        select_sql: "id::text, photo_id::text, COALESCE(user_id::text,''), reason, confidence::text, review_status",
        created_col: "created_at",
        headers: &[
            "id",
            "photo_id",
            "user_id",
            "reason",
            "confidence",
            "review_status",
            "created_at",
        ],
    },
    ExportSpec {
        resource_type: "tickets",
        from_sql: "v_tickets",
        select_sql: r#"id::text, issue_no, user_id::text, subject, status, COALESCE(to_char(closed_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS"Z"'), '')"#,
        created_col: "created_at",
        headers: &[
            "id",
            "issue_no",
            "user_id",
            "subject",
            "status",
            "closed_at",
            "created_at",
        ],
    },
    ExportSpec {
        resource_type: "coupons",
        from_sql: "coupons",
        select_sql: "id::text, code, discount_type, discount_value::text, COALESCE(max_uses::text,''), used_count::text, is_enabled::text",
        created_col: "created_at",
        headers: &[
            "id",
            "code",
            "discount_type",
            "discount_value",
            "max_uses",
            "used_count",
            "is_enabled",
            "created_at",
        ],
    },
    ExportSpec {
        resource_type: "albums",
        from_sql: "albums",
        select_sql: "id::text, user_id::text, name, is_public::text, photo_count::text",
        created_col: "created_at",
        headers: &[
            "id",
            "user_id",
            "name",
            "is_public",
            "photo_count",
            "created_at",
        ],
    },
    ExportSpec {
        resource_type: "shares",
        from_sql: "shares",
        select_sql: r#"id::text, slug, user_id::text, title, views::text, COALESCE(to_char(expires_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS"Z"'), '')"#,
        created_col: "created_at",
        headers: &[
            "id",
            "slug",
            "user_id",
            "title",
            "views",
            "expires_at",
            "created_at",
        ],
    },
    ExportSpec {
        resource_type: "feedbacks",
        from_sql: "v_feedbacks",
        select_sql: "id::text, COALESCE(user_id::text,''), contact, content, status",
        created_col: "created_at",
        headers: &[
            "id",
            "user_id",
            "contact",
            "content",
            "status",
            "created_at",
        ],
    },
];

const EXPORT_BATCH_SIZE: usize = 1_000;
const EXPORT_MAX_ROWS: usize = 100_000;

enum ExportMsg {
    Rows(Vec<Vec<String>>),
    Done,
}

impl ExportSpec {
    fn id_col(&self) -> &'static str {
        if self.created_col == "pr.created_at" {
            "pr.id"
        } else {
            "id"
        }
    }
    fn batch_queries(&self) -> (String, String) {
        let (cc, ic) = (self.created_col, self.id_col());
        let conj = if self.from_sql.contains(" WHERE ") {
            "AND"
        } else {
            "WHERE"
        };
        let head = format!(
            r#"SELECT {}, to_char({cc} AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS"Z"'), {cc} AS _cur_ts, {ic} AS _cur_id FROM {}"#,
            self.select_sql, self.from_sql
        );
        let first = format!("{head} ORDER BY _cur_ts DESC, _cur_id DESC LIMIT $1");
        let next = format!(
            "{head} {conj} ({cc}, {ic}) < ($1, $2) ORDER BY _cur_ts DESC, _cur_id DESC LIMIT $3"
        );
        (first, next)
    }
}

fn lookup_resource_spec(rt: &str) -> Option<&'static ExportSpec> {
    EXPORT_SPECS.iter().find(|s| s.resource_type == rt)
}

data_structs! {
    #[derive(Deserialize)] struct ExportIdPayload { export_id: String }
    #[derive(Clone)] pub struct AdminExporter { pool: PgPool, queue: Option<Arc<QueueClient>>, data_dir: PathBuf }
}
impl_opaque_debug!(AdminExporter, data_dir);

impl AdminExporter {
    pub fn new(pool: PgPool, queue: Option<Arc<QueueClient>>, dir: impl Into<PathBuf>) -> Self {
        Self {
            pool,
            queue,
            data_dir: default_path(dir, "./data"),
        }
    }
    worker_handler!(JOB_TYPE_ADMIN_EXPORT, ExportIdPayload, |exp, p, _c| {
        exp.run_export(&p.export_id).await
    });
    pub async fn expire_old_exports(&self) -> Res<usize> {
        let ids: Vec<Uuid> = sql!(col self.pool, EXP_EXP_SEL, ST_EXP)?;
        let mut cleaned = 0usize;
        for id in ids {
            let lk = format!("omi:admin_export_run:{id}");
            let did_clean = with_advisory_lock(&self.pool, &lk, || async {
                let Some(row) = sql!(opt self.pool, EXP_EXP_ONE, id, ST_EXP)? else {
                    return Ok(false);
                };
                let (fp, st): (String, String) = row_get!(row; String, String);
                if fp.is_empty() {
                    if st != ST_EXP {
                        sql!(exec self.pool, EXP_EXP_KEEP, id, ST_EXP)?;
                        return Ok(true);
                    }
                    return Ok(false);
                }
                let exports_root = self.data_dir.join("exports");
                let safe_fp = match omi_core::config::ensure_path_under_bases(
                    Path::new(&fp),
                    &[exports_root],
                    false,
                ) {
                    Ok(p) => p,
                    Err(e) => {
                        tracing::warn!(
                            export_id = %id,
                            file_path = %fp,
                            err = %e,
                            "refusing to delete expired admin export outside exports directory"
                        );
                        sql!(exec self.pool, EXP_EXP_CLEAR, id, ST_EXP)?;
                        return Ok(st != ST_EXP);
                    }
                };
                match tokio::fs::remove_file(&safe_fp).await {
                    Ok(()) => {
                        sql!(exec self.pool, EXP_EXP_CLEAR, id, ST_EXP)?;
                        Ok(true)
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                        sql!(exec self.pool, EXP_EXP_CLEAR, id, ST_EXP)?;
                        Ok(true)
                    }
                    Err(e) => {
                        // M08: retain file_path locator so future runs can retry cleanup,
                        // while setting status='expired' immediately to block downloads.
                        tracing::warn!(
                            export_id = %id,
                            file_path = %fp,
                            err = %e,
                            "failed to remove expired admin export file; retaining file_path for retry"
                        );
                        if st != ST_EXP {
                            sql!(exec self.pool, EXP_EXP_KEEP, id, ST_EXP)?;
                        }
                        Ok(false)
                    }
                }
            })
            .await?;
            if did_clean {
                cleaned += 1;
            }
        }
        Ok(cleaned)
    }
    pub async fn create_export(&self, aid: &str, rt: &str, fmt: &str) -> Res<AdminExport> {
        self.create_export_with_idempotency(aid, rt, fmt, None)
            .await
    }

    /// CE-C2: Lock `(scope, actor, idem_key)` (`L1a`) BEFORE target lock (`L1b`).
    pub async fn create_export_with_idempotency(
        &self,
        aid: &str,
        rt: &str,
        fmt: &str,
        k: OptS<'_>,
    ) -> Res<AdminExport> {
        let (au, rt, fmt) = (user_uuid(aid)?, normalize_target(rt), normalize_target(fmt));
        ensure!(
            lookup_resource_spec(&rt).is_some(),
            verr(format!("unsupported resource_type {rt:?}"))
        );
        chk(
            fmt == "csv" || fmt == "xlsx",
            "format must be 'csv' or 'xlsx'",
        )?;
        let now = Utc::now();
        let exp_at = now + Duration::days(ADMIN_EXPORT_TTL_DAYS);
        let idem = if k.is_some() {
            let body = json!({ "resource_type": rt, "format": fmt });
            IdemCtx::parse("admin_export", au.to_string(), k, &body, now)?
        } else {
            None
        };
        ensure_months(&self.pool, now, &["admin_exports_hot"]).await?;
        let tlk = fnv1a_64(format!("omi:admin_export:{au}:{rt}:{fmt}").as_bytes()) as i64;
        try_tx!(self.pool, |tx| {
            if let Some(c) =
                IdemCtx::lock_tx::<AdminExport>(idem.as_ref(), &tx, tlk, IDEM_CONFLICT_MSG).await?
            {
                return Ok(c);
            }
            let exp = if let Some(r) = sql!(opt tx, EXP_ACT, au, rt, fmt)? {
                scan_exp(&r)
            } else {
                let exp = scan_exp(&sql!(one tx, EXP_INS, au, rt, fmt, ST_PEND, exp_at, now)?);
                if let Some(ref q) = self.queue {
                    let o = EnqueueOptions::with_key(format!("admin_export:{}", exp.id));
                    let pl = json!({ "export_id": exp.id });
                    q.enqueue_tx(
                        &tx,
                        QUEUE_DEFAULT,
                        JOB_TYPE_ADMIN_EXPORT,
                        &pl,
                        Some(&o),
                        None,
                    )
                    .await?;
                }
                exp
            };
            if let Some(ref idc) = idem {
                IdemCtx::store_opt(Some(idc), &tx, &to_json_val(&exp)?).await?;
            }
            Ok(exp)
        })
    }

    pub async fn list_exports(&self, aid: &str, pg: i64, pp: i64) -> Page<AdminExport> {
        let mut p = SqlParams::new();
        p.push(|i| format!("admin_user_id = ${i}"), user_uuid(aid)?);
        paged(&self.pool, EXP_LIST_Q, &mut p, (pg, pp), scan_exp).await
    }

    pub async fn get_export_for_download(&self, eid: &str, aid: &str) -> Res<AdminExport> {
        let u = parse_uuid_or(eid, export_nf)?;
        let exp = sql!(req_map self.pool, export_nf, scan_exp, EXP_GET, u)?;
        ensure!(exp.admin_user_id == aid, AppError::export_forbidden());
        let alive = exp.status != ST_EXP && Utc::now() <= exp.expires_at;
        ensure!(
            alive,
            AppError::export_expired("export archive has expired")
        );
        let exports_root = self.data_dir.join("exports");
        let file_ok = !exp.file_path.is_empty()
            && omi_core::config::ensure_path_under_bases(
                Path::new(&exp.file_path),
                &[exports_root],
                true,
            )
            .is_ok_and(|p| p.is_file());
        ensure!(
            exp.status == ST_DONE && file_ok,
            AppError::export_not_ready("export archive is not ready")
        );
        Ok(exp)
    }

    /// CE-E1: Serialize execution per export ID and safely reclaim `'running'` rows on worker retry.
    pub async fn run_export(&self, export_id: &str) -> Res {
        let eid = parse_uuid_or(export_id, export_nf)?;
        let lk = format!("omi:admin_export_run:{eid}");
        with_advisory_lock(&self.pool, &lk, || async {
            let Some(row) = sql!(opt self.pool, EXP_CLAIM, eid, ST_RUN)? else {
                ensure!(sql!(opt self.pool, EXP_ST, eid)?.is_some(), export_nf());
                return Ok(());
            };
            let exp = scan_exp(&row);
            let run: Res<PathBuf> = async {
                let bad = || verr(format!("unsupported resource_type {:?}", exp.resource_type));
                let spec = lookup_resource_spec(&exp.resource_type).ok_or_else(bad)?;
                let hdrs = spec.headers;
                let (q_first, q_next) = spec.batch_queries();
                let dir = self.data_dir.join("exports").join("admin");
                let out = dir.join(format!("{}_{}.{}", exp.resource_type, exp.id, exp.format));
                let (op, fmt, rt) = (out.clone(), exp.format, exp.resource_type);
                let (tx, mut rx) = mpsc::channel::<ExportMsg>(4);
                let writer = tokio::task::spawn_blocking(move || -> Res {
                    fs::create_dir_all(&dir).map_err(ierr("EXPORT_IO_ERROR"))?;
                    let tmp = PathBuf::from(format!("{}.tmp", op.display()));
                    let write_res: Res<bool> = (|| {
                        let f = File::create(&tmp).map_err(ierr("EXPORT_IO_ERROR"))?;
                        let mut bw = BufWriter::new(f);
                        match fmt.as_str() {
                            "csv" => {
                                bw.write_all(&[0xEF, 0xBB, 0xBF])
                                    .map_err(ierr("CSV_ERROR"))?;
                                let mut w = csv::Writer::from_writer(bw);
                                w.write_record(hdrs).map_err(ierr("CSV_ERROR"))?;
                                let mut safe = Vec::with_capacity(hdrs.len());
                                let mut finished = false;
                                while let Some(msg) = rx.blocking_recv() {
                                    match msg {
                                        ExportMsg::Rows(batch) => {
                                            write_csv_rows(&mut w, &mut safe, &batch)?
                                        }
                                        ExportMsg::Done => {
                                            finished = true;
                                            break;
                                        }
                                    }
                                }
                                ret_if!(!finished, Ok(false));
                                w.flush().map_err(ierr("CSV_ERROR"))?;
                                w.into_inner()
                                    .map_err(ierr("EXPORT_IO_ERROR"))?
                                    .into_inner()
                                    .map_err(ierr("EXPORT_IO_ERROR"))?
                                    .sync_all()
                                    .map_err(ierr("EXPORT_IO_ERROR"))?;
                                Ok(true)
                            }
                            "xlsx" => {
                                let (mut zw, cols, mut buf) =
                                    xlsx_begin(bw, &rt, hdrs, hdrs.len())?;
                                let mut rn = 2usize;
                                let mut finished = false;
                                while let Some(msg) = rx.blocking_recv() {
                                    match msg {
                                        ExportMsg::Rows(batch) => {
                                            for r in &batch {
                                                write_xlsx_row(
                                                    &mut zw,
                                                    &mut buf,
                                                    &cols,
                                                    rn,
                                                    r.iter().map(String::as_str),
                                                    "",
                                                )?;
                                                rn += 1;
                                            }
                                        }
                                        ExportMsg::Done => {
                                            finished = true;
                                            break;
                                        }
                                    }
                                }
                                ret_if!(!finished, Ok(false));
                                zw.write_all(b"</sheetData></worksheet>")
                                    .map_err(ierr("XLSX_ERROR"))?;
                                zw.finish()
                                    .map_err(ierr("XLSX_ERROR"))?
                                    .into_inner()
                                    .map_err(ierr("EXPORT_IO_ERROR"))?
                                    .sync_all()
                                    .map_err(ierr("EXPORT_IO_ERROR"))?;
                                Ok(true)
                            }
                            other => Err(verr(format!("unsupported format {other:?}"))),
                        }
                    })();
                    match write_res {
                        Ok(true) => fs::rename(&tmp, &op).map_err(|e| {
                            let _ = fs::remove_file(&tmp);
                            ierr("EXPORT_IO_ERROR")(e)
                        }),
                        Ok(false) => {
                            let _ = fs::remove_file(&tmp);
                            Ok(())
                        }
                        Err(err) => {
                            let _ = fs::remove_file(&tmp);
                            Err(err)
                        }
                    }
                });
                let ncols = hdrs.len();
                let mut cursor: Option<(Ts, Uuid)> = None;
                let mut total = 0usize;
                let mut stream_err: Option<AppError> = None;
                while total < EXPORT_MAX_ROWS {
                    let lim = (EXPORT_MAX_ROWS - total).min(EXPORT_BATCH_SIZE) as i64;
                    let fetched = match cursor {
                        None => self.pool.q_all(&q_first, args!(lim)).await,
                        Some((ts, id)) => self.pool.q_all(&q_next, args!(ts, id, lim)).await,
                    };
                    let rows = match fetched {
                        Ok(r) => r,
                        Err(e) => {
                            stream_err = Some(e);
                            break;
                        }
                    };
                    if rows.is_empty() {
                        break;
                    }
                    let count = rows.len();
                    if let Some(last) = rows.last() {
                        cursor = Some((last.get::<_, Ts>(ncols), last.get::<_, Uuid>(ncols + 1)));
                    }
                    let batch: Vec<Vec<String>> = rows
                        .into_iter()
                        .map(|r| (0..ncols).map(|i| r.get(i)).collect())
                        .collect();
                    total += count;
                    if tx.send(ExportMsg::Rows(batch)).await.is_err() {
                        break;
                    }
                    if count < lim as usize {
                        break;
                    }
                }
                if stream_err.is_none() {
                    let _ = tx.send(ExportMsg::Done).await;
                }
                drop(tx);
                let w_res = writer.await.map_err(ierr("EXPORT_TASK_ERROR"))?;
                if let Some(err) = stream_err {
                    return Err(err);
                }
                w_res?;
                Ok(out)
            }
            .await;
            match run {
                Ok(path) => {
                    let ps = path.to_string_lossy().into_owned();
                    sql!(exec self.pool, EXP_DONE, eid, ST_DONE, ps)?;
                    Ok(())
                }
                Err(err) => {
                    let _ = sql!(exec self.pool, EXP_FAIL, eid, ST_FAIL);
                    Err(err)
                }
            }
        })
        .await
    }
}

pub fn sanitize_csv_cell(cell: &str) -> String {
    let num = matches!(cell.as_bytes().first(), Some(b'-' | b'+'))
        && cell.parse::<f64>().is_ok_and(f64::is_finite);
    if num {
        cell.into()
    } else {
        omi_svc_media::sanitize_csv_cell(cell)
    }
}
fn write_csv_rows<W: Write>(
    w: &mut csv::Writer<W>,
    safe: &mut Vec<String>,
    rows: &[Vec<String>],
) -> Res {
    for r in rows {
        safe.clear();
        safe.extend(r.iter().map(|c| sanitize_csv_cell(c)));
        w.write_record(&*safe).map_err(ierr("CSV_ERROR"))?;
    }
    Ok(())
}
fn write_bom_csv(mut out: impl Write, headers: &[&str], rows: &[Vec<String>]) -> Res {
    out.write_all(&[0xEF, 0xBB, 0xBF])
        .map_err(ierr("CSV_ERROR"))?;
    let mut w = csv::Writer::from_writer(out);
    w.write_record(headers).map_err(ierr("CSV_ERROR"))?;
    let mut safe = Vec::with_capacity(headers.len());
    write_csv_rows(&mut w, &mut safe, rows)?;
    w.flush().map_err(ierr("CSV_ERROR"))
}
pub fn write_bom_csv_bytes(headers: &[&str], rows: &[Vec<String>]) -> Res<Vec<u8>> {
    let mut buf = Vec::with_capacity(256 + rows.len() * 64);
    write_bom_csv(&mut buf, headers, rows)?;
    Ok(buf)
}

sql_consts!(
    XLSX_CT = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/><Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/><Override PartName="/xl/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml"/></Types>"#,
    XLSX_RELS = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/></Relationships>"#,
    XLSX_WB_RELS = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/><Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/></Relationships>"#,
    XLSX_STYLES = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><fonts count="2"><font><sz val="11"/><name val="Calibri"/></font><font><b/><sz val="11"/><name val="Calibri"/></font></fonts><fills count="1"><fill><patternFill patternType="none"/></fill></fills><borders count="1"><border><left/><right/><top/><bottom/><diagonal/></border></borders><cellStyleXfs count="1"><xf numFmtId="0" fontId="0" fillId="0" borderId="0"/></cellStyleXfs><cellXfs count="2"><xf numFmtId="0" fontId="0" fillId="0" borderId="0" xfId="0"/><xf numFmtId="0" fontId="1" fillId="0" borderId="0" xfId="0" applyFont="1"/></cellXfs></styleSheet>"#,
);
const XLSX_STATIC: &[(&str, &str)] = &[
    ("[Content_Types].xml", XLSX_CT),
    ("_rels/.rels", XLSX_RELS),
    ("xl/_rels/workbook.xml.rels", XLSX_WB_RELS),
    ("xl/styles.xml", XLSX_STYLES),
];
const XLSX_HEAD: &[u8] = br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData>"#;

fn xlsx_begin<W: Write + Seek>(
    writer: W,
    sheet_name: &str,
    headers: &[&str],
    max_c: usize,
) -> Res<(ZipWriter<W>, Vec<String>, String)> {
    let sn = escape_xml_text(&sanitize_sheet_name(sheet_name));
    let wb = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="{sn}" sheetId="1" r:id="rId1"/></sheets></workbook>"#
    );
    let cols: Vec<String> = (1..=max_c).map(excel_col_name).collect();
    let mut zw = ZipWriter::new(writer);
    let o = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    for &(n, c) in XLSX_STATIC {
        zip_add(&mut zw, o, n, c.as_bytes(), "XLSX_ERROR")?;
    }
    zip_add(&mut zw, o, "xl/workbook.xml", wb.as_bytes(), "XLSX_ERROR")?;
    zw.start_file("xl/worksheets/sheet1.xml", o)
        .map_err(ierr("XLSX_ERROR"))?;
    zw.write_all(XLSX_HEAD).map_err(ierr("XLSX_ERROR"))?;
    let mut buf = String::with_capacity(512);
    write_xlsx_row(
        &mut zw,
        &mut buf,
        &cols,
        1,
        headers.iter().copied(),
        " s=\"1\"",
    )?;
    Ok((zw, cols, buf))
}

fn write_xlsx<W: Write + Seek>(
    writer: W,
    sheet_name: &str,
    headers: &[&str],
    rows: &[Vec<String>],
) -> Res<W> {
    let max_c = rows.iter().map(Vec::len).fold(headers.len(), usize::max);
    let (mut zw, cols, mut buf) = xlsx_begin(writer, sheet_name, headers, max_c)?;
    for (i, r) in rows.iter().enumerate() {
        write_xlsx_row(
            &mut zw,
            &mut buf,
            &cols,
            i + 2,
            r.iter().map(String::as_str),
            "",
        )?;
    }
    zw.write_all(b"</sheetData></worksheet>")
        .map_err(ierr("XLSX_ERROR"))?;
    zw.finish().map_err(ierr("XLSX_ERROR"))
}
pub fn write_xlsx_bytes(sheet_name: &str, headers: &[&str], rows: &[Vec<String>]) -> Res<Vec<u8>> {
    let cur = write_xlsx(Cursor::new(Vec::new()), sheet_name, headers, rows)?;
    Ok(cur.into_inner())
}

fn write_xlsx_row<'a>(
    w: &mut impl Write,
    b: &mut String,
    cols: &[String],
    rn: usize,
    cs: impl Iterator<Item = &'a str>,
    st: &str,
) -> Res {
    b.clear();
    let _ = write!(b, "<row r=\"{rn}\">");
    for (ci, val) in cs.enumerate() {
        let _ = write!(
            b,
            "<c r=\"{}{rn}\"{st} t=\"inlineStr\"><is><t xml:space=\"preserve\">",
            cols[ci]
        );
        push_xml_escaped(b, val);
        b.push_str("</t></is></c>");
    }
    b.push_str("</row>");
    w.write_all(b.as_bytes()).map_err(ierr("XLSX_ERROR"))
}

pub fn excel_col_name(mut col: usize) -> String {
    let mut out = Vec::with_capacity(4);
    while col > 0 {
        col -= 1;
        out.push(b'A' + (col % 26) as u8);
        col /= 26;
    }
    out.reverse();
    String::from_utf8(out).unwrap_or_default()
}
pub fn sanitize_sheet_name(name: &str) -> String {
    let t = name.trim();
    ret_if!(t.is_empty(), "Export".into());
    let bad = |c| matches!(c, ':' | '\\' | '/' | '?' | '*' | '[' | ']');
    let r: String = t.chars().map(|c| if bad(c) { '_' } else { c }).collect();
    truncate_utf8(&r, 31).into()
}
fn push_xml_escaped(out: &mut String, s: &str) {
    for ch in s.chars() {
        let c = ch as u32;
        if !(matches!(c, 0x09 | 0x0A | 0x0D)
            || (0x20..=0xD7FF).contains(&c)
            || (0xE000..=0xFFFD).contains(&c)
            || (0x10000..=0x10_FFFF).contains(&c))
        {
            continue;
        }
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            o => out.push(o),
        }
    }
}
pub fn escape_xml_text(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    push_xml_escaped(&mut o, s);
    o
}
fn scan_exp(r: &Row) -> AdminExport {
    from_row!(AdminExport, r, 0; id, admin_user_id, resource_type, format, file_path, status, expires_at, created_at)
}
