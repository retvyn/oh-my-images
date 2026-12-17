#![expect(clippy::unwrap_used)]

mod common;

use std::io::{Cursor, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::http::{StatusCode, header};
use axum::response::Response;
use axum::routing::get;
use bytes::Bytes;
use omi_core::config::{EnvConfig, SettingsStore};
use omi_core::crypto::{self, Cipher};
use omi_core::db::{SeedParams, seed_initial_data};
use omi_drivers::http::{SafeClientConfig, SafeHttpClient};
use omi_media::{MediaEngine, MediaEngineConfig, MediaProcessor};
use omi_server::{AppState, RouterOptions, new_router};
use omi_svc_media::{UploadRequest, UploadService};
use reqwest::multipart::{Form, Part};
use reqwest::{Method, Response as ReqResponse};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use uuid::Uuid;
use zip::ZipArchive;
use zip::write::SimpleFileOptions;

use common::{
    SessionClient, build_test_png, exec_sql, jstr, make_zip_bytes, plain_client, plain_send,
    scalar, setup_installed_server, spawn_router, with_empty_db, with_temp_db,
};

fn crc32_ieee(data: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for &b in data {
        crc ^= u32::from(b);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xedb8_8320 & mask);
        }
    }
    !crc
}

fn build_png_with_text(keyword: &[u8], text: &[u8], rgb: (u8, u8, u8)) -> Vec<u8> {
    let base = build_test_png(rgb.0, rgb.1, rgb.2);
    assert!(base.len() > 20 && &base[base.len() - 8..base.len() - 4] == b"IEND");
    let mut payload = Vec::with_capacity(keyword.len() + 1 + text.len());
    payload.extend_from_slice(keyword);
    payload.push(0);
    payload.extend_from_slice(text);
    let mut chunk_body = Vec::with_capacity(4 + payload.len());
    chunk_body.extend_from_slice(b"tEXt");
    chunk_body.extend_from_slice(&payload);
    let crc = crc32_ieee(&chunk_body);
    let mut out = Vec::with_capacity(base.len() + 12 + payload.len());
    out.extend_from_slice(&base[..base.len() - 12]);
    out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    out.extend_from_slice(&chunk_body);
    out.extend_from_slice(&crc.to_be_bytes());
    out.extend_from_slice(&base[base.len() - 12..]);
    out
}

fn build_png_exact_size(target: usize, rgb: (u8, u8, u8)) -> Vec<u8> {
    let base = build_test_png(rgb.0, rgb.1, rgb.2);
    let overhead = 12 + 2; // length(4)+type(4)+crc(4) + "p\0"(2)
    assert!(
        target >= base.len() + overhead,
        "target {target} too small for base PNG {}",
        base.len()
    );
    let pad = vec![b'A'; target - base.len() - overhead];
    let out = build_png_with_text(b"p", &pad, rgb);
    assert_eq!(out.len(), target);
    out
}

fn make_box(ty: &[u8; 4], parts: &[&[u8]]) -> Vec<u8> {
    let len: usize = 8 + parts.iter().map(|p| p.len()).sum::<usize>();
    let mut out = Vec::with_capacity(len);
    out.extend_from_slice(&(len as u32).to_be_bytes());
    out.extend_from_slice(ty);
    for p in parts {
        out.extend_from_slice(p);
    }
    out
}

fn make_fake_avif() -> Vec<u8> {
    let ftyp = make_box(b"ftyp", &[b"avif\0\0\0\0mif1avif"]);
    let ispe = make_box(
        b"ispe",
        &[&[0; 4], &16u32.to_be_bytes(), &16u32.to_be_bytes()],
    );
    [ftyp, ispe, b"<script>alert(1)</script>".to_vec()].concat()
}

fn host_port(base_url: &str) -> String {
    base_url.strip_prefix("http://").unwrap().to_string()
}

fn extract_set_cookie(resp: &ReqResponse, name: &str) -> Option<String> {
    let prefix = format!("{name}=");
    for val in resp.headers().get_all(header::SET_COOKIE) {
        if let Ok(s) = val.to_str()
            && let Some(first) = s.split(';').next()
            && let Some(v) = first.trim().strip_prefix(&prefix)
        {
            return Some(v.to_string());
        }
    }
    None
}

async fn read_http_status_line(addr: &str, req_bytes: &[u8]) -> String {
    let mut stream = TcpStream::connect(addr).await.unwrap();
    let _ = stream.write_all(req_bytes).await;
    let mut buf = vec![0u8; 4096];
    let mut total = 0usize;
    let res = tokio::time::timeout(Duration::from_secs(5), async {
        while total < buf.len() {
            let n = stream.read(&mut buf[total..]).await.unwrap_or(0);
            if n == 0 {
                break;
            }
            total += n;
            if buf[..total].windows(2).any(|w| w == b"\r\n") {
                break;
            }
        }
    })
    .await;
    assert!(
        res.is_ok(),
        "timed out waiting for HTTP response from {addr}"
    );
    let line_end = buf[..total]
        .windows(2)
        .position(|w| w == b"\r\n")
        .unwrap_or(total);
    String::from_utf8_lossy(&buf[..line_end]).into_owned()
}

fn count_files_recursive(dir: &Path) -> usize {
    if !dir.exists() {
        return 0;
    }
    let mut total = 0usize;
    for entry in std::fs::read_dir(dir).unwrap() {
        let p = entry.unwrap().path();
        if p.is_dir() {
            total += count_files_recursive(&p);
        } else {
            total += 1;
        }
    }
    total
}

fn media_engine_for(data_dir: &Path) -> Arc<dyn MediaProcessor> {
    Arc::new(MediaEngine::new(MediaEngineConfig {
        allowed_dirs: vec![
            data_dir.join("tmp"),
            data_dir.join("cloud_cache"),
            data_dir.join("uploads"),
        ],
        watermark_allowed_dirs: vec![data_dir.join("watermarks")],
        ..Default::default()
    }))
}

async fn setup_custom_server(
    pool: omi_core::db::PgPool,
    dsn: String,
    site_url: &str,
    media_url: Option<&str>,
    with_engine: bool,
) -> (
    String,
    Arc<AppState>,
    PathBuf,
    tempfile::TempDir,
    tokio::task::JoinHandle<()>,
) {
    let tmp_dir = tempfile::tempdir().unwrap();
    let data_dir = tmp_dir.path().to_path_buf();
    let app_key_hex = crypto::generate_key_hex().unwrap();
    let cipher = Cipher::from_hex(&app_key_hex).unwrap();
    seed_initial_data(
        &pool,
        &cipher,
        SeedParams {
            site_title: "OMI SecTest".into(),
            site_subtitle: String::new(),
            site_url: site_url.into(),
            data_dir: data_dir.to_string_lossy().into_owned(),
            lakehouse_path: "/var/lib/lakehouse".into(),
            admin_username: "admin".into(),
            admin_email: "admin@example.com".into(),
            admin_password: "AdminPassword!123".into(),
        },
    )
    .await
    .unwrap();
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
    env_cfg.site_url = site_url.into();
    if let Some(mu) = media_url {
        env_cfg.media_url = Some(mu.into());
        env_cfg.media_enforce_host = true;
    }

    let mp = with_engine.then(|| media_engine_for(&data_dir));
    let state = AppState::new(
        env_cfg.clone(),
        Some(pool),
        Some(settings),
        Some(cipher),
        mp,
        "0.3.0-test",
    );
    let router = new_router(RouterOptions {
        env_config: Some(env_cfg),
        state: Arc::clone(&state),
    });
    let (base_url, handle) = spawn_router(router).await;
    (base_url, state, data_dir, tmp_dir, handle)
}

#[tokio::test]
async fn limit_plus_one_multipart_dos_and_concurrency() {
    with_temp_db("upsec_lim", |pool, dsn| async move {
        let (base, state, data_dir, _tmp, handle) =
            setup_custom_server(pool.clone(), dsn, "http://127.0.0.1", None, true).await;
        let addr = host_port(&base);
        let svc = state.services().unwrap();

        let mut admin = SessionClient::new(&base);
        admin.login("admin", "AdminPassword!123").await;
        let mut alice = SessionClient::new(&base);
        alice
            .register_and_login("alice_lim", "alice_lim@example.com", "AlicePass!123")
            .await;
        let alice_id: String =
            scalar(&pool, "SELECT id::text FROM users WHERE username = 'alice_lim'", &[]).await;

        // Configure max_file_size_bytes = 65536 (64 KiB).
        exec_sql(
            &pool,
            "UPDATE groups SET options = jsonb_set(COALESCE(options, '{}'::jsonb), '{max_file_size_bytes}', '65536'::jsonb)",
            &[],
        )
        .await;
        exec_sql(
            &pool,
            "UPDATE groups SET options = jsonb_set(COALESCE(options, '{}'::jsonb), '{concurrent_upload_limit}', '1'::jsonb)",
            &[],
        )
        .await;
        svc.evaluator.invalidate();

        let png_ok = build_png_exact_size(65_536, (10, 20, 30));
        let png_over = build_png_exact_size(65_537, (11, 21, 31));

        // v2: 65536 passes, 65537 -> 413 FILE_TOO_LARGE
        let (st_ok, body_ok) = alice
            .upload_multipart("/api/v2/upload", "ok.png", png_ok.clone(), &[])
            .await;
        assert_eq!(st_ok, StatusCode::CREATED, "v2 65536: {body_ok}");
        let (st_over, body_over) = alice
            .upload_multipart("/api/v2/upload", "over.png", png_over.clone(), &[])
            .await;
        assert_eq!(st_over, StatusCode::PAYLOAD_TOO_LARGE, "v2 65537: {body_over}");
        assert!(body_over.contains("FILE_TOO_LARGE"), "body: {body_over}");

        assert_eq!(
            count_files_recursive(&data_dir.join("tmp")),
            0,
            "leftover tmp files after rejected 65537-byte uploads"
        );

        // Remote URL: 65537 -> 413 (Content-Length fail-fast without reading body + chunked)
        let body_reads = Arc::new(AtomicUsize::new(0));
        let reads_cl = Arc::clone(&body_reads);
        let over_chunked = Bytes::from(png_over.clone());
        let ok_remote = Bytes::from(build_test_png(44, 55, 66));
        let mock_app = Router::new()
            .route(
                "/huge-cl",
                get(move || {
                    let reads = Arc::clone(&reads_cl);
                    async move {
                        let stream = futures_util::stream::unfold(0usize, move |state| {
                            let reads = Arc::clone(&reads);
                            async move {
                                reads.fetch_add(1, Ordering::SeqCst);
                                if state == 0 {
                                    // Never yields: if the client reads the body it will time out;
                                    // Content-Length fail-fast must return 413 from headers alone.
                                    std::future::pending::<()>().await;
                                }
                                None::<(Result<Bytes, std::io::Error>, usize)>
                            }
                        });
                        Response::builder()
                            .status(StatusCode::OK)
                            .header(header::CONTENT_TYPE, "image/png")
                            .header(header::CONTENT_LENGTH, "65537")
                            .body(Body::from_stream(stream))
                            .unwrap()
                    }
                }),
            )
            .route(
                "/huge-chunked",
                get(move || {
                    let data = over_chunked.clone();
                    async move {
                        let chunks: Vec<Result<Bytes, std::io::Error>> = data
                            .chunks(16_384)
                            .map(|c| Ok(Bytes::copy_from_slice(c)))
                            .collect();
                        Response::builder()
                            .status(StatusCode::OK)
                            .header(header::CONTENT_TYPE, "image/png")
                            .body(Body::from_stream(futures_util::stream::iter(chunks)))
                            .unwrap()
                    }
                }),
            )
            .route(
                "/ok",
                get(move || {
                    let data = ok_remote.clone();
                    async move {
                        Response::builder()
                            .status(StatusCode::OK)
                            .header(header::CONTENT_TYPE, "image/png")
                            .body(Body::from(data))
                            .unwrap()
                    }
                }),
            );
        let (mock_url, mock_handle) = spawn_router(mock_app).await;

        let safe_http = SafeHttpClient::new(
            SafeClientConfig::strict(Duration::from_secs(5)).allow_url_host(&mock_url),
        )
        .unwrap();
        let up = UploadService::new(
            pool.clone(),
            state.settings(),
            svc.evaluator.clone(),
            svc.storage_factory.clone().unwrap(),
            state.media_processor(),
            data_dir.to_string_lossy().into_owned(),
            "http://127.0.0.1",
        )
        .with_remote_http(safe_http);
        let mk_req = || UploadRequest {
            user_id: alice_id.clone(),
            client_ip: "127.0.0.1".into(),
            user_agent: "test".into(),
            original_name: "remote.png".into(),
            ..Default::default()
        };
        let err_cl = tokio::time::timeout(
            Duration::from_secs(3),
            up.upload_remote_url(mk_req(), &format!("{mock_url}/huge-cl")),
        )
        .await
        .expect("Content-Length fail-fast must return without waiting for body bytes")
        .unwrap_err();
        assert_eq!(err_cl.status, 413, "remote huge-cl: {err_cl:?}");
        assert!(
            body_reads.load(Ordering::SeqCst) <= 1,
            "expected at most 1 eager hyper server poll, got {}",
            body_reads.load(Ordering::SeqCst)
        );
        let err_ch = up
            .upload_remote_url(mk_req(), &format!("{mock_url}/huge-chunked"))
            .await
            .unwrap_err();
        assert_eq!(err_ch.status, 413, "remote huge-chunked: {err_ch:?}");
        up.upload_remote_url(mk_req(), &format!("{mock_url}/ok"))
            .await
            .expect("remote ok png");
        mock_handle.abort();

        // JSON body 64 KiB + 1 -> 413
        let big_json = " ".repeat(65_537);
        assert_eq!(
            alice.json(Method::POST, "/api/v2/upload", &big_json).await.status(),
            StatusCode::PAYLOAD_TOO_LARGE
        );

        // 17 duplicate visibility fields -> 400
        let dup_fields: Vec<(&str, &str)> = vec![("visibility", "public"); 17];
        let (st_dup, _) = alice
            .upload_multipart("/api/v2/upload", "a.png", build_test_png(1, 1, 1), &dup_fields)
            .await;
        assert_eq!(st_dup, StatusCode::BAD_REQUEST);

        // Missing boundary preamble flood & unterminated header flood & transport padding flood (>64 KiB)
        let sess_cookie = alice.cookie_value("omi_session").unwrap();
        let csrf_cookie = alice.cookie_value("omi_csrf").unwrap();
        let flood = |body: &[u8]| {
            let mut req = format!(
                "POST /api/v2/upload HTTP/1.1\r\nHost: {addr}\r\nCookie: omi_session={sess_cookie}; omi_csrf={csrf_cookie}\r\nX-CSRF-Token: {csrf_cookie}\r\nContent-Type: multipart/form-data; boundary=xyz\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            )
            .into_bytes();
            req.extend_from_slice(body);
            req
        };
        let preamble_flood = vec![b'P'; 80_000];
        let mut header_flood = b"--xyz\r\nContent-Disposition: form-data; name=\"file\"; filename=\"a.png\"\r\nX-Pad: ".to_vec();
        header_flood.extend_from_slice(&vec![b'H'; 80_000]);
        let mut pad_flood = b"--xyz".to_vec();
        pad_flood.extend_from_slice(&vec![b' '; 80_000]);
        for (label, payload) in [
            ("preamble", preamble_flood),
            ("header", header_flood),
            ("padding", pad_flood),
        ] {
            let status_line = read_http_status_line(&addr, &flood(&payload)).await;
            assert!(
                status_line.contains(" 400 ") || status_line.contains(" 413 "),
                "{label} flood unexpected status: {status_line}"
            );
        }

        // Concurrent upload slot = 1 rejects 2nd in-flight upload (429) while 1st is streaming slowly.
        let mut slow = TcpStream::connect(&addr).await.unwrap();
        let first_part: &[u8] = b"--slowb\r\nContent-Disposition: form-data; name=\"file\"; filename=\"slow.png\"\r\nContent-Type: image/png\r\n\r\n\x89PNG";
        let mut slow_hdr = format!(
            "POST /api/v2/upload HTTP/1.1\r\nHost: {addr}\r\nCookie: omi_session={sess_cookie}; omi_csrf={csrf_cookie}\r\nX-CSRF-Token: {csrf_cookie}\r\nContent-Type: multipart/form-data; boundary=slowb\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n",
            first_part.len()
        )
        .into_bytes();
        slow_hdr.extend_from_slice(first_part);
        slow_hdr.extend_from_slice(b"\r\n");
        slow.write_all(&slow_hdr).await.unwrap();
        slow.flush().await.unwrap();
        tokio::time::sleep(Duration::from_millis(150)).await;
        let (st_conc, body_conc) = alice
            .upload_multipart("/api/v2/upload", "second.png", build_test_png(3, 4, 5), &[])
            .await;
        assert_eq!(st_conc, StatusCode::TOO_MANY_REQUESTS, "concurrent: {body_conc}");
        drop(slow);
        tokio::time::sleep(Duration::from_millis(100)).await;

        // remaining_capacity + 1 rejected (403 QUOTA_EXCEEDED)
        let alice_uuid = Uuid::parse_str(&alice_id).unwrap();
        exec_sql(
            &pool,
            "UPDATE users SET base_capacity = used_capacity + 2048 WHERE id = $1",
            &[&alice_uuid],
        )
        .await;
        svc.evaluator.invalidate();
        let png_quota_over = build_png_exact_size(2049, (9, 8, 7));
        let (st_q, body_q) = alice
            .upload_multipart("/api/v2/upload", "quota.png", png_quota_over, &[])
            .await;
        assert_eq!(st_q, StatusCode::FORBIDDEN, "quota+1: {body_q}");
        assert!(body_q.contains("QUOTA_EXCEEDED"), "quota body: {body_q}");

        // Theme ZIP: 32 MiB + 1 -> 413, zip bomb 8 MiB + 1 -> 422
        state.set_allow_theme_import(true);
        let huge_zip = vec![0u8; (32 << 20) + 1];
        let (st_tz, body_tz) = admin
            .upload_multipart("/api/v2/admin/themes/import", "huge.zip", huge_zip, &[])
            .await;
        assert_eq!(st_tz, StatusCode::PAYLOAD_TOO_LARGE, "theme 32MiB+1: {body_tz}");

        let mut zbuf = Cursor::new(Vec::new());
        {
            let mut zw = zip::ZipWriter::new(&mut zbuf);
            let opts = SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Deflated);
            zw.start_file("theme.json", opts).unwrap();
            zw.write_all(br#"{"id":"bomb","name":"Bomb"}"#).unwrap();
            zw.start_file("bomb.css", opts).unwrap();
            zw.write_all(&vec![b'a'; (8 << 20) + 1]).unwrap();
            zw.finish().unwrap();
        }
        let (st_zb, body_zb) = admin
            .upload_multipart(
                "/api/v2/admin/themes/import",
                "bomb.zip",
                zbuf.into_inner(),
                &[],
            )
            .await;
        assert_eq!(st_zb, StatusCode::UNPROCESSABLE_ENTITY, "zip bomb: {body_zb}");

        handle.abort();
        state.close().await;
    })
    .await;
}

#[tokio::test]
async fn content_type_spoofing_and_fake_magic_bytes() {
    with_temp_db("upsec_ct", |pool, dsn| async move {
        let (base, state, _data_dir, _tmp, handle) =
            setup_custom_server(pool.clone(), dsn, "http://127.0.0.1", None, true).await;
        state.set_allow_theme_import(true);
        let mut admin = SessionClient::new(&base);
        admin.login("admin", "AdminPassword!123").await;
        let plain = plain_client();

        let html = b"<!doctype html><html><script>alert(1)</script></html>".to_vec();
        let mut fake_png = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
        fake_png.extend_from_slice(b"<script>alert(1)</script>");
        let fake_avif = make_fake_avif();
        let samples: &[(&str, &str, Vec<u8>)] = &[
            ("evil.png", "image/png", html.clone()),
            ("evil.png", "text/html", html.clone()),
            (
                "x.svg",
                "image/svg+xml",
                b"<svg xmlns='http://www.w3.org/2000/svg'/>".to_vec(),
            ),
            (
                "x.xml",
                "application/xml",
                b"<?xml version='1.0'?><a/>".to_vec(),
            ),
            (
                "x.zip",
                "application/zip",
                make_zip_bytes(&[("a.txt", b"hi")]),
            ),
            ("x.pdf", "application/pdf", b"%PDF-1.7\n1 0 obj\n".to_vec()),
            ("empty.png", "image/png", Vec::new()),
            ("fakepng.png", "image/png", fake_png.clone()),
            ("fakeavif.avif", "image/avif", fake_avif.clone()),
        ];
        for (fname, ct, data) in samples {
            let p2 = Part::bytes(data.clone())
                .file_name((*fname).to_string())
                .mime_str(ct)
                .unwrap();
            let r2 = admin
                .client
                .post(format!("{base}/api/v2/upload"))
                .header("X-CSRF-Token", &admin.csrf)
                .multipart(Form::new().part("file", p2))
                .send()
                .await
                .unwrap();
            assert_eq!(
                r2.status(),
                StatusCode::UNPROCESSABLE_ENTITY,
                "v2 {fname} ({ct})"
            );
        }

        // Valid polyglot PNG served with nosniff + sandbox CSP.
        let poly = build_png_with_text(b"Comment", b"<script>alert(1)</script>", (70, 80, 90));
        let (st_p, body_p) = admin
            .upload_multipart(
                "/api/v2/upload",
                "poly.png",
                poly,
                &[("visibility", "public")],
            )
            .await;
        assert_eq!(st_p, StatusCode::CREATED, "poly: {body_p}");
        let pv: Value = serde_json::from_str(&body_p).unwrap();
        let sk = jstr(&pv, "/data/short_key");
        let resp = plain_send(&plain, &base, Method::GET, &format!("/i/{sk}"), &[], None).await;
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(
            resp.headers().get("x-content-type-options").unwrap(),
            "nosniff"
        );
        assert_eq!(
            resp.headers().get("content-security-policy").unwrap(),
            "default-src 'none'; sandbox"
        );

        // Theme ZIP with HTML renamed to binary extensions -> 422.
        for ext in ["bg.png", "a.jpg", "a.webp", "a.woff2", "a.mp4", "a.webm"] {
            let z = make_zip_bytes(&[
                ("theme.json", br#"{"id":"badt","name":"BadT"}"#),
                (ext, &html),
            ]);
            let (st, txt) = admin
                .upload_multipart("/api/v2/admin/themes/import", "bad.zip", z, &[])
                .await;
            assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY, "theme {ext}: {txt}");
        }

        // AI enhance detect_image_mime_ext returns None for HTML.
        assert_eq!(omi_drivers::util::detect_image_mime_ext(&html), None);

        handle.abort();
        state.close().await;
    })
    .await;

    // Without MediaEngine (media_proc = None), fake PNG and fake AVIF MUST still be rejected (422).
    with_temp_db("upsec_noeng", |pool, dsn| async move {
        let srv = setup_installed_server(pool, dsn, None).await;
        let mut admin = SessionClient::new(&srv.base_url);
        admin.login("admin", "AdminPassword!123").await;
        let mut fake_png = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
        fake_png.extend_from_slice(b"<script>alert(1)</script>");
        let (st1, _) = admin
            .upload_multipart("/api/v2/upload", "fp.png", fake_png, &[])
            .await;
        assert_eq!(st1, StatusCode::UNPROCESSABLE_ENTITY, "no-engine fake PNG");
        let (st2, _) = admin
            .upload_multipart("/api/v2/upload", "fa.avif", make_fake_avif(), &[])
            .await;
        assert_eq!(st2, StatusCode::UNPROCESSABLE_ENTITY, "no-engine fake AVIF");
        srv.shutdown().await;
    })
    .await;
}

#[tokio::test]
async fn path_traversal_and_config_hardening() {
    with_temp_db("upsec_path", |pool, dsn| async move {
        let (base, state, data_dir, _tmp, handle) =
            setup_custom_server(pool.clone(), dsn, "http://127.0.0.1", None, true).await;
        let svc = state.services().unwrap();
        let uploads_canon = std::fs::canonicalize(data_dir.join("uploads"))
            .unwrap_or_else(|_| {
                std::fs::create_dir_all(data_dir.join("uploads")).unwrap();
                std::fs::canonicalize(data_dir.join("uploads")).unwrap()
            });

        let mut admin = SessionClient::new(&base);
        admin.login("admin", "AdminPassword!123").await;
        let mut alice = SessionClient::new(&base);
        alice
            .register_and_login("alice_p", "alice_p@example.com", "AlicePass!123")
            .await;
        let mut bob = SessionClient::new(&base);
        bob.register_and_login("bob_p", "bob_p@example.com", "BobPass!123")
            .await;
        let alice_id: String =
            scalar(&pool, "SELECT id::text FROM users WHERE username = 'alice_p'", &[]).await;

        for (idx, bad_name) in ["../../app.env", r"..\..\app.env", "/etc/passwd"]
            .into_iter()
            .enumerate()
        {
            let png = build_test_png(20 + idx as u8, 30, 40);
            let (st, raw) = alice
                .upload_multipart("/api/v2/upload", bad_name, png, &[])
                .await;
            assert_eq!(st, StatusCode::CREATED, "v2 {bad_name}: {raw}");
            let v: Value = serde_json::from_str(&raw).unwrap();
            let obj_key = jstr(&v, "/data/object_key");
            assert!(!obj_key.contains("..") && !obj_key.contains("app.env"), "obj_key={obj_key}");
            let disk = std::fs::canonicalize(uploads_canon.join(&obj_key)).unwrap();
            assert!(disk.starts_with(&uploads_canon), "escaped: {disk:?}");
        }
        assert!(!data_dir.join("app.env").exists());

        // Long filename capped to <= 255 UTF-8 bytes & PhotoLinks escaping & PhotoExporter path.
        let long_name = format!("{}.png", "x".repeat(400));
        let lv = alice.upload_png(&long_name, (61, 62, 63), &[]).await;
        assert!(jstr(&lv, "/data/original_name").len() <= 255);

        let xss_name = r#"secret-orig-"'><[a](b).png"#;
        let xv = alice
            .upload_png(xss_name, (71, 72, 73), &[("visibility", "public")])
            .await;
        let xsk = jstr(&xv, "/data/short_key");
        let html_link = jstr(&xv, "/data/links/html");
        let md_link = jstr(&xv, "/data/links/markdown");
        assert!(html_link.contains("&quot;") && html_link.contains("&#39;") && html_link.contains("&lt;") && html_link.contains("&gt;"), "html={html_link}");
        assert!(md_link.contains(r"\[a\]"), "md={md_link}");

        let pe_id = jstr(
            &admin
                .post_created("/api/v2/admin/photo-exports", json!({ "target_user_id": alice_id }))
                .await,
            "/data/id",
        );
        svc.photo_exporter
            .as_ref()
            .unwrap()
            .run_export(&pe_id)
            .await
            .unwrap();
        let dl = admin
            .client
            .get(format!("{base}/api/v2/admin/photo-exports/{pe_id}/download"))
            .send()
            .await
            .unwrap();
        assert_eq!(dl.status(), StatusCode::OK);
        let zbytes = dl.bytes().await.unwrap();
        let mut zr = ZipArchive::new(Cursor::new(zbytes.as_ref())).unwrap();
        let mut saw_xsk = false;
        for i in 0..zr.len() {
            let f = zr.by_index(i).unwrap();
            let name = f.name().unwrap().to_string();
            assert!(!name.contains("secret-orig"), "export leaked original_name: {name}");
            if name.starts_with("photos/") && name.ends_with(&format!("/{xsk}.png")) {
                saw_xsk = true;
            }
        }
        assert!(saw_xsk, "expected photos/YYYY/MM/{xsk}.png in export ZIP");

        // {filename} naming rule rejected by default.
        let allowed_root = data_dir.join("uploads/sub").to_string_lossy().into_owned();
        assert_eq!(
            admin
                .json(
                    Method::POST,
                    "/api/v2/admin/storages",
                    &json!({
                        "name": "BadRule",
                        "prefix": "badrule",
                        "provider": "local",
                        "naming_rule": "{filename}.{ext}",
                        "options": { "root_dir": allowed_root, "url_prefix": "/i" }
                    })
                    .to_string(),
                )
                .await
                .status(),
            StatusCode::UNPROCESSABLE_ENTITY
        );

        // LocalDriver root_dir rejects /etc and ..
        for bad_root in ["/etc", &format!("{}/uploads/../../etc", data_dir.display())] {
            assert_eq!(
                admin
                    .json(
                        Method::POST,
                        "/api/v2/admin/storages",
                        &json!({
                            "name": "BadLocal",
                            "prefix": format!("bl{}", Uuid::new_v4().simple()),
                            "provider": "local",
                            "options": { "root_dir": bad_root, "url_prefix": "/i" }
                        })
                        .to_string(),
                    )
                    .await
                    .status(),
                StatusCode::UNPROCESSABLE_ENTITY,
                "local root {bad_root}"
            );
            assert_eq!(
                admin
                    .json(
                        Method::POST,
                        "/api/v2/admin/storages/test",
                        &json!({
                            "provider": "local",
                            "options": { "root_dir": bad_root, "url_prefix": "/i" }
                        })
                        .to_string(),
                    )
                    .await
                    .status(),
                StatusCode::UNPROCESSABLE_ENTITY,
                "local test root {bad_root}"
            );
        }

        // SFTP/FTP metadata host & bad root_dir, S3/Upyun ../bucket.
        let ed = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkVzrm0SdG6UOoqKLsabgH5C9okWi0dh2l9GKJl";
        let bad_storages = [
            json!({"provider":"sftp","options":{"host":"169.254.169.254","username":"u","password":"p","host_key":ed,"url_prefix":"https://cdn.example.test"}}),
            json!({"provider":"ftp","options":{"host":"metadata.google.internal","username":"u","password":"p","url_prefix":"https://cdn.example.test"}}),
            json!({"provider":"sftp","options":{"host":"sftp.example.test","username":"u","password":"p","host_key":ed,"root_dir":"/a/../b","url_prefix":"https://cdn.example.test"}}),
            json!({"provider":"ftp","options":{"host":"ftp.example.test","username":"u","password":"p","root_dir":"/a\r\nb","url_prefix":"https://cdn.example.test"}}),
            json!({"provider":"s3","options":{"access_key_id":"ak","secret_access_key":"sk","region":"us-east-1","bucket":"../bucket","url_prefix":"https://cdn.example.test"}}),
            json!({"provider":"upyun","options":{"bucket":"../bucket","operator":"op","password":"pw","url_prefix":"https://cdn.example.test"}}),
        ];
        for (i, mut payload) in bad_storages.into_iter().enumerate() {
            payload["name"] = json!(format!("Bad{i}"));
            payload["prefix"] = json!(format!("badp{i}"));
            let st = admin
                .json(Method::POST, "/api/v2/admin/storages", &payload.to_string())
                .await
                .status();
            assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY, "storage {i}: {payload}");
        }

        // avatar_key / background_key validation.
        let bob_priv = jstr(
            &bob.upload_png("bp.png", (81, 82, 83), &[("visibility", "private")]).await,
            "/data/short_key",
        );
        let bob_pub = jstr(
            &bob.upload_png("bpub.png", (84, 85, 86), &[("visibility", "public")]).await,
            "/data/short_key",
        );
        for bad_key in [
            "../../api/v2/admin".to_string(),
            format!("{xsk}?w=4000"),
            bob_priv.clone(),
        ] {
            let st_a = alice
                .json(
                    Method::PUT,
                    "/api/v2/user/profile",
                    &json!({ "avatar_key": bad_key }).to_string(),
                )
                .await
                .status();
            assert!(
                matches!(st_a, StatusCode::UNPROCESSABLE_ENTITY | StatusCode::NOT_FOUND | StatusCode::FORBIDDEN),
                "avatar_key={bad_key} got {st_a}"
            );
            let st_b = alice
                .json(
                    Method::PUT,
                    "/api/v2/user/profile",
                    &json!({ "background_key": bad_key }).to_string(),
                )
                .await
                .status();
            assert!(
                matches!(st_b, StatusCode::UNPROCESSABLE_ENTITY | StatusCode::NOT_FOUND | StatusCode::FORBIDDEN),
                "background_key={bad_key} got {st_b}"
            );
        }
        alice
            .put_ok("/api/v2/user/profile", json!({ "avatar_key": xsk, "background_key": bob_pub }))
            .await;

        // lakehouse_path rejects .. & ' ; site.logo rejects javascript: & data:
        for bad_lh in ["/var/lib/lakehouse/../etc", "/var/lib/lakehouse/a'b"] {
            assert_eq!(
                admin
                    .json(
                        Method::PUT,
                        "/api/v2/admin/settings",
                        &json!({ "group": "tiering", "values": { "lakehouse_path": bad_lh } })
                            .to_string(),
                    )
                    .await
                    .status(),
                StatusCode::UNPROCESSABLE_ENTITY,
                "lakehouse_path={bad_lh}"
            );
        }
        for bad_logo in ["javascript:alert(1)", "data:text/html,<h1>x</h1>"] {
            assert_eq!(
                admin
                    .json(
                        Method::PUT,
                        "/api/v2/admin/settings",
                        &json!({ "group": "site", "values": { "logo": bad_logo } }).to_string(),
                    )
                    .await
                    .status(),
                StatusCode::UNPROCESSABLE_ENTITY,
                "site.logo={bad_logo}"
            );
        }

        // serve_theme_asset rejects %2F.
        let tdir = data_dir.join("themes/tsec/sub");
        std::fs::create_dir_all(&tdir).unwrap();
        std::fs::write(tdir.join("a.css"), b"body{color:red}").unwrap();
        let addr = host_port(&base);
        let raw_bad = format!("GET /themes/tsec/sub%2Fa.css HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n");
        let line_bad = read_http_status_line(&addr, raw_bad.as_bytes()).await;
        assert!(line_bad.contains(" 404 "), "expected 404 for %2F, got {line_bad}");
        let raw_ok = format!("GET /themes/tsec/sub/a.css HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n");
        let line_ok = read_http_status_line(&addr, raw_ok.as_bytes()).await;
        assert!(line_ok.contains(" 200 "), "expected 200 for clean theme path, got {line_ok}");

        handle.abort();
        state.close().await;
    })
    .await;

    // Also confirm installer rejects malicious lakehouse_path.
    with_empty_db("upsec_inst", |_pool, _dsn| async move {
        let tmp = tempfile::tempdir().unwrap();
        let mut cfg = EnvConfig::load_from_maps(".env", &Default::default(), &Default::default());
        cfg.data_dir = tmp.path().to_string_lossy().into_owned();
        let state = AppState::new(cfg.clone(), None, None, None, None, "0.3.0-test");
        let router = new_router(RouterOptions {
            env_config: Some(cfg),
            state: Arc::clone(&state),
        });
        let (base, handle) = spawn_router(router).await;
        let c = plain_client();
        let cfg_r = plain_send(&c, &base, Method::GET, "/api/v2/configs", &[], None).await;
        let csrf = extract_set_cookie(&cfg_r, "omi_csrf").unwrap_or_default();
        let cookie = format!("omi_csrf={csrf}");
        let r = plain_send(
            &c,
            &base,
            Method::POST,
            "/install/check-db",
            &[("Cookie", &cookie), ("X-CSRF-Token", &csrf)],
            Some(r#"{"host":"127.0.0.1","port":5432,"user":"u","database":"d","lakehouse_path":"/var/lib/lakehouse/..'evil"}"#),
        )
        .await;
        assert_eq!(r.status(), StatusCode::UNPROCESSABLE_ENTITY);
        handle.abort();
        state.close().await;
    })
    .await;
}

#[tokio::test]
async fn separate_serving_domain_isolation() {
    with_temp_db("upsec_dom", |pool, dsn| async move {
        let (base, state, data_dir, _tmp, handle) = setup_custom_server(
            pool.clone(),
            dsn,
            "https://app.example.test",
            Some("https://img.example.test"),
            true,
        )
        .await;
        let svc = state.services().unwrap();
        let c = plain_client();
        let app_host = "app.example.test";
        let media_host = "img.example.test";

        // Login on app host (extract Secure cookies manually over loopback HTTP).
        let cfg_r = c
            .get(format!("{base}/api/v2/configs"))
            .header("Host", app_host)
            .send()
            .await
            .unwrap();
        assert_eq!(cfg_r.status(), StatusCode::OK);
        let csrf = extract_set_cookie(&cfg_r, "omi_csrf").unwrap();

        let login_r = c
            .post(format!("{base}/api/v2/login"))
            .header("Host", app_host)
            .header("Origin", "https://app.example.test")
            .header("Cookie", format!("omi_csrf={csrf}"))
            .header("X-CSRF-Token", &csrf)
            .json(&json!({ "account": "admin", "password": "AdminPassword!123" }))
            .send()
            .await
            .unwrap();
        assert_eq!(login_r.status(), StatusCode::OK);
        let sess = extract_set_cookie(&login_r, "omi_session").unwrap();
        let csrf = extract_set_cookie(&login_r, "omi_csrf").unwrap_or(csrf);
        let cookie_hdr = format!("omi_session={sess}; omi_csrf={csrf}");

        // Upload public PNG on app host -> URL uses img.example.test.
        let part = Part::bytes(build_test_png(100, 150, 200))
            .file_name("pub.png")
            .mime_str("image/png")
            .unwrap();
        let up_r = c
            .post(format!("{base}/api/v2/upload"))
            .header("Host", app_host)
            .header("Origin", "https://app.example.test")
            .header("Cookie", &cookie_hdr)
            .header("X-CSRF-Token", &csrf)
            .multipart(Form::new().text("visibility", "public").part("file", part))
            .send()
            .await
            .unwrap();
        let up_st = up_r.status();
        let up_v: Value = up_r.json().await.unwrap();
        assert_eq!(up_st, StatusCode::CREATED, "pub upload: {up_v}");
        let sk = jstr(&up_v, "/data/short_key");
        let photo_id = jstr(&up_v, "/data/id");
        let pub_url = jstr(&up_v, "/data/links/url");
        assert!(
            pub_url.starts_with("https://img.example.test/"),
            "expected media URL, got {pub_url}"
        );

        // GET /i/{sk} on app host -> 404.
        let app_img = c
            .get(format!("{base}/i/{sk}"))
            .header("Host", app_host)
            .send()
            .await
            .unwrap();
        assert_eq!(app_img.status(), StatusCode::NOT_FOUND);

        // GET /i/{sk} on media host -> 200 + strict headers + no Set-Cookie.
        let media_img = c
            .get(format!("{base}/i/{sk}"))
            .header("Host", media_host)
            .send()
            .await
            .unwrap();
        assert_eq!(media_img.status(), StatusCode::OK);
        assert_eq!(media_img.headers().get("x-content-type-options").unwrap(), "nosniff");
        assert_eq!(
            media_img.headers().get("content-security-policy").unwrap(),
            "default-src 'none'; sandbox"
        );
        assert_eq!(
            media_img.headers().get("cross-origin-resource-policy").unwrap(),
            "cross-origin"
        );
        assert_eq!(
            media_img.headers().get("content-disposition").unwrap(),
            &format!("inline; filename=\"{sk}.png\"")
        );
        assert!(media_img.headers().get(header::SET_COOKIE).is_none());

        // GET /api/v2/configs on media host -> 404.
        let media_api = c
            .get(format!("{base}/api/v2/configs"))
            .header("Host", media_host)
            .send()
            .await
            .unwrap();
        assert_eq!(media_api.status(), StatusCode::NOT_FOUND);

        // Private photo: cookie ignored on media host -> 403; signed URL -> 200.
        let ppart = Part::bytes(build_test_png(200, 100, 50))
            .file_name("priv.png")
            .mime_str("image/png")
            .unwrap();
        let pup_r = c
            .post(format!("{base}/api/v2/upload"))
            .header("Host", app_host)
            .header("Origin", "https://app.example.test")
            .header("Cookie", &cookie_hdr)
            .header("X-CSRF-Token", &csrf)
            .multipart(Form::new().text("visibility", "private").part("file", ppart))
            .send()
            .await
            .unwrap();
        assert_eq!(pup_r.status(), StatusCode::CREATED);
        let pup_v: Value = pup_r.json().await.unwrap();
        let psk = jstr(&pup_v, "/data/short_key");
        let signed_url = jstr(&pup_v, "/data/url");
        let priv_link_url = jstr(&pup_v, "/data/links/url");
        assert!(
            priv_link_url.starts_with("https://img.example.test/"),
            "priv_link_url={priv_link_url}"
        );
        assert!(
            signed_url.starts_with("https://img.example.test/i/private/"),
            "signed_url={signed_url}"
        );

        let priv_cookie = c
            .get(format!("{base}/i/{psk}"))
            .header("Host", media_host)
            .header("Cookie", format!("omi_session={sess}"))
            .send()
            .await
            .unwrap();
        assert_eq!(priv_cookie.status(), StatusCode::FORBIDDEN);

        let parsed_signed = url::Url::parse(&signed_url).unwrap();
        let signed_path_q = format!(
            "{}?{}",
            parsed_signed.path(),
            parsed_signed.query().unwrap_or("")
        );
        let priv_signed = c
            .get(format!("{base}{signed_path_q}"))
            .header("Host", media_host)
            .send()
            .await
            .unwrap();
        assert_eq!(priv_signed.status(), StatusCode::OK);
        assert_eq!(
            priv_signed.headers().get("cross-origin-resource-policy").unwrap(),
            "cross-origin"
        );
        assert!(priv_signed.headers().get(header::SET_COOKIE).is_none());

        // Tampered DB mime_type -> downgraded to application/octet-stream + attachment.
        for bad_mime in ["text/html", "image/svg+xml"] {
            exec_sql(
                &pool,
                "UPDATE file_blobs SET mime_type = $1 WHERE id = (SELECT blob_id FROM photo_routes WHERE short_key = $2)",
                &[&bad_mime, &sk],
            )
            .await;
            svc.photos.invalidate_delivery(std::slice::from_ref(&sk)).await;
            let _ = svc.cloud_cache.invalidate_photo(&sk);
            let r = c
                .get(format!("{base}/i/{sk}"))
                .header("Host", media_host)
                .send()
                .await
                .unwrap();
            assert_eq!(r.status(), StatusCode::OK);
            assert_eq!(
                r.headers().get(header::CONTENT_TYPE).unwrap(),
                "application/octet-stream",
                "tampered {bad_mime}"
            );
            assert_eq!(
                r.headers().get(header::CONTENT_DISPOSITION).unwrap(),
                "attachment; filename=\"download\"",
                "tampered {bad_mime}"
            );
        }

        // Violation preview headers.
        let photo_uuid = Uuid::parse_str(&photo_id).unwrap();
        let vid: String = scalar(
            &pool,
            "INSERT INTO violations_hot (photo_id, reason, review_status) VALUES ($1, 'test', 'pending') RETURNING id::text",
            &[&photo_uuid],
        )
        .await;
        let prev = c
            .get(format!("{base}/api/v2/admin/violations/{vid}/preview"))
            .header("Host", app_host)
            .header("Cookie", &cookie_hdr)
            .send()
            .await
            .unwrap();
        assert_eq!(prev.status(), StatusCode::OK);
        assert_eq!(
            prev.headers().get(header::CONTENT_DISPOSITION).unwrap(),
            "attachment; filename=\"preview\""
        );
        assert_eq!(
            prev.headers().get("content-security-policy").unwrap(),
            "default-src 'none'; sandbox"
        );
        assert_eq!(
            prev.headers().get("cross-origin-resource-policy").unwrap(),
            "same-origin"
        );
        assert_eq!(prev.headers().get("x-content-type-options").unwrap(), "nosniff");
        assert_eq!(
            prev.headers().get(header::CACHE_CONTROL).unwrap(),
            "private, no-store"
        );
        assert_eq!(
            prev.headers().get(header::CONTENT_TYPE).unwrap(),
            "application/octet-stream"
        );

        // Theme asset headers + host isolation.
        let td = data_dir.join("themes/tdom");
        std::fs::create_dir_all(&td).unwrap();
        std::fs::write(td.join("style.css"), b"body{}").unwrap();
        assert_eq!(
            c.get(format!("{base}/themes/tdom/style.css"))
                .header("Host", app_host)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::NOT_FOUND
        );
        let th_r = c
            .get(format!("{base}/themes/tdom/style.css"))
            .header("Host", media_host)
            .send()
            .await
            .unwrap();
        assert_eq!(th_r.status(), StatusCode::OK);
        assert_eq!(
            th_r.headers().get("content-security-policy").unwrap(),
            "default-src 'none'; sandbox"
        );
        assert_eq!(
            th_r.headers().get("cross-origin-resource-policy").unwrap(),
            "cross-origin"
        );
        assert_eq!(th_r.headers().get("x-content-type-options").unwrap(), "nosniff");
        assert!(th_r.headers().get(header::SET_COOKIE).is_none());

        // Remote storage url_prefix sharing OMI_SITE_URL origin -> 422.
        let same_origin = c
            .post(format!("{base}/api/v2/admin/storages"))
            .header("Host", app_host)
            .header("Origin", "https://app.example.test")
            .header("Cookie", &cookie_hdr)
            .header("X-CSRF-Token", &csrf)
            .json(&json!({
                "name": "SameOriginS3",
                "prefix": "sos3",
                "provider": "s3",
                "options": {
                    "access_key_id": "ak",
                    "secret_access_key": "sk",
                    "region": "us-east-1",
                    "bucket": "ok-bucket",
                    "url_prefix": "https://app.example.test/cdn"
                }
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(same_origin.status(), StatusCode::UNPROCESSABLE_ENTITY);

        handle.abort();
        state.close().await;
    })
    .await;
}
