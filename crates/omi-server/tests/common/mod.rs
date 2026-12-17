#![expect(dead_code)]
#![expect(clippy::unwrap_used)]

use std::future::Future;
use std::io::{Cursor, Write};
use std::net::SocketAddr;
use std::panic::AssertUnwindSafe;
use std::path::PathBuf;
use std::sync::Arc;

use axum::Router;
use futures_util::FutureExt;
use image::{ImageFormat, Rgba, RgbaImage};
use omi_core::config::{EnvConfig, SettingsStore};
use omi_core::crypto::{self, Cipher};
use omi_core::db::{
    DbExt, IsolatedTestDb, MigrateOptions, PgPool, SeedParams, check_invariants, migrate,
    seed_initial_data, with_isolated_test_db,
};
use omi_media::MediaProcessor;
use omi_server::{AppState, RouterOptions, new_router};
use reqwest::cookie::{CookieStore, Jar};
use reqwest::multipart::{Form, Part};
use reqwest::{Client, Method, Response, StatusCode};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use tokio_postgres::types::{FromSqlOwned, ToSql};
use url::Url;
use zip::ZipWriter;
use zip::write::SimpleFileOptions;

/// Template-DB accelerated isolated PG19 database (migrations already applied).
pub async fn with_temp_db<F, Fut, T>(tag: &str, f: F) -> T
where
    F: FnOnce(PgPool, String) -> Fut,
    Fut: Future<Output = T>,
{
    with_isolated_test_db(tag, f).await
}

/// Fresh empty unmigrated PG19 database (for `/install/*` tests).
pub async fn with_empty_db<F, Fut, T>(tag: &str, f: F) -> T
where
    F: FnOnce(PgPool, String) -> Fut,
    Fut: Future<Output = T>,
{
    let db = IsolatedTestDb::create_empty(tag).await.unwrap();
    let res = AssertUnwindSafe(f(db.pool.clone(), db.dsn.clone()))
        .catch_unwind()
        .await;
    db.cleanup().await;
    res.unwrap_or_else(|p| std::panic::resume_unwind(p))
}

pub struct TestServer {
    pub base_url: String,
    pub state: Arc<AppState>,
    pub pool: Option<PgPool>,
    pub data_dir: PathBuf,
    _tmp_dir: TempDir,
    server_task: JoinHandle<()>,
}

impl TestServer {
    pub async fn shutdown(self) {
        self.server_task.abort();
        self.state.close().await;
    }
}

pub async fn spawn_router(router: Router) -> (String, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        let svc = router.into_make_service_with_connect_info::<SocketAddr>();
        let _ = axum::serve(listener, svc).await;
    });
    (format!("http://{addr}"), handle)
}

pub async fn setup_installed_server(
    pool: PgPool,
    dsn: String,
    media_proc: Option<Arc<dyn MediaProcessor>>,
) -> TestServer {
    setup_installed_server_with_engine(pool, dsn, |_| media_proc).await
}

pub async fn setup_installed_server_with_engine<F>(
    pool: PgPool,
    dsn: String,
    make_engine: F,
) -> TestServer
where
    F: FnOnce(&std::path::Path) -> Option<Arc<dyn MediaProcessor>>,
{
    let tmp_dir = tempfile::tempdir().unwrap();
    let data_dir = tmp_dir.path().to_path_buf();
    let media_proc = make_engine(&data_dir);

    let migrated = pool
        .q_opt_val::<Option<String>>(
            "SELECT to_regclass('omi_meta.schema_migrations')::text",
            &[],
        )
        .await
        .ok()
        .flatten()
        .flatten()
        .is_some();
    if !migrated {
        let opts = MigrateOptions {
            enable_ducklake: false,
            lakehouse_path: "/var/lib/lakehouse".into(),
            progress_fn: None,
        };
        migrate(&pool, opts).await.expect("migrate");
    }

    let app_key_hex = crypto::generate_key_hex().unwrap();
    let cipher = Cipher::from_hex(&app_key_hex).unwrap();
    seed_initial_data(
        &pool,
        &cipher,
        SeedParams {
            site_title: "OMI Test".into(),
            site_subtitle: String::new(),
            site_url: "http://127.0.0.1".into(),
            data_dir: data_dir.to_string_lossy().into_owned(),
            lakehouse_path: "/var/lib/lakehouse".into(),
            admin_username: "admin".into(),
            admin_email: "admin@example.com".into(),
            admin_password: "AdminPassword!123".into(),
        },
    )
    .await
    .expect("seed_initial_data");

    let settings = Arc::new(SettingsStore::new(Some(pool.clone())));
    settings
        .set("auth", "captcha_enabled", &false, false)
        .await
        .unwrap();
    std::fs::write(data_dir.join("install.lock"), r#"{"installed":true}"#).unwrap();

    let mut env_cfg = EnvConfig::load_from_maps(".env", &Default::default(), &Default::default());
    env_cfg.data_dir = data_dir.to_string_lossy().into_owned();
    env_cfg.database_url = dsn;
    env_cfg.app_key = app_key_hex;
    env_cfg.jwt_secret = crypto::random_hex(32).unwrap();
    env_cfg.hmac_secret = crypto::random_hex(32).unwrap();
    env_cfg.trusted_proxies = vec!["127.0.0.1/8".into(), "::1/128".into()];

    let state = AppState::new(
        env_cfg.clone(),
        Some(pool.clone()),
        Some(settings),
        Some(cipher),
        media_proc,
        "0.3.0-test",
    );
    let router = new_router(RouterOptions {
        env_config: Some(env_cfg),
        state: Arc::clone(&state),
    });
    let (base_url, server_task) = spawn_router(router).await;
    TestServer {
        base_url,
        state,
        pool: Some(pool),
        data_dir,
        _tmp_dir: tmp_dir,
        server_task,
    }
}

pub fn build_test_png(r: u8, g: u8, b: u8) -> Vec<u8> {
    let img = RgbaImage::from_pixel(16, 16, Rgba([r, g, b, 255]));
    let mut buf = Cursor::new(Vec::new());
    img.write_to(&mut buf, ImageFormat::Png).unwrap();
    buf.into_inner()
}

pub fn make_zip_bytes(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut buf = Cursor::new(Vec::new());
    let mut zw = ZipWriter::new(&mut buf);
    for (name, data) in entries {
        zw.start_file(*name, SimpleFileOptions::default()).unwrap();
        zw.write_all(data).unwrap();
    }
    zw.finish().unwrap();
    buf.into_inner()
}

pub fn jstr(v: &Value, ptr: &str) -> String {
    v.pointer(ptr)
        .and_then(Value::as_str)
        .unwrap_or_else(|| panic!("missing {ptr} in {v}"))
        .to_string()
}

pub async fn scalar<T: FromSqlOwned>(pool: &PgPool, sql: &str, p: &[&(dyn ToSql + Sync)]) -> T {
    pool.q_val(sql, p)
        .await
        .unwrap_or_else(|e| panic!("scalar({sql}): {e}"))
}

pub async fn exec_sql(pool: &PgPool, sql: &str, p: &[&(dyn ToSql + Sync)]) {
    pool.q_exec(sql, p)
        .await
        .unwrap_or_else(|e| panic!("exec_sql({sql}): {e}"));
}

pub async fn assert_invariants_ok(pool: &PgPool) {
    let rep = check_invariants(pool).await.expect("check_invariants");
    assert!(rep.ok && rep.total_violations == 0, "invariants: {rep:#?}");
}

pub async fn insert_driver(
    pool: &PgPool,
    cipher: &Cipher,
    category: &str,
    provider: &str,
    name: &str,
    opts: &Value,
    is_default: bool,
) -> String {
    let enc = cipher.encrypt_json(opts).unwrap();
    let sql = "INSERT INTO drivers (category, provider, name, options_encrypted, is_enabled, is_default) \
               VALUES ($1, $2, $3, $4, true, $5) RETURNING id::text";
    scalar(pool, sql, &[&category, &provider, &name, &enc, &is_default]).await
}

pub fn plain_client() -> Client {
    omi_core::crypto::install_default_tls_provider();
    Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap()
}

pub async fn plain_send(
    c: &Client,
    base: &str,
    method: Method,
    path: &str,
    hdrs: &[(&str, &str)],
    body: Option<&str>,
) -> Response {
    let mut r = c.request(method, format!("{base}{path}"));
    for (k, v) in hdrs {
        r = r.header(*k, *v);
    }
    if let Some(b) = body {
        r = r
            .header("Content-Type", "application/json")
            .body(b.to_string());
    }
    r.send().await.unwrap()
}

pub async fn bearer_status(
    c: &Client,
    base: &str,
    tok: &str,
    method: Method,
    path: &str,
    body: Option<&str>,
) -> StatusCode {
    let auth = format!("Bearer {tok}");
    plain_send(c, base, method, path, &[("Authorization", &auth)], body)
        .await
        .status()
}

pub struct SessionClient {
    pub client: Client,
    pub jar: Arc<Jar>,
    pub csrf: String,
    pub base_url: String,
}

impl SessionClient {
    pub fn new(base_url: &str) -> Self {
        omi_core::crypto::install_default_tls_provider();
        let jar = Arc::new(Jar::default());
        let client = Client::builder()
            .cookie_provider(Arc::clone(&jar))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap();
        Self {
            client,
            jar,
            csrf: String::new(),
            base_url: base_url.to_string(),
        }
    }

    pub fn cookie_value(&self, name: &str) -> Option<String> {
        let url = Url::parse(&self.base_url).ok()?;
        let raw = self.jar.cookies(&url)?.to_str().ok()?.to_string();
        raw.split(';').find_map(|part| {
            let (k, v) = part.trim().split_once('=')?;
            (k.trim() == name).then(|| v.trim().to_string())
        })
    }

    pub async fn fetch_csrf(&mut self) -> String {
        let _ = self
            .client
            .get(format!("{}/api/v2/configs", self.base_url))
            .send()
            .await
            .unwrap();
        self.csrf = self.cookie_value("omi_csrf").unwrap_or_default();
        self.csrf.clone()
    }

    pub async fn login(&mut self, account: &str, password: &str) {
        self.fetch_csrf().await;
        let body = json!({ "account": account, "password": password });
        self.post_ok("/api/v2/login", body).await;
        if let Some(tok) = self.cookie_value("omi_csrf") {
            self.csrf = tok;
        }
    }

    pub async fn register_and_login(&mut self, username: &str, email: &str, password: &str) {
        self.fetch_csrf().await;
        let body = json!({ "username": username, "email": email, "password": password });
        self.post_created("/api/v2/register", body).await;
        self.login(username, password).await;
    }

    pub async fn json(&self, method: Method, path: &str, body: &str) -> Response {
        let mut req = self
            .client
            .request(method, format!("{}{path}", self.base_url))
            .header("X-CSRF-Token", &self.csrf);
        if !body.is_empty() {
            req = req
                .header("Content-Type", "application/json")
                .body(body.to_string());
        }
        req.send().await.expect("http request failed")
    }

    pub async fn req_json(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
        expected: StatusCode,
    ) -> Value {
        let payload = body.map(|v| v.to_string()).unwrap_or_default();
        let resp = self.json(method.clone(), path, &payload).await;
        let (status, text) = (resp.status(), resp.text().await.unwrap_or_default());
        assert_eq!(status, expected, "{method} {path}: {text}");
        serde_json::from_str(&text).unwrap_or_else(|_| json!({ "raw": text }))
    }

    pub async fn get_json(&self, path: &str) -> Value {
        self.req_json(Method::GET, path, None, StatusCode::OK).await
    }
    pub async fn post_ok(&self, path: &str, body: Value) -> Value {
        self.req_json(Method::POST, path, Some(body), StatusCode::OK)
            .await
    }
    pub async fn post_created(&self, path: &str, body: Value) -> Value {
        self.req_json(Method::POST, path, Some(body), StatusCode::CREATED)
            .await
    }
    pub async fn put_ok(&self, path: &str, body: Value) -> Value {
        self.req_json(Method::PUT, path, Some(body), StatusCode::OK)
            .await
    }
    pub async fn del_ok(&self, path: &str) -> Value {
        self.req_json(Method::DELETE, path, None, StatusCode::OK)
            .await
    }

    pub async fn post_idempotent(&self, path: &str, key: &str, body: &Value) -> Response {
        self.client
            .post(format!("{}{path}", self.base_url))
            .header("X-CSRF-Token", &self.csrf)
            .header("Idempotency-Key", key)
            .header("Content-Type", "application/json")
            .body(body.to_string())
            .send()
            .await
            .unwrap()
    }

    pub async fn assert_idempotent_post_and_conflict(
        &self,
        path: &str,
        key: &str,
        body: &Value,
        expected: StatusCode,
        conflict: Option<(&str, &Value)>,
    ) -> Value {
        let r1 = self.post_idempotent(path, key, body).await;
        assert_eq!(r1.status(), expected, "idempotent #1 {path}");
        let j1: Value = r1.json().await.unwrap();

        let r2 = self.post_idempotent(path, key, body).await;
        assert_eq!(r2.status(), expected, "idempotent #2 {path}");
        let j2: Value = r2.json().await.unwrap();
        assert_eq!(j2["data"], j1["data"], "replay mismatch for {path}");

        if let Some((c_path, c_body)) = conflict {
            let rc = self.post_idempotent(c_path, key, c_body).await;
            assert_eq!(rc.status(), StatusCode::CONFLICT, "conflict on {c_path}");
            assert!(rc.text().await.unwrap().contains("IDEMPOTENCY_CONFLICT"));
        }
        j1
    }

    pub async fn upload_multipart(
        &self,
        path: &str,
        filename: &str,
        data: Vec<u8>,
        fields: &[(&str, &str)],
    ) -> (StatusCode, String) {
        let mut form = Form::new();
        for (k, v) in fields {
            form = form.text((*k).to_string(), (*v).to_string());
        }
        let part = Part::bytes(data)
            .file_name(filename.to_string())
            .mime_str("image/png")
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

    pub async fn upload_png(
        &self,
        filename: &str,
        rgb: (u8, u8, u8),
        fields: &[(&str, &str)],
    ) -> Value {
        let png = build_test_png(rgb.0, rgb.1, rgb.2);
        let (st, raw) = self
            .upload_multipart("/api/v2/upload", filename, png, fields)
            .await;
        assert_eq!(st, StatusCode::CREATED, "upload {filename}: {raw}");
        serde_json::from_str(&raw).unwrap()
    }

    pub async fn upload_png_idempotent(
        &self,
        filename: &str,
        rgb: (u8, u8, u8),
        fields: &[(&str, &str)],
        idem_key: &str,
    ) -> Value {
        let png = build_test_png(rgb.0, rgb.1, rgb.2);
        let mut form = Form::new();
        for (k, v) in fields {
            form = form.text((*k).to_string(), (*v).to_string());
        }
        let part = Part::bytes(png)
            .file_name(filename.to_string())
            .mime_str("image/png")
            .unwrap();
        let resp = self
            .client
            .post(format!("{}/api/v2/upload", self.base_url))
            .header("X-CSRF-Token", &self.csrf)
            .header("Idempotency-Key", idem_key)
            .multipart(form.part("file", part))
            .send()
            .await
            .unwrap();
        let st = resp.status();
        let raw = resp.text().await.unwrap_or_default();
        assert_eq!(st, StatusCode::CREATED, "idem upload {filename}: {raw}");
        serde_json::from_str(&raw).unwrap()
    }
}
