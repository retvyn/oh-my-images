#![expect(clippy::unwrap_used)]

mod common;

use std::io::Cursor;
use std::sync::Arc;

use base64::Engine as _;
use common::{
    SessionClient, assert_invariants_ok, build_test_png, exec_sql, insert_driver, jstr,
    plain_client, scalar, setup_installed_server, setup_installed_server_with_engine, with_temp_db,
};
use image::{ImageFormat, Rgba, RgbaImage};
use omi_core::security_kit::{base32_decode, compute_totp_code};
use omi_media::{MediaEngine, MediaEngineConfig};
use reqwest::multipart::{Form, Part};
use reqwest::{Method, StatusCode};
use serde_json::{Value, json};

fn build_patterned_png(variant: u8) -> Vec<u8> {
    let mut img = RgbaImage::new(64, 64);
    for (x, y, px) in img.enumerate_pixels_mut() {
        let v = match variant {
            0 => {
                if ((x / 8) + (y / 8)) % 2 == 0 {
                    240
                } else {
                    15
                }
            }
            1 => {
                if x < 32 {
                    ((y * 4) % 255) as u8
                } else {
                    255u8.saturating_sub(((y * 4) % 255) as u8)
                }
            }
            2 => {
                let dx = x as i32 - 32;
                let dy = y as i32 - 32;
                if dx * dx + dy * dy < 320 { 250 } else { 20 }
            }
            _ => {
                if (x + y * 2) % 16 < 8 {
                    220
                } else {
                    30
                }
            }
        };
        *px = Rgba([v, v.wrapping_add(variant.saturating_mul(40)), 255 - v, 255]);
    }
    let mut buf = Cursor::new(Vec::new());
    img.write_to(&mut buf, ImageFormat::Png).unwrap();
    buf.into_inner()
}

#[tokio::test]
async fn live_pg19_lsky_benchmark_and_appearance_end_to_end() {
    with_temp_db("lsky_e2e", |pool, dsn| async move {
        let srv = setup_installed_server(pool.clone(), dsn, None).await;
        let mut admin = SessionClient::new(&srv.base_url);
        admin.login("admin", "AdminPassword!123").await;

        // 1. Modular Appearance Studio: 5 templates + WCAG contrast gate + draft optimistic lock + publish + revisions
        let tpls = admin.get_json("/api/v1/admin/appearance/templates").await;
        assert_eq!(tpls["data"].as_array().map(Vec::len), Some(5));

        let mut app_cfg = admin.get_json("/api/v1/admin/appearance").await["data"].clone();
        let mut bad_cfg = app_cfg.clone();
        bad_cfg["color_schemes"][0]["background"] = json!("#eeeeee");
        bad_cfg["color_schemes"][0]["text"] = json!("#dddddd");
        admin
            .req_json(
                Method::PUT,
                "/api/v1/admin/appearance",
                Some(bad_cfg),
                StatusCode::UNPROCESSABLE_ENTITY,
            )
            .await;

        app_cfg["typography"]["radius"] = json!("large");
        app_cfg["color_schemes"][0]["accent"] = json!("#0f766e");
        admin.put_ok("/api/v1/admin/appearance", app_cfg).await;
        let pub_app = admin.get_json("/api/v1/appearance").await;
        assert_eq!(pub_app["data"]["typography"]["radius"], "large");
        // Verify /api/v1/configs reflects modular_config synchronously (no 30s SettingsStore cache lag!)
        let cfg_imm = admin.get_json("/api/v1/configs").await;
        assert_eq!(
            cfg_imm["data"]["appearance"]["modular_config"]["derived_schemes"][0]["css_vars"]
                ["--omi-primary-light"],
            "#0f766e"
        );

        let home0 = admin.get_json("/api/v1/admin/layouts/home").await["data"].clone();
        let v0 = home0["draft_version"].as_i64().unwrap_or(1);
        let blocks = json!([
            { "id": "b-1", "type": "notice_banner", "visible": true, "props": { "text": "Live E2E Banner" } }
        ]);
        let saved = admin
            .put_ok(
                "/api/v1/admin/layouts/home",
                json!({ "expected_version": v0, "draft_blocks": blocks }),
            )
            .await;
        let v1 = saved["data"]["draft_version"].as_i64().unwrap();
        assert_eq!(v1, v0 + 1);

        // Stale draft version must fail with 409 Conflict
        admin
            .req_json(
                Method::PUT,
                "/api/v1/admin/layouts/home",
                Some(json!({ "expected_version": v0, "draft_blocks": [] })),
                StatusCode::CONFLICT,
            )
            .await;

        admin
            .post_ok(
                "/api/v1/admin/layouts/home/publish",
                json!({ "note": "v1 launch" }),
            )
            .await;
        let pub_home = admin.get_json("/api/v1/layouts/home").await;
        assert_eq!(
            pub_home["data"]["published_blocks"][0]["props"]["text"],
            "Live E2E Banner"
        );
        let cfg_home = admin.get_json("/api/v1/configs").await;
        assert_eq!(
            cfg_home["data"]["appearance"]["published_home_blocks"][0]["props"]["text"],
            "Live E2E Banner"
        );
        let revs = admin
            .get_json("/api/v1/admin/layouts/home/revisions")
            .await;
        assert!(!revs["data"].as_array().unwrap().is_empty());

        // 2. OpenAPI 3.1.0, retired /api/v2/* & removed Lsky compat routes returning 404, PAT wildcard rejection & MCP 5 tools
        let oa = admin.get_json("/openapi.json").await;
        assert_eq!(oa["openapi"], "3.1.0");
        assert!(oa["paths"]["/mcp"].is_object());
        assert!(oa["paths"]["/api/v1/upload"].is_object());
        assert!(oa["paths"]["/api/v2/upload"].is_null());

        admin
            .req_json(Method::GET, "/api/v1/profile", None, StatusCode::NOT_FOUND)
            .await;
        admin
            .req_json(Method::GET, "/api/v2/configs", None, StatusCode::NOT_FOUND)
            .await;

        admin
            .req_json(
                Method::POST,
                "/api/v1/user/tokens",
                Some(json!({ "name": "bad", "abilities": ["admin:users"] })),
                StatusCode::UNPROCESSABLE_ENTITY,
            )
            .await;

        let tok_res = admin
            .post_created(
                "/api/v1/user/tokens",
                json!({ "name": "mcp-pat", "abilities": ["photos:read", "albums:read"] }),
            )
            .await;
        let pat = jstr(&tok_res, "/data/token");
        let mcp_resp = reqwest::Client::new()
            .post(format!("{}/mcp", srv.base_url))
            .bearer_auth(&pat)
            .json(&json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {} }))
            .send()
            .await
            .expect("mcp request");
        assert_eq!(mcp_resp.status(), StatusCode::OK);
        let mcp_json: Value = mcp_resp.json().await.expect("mcp json");
        assert_eq!(
            mcp_json["result"]["tools"].as_array().map(Vec::len),
            Some(5)
        );

        // 3. Upload + Visual Meta + In-Place Replacement + Recycle Bin restore
        let uploaded = admin.upload_png("bench.png", (30, 120, 210), &[]).await;
        let photo_id = jstr(&uploaded, "/data/id");
        let short_key = jstr(&uploaded, "/data/short_key");

        let meta = admin
            .get_json(&format!("/api/v1/user/photos/{photo_id}/meta"))
            .await;
        assert_eq!(meta["data"]["short_key"], short_key);

        let part = reqwest::multipart::Part::bytes(build_test_png(220, 40, 40))
            .file_name("bench_v2.png")
            .mime_str("image/png")
            .expect("mime");
        let rep_resp = admin
            .client
            .put(format!(
                "{}/api/v1/user/photos/{photo_id}/replacement",
                srv.base_url
            ))
            .header("X-CSRF-Token", &admin.csrf)
            .multipart(reqwest::multipart::Form::new().part("file", part))
            .send()
            .await
            .expect("replace");
        assert_eq!(rep_resp.status(), StatusCode::OK);
        let rep_body: Value = rep_resp.json().await.expect("replace json");
        assert_eq!(rep_body["data"]["photo"]["short_key"], short_key);
        assert_eq!(rep_body["data"]["revision"], 2);
        // `replace_photo` calls `enrich_uploaded_photo` synchronously: assert visual analysis persisted
        // (catches SQL parameter-type regressions like the `$11::bigint` cast bug).
        let meta_after = admin
            .get_json(&format!("/api/v1/user/photos/{photo_id}/meta"))
            .await;
        assert!(
            !meta_after["data"]["dominant_colors"]
                .as_array()
                .unwrap_or(&Vec::new())
                .is_empty(),
            "dominant_colors must be populated by enrich_uploaded_photo: {meta_after}"
        );
        assert!(
            meta_after["data"]["rgb_histogram"].is_object(),
            "rgb_histogram must be populated by enrich_uploaded_photo: {meta_after}"
        );

        // Enable recycle_bin_days on default group -> delete -> trash -> restore
        let grps = admin.get_json("/api/v1/admin/groups").await;
        let gid = jstr(&grps, "/data/0/id");
        let mut gopts = grps["data"][0]["options"].clone();
        gopts["recycle_bin_days"] = json!(7);
        admin
            .put_ok(
                &format!("/api/v1/admin/groups/{gid}"),
                json!({
                    "name": grps["data"][0]["name"],
                    "intro": grps["data"][0]["intro"],
                    "is_default": grps["data"][0]["is_default"],
                    "is_guest": grps["data"][0]["is_guest"],
                    "options": gopts,
                }),
            )
            .await;
        admin
            .del_ok(&format!("/api/v1/user/photos/{photo_id}"))
            .await;
        let trash = admin.get_json("/api/v1/user/trash").await;
        assert_eq!(trash["data"].as_array().map(Vec::len), Some(1));
        admin
            .post_ok("/api/v1/user/trash/restore", json!({ "ids": [photo_id] }))
            .await;
        let trash_after = admin.get_json("/api/v1/user/trash").await;
        assert_eq!(trash_after["data"].as_array().map(Vec::len), Some(0));

        // 4. TOTP setup + verify, Client Config export, User Webhooks + Deliveries, Redeem Code
        let setup = admin
            .post_ok("/api/v1/user/security/totp/start", json!({}))
            .await;
        let secret_b32 = jstr(&setup, "/data/secret");
        let secret_bytes = base32_decode(&secret_b32).expect("b32");
        let step = (chrono::Utc::now().timestamp() / 30) as u64;
        let totp_code = compute_totp_code(&secret_bytes, step).expect("totp");
        let verified = admin
            .post_ok(
                "/api/v1/user/security/totp/verify",
                json!({ "code": totp_code }),
            )
            .await;
        assert_eq!(
            verified["data"]["recovery_codes"].as_array().map(Vec::len),
            Some(10)
        );

        let sharex = admin
            .post_ok("/api/v1/user/client-configs/sharex", json!({}))
            .await;
        assert_eq!(sharex["data"]["client"], "sharex");

        let wh = admin
            .post_created(
                "/api/v1/user/webhooks",
                json!({ "name": "CI Hook", "url": "https://example.com/hook", "events": ["photo.uploaded"] }),
            )
            .await;
        let wh_id = jstr(&wh, "/data/id");
        let delivs = admin
            .get_json(&format!("/api/v1/user/webhooks/{wh_id}/deliveries"))
            .await;
        assert!(delivs["data"].is_array());

        let rc = admin
            .post_created(
                "/api/v1/admin/redeem-codes",
                json!({ "code": "LAUNCH2026", "reward_type": "capacity", "capacity_bytes": 10485760, "max_uses": 1 }),
            )
            .await;
        assert_eq!(rc["data"]["code"], "LAUNCH2026");
        admin
            .post_ok("/api/v1/user/redeem", json!({ "code": "LAUNCH2026" }))
            .await;
        // Second redemption of max_uses=1 code must fail with 409 Conflict
        admin
            .req_json(
                Method::POST,
                "/api/v1/user/redeem",
                Some(json!({ "code": "LAUNCH2026" })),
                StatusCode::CONFLICT,
            )
            .await;
    })
    .await;
}

#[tokio::test]
async fn live_pg19_lsky_security_uploads_compat_and_ops_regression_suite() {
    with_temp_db("lsky_sec_ops", |pool, dsn| async move {
        let srv = setup_installed_server_with_engine(pool.clone(), dsn, |data_dir| {
            Some(Arc::new(MediaEngine::new(MediaEngineConfig {
                allowed_dirs: vec![
                    data_dir.join("tmp"),
                    data_dir.join("cloud_cache"),
                    data_dir.join("uploads"),
                ],
                watermark_allowed_dirs: vec![data_dir.join("watermarks")],
                ..Default::default()
            })))
        })
        .await;
        let svc = srv.state.services().expect("services");

        let mut admin = SessionClient::new(&srv.base_url);
        admin.login("admin", "AdminPassword!123").await;
        let mut alice = SessionClient::new(&srv.base_url);
        alice
            .register_and_login("alice_qa", "alice_qa@example.com", "AlicePass!123")
            .await;
        let alice_id: String = scalar(
            &pool,
            "SELECT id::text FROM users WHERE username = 'alice_qa'",
            &[],
        )
        .await;

        let png_a = build_patterned_png(0);
        let png_b = build_patterned_png(1);
        let png_c = build_patterned_png(2);

        // -----------------------------------------------------------------
        // 1. tus 1.0.0 Resumable Upload: guest-off 401, OPTIONS, POST, HEAD, wrong-offset 409, 2-chunk PATCH
        // -----------------------------------------------------------------
        let anon = plain_client();
        let anon_tus = anon
            .post(format!("{}/api/v1/uploads", srv.base_url))
            .header("Tus-Resumable", "1.0.0")
            .header("Upload-Length", png_a.len().to_string())
            .send()
            .await
            .expect("anon tus");
        assert_eq!(anon_tus.status(), StatusCode::UNAUTHORIZED);

        let opt_resp = admin
            .client
            .request(Method::OPTIONS, format!("{}/api/v1/uploads", srv.base_url))
            .send()
            .await
            .expect("tus options");
        assert_eq!(opt_resp.status(), StatusCode::NO_CONTENT);
        assert_eq!(
            opt_resp
                .headers()
                .get("tus-resumable")
                .and_then(|v| v.to_str().ok()),
            Some("1.0.0")
        );

        let fname_b64 = base64::engine::general_purpose::STANDARD.encode("tus_checker.png");
        let create_resp = admin
            .client
            .post(format!("{}/api/v1/uploads", srv.base_url))
            .header("X-CSRF-Token", &admin.csrf)
            .header("Tus-Resumable", "1.0.0")
            .header("Upload-Length", png_a.len().to_string())
            .header("Upload-Metadata", format!("filename {fname_b64}"))
            .send()
            .await
            .expect("tus create");
        assert_eq!(create_resp.status(), StatusCode::CREATED);
        let tus_loc = create_resp
            .headers()
            .get("location")
            .and_then(|v| v.to_str().ok())
            .expect("tus location")
            .to_string();

        let head_resp = admin
            .client
            .head(format!("{}{}", srv.base_url, tus_loc))
            .header("Tus-Resumable", "1.0.0")
            .send()
            .await
            .expect("tus head");
        assert_eq!(head_resp.status(), StatusCode::OK);
        assert_eq!(
            head_resp
                .headers()
                .get("upload-offset")
                .and_then(|v| v.to_str().ok()),
            Some("0")
        );

        let mid = png_a.len() / 2;
        // Out-of-order offset must return 409 Conflict
        let bad_off = admin
            .client
            .patch(format!("{}{}", srv.base_url, tus_loc))
            .header("X-CSRF-Token", &admin.csrf)
            .header("Tus-Resumable", "1.0.0")
            .header("Upload-Offset", "99")
            .header("Content-Type", "application/offset+octet-stream")
            .body(png_a[..mid].to_vec())
            .send()
            .await
            .expect("tus bad offset");
        assert_eq!(bad_off.status(), StatusCode::CONFLICT);

        // Chunk 1 -> 204 No Content
        let p1 = admin
            .client
            .patch(format!("{}{}", srv.base_url, tus_loc))
            .header("X-CSRF-Token", &admin.csrf)
            .header("Tus-Resumable", "1.0.0")
            .header("Upload-Offset", "0")
            .header("Content-Type", "application/offset+octet-stream")
            .body(png_a[..mid].to_vec())
            .send()
            .await
            .expect("tus patch 1");
        assert_eq!(p1.status(), StatusCode::NO_CONTENT);
        assert_eq!(
            p1.headers()
                .get("upload-offset")
                .and_then(|v| v.to_str().ok()),
            Some(mid.to_string().as_str())
        );

        // Chunk 2 -> 200 OK with finalized photo JSON
        let p2 = admin
            .client
            .patch(format!("{}{}", srv.base_url, tus_loc))
            .header("X-CSRF-Token", &admin.csrf)
            .header("Tus-Resumable", "1.0.0")
            .header("Upload-Offset", mid.to_string())
            .header("Content-Type", "application/offset+octet-stream")
            .body(png_a[mid..].to_vec())
            .send()
            .await
            .expect("tus patch 2");
        assert_eq!(p2.status(), StatusCode::OK);
        let tus_photo: Value = p2.json().await.expect("tus photo json");
        let tus_photo_id = jstr(&tus_photo, "/data/id");

        // -----------------------------------------------------------------
        // 2. Blocked pHash 4-band MIH Enforcement across /upload, tus, and /replacement (POST)
        // -----------------------------------------------------------------
        let ban_res = admin
            .post_created(
                "/api/v1/admin/blocked-hashes",
                json!({ "photo_id": tus_photo_id, "reason": "banned test pattern" }),
            )
            .await;
        let ban_id = jstr(&ban_res, "/data/id");

        // Re-uploading the banned pattern via /api/v1/upload must be rejected
        let (b_st, b_raw) = alice
            .upload_multipart("/api/v1/upload", "banned.png", png_a.clone(), &[])
            .await;
        assert!(
            b_st == StatusCode::FORBIDDEN
                || b_st == StatusCode::UNPROCESSABLE_ENTITY
                || b_st == StatusCode::UNAVAILABLE_FOR_LEGAL_REASONS,
            "expected blocked hash rejection on /upload, got {b_st}: {b_raw}"
        );
        let blocked_v2_body: Value = serde_json::from_str(&b_raw).expect("blocked body");
        assert_eq!(blocked_v2_body["code"], "CONTENT_BLOCKED_HASH");

        // Re-uploading the banned pattern via tus must ALSO be rejected
        let tus_b_create = alice
            .client
            .post(format!("{}/api/v1/uploads", srv.base_url))
            .header("X-CSRF-Token", &alice.csrf)
            .header("Tus-Resumable", "1.0.0")
            .header("Upload-Length", png_a.len().to_string())
            .header("Upload-Metadata", format!("filename {fname_b64}"))
            .send()
            .await
            .expect("alice tus create");
        assert_eq!(tus_b_create.status(), StatusCode::CREATED);
        let tus_b_loc = tus_b_create
            .headers()
            .get("location")
            .and_then(|v| v.to_str().ok())
            .unwrap()
            .to_string();
        let tus_b_patch = alice
            .client
            .patch(format!("{}{}", srv.base_url, tus_b_loc))
            .header("X-CSRF-Token", &alice.csrf)
            .header("Tus-Resumable", "1.0.0")
            .header("Upload-Offset", "0")
            .header("Content-Type", "application/offset+octet-stream")
            .body(png_a.clone())
            .send()
            .await
            .expect("alice tus patch");
        assert!(
            tus_b_patch.status().is_client_error(),
            "expected tus blocked hash rejection, got {}",
            tus_b_patch.status()
        );

        // Upload a clean public photo (png_b) and try replacing it with the banned pattern via POST /replacement
        let (clean_st, clean_raw) = alice
            .upload_multipart(
                "/api/v1/upload",
                "clean_b.png",
                png_b.clone(),
                &[("visibility", "public")],
            )
            .await;
        assert_eq!(clean_st, StatusCode::CREATED, "clean upload: {clean_raw}");
        let clean_json: Value = serde_json::from_str(&clean_raw).expect("clean json");
        let clean_id = jstr(&clean_json, "/data/id");
        let clean_key = jstr(&clean_json, "/data/short_key");

        let bad_rep = alice
            .client
            .post(format!(
                "{}/api/v1/user/photos/{clean_id}/replacement",
                srv.base_url
            ))
            .header("X-CSRF-Token", &alice.csrf)
            .multipart(
                Form::new().part(
                    "file",
                    Part::bytes(png_a.clone())
                        .file_name("banned_rep.png")
                        .mime_str("image/png")
                        .unwrap(),
                ),
            )
            .send()
            .await
            .expect("bad replacement");
        assert!(
            bad_rep.status().is_client_error(),
            "expected replacement blocked hash rejection, got {}",
            bad_rep.status()
        );
        let bad_rep_body: Value = bad_rep.json().await.expect("bad rep json");
        assert_eq!(bad_rep_body["code"], "CONTENT_BLOCKED_HASH");

        // Unban hash cleanly
        admin
            .del_ok(&format!("/api/v1/admin/blocked-hashes/{ban_id}"))
            .await;

        // -----------------------------------------------------------------
        // 3. Duplicate upload handling: on_duplicate=ask (409) & on_duplicate=reuse (200 + reused:true)
        // -----------------------------------------------------------------
        let (dup_ask_st, dup_ask_raw) = alice
            .upload_multipart(
                "/api/v1/upload",
                "clean_b_dup.png",
                png_b.clone(),
                &[("on_duplicate", "ask")],
            )
            .await;
        assert_eq!(dup_ask_st, StatusCode::CONFLICT, "dup ask: {dup_ask_raw}");
        let dup_ask_body: Value = serde_json::from_str(&dup_ask_raw).expect("dup ask");
        assert_eq!(dup_ask_body["code"], "DUPLICATE_PHOTO");
        assert_eq!(dup_ask_body["existing_photo"]["id"], clean_id);

        let dup_reuse = alice
            .client
            .post(format!("{}/api/v1/upload", srv.base_url))
            .header("X-CSRF-Token", &alice.csrf)
            .multipart(
                Form::new()
                    .text("on_duplicate", "reuse")
                    .part(
                        "file",
                        Part::bytes(png_b.clone())
                            .file_name("clean_b_dup.png")
                            .mime_str("image/png")
                            .unwrap(),
                    ),
            )
            .send()
            .await
            .expect("dup reuse");
        assert_eq!(dup_reuse.status(), StatusCode::OK);
        assert_eq!(
            dup_reuse
                .headers()
                .get("x-omi-reused")
                .and_then(|v| v.to_str().ok()),
            Some("true")
        );
        let dup_reuse_body: Value = dup_reuse.json().await.expect("dup reuse");
        assert_eq!(dup_reuse_body["data"]["reused"], true);
        assert_eq!(dup_reuse_body["data"]["id"], clean_id);

        // -----------------------------------------------------------------
        // 4. Multi-volume User Self-Export + Stale Re-download Never Locks Completed Job
        // -----------------------------------------------------------------
        let exp1 = alice.post_created("/api/v1/user/exports", json!({})).await;
        let exp1_id = jstr(&exp1, "/data/id");
        let zip_resp = alice
            .client
            .get(format!(
                "{}/api/v1/user/exports/{exp1_id}/volumes/1",
                srv.base_url
            ))
            .send()
            .await
            .expect("download vol 1");
        assert_eq!(zip_resp.status(), StatusCode::OK);
        let zip_bytes = zip_resp.bytes().await.expect("zip bytes");
        assert!(zip_bytes.starts_with(b"PK"), "expected ZIP magic header");

        let exp1_after = alice
            .get_json(&format!("/api/v1/user/exports/{exp1_id}"))
            .await;
        assert_eq!(exp1_after["data"]["status"], "completed");

        // Force volume 1 stale (expired) and re-download -> must keep job status 'completed'
        let exp1_uuid = uuid::Uuid::parse_str(&exp1_id).unwrap();
        exec_sql(
            &pool,
            "UPDATE user_export_volumes SET expires_at = NOW() - INTERVAL '2 hours' WHERE job_id = $1",
            &[&exp1_uuid],
        )
        .await;
        let zip_resp2 = alice
            .client
            .get(format!(
                "{}/api/v1/user/exports/{exp1_id}/volumes/1",
                srv.base_url
            ))
            .send()
            .await
            .expect("re-download stale vol 1");
        assert_eq!(zip_resp2.status(), StatusCode::OK);
        assert!(zip_resp2.bytes().await.unwrap().starts_with(b"PK"));
        let exp1_stale = alice
            .get_json(&format!("/api/v1/user/exports/{exp1_id}"))
            .await;
        assert_eq!(exp1_stale["data"]["status"], "completed");

        // User must NOT be locked out of starting a new export job
        let exp2 = alice.post_created("/api/v1/user/exports", json!({})).await;
        assert!(!jstr(&exp2, "/data/id").is_empty());

        // -----------------------------------------------------------------
        // 5. Guest Upload + Single-Use Guest Self-Deletion Token
        // -----------------------------------------------------------------
        svc.settings
            .set("auth", "allow_guest_upload", &true, false)
            .await
            .unwrap();
        let guest_up = anon
            .post(format!("{}/api/v1/upload", srv.base_url))
            .multipart(
                Form::new().part(
                    "file",
                    Part::bytes(png_c.clone())
                        .file_name("guest_c.png")
                        .mime_str("image/png")
                        .unwrap(),
                ),
            )
            .send()
            .await
            .expect("guest upload");
        assert_eq!(guest_up.status(), StatusCode::CREATED);
        let del_tok = guest_up
            .headers()
            .get("x-guest-delete-token")
            .and_then(|v| v.to_str().ok())
            .expect("x-guest-delete-token header")
            .to_string();

        let del_info = anon
            .get(format!(
                "{}/api/v1/public/guest-deletions/{del_tok}",
                srv.base_url
            ))
            .send()
            .await
            .expect("guest del info");
        assert_eq!(del_info.status(), StatusCode::OK);

        let del_confirm = anon
            .post(format!(
                "{}/api/v1/public/guest-deletions/{del_tok}",
                srv.base_url
            ))
            .send()
            .await
            .expect("guest del confirm");
        assert_eq!(del_confirm.status(), StatusCode::OK);

        // Second confirm must fail (single-use)
        let del_confirm2 = anon
            .post(format!(
                "{}/api/v1/public/guest-deletions/{del_tok}",
                srv.base_url
            ))
            .send()
            .await
            .expect("guest del confirm 2");
        assert!(
            del_confirm2.status() == StatusCode::NOT_FOUND
                || del_confirm2.status() == StatusCode::GONE,
            "expected 404/410 on reused guest delete token, got {}",
            del_confirm2.status()
        );

        // -----------------------------------------------------------------
        // 6. Admin Impersonation: cookie session acting as target, sensitive ops blocked, cookie-only exit
        // -----------------------------------------------------------------
        let imp_resp = admin
            .client
            .post(format!("{}/api/v1/admin/impersonations", srv.base_url))
            .header("X-CSRF-Token", &admin.csrf)
            .json(&json!({ "target_user_id": alice_id, "reason": "QA check", "ttl_minutes": 15 }))
            .send()
            .await
            .expect("start impersonation");
        assert_eq!(imp_resp.status(), StatusCode::CREATED);
        assert!(
            admin.cookie_value("omi_impersonate").is_some(),
            "omi_impersonate cookie should be set"
        );

        let acting_prof = admin.get_json("/api/v1/user/profile").await;
        assert_eq!(acting_prof["data"]["username"], "alice_qa");

        // Sensitive endpoints must be blocked while impersonating
        admin
            .req_json(
                Method::PUT,
                "/api/v1/user/password",
                Some(json!({ "old_password": "x", "new_password": "NewPassword!999" })),
                StatusCode::FORBIDDEN,
            )
            .await;
        admin
            .req_json(
                Method::POST,
                "/api/v1/user/tokens",
                Some(json!({ "name": "imp-tok", "abilities": ["photos:read"] })),
                StatusCode::FORBIDDEN,
            )
            .await;
        admin
            .req_json(
                Method::POST,
                "/api/v1/user/bind-email",
                Some(json!({ "email": "evil@example.com", "code": "123456" })),
                StatusCode::FORBIDDEN,
            )
            .await;
        admin
            .req_json(
                Method::POST,
                "/api/v1/user/security/totp/start",
                Some(json!({})),
                StatusCode::FORBIDDEN,
            )
            .await;

        // End impersonation using ONLY the cookie (no X-Impersonate-Token header)
        admin
            .post_ok("/api/v1/user/impersonation/end", json!({}))
            .await;
        let back_to_admin = admin.get_json("/api/v1/user/profile").await;
        assert_eq!(back_to_admin["data"]["username"], "admin");

        // -----------------------------------------------------------------
        // 7. Retired /api/v2/* & Non-Existent Lsky Compatibility Routes Return 404 + Migration Importer Source Validation
        // -----------------------------------------------------------------
        let full_tok = alice
            .post_created(
                "/api/v1/user/tokens",
                json!({
                    "name": "full-pat",
                    "abilities": ["profile:read", "photos:read", "photos:upload", "photos:delete"]
                }),
            )
            .await;
        let pat_full = jstr(&full_tok, "/data/token");

        for (method, path) in [
            (Method::GET, "/api/v1/profile"),
            (Method::GET, "/api/v1/images"),
            (Method::GET, "/api/v1/strategies"),
            (Method::GET, "/api/v2/configs"),
            (Method::POST, "/api/v2/upload"),
        ] {
            let resp = anon
                .request(method, format!("{}{path}", srv.base_url))
                .bearer_auth(&pat_full)
                .send()
                .await
                .expect("retired route probe");
            assert_eq!(
                resp.status(),
                StatusCode::NOT_FOUND,
                "{path} must always return 404"
            );
        }

        // Removed enable_lsky_v1_compat setting is never stored or returned by admin settings API
        admin
            .put_ok(
                "/api/v1/admin/settings",
                json!({
                    "group": "control",
                    "values": {
                        "enable_lsky_v1_compat": true,
                        "max_upload_size_bytes": 20_971_520
                    }
                }),
            )
            .await;
        let adm_settings = admin.get_json("/api/v1/admin/settings").await;
        assert!(
            adm_settings["data"]["control"]["enable_lsky_v1_compat"].is_null(),
            "enable_lsky_v1_compat must never be stored or exposed in admin settings"
        );

        // Migration importer rejects removed lsky2 source and accepts chevereto
        admin
            .req_json(
                Method::POST,
                "/api/v1/admin/migration-imports",
                Some(json!({ "source_type": "lsky2", "config": { "items": [] } })),
                StatusCode::UNPROCESSABLE_ENTITY,
            )
            .await;
        admin
            .post_created(
                "/api/v1/admin/migration-imports",
                json!({ "source_type": "chevereto", "config": { "items": [] } }),
            )
            .await;

        // -----------------------------------------------------------------
        // 8. Appearance Security: Public Draft Isolation + Site Asset XSS Defense
        // -----------------------------------------------------------------
        let cur_home = admin.get_json("/api/v1/admin/layouts/home").await["data"].clone();
        let dv = cur_home["draft_version"].as_i64().unwrap_or(1);
        admin
            .put_ok(
                "/api/v1/admin/layouts/home",
                json!({
                    "expected_version": dv,
                    "draft_blocks": [
                        { "id": "secret-1", "type": "notice_banner", "visible": true, "props": { "text": "SECRET UNPUBLISHED DRAFT" } }
                    ]
                }),
            )
            .await;
        let pub_layout = admin.get_json("/api/v1/layouts/home").await;
        assert_eq!(
            pub_layout["data"]["draft_blocks"].as_array().map(Vec::len),
            Some(0),
            "public layout endpoint must never leak unpublished draft_blocks"
        );

        // Uploading .html site asset must be rejected (422)
        let html_up = admin
            .client
            .post(format!("{}/api/v1/admin/site-assets", srv.base_url))
            .header("X-CSRF-Token", &admin.csrf)
            .multipart(
                Form::new()
                    .text("category", "image")
                    .part(
                        "file",
                        Part::bytes(b"<script>alert(1)</script>".to_vec())
                            .file_name("xss.html")
                            .mime_str("text/html")
                            .unwrap(),
                    ),
            )
            .send()
            .await
            .expect("html site asset");
        assert_eq!(html_up.status(), StatusCode::UNPROCESSABLE_ENTITY);

        // Uploading .svg succeeds and serving it includes nosniff + sandbox CSP
        let svg_up = admin
            .client
            .post(format!("{}/api/v1/admin/site-assets", srv.base_url))
            .header("X-CSRF-Token", &admin.csrf)
            .multipart(
                Form::new()
                    .text("category", "image")
                    .part(
                        "file",
                        Part::bytes(
                            b"<svg xmlns='http://www.w3.org/2000/svg' width='16' height='16'></svg>"
                                .to_vec(),
                        )
                        .file_name("logo.svg")
                        .mime_str("image/svg+xml")
                        .unwrap(),
                    ),
            )
            .send()
            .await
            .expect("svg site asset");
        assert_eq!(svg_up.status(), StatusCode::CREATED);
        let svg_json: Value = svg_up.json().await.expect("svg json");
        let svg_url = jstr(&svg_json, "/data/url");
        let svg_get = anon
            .get(format!("{}{}", srv.base_url, svg_url))
            .send()
            .await
            .expect("get svg asset");
        assert_eq!(svg_get.status(), StatusCode::OK);
        assert_eq!(
            svg_get
                .headers()
                .get("x-content-type-options")
                .and_then(|v| v.to_str().ok()),
            Some("nosniff")
        );
        assert!(
            svg_get
                .headers()
                .get("content-security-policy")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
                .contains("sandbox")
        );

        // -----------------------------------------------------------------
        // 9. UserPreferences Roundtrip + Explore Popular Tags under auth_only
        // -----------------------------------------------------------------
        let pref_saved = alice
            .put_ok(
                "/api/v1/user/preferences",
                json!({
                    "default_visibility": "private",
                    "duplicate_strategy": "reuse",
                    "default_copy_format": "markdown",
                    "thumbnail_size": "lg",
                    "gallery_view": "timeline",
                    "copy_templates": [
                        { "name": "Direct", "template": "{{url}}" },
                        { "name": "LegacyAlias", "pattern": "[img]{{url}}[/img]" }
                    ]
                }),
            )
            .await;
        assert_eq!(pref_saved["data"]["default_visibility"], "private");
        assert_eq!(pref_saved["data"]["duplicate_strategy"], "reuse");
        assert_eq!(pref_saved["data"]["copy_templates"][1]["template"], "[img]{{url}}[/img]");

        let pref_read = alice.get_json("/api/v1/user/preferences").await;
        assert_eq!(pref_read["data"]["default_visibility"], "private");
        assert_eq!(pref_read["data"]["duplicate_strategy"], "reuse");

        svc.settings
            .set("auth", "explore_visibility", &"auth_only", false)
            .await
            .unwrap();
        let anon_tags = anon
            .get(format!("{}/api/v1/explore/photos/popular-tags", srv.base_url))
            .send()
            .await
            .expect("anon popular tags");
        assert!(
            anon_tags.status() == StatusCode::UNAUTHORIZED
                || anon_tags.status() == StatusCode::FORBIDDEN,
            "expected anon popular-tags blocked under auth_only, got {}",
            anon_tags.status()
        );
        let auth_tags = alice.get_json("/api/v1/explore/photos/popular-tags").await;
        assert!(auth_tags["data"].is_array());

        // -----------------------------------------------------------------
        // 10. Named Image Preset Delivery works under require_hmac_signature=true & ignores client ?w=
        // -----------------------------------------------------------------
        admin
            .post_created(
                "/api/v1/admin/presets",
                json!({
                    "slug": "card",
                    "name": "Card 32px",
                    "options": { "w": 32, "fmt": "webp", "q": 80 },
                    "is_enabled": true
                }),
            )
            .await;
        let cipher = svc.cipher.as_ref().expect("cipher");
        insert_driver(
            &pool,
            cipher,
            "process",
            "omi_cloud",
            "HMAC Strict Cloud",
            &json!({ "require_hmac_signature": true, "allowed_params": ["w", "h", "fmt", "q", "fit"] }),
            true,
        )
        .await;
        svc.driver_factory.as_ref().unwrap().invalidate_all();

        // Ad-hoc unsigned query transform must be rejected with INVALID_SIGNATURE (403)
        let adhoc = anon
            .get(format!("{}/i/{clean_key}?w=32", srv.base_url))
            .send()
            .await
            .expect("adhoc unsigned");
        assert_eq!(adhoc.status(), StatusCode::FORBIDDEN);
        let adhoc_body: Value = adhoc.json().await.expect("adhoc json");
        assert_eq!(adhoc_body["code"], "INVALID_SIGNATURE");

        // Named preset bypasses HMAC requirement and ignores untrusted ?w=9999
        let preset_resp = anon
            .get(format!("{}/i/{clean_key}/card?w=9999", srv.base_url))
            .send()
            .await
            .expect("named preset");
        let preset_status = preset_resp.status();
        let preset_ct = preset_resp
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);
        let preset_body = preset_resp.bytes().await.expect("preset bytes");
        assert_eq!(
            preset_status,
            StatusCode::OK,
            "named preset failed ({preset_status}): {}",
            String::from_utf8_lossy(&preset_body)
        );
        assert_eq!(preset_ct.as_deref(), Some("image/webp"));
        assert!(
            preset_body.len() > 12 && &preset_body[..4] == b"RIFF" && &preset_body[8..12] == b"WEBP",
            "expected valid WebP binary output"
        );

        // Verify all 24 DB invariants remain 100% clean
        assert_invariants_ok(&pool).await;
    })
    .await;
}

#[tokio::test]
async fn live_pg19_storage_migration_custom_layouts_and_active_authors() {
    with_temp_db("lsky_mig_layouts", |pool, dsn| async move {
        let srv = setup_installed_server_with_engine(pool.clone(), dsn, |data_dir| {
            Some(Arc::new(MediaEngine::new(MediaEngineConfig {
                allowed_dirs: vec![
                    data_dir.join("tmp"),
                    data_dir.join("cloud_cache"),
                    data_dir.join("uploads"),
                ],
                watermark_allowed_dirs: vec![data_dir.join("watermarks")],
                ..Default::default()
            })))
        })
        .await;
        let svc = srv.state.services().expect("services");
        let sf = svc.storage_factory.as_ref().expect("storage_factory");

        let mut admin = SessionClient::new(&srv.base_url);
        admin.login("admin", "AdminPassword!123").await;
        let anon = plain_client();

        // -----------------------------------------------------------------
        // 1. Create source & target local storages (with thumbnail enabled)
        // -----------------------------------------------------------------
        let src_dir = srv.data_dir.join("uploads").join("mig_src");
        let dst_dir = srv.data_dir.join("uploads").join("mig_dst");
        std::fs::create_dir_all(&src_dir).unwrap();
        std::fs::create_dir_all(&dst_dir).unwrap();

        let src_st_res = admin
            .post_created(
                "/api/v1/admin/storages",
                json!({
                    "name": "Migration Source",
                    "prefix": "migsrc",
                    "provider": "local",
                    "enable_thumbnail": true,
                    "is_enabled": true,
                    "options": { "root_dir": src_dir.to_string_lossy(), "url_prefix": "/i" }
                }),
            )
            .await;
        let src_id = jstr(&src_st_res, "/data/id");

        let dst_st_res = admin
            .post_created(
                "/api/v1/admin/storages",
                json!({
                    "name": "Migration Target",
                    "prefix": "migdst",
                    "provider": "local",
                    "enable_thumbnail": true,
                    "is_enabled": true,
                    "options": { "root_dir": dst_dir.to_string_lossy(), "url_prefix": "/i" }
                }),
            )
            .await;
        let dst_id = jstr(&dst_st_res, "/data/id");

        // Bind both storages to default group so uploads can target src_id
        let grps = admin.get_json("/api/v1/admin/groups").await;
        let gid = jstr(&grps, "/data/0/id");
        let mut sids: Vec<String> = grps["data"][0]["storage_ids"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        sids.push(src_id.clone());
        sids.push(dst_id.clone());
        admin
            .put_ok(
                &format!("/api/v1/admin/groups/{gid}"),
                json!({
                    "name": grps["data"][0]["name"],
                    "intro": grps["data"][0]["intro"],
                    "is_default": grps["data"][0]["is_default"],
                    "is_guest": grps["data"][0]["is_guest"],
                    "storage_ids": sids,
                    "options": grps["data"][0]["options"],
                }),
            )
            .await;

        // Upload 2 distinct public photos onto src_id
        let (st1, raw1) = admin
            .upload_multipart(
                "/api/v1/upload",
                "mig_one.png",
                build_patterned_png(0),
                &[("visibility", "public"), ("storage_id", &src_id)],
            )
            .await;
        assert_eq!(st1, StatusCode::CREATED, "upload 1: {raw1}");
        let p1: Value = serde_json::from_str(&raw1).unwrap();
        let key1 = jstr(&p1, "/data/short_key");
        let blob1_id = jstr(&p1, "/data/blob_id");
        let obj1 = jstr(&p1, "/data/object_key");
        let thumb1 = jstr(&p1, "/data/thumb_key");
        assert!(!thumb1.is_empty(), "expected generated thumb_key on blob 1");

        let (st2, raw2) = admin
            .upload_multipart(
                "/api/v1/upload",
                "mig_two.png",
                build_patterned_png(2),
                &[("visibility", "public"), ("storage_id", &src_id)],
            )
            .await;
        assert_eq!(st2, StatusCode::CREATED, "upload 2: {raw2}");
        let p2: Value = serde_json::from_str(&raw2).unwrap();
        let key2 = jstr(&p2, "/data/short_key");
        let blob2_id = jstr(&p2, "/data/blob_id");
        let obj2 = jstr(&p2, "/data/object_key");
        let thumb2 = jstr(&p2, "/data/thumb_key");
        assert!(!thumb2.is_empty(), "expected generated thumb_key on blob 2");

        // Attach a real original_object_key on blob 1 stored on src_drv
        let (src_drv, _) = sf.for_storage_id(&src_id).await.unwrap();
        let (dst_drv, _) = sf.for_storage_id(&dst_id).await.unwrap();
        let orig1_key = format!("originals/{blob1_id}_orig.png");
        let orig1_bytes = build_patterned_png(3);
        src_drv
            .put(&orig1_key, orig1_bytes.clone().into(), "image/png")
            .await
            .unwrap();
        let blob1_uuid = uuid::Uuid::parse_str(&blob1_id).unwrap();
        let blob2_uuid = uuid::Uuid::parse_str(&blob2_id).unwrap();
        exec_sql(
            &pool,
            "UPDATE file_blobs SET original_object_key = $2, original_size_bytes = $3, original_mime_type = 'image/png' WHERE id = $1",
            &[&blob1_uuid, &orig1_key, &(orig1_bytes.len() as i64)],
        )
        .await;

        // Warm delivery cache before migration
        assert_eq!(
            anon.get(format!("{}/i/{key1}", srv.base_url))
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::OK
        );
        assert_eq!(
            anon.get(format!("{}/i/{key2}", srv.base_url))
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::OK
        );

        // -----------------------------------------------------------------
        // 2. Online Storage Migration: batch=1, pause/no-op, resume, complete, delete_source=true
        // -----------------------------------------------------------------
        let mig = admin
            .post_created(
                "/api/v1/admin/storage-migrations",
                json!({
                    "source_storage_id": src_id,
                    "target_storage_id": dst_id,
                    "delete_source": true
                }),
            )
            .await;
        let mig_id = jstr(&mig, "/data/id");
        assert_eq!(mig["data"]["status"], "running");
        assert_eq!(mig["data"]["total_blobs"], 2);
        assert_eq!(mig["data"]["delete_source"], true);

        // Step 1 (batch_size=1): migrates 1st blob
        let s1 = admin
            .post_ok(
                &format!("/api/v1/admin/storage-migrations/{mig_id}/step"),
                json!({ "batch_size": 1 }),
            )
            .await;
        assert_eq!(s1["data"]["status"], "running");
        assert_eq!(s1["data"]["migrated_blobs"], 1);
        assert_eq!(s1["data"]["failed_blobs"], 0);

        // Pause migration and verify step is a strict no-op while paused
        let paused = admin
            .put_ok(
                &format!("/api/v1/admin/storage-migrations/{mig_id}/status"),
                json!({ "status": "paused" }),
            )
            .await;
        assert_eq!(paused["data"]["status"], "paused");

        let noop = admin
            .post_ok(
                &format!("/api/v1/admin/storage-migrations/{mig_id}/step"),
                json!({ "batch_size": 1 }),
            )
            .await;
        assert_eq!(noop["data"]["status"], "paused");
        assert_eq!(noop["data"]["migrated_blobs"], 1);

        // Resume migration and finish remaining blob + completion step
        let resumed = admin
            .put_ok(
                &format!("/api/v1/admin/storage-migrations/{mig_id}/status"),
                json!({ "status": "running" }),
            )
            .await;
        assert_eq!(resumed["data"]["status"], "running");

        let s2 = admin
            .post_ok(
                &format!("/api/v1/admin/storage-migrations/{mig_id}/step"),
                json!({ "batch_size": 1 }),
            )
            .await;
        assert_eq!(s2["data"]["migrated_blobs"], 2);
        assert_eq!(s2["data"]["failed_blobs"], 0);

        let s3 = admin
            .post_ok(
                &format!("/api/v1/admin/storage-migrations/{mig_id}/step"),
                json!({ "batch_size": 1 }),
            )
            .await;
        assert_eq!(s3["data"]["status"], "completed");
        assert_eq!(s3["data"]["migrated_blobs"], 2);

        // Verify DB storage_id & photo_file_changes cleaned states
        let b1_st: String = scalar(
            &pool,
            "SELECT storage_id::text FROM file_blobs WHERE id = $1",
            &[&blob1_uuid],
        )
        .await;
        let b2_st: String = scalar(
            &pool,
            "SELECT storage_id::text FROM file_blobs WHERE id = $1",
            &[&blob2_uuid],
        )
        .await;
        assert_eq!(b1_st, dst_id);
        assert_eq!(b2_st, dst_id);

        let mig_uuid = uuid::Uuid::parse_str(&mig_id).unwrap();
        let cleaned_cnt: i64 = scalar(
            &pool,
            "SELECT COUNT(*) FROM photo_file_changes WHERE migration_id = $1 AND state = 'cleaned'",
            &[&mig_uuid],
        )
        .await;
        assert_eq!(cleaned_cnt, 2);

        // Verify target driver has object_key, thumb_key, AND original_object_key; source has none
        for key in [&obj1, &thumb1, &orig1_key, &obj2, &thumb2] {
            let (ds, _) = dst_drv
                .get(key)
                .await
                .unwrap_or_else(|e| panic!("expected migrated key {key} on dst storage: {e}"));
            let bytes = omi_storage::collect_stream_strict(ds, 32 << 20)
                .await
                .unwrap();
            assert!(!bytes.is_empty(), "migrated key {key} must be non-empty");
            if key == &orig1_key {
                assert_eq!(bytes.as_ref(), orig1_bytes.as_slice());
            }
            assert!(
                src_drv.get(key).await.is_err(),
                "delete_source=true must remove {key} from source storage"
            );
        }

        // Verify HTTP delivery still serves both migrated images and thumbnails after source deletion
        for key in [&key1, &key2] {
            let resp = anon
                .get(format!("{}/i/{key}", srv.base_url))
                .send()
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::OK);
            assert!(!resp.bytes().await.unwrap().is_empty());

            let t_resp = anon
                .get(format!("{}/i/{key}?thumb=1", srv.base_url))
                .send()
                .await
                .unwrap();
            assert_eq!(t_resp.status(), StatusCode::OK);
            assert!(!t_resp.bytes().await.unwrap().is_empty());
        }

        // -----------------------------------------------------------------
        // 3. Published Pricing & Custom Block Layouts + SSR + Active Authors
        // -----------------------------------------------------------------
        let pricing0 = admin.get_json("/api/v1/admin/layouts/pricing").await["data"].clone();
        let pv0 = pricing0["draft_version"].as_i64().unwrap_or(1);
        admin
            .put_ok(
                "/api/v1/admin/layouts/pricing",
                json!({
                    "expected_version": pv0,
                    "seo_title": "Pro Pricing Plans",
                    "draft_blocks": [
                        { "id": "p-hero", "type": "notice_banner", "visible": true, "props": { "text": "Published Pricing Banner" } }
                    ]
                }),
            )
            .await;
        admin
            .post_ok("/api/v1/admin/layouts/pricing/publish", json!({ "note": "pricing v1" }))
            .await;

        // Reserved slug rejected; custom slug created, published, reflected in /configs and SSR /p/:slug
        admin
            .req_json(
                Method::POST,
                "/api/v1/admin/layouts",
                Some(json!({ "slug": "home", "title": "Bad" })),
                StatusCode::UNPROCESSABLE_ENTITY,
            )
            .await;

        let created_custom = admin
            .post_created(
                "/api/v1/admin/layouts",
                json!({ "slug": "launch-promo", "title": "Launch Promo" }),
            )
            .await;
        assert_eq!(created_custom["data"]["page_kind"], "custom");
        let cv0 = created_custom["data"]["draft_version"].as_i64().unwrap_or(1);

        // Duplicate slug rejected with 409
        admin
            .req_json(
                Method::POST,
                "/api/v1/admin/layouts",
                Some(json!({ "slug": "launch-promo", "title": "Dup" })),
                StatusCode::CONFLICT,
            )
            .await;

        admin
            .put_ok(
                "/api/v1/admin/layouts/launch-promo",
                json!({
                    "expected_version": cv0,
                    "seo_title": "Launch Promo Page",
                    "draft_blocks": [
                        { "id": "c-1", "type": "cta_banner", "visible": true, "props": { "title": "Custom Launch CTA", "buttonLabel": "Join", "buttonHref": "/register" } }
                    ]
                }),
            )
            .await;
        admin
            .post_ok(
                "/api/v1/admin/layouts/launch-promo/publish",
                json!({ "note": "custom v1" }),
            )
            .await;

        let cfg_now = admin.get_json("/api/v1/configs").await;
        assert_eq!(
            cfg_now["data"]["appearance"]["published_pricing_blocks"][0]["props"]["text"],
            "Published Pricing Banner"
        );
        let custom_slugs = cfg_now["data"]["appearance"]["published_custom_layout_slugs"]
            .as_array()
            .expect("published_custom_layout_slugs array");
        assert!(custom_slugs.iter().any(|v| v == "launch-promo"));

        // Verify SSR HTML for /pricing and /p/launch-promo embeds published blocks and SEO title
        let pricing_html = anon
            .get(format!("{}/pricing", srv.base_url))
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        assert!(pricing_html.contains("Pro Pricing Plans"));
        assert!(pricing_html.contains("published_pricing_blocks"));
        assert!(pricing_html.contains("Published Pricing Banner"));

        let custom_html = anon
            .get(format!("{}/p/launch-promo", srv.base_url))
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        assert!(custom_html.contains("Launch Promo Page"));
        assert!(custom_html.contains("published_custom_blocks"));
        assert!(custom_html.contains("Custom Launch CTA"));

        // Case-insensitive /p/Launch-Promo and /api/v1/layouts/Launch-Promo resolve identically
        let custom_mixed_html = anon
            .get(format!("{}/p/Launch-Promo", srv.base_url))
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        assert!(custom_mixed_html.contains("Custom Launch CTA"));
        let custom_mixed_api = anon
            .get(format!("{}/api/v1/layouts/Launch-Promo", srv.base_url))
            .send()
            .await
            .unwrap();
        assert_eq!(custom_mixed_api.status(), StatusCode::OK);
        let custom_mixed_json: Value = custom_mixed_api.json().await.unwrap();
        assert_eq!(custom_mixed_json["data"]["slug"], "launch-promo");

        // Unpublished custom layout draft MUST NOT leak SEO in SSR or return 200 on public /layouts/{slug}
        let draft_only = admin
            .post_created(
                "/api/v1/admin/layouts",
                json!({ "slug": "draft-secret", "title": "Secret Draft Title" }),
            )
            .await;
        let dsv0 = draft_only["data"]["draft_version"].as_i64().unwrap_or(1);
        admin
            .put_ok(
                "/api/v1/admin/layouts/draft-secret",
                json!({
                    "expected_version": dsv0,
                    "seo_title": "Secret Draft SEO",
                    "draft_blocks": [
                        { "id": "ds-1", "type": "notice_banner", "visible": true, "props": { "text": "Unpublished" } }
                    ]
                }),
            )
            .await;
        let draft_pub_api = anon
            .get(format!("{}/api/v1/layouts/draft-secret", srv.base_url))
            .send()
            .await
            .unwrap();
        assert_eq!(draft_pub_api.status(), StatusCode::NOT_FOUND);
        let draft_ssr_html = anon
            .get(format!("{}/p/draft-secret", srv.base_url))
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        assert!(
            !draft_ssr_html.contains("Secret Draft SEO")
                && !draft_ssr_html.contains("Secret Draft Title")
                && !draft_ssr_html.contains("published_custom_blocks"),
            "unpublished custom layout must not leak SEO/blocks in SSR HTML"
        );
        admin.del_ok("/api/v1/admin/layouts/draft-secret").await;

        // Clearing published pricing blocks explicitly returns empty array in /api/v1/configs (no stale SSR fallback)
        let pricing_now = admin.get_json("/api/v1/admin/layouts/pricing").await["data"].clone();
        let pv1 = pricing_now["draft_version"].as_i64().unwrap_or(1);
        admin
            .put_ok(
                "/api/v1/admin/layouts/pricing",
                json!({ "expected_version": pv1, "draft_blocks": [] }),
            )
            .await;
        admin
            .post_ok("/api/v1/admin/layouts/pricing/publish", json!({ "note": "clear pricing" }))
            .await;
        let cfg_cleared = admin.get_json("/api/v1/configs").await;
        assert_eq!(
            cfg_cleared["data"]["appearance"]["published_pricing_blocks"],
            json!([])
        );

        // Saving footer_config via { group: "appearance", values: { footer_config } } succeeds without touching modular_config
        admin
            .put_ok(
                "/api/v1/admin/settings",
                json!({
                    "group": "appearance",
                    "values": {
                        "footer_config": {
                            "layout": "columns",
                            "description": "Studio Footer Saved",
                            "columns": [{ "title": "Docs", "links": [{ "label": "Explore", "href": "/explore" }] }],
                            "qr_mode": "auto_site"
                        }
                    }
                }),
            )
            .await;
        let cfg_footer = admin.get_json("/api/v1/configs").await;
        assert_eq!(
            cfg_footer["data"]["appearance"]["footer_config"]["description"],
            "Studio Footer Saved"
        );

        // Built-in layouts cannot be deleted; custom layout deletes cleanly
        admin
            .req_json(
                Method::DELETE,
                "/api/v1/admin/layouts/home",
                None,
                StatusCode::UNPROCESSABLE_ENTITY,
            )
            .await;
        admin
            .del_ok("/api/v1/admin/layouts/launch-promo")
            .await;
        let cfg_after_del = admin.get_json("/api/v1/configs").await;
        assert!(
            !cfg_after_del["data"]["appearance"]["published_custom_layout_slugs"]
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v == "launch-promo")
        );

        // -----------------------------------------------------------------
        // 4. Storage Migration Failure & Rollback Safety (missing sidecar with delete_source=true)
        // -----------------------------------------------------------------
        let (st3, raw3) = admin
            .upload_multipart(
                "/api/v1/upload",
                "mig_fail_sidecar.png",
                build_patterned_png(1),
                &[("visibility", "public"), ("storage_id", &src_id)],
            )
            .await;
        assert_eq!(st3, StatusCode::CREATED, "upload 3: {raw3}");
        let p3: Value = serde_json::from_str(&raw3).unwrap();
        let key3 = jstr(&p3, "/data/short_key");
        let blob3_id = jstr(&p3, "/data/blob_id");
        let obj3 = jstr(&p3, "/data/object_key");
        let thumb3 = jstr(&p3, "/data/thumb_key");
        let blob3_uuid = uuid::Uuid::parse_str(&blob3_id).unwrap();
        // Record a missing original_object_key in DB (not present on src_drv)
        exec_sql(
            &pool,
            "UPDATE file_blobs SET original_object_key = 'originals/missing_sidecar.png', original_mime_type = 'image/png' WHERE id = $1",
            &[&blob3_uuid],
        )
        .await;

        let fail_mig = admin
            .post_created(
                "/api/v1/admin/storage-migrations",
                json!({
                    "source_storage_id": src_id,
                    "target_storage_id": dst_id,
                    "delete_source": true
                }),
            )
            .await;
        let fail_mig_id = jstr(&fail_mig, "/data/id");
        let fm1 = admin
            .post_ok(
                &format!("/api/v1/admin/storage-migrations/{fail_mig_id}/step"),
                json!({ "batch_size": 1 }),
            )
            .await;
        assert_eq!(fm1["data"]["migrated_blobs"], 0);
        assert_eq!(fm1["data"]["failed_blobs"], 1);
        assert!(
            fm1["data"]["error_msg"]
                .as_str()
                .unwrap_or("")
                .contains("missing_sidecar.png"),
            "expected error_msg to record sidecar read failure, got {:?}",
            fm1["data"]["error_msg"]
        );

        let fm2 = admin
            .post_ok(
                &format!("/api/v1/admin/storage-migrations/{fail_mig_id}/step"),
                json!({ "batch_size": 1 }),
            )
            .await;
        assert_eq!(
            fm2["data"]["status"], "failed",
            "migration with failed_blobs > 0 must finalize as 'failed', not 'completed'"
        );

        // DB storage_id stays on src_id, photo_file_changes is rolled_back, dst_drv has NO orphans, src_drv untouched!
        let b3_st: String = scalar(
            &pool,
            "SELECT storage_id::text FROM file_blobs WHERE id = $1",
            &[&blob3_uuid],
        )
        .await;
        assert_eq!(b3_st, src_id, "failed migration must keep blob on source storage");
        let fail_mig_uuid = uuid::Uuid::parse_str(&fail_mig_id).unwrap();
        let rb_cnt: i64 = scalar(
            &pool,
            "SELECT COUNT(*) FROM photo_file_changes WHERE migration_id = $1 AND state = 'rolled_back'",
            &[&fail_mig_uuid],
        )
        .await;
        assert_eq!(rb_cnt, 1);
        assert!(
            dst_drv.get(&obj3).await.is_err(),
            "rolled-back migration must clean up staged object_key on target"
        );
        assert!(
            dst_drv.get(&thumb3).await.is_err(),
            "rolled-back migration must clean up staged thumb_key on target"
        );
        assert!(
            src_drv.get(&obj3).await.is_ok() && src_drv.get(&thumb3).await.is_ok(),
            "rolled-back migration must NOT delete source objects even with delete_source=true"
        );
        assert_eq!(
            anon.get(format!("{}/i/{key3}", srv.base_url))
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::OK
        );

        // Regression: online uploads arriving after create_migration must raise total_blobs so
        // migrated_blobs + failed_blobs <= total_blobs holds and check_invariants stays clean.
        exec_sql(
            &pool,
            "UPDATE file_blobs SET original_object_key = '' WHERE id = $1",
            &[&blob3_uuid],
        )
        .await;
        let online_mig = admin
            .post_created(
                "/api/v1/admin/storage-migrations",
                json!({
                    "source_storage_id": src_id,
                    "target_storage_id": dst_id,
                    "delete_source": false
                }),
            )
            .await;
        let online_mig_id = jstr(&online_mig, "/data/id");
        assert_eq!(online_mig["data"]["total_blobs"], 1);
        let (st4, raw4) = admin
            .upload_multipart(
                "/api/v1/upload",
                "mig4.png",
                build_patterned_png(9),
                &[("visibility", "public"), ("storage_id", &src_id)],
            )
            .await;
        assert_eq!(st4, StatusCode::CREATED, "upload 4: {raw4}");
        let om_step = admin
            .post_ok(
                &format!("/api/v1/admin/storage-migrations/{online_mig_id}/step"),
                json!({ "batch_size": 10 }),
            )
            .await;
        assert_eq!(om_step["data"]["migrated_blobs"], 2);
        assert_eq!(om_step["data"]["total_blobs"], 2);
        let inv = omi_core::db::check_invariants(&pool).await.unwrap();
        assert!(inv.ok, "invariants must stay clean after mid-migration online upload: {inv:?}");

        // Crash recovery regression (matching specs/storage_migration_crash_recovery.tla):
        // 1) Pre-commit crash leaves a stale 'staged' row + orphan dst copy -> reconciled & migrated.
        // 2) Post-commit pre-cleanup crash leaves 'committed' row + leftover src copy -> reconciled & cleaned.
        let (st5, raw5) = admin
            .upload_multipart(
                "/api/v1/upload",
                "mig5.png",
                build_patterned_png(13),
                &[("visibility", "public"), ("storage_id", &src_id)],
            )
            .await;
        assert_eq!(st5, StatusCode::CREATED, "upload 5: {raw5}");
        let p5: Value = serde_json::from_str(&raw5).unwrap();
        let key5 = jstr(&p5, "/data/short_key");
        let blob5_uuid = uuid::Uuid::parse_str(&jstr(&p5, "/data/blob_id")).unwrap();
        let obj5 = jstr(&p5, "/data/object_key");
        let src_uuid = uuid::Uuid::parse_str(&src_id).unwrap();
        let dst_uuid = uuid::Uuid::parse_str(&dst_id).unwrap();

        let crash_mig = admin
            .post_created(
                "/api/v1/admin/storage-migrations",
                json!({
                    "source_storage_id": src_id,
                    "target_storage_id": dst_id,
                    "delete_source": true
                }),
            )
            .await;
        let crash_mig_id = jstr(&crash_mig, "/data/id");
        let crash_mig_uuid = uuid::Uuid::parse_str(&crash_mig_id).unwrap();

        // Simulate Crash Point 1: worker staged & copied to dst, then crashed before DB commit.
        dst_drv
            .put(&obj5, bytes::Bytes::from_static(b"stale-partial"), "image/png")
            .await
            .unwrap();
        exec_sql(
            &pool,
            "INSERT INTO photo_file_changes (blob_id, migration_id, op_type, old_storage_id, old_object_key, new_storage_id, new_object_key, state) VALUES ($1,$2,'migration',$3,$4,$5,$4,'staged')",
            &[&blob5_uuid, &crash_mig_uuid, &src_uuid, &obj5, &dst_uuid],
        )
        .await;

        let cr1 = admin
            .post_ok(
                &format!("/api/v1/admin/storage-migrations/{crash_mig_id}/step"),
                json!({ "batch_size": 5 }),
            )
            .await;
        assert_eq!(cr1["data"]["migrated_blobs"], 1);
        assert_eq!(cr1["data"]["failed_blobs"], 0);
        let rb_stale: i64 = scalar(
            &pool,
            "SELECT COUNT(*) FROM photo_file_changes WHERE migration_id = $1 AND state = 'rolled_back'",
            &[&crash_mig_uuid],
        )
        .await;
        assert_eq!(rb_stale, 1, "stale pre-commit staged row must be rolled back");

        // Simulate Crash Point 2: leftover src object + change row stuck in 'committed' before final step.
        src_drv
            .put(&obj5, bytes::Bytes::from_static(b"leftover-src"), "image/png")
            .await
            .unwrap();
        exec_sql(
            &pool,
            "UPDATE photo_file_changes SET state = 'committed' WHERE migration_id = $1 AND state = 'cleaned'",
            &[&crash_mig_uuid],
        )
        .await;

        // Concurrent step contention: holding `omi:storage_migration:{id}` advisory lock MUST reject
        // a second HTTP step with 409 MIGRATION_IN_PROGRESS instead of racing.
        let lock_key = format!("omi:storage_migration:{crash_mig_id}");
        let contended = omi_core::db::try_with_advisory_lock(&pool, &lock_key, || async {
            let resp = admin
                .req_json(
                    Method::POST,
                    &format!("/api/v1/admin/storage-migrations/{crash_mig_id}/step"),
                    Some(json!({ "batch_size": 5 })),
                    StatusCode::CONFLICT,
                )
                .await;
            Ok(resp)
        })
        .await
        .unwrap()
        .expect("advisory lock must be acquired");
        assert_eq!(contended["code"], "MIGRATION_IN_PROGRESS");

        let cr2 = admin
            .post_ok(
                &format!("/api/v1/admin/storage-migrations/{crash_mig_id}/step"),
                json!({ "batch_size": 5 }),
            )
            .await;
        assert_eq!(cr2["data"]["status"], "completed");

        // Terminal migration must reject invalid status transitions via StorageMigrationStatus FSM.
        let bad_trans = admin
            .req_json(
                Method::PUT,
                &format!("/api/v1/admin/storage-migrations/{crash_mig_id}/status"),
                Some(json!({ "status": "paused" })),
                StatusCode::CONFLICT,
            )
            .await;
        assert_eq!(bad_trans["code"], "MIGRATION_INVALID_TRANSITION");
        let uncleaned_left: i64 = scalar(
            &pool,
            "SELECT COUNT(*) FROM photo_file_changes WHERE migration_id = $1 AND state IN ('staged','committed')",
            &[&crash_mig_uuid],
        )
        .await;
        assert_eq!(uncleaned_left, 0, "terminal migration must leave zero staged/committed rows");
        assert!(
            src_drv.get(&obj5).await.is_err(),
            "post-commit crash reconciliation must delete leftover source copy"
        );
        assert_eq!(
            anon.get(format!("{}/i/{key5}", srv.base_url))
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::OK
        );
        let inv2 = omi_core::db::check_invariants(&pool).await.unwrap();
        assert!(inv2.ok, "invariants must stay clean after crash recovery: {inv2:?}");

        // Active authors endpoint returns real public contributors and respects explore_visibility
        let authors_pub = anon
            .get(format!("{}/api/v1/explore/authors?limit=8", srv.base_url))
            .send()
            .await
            .unwrap();
        assert_eq!(authors_pub.status(), StatusCode::OK);
        let authors_json: Value = authors_pub.json().await.unwrap();
        let author_rows = authors_json["data"].as_array().expect("authors array");
        assert!(
            author_rows
                .iter()
                .any(|a| a["username"] == "admin" && a["photo_count"].as_i64().unwrap_or(0) >= 2),
            "expected admin with >=2 public photos in active authors, got {authors_json}"
        );

        svc.settings
            .set("auth", "explore_visibility", &"auth_only", false)
            .await
            .unwrap();
        let authors_anon_blocked = anon
            .get(format!("{}/api/v1/explore/authors", srv.base_url))
            .send()
            .await
            .unwrap();
        assert!(
            authors_anon_blocked.status() == StatusCode::UNAUTHORIZED
                || authors_anon_blocked.status() == StatusCode::FORBIDDEN
        );
        let authors_authed = admin.get_json("/api/v1/explore/authors").await;
        assert!(!authors_authed["data"].as_array().unwrap().is_empty());

        assert_invariants_ok(&pool).await;
    })
    .await;
}

#[tokio::test]
async fn live_pg19_admin_rbac_enforcement_and_configs_permissions() {
    with_temp_db("rbac_enforcement", |pool, dsn| async move {
        let srv = setup_installed_server(pool.clone(), dsn, None).await;
        let mut super_admin = SessionClient::new(&srv.base_url);
        super_admin.login("admin", "AdminPassword!123").await;

        // 1. Seeded superadmin receives `["*"]` in /api/v1/configs and SSOT theme payload is empty
        let super_cfg = super_admin.get_json("/api/v1/configs").await;
        assert_eq!(
            super_cfg["data"]["user"]["admin_permissions"],
            json!(["*"]),
            "seeded superadmin must receive wildcard admin_permissions"
        );
        assert_eq!(
            super_cfg["data"]["theme"]["payload"],
            json!({}),
            "legacy theme payload must stay empty so modular appearance is SSOT"
        );

        // 2. Roles listing includes assigned_user_count; system roles cannot be modified or deleted
        let roles_resp = super_admin.get_json("/api/v1/admin/roles").await;
        let roles = roles_resp["data"]["roles"].as_array().expect("roles array");
        let super_role = roles
            .iter()
            .find(|r| r["name"] == "super_admin")
            .expect("super_admin role");
        assert!(
            super_role["assigned_user_count"].as_i64().unwrap_or(0) >= 1,
            "seeded admin must be counted in super_admin.assigned_user_count"
        );
        let super_role_id = jstr(super_role, "/id");
        super_admin
            .req_json(
                Method::PUT,
                &format!("/api/v1/admin/roles/{super_role_id}"),
                Some(json!({
                    "name": "hacked_super",
                    "description": "nope",
                    "permissions": ["dashboard:read"]
                })),
                StatusCode::CONFLICT,
            )
            .await;

        // 3. Create & update a custom role
        let created_role = super_admin
            .post_created(
                "/api/v1/admin/roles",
                json!({
                    "name": "photo_reviewer",
                    "description": "Initial reviewer role",
                    "permissions": ["dashboard:read", "photos:read"]
                }),
            )
            .await;
        let reviewer_role_id = jstr(&created_role, "/data/id");
        let updated_role = super_admin
            .put_ok(
                &format!("/api/v1/admin/roles/{reviewer_role_id}"),
                json!({
                    "name": "photo_reviewer",
                    "description": "Reviews photos and violations",
                    "permissions": ["dashboard:read", "photos:read", "violations:manage"]
                }),
            )
            .await;
        assert_eq!(updated_role["data"]["assigned_user_count"], 0);

        // 4. Create a sub-admin user with NO roles assigned yet -> zero permissions, 403 everywhere
        let sub_user = super_admin
            .post_created(
                "/api/v1/admin/users",
                json!({
                    "username": "submod",
                    "email": "submod@example.com",
                    "password": "SubAdminPass!123",
                    "role": "admin",
                    "status": 1
                }),
            )
            .await;
        let sub_uid = jstr(&sub_user, "/data/id");

        let mut sub_admin = SessionClient::new(&srv.base_url);
        sub_admin.login("submod", "SubAdminPass!123").await;

        let empty_cfg = sub_admin.get_json("/api/v1/configs").await;
        assert_eq!(
            empty_cfg["data"]["user"]["admin_permissions"],
            json!([]),
            "unassigned sub-admin must receive empty admin_permissions (no implicit escalation)"
        );
        sub_admin
            .req_json(
                Method::GET,
                "/api/v1/admin/dashboard/overview",
                None,
                StatusCode::FORBIDDEN,
            )
            .await;

        // 5. Assign `photo_reviewer` role to sub-admin and verify GET /users/{id}/roles + assigned_user_count
        super_admin
            .put_ok(
                &format!("/api/v1/admin/users/{sub_uid}/roles"),
                json!({ "role_ids": [reviewer_role_id] }),
            )
            .await;
        let assigned_ids = super_admin
            .get_json(&format!("/api/v1/admin/users/{sub_uid}/roles"))
            .await;
        assert_eq!(assigned_ids["data"], json!([reviewer_role_id]));

        let roles_after = super_admin.get_json("/api/v1/admin/roles").await;
        let reviewer_after = roles_after["data"]["roles"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["id"] == reviewer_role_id)
            .unwrap();
        assert_eq!(reviewer_after["assigned_user_count"], 1);

        // 6. Verify /api/v1/configs returns exact effective permissions for sub-admin
        let sub_cfg = sub_admin.get_json("/api/v1/configs").await;
        let sub_perms: Vec<String> = sub_cfg["data"]["user"]["admin_permissions"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|v| v.as_str().map(str::to_string))
            .collect();
        assert!(sub_perms.contains(&"dashboard:read".to_string()));
        assert!(sub_perms.contains(&"photos:read".to_string()));
        assert!(sub_perms.contains(&"violations:manage".to_string()));
        assert!(!sub_perms.contains(&"*".to_string()));

        // 7. Authorized routes return 200 OK
        sub_admin.get_json("/api/v1/admin/dashboard/overview").await;
        sub_admin.get_json("/api/v1/admin/photos").await;
        sub_admin.get_json("/api/v1/admin/violations").await;

        // 8. Unauthorized routes MUST return 403 ADMIN_PERMISSION_DENIED
        for (method, path, body) in [
            (Method::GET, "/api/v1/admin/users", None),
            (Method::GET, "/api/v1/admin/settings", None),
            (
                Method::PUT,
                "/api/v1/admin/settings",
                Some(json!({ "group": "general", "values": { "site_name": "Hacked" } })),
            ),
            (Method::GET, "/api/v1/admin/roles", None),
            (Method::GET, "/api/v1/admin/orders", None),
            (Method::GET, "/api/v1/admin/storages", None),
            (Method::GET, "/api/v1/admin/schemas/storages", None),
            (
                Method::DELETE,
                "/api/v1/admin/photos",
                Some(json!({ "ids": [] })),
            ),
        ] {
            let err = sub_admin
                .req_json(method, path, body, StatusCode::FORBIDDEN)
                .await;
            assert_eq!(
                err["code"], "ADMIN_PERMISSION_DENIED",
                "expected ADMIN_PERMISSION_DENIED on {path}, got {err}"
            );
        }

        // 9. Assign ops_manager (`appearance:manage`) -> can save appearance settings group, STILL 403 on general settings
        let ops_role = roles_after["data"]["roles"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["name"] == "ops_manager")
            .expect("ops_manager role");
        let ops_role_id = jstr(ops_role, "/id");
        super_admin
            .put_ok(
                &format!("/api/v1/admin/users/{sub_uid}/roles"),
                json!({ "role_ids": [ops_role_id] }),
            )
            .await;
        sub_admin
            .put_ok(
                "/api/v1/admin/settings",
                json!({ "group": "appearance", "values": { "admin_style": "compact" } }),
            )
            .await;
        let denied_general = sub_admin
            .req_json(
                Method::PUT,
                "/api/v1/admin/settings",
                Some(json!({ "group": "general", "values": { "site_name": "Nope" } })),
                StatusCode::FORBIDDEN,
            )
            .await;
        assert_eq!(denied_general["code"], "ADMIN_PERMISSION_DENIED");

        // 10. Cross-resource export exfiltration guard + notifications/saved-views for sub-admin without dashboard:read
        let photos_only_role = super_admin
            .post_created(
                "/api/v1/admin/roles",
                json!({
                    "name": "photos_reader_only",
                    "description": "Only reads photos",
                    "permissions": ["photos:read"]
                }),
            )
            .await;
        let photos_only_id = jstr(&photos_only_role, "/data/id");
        super_admin
            .put_ok(
                &format!("/api/v1/admin/users/{sub_uid}/roles"),
                json!({ "role_ids": [photos_only_id] }),
            )
            .await;

        // Re-login and confirm POST /api/v1/login returns exact admin_permissions immediately
        let login_res = sub_admin
            .req_json(
                Method::POST,
                "/api/v1/login",
                Some(json!({ "account": "submod", "password": "SubAdminPass!123" })),
                StatusCode::OK,
            )
            .await;
        assert_eq!(login_res["data"]["user"]["admin_permissions"], json!(["photos:read"]));

        // Active sub-admin without dashboard:read CAN access own admin notifications & saved-views
        sub_admin.get_json("/api/v1/admin/notifications").await;
        sub_admin.get_json("/api/v1/admin/saved-views?resource=photos").await;

        // Cross-resource export exfiltration MUST be blocked (photos:read CANNOT export users or orders!)
        for forbidden_rt in ["users", "orders", "coupons"] {
            let exfil = sub_admin
                .req_json(
                    Method::POST,
                    "/api/v1/admin/exports",
                    Some(json!({ "resource_type": forbidden_rt, "format": "csv" })),
                    StatusCode::FORBIDDEN,
                )
                .await;
            assert_eq!(
                exfil["code"], "ADMIN_PERMISSION_DENIED",
                "photos:read must NOT be able to export {forbidden_rt}"
            );
        }
        // Exporting permitted resource ("photos") succeeds
        sub_admin
            .post_created(
                "/api/v1/admin/exports",
                json!({ "resource_type": "photos", "format": "csv" }),
            )
            .await;

        // 11. Privilege escalation prevention: sub-admin with roles:manage + users:manage CANNOT
        // mint '*' role, mint unheld permissions, assign super_admin, or modify/delete super_admin
        let super_uid = jstr(&super_cfg, "/data/user/id");
        let delegator_role = super_admin
            .post_created(
                "/api/v1/admin/roles",
                json!({
                    "name": "user_and_role_mgr",
                    "description": "Manages users and roles only",
                    "permissions": ["users:manage", "roles:manage"]
                }),
            )
            .await;
        let delegator_role_id = jstr(&delegator_role, "/data/id");
        super_admin
            .put_ok(
                &format!("/api/v1/admin/users/{sub_uid}/roles"),
                json!({ "role_ids": [delegator_role_id] }),
            )
            .await;

        // Cannot create custom role with wildcard '*'
        let wildcard_err = sub_admin
            .req_json(
                Method::POST,
                "/api/v1/admin/roles",
                Some(json!({ "name": "pwn_star", "permissions": ["*"] })),
                StatusCode::FORBIDDEN,
            )
            .await;
        assert_eq!(wildcard_err["code"], "ADMIN_PERMISSION_DENIED");

        // Cannot create custom role with permissions caller does not hold
        let escalate_perm_err = sub_admin
            .req_json(
                Method::POST,
                "/api/v1/admin/roles",
                Some(json!({ "name": "pwn_settings", "permissions": ["settings:manage"] })),
                StatusCode::FORBIDDEN,
            )
            .await;
        assert_eq!(escalate_perm_err["code"], "ADMIN_PERMISSION_DENIED");

        // Cannot assign super_admin role to self
        let assign_super_err = sub_admin
            .req_json(
                Method::PUT,
                &format!("/api/v1/admin/users/{sub_uid}/roles"),
                Some(json!({ "role_ids": [super_role_id] })),
                StatusCode::FORBIDDEN,
            )
            .await;
        assert_eq!(assign_super_err["code"], "ADMIN_PERMISSION_DENIED");

        // Cannot reset password or freeze a super_admin account
        let hijack_super_err = sub_admin
            .req_json(
                Method::PUT,
                &format!("/api/v1/admin/users/{super_uid}"),
                Some(json!({ "password": "HijackedPassword!123" })),
                StatusCode::FORBIDDEN,
            )
            .await;
        assert_eq!(hijack_super_err["code"], "ADMIN_PERMISSION_DENIED");

        // Last active super_admin cannot remove their own super_admin role (409 LAST_SUPER_ADMIN)
        let last_super_err = super_admin
            .req_json(
                Method::PUT,
                &format!("/api/v1/admin/users/{super_uid}/roles"),
                Some(json!({ "role_ids": [photos_only_id] })),
                StatusCode::CONFLICT,
            )
            .await;
        assert_eq!(last_super_err["code"], "LAST_SUPER_ADMIN");

        // 12. security:manage-only admin can GET/PUT security settings & hotlink, 403 on general settings
        let sec_role = super_admin
            .post_created(
                "/api/v1/admin/roles",
                json!({
                    "name": "security_only",
                    "description": "Security & hotlink only",
                    "permissions": ["security:manage"]
                }),
            )
            .await;
        let sec_role_id = jstr(&sec_role, "/data/id");
        super_admin
            .put_ok(
                &format!("/api/v1/admin/users/{sub_uid}/roles"),
                json!({ "role_ids": [sec_role_id] }),
            )
            .await;
        let sec_settings = sub_admin.get_json("/api/v1/admin/settings").await;
        let sec_map = sec_settings["data"].as_object().expect("settings map");
        assert!(
            !sec_map.contains_key("general") && !sec_map.contains_key("auth"),
            "security:manage-only must not receive non-security setting groups: {sec_settings}"
        );
        sub_admin.get_json("/api/v1/admin/security/hotlink").await;
        sub_admin
            .put_ok(
                "/api/v1/admin/settings",
                json!({ "group": "security", "values": { "rate_limit_per_min": 180 } }),
            )
            .await;
        let sec_denied_gen = sub_admin
            .req_json(
                Method::PUT,
                "/api/v1/admin/settings",
                Some(json!({ "group": "general", "values": { "site_name": "Nope" } })),
                StatusCode::FORBIDDEN,
            )
            .await;
        assert_eq!(sec_denied_gen["code"], "ADMIN_PERMISSION_DENIED");

        // 13. Legacy upgrade scenario: empty user_admin_roles with 2 admins -> assigning role to
        // sub-admin auto-backfills existing superadmin so superadmin is NEVER locked out!
        let c = pool.get().await.unwrap();
        c.execute("DELETE FROM user_admin_roles", &[])
            .await
            .unwrap();
        drop(c);
        super_admin
            .put_ok(
                &format!("/api/v1/admin/users/{sub_uid}/roles"),
                json!({ "role_ids": [photos_only_id] }),
            )
            .await;
        let super_after_legacy = super_admin.get_json("/api/v1/configs").await;
        assert_eq!(
            super_after_legacy["data"]["user"]["admin_permissions"],
            json!(["*"]),
            "existing superadmin must be auto-backfilled and never locked out on first role assignment"
        );
        super_admin.get_json("/api/v1/admin/roles").await;

        assert_invariants_ok(&pool).await;
    })
    .await;
}

#[tokio::test]
async fn review_security_and_consistency_regressions() {
    with_temp_db("review_sec_reg", |pool, dsn| async move {
        let srv = setup_installed_server_with_engine(pool.clone(), dsn, |data_dir| {
            Some(Arc::new(MediaEngine::new(MediaEngineConfig {
                allowed_dirs: vec![
                    data_dir.join("tmp"),
                    data_dir.join("cloud_cache"),
                    data_dir.join("uploads"),
                ],
                ..MediaEngineConfig::default()
            })))
        })
        .await;
        let anon = plain_client();

        let mut admin = SessionClient::new(&srv.base_url);
        admin.login("admin", "AdminPassword!123").await;

        // Seed alice, bob, and a scoped ops_manager sub-admin
        let alice_u = admin
            .post_created(
                "/api/v1/admin/users",
                json!({
                    "username": "alice_reg",
                    "email": "alice_reg@example.com",
                    "password": "UserPass123!",
                    "role": "user",
                    "status": 1
                }),
            )
            .await;
        let alice_id = jstr(&alice_u, "/data/id");

        let bob_u = admin
            .post_created(
                "/api/v1/admin/users",
                json!({
                    "username": "bob_reg",
                    "email": "bob_reg@example.com",
                    "password": "UserPass123!",
                    "role": "user",
                    "status": 1
                }),
            )
            .await;
        let _bob_id = jstr(&bob_u, "/data/id");

        let ops_u = admin
            .post_created(
                "/api/v1/admin/users",
                json!({
                    "username": "ops_reg",
                    "email": "ops_reg@example.com",
                    "password": "OpsPass123!",
                    "role": "admin",
                    "status": 1
                }),
            )
            .await;
        let ops_id = jstr(&ops_u, "/data/id");

        let roles = admin.get_json("/api/v1/admin/roles").await;
        let ops_role_id = roles["data"]["roles"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["name"] == "ops_manager")
            .expect("ops_manager role")["id"]
            .as_str()
            .unwrap()
            .to_string();
        admin
            .put_ok(
                &format!("/api/v1/admin/users/{ops_id}/roles"),
                json!({ "role_ids": [ops_role_id] }),
            )
            .await;

        let mut alice = SessionClient::new(&srv.base_url);
        alice.login("alice_reg", "UserPass123!").await;
        let mut bob = SessionClient::new(&srv.base_url);
        bob.login("bob_reg", "UserPass123!").await;
        let mut ops = SessionClient::new(&srv.base_url);
        ops.login("ops_reg", "OpsPass123!").await;

        // 1. Scoped sub-admin (ops_manager) cannot bypass RBAC via /api/v1/user/* or /i/*
        let png0 = build_patterned_png(0);
        let png1 = build_patterned_png(1);
        let png2 = build_patterned_png(2);
        let png3 = build_patterned_png(3);

        let (up_st, up_raw) = alice
            .upload_multipart(
                "/api/v1/upload",
                "alice_secret.png",
                png0.clone(),
                &[("visibility", "private")],
            )
            .await;
        assert_eq!(up_st, StatusCode::CREATED, "alice upload: {up_raw}");
        let up_j: Value = serde_json::from_str(&up_raw).unwrap();
        let alice_pid = jstr(&up_j, "/data/id");
        let alice_sk = jstr(&up_j, "/data/short_key");

        let alice_alb = alice
            .post_created(
                "/api/v1/user/albums",
                json!({ "name": "Alice Secret", "is_public": false }),
            )
            .await;
        let alice_alb_id = jstr(&alice_alb, "/data/id");
        let bob_alb = bob
            .post_created(
                "/api/v1/user/albums",
                json!({ "name": "Bob Private", "is_public": false }),
            )
            .await;
        let bob_alb_id = jstr(&bob_alb, "/data/id");

        let alice_tkt = alice
            .post_created(
                "/api/v1/user/tickets",
                json!({ "subject": "Secret Ticket", "content": "Private info" }),
            )
            .await;
        let alice_tkt_no = jstr(&alice_tkt, "/data/issue_no");

        // ops_manager lacks photos:read, albums:read, tickets:manage -> must be denied!
        ops.req_json(
            Method::GET,
            &format!("/api/v1/user/photos/{alice_pid}"),
            None,
            StatusCode::FORBIDDEN,
        )
        .await;
        let ops_priv_img = ops
            .client
            .get(format!("{}/i/{alice_sk}", srv.base_url))
            .send()
            .await
            .unwrap();
        assert_eq!(ops_priv_img.status(), StatusCode::FORBIDDEN);
        ops.req_json(
            Method::GET,
            &format!("/api/v1/user/albums/{alice_alb_id}"),
            None,
            StatusCode::FORBIDDEN,
        )
        .await;
        ops.req_json(
            Method::GET,
            &format!("/api/v1/user/tickets/{alice_tkt_no}"),
            None,
            StatusCode::FORBIDDEN,
        )
        .await;

        // Super-admin CAN still inspect alice's private photo
        admin
            .get_json(&format!("/api/v1/user/photos/{alice_pid}"))
            .await;

        // 2. TOTP start while already enabled must return 409 (never silently disable 2FA)
        let setup = alice
            .post_ok("/api/v1/user/security/totp/start", json!({}))
            .await;
        let sec_b32 = jstr(&setup, "/data/secret");
        let sec_bytes = base32_decode(&sec_b32).unwrap();
        let now_ts = chrono::Utc::now().timestamp();
        let code = compute_totp_code(&sec_bytes, (now_ts as u64) / 30).unwrap();
        alice
            .post_ok("/api/v1/user/security/totp/verify", json!({ "code": code }))
            .await;

        let re_start = alice
            .req_json(
                Method::POST,
                "/api/v1/user/security/totp/start",
                Some(json!({})),
                StatusCode::CONFLICT,
            )
            .await;
        assert_eq!(re_start["code"], "TOTP_ALREADY_ENABLED");
        let totp_st = alice.get_json("/api/v1/user/security/totp").await;
        assert_eq!(totp_st["data"]["enabled"], true);

        // TOTP login lockout after repeated wrong TOTP codes
        let mut locked_totp = false;
        for _ in 0..8 {
            let r = anon
                .post(format!("{}/api/v1/login", srv.base_url))
                .json(&json!({
                    "account": "alice_reg",
                    "password": "UserPass123!",
                    "totp_code": "000000"
                }))
                .send()
                .await
                .unwrap();
            if r.status() == StatusCode::TOO_MANY_REQUESTS {
                locked_totp = true;
                break;
            }
            assert_eq!(r.status(), StatusCode::UNAUTHORIZED);
        }
        assert!(locked_totp, "TOTP login brute-force must trigger 429 lockout");

        // 3. Concurrent replace_photo preserves ALL 29 DB integrity invariants
        let payloads = [png1.clone(), png2.clone(), png3.clone(), png0.clone()];
        let futs = payloads.into_iter().enumerate().map(|(idx, data)| {
            let cli = alice.client.clone();
            let url = format!("{}/api/v1/user/photos/{alice_pid}/replacement", srv.base_url);
            let csrf = alice.csrf.clone();
            async move {
                cli.put(url)
                    .header("X-CSRF-Token", csrf)
                    .multipart(
                        Form::new().part(
                            "file",
                            Part::bytes(data)
                                .file_name(format!("rep_{idx}.png"))
                                .mime_str("image/png")
                                .unwrap(),
                        ),
                    )
                    .send()
                    .await
                    .unwrap()
                    .status()
            }
        });
        let statuses = futures_util::future::join_all(futs).await;
        assert!(statuses.iter().all(|s| *s == StatusCode::OK));
        assert_invariants_ok(&pool).await;

        // 4. Smart Album accepts smart_rules alias (tags + mime_prefix) and GET /user/albums/{id} evaluates it
        alice
            .post_ok(
                &format!("/api/v1/user/photos/{alice_pid}/tags"),
                json!({ "tags": ["smarttag"] }),
            )
            .await;
        let smart = alice
            .post_created(
                "/api/v1/user/albums/smart",
                json!({
                    "name": "Smart Tagged PNGs",
                    "intro": "Auto matched",
                    "is_public": false,
                    "smart_rules": { "tags": ["smarttag"], "mime_prefix": "image/png" }
                }),
            )
            .await;
        let smart_id = jstr(&smart, "/data/id");
        let smart_detail = alice
            .get_json(&format!("/api/v1/user/albums/{smart_id}"))
            .await;
        let smart_photos = smart_detail["data"]["photos"].as_array().unwrap();
        assert_eq!(smart_photos.len(), 1);
        assert_eq!(smart_photos[0]["id"], alice_pid);
        assert!(
            smart_photos[0]["url"]
                .as_str()
                .unwrap()
                .contains("/i/private/"),
            "private photo inside smart album must receive signed /i/private/ URL"
        );

        // 5. Recycle Bin: trashed preview returns 200 for owner / 403 for non-owner, and restore enforces quota!
        let groups_res = admin.get_json("/api/v1/admin/groups").await;
        let mut def_group = groups_res["data"]
            .as_array()
            .unwrap()
            .iter()
            .find(|g| g["is_default"] == true)
            .cloned()
            .expect("default group");
        let default_gid = def_group["id"].as_str().unwrap().to_string();
        def_group["options"]["recycle_bin_days"] = json!(7);
        admin
            .put_ok(&format!("/api/v1/admin/groups/{default_gid}"), def_group)
            .await;
        let del_res = alice.del_ok(&format!("/api/v1/user/photos/{alice_pid}")).await;
        assert_eq!(del_res["data"]["trashed"], true);

        let trash_prev_ok = alice
            .client
            .get(format!(
                "{}/api/v1/user/trash/{alice_pid}/preview",
                srv.base_url
            ))
            .send()
            .await
            .unwrap();
        assert_eq!(trash_prev_ok.status(), StatusCode::OK);
        assert!(
            trash_prev_ok
                .headers()
                .get("content-type")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
                .starts_with("image/")
        );

        let trash_prev_bob = bob
            .client
            .get(format!(
                "{}/api/v1/user/trash/{alice_pid}/preview",
                srv.base_url
            ))
            .send()
            .await
            .unwrap();
        assert_eq!(trash_prev_bob.status(), StatusCode::FORBIDDEN);

        // Shrink alice's base_capacity below photo size -> restore must fail with QUOTA_EXCEEDED
        let alice_uuid = uuid::Uuid::parse_str(&alice_id).unwrap();
        exec_sql(
            &pool,
            "UPDATE users SET base_capacity = 10 WHERE id = $1",
            &[&alice_uuid],
        )
        .await;
        let restore_err = alice
            .req_json(
                Method::POST,
                "/api/v1/user/trash/restore",
                Some(json!({ "ids": [alice_pid] })),
                StatusCode::FORBIDDEN,
            )
            .await;
        assert_eq!(restore_err["code"], "QUOTA_EXCEEDED");

        // Restore capacity -> restore succeeds
        exec_sql(
            &pool,
            "UPDATE users SET base_capacity = 104857600 WHERE id = $1",
            &[&alice_uuid],
        )
        .await;
        alice
            .post_ok("/api/v1/user/trash/restore", json!({ "ids": [alice_pid] }))
            .await;

        // 6. MCP upload_photo enforces blocked_hashes
        let (ban_up_st, ban_up_raw) = alice
            .upload_multipart(
                "/api/v1/upload",
                "ban_target.png",
                png0.clone(),
                &[("visibility", "public")],
            )
            .await;
        assert_eq!(ban_up_st, StatusCode::CREATED, "ban target upload: {ban_up_raw}");
        let ban_target_id = jstr(&serde_json::from_str::<Value>(&ban_up_raw).unwrap(), "/data/id");
        let ban = admin
            .post_created(
                "/api/v1/admin/blocked-hashes",
                json!({ "photo_id": ban_target_id, "reason": "mcp-ban" }),
            )
            .await;
        let ban_id = jstr(&ban, "/data/id");
        let bob_pat_res = bob
            .post_created(
                "/api/v1/user/tokens",
                json!({ "name": "mcp-pat", "abilities": ["photos:upload", "photos:read"] }),
            )
            .await;
        let bob_pat = jstr(&bob_pat_res, "/data/token");
        let b64_img = base64::engine::general_purpose::STANDARD.encode(&png0);
        let mcp_res: Value = anon
            .post(format!("{}/mcp", srv.base_url))
            .bearer_auth(&bob_pat)
            .json(&json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/call",
                "params": {
                    "name": "upload_photo",
                    "arguments": { "base64_data": b64_img, "filename": "banned.png" }
                }
            }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(
            mcp_res["result"]["isError"], true,
            "MCP upload_photo must reject blocked_hashes: {mcp_res}"
        );
        admin
            .del_ok(&format!("/api/v1/admin/blocked-hashes/{ban_id}"))
            .await;

        // 7. update_preferences rejects cross-user default_album_id & unknown default_storage_id (never 500)
        alice
            .req_json(
                Method::PUT,
                "/api/v1/user/preferences",
                Some(json!({ "default_album_id": bob_alb_id })),
                StatusCode::UNPROCESSABLE_ENTITY,
            )
            .await;
        alice
            .req_json(
                Method::PUT,
                "/api/v1/user/preferences",
                Some(json!({ "default_storage_id": "00000000-0000-0000-0000-000000000001" })),
                StatusCode::UNPROCESSABLE_ENTITY,
            )
            .await;

        // 8. Flameshot injection rejected, storage_domains rejects javascript:, duplicates return 409 (not 500)
        alice
            .req_json(
                Method::POST,
                "/api/v1/user/client-configs/flameshot?storage_id=bad\";echo+PWNED;%23",
                Some(json!({})),
                StatusCode::UNPROCESSABLE_ENTITY,
            )
            .await;
        let st_list = admin.get_json("/api/v1/admin/storages").await;
        let sid = st_list["data"][0]["id"].as_str().unwrap().to_string();
        admin
            .req_json(
                Method::POST,
                "/api/v1/admin/storage-domains",
                Some(json!({
                    "storage_id": sid,
                    "domain": "javascript:alert(1)",
                    "access_mode": "direct"
                })),
                StatusCode::UNPROCESSABLE_ENTITY,
            )
            .await;
        admin
            .post_created(
                "/api/v1/admin/presets",
                json!({ "slug": "dup_preset", "name": "P1", "options": { "w": 800 } }),
            )
            .await;
        admin
            .req_json(
                Method::POST,
                "/api/v1/admin/presets",
                Some(json!({ "slug": "dup_preset", "name": "P2", "options": { "w": 600 } })),
                StatusCode::CONFLICT,
            )
            .await;
        admin
            .post_created(
                "/api/v1/admin/redeem-codes",
                json!({ "code": "DUPCODE1", "reward_type": "capacity", "capacity_bytes": 1024, "max_uses": 1 }),
            )
            .await;
        admin
            .req_json(
                Method::POST,
                "/api/v1/admin/redeem-codes",
                Some(json!({ "code": "DUPCODE1", "reward_type": "capacity", "capacity_bytes": 1024, "max_uses": 1 })),
                StatusCode::CONFLICT,
            )
            .await;
        admin
            .post_created(
                "/api/v1/admin/roles",
                json!({ "name": "dup_role_reg", "permissions": ["dashboard:read"] }),
            )
            .await;
        admin
            .req_json(
                Method::POST,
                "/api/v1/admin/roles",
                Some(json!({ "name": "dup_role_reg", "permissions": ["dashboard:read"] })),
                StatusCode::CONFLICT,
            )
            .await;

        // 9. TUS create with unknown storage_id returns 404 (not 500)
        let bad_sid_b64 = base64::engine::general_purpose::STANDARD
            .encode("00000000-0000-0000-0000-000000000001");
        let tus_bad = alice
            .client
            .post(format!("{}/api/v1/uploads", srv.base_url))
            .header("X-CSRF-Token", &alice.csrf)
            .header("Tus-Resumable", "1.0.0")
            .header("Upload-Length", "100")
            .header("Upload-Metadata", format!("storage_id {bad_sid_b64}"))
            .send()
            .await
            .unwrap();
        assert_eq!(tus_bad.status(), StatusCode::NOT_FOUND);

        // 10. Passkey registration rejects malformed public key (422)
        let pk_ch = bob
            .post_ok("/api/v1/user/security/passkeys/register/start", json!({}))
            .await;
        let pk_cid = jstr(&pk_ch, "/data/challenge_id");
        bob.req_json(
            Method::POST,
            "/api/v1/user/security/passkeys/register/finish",
            Some(json!({
                "challenge_id": pk_cid,
                "name": "BadKey",
                "credential_id": "cred_bad_1",
                "public_key": "bm90LWEta2V5"
            })),
            StatusCode::UNPROCESSABLE_ENTITY,
        )
        .await;

        assert_invariants_ok(&pool).await;
    })
    .await;
}
