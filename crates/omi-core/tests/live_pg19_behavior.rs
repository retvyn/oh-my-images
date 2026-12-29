//! Live PostgreSQL 19 + DuckLake behavioral tests for `omi-core`.
//! Prefixed with `live_pg19_` so `make test-offline` / `make test-fast` skip them cleanly.

use std::panic::AssertUnwindSafe;
use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::{DateTime, TimeZone, Utc};
use futures_util::FutureExt;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use omi_core::config::SettingsStore;
use omi_core::crypto::{self, Cipher};
use omi_core::db::{
    DbExt, IsolatedTestDb, ListenHub, MIGRATIONS, MigrateOptions, PgPool, SeedParams,
    check_invariants, lock_m, migrate, probe_server, seed_initial_data, with_isolated_test_db,
};
use omi_core::policy::{Evaluator, PolicyError};
use omi_core::tiering::{
    Archiver, MANAGED_TABLES, PhotoDetailPatch, Rehydrator, ensure_months,
    ensure_partition_for_month,
};
use omi_core::worker::{
    EnqueueOptions, QUEUE_CRITICAL, QUEUE_DEFAULT, QueueClient, QueueConfig, Runner, Scheduler,
    reconcile_invariants_if_leader,
};

fn ymd(y: i32, m: u32, d: u32) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(y, m, d, 0, 0, 0).single().expect("ts")
}

async fn seed_test_db(pool: &PgPool) -> tempfile::TempDir {
    let cipher = Cipher::from_hex(&crypto::generate_key_hex().expect("k")).expect("cp");
    let tmp = tempfile::tempdir().expect("tmp");
    seed_initial_data(
        pool,
        &cipher,
        SeedParams {
            site_title: "Test".into(),
            site_url: "http://127.0.0.1:8080".into(),
            data_dir: tmp.path().to_string_lossy().into_owned(),
            lakehouse_path: "/var/lib/lakehouse".into(),
            admin_username: "admin".into(),
            admin_email: "a@x.com".into(),
            admin_password: "StrongPassword!123".into(),
            ..Default::default()
        },
    )
    .await
    .expect("seed");
    tmp
}

#[tokio::test]
async fn live_pg19_migrate_constraints_and_all_21_invariants() {
    let db = IsolatedTestDb::create_empty("dbbeh")
        .await
        .expect("empty db");
    let pool = db.pool.clone();
    let res = AssertUnwindSafe(async move {
        let probe = probe_server(&pool, "/var/lib/lakehouse").await.expect("probe");
        assert!(probe.supported && probe.pg_major >= 18);
        let opts = MigrateOptions { enable_ducklake: true, lakehouse_path: "/var/lib/lakehouse".into(), progress_fn: None };
        let r1 = migrate(&pool, opts.clone()).await.expect("m1");
        let want = if probe.pg_duckdb_available { MIGRATIONS.len() } else { MIGRATIONS.iter().filter(|(n, _)| !n.contains("ducklake")).count() };
        assert_eq!((r1.applied.len(), r1.ducklake_enabled), (want, probe.pg_duckdb_available));
        assert!(migrate(&pool, opts).await.expect("m2").applied.is_empty());
        let c = pool.get().await.expect("c");
        assert_eq!(c.q_val::<i64>("SELECT count(*) FROM pg_class c JOIN pg_namespace n ON n.oid=c.relnamespace WHERE n.nspname='public' AND c.relkind IN ('r','p') AND NOT c.relispartition", &[]).await.expect("cnt"), 96);
        let _tmp = seed_test_db(&pool).await;
        for sql in [
            "INSERT INTO orders_hot (trade_no,user_id,plan_id,plan_price_id,amount_cents,discount_cents,payable_cents,status,expires_at) VALUES ('B1',uuidv7(),uuidv7(),uuidv7(),1000,100,950,'pending',now()+interval '1h')",
            "INSERT INTO orders_hot (trade_no,user_id,plan_id,plan_price_id,amount_cents,discount_cents,payable_cents,status,paid_at,expires_at) VALUES ('B2',uuidv7(),uuidv7(),uuidv7(),1000,0,1000,'paid',NULL,now()+interval '1h')",
            "INSERT INTO coupons (code,discount_type,discount_value,max_uses,used_count) VALUES ('B3','fixed',100,5,6)",
            "INSERT INTO coupons (code,discount_type,discount_value) VALUES ('B4','percent',100)",
            "INSERT INTO photo_exports_hot (admin_user_id,target_user_id,status,total_photos,processed_photos,failed_photos) VALUES (uuidv7(),uuidv7(),'running',5,4,2)",
        ] { assert!(c.execute(sql, &[]).await.is_err()); }
        let clean = check_invariants(&pool).await.expect("clean");
        assert!(
            clean.ok
                && clean.checks.len() == omi_core::db::INVARIANT_CHECK_COUNT
                && clean.total_violations == 0
        );
        c.batch_execute(
            "CREATE TABLE orders_hot_2020_01 (LIKE orders_hot); \
             INSERT INTO verify_codes (target,event,code_hash,attempts,expires_at,consumed_at) VALUES ('v@x','login',repeat('a',64),5,now()+interval '5m',now()); \
             WITH b AS (INSERT INTO file_blobs (storage_id,sha256,md5,object_key,size_bytes,mime_type,ext,ref_count,status) SELECT id,repeat('f',64),repeat('e',32),'b.webp',123,'image/webp','webp',3,'active' FROM storages LIMIT 1 RETURNING id) \
             INSERT INTO photo_routes (short_key,blob_id,group_id,visibility,scan_status,detail_tier,deleted_at) SELECT 'bs1',b.id,(SELECT id FROM groups LIMIT 1),'private','suspect','hot',now() FROM b; \
             WITH o AS (INSERT INTO orders_hot (trade_no,user_id,plan_id,plan_price_id,amount_cents,discount_cents,payable_cents,status,expires_at) VALUES ('T_BAD',uuidv7(),uuidv7(),uuidv7(),100,0,100,'pending',now()+interval '1h') RETURNING id) \
             INSERT INTO order_payments_hot (order_id,trade_no,payment_no,driver_id,channel,expected_cents,status) SELECT id,'T_BAD','P_BAD',uuidv7(),'alipay',100,'succeeded' FROM o; \
             INSERT INTO pages (type,slug,name,url,show_in_footer,footer_group) VALUES ('external','bad-ext','Bad Ext','',false,'orphan-grp'); \
             INSERT INTO impersonations (admin_user_id,target_user_id,token_hash,reason,target_session_version,expires_at) SELECT id,id,repeat('b',64),'self-imp',1,now()-interval '1m' FROM users LIMIT 1; \
             INSERT INTO storage_migrations (source_storage_id,target_storage_id,total_blobs,migrated_blobs,failed_blobs) SELECT id,id,0,1,0 FROM storages LIMIT 1; \
             WITH rc AS (INSERT INTO redeem_codes (code,reward_type,max_uses,used_count) VALUES ('BADRC','capacity',2,0) RETURNING id) \
             INSERT INTO redeem_code_uses (code_id,user_id) SELECT rc.id,u.id FROM rc CROSS JOIN (SELECT id FROM users LIMIT 1) u;",
        ).await.expect("inj");
        let bad = check_invariants(&pool).await.expect("bad");
        assert!(!bad.ok && bad.checks.len() == omi_core::db::INVARIANT_CHECK_COUNT);
        for k in [
            "blob_refcount_consistency",
            "no_orphan_hot_partitions",
            "verify_codes_attempt_bounds",
            "scan_status_violation_parity",
            "order_payments_status_order_parity",
            "recycle_bin_state_consistency",
            "pages_placement_and_url_consistency",
            "impersonations_bounds_consistency",
            "storage_migrations_progress_bounds",
            "redeem_codes_ledger_reconciliation",
        ] {
            assert!(!bad.checks.iter().find(|x| x.name == k).expect(k).ok, "expected violation for {k}");
        }
    }).catch_unwind().await;
    db.cleanup().await;
    if let Err(p) = res {
        std::panic::resume_unwind(p);
    }
}

#[tokio::test]
async fn live_pg19_settings_store_ce_g5_coherence_ttl_and_notify() {
    with_isolated_test_db("cfg", |pool, dsn| async move {
        let store = Arc::new(SettingsStore::with_ttl(Some(pool.clone()), Duration::from_millis(250)));
        let hits = Arc::new(AtomicUsize::new(0));
        let h = Arc::clone(&hits);
        store.on_invalidate(move |_| { h.fetch_add(1, Ordering::SeqCst); });
        store.set("site", "title", &"OMI Rust", false).await.expect("t");
        store.set("security", "api_key", &"sec", true).await.expect("s");
        store.set("security", "domains", &"a.com, b.com;\nc.com", false).await.expect("d");
        assert_eq!(store.get_string("site", "title", "fb").await, "OMI Rust");
        assert_eq!(store.get_string("site", "missing", "fb").await, "fb");
        assert_eq!(store.get_string_slice("security", "domains").await, vec!["a.com", "b.com", "c.com"]);
        assert!(!store.get_group("security", false).await.expect("p").contains_key("api_key"));
        assert!(store.get_group("security", true).await.expect("a").contains_key("api_key"));
        pool.get().await.expect("c").execute("UPDATE settings SET payload='\"TTL\"'::jsonb WHERE \"group\"='site' AND name='title'", &[]).await.expect("u");
        assert_eq!(store.get_string("site", "title", "fb").await, "OMI Rust");
        tokio::time::sleep(Duration::from_millis(280)).await;
        assert_eq!(store.get_string("site", "title", "fb").await, "TTL");
        let (hub, cancel) = (ListenHub::new(dsn), CancellationToken::new());
        let (sc, hc, cc) = (Arc::clone(&store), Arc::clone(&hub), cancel.clone());
        let lt = tokio::spawn(async move { sc.start_invalidation_listener(&hc, cc).await.ok(); });
        tokio::time::sleep(Duration::from_millis(120)).await;
        store.notify("site:title").await;
        tokio::time::sleep(Duration::from_millis(120)).await;
        cancel.cancel();
        lt.await.ok();
        assert!(hits.load(Ordering::SeqCst) >= 4);
        store.close();
    }).await;
}

#[tokio::test]
async fn live_pg19_policy_quota_rate_limit_and_ce_g5_unknown_group_fallback() {
    with_isolated_test_db("policy", |pool, _| async move {
        let _tmp = seed_test_db(&pool).await;
        let c = pool.get().await.expect("c");
        let r = c.q_one("SELECT (SELECT id::text FROM users WHERE username='admin'), (SELECT id::text FROM groups WHERE is_default=true LIMIT 1), (SELECT id::text FROM storages LIMIT 1)", &[]).await.expect("ids");
        let (uid, gid, sid): (String, String, String) = (r.get(0), r.get(1), r.get(2));
        let eval = Evaluator::new(pool.clone());
        let settings = SettingsStore::new(Some(pool.clone()));
        eval.bind_settings(&settings);
        let mut pol = eval.resolve_for_user(&uid).await.expect("res");
        assert!(!pol.is_guest && pol.allowed_storage_ids.contains(&sid));
        let vip: String = c.q_val("INSERT INTO groups (name, intro, options, is_default, is_guest) VALUES ('VIP','v','{\"max_file_size_bytes\":99999999,\"allow_album_password\":true}'::jsonb,false,false) RETURNING id::text", &[]).await.expect("vip");
        c.q_exec("INSERT INTO user_groups (user_id, group_id, started_at) VALUES ($1::text::uuid,$2::text::uuid,now())", &[&uid, &vip]).await.expect("ug");
        let pv = eval.resolve_for_user(&uid).await.expect("pv");
        assert!(pv.group_ids.contains(&vip) && pv.options.allow_album_password && pv.options.max_file_size_bytes == 99_999_999);
        c.q_exec("UPDATE groups SET options=jsonb_set(options,'{allow_rehandle}','true'::jsonb) WHERE id=$1::text::uuid", &[&gid]).await.expect("upd");
        settings.notify(&format!("group:{gid}")).await;
        assert!(eval.resolve_for_user(&uid).await.expect("reh").options.allow_rehandle);
        let bid: String = c.q_val("INSERT INTO file_blobs (storage_id,sha256,md5,object_key,size_bytes,mime_type,ext,ref_count) VALUES ($1::text::uuid,repeat('a',64),repeat('b',32),'x.png',100,'image/png','png',1) RETURNING id::text", &[&sid]).await.expect("b");
        let pid: String = c.q_val("INSERT INTO photo_routes (short_key,blob_id,user_id,group_id,visibility,scan_status,detail_tier,created_at) VALUES ('r1',$1::text::uuid,$2::text::uuid,$3::text::uuid,'public','passed','hot',now()) RETURNING id::text", &[&bid, &uid, &gid]).await.expect("pr");
        pol.options.rate_limits.per_minute = 1;
        assert!(matches!(eval.check_upload_allowed(&pol, &uid, "", &sid, "png", 100).await, Err(PolicyError::RateLimitExceeded { .. })));
        c.q_exec("UPDATE photo_routes SET created_at=now()-interval '2 minutes' WHERE id=$1::text::uuid", &[&pid]).await.expect("age");
        eval.check_upload_allowed(&pol, &uid, "", &sid, "png", 100).await.expect("pass");
        ensure_partition_for_month(&pool, "photo_details_hot", Utc::now()).await.expect("p");
        let gpid: String = c.q_val("INSERT INTO photo_routes (short_key,blob_id,user_id,group_id,visibility,scan_status,detail_tier,created_at) VALUES ('g1',$1::text::uuid,NULL,$2::text::uuid,'public','passed','hot',now()) RETURNING id::text", &[&bid, &gid]).await.expect("gp");
        c.q_exec("INSERT INTO photo_details_hot (photo_id,user_id,original_name,title,upload_ip,created_at) VALUES ($1::text::uuid,NULL,'g.png','g','198.51.100.9'::inet,now())", &[&gpid]).await.expect("gpd");
        let mut gp = eval.resolve_for_user("").await.expect("guest");
        gp.options.rate_limits.per_minute = 1;
        assert!(gp.is_guest && matches!(eval.check_upload_allowed(&gp, "", "198.51.100.9", &sid, "png", 100).await, Err(PolicyError::RateLimitExceeded { .. })));
        assert!(matches!(eval.check_upload_allowed(&pol, &uid, "", &sid, "exe", 100).await, Err(PolicyError::ExtensionNotAllowed(_))));
        assert!(matches!(eval.check_upload_allowed(&pol, &uid, "", &sid, "png", pol.options.max_file_size_bytes + 1).await, Err(PolicyError::FileTooLarge { .. })));
        pol.used_capacity = pol.total_capacity;
        assert!(matches!(eval.check_upload_allowed(&pol, &uid, "", &sid, "png", 1).await, Err(PolicyError::QuotaExceeded)));
    }).await;
}

#[tokio::test]
async fn live_pg19_tiering_detach_rehydration_and_ce_f2_f3_f4_safety() {
    with_isolated_test_db("tiering", |pool, _| async move {
        let mig = migrate(&pool, MigrateOptions { enable_ducklake: true, lakehouse_path: "/var/lib/lakehouse".into(), progress_fn: None }).await.expect("mig");
        if !mig.probe.pg_duckdb_available { assert!(check_invariants(&pool).await.expect("inv").ok); return; }
        let _tmp = seed_test_db(&pool).await;
        let c = pool.get().await.expect("c");
        let ids = c.q_one("SELECT (SELECT id::text FROM storages LIMIT 1), (SELECT id::text FROM groups WHERE is_default=true LIMIT 1), (SELECT id::text FROM users WHERE username='admin')", &[]).await.expect("ids");
        let (sid, gid, uid): (String, String, String) = (ids.get(0), ids.get(1), ids.get(2));
        let bid: String = c.q_val("INSERT INTO file_blobs (storage_id,sha256,md5,object_key,size_bytes,width,height,mime_type,ext,ref_count) VALUES ($1::text::uuid,repeat('c',64),repeat('d',32),'demo.webp',4096,800,600,'image/webp','webp',10) RETURNING id::text", &[&sid]).await.expect("b");
        let (old_m, old_ts, now) = (ymd(2025, 1, 1), ymd(2025, 1, 15), Utc::now());
        for tbl in ["photo_details_hot", "orders_hot", "order_payments_hot", "admin_exports_hot", "tickets_hot"] {
            ensure_partition_for_month(&pool, tbl, old_m).await.expect("o");
            ensure_months(&pool, now, &[tbl]).await.expect("n");
        }
        let mut first_cold = String::new();
        for i in 0..10i64 {
            let (ts, tag) = if i < 7 { (old_ts, format!("old{i}")) } else { (now, format!("hot{i}")) };
            let pid: String = c.q_val("INSERT INTO photo_routes (short_key,blob_id,user_id,group_id,visibility,scan_status,detail_tier,created_at) VALUES ($1,$2::text::uuid,$3::text::uuid,$4::text::uuid,'public','passed','hot',$5) RETURNING id::text", &[&tag, &bid, &uid, &gid, &ts]).await.expect("pr");
            if i == 0 { first_cold = pid.clone(); }
            c.q_exec("INSERT INTO photo_details_hot (photo_id,user_id,original_name,title,raw_exif,upload_ip,created_at) VALUES ($1::text::uuid,$2::text::uuid,$3,$4,$5,'203.0.113.42'::inet,$6)", &[&pid, &uid, &format!("{tag}.webp"), &tag, &json!({"k":1}), &ts]).await.expect("pd");
            c.q_exec("INSERT INTO orders_hot (trade_no,user_id,plan_id,plan_price_id,amount_cents,discount_cents,payable_cents,currency,status,paid_at,expires_at,created_at) VALUES ($1,$2::text::uuid,uuidv7(),uuidv7(),1000,0,1000,'CNY','paid',$3,$4,$3)", &[&format!("O-{tag}"), &uid, &ts, &(ts + chrono::Duration::hours(1))]).await.expect("ord");
        }
        c.q_exec("UPDATE users SET used_capacity=40960 WHERE id=$1::text::uuid", &[&uid]).await.expect("cap");
        c.q_exec("INSERT INTO orders_hot (trade_no,user_id,plan_id,plan_price_id,amount_cents,discount_cents,payable_cents,currency,status,expires_at,created_at) VALUES ('O-RESCUE',$1::text::uuid,uuidv7(),uuidv7(),500,0,500,'CNY','pending',now()+interval '30 days',$2)", &[&uid, &old_ts]).await.expect("or");
        let ocap: String = c.q_val("INSERT INTO orders_hot (trade_no,user_id,plan_id,plan_price_id,amount_cents,discount_cents,payable_cents,currency,status,expires_at,created_at) VALUES ('O-CAP',$1::text::uuid,uuidv7(),uuidv7(),500,0,500,'USD','pending',$2,$2) RETURNING id::text", &[&uid, &old_ts]).await.expect("ocap");
        c.q_exec("INSERT INTO order_payments_hot (order_id,trade_no,payment_no,driver_id,channel,expected_cents,status,raw_callback,created_at) VALUES ($1::text::uuid,'O-CAP','P-CAP',uuidv7(),'paypal',500,'initiated','{\"capture_state\":\"capturing\"}'::jsonb,$2)", &[&ocap, &old_ts]).await.expect("pcap");
        let oexp: String = c.q_val("INSERT INTO orders_hot (trade_no,user_id,plan_id,plan_price_id,amount_cents,discount_cents,payable_cents,currency,status,expires_at,created_at) VALUES ('O-EXP',$1::text::uuid,uuidv7(),uuidv7(),500,0,500,'USD','pending',$2,$2) RETURNING id::text", &[&uid, &old_ts]).await.expect("oexp");
        c.q_exec("INSERT INTO order_payments_hot (order_id,trade_no,payment_no,driver_id,channel,expected_cents,status,created_at) VALUES ($1::text::uuid,'O-EXP','P-EXP',uuidv7(),'paypal',500,'initiated',$2)", &[&oexp, &old_ts]).await.expect("pexp");
        c.q_exec("INSERT INTO admin_exports_hot (admin_user_id,resource_type,format,file_path,status,expires_at,created_at) VALUES ($1::text::uuid,'users','csv','','running',now()+interval '1 day',$2)", &[&uid, &old_ts]).await.expect("ae");

        let ((rel_tx, rel_rx), (rdy_tx, rdy_rx)) = (tokio::sync::oneshot::channel(), tokio::sync::oneshot::channel());
        let pp = pool.clone();
        tokio::spawn(async move {
            let mut pc = pp.get().await.expect("c");
            let tx = pc.build_transaction().isolation_level(tokio_postgres::IsolationLevel::RepeatableRead).start().await.expect("tx");
            tx.query_one("SELECT COUNT(*) FROM orders_hot", &[]).await.ok();
            rdy_tx.send(()).ok();
            rel_rx.await.ok();
            tx.commit().await.ok();
        });
        rdy_rx.await.ok();
        let (bad, err_m, stop) = (Arc::new(AtomicI64::new(0)), Arc::new(Mutex::new(None)), CancellationToken::new());
        let (rp, rbd, rer, rst) = (pool.clone(), Arc::clone(&bad), Arc::clone(&err_m), stop.clone());
        let reader = tokio::spawn(async move {
            while !rst.is_cancelled() {
                match rp.q_one("SELECT COUNT(*), COUNT(DISTINCT id) FROM v_orders", &[]).await {
                    Ok(r) if (r.get::<_, i64>(0), r.get::<_, i64>(1)) == (13, 13) => {}
                    Ok(r) => { rbd.fetch_add(1, Ordering::SeqCst); lock_m(&rer).get_or_insert_with(|| format!("{}/{}", r.get::<_, i64>(0), r.get::<_, i64>(1))); }
                    Err(e) => { rbd.fetch_add(1, Ordering::SeqCst); lock_m(&rer).get_or_insert_with(|| e.to_string()); }
                }
            }
        });
        let unpin = tokio::spawn(async move { tokio::time::sleep(Duration::from_millis(80)).await; rel_tx.send(()).ok(); });
        let arch = Archiver::new(pool.clone(), "/var/lib/lakehouse");
        assert_eq!(arch.archive_table("orders", now).await.expect("ao").rows_archived, 8);
        unpin.await.ok();
        stop.cancel();
        reader.await.ok();
        assert_eq!(bad.load(Ordering::SeqCst), 0, "vis: {:?}", *lock_m(&err_m));
        assert!(c.q_val::<bool>("SELECT is_hot FROM v_orders WHERE trade_no='O-RESCUE'", &[]).await.expect("hot"));
        assert_eq!(c.q_val::<String>("SELECT status FROM v_orders WHERE trade_no='O-CAP'", &[]).await.expect("cs"), "pending");
        assert_eq!(c.q_val::<String>("SELECT status FROM v_order_payments WHERE payment_no='P-CAP'", &[]).await.expect("pcs"), "initiated");
        assert_eq!(c.q_val::<String>("SELECT status FROM v_orders WHERE trade_no='O-EXP'", &[]).await.expect("es"), "expired");
        assert_eq!(c.q_val::<String>("SELECT status FROM v_order_payments WHERE payment_no='P-EXP'", &[]).await.expect("pes"), "closed");

        assert_eq!(arch.archive_table("admin_exports", now).await.expect("ae").active_rows_migrated, 1);
        c.q_exec("UPDATE admin_exports_hot SET status='completed' WHERE status='running'", &[]).await.expect("ae done");
        let tk: String = c.q_val("INSERT INTO tickets_hot (issue_no,user_id,subject,content,status,created_at) VALUES ('TK-L',$1::text::uuid,'L','B','open',$2) RETURNING id::text", &[&uid, &old_ts]).await.expect("tk");
        {
            let mut lc = pool.get().await.expect("lc");
            let ltx = lc.transaction().await.expect("ltx");
            let _ = ltx.query_one("SELECT id FROM tickets_hot WHERE id=$1::text::uuid FOR UPDATE", &[&tk]).await.expect("fu");
            assert!(arch.archive_table("tickets", now).await.expect("skip").partitions_archived.is_empty());
            ltx.commit().await.expect("cm");
        }
        ensure_partition_for_month(&pool, "feedbacks_hot", ymd(2024, 11, 1)).await.expect("fn");
        ensure_partition_for_month(&pool, "feedbacks_hot", now).await.expect("fc");
        c.q_exec("INSERT INTO feedbacks_hot (user_id,contact,content,status,created_at) VALUES ($1::text::uuid,'c@x','keep-me','pending',$2)", &[&uid, &ymd(2024, 11, 15)]).await.expect("fb");
        c.batch_execute("ALTER TABLE feedbacks_hot DETACH PARTITION feedbacks_hot_2024_11").await.expect("det");
        c.q_exec("UPDATE tiering_watermarks SET cold_before=$1, detaching_partition='' WHERE table_name='feedbacks'", &[&ymd(2024, 12, 1)]).await.expect("wm");
        assert_eq!(arch.archive_table("feedbacks", now).await.expect("f3").rows_archived, 1);
        assert_eq!(c.q_val::<i64>("SELECT COUNT(*) FROM v_feedbacks WHERE content='keep-me'", &[]).await.expect("cnt"), 1);

        assert_eq!(arch.archive_table("photo_details", now).await.expect("pd").rows_archived, 7);
        assert!(Rehydrator::new(pool.clone()).rehydrate_photo_detail(&first_cold, PhotoDetailPatch { title: Some("Rehyd".into()), ..Default::default() }).await.expect("reh"));
        assert_eq!(c.q_val::<String>("SELECT min(title) FROM v_photo_details WHERE photo_id=$1::text::uuid", &[&first_cold]).await.expect("t"), "Rehyd");
        assert_eq!(arch.run_all(now).await.expect("all").len(), MANAGED_TABLES.len());
        assert!(check_invariants(&pool).await.expect("inv").ok);
    }).await;
}

#[tokio::test]
async fn live_pg19_worker_lease_fencing_ce_e1_shutdown_and_ce_f5_redaction() {
    with_isolated_test_db("worker", |pool, dsn| async move {
        let qc = QueueClient::new(pool.clone()).with_timings(Duration::from_millis(50), Duration::from_secs(30));
        let secret = json!({"order_id":"ord-safe-1","short_key":"abc123","nested":{"secret_key":"AWS_SEC","tls_key_pem":"PEM_VAL","app_key":"APP_K","passphrase":"PASS_P","api_v3_key":"WX_V3","sign_key":"SIGN_K","mch_key":"MCH_K","photo_id":"p-keep"}});
        let _ = qc.enqueue(QUEUE_DEFAULT, "fence_job", &secret, Some(&EnqueueOptions { max_attempts: 2, ..Default::default() })).await.expect("enq");
        let j1 = qc.claim_next(QUEUE_DEFAULT).await.expect("c1").expect("j1");
        assert_eq!((j1.attempts, j1.claim_token.len()), (1, 32));
        assert!(!qc.complete_with_token(j1.id, "wrong").await.expect("f") && qc.renew_lease(j1.id, &j1.claim_token).await.expect("r") && !qc.fail(&j1, "b1").await.expect("f1"));
        let c = pool.get().await.expect("c");
        c.q_exec("UPDATE jobs SET available_at=now()-interval '1 second' WHERE id=$1", &[&j1.id]).await.expect("av");
        let j2 = qc.claim_next(QUEUE_DEFAULT).await.expect("c2").expect("j2");
        assert!(j2.attempts == 2 && qc.fail(&j2, "b2").await.expect("f2"));
        let fj = c.q_val::<Value>("SELECT payload FROM failed_jobs WHERE job_type='fence_job' LIMIT 1", &[]).await.expect("fj").to_string();
        for leak in ["AWS_SEC", "PEM_VAL", "APP_K", "PASS_P", "WX_V3", "SIGN_K", "MCH_K"] { assert!(!fj.contains(leak)); }
        assert!(fj.contains("ord-safe-1") && fj.contains("abc123") && fj.contains("p-keep"));
        let sd_id = qc.enqueue(QUEUE_DEFAULT, "sd_job", &json!({}), Some(&EnqueueOptions { max_attempts: 1, ..Default::default() })).await.expect("sd");
        let s1 = qc.claim_next(QUEUE_DEFAULT).await.expect("s1").expect("sj1");
        assert!(qc.release_on_shutdown(s1.id, &s1.claim_token).await.expect("rel"));
        let s2 = qc.claim_next(QUEUE_DEFAULT).await.expect("s2").expect("sj2");
        assert!(s2.id == sd_id && s2.attempts >= 2 && qc.complete_with_token(s2.id, &s2.claim_token).await.expect("ok"));
        let runner = Arc::new(Runner::new(Arc::new(qc.clone()), vec![QueueConfig { queue: QUEUE_CRITICAL.into(), concurrency: 2, fallback_poll: Duration::from_secs(30) }]).with_listen_hub(ListenHub::new(dsn)));
        #[derive(Deserialize)] struct Echo { value: i32 }
        let sum = Arc::new(AtomicUsize::new(0));
        let s_cb = Arc::clone(&sum);
        runner.register_json::<Echo, _, _>("echo_add", move |p, _| { let s = Arc::clone(&s_cb); async move { s.fetch_add(p.value as usize, Ordering::SeqCst); Ok(()) } });
        let cancel = CancellationToken::new();
        let (rc, cc) = (Arc::clone(&runner), cancel.clone());
        let task = tokio::spawn(async move { rc.run(cc).await.expect("run") });
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(qc.enqueue_batch(QUEUE_CRITICAL, "echo_add", &[json!({"value":10}), json!({"value":20}), json!({"value":12})], None).await.expect("b"), 3);
        let dl = Instant::now() + Duration::from_secs(5);
        while sum.load(Ordering::SeqCst) < 42 && Instant::now() < dl { tokio::time::sleep(Duration::from_millis(20)).await; }
        cancel.cancel();
        task.await.expect("stop");
        assert_eq!(sum.load(Ordering::SeqCst), 42);
        let sched = Scheduler::new();
        sched.register_default_tasks(Some(Arc::new(qc.clone())), None).expect("reg");
        sched.start().stop(Duration::from_secs(2)).await.expect("stop");
        assert!(reconcile_invariants_if_leader(&pool).await.expect("rec").expect("lead").ok);
        let sr = qc.enqueue(QUEUE_DEFAULT, "sr", &json!({}), Some(&EnqueueOptions { max_attempts: 3, ..Default::default() })).await.expect("sr");
        let se = qc.enqueue(QUEUE_DEFAULT, "se", &secret, Some(&EnqueueOptions { max_attempts: 1, ..Default::default() })).await.expect("se");
        let _ = (qc.claim_next(QUEUE_DEFAULT).await.expect("c"), qc.claim_next(QUEUE_DEFAULT).await.expect("c"));
        c.q_exec("UPDATE jobs SET lease_expires_at=now()-interval '5 minutes' WHERE id IN ($1,$2)", &[&sr, &se]).await.expect("exp");
        assert_eq!(qc.recover_stale(Duration::from_secs(60)).await.expect("rs"), 2);
        let sfj = c.q_val::<Value>("SELECT payload FROM failed_jobs WHERE job_type='se' LIMIT 1", &[]).await.expect("sfj").to_string();
        assert!(!sfj.contains("AWS_SEC") && !sfj.contains("WX_V3") && sfj.contains("ord-safe-1"));
        let j = qc.claim_next(QUEUE_DEFAULT).await.expect("cl").expect("j");
        assert!(j.id == sr && qc.complete_with_token(j.id, &j.claim_token).await.expect("ok"));
    }).await;
}
