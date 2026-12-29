mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicI32, Ordering};

use axum::Router;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::IntoResponse;
use axum::routing::get;
use omi_core::config::EnvConfig;
use omi_server::{AppState, RouterOptions, new_router};
use reqwest::Method;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use common::{
    SessionClient, bearer_status, build_test_png, exec_sql, jstr, make_zip_bytes, plain_client,
    plain_send, scalar, setup_installed_server, spawn_router, with_empty_db, with_temp_db,
};

/// Comprehensive S01–S15 (+ S19, S21, R01, R03, Item 4(3), Item 5, and pure-Rust review regressions)
/// executed end-to-end over real Axum HTTP against live PostgreSQL 19.
/// (Full cross-user IDOR matrix for S02 and exhaustive 6-tab S10/S15 settings matrix are also
/// verified in `regular_user_rbac_full.rs` and `admin_settings_runtime.rs`.)
#[tokio::test]
async fn security_audit_s01_to_s15_over_axum_http() {
    with_temp_db("secaudit", |pool, dsn| async move {
        let srv = setup_installed_server(pool.clone(), dsn, None).await;
        let base = srv.base_url.as_str();
        let settings = srv.state.settings().unwrap();
        for (grp, key, val) in [
            ("general", "allow_guest_upload", false),
            ("auth", "allow_guest_upload", false),
            ("auth", "allow_register", true),
            ("auth", "require_email_verify", false),
        ] {
            settings.set(grp, key, &val, false).await.unwrap();
        }

        let mut admin = SessionClient::new(base);
        admin.login("admin", "AdminPassword!123").await;
        let mut alice = SessionClient::new(base);
        alice.register_and_login("audit_alice", "audit_alice@example.com", "AlicePass!123").await;
        let mut bob = SessionClient::new(base);
        bob.register_and_login("audit_bob", "audit_bob@example.com", "BobPass!123").await;
        let plain = plain_client();

        // --- Item 4(3), Item 5, and Installed Admin Schema Gate ---
        for path in ["/api/v1/plans", "/api/v1/admin/schemas/storages"] {
            assert_eq!(plain_send(&plain, base, Method::GET, path, &[], None).await.status(), StatusCode::UNAUTHORIZED);
        }
        admin.get_json("/api/v1/admin/schemas/storages").await;
        alice.get_json("/api/v1/plans").await;
        let gs = plain_send(&plain, base, Method::GET, "/api/v1/storages", &[], None).await;
        assert_eq!(gs.status(), StatusCode::OK);
        assert!(gs.text().await.unwrap().contains("\"data\":[]"));

        // --- S04: Cookie mutation with mismatched CSRF token -> 403 CSRF_MISMATCH ---
        let bad_csrf = alice
            .client
            .post(format!("{base}/api/v1/user/albums"))
            .header("Content-Type", "application/json")
            .header("X-CSRF-Token", "wrong-csrf-token")
            .body(r#"{"name":"csrf-test"}"#)
            .send()
            .await
            .unwrap();
        assert_eq!(bad_csrf.status(), StatusCode::FORBIDDEN);
        assert!(bad_csrf.text().await.unwrap().contains("CSRF_MISMATCH"));

        // --- S07: Disabled guest upload rejects remote_url BEFORE fetch + SSRF blocked ---
        let remote_hits = Arc::new(AtomicI32::new(0));
        let hits_c = Arc::clone(&remote_hits);
        let remote_router = Router::new().route(
            "/pic.png",
            get(move || {
                let hits = Arc::clone(&hits_c);
                async move {
                    hits.fetch_add(1, Ordering::SeqCst);
                    let ct = [(header::CONTENT_TYPE, HeaderValue::from_static("image/png"))];
                    (StatusCode::OK, ct, build_test_png(10, 20, 30)).into_response()
                }
            }),
        );
        let (remote_url, remote_handle) = spawn_router(remote_router).await;
        let rem_body = json!({ "remote_url": format!("{remote_url}/pic.png") }).to_string();

        let mut guest = SessionClient::new(base);
        guest.fetch_csrf().await;
        let rem_st = guest.json(Method::POST, "/api/v1/upload", &rem_body).await.status();
        assert!(matches!(rem_st, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN));
        assert_eq!(remote_hits.load(Ordering::SeqCst), 0);
        assert_eq!(alice.json(Method::POST, "/api/v1/upload", &rem_body).await.status(), StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(remote_hits.load(Ordering::SeqCst), 0);
        remote_handle.abort();

        // --- S01 + Review Regressions: PAT scopes, cookie-only mutations, admin PAT no bypass, >64KiB JSON -> 413 ---
        admin
            .req_json(Method::POST, "/api/v1/user/tokens", Some(json!({ "name": "empty", "abilities": [] })), StatusCode::UNPROCESSABLE_ENTITY)
            .await;
        let ro_pat = jstr(&admin.post_created("/api/v1/user/tokens", json!({ "name": "ro", "abilities": ["photos:read"] })).await, "/data/token");
        let narrow_pat = jstr(&admin.post_created("/api/v1/user/tokens", json!({ "name": "narrow", "abilities": ["photos:upload"] })).await, "/data/token");
        let admin_priv_key = jstr(&admin.upload_png("secret.png", (10, 20, 30), &[("visibility", "private")]).await, "/data/short_key");

        let f403 = StatusCode::FORBIDDEN;
        let pat_checks: &[(&str, Method, String, Option<&str>, StatusCode)] = &[
            (&ro_pat, Method::GET, "/api/v1/admin/users".into(), None, f403),
            (&ro_pat, Method::GET, "/api/v1/user/tokens".into(), None, f403),
            (&ro_pat, Method::PUT, "/api/v1/user/password".into(), Some(r#"{"old_password":"a","new_password":"NewPassword!123"}"#), f403),
            (&ro_pat, Method::POST, "/api/v1/user/albums".into(), Some(r#"{"name":"pwn"}"#), f403),
            (&ro_pat, Method::GET, "/api/v1/user/photos".into(), None, StatusCode::OK),
            (&narrow_pat, Method::GET, "/api/v1/admin/schemas/drivers".into(), None, f403),
            (&narrow_pat, Method::PUT, "/api/v1/user/profile".into(), Some(r#"{"nickname":"hijacked"}"#), f403),
            (&narrow_pat, Method::POST, "/api/v1/user/orders".into(), Some(r#"{"plan_id":"00000000-0000-0000-0000-000000000000"}"#), f403),
            (&narrow_pat, Method::GET, "/api/v1/oauth/00000000-0000-0000-0000-000000000000/redirect?mode=bind".into(), None, f403),
            (&narrow_pat, Method::GET, format!("/i/{admin_priv_key}.png"), None, f403),
        ];
        for (tok, m, p, b, st) in pat_checks {
            assert_eq!(bearer_status(&plain, base, tok, m.clone(), p, *b).await, *st, "S01 {p}");
        }
        let huge = json!({ "remote_url": format!("https://example.com/{}", "a".repeat(70 * 1024)) }).to_string();
        assert_eq!(bearer_status(&plain, base, &narrow_pat, Method::POST, "/api/v1/upload", Some(&huge)).await, StatusCode::PAYLOAD_TOO_LARGE);

        // --- S02, S03, S08, S12, S13, S15, S05: Private photo, dedup, cache, scan, hotlink, GPS strip ---
        let png_a = build_test_png(200, 10, 10);
        let a_photo = alice.upload_png("alice_secret.png", (200, 10, 10), &[("visibility", "private")]).await;
        let (a_id, a_key) = (jstr(&a_photo, "/data/id"), jstr(&a_photo, "/data/short_key"));

        // S08: Guest & Bob blocked on private /i/{key}
        let pg = plain_send(&plain, base, Method::GET, &format!("/i/{a_key}"), &[], None).await;
        assert_eq!(pg.status(), f403);
        assert!(pg.text().await.unwrap().contains("PRIVATE_PHOTO"));
        assert_eq!(bob.json(Method::GET, &format!("/i/{a_key}"), "").await.status(), f403);

        // S02: Cross-user cover_photo_id rejected
        let bob_alb = jstr(&bob.post_created("/api/v1/user/albums", json!({ "name": "Bob", "is_public": true })).await, "/data/id");
        assert_ne!(bob.json(Method::PUT, &format!("/api/v1/user/albums/{bob_alb}"), &json!({ "cover_photo_id": a_id }).to_string()).await.status(), StatusCode::OK);

        // S03: Cross-user precheck hit=false; own precheck hit=true
        let sha_a = hex::encode(Sha256::digest(&png_a));
        let pre_b = json!({ "sha256": sha_a, "size_bytes": png_a.len(), "original_name": "steal.png", "visibility": "public" });
        let pre_a = json!({ "sha256": sha_a, "size_bytes": png_a.len(), "original_name": "alice_dup.png", "visibility": "public" });
        assert_eq!(bob.post_ok("/api/v1/upload/precheck", pre_b).await["data"]["hit"], false);
        let a_dup = alice.post_ok("/api/v1/upload/precheck", pre_a).await;
        assert_eq!(a_dup["data"]["hit"], true);
        let dup_uuid = Uuid::parse_str(&jstr(&a_dup, "/data/photo/id")).unwrap();
        let dup_key = jstr(&a_dup, "/data/photo/short_key");
        let dup_path = format!("/i/{dup_key}");

        // S12: Public delivery Cache-Control is revocable (no immutable, must-revalidate, ETag 304)
        let d1 = plain_send(&plain, base, Method::GET, &dup_path, &[], None).await;
        assert_eq!(d1.status(), StatusCode::OK);
        let cc = d1.headers().get("cache-control").and_then(|v| v.to_str().ok()).unwrap_or("");
        let etag = d1.headers().get("etag").and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
        assert!(!cc.contains("immutable") && cc.contains("must-revalidate") && !etag.is_empty());
        assert_eq!(plain_send(&plain, base, Method::GET, &dup_path, &[("If-None-Match", &etag)], None).await.status(), StatusCode::NOT_MODIFIED);

        // S15: Hotlink whitelist + empty-referer enforcement on /i/*
        settings.set("security", "hotlink_mode", &"whitelist", false).await.unwrap();
        settings.set("security", "hotlink_domains", &vec!["allowed.example.com"], false).await.unwrap();
        settings.set("security", "allow_empty_referer", &false, false).await.unwrap();
        for (hdrs, st) in [
            (&[][..], f403),
            (&[("Referer", "https://evil.example.net/page")][..], f403),
            (&[("Referer", "https://allowed.example.com/post")][..], StatusCode::OK),
        ] {
            assert_eq!(plain_send(&plain, base, Method::GET, &dup_path, hdrs, None).await.status(), st);
        }
        settings.set("security", "hotlink_mode", &"off", false).await.unwrap();
        settings.set("security", "allow_empty_referer", &true, false).await.unwrap();

        // S13: Pending moderation photo MUST NOT be delivered publicly
        let photos_svc = &srv.state.services().unwrap().photos;
        exec_sql(&pool, "UPDATE photo_routes SET scan_status = 'pending' WHERE id = $1", &[&dup_uuid]).await;
        photos_svc.evict_delivery(std::slice::from_ref(&dup_key));
        assert_ne!(plain_send(&plain, base, Method::GET, &dup_path, &[], None).await.status(), StatusCode::OK);
        exec_sql(&pool, "UPDATE photo_routes SET scan_status = 'passed' WHERE id = $1", &[&dup_uuid]).await;
        photos_svc.evict_delivery(std::slice::from_ref(&dup_key));

        // S05: Public Explore strips EXIF GPS fields
        exec_sql(
            &pool,
            "UPDATE photo_details_hot SET raw_exif = '{\"Make\":\"Fujifilm\",\"Model\":\"X-T5\",\"GPSLatitude\":\"37.7749\",\"GPSLongitude\":\"-122.4194\",\"gps_info\":\"secret\"}'::jsonb WHERE photo_id = $1",
            &[&dup_uuid],
        )
        .await;
        let exp_raw = plain_send(&plain, base, Method::GET, "/api/v1/explore/photos", &[], None).await.text().await.unwrap();
        assert!(!exp_raw.contains("GPSLatitude") && !exp_raw.contains("37.7749") && !exp_raw.contains("gps_info"));

        // --- S11: Encrypted album hidden from Explore, unlock, password rotation invalidates unlock ---
        exec_sql(&pool, "UPDATE groups SET options = options || '{\"allow_album_password\": true}'::jsonb WHERE is_default = true", &[]).await;
        srv.state.services().unwrap().settings.invalidate("group:*");
        let lock_id = jstr(&alice.post_created("/api/v1/user/albums", json!({ "name": "S11 Vault", "is_public": true })).await, "/data/id");
        let lock_pw = format!("/api/v1/user/albums/{lock_id}/password");
        alice.put_ok(&lock_pw, json!({ "password": "v1-secret" })).await;
        assert!(!plain_send(&plain, base, Method::GET, "/api/v1/explore/albums", &[], None).await.text().await.unwrap().contains("S11 Vault"));

        let alb_path = format!("/api/v1/explore/albums/{lock_id}");
        let unlk_path = format!("{alb_path}/unlock");
        assert_eq!(plain_send(&plain, base, Method::GET, &alb_path, &[], None).await.json::<Value>().await.unwrap()["data"]["locked"], true);
        assert_eq!(plain_send(&plain, base, Method::POST, &unlk_path, &[], Some(r#"{"password":"wrong"}"#)).await.status(), f403);
        let unlk_v = plain_send(&plain, base, Method::POST, &unlk_path, &[], Some(r#"{"password":"v1-secret"}"#)).await.json::<Value>().await.unwrap();
        let unlk_tok = jstr(&unlk_v, "/data/unlock_token");
        let unlk_hdr = [("X-Unlock-Token", unlk_tok.as_str())];
        assert_eq!(plain_send(&plain, base, Method::GET, &alb_path, &unlk_hdr, None).await.json::<Value>().await.unwrap()["data"]["locked"], false);
        alice.put_ok(&lock_pw, json!({ "password": "v2-rotated" })).await;
        assert_eq!(plain_send(&plain, base, Method::GET, &alb_path, &unlk_hdr, None).await.json::<Value>().await.unwrap()["data"]["locked"], true);

        // --- S14: Theme ZIP import disabled by default (403) + malicious ZIP rejected (422) ---
        let bg_png = build_test_png(12, 34, 56);
        let good_zip = make_zip_bytes(&[
            ("theme.json", br#"{"id":"s14theme","name":"S14","version":"1.0.0","payload":{"title":"S14"}}"#),
            ("bg.png", &bg_png),
        ]);
        assert_eq!(admin.upload_multipart("/api/v1/admin/themes/import", "t.zip", good_zip, &[]).await.0, f403);
        srv.state.set_allow_theme_import(true);
        let evil_zip = make_zip_bytes(&[("theme.json", br#"{"id":"bad","name":"Bad"}"#), ("../evil.css", b"body{}")]);
        assert_eq!(admin.upload_multipart("/api/v1/admin/themes/import", "bad.zip", evil_zip, &[]).await.0, StatusCode::UNPROCESSABLE_ENTITY);
        srv.state.set_allow_theme_import(false);

        // --- S09: Logout & password change immediately revoke prior session JWTs ---
        let bob_old = bob.cookie_value("omi_session").unwrap();
        bob.put_ok("/api/v1/user/password", json!({ "old_password": "BobPass!123", "new_password": "BobNewPass!456" })).await;
        let alice_old = alice.cookie_value("omi_session").unwrap();
        alice.post_ok("/api/v1/logout", json!({})).await;
        for c in [bob_old, alice_old] {
            let hdr = format!("omi_session={c}");
            assert_eq!(plain_send(&plain, base, Method::GET, "/api/v1/user/profile", &[("Cookie", &hdr)], None).await.status(), StatusCode::UNAUTHORIZED);
        }

        // --- S21: Secure cookie attribute behind trusted proxy X-Forwarded-Proto: https ---
        let fwd = plain_send(&plain, base, Method::GET, "/api/v1/configs", &[("X-Forwarded-Proto", "https")], None).await;
        let has_secure = fwd
            .headers()
            .get_all(header::SET_COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .any(|c| c.contains("omi_csrf=") && c.contains("Secure"));
        assert!(has_secure, "S21: expected omi_csrf with Secure");

        // --- R03 & R01: Naming rule collision preserves bytes; CleanupExpiredPhotos refunds capacity ---
        let mut alice2 = SessionClient::new(base);
        alice2.login("audit_alice", "AlicePass!123").await;
        exec_sql(&pool, "UPDATE storages SET naming_rule = '{filename}.{ext}' WHERE prefix = 'local'", &[]).await;
        srv.state.services().unwrap().storage_factory.as_ref().unwrap().invalidate_all();

        let img1 = build_test_png(11, 22, 33);
        let p1_id = Uuid::parse_str(&jstr(&alice2.upload_png("collision.png", (11, 22, 33), &[("visibility", "public")]).await, "/data/id")).unwrap();
        let p2_id = Uuid::parse_str(&jstr(&alice2.upload_png("collision.png", (99, 88, 77), &[("visibility", "public")]).await, "/data/id")).unwrap();
        let k_sql = "SELECT fb.object_key FROM photo_routes pr JOIN file_blobs fb ON fb.id = pr.blob_id WHERE pr.id = $1";
        let (key1, key2): (String, String) = (scalar(&pool, k_sql, &[&p1_id]).await, scalar(&pool, k_sql, &[&p2_id]).await);
        assert_ne!(key1, key2);
        assert_eq!(std::fs::read(srv.data_dir.join("uploads").join(&key1)).unwrap(), img1);

        let used_sql = "SELECT used_capacity FROM users WHERE username = 'audit_alice'";
        let used_before: i64 = scalar(&pool, used_sql, &[]).await;
        exec_sql(&pool, "UPDATE photo_routes SET expires_at = NOW() - INTERVAL '1 hour' WHERE id = $1", &[&p2_id]).await;
        assert!(photos_svc.cleanup_expired_photos(100).await.unwrap() >= 1);
        assert!(scalar::<i64>(&pool, used_sql, &[]).await < used_before);

        // --- S10 + Review Regressions: require_email_verify, allow_register, banned_email_domains, allow_public_explore ---
        settings.set("auth", "banned_email_domains", &vec!["disposable.test"], false).await.unwrap();
        let spam = r#"{"username":"spammer","email":"spam@disposable.test","password":"Password!123"}"#;
        assert_eq!(plain_send(&plain, base, Method::POST, "/api/v1/register", &[], Some(spam)).await.status(), f403);
        settings.set("auth", "banned_email_domains", &Vec::<String>::new(), false).await.unwrap();
        settings.set("auth", "require_email_verify", &true, false).await.unwrap();
        let nover = r#"{"username":"noverifyuser","email":"noverify@example.com","password":"Password!123"}"#;
        assert_eq!(plain_send(&plain, base, Method::POST, "/api/v1/register", &[], Some(nover)).await.status(), StatusCode::UNPROCESSABLE_ENTITY);
        settings.set("auth", "allow_register", &false, false).await.unwrap();
        let okreg = r#"{"username":"newuser","email":"ok@clean.test","password":"Password!123"}"#;
        assert_eq!(plain_send(&plain, base, Method::POST, "/api/v1/register", &[], Some(okreg)).await.status(), f403);
        settings.set("auth", "allow_public_explore", &false, false).await.unwrap();
        let exp_off = plain_send(&plain, base, Method::GET, "/api/v1/explore/photos", &[], None).await;
        assert_eq!(exp_off.status(), f403);
        assert!(exp_off.text().await.unwrap().contains("EXPLORE_DISABLED"));

        // --- CE-A8: Cross-IP per-account lockout enforced on /api/v1/login; retired /api/v2/login & removed /api/v1/tokens return 404 ---
        let bad_login = r#"{"account":"audit_bob","password":"WrongPassword!999"}"#;
        for i in 1..=5u8 {
            let ip = format!("198.51.100.{i}");
            assert_eq!(plain_send(&plain, base, Method::POST, "/api/v1/login", &[("X-Forwarded-For", &ip)], Some(bad_login)).await.status(), StatusCode::UNAUTHORIZED);
        }
        assert_eq!(plain_send(&plain, base, Method::POST, "/api/v1/login", &[("X-Forwarded-For", "198.51.100.99")], Some(bad_login)).await.status(), StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(plain_send(&plain, base, Method::POST, "/api/v1/tokens", &[("X-Forwarded-For", "198.51.100.100")], Some(r#"{"email":"audit_bob","password":"BobNewPass!456"}"#)).await.status(), StatusCode::NOT_FOUND);
        assert_eq!(plain_send(&plain, base, Method::POST, "/api/v2/login", &[("X-Forwarded-For", "198.51.100.101")], Some(bad_login)).await.status(), StatusCode::NOT_FOUND);

        // --- S19: Fail-closed 503 when mandatory handle policy cannot reach media engine ---
        let hdl = json!({
            "category": "handle", "provider": "builtin", "name": "Mandatory Strip EXIF",
            "is_enabled": true, "is_default": true, "options": { "strip_exif": true, "target_format": "webp" }
        });
        admin.post_created("/api/v1/admin/drivers", hdl).await;
        let (fc_st, _) = alice2.upload_multipart("/api/v1/upload", "strip.png", build_test_png(5, 6, 7), &[("visibility", "public")]).await;
        assert_eq!(fc_st, StatusCode::SERVICE_UNAVAILABLE);

        srv.shutdown().await;
    })
    .await;
}

/// Dedicated S06 test: X-Install-Token enforcement for proxied installer calls against live PG19.
#[tokio::test]
async fn security_audit_install_token_gate_s06() {
    with_empty_db("s06inst", |pool, dsn| async move {
        pool.close();
        let parsed = url::Url::parse(&dsn).unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let mut env_cfg =
            EnvConfig::load_from_maps(".env", &Default::default(), &Default::default());
        env_cfg.data_dir = tmp.path().to_string_lossy().into_owned();
        env_cfg.database_url = dsn;
        env_cfg.trusted_proxies = vec!["127.0.0.1/8".into(), "::1/128".into()];

        let state = AppState::new(env_cfg.clone(), None, None, None, None, "0.6.0-test");
        let tok = state.install_token();
        assert!(!tok.is_empty());

        let opts = RouterOptions {
            env_config: Some(env_cfg),
            state: Arc::clone(&state),
        };
        let (base, handle) = spawn_router(new_router(opts)).await;
        let c = plain_client();
        let xff = [("X-Forwarded-For", "203.0.113.55")];

        let st = plain_send(&c, &base, Method::GET, "/install/status", &xff, None).await;
        assert_eq!(st.status(), StatusCode::OK);
        assert!(
            st.text()
                .await
                .unwrap()
                .contains("\"install_token_required\":true")
        );

        let body = json!({
            "host": parsed.host_str().unwrap_or("127.0.0.1"), "port": parsed.port().unwrap_or(5432),
            "user": parsed.username(), "password": parsed.password().unwrap_or(""),
            "database": parsed.path().trim_start_matches('/'), "sslmode": "disable",
        })
        .to_string();

        let no_tok = plain_send(
            &c,
            &base,
            Method::POST,
            "/install/check-db",
            &xff,
            Some(&body),
        )
        .await;
        assert_eq!(no_tok.status(), StatusCode::FORBIDDEN);
        assert!(
            no_tok
                .text()
                .await
                .unwrap()
                .contains("INSTALL_TOKEN_REQUIRED")
        );

        let bad_hdrs = [
            ("X-Forwarded-For", "203.0.113.55"),
            ("X-Install-Token", "wrong-token"),
        ];
        assert_eq!(
            plain_send(
                &c,
                &base,
                Method::POST,
                "/install/check-db",
                &bad_hdrs,
                Some(&body)
            )
            .await
            .status(),
            StatusCode::FORBIDDEN
        );

        let ok_hdrs = [
            ("X-Forwarded-For", "203.0.113.55"),
            ("X-Install-Token", tok.as_str()),
        ];
        let ok_tok = plain_send(
            &c,
            &base,
            Method::POST,
            "/install/check-db",
            &ok_hdrs,
            Some(&body),
        )
        .await;
        assert_eq!(ok_tok.status(), StatusCode::OK);
        assert!(ok_tok.text().await.unwrap().contains("\"supported\":true"));

        handle.abort();
        state.close().await;
    })
    .await;
}
