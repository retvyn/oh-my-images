mod common;

use common::{
    SessionClient, build_test_png, jstr, plain_client, plain_send, scalar, setup_installed_server,
    with_temp_db,
};
use omi_core::crypto;
use reqwest::{Method, StatusCode, header};
use serde_json::{Value, json};

async fn put_settings(admin: &SessionClient, group: &str, values: Value) {
    let body = json!({ "group": group, "values": values });
    admin.put_ok("/api/v2/admin/settings", body).await;
}

#[tokio::test]
async fn all_six_admin_settings_tabs_persist_and_enforce_runtime_behavior() {
    with_temp_db("admin_settings", |pool, dsn| async move {
        let srv = setup_installed_server(pool.clone(), dsn, None).await;
        let mut admin = SessionClient::new(&srv.base_url);
        admin.login("admin", "AdminPassword!123").await;

        // 1. Tab 1: general — site metadata & guest upload toggle
        put_settings(
            &admin,
            "general",
            json!({
                "site_name": "Aurora Gallery", "title": "Aurora Gallery",
                "subtitle": "Fast Rust Image Host", "site_url": "https://img.aurora.test",
                "url": "https://img.aurora.test", "logo": "https://img.aurora.test/brand.png",
                "description": "Cloud-native image hosting powered by Rust",
                "icp": "ICP-2026-8888", "allow_guest_upload": true
            }),
        )
        .await;
        let cfgs = admin.get_json("/api/v2/configs").await;
        for (ptr, want) in [
            ("/data/site/title", json!("Aurora Gallery")),
            ("/data/site/subtitle", json!("Fast Rust Image Host")),
            ("/data/site/description", json!("Cloud-native image hosting powered by Rust")),
            ("/data/site/logo", json!("https://img.aurora.test/brand.png")),
            ("/data/site/icp", json!("ICP-2026-8888")),
            ("/data/auth/allow_guest_upload", json!(true)),
        ] {
            assert_eq!(cfgs.pointer(ptr), Some(&want), "{ptr}");
        }

        let guest = SessionClient::new(&srv.base_url);
        guest.upload_png("guest1.png", (10, 20, 30), &[]).await;
        put_settings(&admin, "general", json!({ "allow_guest_upload": false })).await;
        let (st, _) = guest.upload_multipart("/api/v2/upload", "g2.png", build_test_png(11, 21, 31), &[]).await;
        assert_eq!(st, StatusCode::UNAUTHORIZED);

        // 2. Tab 2: appearance — admin_style, default_color_mode, footer_text
        put_settings(
            &admin,
            "appearance",
            json!({ "admin_style": "compact", "default_color_mode": "light", "footer_text": "Powered by OMI Lakehouse" }),
        )
        .await;
        let cfgs = admin.get_json("/api/v2/configs").await;
        for (k, want) in [
            ("admin_style", "compact"),
            ("default_color_mode", "light"),
            ("footer_text", "Powered by OMI Lakehouse"),
        ] {
            assert_eq!(cfgs["data"]["appearance"][k], want);
        }

        // 3. Tab 3: auth — banned_email_domains, allow_register, session_ttl_hours
        put_settings(
            &admin,
            "auth",
            json!({
                "allow_register": true, "require_email_verify": false, "require_sms_verify": false,
                "captcha_enabled": false, "session_ttl_hours": 24, "banned_email_domains": ["blocked.test"]
            }),
        )
        .await;

        let mut ttl_client = SessionClient::new(&srv.base_url);
        ttl_client.fetch_csrf().await;
        let login_body = json!({ "account": "admin", "password": "AdminPassword!123" }).to_string();
        let login_resp = ttl_client.json(Method::POST, "/api/v2/login", &login_body).await;
        assert_eq!(login_resp.status(), StatusCode::OK);
        let has_ttl = login_resp
            .headers()
            .get_all(header::SET_COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .any(|c| c.contains("omi_session=") && c.contains("Max-Age=86400"));
        assert!(has_ttl, "expected omi_session Max-Age=86400");

        let mut reg = SessionClient::new(&srv.base_url);
        reg.fetch_csrf().await;
        let ban_body = json!({ "username": "banned_u", "email": "user@blocked.test", "password": "ValidPassword!123" }).to_string();
        assert!(reg.json(Method::POST, "/api/v2/register", &ban_body).await.status().is_client_error());

        // 4. Tab 4: control — default_group_id, default_capacity_bytes, limits
        let sid_sql = "SELECT id::text FROM storages ORDER BY created_at ASC LIMIT 1";
        let default_storage_id: String = scalar(&pool, sid_sql, &[]).await;
        let grp_body = json!({
            "name": "Custom Control Group", "is_default": false, "is_guest": false,
            "storage_ids": [&default_storage_id],
            "options": { "max_file_size_bytes": 10485760, "allowed_extensions": ["png", "jpg", "webp"] }
        });
        let custom_gid = jstr(&admin.post_created("/api/v2/admin/groups", grp_body).await, "/data/id");

        let custom_cap: i64 = 256 * 1024 * 1024;
        put_settings(
            &admin,
            "control",
            json!({
                "default_group_id": custom_gid, "default_capacity_bytes": custom_cap,
                "max_upload_size_bytes": 10485760
            }),
        )
        .await;

        let mut new_user = SessionClient::new(&srv.base_url);
        new_user.register_and_login("ctrl_user", "ctrl_user@allowed.test", "StrongPass!123").await;
        assert_eq!(new_user.get_json("/api/v2/user/profile").await["data"]["base_capacity"], custom_cap);
        let ug_sql = "SELECT ug.group_id::text FROM user_groups ug JOIN users u ON u.id = ug.user_id WHERE u.username = 'ctrl_user' LIMIT 1";
        assert_eq!(scalar::<String>(&pool, ug_sql, &[]).await, custom_gid);

        let photo_id = jstr(&new_user.upload_png("priv.png", (40, 80, 120), &[("visibility", "private")]).await, "/data/id");
        new_user
            .req_json(Method::POST, &format!("/api/v2/user/photos/{photo_id}/private-url"), Some(json!({})), StatusCode::NOT_FOUND)
            .await;

        put_settings(&admin, "control", json!({ "max_upload_size_bytes": 64 })).await;
        let (st, _) = new_user.upload_multipart("/api/v2/upload", "big.png", build_test_png(1, 2, 3), &[]).await;
        assert_eq!(st, StatusCode::PAYLOAD_TOO_LARGE);

        put_settings(&admin, "control", json!({ "max_upload_size_bytes": 10485760, "max_image_pixels": 100 })).await;
        let (st, _) = new_user.upload_multipart("/api/v2/upload", "wide.png", build_test_png(4, 5, 6), &[]).await;
        assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
        put_settings(&admin, "control", json!({ "max_image_pixels": 100000000 })).await;

        put_settings(&admin, "auth", json!({ "allow_register": false })).await;
        let late = json!({ "username": "late_u", "email": "late_u@allowed.test", "password": "ValidPassword!123" });
        reg.req_json(Method::POST, "/api/v2/register", Some(late), StatusCode::FORBIDDEN).await;

        // 5. Tab 5: storage — default_storage_id & dedup_enabled
        let st2_dir = srv.data_dir.join("uploads").join("storage2");
        std::fs::create_dir_all(&st2_dir).unwrap();
        let st2_body = json!({
            "name": "Secondary Local", "prefix": "st2", "provider": "local",
            "is_enabled": true, "options": { "root_dir": st2_dir.to_string_lossy(), "url_prefix": "/i" }
        });
        let st2_id = jstr(&admin.post_created("/api/v2/admin/storages", st2_body).await, "/data/id");
        let bind_body = json!({
            "name": "Custom Control Group", "storage_ids": [&default_storage_id, &st2_id],
            "options": { "max_file_size_bytes": 10485760, "allowed_extensions": ["png", "jpg", "webp"] }
        });
        admin.put_ok(&format!("/api/v2/admin/groups/{custom_gid}"), bind_body).await;
        put_settings(&admin, "storage", json!({ "default_storage_id": st2_id, "dedup_enabled": false })).await;

        let pub_png = build_test_png(77, 88, 99);
        let pub_sha = crypto::sha256_hex(&pub_png);
        let st2_photo = new_user.upload_png("to_st2.png", (77, 88, 99), &[("visibility", "public")]).await;
        assert_eq!(st2_photo["data"]["storage_id"], st2_id);
        let short_key = jstr(&st2_photo, "/data/short_key");

        let pre_body = json!({ "sha256": pub_sha, "original_name": "dup.png", "size_bytes": pub_png.len() as i64 });
        assert_eq!(new_user.post_ok("/api/v2/upload/precheck", pre_body.clone()).await["data"]["hit"], false);
        put_settings(&admin, "storage", json!({ "dedup_enabled": true })).await;
        assert_eq!(new_user.post_ok("/api/v2/upload/precheck", pre_body).await["data"]["hit"], true);

        // 6. Tab 6: security — hotlink whitelist + rate_limit_per_min
        let rule = json!({ "list_type": "whitelist", "domain": "cdn.allowed.test", "note": "Allowed CDN", "enabled": true });
        admin.post_created("/api/v2/admin/security/hotlink/rules", rule).await;
        put_settings(&admin, "security", json!({ "hotlink_mode": "whitelist", "allow_empty_referer": false, "rate_limit_per_min": 10 })).await;
        admin.put_ok("/api/v2/admin/security/hotlink/config", json!({ "mode": "whitelist", "allow_empty_referer": false })).await;

        let raw = plain_client();
        let img_path = format!("/i/{short_key}.png");
        for hdrs in [
            &[("X-Forwarded-For", "198.51.100.1")][..],
            &[("X-Forwarded-For", "198.51.100.2"), ("Referer", "https://evil.test/page")][..],
        ] {
            let st = plain_send(&raw, &srv.base_url, Method::GET, &img_path, hdrs, None).await.status();
            assert_eq!(st, StatusCode::FORBIDDEN);
        }
        let ok_hdrs = [("X-Forwarded-For", "203.0.113.42"), ("Referer", "https://cdn.allowed.test/gallery")];
        for i in 0..10 {
            let st = plain_send(&raw, &srv.base_url, Method::GET, &img_path, &ok_hdrs, None).await.status();
            assert_eq!(st, StatusCode::OK, "request #{i}");
        }
        let st_rl = plain_send(&raw, &srv.base_url, Method::GET, &img_path, &ok_hdrs, None).await.status();
        assert_eq!(st_rl, StatusCode::TOO_MANY_REQUESTS);

        // Verify GET /api/v2/admin/settings returns all 6 grouped buckets intact
        let all = admin.get_json("/api/v2/admin/settings").await;
        for (ptr, want) in [
            ("/data/general/title", json!("Aurora Gallery")),
            ("/data/appearance/admin_style", json!("compact")),
            ("/data/auth/session_ttl_hours", json!(24)),
            ("/data/control/default_capacity_bytes", json!(custom_cap)),
            ("/data/storage/default_storage_id", json!(st2_id)),
            ("/data/security/rate_limit_per_min", json!(10)),
        ] {
            assert_eq!(all.pointer(ptr), Some(&want), "{ptr}");
        }

        srv.shutdown().await;
    })
    .await;
}
