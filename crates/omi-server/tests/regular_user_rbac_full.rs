mod common;

use common::{
    SessionClient, bearer_status, build_test_png, jstr, plain_client, scalar,
    setup_installed_server, with_temp_db,
};
use omi_core::crypto;
use reqwest::{Method, StatusCode};
use serde_json::json;

#[tokio::test]
async fn regular_user_full_lifecycle_and_vertical_horizontal_anti_escalation_pg19() {
    with_temp_db("user_rbac", |pool, dsn| async move {
        let srv = setup_installed_server(pool.clone(), dsn, None).await;
        let mut admin = SessionClient::new(&srv.base_url);
        admin.login("admin", "AdminPassword!123").await;

        // 0. Dynamic Mail/SMS channel flags in /api/v1/configs + plan + default group password support
        let cfgs0 = admin.get_json("/api/v1/configs").await;
        assert_eq!(cfgs0["data"]["auth"]["mail_enabled"], false);
        assert_eq!(cfgs0["data"]["auth"]["sms_enabled"], false);

        let sms_body = json!({
            "category": "sms", "provider": "aliyun", "name": "Aliyun SMS",
            "is_enabled": true, "is_default": true,
            "options": { "access_key_id": "ak-test", "access_key_secret": "sk-test", "sign_name": "OMI", "template_code": "SMS_001" }
        });
        let sms_id = jstr(&admin.post_created("/api/v1/admin/drivers", sms_body).await, "/data/id");
        let cfgs1 = admin.get_json("/api/v1/configs").await;
        assert_eq!(cfgs1["data"]["auth"]["sms_enabled"], true);
        assert_eq!(cfgs1["data"]["auth"]["mail_enabled"], false);
        admin.del_ok(&format!("/api/v1/admin/drivers/{sms_id}")).await;
        assert_eq!(admin.get_json("/api/v1/configs").await["data"]["auth"]["sms_enabled"], false);

        let plan_body = json!({
            "name": "Pro Storage Pack", "intro": "Extra 5 GB capacity", "type": "capacity",
            "is_enabled": true, "sort_order": 1, "capacity_bytes": 5368709120_i64,
            "prices": [{ "name": "Monthly", "duration_days": 30, "price_cents": 1900, "is_enabled": true }]
        });
        let plan_v = admin.post_created("/api/v1/admin/plans", plan_body).await;
        let (plan_id, price_id) = (jstr(&plan_v, "/data/id"), jstr(&plan_v, "/data/prices/0/id"));

        let def_gid: String = scalar(&pool, "SELECT id::text FROM groups WHERE is_default = true LIMIT 1", &[]).await;
        let def_sid: String = scalar(&pool, "SELECT id::text FROM storages ORDER BY created_at ASC LIMIT 1", &[]).await;
        let grp_body = json!({
            "name": "Default", "is_default": true, "storage_ids": [&def_sid],
            "options": { "max_file_size_bytes": 20971520, "allowed_extensions": ["png", "jpg", "webp"], "allow_album_password": true }
        });
        admin.put_ok(&format!("/api/v1/admin/groups/{def_gid}"), grp_body).await;

        // 1. Regular User A (Alice) & Regular User B (Bob) registration/login + self-escalation check
        let mut alice = SessionClient::new(&srv.base_url);
        alice.register_and_login("alice_user", "alice@example.test", "AlicePass!123").await;
        let mut bob = SessionClient::new(&srv.base_url);
        bob.register_and_login("bob_user", "bob@example.test", "BobPass!123").await;

        let alice_prof = alice.get_json("/api/v1/user/profile").await;
        assert_eq!(alice_prof["data"]["role"], "user");
        let alice_id = jstr(&alice_prof, "/data/id");
        let orig_cap = alice_prof["data"]["base_capacity"].as_i64().unwrap();

        let esc = json!({ "nickname": "Alice Display", "bio": "Photographer", "role": "admin", "base_capacity": 999999999999_i64 });
        alice.post_ok("/api/v1/user/profile", esc).await;
        let alice_prof2 = alice.get_json("/api/v1/user/profile").await;
        assert_eq!(alice_prof2["data"]["nickname"], "Alice Display");
        assert_eq!(alice_prof2["data"]["role"], "user");
        assert_eq!(alice_prof2["data"]["base_capacity"], orig_cap);

        // Alice uploads PUBLIC and PRIVATE photos + per-user precheck privacy
        let pub_id = jstr(&alice.upload_png("alice_pub.png", (12, 34, 56), &[("visibility", "public")]).await, "/data/id");
        let priv_png = build_test_png(99, 88, 77);
        let priv_v = alice.upload_png("alice_priv.png", (99, 88, 77), &[("visibility", "private")]).await;
        let (priv_id, priv_key) = (jstr(&priv_v, "/data/id"), jstr(&priv_v, "/data/short_key"));

        let priv_sha = crypto::sha256_hex(&priv_png);
        let pre_a = json!({ "sha256": priv_sha, "original_name": "dup.png", "size_bytes": priv_png.len() as i64 });
        let pre_b = json!({ "sha256": priv_sha, "original_name": "probe.png", "size_bytes": priv_png.len() as i64 });
        assert_eq!(alice.post_ok("/api/v1/upload/precheck", pre_a).await["data"]["hit"], true);
        assert_eq!(bob.post_ok("/api/v1/upload/precheck", pre_b).await["data"]["hit"], false);

        // Alice updates metadata, tags, and fetches own private photo detail
        alice.put_ok(&format!("/api/v1/user/photos/{pub_id}"), json!({ "title": "Sunset Peak", "description": "Alps" })).await;
        alice.post_ok(&format!("/api/v1/user/photos/{pub_id}/tags"), json!({ "tags": ["nature"] })).await;
        let priv_dto = alice.get_json(&format!("/api/v1/user/photos/{priv_id}")).await;
        let signed = url::Url::parse(&jstr(&priv_dto, "/data/url")).unwrap();
        let signed_path = format!("{}?{}", signed.path(), signed.query().unwrap_or(""));
        assert_eq!(SessionClient::new(&srv.base_url).json(Method::GET, &signed_path, "").await.status(), StatusCode::OK);

        // Alice creates locked private album, share link, explores, orders, tickets, notification, PATs
        let alb_body = json!({ "name": "Alice Secret", "intro": "Private", "is_public": false });
        let alb_id = jstr(&alice.post_created("/api/v1/user/albums", alb_body).await, "/data/id");
        alice.post_ok(&format!("/api/v1/user/albums/{alb_id}/photos"), json!({ "photo_ids": [&priv_id] })).await;
        alice.put_ok(&format!("/api/v1/user/albums/{alb_id}/password"), json!({ "password": "secret123" })).await;

        let sh_v = alice.post_created("/api/v1/user/shares", json!({ "title": "Alice Share", "photo_ids": [&pub_id] })).await;
        let (sh_id, sh_slug) = (jstr(&sh_v, "/data/id"), jstr(&sh_v, "/data/slug"));
        assert_eq!(bob.get_json(&format!("/api/v1/shares/{sh_slug}")).await["data"]["locked"], false);

        assert!(!alice.get_json("/api/v1/explore/photos").await["data"].as_array().unwrap().is_empty());
        assert_eq!(bob.post_ok(&format!("/api/v1/explore/photos/{pub_id}/like"), json!({})).await["data"]["liked"], true);
        bob.post_ok(&format!("/api/v1/explore/photos/{pub_id}/unlike"), json!({})).await;
        bob.post_created(&format!("/api/v1/explore/photos/{pub_id}/report"), json!({ "reason": "public test report" })).await;
        alice.post_created("/api/v1/feedback", json!({ "contact": "alice@example.test", "content": "Love the speed!" })).await;

        assert!(!alice.get_json("/api/v1/plans").await["data"]["plans"].as_array().unwrap().is_empty());
        let ord_body = json!({ "plan_id": plan_id, "plan_price_id": price_id });
        let ord_resp = alice
            .post_idempotent("/api/v1/user/orders", "rbac-order-1", &ord_body)
            .await;
        let (ord_st, ord_txt) = (ord_resp.status(), ord_resp.text().await.unwrap_or_default());
        assert_eq!(ord_st, StatusCode::CREATED, "POST /api/v1/user/orders: {ord_txt}");
        let ord_v: serde_json::Value = serde_json::from_str(&ord_txt).unwrap();
        let tno = jstr(&ord_v, "/data/trade_no");
        assert_eq!(alice.get_json("/api/v1/user/orders").await["data"].as_array().unwrap().len(), 1);

        let tk_body = json!({ "subject": "Need help", "content": "Checking upload limits" });
        let ino = jstr(&alice.post_created("/api/v1/user/tickets", tk_body).await, "/data/issue_no");
        alice.post_ok(&format!("/api/v1/user/tickets/{ino}/reply"), json!({ "content": "Additional info" })).await;

        let notif_sql = "INSERT INTO notifications_hot (user_id, type, data, created_at) \
                         VALUES ($1::text::uuid, 'welcome', '{\"title\":\"Welcome\"}'::jsonb, now()) RETURNING id::text";
        let notif_id: String = scalar(&pool, notif_sql, &[&alice_id]).await;

        let sp_v = alice.post_created("/api/v1/user/tokens", json!({ "name": "readonly", "abilities": ["photos:read"] })).await;
        let (scoped_pat, tok_id) = (jstr(&sp_v, "/data/token"), jstr(&sp_v, "/data/id"));
        let full_pat = jstr(&alice.post_created("/api/v1/user/tokens", json!({ "name": "full", "abilities": ["*"] })).await, "/data/token");

        let pat_http = plain_client();
        for (m, p) in [
            (Method::GET, "/api/v1/profile"),
            (Method::GET, "/api/v1/images"),
            (Method::POST, "/api/v1/tokens"),
            (Method::GET, "/api/v2/user/profile"),
            (Method::POST, "/api/v2/upload"),
        ] {
            assert_eq!(
                bearer_status(&pat_http, &srv.base_url, &full_pat, m, p, None).await,
                StatusCode::NOT_FOUND,
                "removed {p} must return 404"
            );
        }

        // 2. Vertical Privilege Escalation Matrix: Alice (Cookie & PAT) -> Admin
        for path in [
            "/api/v1/admin/dashboard/overview", "/api/v1/admin/users", "/api/v1/admin/groups",
            "/api/v1/admin/storages", "/api/v1/admin/drivers", "/api/v1/admin/photos",
            "/api/v1/admin/albums", "/api/v1/admin/shares", "/api/v1/admin/violations",
            "/api/v1/admin/reports", "/api/v1/admin/plans", "/api/v1/admin/coupons",
            "/api/v1/admin/orders", "/api/v1/admin/tickets", "/api/v1/admin/notices",
            "/api/v1/admin/pages", "/api/v1/admin/feedbacks", "/api/v1/admin/themes",
            "/api/v1/admin/settings", "/api/v1/admin/security/hotlink",
            "/api/v1/admin/tiering/watermarks", "/api/v1/admin/queues/stats",
            "/api/v1/admin/exports", "/api/v1/admin/photo-exports",
        ] {
            assert_eq!(alice.json(Method::GET, path, "").await.status(), StatusCode::FORBIDDEN, "cookie {path}");
            assert_eq!(bearer_status(&pat_http, &srv.base_url, &full_pat, Method::GET, path, None).await, StatusCode::FORBIDDEN, "PAT {path}");
        }
        let hack = json!({ "group": "general", "values": { "title": "Hacked" } });
        alice.req_json(Method::PUT, "/api/v1/admin/settings", Some(hack), StatusCode::FORBIDDEN).await;

        // 3. Horizontal Privilege Escalation (IDOR) Matrix: Bob -> Alice
        let bob_alb = jstr(&bob.post_created("/api/v1/user/albums", json!({ "name": "Bob Album", "is_public": true })).await, "/data/id");
        let (f403, f404) = (StatusCode::FORBIDDEN, StatusCode::NOT_FOUND);
        let idor = [
            (Method::GET, format!("/api/v1/user/photos/{priv_id}"), None, f403),
            (Method::PUT, format!("/api/v1/user/photos/{priv_id}"), Some(json!({ "title": "Pwned", "visibility": "public" })), f403),
            (Method::POST, format!("/api/v1/user/photos/{priv_id}/tags"), Some(json!({ "tags": ["hacked"] })), f403),
            (Method::DELETE, format!("/api/v1/user/photos/{priv_id}"), None, f404),
            (Method::GET, format!("/i/{priv_key}.png"), None, f403),
            (Method::POST, format!("/api/v1/explore/photos/{priv_id}/like"), Some(json!({})), f404),
            (Method::GET, format!("/api/v1/user/albums/{alb_id}"), None, f403),
            (Method::PUT, format!("/api/v1/user/albums/{alb_id}"), Some(json!({ "name": "Stolen", "is_public": true })), f403),
            (Method::DELETE, format!("/api/v1/user/albums/{alb_id}"), None, f403),
            (Method::GET, format!("/api/v1/explore/albums/{alb_id}"), None, f403),
            (Method::POST, format!("/api/v1/explore/albums/{alb_id}/like"), Some(json!({})), f404),
            (Method::POST, format!("/api/v1/explore/albums/{alb_id}/report"), Some(json!({ "reason": "probing" })), f404),
            (Method::PUT, format!("/api/v1/user/albums/{bob_alb}"), Some(json!({ "cover_photo_id": priv_id })), f403),
            (Method::GET, format!("/api/v1/user/shares/{sh_id}"), None, f403),
            (Method::DELETE, format!("/api/v1/user/shares/{sh_id}"), None, f403),
            (Method::GET, format!("/api/v1/user/orders/{tno}"), None, f403),
            (Method::PUT, format!("/api/v1/user/orders/{tno}/cancel"), Some(json!({})), f403),
            (Method::GET, format!("/api/v1/user/tickets/{ino}"), None, f403),
            (Method::POST, format!("/api/v1/user/tickets/{ino}/reply"), Some(json!({ "content": "hijack" })), f403),
            (Method::PUT, format!("/api/v1/user/tickets/{ino}/close"), Some(json!({})), f403),
            (Method::DELETE, format!("/api/v1/user/tokens/{tok_id}"), None, f404),
        ];
        for (m, p, b, st) in idor {
            bob.req_json(m, &p, b, st).await;
        }

        let rep_body = json!({ "reason": "probing private uuid" }).to_string();
        let rep = bob.json(Method::POST, &format!("/api/v1/explore/photos/{priv_id}/report"), &rep_body).await;
        assert_eq!(rep.status(), f404);
        assert!(!rep.text().await.unwrap_or_default().contains(&alice_id));

        assert_eq!(bob.post_ok(&format!("/api/v1/user/albums/{bob_alb}/photos"), json!({ "photo_ids": [&priv_id] })).await["data"]["added"], 0);
        let sh_steal = json!({ "title": "Stolen Share", "photo_ids": [&priv_id] }).to_string();
        assert!(bob.json(Method::POST, "/api/v1/user/shares", &sh_steal).await.status().is_client_error());

        let _ = bob.json(Method::PUT, &format!("/api/v1/user/notifications/{notif_id}/read"), "{}").await;
        assert!(scalar::<bool>(&pool, "SELECT read_at IS NULL FROM notifications_hot WHERE id = $1::text::uuid", &[&notif_id]).await);

        // 4. Scoped PAT & Cookie-Only Boundary Enforcement
        for (tok, m, p, b, st) in [
            (&scoped_pat, Method::GET, "/api/v1/user/photos".into(), None, StatusCode::OK),
            (&scoped_pat, Method::DELETE, format!("/api/v1/user/photos/{pub_id}"), None, f403),
            (&full_pat, Method::GET, "/api/v1/user/tokens".into(), Some("{}"), f403),
            (&full_pat, Method::POST, "/api/v1/user/orders".into(), Some("{}"), f403),
            (&full_pat, Method::PUT, "/api/v1/user/password".into(), Some("{}"), f403),
        ] {
            assert_eq!(bearer_status(&pat_http, &srv.base_url, tok, m, &p, b).await, st, "PAT {p}");
        }

        // Alice finishes her own cleanup & password change immediately revokes old PAT
        for (p, b) in [
            (format!("/api/v1/user/orders/{tno}/cancel"), json!({})),
            (format!("/api/v1/user/tickets/{ino}/close"), json!({})),
            (format!("/api/v1/user/notifications/{notif_id}/read"), json!({})),
            ("/api/v1/user/password".into(), json!({ "old_password": "AlicePass!123", "new_password": "AliceNewPass!456" })),
        ] {
            alice.put_ok(&p, b).await;
        }
        assert_eq!(
            bearer_status(&pat_http, &srv.base_url, &scoped_pat, Method::GET, "/api/v1/user/photos", None).await,
            StatusCode::UNAUTHORIZED
        );

        srv.shutdown().await;
    })
    .await;
}
