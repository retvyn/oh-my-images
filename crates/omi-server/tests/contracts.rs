#![expect(clippy::unwrap_used)]

mod common;

use std::path::PathBuf;

use chrono::{TimeZone, Utc};
use omi_core::config::EnvConfig;
use omi_core::model::{
    Album, AlbumDetailResult, PayInitResult, PhotoDTO, PhotoLinks, PublicUserSummary, Share,
    ShareViewResult,
};
use omi_server::{AppState, RouterOptions, new_router};
use serde::Serialize;
use serde_json::{Value, json};

fn fixture_path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../testdata/contracts/api")
        .join(name)
}

fn load_fixture_json(name: &str) -> Value {
    let raw = std::fs::read_to_string(fixture_path(name))
        .unwrap_or_else(|e| panic!("read fixture {name}: {e}"));
    serde_json::from_str(&raw).unwrap_or_else(|e| panic!("parse fixture {name}: {e}"))
}

fn assert_matches_golden<T: Serialize>(name: &str, payload: &T, check_pretty: bool) {
    let raw = std::fs::read_to_string(fixture_path(name))
        .unwrap_or_else(|e| panic!("read fixture {name}: {e}"));
    let want: Value =
        serde_json::from_str(&raw).unwrap_or_else(|e| panic!("parse fixture {name}: {e}"));
    let got = serde_json::to_value(payload).unwrap_or_else(|e| panic!("serialize {name}: {e}"));
    assert_eq!(
        got, want,
        "contract fixture {name} drifted from Rust DTO/schema"
    );
    if check_pretty {
        let got_pretty = serde_json::to_string_pretty(payload).unwrap();
        let want_pretty = raw
            .trim()
            .replace("\\u003c", "<")
            .replace("\\u003e", ">")
            .replace("\\u0026", "&");
        assert_eq!(
            got_pretty.trim(),
            want_pretty,
            "exact JSON field order mismatch for {name}"
        );
    }
}

#[test]
fn api_contract_fixtures_match_rust_dtos_and_schemas() {
    let fixed_time = Utc.with_ymd_and_hms(2026, 12, 11, 10, 0, 0).unwrap();
    let (cover_id, uid) = (
        "22222222-2222-2222-2222-222222222222".to_string(),
        "33333333-3333-3333-3333-333333333333".to_string(),
    );

    let hot_photo = PhotoDTO {
        id: "11111111-1111-1111-1111-111111111111".into(), short_key: "ab12Cd34Ef".into(),
        blob_id: "bbbbbbbb-bbbb-bbbb-bbbb-bbbbbbbbbbbb".into(), storage_id: "cccccccc-cccc-cccc-cccc-cccccccccccc".into(),
        user_id: Some(uid.clone()), group_id: "dddddddd-dddd-dddd-dddd-dddddddddddd".into(),
        original_name: "mountain.jpg".into(), title: "Mountain Sunrise".into(), description: "Golden hour ridge".into(),
        ai_description: "Alpine peak illuminated at sunrise".into(), visibility: "public".into(), scan_status: "passed".into(),
        detail_tier: "hot".into(), object_key: "2026/12/ab12Cd34Ef.jpg".into(), thumb_key: "thumbs/2026/12/ab12Cd34Ef.webp".into(),
        size_bytes: 245760, width: 1920, height: 1080, mime_type: "image/jpeg".into(), ext: "jpg".into(),
        sha256: "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855".into(),
        md5: "d41d8cd98f00b204e9800998ecf8427e".into(), thumbhash: "IQgGHRIId4iId3d4eHh4eHh4hw==".into(),
        phash: Some(1234567890), raw_exif: Some(json!({"Make": "Fujifilm", "Model": "X-T5"})),
        tags: vec!["landscape".into(), "sunrise".into()],
        url: "https://img.example.com/i/ab12Cd34Ef".into(), thumbnail_url: "https://img.example.com/i/ab12Cd34Ef?w=360".into(),
        links: PhotoLinks {
            url: "https://img.example.com/i/ab12Cd34Ef".into(), thumbnail_url: "https://img.example.com/i/ab12Cd34Ef?w=360".into(),
            markdown: "![mountain.jpg](https://img.example.com/i/ab12Cd34Ef)".into(),
            markdown_with_link: "[![mountain.jpg](https://img.example.com/i/ab12Cd34Ef)](https://img.example.com/i/ab12Cd34Ef)".into(),
            html: r#"<img src="https://img.example.com/i/ab12Cd34Ef" alt="mountain.jpg" />"#.into(),
            bbcode: "[img]https://img.example.com/i/ab12Cd34Ef[/img]".into(),
        },
        expires_at: None, created_at: fixed_time,
    };
    let mut cold_photo = hot_photo.clone();
    (cold_photo.id, cold_photo.short_key, cold_photo.detail_tier) = (
        "22222222-2222-2222-2222-222222222222".into(),
        "zz98Yx76Wv".into(),
        "cold".into(),
    );

    let owner = PublicUserSummary {
        id: uid.clone(),
        username: "alice".into(),
        nickname: "Alice".into(),
        avatar_key: "avatars/alice.png".into(),
        avatar_url: "https://img.example.com/i/avatars/alice.png".into(),
    };
    let album = Album {
        id: "aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa".into(),
        user_id: uid.clone(),
        username: "alice".into(),
        name: "Editorial Film".into(),
        intro: "Curated 35mm scans".into(),
        cover_photo_id: Some(cover_id),
        cover_url: "https://img.example.com/i/ab12Cd34Ef?w=480".into(),
        cover_thumbhash: String::new(),
        is_public: true,
        has_password: true,
        photo_count: 2,
        likes_count: 12,
        liked: false,
        owner: Some(owner.clone()),
        owner_username: "alice".into(),
        created_at: fixed_time,
        updated_at: fixed_time,
    };
    let share = Share {
        id: "eeeeeeee-eeee-eeee-eeee-eeeeeeeeeeee".into(),
        slug: "editorial-2026".into(),
        user_id: uid,
        username: "alice".into(),
        title: "Editorial Press Kit".into(),
        has_password: true,
        expires_at: None,
        views: 42,
        likes_count: 5,
        liked: true,
        photo_ids: vec![hot_photo.id.clone()],
        album_ids: vec![album.id.clone()],
        photo_count: 1,
        album_count: 1,
        share_url: "https://img.example.com/s/editorial-2026".into(),
        owner: Some(owner),
        owner_username: "alice".into(),
        created_at: fixed_time,
    };

    let album_locked = AlbumDetailResult {
        locked: true,
        album: Some(album.clone()),
        photos: vec![],
        total: 2,
        likes_count: 12,
        liked: false,
    };
    let album_unlocked = AlbumDetailResult {
        locked: false,
        album: Some(album.clone()),
        photos: vec![hot_photo.clone(), cold_photo.clone()],
        total: 2,
        likes_count: 12,
        liked: true,
    };
    let share_locked = ShareViewResult {
        locked: true,
        share: Some(share.clone()),
        photos: vec![],
        albums: vec![],
        total: 1,
        likes_count: 5,
        liked: false,
    };
    let share_unlocked = ShareViewResult {
        locked: false,
        share: Some(share),
        photos: vec![hot_photo.clone()],
        albums: vec![album],
        total: 1,
        likes_count: 5,
        liked: true,
    };
    let pay_inits = vec![
        PayInitResult::paid("PAY-20261211-0001", "balance", fixed_time),
        PayInitResult::redirect(
            "PAY-20261211-0002",
            "epay",
            "https://pay.example.com/checkout/redirect",
            fixed_time,
        ),
        PayInitResult::qr_code(
            "PAY-20261211-0003",
            "wechatpay",
            "weixin://wxpay/bizpayurl?pr=demo123",
            "https://pay.example.com/qr/demo123",
            fixed_time,
        ),
        PayInitResult::form_html(
            "PAY-20261211-0004",
            "alipay",
            r#"<form action="https://openapi.alipay.com/gateway.do" method="POST"></form>"#,
            fixed_time,
        ),
    ];

    for r in [
        album_locked.validate_invariants(),
        album_unlocked.validate_invariants(),
        share_locked.validate_invariants(),
        share_unlocked.validate_invariants(),
    ] {
        r.unwrap();
    }
    for p in &pay_inits {
        p.validate_invariants().unwrap();
    }

    assert_matches_golden("photo_dto.json", &vec![hot_photo, cold_photo], true);
    assert_matches_golden("album_detail_locked.json", &album_locked, true);
    assert_matches_golden("album_detail_unlocked.json", &album_unlocked, true);
    assert_matches_golden("share_visitor_locked.json", &share_locked, true);
    assert_matches_golden("share_visitor_unlocked.json", &share_unlocked, true);
    assert_matches_golden("pay_init.json", &pay_inits, true);
    assert_matches_golden(
        "driver_schemas.json",
        &omi_drivers::registry::driver_schemas(),
        false,
    );
    assert_matches_golden("storage_schemas.json", &omi_storage::list_schemas(), false);
    assert_matches_golden(
        "admin_permissions.json",
        &omi_svc_admin::ADMIN_PERMISSION_CATALOG,
        true,
    );
}

#[tokio::test]
async fn live_http_schema_endpoints_match_contract_fixtures() {
    let tmp = tempfile::tempdir().unwrap();
    let mut env_cfg = EnvConfig::load_from_maps(".env", &Default::default(), &Default::default());
    env_cfg.data_dir = tmp.path().to_string_lossy().into_owned();
    let state = AppState::new(env_cfg.clone(), None, None, None, None, "contract-test");
    let (base_url, handle) = common::spawn_router(new_router(RouterOptions {
        env_config: Some(env_cfg),
        state,
    }))
    .await;
    omi_core::crypto::install_default_tls_provider();
    let client = reqwest::Client::new();

    for (path, expected_data) in [
        (
            "/api/v1/admin/schemas/storages",
            load_fixture_json("storage_schemas.json"),
        ),
        (
            "/api/v1/admin/schemas/drivers",
            load_fixture_json("driver_schemas.json"),
        ),
        (
            "/api/v1/admin/schemas/drivers?category=payment",
            load_fixture_json("driver_schemas.json")["payment"].clone(),
        ),
    ] {
        let resp = client
            .get(format!("{base_url}{path}"))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), reqwest::StatusCode::OK, "GET {path}");
        let val: Value = resp.json().await.unwrap();
        assert_eq!(
            (&val["status"], &val["data"]),
            (&json!("success"), &expected_data)
        );
    }
    assert_eq!(
        client
            .get(format!(
                "{base_url}/api/v1/admin/schemas/drivers?category=nonexistent"
            ))
            .send()
            .await
            .unwrap()
            .status(),
        reqwest::StatusCode::NOT_FOUND
    );

    // CORS preflight must advertise Idempotency-Key for cross-origin browser retries.
    let cors_resp = client
        .request(
            reqwest::Method::OPTIONS,
            format!("{base_url}/api/v1/orders"),
        )
        .header("Origin", "https://example.com")
        .header("Access-Control-Request-Method", "POST")
        .header(
            "Access-Control-Request-Headers",
            "idempotency-key, content-type",
        )
        .send()
        .await
        .unwrap();
    let allow_hdrs = cors_resp
        .headers()
        .get("access-control-allow-headers")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();
    assert!(
        allow_hdrs.contains("idempotency-key"),
        "CORS allow_headers must include Idempotency-Key, got: {allow_hdrs:?}"
    );

    // Pure-Rust QR PNG endpoint (200 + ETag + 304 + 400).
    let qr_resp = client
        .get(format!(
            "{base_url}/api/v1/visuals/qr.png?text=https%3A%2F%2Fomi.dev"
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(qr_resp.status(), reqwest::StatusCode::OK);
    assert_eq!(
        qr_resp
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok()),
        Some("image/png")
    );
    let qr_etag = qr_resp
        .headers()
        .get("etag")
        .and_then(|v| v.to_str().ok())
        .expect("qr etag")
        .to_string();
    let qr_bytes = qr_resp.bytes().await.unwrap();
    assert!(qr_bytes.starts_with(b"\x89PNG\r\n\x1a\n"));
    let qr_304 = client
        .get(format!(
            "{base_url}/api/v1/visuals/qr.png?text=https%3A%2F%2Fomi.dev"
        ))
        .header("If-None-Match", &qr_etag)
        .send()
        .await
        .unwrap();
    assert_eq!(qr_304.status(), reqwest::StatusCode::NOT_MODIFIED);

    assert_eq!(
        client
            .get(format!("{base_url}/api/v1/visuals/qr.png?text="))
            .send()
            .await
            .unwrap()
            .status(),
        reqwest::StatusCode::BAD_REQUEST
    );

    handle.abort();
}

#[test]
fn workspace_crate_boundaries_and_migrations_registry_are_enforced() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap();
    let output = std::process::Command::new(env!("CARGO"))
        .args([
            "metadata",
            "--format-version",
            "1",
            "--no-deps",
            "--offline",
        ])
        .current_dir(&root)
        .output()
        .expect("run cargo metadata");
    assert!(
        output.status.success(),
        "cargo metadata failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let meta: Value = serde_json::from_slice(&output.stdout).expect("parse cargo metadata JSON");
    let packages = meta["packages"]
        .as_array()
        .expect("cargo metadata packages array");
    let pkg_deps = |name: &str| {
        packages
            .iter()
            .find(|p| p["name"].as_str() == Some(name))
            .unwrap()["dependencies"]
            .as_array()
            .unwrap()
    };

    for dep in pkg_deps("omi-media") {
        let dn = dep["name"].as_str().unwrap_or("");
        assert!(
            !matches!(
                dn,
                "tokio-postgres"
                    | "deadpool-postgres"
                    | "omi-core"
                    | "omi-storage"
                    | "omi-drivers"
                    | "reqwest"
            ),
            "omi-media must not depend on {dn}"
        );
    }
    for dep in pkg_deps("omi-storage")
        .iter()
        .filter(|d| d["kind"].is_null())
    {
        let dn = dep["name"].as_str().unwrap_or("");
        assert!(
            !matches!(
                dn,
                "tokio-postgres"
                    | "deadpool-postgres"
                    | "omi-core"
                    | "omi-drivers"
                    | "omi-media"
                    | "omi-svc-media"
                    | "omi-svc-admin"
                    | "omi-server"
            ),
            "omi-storage must not depend on {dn}"
        );
    }
    for dep in pkg_deps("omi-drivers")
        .iter()
        .filter(|d| d["kind"].is_null())
    {
        let dn = dep["name"].as_str().unwrap_or("");
        assert!(
            !matches!(
                dn,
                "tokio-postgres"
                    | "deadpool-postgres"
                    | "omi-core"
                    | "omi-storage"
                    | "omi-media"
                    | "omi-svc-media"
                    | "omi-svc-admin"
                    | "omi-server"
            ),
            "omi-drivers must not depend on {dn}"
        );
    }
    for dep in pkg_deps("omi-svc-media")
        .iter()
        .filter(|d| d["kind"].is_null())
    {
        let dn = dep["name"].as_str().unwrap_or("");
        assert!(
            !matches!(dn, "image" | "omi-svc-admin" | "omi-server" | "axum"),
            "omi-svc-media must not have runtime dep {dn}"
        );
    }
    for dep in pkg_deps("omi-svc-admin")
        .iter()
        .filter(|d| d["kind"].is_null())
    {
        let dn = dep["name"].as_str().unwrap_or("");
        assert!(
            !matches!(dn, "image" | "omi-server" | "axum"),
            "omi-svc-admin must not have runtime dep {dn}"
        );
    }
    for dep in pkg_deps("omi-server")
        .iter()
        .filter(|d| d["kind"].is_null())
    {
        let dn = dep["name"].as_str().unwrap_or("");
        assert!(
            !matches!(dn, "tokio-postgres" | "deadpool-postgres"),
            "omi-server must not directly depend on {dn}"
        );
    }
    for dep in pkg_deps("oh-my-images")
        .iter()
        .filter(|d| d["kind"].is_null())
    {
        let dn = dep["name"].as_str().unwrap_or("");
        assert!(
            !matches!(dn, "tokio-postgres" | "deadpool-postgres"),
            "oh-my-images must not directly depend on {dn}"
        );
    }
    for dep in pkg_deps("omi-net") {
        let dn = dep["name"].as_str().unwrap_or("");
        assert!(
            !dn.starts_with("omi-")
                && !matches!(
                    dn,
                    "tokio-postgres"
                        | "deadpool-postgres"
                        | "postgres"
                        | "deadpool"
                        | "sqlx"
                        | "diesel"
                        | "rusqlite"
                ),
            "omi-net must not depend on workspace or db crate {dn}"
        );
    }
    for dep in pkg_deps("omi-core").iter().filter(|d| d["kind"].is_null()) {
        let dn = dep["name"].as_str().unwrap_or("");
        assert!(
            dn != "reqwest"
                && !matches!(
                    dn,
                    "omi-storage" | "omi-drivers" | "omi-media" | "omi-net" | "omi-server"
                )
                && !dn.starts_with("omi-svc-"),
            "omi-core must not depend on {dn}"
        );
    }

    let mut disk_files: Vec<String> = std::fs::read_dir(root.join("migrations"))
        .unwrap()
        .filter_map(|e| {
            let n = e.ok()?.file_name().into_string().ok()?;
            n.ends_with(".sql").then_some(n)
        })
        .collect();
    disk_files.sort();
    let registered: Vec<String> = omi_core::db::MIGRATIONS
        .iter()
        .map(|(n, _)| (*n).to_string())
        .collect();
    assert_eq!(
        registered, disk_files,
        "MIGRATIONS must match migrations/*.sql in order"
    );

    const IMMUTABLE_MIGRATION_SHA256: &[(&str, &str)] = &[
        (
            "0001_tier1_core.sql",
            "fd3b144dfcd5d6f85be1188fadc05017069312c2a4e948d4cca6d8048cc28a9e",
        ),
        (
            "0002_tier2_partitioned.sql",
            "4097f20c0d2b349e68d4a4b7d80ec5b841721ebbd2d4e655192c3989ab64369d",
        ),
        (
            "0003_tier3_telemetry.sql",
            "e797e854b25a2afabf06614e3a481f275143cec33fc2adad49938e2a14953444",
        ),
        (
            "0004_ducklake_bootstrap.sql",
            "2878987118e5e99196298ecabfff84aaa35e89fafc42da680b31bc081093f95e",
        ),
        (
            "0005_invariants_check.sql",
            "78c74934f429057a1527d71ee4f3164aa9298ffe37b7fa89be75477aa1070b57",
        ),
        (
            "0006_ducklake_detach_visibility.sql",
            "b660edb45f315a525d8561df9e7d738a3b8e15dce6cada0f48522b25d0aaed7f",
        ),
        (
            "0007_relational_invariants_hardening.sql",
            "cb6566eca017ecc5407f9e0826fc0131fc7d11f54f83797cccefc3b9db4b1d9c",
        ),
        (
            "0008_ducklake_vectorized_readers.sql",
            "b4803e3c5fce9395a35621307729bf3b9f68fd802ec4e0c4ad0c3331d5c7155b",
        ),
        (
            "0009_idempotency_and_dedup_constraints.sql",
            "a37bdef4d1e8e68b2a6fd65797bdab87f1b1796d76b79a3a8b2c5b5a51d20ac4",
        ),
        (
            "0010_orphan_timestamp.sql",
            "f699f04696872f9a9ce89119b83ba777214c0a727d8f04b04f6ceea44c1e590a",
        ),
        (
            "0011_verify_code_dispatch_state.sql",
            "88d64510590d12f34b01bc6095c3df7065bccea058762de2ed77c20466dd5508",
        ),
        (
            "0012_pages_placement.sql",
            "4b68c9a58ca3d4cad318f58fbeb199d863bf0fd81c88ebe4cebbe0c127976adb",
        ),
        (
            "0013_perf_indexes_and_cleanup.sql",
            "832eccf32f57aaa3cca26f2ab8558b021512be6af6407f55f82fb7f397ffc949",
        ),
        (
            "0014_ducklake_fast_readers.sql",
            "e51cac9bc1ee2e04112323ad7ded4628bf709e14d6b8aa9f95202a7055a00b0f",
        ),
        (
            "0015_integrity_and_idempotency.sql",
            "31fb41c4a8337484bcc7e33ee3b83f6b70c6607c54cbce82347a9d57ad472d2d",
        ),
        (
            "0016_lsky_benchmark_features.sql",
            "b1081f770104ceba840809f0e575d5055c940af4e7157d5f7afffea8d1ee291e",
        ),
    ];
    for (name, expected_sha) in IMMUTABLE_MIGRATION_SHA256 {
        let bytes = std::fs::read(root.join("migrations").join(name))
            .unwrap_or_else(|e| panic!("read {name}: {e}"));
        assert_eq!(
            omi_core::crypto::sha256_hex(&bytes),
            *expected_sha,
            "historical migration {name} was modified!"
        );
    }
}
