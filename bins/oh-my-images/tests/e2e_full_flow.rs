#![expect(clippy::unwrap_used)]

use std::collections::BTreeMap;
use std::future::Future;
use std::io::{Cursor, Read, Write};
use std::net::SocketAddr;
use std::panic::AssertUnwindSafe;
use std::sync::Arc;

use futures_util::FutureExt;
use image::{ImageFormat, Rgba, RgbaImage};
use md5::{Digest as Md5Digest, Md5};
use oh_my_images::build_in_process_media_engine;
use omi_core::config::EnvConfig;
use omi_core::db::{DbExt, IsolatedTestDb, PgPool, check_invariants, new_pool};
use omi_core::worker::QUEUE_DEFAULT;
use omi_server::{AppState, RouterOptions, new_router};
use reqwest::cookie::{CookieStore, Jar};
use reqwest::multipart::{Form, Part};
use reqwest::{Client, Method, StatusCode};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio_postgres::types::{FromSqlOwned, ToSql};
use url::Url;
use uuid::Uuid;
use zip::write::SimpleFileOptions;
use zip::{ZipArchive, ZipWriter};

async fn with_empty_e2e_db<F, Fut, T>(tag: &str, f: F) -> T
where
    F: FnOnce(String) -> Fut,
    Fut: Future<Output = T>,
{
    let db = IsolatedTestDb::create_empty(tag).await.unwrap();
    let dsn = db.dsn.clone();
    db.pool.close();
    let res = AssertUnwindSafe(f(dsn)).catch_unwind().await;
    db.cleanup().await;
    res.unwrap_or_else(|p| std::panic::resume_unwind(p))
}

async fn q1<T: FromSqlOwned>(pool: &PgPool, sql: &str, p: &[&(dyn ToSql + Sync)]) -> T {
    pool.q_val(sql, p).await.unwrap()
}

fn jstr(v: &Value, ptr: &str) -> String {
    v.pointer(ptr).and_then(Value::as_str).unwrap().to_string()
}

fn generate_sample_png(w: u32, h: u32, r: u8, g: u8, b: u8, a: u8) -> Vec<u8> {
    let mut img = RgbaImage::new(w, h);
    for (x, y, px) in img.enumerate_pixels_mut() {
        *px = Rgba([
            ((u32::from(r) + x) % 256) as u8,
            ((u32::from(g) + y) % 256) as u8,
            b,
            a,
        ]);
    }
    let mut buf = Cursor::new(Vec::new());
    img.write_to(&mut buf, ImageFormat::Png).unwrap();
    buf.into_inner()
}

fn make_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut buf = Cursor::new(Vec::new());
    let mut zw = ZipWriter::new(&mut buf);
    for (name, data) in entries {
        zw.start_file(*name, SimpleFileOptions::default()).unwrap();
        zw.write_all(data).unwrap();
    }
    zw.finish().unwrap();
    buf.into_inner()
}

fn sign_epay_form(params: BTreeMap<&str, String>, key: &str) -> Vec<(String, String)> {
    let base: String = params
        .iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join("&")
        + key;
    let sig: String = Md5::digest(base.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let mut form: Vec<(String, String)> = params.into_iter().map(|(k, v)| (k.into(), v)).collect();
    form.extend([("sign_type".into(), "MD5".into()), ("sign".into(), sig)]);
    form
}

struct E2EClient {
    client: Client,
    jar: Arc<Jar>,
    csrf: String,
    base_url: String,
}

impl E2EClient {
    fn new(base_url: &str) -> Self {
        omi_core::crypto::install_default_tls_provider();
        let jar = Arc::new(Jar::default());
        let client = Client::builder()
            .cookie_provider(Arc::clone(&jar))
            .build()
            .unwrap();
        Self {
            client,
            jar,
            csrf: String::new(),
            base_url: base_url.into(),
        }
    }

    fn cookie_val(&self, name: &str) -> Option<String> {
        let u = Url::parse(&self.base_url).ok()?;
        let raw = self.jar.cookies(&u)?.to_str().ok()?.to_string();
        raw.split(';').find_map(|p| {
            let (k, v) = p.trim().split_once('=')?;
            (k.trim() == name).then(|| v.trim().to_string())
        })
    }

    async fn login(&mut self, account: &str, password: &str) {
        let r = self
            .client
            .get(format!("{}/api/v1/configs", self.base_url))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::OK);
        self.csrf = self.cookie_val("omi_csrf").unwrap_or_default();
        self.post_ok(
            "/api/v1/login",
            json!({ "account": account, "password": password }),
        )
        .await;
        if let Some(c) = self.cookie_val("omi_csrf") {
            self.csrf = c;
        }
    }

    async fn req_json(&self, method: Method, path: &str, body: &str) -> (StatusCode, String) {
        let mut r = self
            .client
            .request(method, format!("{}{path}", self.base_url));
        if !self.csrf.is_empty() {
            r = r.header("X-CSRF-Token", &self.csrf);
        }
        if !body.is_empty() {
            r = r
                .header("Content-Type", "application/json")
                .body(body.to_string());
        }
        let resp = r.send().await.unwrap();
        (resp.status(), resp.text().await.unwrap_or_default())
    }

    async fn req_json_ok(
        &self,
        m: Method,
        path: &str,
        body: Option<Value>,
        expected: StatusCode,
    ) -> Value {
        let payload = body.map(|v| v.to_string()).unwrap_or_default();
        let (st, raw) = self.req_json(m.clone(), path, &payload).await;
        assert_eq!(st, expected, "{m} {path}: {raw}");
        serde_json::from_str(&raw).unwrap_or_else(|_| json!({ "raw": raw }))
    }

    async fn post_ok(&self, path: &str, body: Value) -> Value {
        self.req_json_ok(Method::POST, path, Some(body), StatusCode::OK)
            .await
    }
    async fn post_created(&self, path: &str, body: Value) -> Value {
        self.req_json_ok(Method::POST, path, Some(body), StatusCode::CREATED)
            .await
    }
    async fn post_idemp(&self, path: &str, key: &str, body: Value, expected: StatusCode) -> Value {
        let mut r = self
            .client
            .post(format!("{}{path}", self.base_url))
            .header("Idempotency-Key", key)
            .header("Content-Type", "application/json")
            .body(body.to_string());
        if !self.csrf.is_empty() {
            r = r.header("X-CSRF-Token", &self.csrf);
        }
        let resp = r.send().await.unwrap();
        let (st, raw) = (resp.status(), resp.text().await.unwrap_or_default());
        assert_eq!(st, expected, "POST {path}: {raw}");
        serde_json::from_str(&raw).unwrap_or_else(|_| json!({ "raw": raw }))
    }
    async fn put_ok(&self, path: &str, body: Value) -> Value {
        self.req_json_ok(Method::PUT, path, Some(body), StatusCode::OK)
            .await
    }

    async fn upload(
        &self,
        path: &str,
        file: &str,
        mime: &str,
        data: Vec<u8>,
        fields: &[(&str, &str)],
    ) -> (StatusCode, String) {
        let mut form = Form::new();
        for (k, v) in fields {
            form = form.text((*k).to_string(), (*v).to_string());
        }
        let part = Part::bytes(data)
            .file_name(file.to_string())
            .mime_str(mime)
            .unwrap();
        let resp = self
            .client
            .post(format!("{}{path}", self.base_url))
            .header("X-CSRF-Token", &self.csrf)
            .multipart(form.part("file", part))
            .send()
            .await
            .unwrap();
        (resp.status(), resp.text().await.unwrap_or_default())
    }
}

/// Executes the complete 11-stage Oh-My-Images production lifecycle end-to-end against live PG19
/// using the unified pure-Rust Axum server and in-process SIMD `omi_media::MediaEngine`.
#[tokio::test]
async fn e2e_full_production_lifecycle() {
    with_empty_e2e_db("e2efull", |isolated_dsn| async move {
        let parsed = Url::parse(&isolated_dsn).unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let data_dir = tmp.path().to_path_buf();
        let env_file = data_dir.join(".env");

        let mut env_cfg = EnvConfig::load_from_maps(".env", &Default::default(), &Default::default());
        env_cfg.app_env = "test".into();
        env_cfg.listen_addr = "127.0.0.1:0".into();
        env_cfg.data_dir = data_dir.to_string_lossy().into_owned();
        env_cfg.env_file = env_file.to_string_lossy().into_owned();
        env_cfg.lakehouse_path = "/var/lib/lakehouse".into();
        env_cfg.allow_theme_import = false;
        env_cfg.media_max_pixels = 50_000_000;
        env_cfg.media_concurrency = 2;

        let media = Some(build_in_process_media_engine(&env_cfg));
        let state = AppState::new(env_cfg.clone(), None, None, None, media, "e2e-1.0.0");
        let opts = RouterOptions { env_config: Some(env_cfg), state: Arc::clone(&state) };
        let router = new_router(opts);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url = format!("http://{}", listener.local_addr().unwrap());
        let server_task = tokio::spawn(async move {
            let svc = router.into_make_service_with_connect_info::<SocketAddr>();
            axum::serve(listener, svc).await.ok();
        });

        let guest = E2EClient::new(&base_url);

        // 1. Uninstalled -> /install/status -> /install/check-db -> /install/execute SSE -> permanent 404
        let (st, raw) = guest.req_json(Method::GET, "/install/status", "").await;
        assert_eq!(st, StatusCode::OK);
        assert!(raw.contains("\"installed\":false") && raw.contains("\"media_engine_healthy\":true"));

        let db_obj = json!({
            "host": parsed.host_str().unwrap_or("127.0.0.1"), "port": parsed.port().unwrap_or(5432),
            "user": parsed.username(), "password": parsed.password().unwrap_or(""),
            "database": parsed.path().trim_start_matches('/'), "sslmode": "disable",
            "enable_ducklake": false,
        });
        let (chk_st, chk_raw) = guest.req_json(Method::POST, "/install/check-db", &db_obj.to_string()).await;
        assert_eq!(chk_st, StatusCode::OK, "{chk_raw}");
        assert!(chk_raw.contains("\"pg_major\":19"));

        let exec_b = json!({
            "db": db_obj, "site": { "title": "OMI E2E Site", "subtitle": "Full Lifecycle", "url": base_url },
            "admin": { "username": "superadmin", "email": "superadmin@example.com", "password": "SuperPassword!123" },
        });
        let (ex_st, ex_raw) = guest.req_json(Method::POST, "/install/execute", &exec_b.to_string()).await;
        assert_eq!(ex_st, StatusCode::OK, "{ex_raw}");
        assert!(ex_raw.contains("\"step\":\"done\"") && env_file.is_file() && data_dir.join("install.lock").is_file());

        for (m, p) in [(Method::GET, "/install/status"), (Method::POST, "/install/check-db"), (Method::POST, "/install/execute")] {
            assert_eq!(guest.req_json(m, p, "{}").await.0, StatusCode::NOT_FOUND);
        }

        // Captcha works, then disable for automated E2E login steps
        let (cap_st, cap_raw) = guest.req_json(Method::GET, "/api/v1/captcha", "").await;
        assert_eq!(cap_st, StatusCode::OK);
        assert!(cap_raw.contains("\"captcha_key\""));
        state.services().unwrap().settings.set("auth", "captcha_enabled", &false, false).await.unwrap();

        // 2. Admin login + settings + register alice & bob + enable WebP handle driver
        let mut admin = E2EClient::new(&base_url);
        admin.login("superadmin", "SuperPassword!123").await;
        let pool: PgPool = new_pool(&isolated_dsn).await.unwrap();
        admin.put_ok("/api/v1/admin/settings", json!({ "group": "auth", "values": { "allow_register": true, "captcha_enabled": false } })).await;

        for (u, e, p) in [("alice", "alice@example.com", "AlicePass!123"), ("bob", "bob@example.com", "BobPass!123")] {
            let (rc, raw) = E2EClient::new(&base_url).req_json(Method::POST, "/api/v1/register", &json!({ "username": u, "email": e, "password": p }).to_string()).await;
            assert!(matches!(rc, StatusCode::CREATED | StatusCode::OK), "{raw}");
        }
        let mut alice = E2EClient::new(&base_url);
        alice.login("alice", "AlicePass!123").await;
        let mut bob = E2EClient::new(&base_url);
        bob.login("bob", "BobPass!123").await;

        let def_sid: String = q1(&pool, "SELECT id::text FROM storages LIMIT 1", &[]).await;
        let def_gid: Uuid = q1(&pool, "SELECT id FROM groups WHERE is_default = true LIMIT 1", &[]).await;
        let alice_id: String = q1(&pool, "SELECT id::text FROM users WHERE username = 'alice'", &[]).await;
        pool.q_exec("UPDATE groups SET options = options || '{\"allow_album_password\": true}'::jsonb WHERE id = $1", &[&def_gid]).await.unwrap();
        state.services().unwrap().settings.invalidate("group:*");

        let hdl = json!({
            "category": "handle", "provider": "builtin", "name": "WebP Auto",
            "is_enabled": true, "is_default": true,
            "options": { "target_format": "webp", "quality": 82, "strip_exif": true }
        });
        let hdl_id = jstr(
            &admin.post_created("/api/v1/admin/drivers", hdl).await,
            "/data/id",
        );

        // 3. Alice uploads real 240x160 PNG -> in-process SIMD WebP transcode + ThumbHash + form normalization
        let png = generate_sample_png(240, 160, 40, 130, 210, 200);
        let (bad_st, _) = alice.upload("/api/v1/upload", "bad_album.png", "image/png", png.clone(), &[("album_id", "not-a-valid-uuid")]).await;
        assert_eq!(bad_st, StatusCode::UNPROCESSABLE_ENTITY);

        let fields = [("storage_id", def_sid.as_str()), ("visibility", "public"), ("album_id", "undefined"), ("expires_in_hours", "undefined")];
        let (up_st, up_raw) = alice.upload("/api/v1/upload", "ocean.png", "image/png", png, &fields).await;
        assert_eq!(up_st, StatusCode::CREATED, "{up_raw}");
        let up_v: Value = serde_json::from_str(&up_raw).unwrap();
        let (photo_id, short_key) = (jstr(&up_v, "/data/id"), jstr(&up_v, "/data/short_key"));
        assert_eq!(up_v["data"]["mime_type"], "image/webp");
        assert!(!up_v["data"]["thumbhash"].as_str().unwrap_or("").is_empty());

        // 4. S03 cross-user precheck rejection + same-user SHA-256 dedup (ref_count -> 2)
        let photo_uuid = Uuid::parse_str(&photo_id).unwrap();
        let brow = pool
            .q_one("SELECT fb.id::text, fb.sha256, fb.object_key, fb.size_bytes FROM photo_routes pr JOIN file_blobs fb ON fb.id = pr.blob_id WHERE pr.id = $1", &[&photo_uuid])
            .await
            .unwrap();
        let (blob_id, blob_sha, blob_key, blob_size): (String, String, String, i64) = (brow.get(0), brow.get(1), brow.get(2), brow.get(3));
        let blob_uuid = Uuid::parse_str(&blob_id).unwrap();

        let pre_b = json!({ "sha256": blob_sha, "size_bytes": blob_size, "storage_id": def_sid, "original_name": "bob_copy.webp", "visibility": "public" });
        let pre_a = json!({ "sha256": blob_sha, "size_bytes": blob_size, "storage_id": def_sid, "original_name": "alice_copy.webp", "visibility": "public" });
        // M02: while mandatory handle driver (target_format=webp, strip_exif=true) is active, precheck must return hit=false.
        assert_eq!(alice.post_ok("/api/v1/upload/precheck", pre_a.clone()).await["data"]["hit"], false);
        admin.put_ok(
            &format!("/api/v1/admin/drivers/{hdl_id}"),
            json!({
                "category": "handle", "provider": "builtin", "name": "WebP Auto",
                "is_enabled": false, "is_default": false,
                "options": { "target_format": "webp", "quality": 82, "strip_exif": true }
            }),
        ).await;
        assert_eq!(bob.post_ok("/api/v1/upload/precheck", pre_b).await["data"]["hit"], false);
        let pre_v = alice.post_ok("/api/v1/upload/precheck", pre_a).await;
        assert_eq!(pre_v["data"]["hit"], true);
        let pre_photo_id = jstr(&pre_v, "/data/photo/id");
        assert_eq!(q1::<i32>(&pool, "SELECT ref_count FROM file_blobs WHERE id = $1", &[&blob_uuid]).await, 2);

        // 5. Direct delivery /i/{key} + dynamic cloud resize (?w=64&fmt=webp MISS->HIT) -> BI dashboard
        let d1 = guest.client.get(format!("{base_url}/i/{short_key}")).header("Referer", "https://blog.example.com/article/1").send().await.unwrap();
        assert_eq!(d1.status(), StatusCode::OK);
        assert!(!d1.bytes().await.unwrap().is_empty());
        for cache_hdr in ["MISS", "HIT"] {
            let d = guest.client.get(format!("{base_url}/i/{short_key}?w=64&fmt=webp")).header("Referer", "https://blog.example.com/article/2").send().await.unwrap();
            assert_eq!(d.status(), StatusCode::OK);
            assert_eq!(d.headers().get("x-cache").and_then(|v| v.to_str().ok()), Some(cache_hdr));
            assert!(!d.bytes().await.unwrap().is_empty());
        }

        state.access_log_collector().unwrap().flush().await;
        let (dash_st, dash_raw) = admin.req_json(Method::GET, "/api/v1/admin/dashboard/overview?days=7", "").await;
        assert_eq!(dash_st, StatusCode::OK);
        assert!(dash_raw.contains("\"blog.example.com\""), "dashboard: {dash_raw}");
        assert!(q1::<i64>(&pool, "SELECT COUNT(*) FROM photo_access_logs_hot WHERE is_cloud_processed = true", &[]).await >= 1);

        // 6. Encrypted album hidden in Explore, accessible after /unlock
        let alb_id = jstr(&alice.post_created("/api/v1/user/albums", json!({ "name": "Secret Vault", "intro": "Locked", "is_public": true })).await, "/data/id");
        alice.put_ok(&format!("/api/v1/user/albums/{alb_id}/password"), json!({ "password": "vault-pass" })).await;
        assert!(!guest.req_json(Method::GET, "/api/v1/explore/albums", "").await.1.contains("Secret Vault"));
        assert_eq!(guest.post_ok(&format!("/api/v1/explore/albums/{alb_id}/unlock"), json!({ "password": "vault-pass" })).await["data"]["unlocked"], true);
        assert!(guest.req_json(Method::GET, &format!("/api/v1/explore/albums/{alb_id}"), "").await.1.contains("Secret Vault"));

        // 7. Retired /api/v2 routes & non-existent /api/v1/tokens are not mounted (404) & native /api/v1/upload works with a Bearer PAT
        for p in ["/api/v2/tokens", "/api/v2/upload", "/api/v1/tokens"] {
            assert_eq!(guest.req_json(Method::POST, p, "{}").await.0, StatusCode::NOT_FOUND, "expected {p} to be unmounted");
        }
        let pat = jstr(&alice.post_created("/api/v1/user/tokens", json!({ "name": "e2e-cli", "abilities": ["photos:upload", "photos:read"] })).await, "/data/token");
        let pat_part = Part::bytes(generate_sample_png(120, 80, 220, 80, 60, 255)).file_name("pat-upload.png").mime_str("image/png").unwrap();
        let pat_r = Client::new().post(format!("{base_url}/api/v1/upload")).header("Authorization", format!("Bearer {pat}")).multipart(Form::new().part("file", pat_part)).send().await.unwrap();
        assert_eq!(pat_r.status(), StatusCode::CREATED);
        let pat_raw = pat_r.text().await.unwrap();
        assert!(pat_raw.contains("\"markdown\"") && pat_raw.contains("\"bbcode\""), "{pat_raw}");

        // 8. Commercial Plan + Coupon + Order + Epay MD5 signed webhook settlement
        let vip_gid: String = q1(&pool, "INSERT INTO groups (name, options) VALUES ('E2E VIP', '{\"max_file_size_bytes\": 52428800}'::jsonb) RETURNING id::text", &[]).await;
        let ep_drv = json!({
            "category": "payment", "provider": "epay", "name": "E2E Epay", "is_enabled": true,
            "options": { "api_url": "https://epay.e2e.test", "pid": "9001", "key": "e2e-pay-key", "pay_type": "alipay", "currency": "CNY" }
        });
        let epay_id = jstr(&admin.post_created("/api/v1/admin/drivers", ep_drv).await, "/data/id");
        let pl_v = admin.post_created("/api/v1/admin/plans", json!({
            "type": "group", "name": "E2E VIP Plan", "group_ids": [vip_gid],
            "prices": [{ "name": "30d", "duration_days": 30, "price_cents": 1000, "currency": "CNY" }]
        })).await;
        let (plan_id, price_id) = (jstr(&pl_v, "/data/id"), jstr(&pl_v, "/data/prices/0/id"));
        admin.post_created("/api/v1/admin/coupons", json!({ "code": "E2E200", "discount_type": "fixed", "discount_value": 200 })).await;

        let tno = jstr(&alice.post_idemp("/api/v1/user/orders", "e2e-order-1", json!({ "plan_id": plan_id, "plan_price_id": price_id, "coupon_code": "E2E200" }), StatusCode::CREATED).await, "/data/trade_no");
        let pno = jstr(&alice.post_idemp(&format!("/api/v1/user/orders/{tno}/pay"), "e2e-pay-1", json!({ "driver_id": epay_id }), StatusCode::OK).await, "/data/payment_no");
        let ep_form = sign_epay_form(
            BTreeMap::from([("pid", "9001".into()), ("trade_no", "E2E-GW-1".into()), ("out_trade_no", pno), ("type", "alipay".into()), ("name", "E2E VIP Plan".into()), ("money", "8.00".into()), ("trade_status", "TRADE_SUCCESS".into())]),
            "e2e-pay-key",
        );
        assert_eq!(Client::new().post(format!("{base_url}/api/v1/payments/notify/{epay_id}")).form(&ep_form).send().await.unwrap().status(), StatusCode::OK);

        // 9. Resumable Zip64 photo export download & archive layout (UTF-8 BOM manifest.csv + photos/ + errors.txt)
        let pe_id = jstr(&admin.post_created("/api/v1/admin/photo-exports", json!({ "target_user_id": alice_id })).await, "/data/id");
        state.services().unwrap().photo_exporter.as_ref().unwrap().run_export(&pe_id).await.unwrap();
        let pe_dl = admin.client.get(format!("{base_url}/api/v1/admin/photo-exports/{pe_id}/download")).send().await.unwrap();
        assert_eq!(pe_dl.status(), StatusCode::OK);
        let pe_bytes = pe_dl.bytes().await.unwrap();

        let mut zr = ZipArchive::new(Cursor::new(pe_bytes.as_ref())).unwrap();
        let (mut has_manifest, mut has_errors, mut has_photo) = (false, false, false);
        for i in 0..zr.len() {
            let mut f = zr.by_index(i).unwrap();
            match f.name().unwrap().as_ref() {
                "manifest.csv" => {
                    let mut c = Vec::new();
                    f.read_to_end(&mut c).unwrap();
                    has_manifest = c.starts_with(&[0xEF, 0xBB, 0xBF]);
                }
                "errors.txt" => has_errors = true,
                n if n.starts_with("photos/") => has_photo = true,
                _ => {}
            }
        }
        assert!(has_manifest && has_errors && has_photo, "zip64: manifest={has_manifest} errors={has_errors} photo={has_photo}");

        // 10. Theme ZIP Import default 403 -> enabled rejects traversal/absolute/Windows/JS -> clean 201
        let bg_png = generate_sample_png(8, 8, 16, 185, 129, 255);
        let clean_zip = make_zip(&[
            ("theme.json", br##"{"id":"e2etheme","name":"E2E Theme","version":"1.0.0","payload":{"title":"E2E","css_vars":{"--omi-accent":"#10b981"}}}"##),
            ("bg.png", &bg_png),
        ]);
        assert_eq!(admin.upload("/api/v1/admin/themes/import", "t.zip", "application/zip", clean_zip.clone(), &[]).await.0, StatusCode::FORBIDDEN);

        state.set_allow_theme_import(true);
        for (id, p, bytes) in [
            ("bad1", "../evil.css", &b"body{}"[..]),
            ("bad2", "/etc/passwd", &b"x"[..]),
            ("bad3", r"C:\evil.css", &b"body{}"[..]),
            ("bad4", "payload.js", &b"alert(1)"[..]),
        ] {
            let tj = format!(r#"{{"id":"{id}","name":"Bad"}}"#);
            let z = make_zip(&[("theme.json", tj.as_bytes()), (p, bytes)]);
            assert_eq!(admin.upload("/api/v1/admin/themes/import", "t.zip", "application/zip", z, &[]).await.0, StatusCode::UNPROCESSABLE_ENTITY);
        }
        assert_eq!(admin.upload("/api/v1/admin/themes/import", "t.zip", "application/zip", clean_zip, &[]).await.0, StatusCode::CREATED);

        // 11. Ref-count safe deletion: 2 -> 1 (file survives) -> 0 (orphan job removes file) + invariants
        let local_path = data_dir.join("uploads").join(&blob_key);
        assert!(local_path.is_file());
        admin.req_json_ok(Method::GET, "/api/v1/admin/photos", None, StatusCode::OK).await;
        alice.req_json_ok(Method::DELETE, &format!("/api/v1/user/photos/{photo_id}"), None, StatusCode::OK).await;
        assert_eq!(q1::<i32>(&pool, "SELECT ref_count FROM file_blobs WHERE id = $1", &[&blob_uuid]).await, 1);
        assert!(local_path.is_file());

        alice.req_json_ok(Method::DELETE, &format!("/api/v1/user/photos/{pre_photo_id}"), None, StatusCode::OK).await;
        assert_eq!(q1::<i32>(&pool, "SELECT ref_count FROM file_blobs WHERE id = $1", &[&blob_uuid]).await, 0);

        let svc = state.services().unwrap();
        let claimed = svc.queue.claim_next(QUEUE_DEFAULT).await.unwrap().expect("orphan job");
        svc.orphans.delete_orphan_blob(&blob_id).await.unwrap();
        svc.queue.complete_with_token(claimed.id, &claimed.claim_token).await.ok();
        assert!(!local_path.exists());

        let inv = check_invariants(&pool).await.unwrap();
        assert!(inv.ok && inv.total_violations == 0, "invariants: {inv:?}");

        pool.close();
        server_task.abort();
        state.close().await;
    })
    .await;
}
