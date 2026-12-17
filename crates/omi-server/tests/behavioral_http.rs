mod common;

use std::sync::Arc;

use axum::Router;
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::routing::get;
use omi_core::config::EnvConfig;
use omi_core::model::AppError;
use omi_server::handler::ApiError;
use omi_server::middleware::{TrustedProxies, panic_to_json_response};
use omi_server::{AppState, RouterOptions, new_router};
use reqwest::Method;
use reqwest::multipart::{Form, Part};
use serde_json::{Value, json};
use tower_http::catch_panic::CatchPanicLayer;
use url::Url;

use common::{
    SessionClient, assert_invariants_ok, build_test_png, jstr, plain_client, plain_send,
    setup_installed_server, spawn_router, with_empty_db, with_temp_db,
};

#[tokio::test]
async fn middleware_real_ip_panic_recovery_draining_readyz_and_spa_fallback() {
    // 1. RealIP trusted proxy resolution
    let proxies = TrustedProxies::parse(&["10.0.0.0/8".into()]);
    for (remote, xff, expected) in [
        ("203.0.113.9:1234", "1.2.3.4", "203.0.113.9"),
        ("10.0.0.5:1234", "198.51.100.7", "198.51.100.7"),
    ] {
        let mut hdrs = HeaderMap::new();
        hdrs.insert("x-forwarded-for", HeaderValue::from_str(xff).unwrap());
        assert_eq!(proxies.resolve(remote, &hdrs).ip, expected);
    }

    // 2. Panic-to-JSON recovery & ApiError 5xx redaction must NEVER leak internal SQL/secrets
    let panic_router = Router::new()
        .route(
            "/boom",
            get(|| async {
                panic!("SELECT password_hash FROM users");
                #[expect(unreachable_code)]
                ""
            }),
        )
        .route(
            "/sql-err",
            get(|| async {
                ApiError(AppError::internal(
                    "DB_ERROR",
                    "SELECT password_hash FROM pg_authid password=topsecret",
                ))
            }),
        )
        .route(
            "/gw-err",
            get(|| async {
                ApiError(AppError::bad_gateway(
                    "DRIVER_ERROR",
                    "dns error connecting to http://169.254.169.254/secret",
                ))
            }),
        )
        .layer(CatchPanicLayer::custom(panic_to_json_response));
    let (panic_url, panic_handle) = spawn_router(panic_router).await;
    for (path, status, must_have, must_not) in [
        (
            "/boom",
            StatusCode::INTERNAL_SERVER_ERROR,
            &["INTERNAL_ERROR"][..],
            &["SELECT"][..],
        ),
        (
            "/sql-err",
            StatusCode::INTERNAL_SERVER_ERROR,
            &["DB_ERROR", "internal server error"][..],
            &["SELECT", "topsecret"][..],
        ),
        (
            "/gw-err",
            StatusCode::BAD_GATEWAY,
            &["DRIVER_ERROR", "upstream service error"][..],
            &["169.254.169.254", "secret"][..],
        ),
    ] {
        omi_core::crypto::install_default_tls_provider();
        let resp = reqwest::get(format!("{panic_url}{path}")).await.unwrap();
        assert_eq!(resp.status(), status, "{path}");
        let body = resp.text().await.unwrap();
        assert!(
            must_have.iter().all(|s| body.contains(s))
                && must_not.iter().all(|s| !body.contains(s)),
            "{path}: {body}"
        );
    }
    panic_handle.abort();

    // 3. Embedded webdist SPA fallback, /api/* JSON 404, cached metrics_token auth, and /readyz draining 503 vs /healthz 200
    let tmp = tempfile::tempdir().unwrap();
    let mut env_cfg = EnvConfig::load_from_maps(".env", &Default::default(), &Default::default());
    env_cfg.data_dir = tmp.path().to_string_lossy().into_owned();
    env_cfg.metrics_token = "cached-metrics-secret".into();
    let state = AppState::new(env_cfg.clone(), None, None, None, None, "spa-test");
    let (base_url, handle) = spawn_router(new_router(RouterOptions {
        env_config: Some(env_cfg),
        state: Arc::clone(&state),
    }))
    .await;
    let c = plain_client();

    for spa_path in ["/", "/s/editorial-2026"] {
        let r = plain_send(&c, &base_url, Method::GET, spa_path, &[], None).await;
        assert_eq!(r.status(), StatusCode::OK);
        assert!(r.text().await.unwrap().contains("Oh-My-Images"));
    }
    assert_eq!(
        plain_send(&c, &base_url, Method::GET, "/does-not-exist.js", &[], None)
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    let api_404 = plain_send(
        &c,
        &base_url,
        Method::GET,
        "/api/v2/does-not-exist",
        &[],
        None,
    )
    .await;
    assert_eq!(
        (
            api_404.status(),
            api_404.json::<Value>().await.unwrap()["code"].as_str()
        ),
        (StatusCode::NOT_FOUND, Some("NOT_FOUND"))
    );

    // Cached EnvConfig::metrics_token guard on /metrics (zero per-request env::var)
    assert_eq!(
        plain_send(&c, &base_url, Method::GET, "/metrics", &[], None)
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        plain_send(
            &c,
            &base_url,
            Method::GET,
            "/metrics",
            &[("Authorization", "Bearer wrong-token")],
            None,
        )
        .await
        .status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        plain_send(
            &c,
            &base_url,
            Method::GET,
            "/metrics",
            &[("Authorization", "Bearer cached-metrics-secret")],
            None,
        )
        .await
        .status(),
        StatusCode::OK
    );

    // Live HTTP /readyz draining behavioral check (replaces deleted inline handler unit test)
    assert_eq!(
        plain_send(&c, &base_url, Method::GET, "/readyz", &[], None)
            .await
            .status(),
        StatusCode::OK
    );
    state.begin_drain();
    let rz = plain_send(&c, &base_url, Method::GET, "/readyz", &[], None).await;
    assert_eq!(rz.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert!(rz.text().await.unwrap().contains("\"draining\""));
    let hz = plain_send(&c, &base_url, Method::GET, "/healthz", &[], None).await;
    assert_eq!(hz.status(), StatusCode::OK);
    assert!(hz.text().await.unwrap().contains("\"draining\":true"));
    handle.abort();
}

#[tokio::test]
async fn installer_sse_flow_pg17_reject_pg19_execute_and_post_install_404() {
    with_empty_db("instsse", |pool, dsn| async move {
        pool.close();
        let parsed = Url::parse(&dsn).unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let mut env_cfg = EnvConfig::load_from_maps(".env", &Default::default(), &Default::default());
        env_cfg.data_dir = tmp.path().to_string_lossy().into_owned();
        env_cfg.env_file = tmp.path().join(".env").to_string_lossy().into_owned();
        env_cfg.trusted_proxies = vec!["127.0.0.1/8".into()];

        let state = AppState::new(env_cfg.clone(), None, None, None, None, "0.3.0-test");
        state.set_probe_db_override(Some(Arc::new(|_, _| Box::pin(async { Err("PostgreSQL 17.0 is unsupported".into()) }))));
        let (base_url, handle) = spawn_router(new_router(RouterOptions { env_config: Some(env_cfg), state: Arc::clone(&state) })).await;

        let (c, tok) = (plain_client(), state.install_token());
        let hdrs = [("X-Install-Token", tok.as_str())];
        let db_map = json!({
            "host": parsed.host_str().unwrap_or("127.0.0.1"), "port": parsed.port().unwrap_or(5432),
            "user": parsed.username(), "password": parsed.password().unwrap_or(""),
            "database": parsed.path().trim_start_matches('/'), "sslmode": "disable", "enable_ducklake": false,
        });
        let db_s = db_map.to_string();

        assert_eq!(plain_send(&c, &base_url, Method::POST, "/install/check-db", &hdrs, Some(&db_s)).await.status(), StatusCode::UNPROCESSABLE_ENTITY);
        state.set_probe_db_override(None);
        let r19 = plain_send(&c, &base_url, Method::POST, "/install/check-db", &hdrs, Some(&db_s)).await;
        assert_eq!(r19.status(), StatusCode::OK);
        assert!(r19.text().await.unwrap().contains("\"supported\":true"));

        let exec_s = json!({ "db": db_map, "site": { "title": "OMI", "url": base_url }, "admin": { "username": "admin", "email": "a@example.com", "password": "AdminPassword!123" } }).to_string();
        let exec = plain_send(&c, &base_url, Method::POST, "/install/execute", &hdrs, Some(&exec_s)).await;
        assert_eq!(exec.status(), StatusCode::OK);
        assert!(exec.text().await.unwrap().contains("\"done\""));
        assert_eq!(plain_send(&c, &base_url, Method::GET, "/install/status", &[], None).await.status(), StatusCode::NOT_FOUND);

        handle.abort();
        state.close().await;
    }).await;
}

#[tokio::test]
async fn http_delivery_pat_hotlink_metrics_and_invariants() {
    with_temp_db("p3http", |pool, dsn| async move {
        let srv = setup_installed_server(pool.clone(), dsn, None).await;
        let mut admin = SessionClient::new(&srv.base_url);
        admin.login("admin", "AdminPassword!123").await;
        let c = plain_client();

        assert_eq!(
            admin.get_json("/api/v2/admin/schemas/storages").await["data"]
                .as_array()
                .unwrap()
                .len(),
            10
        );
        assert_eq!(
            admin.get_json("/api/v2/admin/schemas/drivers").await["data"]
                .as_object()
                .unwrap()
                .len(),
            8
        );

        let pat = jstr(
            &admin
                .post_created(
                    "/api/v2/user/tokens",
                    json!({ "name": "ci-client", "abilities": ["photos:upload", "photos:read"] }),
                )
                .await,
            "/data/token",
        );
        let part = Part::bytes(build_test_png(40, 80, 120))
            .file_name("ci-client.png")
            .mime_str("image/png")
            .unwrap();
        let pat_resp = c
            .post(format!("{}/api/v2/upload", srv.base_url))
            .header("Authorization", format!("Bearer {pat}"))
            .multipart(Form::new().part("file", part))
            .send()
            .await
            .unwrap();
        assert_eq!(pat_resp.status(), StatusCode::CREATED);
        let pat_body: Value = pat_resp.json().await.unwrap();
        assert_eq!(pat_body["status"], "success");
        assert!(!jstr(&pat_body, "/data/short_key").is_empty());

        let pub_key = jstr(
            &admin
                .upload_png("pub.png", (1, 2, 3), &[("visibility", "public")])
                .await,
            "/data/short_key",
        );
        let priv_id = jstr(
            &admin
                .upload_png("priv.png", (9, 8, 7), &[("visibility", "private")])
                .await,
            "/data/id",
        );

        let pub_path = format!("/i/{pub_key}");
        let d1 = plain_send(&c, &srv.base_url, Method::GET, &pub_path, &[], None).await;
        assert_eq!(d1.status(), StatusCode::OK);
        let etag = d1
            .headers()
            .get("etag")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string();
        assert!(!etag.is_empty());
        assert_eq!(
            plain_send(
                &c,
                &srv.base_url,
                Method::GET,
                &pub_path,
                &[("If-None-Match", &etag)],
                None
            )
            .await
            .status(),
            StatusCode::NOT_MODIFIED
        );

        admin
            .req_json(
                Method::POST,
                &format!("/api/v2/user/photos/{priv_id}/private-url"),
                Some(json!({})),
                StatusCode::NOT_FOUND,
            )
            .await;
        let signed = Url::parse(&jstr(
            &admin
                .get_json(&format!("/api/v2/user/photos/{priv_id}"))
                .await,
            "/data/url",
        ))
        .unwrap();
        let priv_uri = format!("{}?{}", signed.path(), signed.query().unwrap_or(""));
        assert_eq!(
            plain_send(&c, &srv.base_url, Method::GET, &priv_uri, &[], None)
                .await
                .status(),
            StatusCode::OK
        );
        assert_eq!(
            plain_send(
                &c,
                &srv.base_url,
                Method::GET,
                &format!("{priv_uri}tamper"),
                &[],
                None
            )
            .await
            .status(),
            StatusCode::FORBIDDEN
        );

        admin
            .put_ok(
                "/api/v2/admin/security/hotlink/config",
                json!({ "hotlink_mode": "blacklist", "allow_empty_referer": true }),
            )
            .await;
        admin
            .post_created(
                "/api/v2/admin/security/hotlink/rules",
                json!({ "list_type": "blacklist", "domain": "evil.test", "enabled": true }),
            )
            .await;
        for (referer, expected) in [
            ("https://evil.test/p", StatusCode::FORBIDDEN),
            ("https://good.test/p", StatusCode::OK),
        ] {
            assert_eq!(
                plain_send(
                    &c,
                    &srv.base_url,
                    Method::GET,
                    &pub_path,
                    &[("Referer", referer)],
                    None
                )
                .await
                .status(),
                expected
            );
        }

        assert_eq!(
            plain_send(&c, &srv.base_url, Method::GET, "/healthz", &[], None)
                .await
                .status(),
            StatusCode::OK
        );
        let met = plain_send(&c, &srv.base_url, Method::GET, "/metrics", &[], None).await;
        assert_eq!(met.status(), StatusCode::OK);
        assert!(
            met.text()
                .await
                .unwrap()
                .contains("omi_http_requests_total")
        );

        // Regression: flattened Pagination query structs must parse numeric query strings over HTTP
        // and reject invalid non-numeric page values with 400 Bad Request.
        let exp_paged = plain_send(
            &c,
            &srv.base_url,
            Method::GET,
            "/api/v2/explore/photos?page=1&per_page=8&sort_by=created_at",
            &[],
            None,
        )
        .await;
        assert_eq!(exp_paged.status(), StatusCode::OK);
        let exp_body: Value = exp_paged.json().await.unwrap();
        assert_eq!(exp_body["meta"]["page"], 1);
        assert_eq!(exp_body["meta"]["per_page"], 8);

        assert_eq!(
            plain_send(
                &c,
                &srv.base_url,
                Method::GET,
                "/api/v2/explore/photos?page=abc&per_page=8",
                &[],
                None,
            )
            .await
            .status(),
            StatusCode::BAD_REQUEST
        );

        for path in [
            "/api/v2/user/photos?page=1&per_page=8",
            "/api/v2/user/albums?page=1&per_page=8&q=",
            "/api/v2/user/notifications?page=1&per_page=8&unread_only=false",
            "/api/v2/admin/users?page=1&per_page=8",
            "/api/v2/admin/photos?page=1&per_page=8",
            "/api/v2/admin/queues/failed?page=1&per_page=8",
        ] {
            let body = admin.get_json(path).await;
            assert_eq!(body["meta"]["page"], 1, "{path}");
            assert_eq!(body["meta"]["per_page"], 8, "{path}");
        }

        assert_invariants_ok(&pool).await;
        srv.shutdown().await;
    })
    .await;
}
