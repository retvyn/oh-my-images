#![expect(clippy::unwrap_used)]

use std::collections::BTreeMap;
use std::fs;
use std::future::Future;
use std::io::{Cursor, Read, Write};
use std::panic::AssertUnwindSafe;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::{Duration as ChronoDuration, Utc};
use futures_util::FutureExt;
use futures_util::future::join_all;
use omi_core::config::SettingsStore;
use omi_core::crypto::{self, Cipher};
use omi_core::db::{
    IsolatedTestDb, PgPool, SeedParams, check_invariants, seed_initial_data, with_isolated_test_db,
};
use omi_core::model::{
    AppError, COUPON_TYPE_FIXED, COUPON_TYPE_PERCENT, GroupOptions, ORDER_STATUS_PAID,
    ORDER_STATUS_PENDING, ORDER_STATUS_REFUNDED, PAGE_TYPE_INTERNAL, PLAN_TYPE_GROUP, PhotoCleaner,
    TICKET_STATUS_CLOSED, TICKET_STATUS_OPEN, TICKET_STATUS_REPLIED, ThemePayload,
};
use omi_core::worker::{EnqueueOptions, QUEUE_DEFAULT, QueueClient};
use omi_drivers::payment::{WebhookRequest, epay_md5_sign};
use omi_media::{MediaEngine, MediaEngineConfig};
use omi_storage::SECRET_MASK_SENTINEL;
use omi_svc_admin::*;
use omi_svc_media::{DriverFactory, StorageFactory};
use serde_json::{Value, json};
use tempfile::{TempDir, tempdir};
use url::Url;
use uuid::Uuid;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

struct TestEnv {
    pool: PgPool,
    settings: Arc<SettingsStore>,
    cipher: Cipher,
    admin_id: String,
    default_group_id: String,
    local_storage_id: String,
    data_dir: String,
    tmp: TempDir,
}

async fn with_env<F: FnOnce(TestEnv) -> Fut, Fut: Future<Output = ()>>(tag: &str, f: F) {
    with_isolated_test_db(&format!("svca_{tag}"), |pool, _| async move {
        let tmp = tempdir().unwrap();
        let data_dir = tmp.path().to_string_lossy().into_owned();
        let cipher = Cipher::from_hex(&crypto::generate_key_hex().unwrap()).unwrap();
        let sp = SeedParams {
            site_url: "http://localhost".into(),
            data_dir: data_dir.clone(),
            admin_username: "admin".into(),
            admin_email: "admin@example.com".into(),
            admin_password: "AdminPassword!123".into(),
            ..Default::default()
        };
        seed_initial_data(&pool, &cipher, sp).await.unwrap();
        let sql = "SELECT (SELECT id::text FROM users WHERE username = 'admin'), \
                          (SELECT id::text FROM groups WHERE is_default = true LIMIT 1), \
                          (SELECT id::text FROM storages LIMIT 1)";
        let r = pool.get().await.unwrap().query_one(sql, &[]).await.unwrap();
        let settings = Arc::new(SettingsStore::new(Some(pool.clone())));
        f(TestEnv {
            pool,
            settings,
            cipher,
            admin_id: r.get(0),
            default_group_id: r.get(1),
            local_storage_id: r.get(2),
            data_dir,
            tmp,
        })
        .await;
    })
    .await;
}

async fn assert_clean(pool: &PgPool, stage: &str) {
    let rep = check_invariants(pool).await.unwrap();
    assert!(rep.ok && rep.total_violations == 0, "[{stage}] {rep:?}");
}

fn make_zip(entries: &[(&str, &[u8], Option<u32>)]) -> Vec<u8> {
    let mut cur = Cursor::new(Vec::new());
    {
        let mut zw = ZipWriter::new(&mut cur);
        for &(name, data, mode) in entries {
            let mut opts =
                SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
            if let Some(m) = mode {
                if (m & 0o170_000) == 0o120_000 {
                    let t = std::str::from_utf8(data).unwrap();
                    zw.add_symlink(name, t, opts).unwrap();
                    continue;
                }
                opts = opts.unix_permissions(m);
            }
            zw.start_file(name, opts).unwrap();
            zw.write_all(data).unwrap();
        }
        zw.finish().unwrap();
    }
    cur.into_inner()
}

fn epay_webhook(pid: &str, pno: &str, gw: &str, money: &str, key: &str) -> WebhookRequest {
    let mut p = BTreeMap::from([
        ("pid".into(), pid.into()),
        ("out_trade_no".into(), pno.into()),
        ("trade_no".into(), gw.into()),
        ("trade_status".into(), "TRADE_SUCCESS".into()),
        ("money".into(), money.into()),
    ]);
    p.insert("sign".into(), epay_md5_sign(&p, key));
    WebhookRequest::from_form_params(&p)
}

#[tokio::test]
async fn live_pg19_billing_coupon_race_order_settlement_and_webhooks() {
    with_env("billing", |env| async move {
        let p = &env.pool;
        let drvs = Arc::new(DriverFactory::new(p.clone(), env.cipher.clone()));
        let ps = Arc::new(PlanService::new(p.clone(), Some(Arc::clone(&drvs))));
        let cs = Arc::new(CouponService::new(p.clone()));
        let (qc, st) = (
            Some(Arc::new(QueueClient::new(p.clone()))),
            Some(env.settings.clone()),
        );
        let os = Arc::new(OrderService::new(
            p.clone(),
            st,
            ps.clone(),
            cs.clone(),
            drvs,
            qc,
            "http://localhost",
        ));

        let mut plan_in = PlanUpsertInput {
            plan_type: PLAN_TYPE_GROUP.into(),
            name: "Pro".into(),
            intro: "Pro tier".into(),
            features: vec!["Fast".into()],
            is_renewable: Some(false),
            is_enabled: Some(true),
            sort_order: 1,
            group_ids: vec![env.default_group_id.clone()],
            prices: vec![PlanPriceInput {
                name: "Monthly".into(),
                duration_days: Some(30),
                price_cents: 1000,
                currency: "CNY".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        let plan = ps.create_plan(plan_in.clone()).await.unwrap();
        let mk_c = |code: &str, dt: &str, val| CouponUpsertInput {
            code: code.into(),
            discount_type: dt.into(),
            discount_value: val,
            max_uses: Some(1),
            ..Default::default()
        };
        let c1 = mk_c("ONCE1", COUPON_TYPE_FIXED, 200);
        cs.create_coupon(c1).await.unwrap();
        let u_in = AdminUserCreateInput {
            username: "buyer1".into(),
            email: "buyer1@example.com".into(),
            password: "StrongPassword!123".into(),
            ..Default::default()
        };
        let us = AdminUserService::new(p.clone());
        let uid = us.create_user(u_in).await.unwrap();
        plan_in.is_renewable = Some(true);
        plan_in.prices[0].id = plan.prices[0].id.clone();
        let plan = ps.update_plan(&plan.id, plan_in).await.unwrap();
        let (pid, ppid) = (&plan.id, &plan.prices[0].id);

        // 6 concurrent order attempts against max_uses=1 coupon -> EXACTLY 1 succeeds
        let res = join_all((0..6).map(|_| {
            let (s, u, pl, pr) = (os.clone(), uid.clone(), pid.clone(), ppid.clone());
            tokio::spawn(async move { s.create_order(&u, &pl, &pr, "ONCE1").await.is_ok() })
        }))
        .await;
        assert_eq!(res.into_iter().filter(|r| *r.as_ref().unwrap()).count(), 1);

        assert_eq!(
            os.expire_pending_orders_at(Utc::now() + ChronoDuration::hours(2))
                .await
                .unwrap(),
            1
        );

        let prev = os.preview_order(pid, ppid, "ONCE1").await.unwrap();
        assert!(prev.coupon_valid && prev.discount_cents == 200 && prev.payable_cents == 800);
        let ord = os.create_order(&uid, pid, ppid, "ONCE1").await.unwrap();
        assert!(ord.payable_cents == 800 && ord.status == ORDER_STATUS_PENDING);

        let ds = AdminDriverService::new(p.clone(), env.cipher.clone());
        let mk_epay = |name: &str, url: &str, is_default| DriverUpsertInput {
            category: "payment".into(),
            provider: "epay".into(),
            name: name.into(),
            options: json!({"api_url": url, "pid": "1001", "key": "secretkey"})
                .as_object()
                .cloned(),
            is_enabled: Some(true),
            is_default,
        };
        let ep1 = ds
            .create_driver(mk_epay("Epay", "https://epay.test", true))
            .await
            .unwrap();
        assert_eq!(ep1.options.as_ref().unwrap()["key"], SECRET_MASK_SENTINEL);
        let want_wh = format!("/api/v1/payments/notify/{}", ep1.id);
        assert_eq!(ep1.webhook_url, want_wh);

        let (pp, ch) = ps.list_public_plans().await.unwrap();
        assert!(pp.len() == 1 && ch.len() == 1 && ch[0].provider == "epay");

        let (tno, ret, base) = (&ord.trade_no, "http://localhost/ret", "http://localhost");
        let init = os
            .initiate_payment(&uid, tno, &ep1.id, ret, "127.0.0.1", base)
            .await
            .unwrap();
        assert!(init.action_type == "redirect" && init.channel == "epay");
        assert!(init.pay_url.starts_with("https://epay.test/submit.php?"));

        let d2 = mk_epay("Epay 2", "https://epay2.test", false);
        let ep2 = ds.create_driver(d2).await.unwrap();
        let wh = |m, k| epay_webhook("1001", &init.payment_no, "GW-1", m, k);
        for (did, m, k, st, code) in [
            (&ep1.id, "8.00", "wrongkey", 403, "INVALID_SIGNATURE"),
            (&ep1.id, "0.01", "secretkey", 400, "AMOUNT_MISMATCH"),
            (&ep2.id, "8.00", "secretkey", 403, "DRIVER_MISMATCH"),
        ] {
            let e = os.handle_payment_webhook(did, &wh(m, k)).await.unwrap_err();
            assert_eq!((e.status, e.code.as_str()), (st, code));
        }

        let valid = wh("8.00", "secretkey");
        let w1 = os.handle_payment_webhook(&ep1.id, &valid).await.unwrap();
        let w2 = os.handle_payment_webhook(&ep1.id, &valid).await.unwrap();
        assert!(w1.order_status == ORDER_STATUS_PAID && w1.payment_status == "succeeded");
        assert_eq!(w2.order_status, ORDER_STATUS_PAID);

        let aid = &env.admin_id;
        let uo = os.get_order(tno, &uid, false).await.unwrap();
        let ao = os.get_order(tno, aid, true).await.unwrap();
        assert!(uo.payments.len() == 1 && uo.payments[0].raw_callback.is_none());
        assert!(ao.payments[0].raw_callback.is_some());

        let c2 = mk_c("HALF", COUPON_TYPE_PERCENT, 50);
        cs.create_coupon(c2).await.unwrap();
        let ord2 = os.create_order(&uid, pid, ppid, "HALF").await.unwrap();
        assert_eq!(ord2.payable_cents, 500);
        os.cancel_order(&uid, &ord2.trade_no, false).await.unwrap();
        assert_eq!(cs.get_coupon_by_code("HALF").await.unwrap().used_count, 0);
        let ro = os
            .admin_update_order(tno, ORDER_STATUS_REFUNDED)
            .await
            .unwrap();
        assert_eq!(ro.status, ORDER_STATUS_REFUNDED);
        assert_clean(p, "billing").await;
    })
    .await;
}

#[tokio::test]
async fn live_pg19_security_hotlink_advisory_lock_ip_rules_and_settings() {
    with_env("security", |env| async move {
        let (host, url) = ("img.example.com", "https://img.example.com");
        let st = Some(Arc::clone(&env.settings));
        let sec = Arc::new(SecurityService::new(env.pool.clone(), st, url));

        let wl = join_all((0..8).map(|i| {
            let s = Arc::clone(&sec);
            tokio::spawn(async move {
                let d = format!("cdn-{i}.example.com");
                s.add_hotlink_rule("whitelist", &d, "", None).await.unwrap();
            })
        }))
        .await;
        assert!(wl.into_iter().all(|r| r.is_ok()));
        assert_eq!(sec.get_hotlink_config().await.unwrap().whitelist.len(), 8);

        let bl = join_all((0..8).map(|_| {
            let s = Arc::clone(&sec);
            tokio::spawn(async move {
                let u = "HTTPS://Evil.Example.COM:8443/p";
                match s.add_hotlink_rule("blacklist", u, "", None).await {
                    Ok(_) => true,
                    Err(e) if e.code == "DUPLICATE_DOMAIN" => false,
                    Err(e) => panic!("unexpected: {e:?}"),
                }
            })
        }))
        .await;
        assert_eq!(bl.into_iter().filter(|r| *r.as_ref().unwrap()).count(), 1);

        let r = sec.update_hotlink_config("blacklist", Some(false)).await;
        r.unwrap();
        for (ref_h, want) in [
            ("", false),
            ("https://sub.evil.example.com/x", false),
            ("https://not-evil.example.com/x", true),
        ] {
            assert_eq!(sec.check_hotlink_allowed(ref_h, host).await.allowed, want);
        }

        let add_ip = |t, ip, n| sec.add_ip_rule(t, ip, n, None, None);
        let blk = add_ip("block", "198.51.100.0/24", "abuse").await.unwrap();
        assert!(!sec.check_ip_allowed("198.51.100.42").await.allowed);
        assert!(sec.check_ip_allowed("203.0.113.10").await.allowed);
        let alw = add_ip("allow", "198.51.100.42", "vip").await.unwrap();
        assert!(sec.check_ip_allowed("198.51.100.42").await.allowed);
        sec.delete_ip_rule(&alw.id).await.unwrap();
        sec.delete_ip_rule(&blk.id).await.unwrap();

        let (w, ban, k) = (Duration::from_secs(60), Duration::from_secs(120), "u:alice");
        let lock = SecurityService::new(env.pool.clone(), None, "").with_lockout_policy(3, w, ban);
        assert!(!lock.record_auth_failure(k).locked && !lock.record_auth_failure(k).locked);
        let st = lock.record_auth_failure(k);
        assert!(st.locked && st.retry_after_secs > 0 && lock.check_lockout(k).locked);
        lock.clear_auth_failures(k);
        assert!(!lock.check_lockout(k).locked);

        let v = json!({"title": "Updated Site", "webhook_secret": "super-secret-value"});
        let vals = v.as_object().unwrap();
        let (grp, _) = sec.update_grouped_settings("general", vals).await.unwrap();
        assert_eq!(grp, "general");
        let grouped = sec.get_grouped_settings().await.unwrap();
        assert_eq!(grouped["general"]["webhook_secret"], SECRET_MASK_SENTINEL);
        let title = env.settings.get_string("site", "title", "").await;
        assert_eq!(title, "Updated Site");
    })
    .await;
}

struct MockPhotoCleaner {
    pool: PgPool,
    deleted_ids: std::sync::Mutex<Vec<String>>,
}

#[async_trait]
impl PhotoCleaner for MockPhotoCleaner {
    async fn delete_photos(&self, ids: &[String], _: &str, _: bool) -> Result<usize, AppError> {
        let uuids: Vec<Uuid> = ids.iter().filter_map(|i| Uuid::parse_str(i).ok()).collect();
        let mut c = self.pool.get().await?;
        let tx = c.transaction().await?;
        let sql = "WITH del AS (UPDATE photo_routes SET is_deleted = true WHERE id = ANY($1) AND is_deleted = false RETURNING id, blob_id, user_id), \
                   dec_blob AS (SELECT blob_id, COUNT(*)::int AS cnt FROM del GROUP BY blob_id), \
                   upd_blob AS (UPDATE file_blobs fb SET ref_count = GREATEST(0, fb.ref_count - dec_blob.cnt), status = CASE WHEN fb.ref_count - dec_blob.cnt <= 0 THEN 'orphan' ELSE fb.status END, orphaned_at = CASE WHEN fb.ref_count - dec_blob.cnt <= 0 THEN COALESCE(fb.orphaned_at, now()) ELSE fb.orphaned_at END FROM dec_blob WHERE fb.id = dec_blob.blob_id RETURNING fb.id), \
                   dec_user AS (SELECT del.user_id, COALESCE(SUM(fb.size_bytes), 0)::bigint AS bytes FROM del JOIN file_blobs fb ON fb.id = del.blob_id WHERE del.user_id IS NOT NULL GROUP BY del.user_id) \
                   UPDATE users u SET used_capacity = GREATEST(0, u.used_capacity - dec_user.bytes) FROM dec_user WHERE u.id = dec_user.user_id";
        tx.execute(sql, &[&uuids]).await?;
        tx.commit().await?;
        self.deleted_ids.lock().unwrap().extend(ids.iter().cloned());
        Ok(ids.len())
    }
}

#[tokio::test]
async fn live_pg19_subscription_cleanup_decoupled_photo_cleaner() {
    with_env("subclean", |env| async move {
        let g_in = GroupUpsertInput {
            name: "Trial VIP".into(),
            intro: "Deletes photos after 24h".into(),
            options: GroupOptions { delete_photos_on_expiry: true, expiry_retention_hours: 24, ..Default::default() },
            storage_ids: Some(vec![env.local_storage_id.clone()]),
            ..Default::default()
        };
        let exp_group = AdminGroupService::new(env.pool.clone()).create_group(g_in).await.unwrap();

        let c = env.pool.get().await.unwrap();
        let (uid, gid, sid) = (
            Uuid::parse_str(&env.admin_id).unwrap(),
            Uuid::parse_str(&exp_group.id).unwrap(),
            Uuid::parse_str(&env.local_storage_id).unwrap(),
        );
        let exp_at = Utc::now() - ChronoDuration::hours(48);
        let st_at = exp_at - ChronoDuration::days(30);
        c.execute("INSERT INTO user_groups (user_id, group_id, started_at, expired_at) VALUES ($1,$2,$3,$4)", &[&uid, &gid, &st_at, &exp_at]).await.unwrap();
        let bid: Uuid = c.query_one("INSERT INTO file_blobs (storage_id, sha256, md5, object_key, size_bytes, mime_type, ext, ref_count) VALUES ($1, repeat('a', 64), repeat('b', 32), '2026/12/sub.png', 2048, 'image/png', 'png', 1) RETURNING id", &[&sid]).await.unwrap().get(0);
        let pid: String = c.query_one("INSERT INTO photo_routes (short_key, blob_id, user_id, group_id, visibility, scan_status, detail_tier) VALUES ('subclean01', $1,$2,$3,'public','passed','hot') RETURNING id::text", &[&bid, &uid, &gid]).await.unwrap().get(0);
        c.execute("UPDATE users SET used_capacity = used_capacity + 2048 WHERE id = $1", &[&uid]).await.unwrap();

        let cleaner = Arc::new(MockPhotoCleaner { pool: env.pool.clone(), deleted_ids: std::sync::Mutex::new(Vec::new()) });
        let svc = SubscriptionCleanupService::new(env.pool.clone(), Arc::clone(&cleaner) as _);

        let early = svc.run_once(Some(exp_at + ChronoDuration::hours(12))).await.unwrap();
        assert_eq!((early.expired_pairs_scanned, early.photos_deleted), (0, 0));
        let rep = svc.run_once(Some(Utc::now())).await.unwrap();
        assert_eq!((rep.expired_pairs_scanned, rep.photos_deleted), (1, 1));
        assert_eq!(*cleaner.deleted_ids.lock().unwrap(), vec![pid]);
        assert_clean(&env.pool, "subscription_cleanup").await;
    })
    .await;
}

#[tokio::test]
async fn live_pg19_admin_exporter_formula_injection_xlsx_and_initiator_only() {
    with_env("exporter", |env| async move {
        let c = env.pool.get().await.unwrap();
        let sql = "INSERT INTO users (username, email, password_hash, role, status) VALUES ('=CMD|calc', '+sum@example.com', 'x', 'admin', 1) RETURNING id::text";
        let other_id: String = c.query_one(sql, &[]).await.unwrap().get(0);

        let exp = AdminExporter::new(env.pool.clone(), None, env.tmp.path());
        let csv_e = exp.create_export(&env.admin_id, "users", "csv").await.unwrap();
        exp.run_export(&csv_e.id).await.unwrap();

        let forb = exp.get_export_for_download(&csv_e.id, &other_id).await.unwrap_err();
        assert_eq!((forb.status, forb.code.as_str()), (403, "EXPORT_FORBIDDEN"));

        let r_csv = exp.get_export_for_download(&csv_e.id, &env.admin_id).await.unwrap();
        let bytes = fs::read(&r_csv.file_path).unwrap();
        assert!(bytes.starts_with(&[0xEF, 0xBB, 0xBF]));
        let txt = String::from_utf8_lossy(&bytes[3..]);
        assert!(txt.contains("'=CMD|calc") && txt.contains("'+sum@example.com"));

        let x_e = exp.create_export(&env.admin_id, "users", "xlsx").await.unwrap();
        exp.run_export(&x_e.id).await.unwrap();
        let r_x = exp.get_export_for_download(&x_e.id, &env.admin_id).await.unwrap();
        let mut sheet = String::new();
        let mut zr = ZipArchive::new(Cursor::new(fs::read(&r_x.file_path).unwrap())).unwrap();
        zr.by_name("xl/worksheets/sheet1.xml").unwrap().read_to_string(&mut sheet).unwrap();
        assert!(sheet.contains("=CMD|calc"));

        let sh_e = exp.create_export(&env.admin_id, "shares", "csv").await.unwrap();
        exp.run_export(&sh_e.id).await.unwrap();
        let (list, total) = exp.list_exports(&env.admin_id, 1, 10).await.unwrap();
        assert_eq!((total, list.len()), (3, 3));

        let bsql = "UPDATE admin_exports_hot SET expires_at = now() - interval '1 hour' WHERE id = $1::text::uuid";
        c.execute(bsql, &[&csv_e.id]).await.unwrap();
        assert_eq!(exp.expire_old_exports().await.unwrap(), 1);
        assert!(!Path::new(&r_csv.file_path).exists());
        let ee = exp.get_export_for_download(&csv_e.id, &env.admin_id).await.unwrap_err();
        assert_eq!((ee.status, ee.code.as_str()), (410, "EXPORT_EXPIRED"));
    })
    .await;
}

#[tokio::test]
async fn live_pg19_installer_s06_token_gate_execute_and_permanent_404() {
    let db = IsolatedTestDb::create_empty("svca_install").await.unwrap();
    let (dsn, db_name) = (db.dsn.clone(), db.db_name.clone());
    let res = AssertUnwindSafe(async move {
        let u = Url::parse(&dsn).unwrap();
        let (host, port, user, password) = (
            u.host_str().unwrap_or("127.0.0.1").to_string(),
            u.port().unwrap_or(55432),
            u.username().to_string(),
            u.password().unwrap_or("").to_string(),
        );
        let tmp = tempdir().unwrap();
        let (data_dir, env_file) = (tmp.path().join("data"), tmp.path().join(".env"));
        let tok = "test-install-secret-token-123456";
        let mk_cfg = || InstallerConfig {
            data_dir: data_dir.clone(),
            env_file: env_file.clone(),
            lakehouse_path: "/var/lib/lakehouse".into(),
            version: "1.0.0-test".into(),
            explicit_install_token: Some(tok.into()),
            require_install_token: true,
        };
        let inst = InstallerService::new(mk_cfg());
        let ctx = |a: &str| InstallRequestContext {
            remote_addr: a.into(),
            ..Default::default()
        };
        let (lb, rem) = (ctx("127.0.0.1:43210"), ctx("198.51.100.5:43210"));

        let st = inst.status(&lb, None, None).await.unwrap();
        assert!(!st.installed && st.install_token_required && st.data_dir_writable);

        let dbp = InstallDbParams {
            host: host.clone(),
            port,
            user: user.clone(),
            password: password.clone(),
            database: db_name.clone(),
            sslmode: "disable".into(),
            enable_ducklake: Some(false),
            lakehouse_path: "/var/lib/lakehouse".into(),
        };
        for (c, t) in [(&rem, None), (&lb, Some("wrong-token"))] {
            let e = inst.check_db(c, t, None, dbp.clone()).await.unwrap_err();
            assert_eq!(e.code, "INSTALL_TOKEN_REQUIRED");
        }
        let probe = inst.check_db(&rem, Some(tok), None, dbp).await.unwrap();
        assert!(probe.supported && probe.pg_major >= 18);

        let ep = ExecuteParams {
            host,
            port,
            user,
            password,
            database: db_name,
            sslmode: "disable".into(),
            lakehouse_path: "/var/lib/lakehouse".into(),
            site_title: "Installed OMI".into(),
            site_subtitle: "Fresh".into(),
            site_url: "http://127.0.0.1:8080".into(),
            admin_username: "superadmin".into(),
            admin_email: "super@example.com".into(),
            admin_password: "SuperPassword!123".into(),
            data_dir: data_dir.to_string_lossy().into_owned(),
            env_file: env_file.to_string_lossy().into_owned(),
            version: "1.0.0-test".into(),
            ..Default::default()
        };
        let exec = inst.execute(&rem, Some(tok), None, ep, None).await.unwrap();
        assert!(inst.is_installed() && data_dir.join("install.lock").exists() && env_file.exists());
        assert_clean(&exec.db_pool, "post_install").await;
        exec.settings.close();
        exec.db_pool.close();

        assert_eq!(inst.status(&lb, None, None).await.unwrap_err().status, 404);
        let ve = inst.verify_install_token(&lb, Some(tok), None).unwrap_err();
        assert_eq!(ve.status, 404);
        let rest = InstallerService::new(mk_cfg());
        let st404 = rest.status(&lb, None, None).await.unwrap_err().status;
        assert!(rest.is_installed() && st404 == 404);
    })
    .catch_unwind()
    .await;
    db.cleanup().await;
    if let Err(p) = res {
        std::panic::resume_unwind(p);
    }
}

#[tokio::test]
async fn live_pg19_theme_admin_ops_tickets_health_and_analytics() {
    with_env("fulladmin", |env| async move {
        let p = &env.pool;
        let theme = ThemeService::new(p.clone(), env.tmp.path()).with_settings(Arc::clone(&env.settings));
        let vzip = make_zip(&[
            ("theme.json", br##"{"id":"ocean","name":"Ocean","version":"1.2.0","css_vars":{"--omi-primary":"#0ea5e9"}}"##, None),
            ("assets/extra.css", b":root { --omi-radius: 0.75rem; }", None),
        ]);
        assert_eq!(theme.import_theme_zip(false, &vzip).await.unwrap_err().code, "THEME_IMPORT_DISABLED");
        let imp = theme.import_theme_zip(true, &vzip).await.unwrap();
        assert_eq!((imp.id.as_str(), imp.payload.assets.as_slice()), ("ocean", &["assets/extra.css".to_string()][..]));
        assert!(theme.activate_theme("ocean").await.unwrap().is_active);
        assert_eq!(theme.delete_theme("ocean").await.unwrap_err().code, "THEME_PROTECTED");
        assert_eq!(theme.delete_theme("default").await.unwrap_err().code, "THEME_PROTECTED");
        let mut ezr = ZipArchive::new(Cursor::new(theme.export_theme_zip("ocean").await.unwrap())).unwrap();
        assert!(ezr.by_name("theme.json").is_ok() && ezr.by_name("assets/extra.css").is_ok());
        theme.activate_theme("default").await.unwrap();
        theme.delete_theme("ocean").await.unwrap();
        let custom = theme.create_theme(ThemeUpsertInput {
            id: "sunset".into(),
            name: "Sunset".into(),
            version: "1.0.0".into(),
            payload: ThemePayload { css_vars: BTreeMap::from([("--omi-primary".into(), "#f97316".into())]), ..Default::default() },
        }).await.unwrap();
        assert_eq!(custom.id, "sunset");
        theme.delete_theme("sunset").await.unwrap();

        let sl = Arc::new(StorageFactory::new(p.clone(), env.cipher.clone()));
        let ssvc = AdminStorageService::new(p.clone(), env.cipher.clone())
            .with_allowed_local_roots(vec![std::path::PathBuf::from(&env.data_dir).join("uploads")])
            .with_storage_loader(Arc::clone(&sl))
            .with_settings(Arc::clone(&env.settings));
        let ltest = ssvc.test_connection(&env.local_storage_id).await.unwrap();
        assert!(ltest.connected && ltest.provider == "local");

        let s3_in = |name: &str, bucket: &str, sk: &str| StorageUpsertInput {
            name: name.into(),
            prefix: "s3test".into(),
            provider: "s3".into(),
            options: json!({
                "endpoint": "https://s3.us-east-1.amazonaws.com", "region": "us-east-1",
                "bucket": bucket, "access_key": "AKIA123", "secret_key": sk, "url_prefix": "https://cdn.example.com"
            }).as_object().cloned(),
            ..Default::default()
        };
        let s3 = ssvc.create_storage(s3_in("S3 Test", "omi-test", "top-secret-key")).await.unwrap();
        assert_eq!(s3.options.as_ref().unwrap()["secret_key"], SECRET_MASK_SENTINEL);
        let s3u = ssvc.update_storage(&s3.id, s3_in("S3 Test 2", "omi-test-2", SECRET_MASK_SENTINEL)).await.unwrap();
        let dec: Value = env.cipher.decrypt_json(&s3u.options_encrypted).unwrap();
        assert_eq!(dec["secret_key"], "top-secret-key");
        ssvc.delete_storage(&s3.id).await.unwrap();

        let usvc = AdminUserService::new(p.clone()).with_settings(Arc::clone(&env.settings));
        let u2 = usvc.create_user(AdminUserCreateInput {
            username: "alice".into(),
            email: "alice@example.com".into(),
            password: "AlicePassword!123".into(),
            ..Default::default()
        }).await.unwrap();
        usvc.update_user(&u2, AdminUserUpdateInput { status: Some(0), add_capacity_bytes: Some(1_048_576), ..Default::default() }).await.unwrap();
        let (users, ut) = usvc.list_users("alice", "", "0", "username", "asc", 1, 20).await.unwrap();
        assert_eq!((ut, users[0].status), (1, 0));

        // CE-G6 + CE-G3 regression: AdminGroupService rejects deleting default & guest groups
        // under FOR UPDATE and broadcasts `group:<id>` on custom group mutations.
        let grp_events = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let ge_clone = Arc::clone(&grp_events);
        env.settings.on_invalidate(move |k| {
            if k.starts_with("group:") {
                ge_clone.lock().unwrap().push(k.to_string());
            }
        });
        let gsvc = AdminGroupService::new(p.clone()).with_settings(Arc::clone(&env.settings));
        assert_eq!(
            gsvc.delete_group(&env.default_group_id).await.unwrap_err().code,
            "CANNOT_DELETE_SYSTEM_GROUP"
        );
        let guest_gid: String = p
            .get()
            .await
            .unwrap()
            .query_one("SELECT id::text FROM groups WHERE is_guest = true LIMIT 1", &[])
            .await
            .unwrap()
            .get(0);
        assert_eq!(
            gsvc.delete_group(&guest_gid).await.unwrap_err().code,
            "CANNOT_DELETE_SYSTEM_GROUP"
        );
        let custom_g = gsvc
            .create_group(GroupUpsertInput {
                name: "CE-G6 Temp Group".into(),
                intro: "temp".into(),
                options: GroupOptions::default(),
                is_default: false,
                is_guest: false,
                ..Default::default()
            })
            .await
            .unwrap();
        gsvc.delete_group(&custom_g.id).await.unwrap();
        assert!(
            grp_events
                .lock()
                .unwrap()
                .iter()
                .any(|e| e == &format!("group:{}", custom_g.id)),
            "CE-G3/CE-G6: group mutation must emit group:<id> invalidation"
        );

        // B54 / CE-G3 regression: AdminDriverService wired to a shared DriverFactory MUST
        // invalidate cached driver options immediately on update_driver & delete_driver.
        let shared_dl = Arc::new(DriverFactory::new(p.clone(), env.cipher.clone()));
        let dsvc = AdminDriverService::new(p.clone(), env.cipher.clone())
            .with_settings(Arc::clone(&env.settings))
            .with_driver_factory(Arc::clone(&shared_dl));
        let drv_created = dsvc
            .create_driver(DriverUpsertInput {
                category: "mail".into(),
                provider: "smtp".into(),
                name: "B54 Shared Cache SMTP".into(),
                options: json!({
                    "host": "smtp-v1.example.com",
                    "port": 587,
                    "username": "u@example.com",
                    "password": "pw1",
                    "from_address": "noreply@example.com"
                })
                .as_object()
                .cloned(),
                is_enabled: Some(true),
                is_default: false,
            })
            .await
            .unwrap();
        let cached_v1 = shared_dl
            .load_by_id(&drv_created.id, Some("mail"), false)
            .await
            .unwrap();
        assert_eq!(cached_v1.options["host"], "smtp-v1.example.com");
        dsvc.update_driver(
            &drv_created.id,
            DriverUpsertInput {
                category: "mail".into(),
                provider: "smtp".into(),
                name: "B54 Shared Cache SMTP".into(),
                options: json!({
                    "host": "smtp-v2.example.com",
                    "port": 587,
                    "username": "u@example.com",
                    "password": SECRET_MASK_SENTINEL,
                    "from_address": "noreply@example.com"
                })
                .as_object()
                .cloned(),
                is_enabled: Some(true),
                is_default: false,
            },
        )
        .await
        .unwrap();
        let after_upd = shared_dl
            .load_by_id(&drv_created.id, Some("mail"), false)
            .await
            .unwrap();
        assert_eq!(
            after_upd.options["host"], "smtp-v2.example.com",
            "B54/CE-G3: shared DriverLoader must immediately observe updated driver options"
        );
        assert_eq!(after_upd.options["password"], "pw1");
        dsvc.delete_driver(&drv_created.id).await.unwrap();
        assert!(
            shared_dl
                .load_by_id(&drv_created.id, Some("mail"), false)
                .await
                .is_err(),
            "B54/CE-G3: shared DriverLoader must evict deleted driver immediately"
        );

        let (_, keys) = SecurityService::new(p.clone(), Some(Arc::clone(&env.settings)), "http://localhost")
            .update_group("general", json!({"icp": "ICP-2026"}).as_object().unwrap()).await.unwrap();
        assert_eq!(keys, vec!["icp"]);

        let qc = QueueClient::new(p.clone());
        let eo = EnqueueOptions { max_attempts: 1, available_at: None, idempotency_key: None };
        let _ = qc.enqueue(QUEUE_DEFAULT, "test_job", &json!({"k": "v"}), Some(&eo)).await.unwrap();
        let claimed = qc.claim_next(QUEUE_DEFAULT).await.unwrap().unwrap();
        assert!(qc.fail(&claimed, "boom").await.unwrap());
        let qsvc = AdminQueueService::new(p.clone());
        let (failed, ft) = qsvc.list_failed_jobs(QUEUE_DEFAULT, "boom", 1, 20).await.unwrap();
        assert_eq!(ft, 1);
        let (rq_id, rq_name) = qsvc.retry_failed_job(failed[0].id).await.unwrap();
        assert!(rq_id > 0 && rq_name == QUEUE_DEFAULT);

        let tsvc = AdminTieringService::new(p.clone(), "/var/lib/lakehouse");
        assert_eq!(tsvc.get_watermarks().await.unwrap().watermarks.len(), 15);
        assert_eq!(tsvc.update_retention("orders", 120).await.unwrap().retention_days, 120);
        assert!(!tsvc.list_partitions("orders").await.unwrap().is_empty());

        let ops = OpsService::new(p.clone());
        let n = ops.create_notice(NoticeUpsertInput { title: "Maintenance".into(), content: "Scheduled window".into(), is_pinned: Some(true), ..Default::default() }).await.unwrap();
        assert_eq!(ops.list_public_notices().await.unwrap().len(), 1);
        ops.delete_notice(&n.id).await.unwrap();
        let pg = ops.create_page(PageUpsertInput { page_type: PAGE_TYPE_INTERNAL.into(), slug: "terms".into(), name: "Terms".into(), title: "Terms of Service".into(), content: "Be nice.".into(), ..Default::default() }).await.unwrap();
        assert_eq!(ops.get_public_page_by_slug("terms").await.unwrap().id, pg.id);
        let fb = ops.create_feedback(Some(&u2), "alice@example.com", "Love this app").await.unwrap();
        assert_eq!(ops.update_feedback_status(&fb.id, "resolved").await.unwrap().status, "resolved");
        let nf = ops.create_notification(&u2, "welcome", None).await.unwrap();
        let (nfs, _) = ops.list_notifications(&u2, false, 1, 20).await.unwrap();
        let unread = ops.count_unread_notifications(&u2).await.unwrap();
        assert_eq!((nfs.len(), unread), (1, 1));
        ops.mark_notification_read(&u2, &nf.id).await.unwrap();

        let tks = TicketService::new(p.clone());
        let tk = tks.create_ticket(&u2, "Upload question", "How do I set private?").await.unwrap();
        assert_eq!(tk.status, TICKET_STATUS_OPEN);
        let tkr = tks.reply_ticket(&tk.issue_no, &env.admin_id, true, "Use visibility=private.").await.unwrap();
        assert_eq!((tkr.status.as_str(), tkr.replies.len()), (TICKET_STATUS_REPLIED, 1));
        let tkc = tks.close_ticket(&tk.issue_no, &env.admin_id, true).await.unwrap();
        assert!(tkc.status == TICKET_STATUS_CLOSED && tkc.closed_at.is_some());
        assert_eq!(tks.reply_ticket(&tk.issue_no, &u2, false, "Reopen?").await.unwrap_err().code, "TICKET_CLOSED");

        let hsvc = HealthService::new(p.clone(), Some(sl), "/var/lib/lakehouse").with_data_dir(&env.data_dir);
        hsvc.bind_settings(&env.settings);
        assert!(hsvc.ping_db().await);
        let me = MediaEngine::new(MediaEngineConfig::default());
        let sys = hsvc.get_system_health(Utc::now(), "1.0.0", "in-process", Some(&me)).await.unwrap();
        assert!(sys.status == "ok" && sys.media_engine.healthy && sys.database.major >= 18 && sys.storages.iter().all(|s| s.healthy));
        hsvc.record_admin_audit(Some(&env.admin_id), "admin", "settings.update", "settings", "general", "127.0.0.1", None).await;
        let (audits, at) = ops.list_audit_logs(Some(&env.admin_id), Some("settings.update"), None, 1, 20).await.unwrap();
        assert_eq!((at, audits[0].action.as_str()), (1, "settings.update"));
        assert!(ops.get_ops_telemetry().await.unwrap().audit_logs_24h >= 1);
        let (hot, cold) = hsvc.hot_cold_object_counts().await;
        let metrics = omi_svc_admin::health::render_prometheus_metrics_with_runtime(
            hot,
            cold,
            Some(hsvc.pool_metrics()),
            0,
        );
        assert!(metrics.contains("omi_tiering_hot_cold_objects"));

        let ov = AnalyticsService::new(p.clone()).get_dashboard_overview(7).await.unwrap();
        assert!(ov.days == 7 && ov.daily_series.len() == 7 && ov.kpi.total_users >= 2);
        usvc.delete_user(&u2).await.unwrap();
        assert_clean(p, "fulladmin").await;
    })
    .await;
}

#[tokio::test]
async fn live_pg19_prometheus_runtime_and_page_url_scheme_safety() {
    use omi_svc_admin::health::{DbPoolMetrics, render_prometheus_metrics_with_runtime};
    observe_http_request(200, Duration::from_millis(8));
    observe_media_ipc(Duration::from_millis(3));
    let m = render_prometheus_metrics_with_runtime(
        42,
        17,
        Some(DbPoolMetrics {
            size: 12,
            available: 9,
            waiting: 1,
        }),
        3,
    );
    for needle in [
        "omi_tiering_hot_cold_objects{tier=\"hot\"} 42",
        "omi_tiering_hot_cold_objects{tier=\"cold\"} 17",
        "omi_access_log_dropped_total 3",
        "omi_db_pool_connections{state=\"size\"} 12",
        "omi_db_pool_connections{state=\"available\"} 9",
        "omi_db_pool_connections{state=\"waiting\"} 1",
        "omi_media_process_duration_seconds_count ",
    ] {
        assert!(m.contains(needle), "missing metric line {needle:?}");
    }

    with_env("page_url", |env| async move {
        let ops = OpsService::new(env.pool.clone());
        for (i, bad_url) in [
            "javascript:alert(1)",
            "data:text/html,<script>alert(1)</script>",
            "vbscript:msgbox(1)",
            "//evil.example/phish",
        ]
        .iter()
        .enumerate()
        {
            let err = ops
                .create_page(PageUpsertInput {
                    page_type: "external".into(),
                    slug: format!("bad-{i}"),
                    name: "Bad".into(),
                    url: (*bad_url).into(),
                    ..Default::default()
                })
                .await
                .unwrap_err();
            assert_eq!(err.status, 422, "must reject unsafe page url {bad_url:?}");
        }
        let ok = ops
            .create_page(PageUpsertInput {
                page_type: "external".into(),
                slug: "docs".into(),
                name: "Docs".into(),
                url: "https://docs.example.com/guide".into(),
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(ok.url, "https://docs.example.com/guide");

        // Wave 2.2: external requires non-empty url; internal clears url; !show_in_footer clears footer_group.
        let empty_ext = ops
            .create_page(PageUpsertInput {
                page_type: "external".into(),
                slug: "ext-empty".into(),
                name: "ExtEmpty".into(),
                url: "   ".into(),
                ..Default::default()
            })
            .await
            .unwrap_err();
        assert_eq!(empty_ext.status, 422);
        let int_pg = ops
            .create_page(PageUpsertInput {
                page_type: "internal".into(),
                slug: "int-norm".into(),
                name: "IntNorm".into(),
                url: "https://ignored.example/x".into(),
                show_in_footer: Some(false),
                footer_group: Some("legal".into()),
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(int_pg.url, "");
        assert_eq!(int_pg.footer_group, "");
    })
    .await;
}

#[tokio::test]
async fn live_pg19_ce_c1_c2_c3_c4_c5_billing_safety_and_deadlock_freedom() {
    with_env("ce_billing", |env| async move {
        let p = &env.pool;
        let drvs = Arc::new(DriverFactory::new(p.clone(), env.cipher.clone()));
        let ps = Arc::new(PlanService::new(p.clone(), Some(Arc::clone(&drvs))));
        let cs = Arc::new(CouponService::new(p.clone()));
        let os = Arc::new(OrderService::new(
            p.clone(),
            Some(env.settings.clone()),
            ps.clone(),
            cs.clone(),
            drvs,
            None,
            "http://localhost",
        ));
        let us = AdminUserService::new(p.clone());
        let gsvc = AdminGroupService::new(p.clone());
        let vip = gsvc
            .create_group(GroupUpsertInput {
                name: "VIP-CE".into(),
                intro: "VIP".into(),
                options: GroupOptions::default(),
                ..Default::default()
            })
            .await
            .unwrap();
        let buyer = us
            .create_user(AdminUserCreateInput {
                username: "ce_buyer".into(),
                email: "ce_buyer@example.com".into(),
                password: "StrongPassword!123".into(),
                ..Default::default()
            })
            .await
            .unwrap();

        let nr_in = PlanUpsertInput {
            plan_type: PLAN_TYPE_GROUP.into(),
            name: "OneShot".into(),
            intro: "Non-renewable".into(),
            is_renewable: Some(false),
            is_enabled: Some(true),
            group_ids: vec![vip.id.clone()],
            prices: vec![PlanPriceInput {
                name: "Once".into(),
                duration_days: Some(30),
                price_cents: 500,
                currency: "CNY".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        let plan_nr = ps.create_plan(nr_in.clone()).await.unwrap();
        let plan_ren = ps
            .create_plan(PlanUpsertInput {
                plan_type: PLAN_TYPE_GROUP.into(),
                name: "Renewable".into(),
                is_renewable: Some(true),
                is_enabled: Some(true),
                group_ids: vec![vip.id.clone()],
                prices: vec![PlanPriceInput {
                    name: "Monthly".into(),
                    duration_days: Some(30),
                    price_cents: 400,
                    currency: "CNY".into(),
                    ..Default::default()
                }],
                ..Default::default()
            })
            .await
            .unwrap();

        // CE-C1 part A: overdue un-expired pending order still blocks duplicate create_order.
        let o1 = os
            .create_order(&buyer, &plan_nr.id, &plan_nr.prices[0].id, "")
            .await
            .unwrap();
        let c = p.get().await.unwrap();
        c.execute(
            "UPDATE orders_hot SET expires_at = now() - interval '10 minutes' WHERE id::text = $1",
            &[&o1.id],
        )
        .await
        .unwrap();
        let e1 = os
            .create_order(&buyer, &plan_nr.id, &plan_nr.prices[0].id, "")
            .await
            .unwrap_err();
        assert_eq!((e1.status, e1.code.as_str()), (409, "PLAN_NOT_RENEWABLE"));

        // CE-C5: pending order blocks mutating price/entitlements or deleting plan,
        // while cosmetic/disable updates remain allowed.
        let mut cosmetic = nr_in.clone();
        cosmetic.intro = "Updated copy".into();
        cosmetic.is_enabled = Some(false);
        cosmetic.prices[0].id = plan_nr.prices[0].id.clone();
        assert!(ps.update_plan(&plan_nr.id, cosmetic.clone()).await.is_ok());

        let mut price_mut = cosmetic.clone();
        price_mut.is_enabled = Some(true);
        price_mut.prices[0].price_cents = 999;
        let e_mut = ps.update_plan(&plan_nr.id, price_mut.clone()).await.unwrap_err();
        assert_eq!((e_mut.status, e_mut.code.as_str()), (409, "PLAN_HAS_PENDING_ORDERS"));
        let e_del = ps.delete_plan(&plan_nr.id).await.unwrap_err();
        assert_eq!((e_del.status, e_del.code.as_str()), (409, "PLAN_HAS_PENDING_ORDERS"));

        // CE-C4: capture_state='capturing' blocks cancel_order, admin_update_order, and expire_pending_orders.
        let ds = AdminDriverService::new(p.clone(), env.cipher.clone());
        let ep = ds
            .create_driver(DriverUpsertInput {
                category: "payment".into(),
                provider: "epay".into(),
                name: "CE Epay".into(),
                options: json!({"api_url": "https://epay.test", "pid": "1001", "key": "k1"})
                    .as_object()
                    .cloned(),
                is_enabled: Some(true),
                is_default: true,
            })
            .await
            .unwrap();
        c.execute(
            "INSERT INTO order_payments_hot (order_id, trade_no, payment_no, driver_id, channel, expected_cents, actual_cents, status, raw_callback, created_at) \
             VALUES ($1::text::uuid, $2, 'PAY_C4_FENCE', $3::text::uuid, 'paypal_v2', 500, 0, 'initiated', '{\"capture_state\":\"capturing\"}'::jsonb, now())",
            &[&o1.id, &o1.trade_no, &ep.id],
        )
        .await
        .unwrap();
        assert_eq!(
            os.cancel_order(&buyer, &o1.trade_no, false).await.unwrap_err().code,
            "PAYMENT_CAPTURE_IN_PROGRESS"
        );
        assert_eq!(
            os.admin_update_order(&o1.trade_no, "cancelled").await.unwrap_err().code,
            "PAYMENT_CAPTURE_IN_PROGRESS"
        );
        assert_eq!(os.expire_pending_orders().await.unwrap(), 0);

        // Also verify dedicated capture_state='capture_uncertain' fences cancel/admin-update/manual-paid/expire.
        c.execute(
            "UPDATE order_payments_hot SET capture_state = 'capture_uncertain' WHERE payment_no = 'PAY_C4_FENCE'",
            &[],
        )
        .await
        .unwrap();
        assert_eq!(
            os.cancel_order(&buyer, &o1.trade_no, false).await.unwrap_err().code,
            "PAYMENT_CAPTURE_IN_PROGRESS"
        );
        assert_eq!(
            os.admin_update_order(&o1.trade_no, "paid").await.unwrap_err().code,
            "PAYMENT_CAPTURE_IN_PROGRESS"
        );

        // Transition capture_state -> capture_failed unlocks cancel_order, which unlocks CE-C5 plan edit.
        c.execute(
            "UPDATE order_payments_hot SET capture_state = 'capture_failed', raw_callback = '{\"capture_state\":\"capture_failed\"}'::jsonb WHERE payment_no = 'PAY_C4_FENCE'",
            &[],
        )
        .await
        .unwrap();
        os.cancel_order(&buyer, &o1.trade_no, false).await.unwrap();
        // PAY-10/13: repeating cancel_order on an already-cancelled order is idempotent (Ok).
        os.cancel_order(&buyer, &o1.trade_no, false).await.unwrap();
        let plan_nr = ps.update_plan(&plan_nr.id, price_mut).await.unwrap();
        assert_eq!(plan_nr.prices[0].price_cents, 999);

        // CE-C1 part B + PAY-08: settle_order re-checks non-renewable active subscription;
        // conflicting second payment acks 200 and queues a payment_reconciliation_queue row without marking paid.
        let o_win = os
            .create_order(&buyer, &plan_nr.id, &plan_nr.prices[0].id, "")
            .await
            .unwrap();
        let o_dup_id: Uuid = c
            .query_one(
                "INSERT INTO orders_hot (trade_no, user_id, plan_id, plan_price_id, amount_cents, discount_cents, payable_cents, currency, status, expires_at, created_at) \
                 VALUES ('OMI_DUP_NR', $1::text::uuid, $2::text::uuid, $3::text::uuid, 999, 0, 999, 'CNY', 'pending', now() + interval '1 hour', now()) RETURNING id",
                &[&buyer, &plan_nr.id, &plan_nr.prices[0].id],
            )
            .await
            .unwrap()
            .get(0);
        let init_win = os
            .initiate_payment(&buyer, &o_win.trade_no, &ep.id, "http://localhost/r", "127.0.0.1", "http://localhost")
            .await
            .unwrap();
        let init_dup = os
            .initiate_payment(&buyer, "OMI_DUP_NR", &ep.id, "http://localhost/r", "127.0.0.1", "http://localhost")
            .await
            .unwrap();
        os.handle_payment_webhook(&ep.id, &epay_webhook("1001", &init_win.payment_no, "GW_W", "9.99", "k1"))
            .await
            .unwrap();
        let dup_ack = os
            .handle_payment_webhook(&ep.id, &epay_webhook("1001", &init_dup.payment_no, "GW_D", "9.99", "k1"))
            .await
            .unwrap();
        assert_eq!(dup_ack.payment_status, "closed");
        let recon_cnt: i64 = c
            .query_one(
                "SELECT COUNT(*) FROM payment_reconciliation_queue WHERE order_id = $1 AND reason = 'non_renewable_conflict'",
                &[&o_dup_id],
            )
            .await
            .unwrap()
            .get(0);
        assert_eq!(recon_cnt, 1, "PAY-08: non-renewable conflict must be queued for reconciliation");

        // CE-C2: concurrent create_order_with_idempotency + initiate_payment_with_idempotency + conflict 409.
        let idem_orders = join_all((0..6).map(|_| {
            let (s, u, pl, pr) = (os.clone(), buyer.clone(), plan_ren.id.clone(), plan_ren.prices[0].id.clone());
            tokio::spawn(async move {
                s.create_order_with_idempotency(&u, &pl, &pr, "", Some("idem-k1")).await.unwrap().id
            })
        }))
        .await;
        let uniq: std::collections::HashSet<String> = idem_orders.into_iter().map(|r| r.unwrap()).collect();
        assert_eq!(uniq.len(), 1);
        let c_ord = os
            .create_order_with_idempotency(&buyer, &plan_ren.id, &plan_ren.prices[0].id, "DIFF", Some("idem-k1"))
            .await
            .unwrap_err();
        assert_eq!((c_ord.status, c_ord.code.as_str()), (409, "IDEMPOTENCY_CONFLICT"));

        let o_pay = os
            .create_order(&buyer, &plan_ren.id, &plan_ren.prices[0].id, "")
            .await
            .unwrap();
        let p_in = |ret: &'static str| omi_svc_admin::order::InitiatePaymentInput {
            user_id: &buyer,
            trade_no: &o_pay.trade_no,
            driver_id: &ep.id,
            return_url: ret,
            client_ip: "127.0.0.1",
            fallback_base_url: "http://localhost",
            idempotency_key: Some("pay-idem-k1"),
        };
        let p1 = os.initiate_payment_with_idempotency(p_in("http://localhost/r1")).await.unwrap();
        let p2 = os.initiate_payment_with_idempotency(p_in("http://localhost/r1")).await.unwrap();
        assert_eq!(p1.payment_no, p2.payment_no);
        let p_conflict = os.initiate_payment_with_idempotency(p_in("http://localhost/r2")).await.unwrap_err();
        assert_eq!((p_conflict.status, p_conflict.code.as_str()), (409, "IDEMPOTENCY_CONFLICT"));

        let exp = AdminExporter::new(p.clone(), None, env.tmp.path());
        let ex1 = exp.create_export_with_idempotency(&env.admin_id, "users", "csv", Some("exp-k1")).await.unwrap();
        let ex2 = exp.create_export_with_idempotency(&env.admin_id, "users", "csv", Some("exp-k1")).await.unwrap();
        assert_eq!(ex1.id, ex2.id);
        let ex_conflict = exp.create_export_with_idempotency(&env.admin_id, "users", "xlsx", Some("exp-k1")).await.unwrap_err();
        assert_eq!((ex_conflict.status, ex_conflict.code.as_str()), (409, "IDEMPOTENCY_CONFLICT"));

        // CE-C3: concurrent create + cancel + expire_pending_orders over shared coupon -> 0 deadlocks.
        let cp = cs
            .create_coupon(CouponUpsertInput {
                code: "RACEC3".into(),
                discount_type: COUPON_TYPE_FIXED.into(),
                discount_value: 50,
                max_uses: Some(100),
                is_enabled: Some(true),
                ..Default::default()
            })
            .await
            .unwrap();
        let mut tasks = Vec::new();
        for _ in 0..8 {
            let (s, u, pl, pr, code) = (os.clone(), buyer.clone(), plan_ren.id.clone(), plan_ren.prices[0].id.clone(), cp.code.clone());
            tasks.push(tokio::spawn(async move {
                let o = s.create_order(&u, &pl, &pr, &code).await?;
                s.cancel_order(&u, &o.trade_no, false).await
            }));
        }
        let s_exp = os.clone();
        let exp_h = tokio::spawn(async move {
            for _ in 0..5 {
                s_exp.expire_pending_orders().await?;
            }
            Ok::<_, AppError>(())
        });
        for t in tasks {
            assert!(t.await.unwrap().is_ok(), "CE-C3: concurrent create/cancel deadlocked");
        }
        assert!(exp_h.await.unwrap().is_ok(), "CE-C3: expire_pending_orders deadlocked");
        assert_eq!(cs.get_coupon_by_code("RACEC3").await.unwrap().used_count, 0);
        assert_clean(p, "ce_c1_c5").await;
    })
    .await;
}

struct OrderedPhotoCleaner {
    inner: MockPhotoCleaner,
    events: Arc<std::sync::Mutex<Vec<&'static str>>>,
}

#[async_trait]
impl PhotoCleaner for OrderedPhotoCleaner {
    async fn delete_photos(
        &self,
        ids: &[String],
        uid: &str,
        force: bool,
    ) -> Result<usize, AppError> {
        self.events.lock().unwrap().push("delete_photos");
        self.inner.delete_photos(ids, uid, force).await
    }
}

#[tokio::test]
async fn live_pg19_ce_b6_e1_f4_user_delete_export_reclaim_and_ticket_rehydrate() {
    with_env("ce_b6_e1_f4", |env| async move {
        let p = &env.pool;
        let c = p.get().await.unwrap();
        let events = Arc::new(std::sync::Mutex::new(Vec::<&'static str>::new()));
        let ev_hook = Arc::clone(&events);
        let hook: AuthInvalidateHook = Arc::new(move |_| ev_hook.lock().unwrap().push("auth_invalidate"));

        // CE-B6: seed user + PAT + live photo + tagged album.
        let us_no_cleaner = AdminUserService::new(p.clone())
            .with_settings(Arc::clone(&env.settings))
            .with_auth_invalidate_hook(Arc::clone(&hook));
        let uid = us_no_cleaner
            .create_user(AdminUserCreateInput {
                username: "b6_victim".into(),
                email: "b6@example.com".into(),
                password: "StrongPassword!123".into(),
                ..Default::default()
            })
            .await
            .unwrap();
        let u_uuid = Uuid::parse_str(&uid).unwrap();
        let s_uuid = Uuid::parse_str(&env.local_storage_id).unwrap();
        let g_uuid = Uuid::parse_str(&env.default_group_id).unwrap();
        c.execute(
            "INSERT INTO personal_access_tokens (user_id, name, token_hash, abilities) VALUES ($1, 't', repeat('c', 64), '[\"*\"]'::jsonb)",
            &[&u_uuid],
        )
        .await
        .unwrap();
        let bid: Uuid = c
            .query_one(
                "INSERT INTO file_blobs (storage_id, sha256, md5, object_key, size_bytes, mime_type, ext, ref_count) \
                 VALUES ($1, repeat('d', 64), repeat('e', 32), '2026/12/b6.png', 1024, 'image/png', 'png', 1) RETURNING id",
                &[&s_uuid],
            )
            .await
            .unwrap()
            .get(0);
        c.execute(
            "INSERT INTO photo_routes (short_key, blob_id, user_id, group_id, visibility, scan_status, detail_tier) \
             VALUES ('b6photo001', $1, $2, $3, 'public', 'passed', 'hot')",
            &[&bid, &u_uuid, &g_uuid],
        )
        .await
        .unwrap();
        c.execute("UPDATE users SET used_capacity = 1024 WHERE id = $1", &[&u_uuid])
            .await
            .unwrap();
        let aid: Uuid = c
            .query_one("INSERT INTO albums (user_id, name) VALUES ($1, 'B6Alb') RETURNING id", &[&u_uuid])
            .await
            .unwrap()
            .get(0);
        let tid: Uuid = c
            .query_one("INSERT INTO tags (name, usage_count) VALUES ('b6_tag', 1) RETURNING id", &[])
            .await
            .unwrap()
            .get(0);
        c.execute("INSERT INTO taggables (tag_id, target_type, target_id) VALUES ($1, 'album', $2)", &[&tid, &aid])
            .await
            .unwrap();

        // Without PhotoCleaner, delete_user MUST freeze + revoke PATs + invalidate auth, then refuse broken SQL fallback!
        let err = us_no_cleaner.delete_user(&uid).await.unwrap_err();
        assert_eq!(err.code, "PHOTO_CLEANER_UNAVAILABLE");
        let (st, sv): (i16, i64) = {
            let r = c.query_one("SELECT status, session_version FROM users WHERE id = $1", &[&u_uuid]).await.unwrap();
            (r.get(0), r.get(1))
        };
        let pat_cnt: i64 = c.query_one("SELECT COUNT(*) FROM personal_access_tokens WHERE user_id = $1", &[&u_uuid]).await.unwrap().get(0);
        assert_eq!((st, sv, pat_cnt), (0, 2, 0));

        // Now wire OrderedPhotoCleaner and verify strict ordering: auth_invalidate BEFORE delete_photos!
        events.lock().unwrap().clear();
        let cleaner = Arc::new(OrderedPhotoCleaner {
            inner: MockPhotoCleaner { pool: p.clone(), deleted_ids: std::sync::Mutex::new(Vec::new()) },
            events: Arc::clone(&events),
        });
        let us_clean = AdminUserService::new(p.clone())
            .with_settings(Arc::clone(&env.settings))
            .with_auth_invalidate_hook(hook)
            .with_photo_cleaner(cleaner);
        us_clean.delete_user(&uid).await.unwrap();
        assert_eq!(*events.lock().unwrap(), vec!["auth_invalidate", "delete_photos", "auth_invalidate"]);
        let usage: i32 = c.query_one("SELECT usage_count FROM tags WHERE id = $1", &[&tid]).await.unwrap().get(0);
        assert_eq!(usage, 0, "CE-B6: album tag usage_count must be decremented");

        // CE-E1: AdminExporter::run_export safely reclaims stuck 'running' row left by crashed worker.
        let exp = AdminExporter::new(p.clone(), None, env.tmp.path());
        let ae = exp.create_export(&env.admin_id, "users", "csv").await.unwrap();
        c.execute("UPDATE admin_exports_hot SET status = 'running' WHERE id::text = $1", &[&ae.id])
            .await
            .unwrap();
        exp.run_export(&ae.id).await.unwrap();
        let dl = exp.get_export_for_download(&ae.id, &env.admin_id).await.unwrap();
        assert!(Path::new(&dl.file_path).is_file());

        // CE-F4: TicketService::reply_ticket rehydrates ticket BEFORE inserting reply.
        let tks = TicketService::new(p.clone());
        let tk = tks.create_ticket(&env.admin_id, "F4 test", "body").await.unwrap();
        let replied = tks.reply_ticket(&tk.issue_no, &env.admin_id, true, "rehydrated first").await.unwrap();
        assert_eq!(replied.status, TICKET_STATUS_REPLIED);
        assert_eq!(replied.replies.len(), 1);
        assert_eq!(replied.replies[0].content, "rehydrated first");

        assert_clean(p, "ce_b6_e1_f4").await;
    })
    .await;
}

#[test]
fn perf_security_ip_referer_and_xlsx_microbench() {
    use omi_svc_admin::security::{CompiledIpRules, extract_referer_host_fast};
    use std::net::{IpAddr, Ipv4Addr};
    use std::time::Instant;

    let now = Utc::now();
    let rules: Vec<IpRule> = (1..=64)
        .map(|i| IpRule {
            id: format!("r{i}"),
            cidr_or_ip: format!("198.51.{i}.0/24"),
            list_type: "block".into(),
            note: String::new(),
            enabled: true,
            expires_at: None,
            created_at: now,
        })
        .collect();
    let compiled = CompiledIpRules::from_rules(&rules);
    let ip_miss = IpAddr::V4(Ipv4Addr::new(203, 0, 113, 7));
    let n_ip = 100_000u32;
    let t0 = Instant::now();
    let mut blocked = 0u32;
    for _ in 0..n_ip {
        blocked += u32::from(std::hint::black_box(
            compiled.is_blocked_fast(std::hint::black_box(ip_miss)),
        ));
    }
    let ip_ns = t0.elapsed().as_nanos() as f64 / f64::from(n_ip);
    assert_eq!(blocked, 0);

    let referer = "https://cdn.sub.example.com:8443/gallery/2026/photo.webp?w=800#top";
    let n_ref = 100_000u32;
    let t1 = Instant::now();
    let mut len_sum = 0usize;
    for _ in 0..n_ref {
        len_sum += extract_referer_host_fast(std::hint::black_box(referer)).map_or(0, |h| h.len());
    }
    let ref_ns = t1.elapsed().as_nanos() as f64 / f64::from(n_ref);
    assert!(len_sum > 0);

    let rows: Vec<Vec<String>> = (0..1_000)
        .map(|i| {
            vec![
                format!("id-{i}"),
                format!("user_{i}"),
                format!("u{i}@example.com"),
                "active".into(),
                "1048576".into(),
                "2026-12-12T00:00:00Z".into(),
            ]
        })
        .collect();
    let t2 = Instant::now();
    let xlsx = write_xlsx_bytes(
        "users",
        &["id", "username", "email", "status", "bytes", "created_at"],
        &rows,
    )
    .unwrap();
    let xlsx_ms = t2.elapsed().as_secs_f64() * 1000.0;
    assert!(xlsx.len() > 2000);
    eprintln!(
        "[PERF omi-svc-admin] ip_64_cidrs={ip_ns:.1}ns/op  referer_parse={ref_ns:.1}ns/op  xlsx_1000r={xlsx_ms:.2}ms"
    );
}

#[tokio::test]
async fn live_pg19_audit_fault_injection_h01_h02_m01_m08_m11() {
    with_env("audit_admin", |env| async move {
        let p = env.pool.clone();
        let df = Arc::new(DriverFactory::new(p.clone(), env.cipher.clone()));
        let plans = Arc::new(PlanService::new(p.clone(), Some(Arc::clone(&df))));
        let coupons = Arc::new(CouponService::new(p.clone()));
        let orders = OrderService::new(
            p.clone(),
            Some(Arc::clone(&env.settings)),
            Arc::clone(&plans),
            Arc::clone(&coupons),
            Arc::clone(&df),
            None,
            "http://localhost",
        );
        let epay_key = "epay_secret_h01";
        let epay_pid = "1001";
        let epay_enc = env
            .cipher
            .encrypt_json(&json!({
                "pid": epay_pid,
                "key": epay_key,
                "api_url": "https://pay.example.com"
            }))
            .unwrap();
        let pay_did: String = p
            .get()
            .await
            .unwrap()
            .query_one(
                "INSERT INTO drivers (category, name, provider, options_encrypted, is_enabled, is_default) VALUES ('payment','EPay H01','epay',$1,true,true) RETURNING id::text",
                &[&epay_enc],
            )
            .await
            .unwrap()
            .get(0);

        let pl = plans
            .create_plan(PlanUpsertInput {
                name: "Pro Plan H01".into(),
                plan_type: PLAN_TYPE_GROUP.into(),
                group_ids: vec![env.default_group_id.clone()],
                is_enabled: Some(true),
                is_renewable: Some(true),
                prices: vec![PlanPriceInput {
                    name: "Monthly".into(),
                    duration_days: Some(30),
                    price_cents: 1990,
                    currency: "CNY".into(),
                    ..Default::default()
                }],
                ..Default::default()
            })
            .await
            .unwrap();

        // H01: Fault-inject a PostgreSQL failure on notifications_hot INSERT during settle_order.
        {
            let c = p.get().await.unwrap();
            c.batch_execute(
                "CREATE OR REPLACE FUNCTION omi_test_fail_order_notif() RETURNS trigger AS $$ \
                 BEGIN IF NEW.type = 'order_paid' THEN RAISE EXCEPTION 'simulated notification failure'; END IF; RETURN NEW; END; \
                 $$ LANGUAGE plpgsql; \
                 DROP TRIGGER IF EXISTS trg_fail_order_notif ON notifications_hot; \
                 CREATE TRIGGER trg_fail_order_notif BEFORE INSERT ON notifications_hot FOR EACH ROW EXECUTE FUNCTION omi_test_fail_order_notif();",
            )
            .await
            .unwrap();
        }
        let ord = orders
            .create_order(&env.admin_id, &pl.id, &pl.prices[0].id, "")
            .await
            .unwrap();
        let init1 = orders
            .initiate_payment(&env.admin_id, &ord.trade_no, &pay_did, "", "127.0.0.1", "http://localhost")
            .await
            .unwrap();
        // M01: Re-initiating payment for the same order + driver reuses the persisted attempt.
        let init2 = orders
            .initiate_payment(&env.admin_id, &ord.trade_no, &pay_did, "", "127.0.0.1", "http://localhost")
            .await
            .unwrap();
        assert_eq!(init1.payment_no, init2.payment_no, "M01: saved attempt must be reused");
        let att_cnt: i64 = p
            .get()
            .await
            .unwrap()
            .query_one(
                "SELECT COUNT(*) FROM order_payments_hot WHERE trade_no = $1",
                &[&ord.trade_no],
            )
            .await
            .unwrap()
            .get(0);
        assert_eq!(att_cnt, 1, "M01: must not create duplicate payment attempt");

        let wh = epay_webhook(epay_pid, &init1.payment_no, "GW_H01_1", "19.90", epay_key);
        let wres = orders.handle_payment_webhook(&pay_did, &wh).await.unwrap();
        assert_eq!(wres.order_status, ORDER_STATUS_PAID);
        assert_eq!(wres.payment_status, "succeeded");
        let persisted_order = orders.get_order(&ord.trade_no, &env.admin_id, true).await.unwrap();
        assert_eq!(
            persisted_order.status, ORDER_STATUS_PAID,
            "H01: notification failure must NOT roll back settled order"
        );
        let (grs, _) = orders.list_user_subscriptions(&env.admin_id).await.unwrap();
        assert!(
            grs.iter().any(|g| g.source_order_id.as_deref() == Some(ord.id.as_str())),
            "H01: user entitlement must be durably granted once"
        );
        {
            let c = p.get().await.unwrap();
            c.batch_execute(
                "DROP TRIGGER IF EXISTS trg_fail_order_notif ON notifications_hot; \
                 DROP FUNCTION IF EXISTS omi_test_fail_order_notif();",
            )
            .await
            .unwrap();
        }
        assert_clean(&p, "H01+M01").await;

        // H02 / ADM-15: Re-seeding with a new Cipher must NOT overwrite existing encrypted default storage
        // (ON CONFLICT DO NOTHING preserves the original key's ciphertext so a second pod cannot corrupt it).
        let k2 = crypto::generate_key_hex().unwrap();
        let c2 = Cipher::from_hex(&k2).unwrap();
        seed_initial_data(
            &p,
            &c2,
            SeedParams {
                site_url: "http://localhost".into(),
                data_dir: env.data_dir.clone(),
                admin_username: "admin".into(),
                admin_email: "admin@example.com".into(),
                admin_password: "AdminPassword!123".into(),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        let enc_after: Vec<u8> = p
            .get()
            .await
            .unwrap()
            .query_one(
                "SELECT options_encrypted FROM storages WHERE prefix = 'local'",
                &[],
            )
            .await
            .unwrap()
            .get(0);
        assert!(
            c2.decrypt_json::<Value>(&enc_after).is_err(),
            "ADM-15: re-seed with foreign key must not overwrite local storage"
        );
        let dec_after: Value = env
            .cipher
            .decrypt_json(&enc_after)
            .expect("ADM-15: original key must still decrypt default storage");
        assert!(dec_after.get("root_dir").is_some());

        // M08 (AdminExporter): Retain file_path locator when remove_file fails; clear once removable.
        let aexp = AdminExporter::new(p.clone(), None, &env.data_dir);
        let ro_dir = env.tmp.path().join("exports").join("ro_exp");
        fs::create_dir_all(&ro_dir).unwrap();
        let exp_file = ro_dir.join("stale.csv");
        fs::write(&exp_file, b"id\n1\n").unwrap();
        let exp_fp = exp_file.to_string_lossy().into_owned();
        let aid_u = Uuid::parse_str(&env.admin_id).unwrap();
        let past = Utc::now() - ChronoDuration::hours(2);
        let row_id: Uuid = p
            .get()
            .await
            .unwrap()
            .query_one(
                "INSERT INTO admin_exports_hot (admin_user_id, resource_type, format, file_path, status, expires_at, created_at) VALUES ($1,'users','csv',$2,'completed',$3,$3) RETURNING id",
                &[&aid_u, &exp_fp, &past],
            )
            .await
            .unwrap()
            .get(0);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&ro_dir, fs::Permissions::from_mode(0o555)).unwrap();
            let _ = aexp.expire_old_exports().await.unwrap();
            let r_fail = p
                .get()
                .await
                .unwrap()
                .query_one(
                    "SELECT status, file_path FROM admin_exports_hot WHERE id = $1",
                    &[&row_id],
                )
                .await
                .unwrap();
            let (st_f, fp_f): (String, String) = (r_fail.get(0), r_fail.get(1));
            fs::set_permissions(&ro_dir, fs::Permissions::from_mode(0o755)).unwrap();
            assert_eq!(st_f, "expired");
            assert_eq!(fp_f, exp_fp, "M08: must retain file_path when unlink fails");

            let cleaned = aexp.expire_old_exports().await.unwrap();
            assert!(cleaned >= 1);
            let fp_ok: String = p
                .get()
                .await
                .unwrap()
                .query_one("SELECT file_path FROM admin_exports_hot WHERE id = $1", &[&row_id])
                .await
                .unwrap()
                .get(0);
            assert!(fp_ok.is_empty() && !exp_file.exists(), "M08: subsequent run cleans file and clears locator");
        }

        // M11: Clearing failed_jobs preserves photo_rehandle batch failure counts & failed status.
        let batch_id = format!("batch-m11-{}", Uuid::new_v4());
        let exp_t = Utc::now() + ChronoDuration::hours(24);
        let meta = json!({
            "owner_user_id": env.admin_id,
            "is_admin_batch": true,
            "total": 2,
            "inline_failed": 0,
            "inline_errors": []
        });
        {
            let c = p.get().await.unwrap();
            c.execute(
                "INSERT INTO idempotency_keys (scope, actor_key, idempotency_key, request_hash, response_json, expires_at) VALUES ('rehandle_batch','batch',$1,$2,$3,$4)",
                &[&batch_id, &crypto::sha256_hex(batch_id.as_bytes()), &meta, &exp_t],
            )
            .await
            .unwrap();
            for pid in ["p-fail-1", "p-fail-2"] {
                let payload = json!({ "batch_id": batch_id, "photo_id": pid, "handle_driver_id": "" });
                c.execute(
                    "INSERT INTO failed_jobs (queue, job_type, payload, exception, failed_at) VALUES ('media','photo_rehandle',$1,'decode boom',now())",
                    &[&payload],
                )
                .await
                .unwrap();
            }
        }
        let qsvc = AdminQueueService::new(p.clone());
        let cleared = qsvc.clear_failed_jobs("media").await.unwrap();
        assert_eq!(cleared, 2);
        let rh = omi_svc_media::RehandleService::new(
            p.clone(),
            Some(Arc::clone(&env.settings)),
            None,
            None,
            None,
            omi_core::policy::Evaluator::new(p.clone()),
            None,
            None,
            None,
        );
        let st = rh.get_status(&batch_id).await.unwrap();
        assert_eq!(
            (st.total, st.processed, st.failed, st.status.as_str()),
            (2, 2, 2, "failed"),
            "M11: clearing failed_jobs must not turn failed batch into completed"
        );
        assert_eq!(st.errors.len(), 2);
        assert_clean(&p, "M11").await;
    })
    .await;
}

#[tokio::test]
async fn live_pg19_p2_idemp_biz_invariants() {
    with_env("p2_biz", |env| async move {
        let p = env.pool.clone();
        let c = p.get().await.unwrap();

        // ADM-02: same-group update succeeds (no 23505 on idx_user_groups_manual_unique),
        // negative base_capacity rejected with 422, and grant_capacity is idempotent.
        let usvc = AdminUserService::new(p.clone());
        let bad_bc = usvc
            .update_user(
                &env.admin_id,
                AdminUserUpdateInput {
                    base_capacity: Some(-1),
                    ..Default::default()
                },
            )
            .await
            .unwrap_err();
        assert_eq!(bad_bc.status, 422);
        usvc.update_user(
            &env.admin_id,
            AdminUserUpdateInput {
                group_id: Some(env.default_group_id.clone()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        let (g1, rep1) = usvc
            .grant_capacity(&env.admin_id, Some(&env.admin_id), 4096, None, Some("cap-k1"))
            .await
            .unwrap();
        let (g2, rep2) = usvc
            .grant_capacity(&env.admin_id, Some(&env.admin_id), 4096, None, Some("cap-k1"))
            .await
            .unwrap();
        assert!(!rep1 && rep2 && g1.id == g2.id && g1.capacity_bytes == 4096);

        // Redacted Debug on AdminUserCreateInput / AdminUserUpdateInput.
        let dbg_c = format!(
            "{:?}",
            AdminUserCreateInput {
                username: "u".into(),
                password: "SuperSecretPassword!".into(),
                ..Default::default()
            }
        );
        assert!(!dbg_c.contains("SuperSecretPassword!"));

        // F-06: duplicate plan price id rejected before mutates_terms.
        let ps = PlanService::new(p.clone(), None);
        let pl = ps
            .create_plan(PlanUpsertInput {
                plan_type: "capacity".into(),
                name: "Cap".into(),
                capacity_bytes: 1024,
                prices: vec![PlanPriceInput {
                    name: "M".into(),
                    duration_days: Some(30),
                    price_cents: 500,
                    currency: "CNY".into(),
                    ..Default::default()
                }],
                ..Default::default()
            })
            .await
            .unwrap();
        let dup_err = ps
            .update_plan(
                &pl.id,
                PlanUpsertInput {
                    plan_type: "capacity".into(),
                    name: "Cap".into(),
                    capacity_bytes: 1024,
                    prices: vec![
                        PlanPriceInput {
                            id: pl.prices[0].id.clone(),
                            name: "M".into(),
                            duration_days: Some(30),
                            price_cents: 500,
                            currency: "CNY".into(),
                            ..Default::default()
                        },
                        PlanPriceInput {
                            id: pl.prices[0].id.clone(),
                            name: "M-hack".into(),
                            duration_days: Some(30),
                            price_cents: 1,
                            currency: "CNY".into(),
                            ..Default::default()
                        },
                    ],
                    ..Default::default()
                },
            )
            .await
            .unwrap_err();
        assert_eq!(dup_err.status, 422);

        // F-05: in-flight lockout slot reservation prevents concurrent bypass beyond max_att.
        let sec = SecurityService::new(p.clone(), None, "")
            .with_lockout_policy(2, std::time::Duration::from_secs(60), std::time::Duration::from_secs(60));
        let slot1 = sec.try_begin_auth_attempt("alice").unwrap();
        let slot2 = sec.try_begin_auth_attempt("alice").unwrap();
        assert!(sec.try_begin_auth_attempt("alice").unwrap_err().locked);
        slot1.release();
        let slot3 = sec.try_begin_auth_attempt("alice").unwrap();
        slot2.fail();
        assert!(slot3.fail().locked);

        // PAY-12 & PAY-01: coupon normalization + local manual-paid refund idempotency & revocation.
        let df = Arc::new(DriverFactory::new(p.clone(), env.cipher.clone()));
        let cs = Arc::new(CouponService::new(p.clone()));
        let os = OrderService::new(p.clone(), None, Arc::new(ps), cs.clone(), df, None, "http://localhost");
        let _ = cs
            .create_coupon(CouponUpsertInput {
                code: "SAVE50".into(),
                discount_type: "fixed".into(),
                discount_value: 50,
                is_enabled: Some(true),
                ..Default::default()
            })
            .await
            .unwrap();
        let o1 = os
            .create_order_with_idempotency(&env.admin_id, &pl.id, &pl.prices[0].id, " save50 ", Some("ck-1"))
            .await
            .unwrap();
        let o2 = os
            .create_order_with_idempotency(&env.admin_id, &pl.id, &pl.prices[0].id, "SAVE50", Some("ck-1"))
            .await
            .unwrap();
        assert_eq!(o1.id, o2.id);
        let paid = os.admin_update_order(&o1.trade_no, "paid").await.unwrap();
        assert_eq!(paid.status, "paid");
        let (rf1, rrep1) = os
            .refund_order(
                &o1.trade_no,
                Some(&env.admin_id),
                RefundOrderInput { amount_cents: None, reason: "test".into() },
                Some("rf-k1"),
            )
            .await
            .unwrap();
        let (rf2, rrep2) = os
            .refund_order(
                &o1.trade_no,
                Some(&env.admin_id),
                RefundOrderInput { amount_cents: None, reason: "test".into() },
                Some("rf-k1"),
            )
            .await
            .unwrap();
        assert!(!rrep1 && rrep2 && rf1.id == rf2.id && rf1.status == "succeeded");
        let active_caps: i64 = c
            .query_one(
                "SELECT COUNT(*) FROM user_capacities WHERE source_order_id = $1::text::uuid AND (expired_at IS NULL OR expired_at > now())",
                &[&o1.id],
            )
            .await
            .unwrap()
            .get(0);
        assert_eq!(active_caps, 0, "PAY-12: refund must revoke order-granted capacity");

        // Health: duplicate omi_media_ipc_duration_seconds emission removed.
        let metrics = omi_svc_admin::health::render_prometheus_metrics_with_runtime(0, 0, None, 0);
        assert!(!metrics.contains("omi_media_ipc_duration_seconds"));
        assert!(metrics.contains("omi_media_process_duration_seconds"));
    })
    .await;
}
