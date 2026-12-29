#![expect(clippy::unwrap_used)]

use std::future::Future;
use std::io::{Cursor, Read};
use std::path::Path;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use bytes::Bytes;
use chrono::{Duration, Utc};
use image::{ImageFormat, Rgb, RgbImage};
use omi_core::config::SettingsStore;
use omi_core::crypto::{self, Cipher, URLSigner};
use omi_core::db::{
    PgPool, SeedParams, check_invariants, seed_initial_data, with_isolated_test_db,
};
use omi_core::model::{
    AI_TASK_TYPE_TAGS, BLOB_STATUS_ACTIVE, DRIVER_CATEGORY_AI, DRIVER_CATEGORY_HANDLE,
    DRIVER_CATEGORY_MAIL, DRIVER_CATEGORY_PROCESS, PHOTO_EXPORT_STATUS_COMPLETED,
    PHOTO_EXPORT_STATUS_FAILED, PHOTO_EXPORT_STATUS_RUNNING, PhotoCleaner, PhotoDTO,
    REPORT_STATUS_RESOLVED, REPORT_TARGET_PHOTO, SCAN_STATUS_BLOCKED, SCAN_STATUS_PASSED,
    SCAN_STATUS_SUSPECT, USER_STATUS_FROZEN, User, VISIBILITY_PRIVATE, VISIBILITY_PUBLIC,
};
use omi_core::policy::Evaluator as PolicyEvaluator;
use omi_drivers::scan::{
    BLOCKED_ACTION_DELETE, BLOCKED_ACTION_QUARANTINE, MODE_SYNC, ScanPolicy, ScanResult, Verdict,
};
use omi_media::cloud_query::{CloudProcessConfig, parse_cloud_query};
use omi_media::{
    CloudCache, HealthResponse, MediaEngine, MediaEngineConfig, MediaError, MediaProcessor,
    ProcessOutput, TransformOptions,
};
use serde_json::{Value, json};
use tempfile::{TempDir, tempdir};
use tokio_postgres::types::{FromSqlOwned, ToSql};
use uuid::Uuid;

use omi_svc_media::*;

const SITE: &str = "https://img.example.com";

struct TestEnv {
    pool: PgPool,
    cipher: Cipher,
    signer: URLSigner,
    jwt_secret: Vec<u8>,
    settings: Arc<SettingsStore>,
    sf: Arc<StorageFactory>,
    df: Arc<DriverFactory>,
    eval: PolicyEvaluator,
    media: Arc<MediaEngine>,
    cc: Arc<CloudCache>,
    data_dir: String,
    _tmp: TempDir,
    admin_id: String,
    storage_id: String,
    group_id: String,
}

impl TestEnv {
    fn p(&self) -> PgPool {
        self.pool.clone()
    }
    fn st(&self) -> Option<Arc<SettingsStore>> {
        Some(Arc::clone(&self.settings))
    }
    fn mp(&self) -> Option<Arc<dyn MediaProcessor>> {
        Some(Arc::clone(&self.media) as _)
    }
    fn sg(&self) -> Option<URLSigner> {
        Some(self.signer.clone())
    }
    fn auth(&self, c: bool) -> Arc<AuthService> {
        let cp = c.then(|| self.cipher.clone());
        AuthService::new(self.p(), self.st(), cp, None)
    }
    fn upload(&self, m: Option<Arc<dyn MediaProcessor>>, c: bool) -> UploadService {
        let (p, st, ev, sf) = (self.p(), self.st(), self.eval.clone(), self.sf.clone());
        let s = UploadService::new(p, st, ev, sf, m, &self.data_dir, SITE);
        if c {
            let df = Arc::new(DriverFactory::new(self.p(), self.cipher.clone()));
            df.bind_settings(&self.settings);
            s.with_driver_factory(df)
        } else {
            s
        }
    }
    fn photo(&self) -> Arc<PhotoService> {
        let (p, st, sf) = (self.p(), self.st(), Some(self.sf.clone()));
        let (cc, sg) = (Some(self.cc.clone()), self.sg());
        let s = Arc::new(PhotoService::new(p, st, sf, cc, None, sg, SITE));
        s.enable_delivery_cache();
        s
    }
    fn album(&self) -> AlbumService {
        AlbumService::new(self.p(), self.st(), self.eval.clone(), SITE)
    }
    fn exporter(&self) -> PhotoExporter {
        PhotoExporter::new(self.p(), self.sf.clone(), None, &self.data_dir)
    }
    async fn exec(&self, sql: &str, args: &[&(dyn ToSql + Sync)]) {
        let c = self.pool.get().await.unwrap();
        c.execute(sql, args).await.unwrap();
    }
    async fn q1<T: FromSqlOwned>(&self, sql: &str, args: &[&(dyn ToSql + Sync)]) -> T {
        let c = self.pool.get().await.unwrap();
        c.query_one(sql, args).await.unwrap().get(0)
    }
    async fn reg(&self, name: &str) -> User {
        let r = RegisterRequest {
            username: name.into(),
            email: format!("{name}@example.com"),
            password: "Password!123".into(),
            ..Default::default()
        };
        self.auth(false).register(r).await.unwrap()
    }
    async fn up(&self, s: &UploadService, u: &str, n: &str, vis: &str, b: Vec<u8>) -> PhotoDTO {
        let r = UploadRequest {
            user_id: u.into(),
            original_name: n.into(),
            visibility: vis.into(),
            ..Default::default()
        };
        s.upload_bytes(r, b).await.unwrap()
    }
    async fn add_drv(&self, cat: &str, name: &str, prov: &str, opts: &Value, def: bool) -> String {
        let enc = self.cipher.encrypt_json(opts).unwrap();
        let sql = "INSERT INTO drivers (category, name, provider, options_encrypted, is_enabled, is_default) VALUES ($1,$2,$3,$4,true,$5) RETURNING id::text";
        let id = self.q1(sql, &[&cat, &name, &prov, &enc, &def]).await;
        self.settings.invalidate("driver:*");
        id
    }
    async fn add_mock_mailer(&self) -> tokio::task::JoinHandle<()> {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let h = tokio::spawn(async move {
            let body = r#"{"MessageID":"mock-1"}"#;
            let resp = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            while let Ok((mut sock, _)) = listener.accept().await {
                let r = resp.clone();
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    let _n = sock.read(&mut buf).await.unwrap_or(0);
                    sock.write_all(r.as_bytes()).await.ok();
                });
            }
        });
        let opts = json!({
            "endpoint": format!("http://{addr}/email"),
            "server_token": "tok_pm",
            "from_address": "noreply@example.com",
            "from_name": "OMI",
        });
        self.add_drv(
            DRIVER_CATEGORY_MAIL,
            "Mock Postmark",
            "postmark",
            &opts,
            true,
        )
        .await;
        h
    }
    async fn clean(&self) {
        let rep = check_invariants(&self.pool).await.unwrap();
        assert_eq!(rep.total_violations, 0, "DB invariants violated: {rep:?}");
    }
}

async fn with_env<F: FnOnce(TestEnv) -> Fut, Fut: Future<Output = ()>>(tag: &str, f: F) {
    with_isolated_test_db(&format!("svcm_{tag}"), |pool, _| async move {
        let cipher = Cipher::from_hex(&crypto::generate_key_hex().unwrap()).unwrap();
        let tmp = tempdir().unwrap();
        let data_dir = tmp.path().to_string_lossy().into_owned();
        let sp = SeedParams {
            data_dir: data_dir.clone(),
            admin_username: "admin".into(),
            admin_email: "admin@example.com".into(),
            admin_password: "AdminPassword!123".into(),
            ..Default::default()
        };
        seed_initial_data(&pool, &cipher, sp).await.unwrap();
        let settings = Arc::new(SettingsStore::new(Some(pool.clone())));
        let ck = "captcha_enabled";
        settings.set("auth", ck, &false, false).await.unwrap();
        let sql = "SELECT (SELECT id::text FROM users WHERE username = 'admin'), \
                          (SELECT id::text FROM storages LIMIT 1), \
                          (SELECT id::text FROM groups WHERE is_default = true LIMIT 1)";
        let r = pool.get().await.unwrap().query_one(sql, &[]).await.unwrap();
        let mcfg = MediaEngineConfig {
            allowed_dirs: vec![tmp.path().to_path_buf()],
            ..Default::default()
        };
        f(TestEnv {
            sf: Arc::new(StorageFactory::new(pool.clone(), cipher.clone())),
            df: Arc::new(DriverFactory::new(pool.clone(), cipher.clone())),
            eval: PolicyEvaluator::new(pool.clone()),
            media: Arc::new(MediaEngine::new(mcfg)),
            cc: Arc::new(CloudCache::new(tmp.path().join("cloud_cache"))),
            jwt_secret: b"test-jwt-secret-32-bytes-minimum!!".to_vec(),
            signer: URLSigner::new(b"test-hmac-url-signer-secret-key!").unwrap(),
            pool,
            cipher,
            settings,
            data_dir,
            _tmp: tmp,
            admin_id: r.get(0),
            storage_id: r.get(1),
            group_id: r.get(2),
        })
        .await;
    })
    .await;
}

fn png(w: u32, h: u32, r: u8, g: u8, b: u8) -> Vec<u8> {
    let mut img = RgbImage::new(w, h);
    for (x, y, px) in img.enumerate_pixels_mut() {
        *px = Rgb([
            r.wrapping_add((x % 17) as u8),
            g.wrapping_add((y % 19) as u8),
            b,
        ]);
    }
    let mut buf = Cursor::new(Vec::new());
    img.write_to(&mut buf, ImageFormat::Png).unwrap();
    buf.into_inner()
}

fn exp_sig(raw: &str) -> (i64, String) {
    let u = url::Url::parse(raw).unwrap();
    let exp = u.query_pairs().find(|(k, _)| k == "exp").unwrap().1;
    let sig = u.query_pairs().find(|(k, _)| k == "sig").unwrap().1;
    (exp.parse().unwrap(), sig.into_owned())
}

fn uq(uid: &str, name: &str) -> UploadRequest {
    UploadRequest {
        user_id: uid.into(),
        original_name: name.into(),
        ..Default::default()
    }
}

struct FailMedia;
type MediaFut<'a> = Pin<Box<dyn Future<Output = Result<ProcessOutput, MediaError>> + Send + 'a>>;
impl MediaProcessor for FailMedia {
    fn process_bytes(&self, _: Bytes, _: TransformOptions) -> MediaFut<'_> {
        Box::pin(async { Err(MediaError::Unavailable("simulated crash".into())) })
    }
    fn process_local_file(&self, _: &Path, _: TransformOptions) -> MediaFut<'_> {
        Box::pin(async { Err(MediaError::Unavailable("simulated crash".into())) })
    }
    fn health(&self) -> HealthResponse {
        HealthResponse {
            status: "down".into(),
            version: "0.0.0".into(),
            max_pixels: 0,
        }
    }
}

#[tokio::test]
async fn factory_encryption_caching_and_invalidation() {
    with_env("factory", |env| async move {
        let (d1, st1) = env.sf.for_storage_id(&env.storage_id).await.unwrap();
        assert_eq!((d1.provider(), st1.id.as_str()), ("local", env.storage_id.as_str()));

        let root2 = Path::new(&env.data_dir).join("uploads_v2");
        let o = json!({"root_dir": root2.to_string_lossy(), "url_prefix": "/i"});
        let (enc2, sid) = (env.cipher.encrypt_json(&o).unwrap(), Uuid::parse_str(&env.storage_id).unwrap());
        env.exec("UPDATE storages SET options_encrypted = $2 WHERE id = $1", &[&sid, &enc2]).await;
        assert_eq!(env.sf.for_storage_id(&env.storage_id).await.unwrap().1.options, st1.options);

        env.sf.invalidate(&env.storage_id);
        let fresh = env.sf.for_storage_id(&env.storage_id).await.unwrap().1;
        let got = fresh.options.as_ref().and_then(|m| m.get("root_dir")).and_then(Value::as_str);
        assert_eq!(got, Some(root2.to_string_lossy().as_ref()));

        let o1 = json!({"base_url": "https://api.openai.com/v1", "api_key": "sk-v1", "vision_model": "gpt-4o-mini"});
        let ai_id = env.add_drv(DRIVER_CATEGORY_AI, "AI Test", "openai_compat", &o1, true).await;
        assert_eq!(env.df.ai_by_id(&ai_id).await.unwrap().1, ai_id);

        let o2 = json!({"base_url": "https://api.openai.com/v1", "api_key": "sk-v2", "vision_model": "gpt-4o"});
        let (enc_v2, aid) = (env.cipher.encrypt_json(&o2).unwrap(), Uuid::parse_str(&ai_id).unwrap());
        env.exec("UPDATE drivers SET options_encrypted = $2 WHERE id = $1", &[&aid, &enc_v2]).await;
        env.df.invalidate(&ai_id);
        let list = env.df.list_enabled_ai().await.unwrap();
        assert_eq!((list.len(), list[0].vision_model.as_str()), (1, "gpt-4o"));
    })
    .await;
}

#[tokio::test]
async fn auth_argon2id_bcrypt_rehash_otp_session_version_and_jti_revocation() {
    with_env("auth", |env| async move {
        let auth = env.auth(true);
        let tok = TokenService::with_auth_service(env.p(), Arc::clone(&auth));
        let u = env.reg("alice").await;
        let login = |acc, pw| auth.login(acc, pw, "", "", false);
        assert_eq!(u.session_version, 1);
        assert_eq!(login("alice", "Password!123").await.unwrap().id, u.id);

        let legacy = bcrypt::hash("LegacyPass!987", 4).unwrap();
        let uid = Uuid::parse_str(&u.id).unwrap();
        let psql = "UPDATE users SET password_hash = $2 WHERE id = $1";
        env.exec(psql, &[&uid, &legacy]).await;
        login("alice@example.com", "LegacyPass!987").await.unwrap();
        let qsql = "SELECT password_hash FROM users WHERE id = $1";
        let hash: String = env.q1(qsql, &[&uid]).await;
        assert!(hash.starts_with("$argon2id$"), "got {hash}");

        let (em, ev) = ("alice@example.com", "reset_password");
        // AUTH-01: missing mail driver fails closed with 503 MAIL_NOT_CONFIGURED and resets cooldown.
        let nc = auth
            .send_verify_code_verified("mail", em, ev)
            .await
            .unwrap_err();
        assert_eq!((nc.code.as_str(), nc.status), ("MAIL_NOT_CONFIGURED", 503));
        let _mail_h = env.add_mock_mailer().await;
        let auth_mail = env.auth(true);
        let send = || auth_mail.send_verify_code_verified("mail", em, ev);
        let otp = send().await.unwrap();
        assert_eq!(otp.len(), 6);
        let cd = send().await.unwrap_err();
        assert_eq!((cd.code.as_str(), cd.status), ("TOO_MANY_REQUESTS", 429));
        let vc = |c| auth_mail.verify_and_consume_code(em, ev, c);
        for code in ["000000"; 5].into_iter().chain([otp.as_str()]) {
            assert_eq!(vc(code).await.unwrap_err().code, "INVALID_CODE");
        }
        _mail_h.abort();

        let (sec, ttl) = (&env.jwt_secret, Duration::hours(2));
        let issue = |v| {
            let (id, un, rl) = (&u.id, &u.username, &u.role);
            crypto::issue_session_jwt_with_version(sec, id, un, rl, v, ttl).unwrap()
        };
        let jwt1 = issue(1);
        let c1 = auth.verify_session_jwt(sec, &jwt1).await.unwrap();
        auth.logout(&u.id, &c1.jti, None, false).await.unwrap();
        let e = auth.verify_session_jwt(sec, &jwt1).await.unwrap_err();
        assert_eq!(e.code, "INVALID_TOKEN");

        let (jwt2, rd) = (issue(1), ["photos:read".into()]);
        let (_, pat) = tok.create(&u.id, "cli", &rd, None).await.unwrap();
        assert!(pat.starts_with("omi_") && auth.authenticate_pat(&pat).await.is_ok());
        let (old_pw, new_pw) = ("LegacyPass!987", "BrandNewPass!2026");
        auth.change_password(&u.id, old_pw, new_pw).await.unwrap();
        assert!(auth.verify_session_jwt(sec, &jwt2).await.is_err());
        assert!(auth.authenticate_pat(&pat).await.is_err());
        auth.verify_session_jwt(sec, &issue(2)).await.unwrap();

        let fsql = "UPDATE users SET status = $2 WHERE id = $1";
        env.exec(fsql, &[&uid, &USER_STATUS_FROZEN]).await;
        auth.invalidate_user_auth(&u.id).await;
        assert_eq!(
            login("alice", new_pw).await.unwrap_err().code,
            "ACCOUNT_FROZEN"
        );
        assert!(auth.verify_session_jwt(sec, &issue(2)).await.is_err());

        let bob = env.reg("bob").await;
        let abs = ["upload:*".into(), "photos:read".into()];
        let (tm, pat_b) = tok.create(&bob.id, "up", &abs, None).await.unwrap();
        let ab = auth.authenticate_pat(&pat_b).await.unwrap().abilities;
        let has = |a| TokenService::has_ability(&ab, a);
        assert!(has("upload:create") && !has("admin:users"));
        tok.delete(&bob.id, &tm.id).await.unwrap();
        assert!(auth.authenticate_pat(&pat_b).await.is_err());
    })
    .await;
}

#[tokio::test]
async fn upload_precheck_dedup_privacy_fail_closed_ssrf_chunked_and_quota() {
    with_env("upload", |env| async move {
        let (ua, ub) = (env.reg("user_a").await, env.reg("user_b").await);
        let upload = env.upload(env.mp(), true);
        let img = png(64, 48, 40, 120, 200);
        let sha = crypto::sha256_hex(&img);

        let a1 = env.up(&upload, &ua.id, "hero.png", VISIBILITY_PUBLIC, img.clone()).await;
        assert_eq!((a1.width, a1.height, a1.thumbhash.is_empty()), (64, 48, false));

        let pre = |uid: &str, name: &str| PrecheckRequest {
            user_id: uid.into(),
            sha256: sha.clone(),
            original_name: name.into(),
            size_bytes: img.len() as i64,
            visibility: VISIBILITY_PUBLIC.into(),
            ..Default::default()
        };
        let pa = upload.precheck(pre(&ua.id, "hero_copy.png")).await.unwrap();
        assert!(pa.hit && pa.photo.as_ref().unwrap().blob_id == a1.blob_id);
        let pb = upload.precheck(pre(&ub.id, "probe.png")).await.unwrap();
        assert!(!pb.hit && pb.photo.is_none());

        let wm_opts = json!({"strip_exif": true, "watermark_type": "text", "watermark_text": "CONFIDENTIAL", "watermark_position": "bottom-right", "watermark_opacity": 0.6});
        env.add_drv(DRIVER_CATEGORY_HANDLE, "Strip+WM", "local", &wm_opts, true).await;
        let img2 = png(80, 60, 200, 50, 30);
        let fail_mp: Arc<dyn MediaProcessor> = Arc::new(FailMedia);
        for svc in [env.upload(None, true), env.upload(Some(fail_mp), true)] {
            let e = svc.upload_bytes(uq(&ua.id, "s.png"), img2.clone()).await.unwrap_err();
            assert_eq!((e.code.as_str(), e.status), ("MEDIA_ENGINE_UNAVAILABLE", 503));
        }
        let wm = env.up(&upload, &ua.id, "wm.png", "", img2.clone()).await;
        assert_eq!((wm.width, wm.height), (80, 60));
        assert_ne!(wm.sha256, crypto::sha256_hex(&img2));

        for url in [
            "http://127.0.0.1:80/s.png",
            "http://169.254.169.254/latest/meta-data/",
            "http://[::ffff:127.0.0.1]/a.png",
            "file:///etc/passwd",
        ] {
            let e = upload.upload_remote_url(uq(&ua.id, ""), url).await.unwrap_err();
            assert_eq!(e.code, "REMOTE_URL_BLOCKED");
        }

        let uid_b = Uuid::parse_str(&ub.id).unwrap();
        env.exec("UPDATE users SET base_capacity = used_capacity + 10 WHERE id = $1", &[&uid_b]).await;
        assert_eq!(upload.upload_bytes(uq(&ub.id, "big.png"), png(40, 40, 1, 2, 3)).await.unwrap_err().code, "QUOTA_EXCEEDED");
        env.clean().await;
    })
    .await;
}

#[tokio::test]
async fn photo_lifecycle_signed_urls_and_photo_cleaner_trait() {
    with_env("photo", |env| async move {
        let (alice, bob) = (env.reg("alice").await, env.reg("bob").await);
        let (a, b) = (alice.id.as_str(), bob.id.as_str());
        let (up, ps, als) = (env.upload(env.mp(), false), env.photo(), env.album());
        let al = als.create_album(a, "Trips", "Summer", true).await.unwrap();
        let img = png(40, 30, 250, 120, 40);
        let p = env.up(&up, a, "sunset.png", VISIBILITY_PRIVATE, img).await;
        let priv_dto = ps.get_photo(&p.id, a, false).await.unwrap();

        let patch = PhotoUpdatePatch {
            title: Some("Golden Sunset".into()),
            description: Some("Pacific coast".into()),
            visibility: Some(VISIBILITY_PUBLIC.into()),
            tags: Some(vec!["sunset".into(), "ocean".into()]),
        };
        let upd = ps.update_photo(&p.id, a, false, patch).await.unwrap();
        assert!(upd.title == "Golden Sunset" && upd.tags == ["ocean", "sunset"]);

        let pid = std::slice::from_ref(&p.id);
        let mv = |u| ps.move_photos_to_album(pid, Some(&al.id), u, false);
        assert_eq!((mv(b).await.unwrap(), mv(a).await.unwrap()), (0, 1));

        let (sk, ttl) = (p.short_key.as_str(), Duration::minutes(10));
        let (exp, sig) = exp_sig(&priv_dto.url);
        ps.verify_private_url(sk, exp, &sig).unwrap();
        let e = ps.verify_private_url(sk, exp, "bad_sig").unwrap_err();
        assert_eq!(e.code, "INVALID_SIGNATURE");

        let q = "fit=cover&w=320";
        let cu = ps.generate_cloud_url(sk, &p.ext, q, ttl).await.unwrap();
        let (cexp, csig) = exp_sig(&cu);
        ps.verify_cloud_url(sk, q, cexp, &csig).unwrap();
        let bad = ps.verify_cloud_url(sk, "fit=cover&w=640", cexp, &csig);
        assert!(bad.is_err());

        let cleaner: Arc<dyn PhotoCleaner> = ps.clone();
        let flt = PhotoListFilter::default;
        let cnt = || async { ps.list_user_photos(a, flt()).await.unwrap().1 };
        // CE-B1: soft-delete permanently removes from user listing (unrouted restore_photos deleted).
        assert_eq!(cleaner.delete_photos(pid, a, false).await.unwrap(), 1);
        assert_eq!(cnt().await, 0);

        let (drv, _) = env.sf.for_storage_id(&env.storage_id).await.unwrap();
        assert!(drv.exists(&p.object_key).await.unwrap());
        assert_eq!(ps.hard_delete_photos(pid, a, false).await.unwrap(), 1);
        assert!(!drv.exists(&p.object_key).await.unwrap());
        env.clean().await;
    })
    .await;
}

#[tokio::test]
async fn album_cover_idor_password_unlock_explore_and_share_contracts() {
    with_env("album_share", |env| async move {
        let (alice, bob) = (env.reg("alice").await, env.reg("bob").await);
        let gid = Uuid::parse_str(&env.group_id).unwrap();
        let sql = "UPDATE groups SET options = jsonb_set(options, '{allow_album_password}', 'true'::jsonb) WHERE id = $1";
        env.exec(sql, &[&gid]).await;
        env.settings.invalidate("group:*");

        let (up, als) = (env.upload(env.mp(), false), env.album());
        let ex = ExploreService::new(env.p(), env.st(), env.sg(), SITE);
        let sh = ShareService::new(env.p(), env.st(), env.sg(), SITE);
        let al = als.create_album(&alice.id, "Secret Film", "35mm", true).await.unwrap();
        let r_in = UploadRequest {
            user_id: alice.id.clone(),
            original_name: "in.png".into(),
            visibility: VISIBILITY_PUBLIC.into(),
            album_id: al.id.clone(),
            ..Default::default()
        };
        let p_in = up.upload_bytes(r_in, png(30, 30, 10, 20, 30)).await.unwrap();
        let p_out = env.up(&up, &alice.id, "out.png", VISIBILITY_PUBLIC, png(30, 30, 40, 50, 60)).await;
        let p_bob = env.up(&up, &bob.id, "bob.png", VISIBILITY_PUBLIC, png(30, 30, 70, 80, 90)).await;

        for bad in [&p_bob.id, &p_out.id] {
            assert_eq!(als.update_album(&al.id, &alice.id, false, None, None, None, Some(bad)).await.unwrap_err().code, "FORBIDDEN");
        }
        let upd = als.update_album(&al.id, &alice.id, false, None, None, None, Some(&p_in.id)).await.unwrap();
        assert_eq!(upd.cover_photo_id.as_deref(), Some(p_in.id.as_str()));

        als.set_password(&al.id, &alice.id, false, "pass1234").await.unwrap();
        let ids: Vec<String> = ex.list_photos("", 1, 50, "", "", "").await.unwrap().0.into_iter().map(|i| i.photo.id).collect();
        assert!(!ids.contains(&p_in.id) && ids.contains(&p_out.id));

        let locked = ex.get_album_detail(&al.id, "", false, false, 1, 20).await.unwrap();
        assert!(locked.locked && locked.photos.is_empty());
        let jwt = als.unlock_with_jwt(&env.jwt_secret, &al.id, "pass1234", Duration::hours(1)).await.unwrap();
        assert!(!crypto::parse_unlock_jwt(&env.jwt_secret, &jwt).unwrap().albums.is_empty());
        let open = ex.get_album_detail(&al.id, "", false, true, 1, 20).await.unwrap();
        assert!(!open.locked && open.photos.len() == 1 && open.photos[0].id == p_in.id);

        assert_eq!(ex.toggle_like(&bob.id, "photo", &p_out.id).await.unwrap(), (1, true));
        assert_eq!(ex.toggle_like(&bob.id, "photo", &p_out.id).await.unwrap(), (0, false));

        let req = ShareUpsertRequest {
            title: "Press Kit".into(),
            password: Some("share999".into()),
            photo_ids: Some(vec![p_out.id.clone()]),
            album_ids: Some(vec![al.id.clone()]),
            ..Default::default()
        };
        let share = sh.create_share(&alice.id, req).await.unwrap();
        assert!(share.has_password);
        let (sv_l, inc_l) = sh.view_share(&share.slug, "", false, false, false, 1, 20).await.unwrap();
        assert!(sv_l.locked && sv_l.photos.is_empty() && sv_l.albums.is_empty() && !inc_l);
        assert!(sh.verify_password(&share.slug, "share999").await.unwrap().1);
        let (sv_o, inc_o) = sh.view_share(&share.slug, "", false, true, false, 1, 20).await.unwrap();
        assert!(!sv_o.locked && sv_o.photos.len() == 2 && sv_o.albums.len() == 1 && inc_o);

        let ereq = ShareUpsertRequest {
            title: "Old".into(),
            expires_at: Some(Utc::now() - Duration::minutes(5)),
            photo_ids: Some(vec![p_out.id.clone()]),
            ..Default::default()
        };
        let es = sh.create_share(&alice.id, ereq).await.unwrap();
        let ee = sh.view_share(&es.slug, "", false, true, false, 1, 20).await.unwrap_err();
        assert_eq!((ee.code.as_str(), ee.status), ("SHARE_EXPIRED", 410));
        env.clean().await;
    })
    .await;
}

#[tokio::test]
async fn moderation_quarantine_restore_cloud_cache_invalidation_and_reports() {
    with_env("moderation", |env| async move {
        let alice = env.reg("alice").await;
        let (a, up, ps) = (alice.id.as_str(), env.upload(env.mp(), false), env.photo());
        let (p, st, sg) = (env.p(), env.st(), env.sg());
        let (cp, sf) = (Some(env.cipher.clone()), Some(env.sf.clone()));
        let (pso, cc) = (Some(ps.clone()), Some(env.cc.clone()));
        let ms = ModerationService::new(p, st, cp, sf, pso, cc, None, sg, SITE);
        let (rs, pub_v) = (ReportService::new(env.p()), VISIBILITY_PUBLIC);
        let img = png(48, 48, 120, 60, 200);
        let p = env.up(&up, a, "check.png", pub_v, img.clone()).await;

        let cfg = CloudProcessConfig::default();
        let spec = parse_cloud_query([("w", "24")], &cfg).unwrap().unwrap();
        let (mp, sk, cc) = (env.media.as_ref(), &p.short_key, &env.cc);
        let ok = || async { Ok::<_, &str>(img.clone()) };
        let err = || async { Err::<Vec<u8>, _>("hit") };
        let c1 = cc.get_or_transform(sk, &spec, &cfg, mp, ok).await.unwrap();
        let c2 = cc.get_or_transform(sk, &spec, &cfg, mp, err).await.unwrap();
        assert!(!c1.cache_hit && c2.cache_hit);

        let pol = ScanPolicy {
            driver_id: String::new(),
            provider: "mock".into(),
            mode: MODE_SYNC.into(),
            blocked_action: BLOCKED_ACTION_QUARANTINE.into(),
            suspect_action: "review".into(),
            ..Default::default()
        };
        let v = ScanResult {
            verdict: Verdict::Blocked,
            reason: "policy violation".into(),
            confidence: 0.99,
            raw: None,
        };
        let vst = ms.apply_verdict(&p.id, &pol, &v).await.unwrap();
        assert_eq!(vst, SCAN_STATUS_BLOCKED);

        let (drv, _) = env.sf.for_storage_id(&env.storage_id).await.unwrap();
        let qk = format!("quarantine/{}", p.object_key);
        assert!(!drv.exists(&p.object_key).await.unwrap() && drv.exists(&qk).await.unwrap());

        let fetches = Arc::new(AtomicUsize::new(0));
        let fc = Arc::clone(&fetches);
        cc.get_or_transform(sk, &spec, &cfg, mp, move || async move {
            fc.fetch_add(1, Ordering::SeqCst);
            Ok::<_, &str>(img.clone())
        })
        .await
        .unwrap();
        assert_eq!(fetches.load(Ordering::SeqCst), 1);

        let (viols, total_v) = ms.list_violations(1, 20, "pending", "").await.unwrap();
        assert_eq!(total_v, 1);
        let vid = &viols[0].id;
        assert!(!ms.read_violation_preview(vid).await.unwrap().0.is_empty());

        ms.restore_violation(vid, false).await.unwrap();
        assert!(drv.exists(&p.object_key).await.unwrap());
        let rec = ps.lookup_delivery(sk).await.unwrap();
        assert!(rec.scan_status == SCAN_STATUS_PASSED && rec.blob_status == BLOB_STATUS_ACTIVE);

        // CE-I2.1 regression (NoUseAfterFree): restoring a violation whose photo route was
        // deleted (blob orphaned) MUST NEVER revive the orphan blob or move quarantine bytes
        // back to main object_key.
        let img_uaf = png(24, 24, 33, 66, 99);
        let p_uaf = env.up(&up, a, "uaf.png", pub_v, img_uaf).await;
        assert_eq!(
            ms.apply_verdict(&p_uaf.id, &pol, &v).await.unwrap(),
            SCAN_STATUS_BLOCKED
        );
        let (viols_uaf, _) = ms.list_violations(1, 20, "pending", "").await.unwrap();
        let v_uaf_id = viols_uaf
            .iter()
            .find(|x| x.photo_id == p_uaf.id)
            .expect("uaf violation")
            .id
            .clone();
        ps.delete_photos(std::slice::from_ref(&p_uaf.id), a, false)
            .await
            .unwrap();
        ms.restore_violation(&v_uaf_id, false).await.ok();
        assert!(
            !drv.exists(&p_uaf.object_key).await.unwrap(),
            "CE-I2.1: restore_violation must not move orphaned quarantine bytes back to main"
        );
        let uaf_pid = Uuid::parse_str(&p_uaf.id).unwrap();
        let (uaf_del, uaf_scan, uaf_bs, uaf_rc): (bool, String, String, i32) = {
            let c = env.pool.get().await.unwrap();
            let row = c
                .query_one(
                    "SELECT pr.is_deleted, pr.scan_status, fb.status, fb.ref_count \
                     FROM photo_routes pr JOIN file_blobs fb ON fb.id = pr.blob_id \
                     WHERE pr.id = $1",
                    &[&uaf_pid],
                )
                .await
                .unwrap();
            (row.get(0), row.get(1), row.get(2), row.get(3))
        };
        assert!(
            uaf_del && uaf_scan == SCAN_STATUS_BLOCKED && uaf_bs == "orphan" && uaf_rc == 0,
            "CE-I2.1: deleted photo blob must remain orphaned/blocked (got del={uaf_del} scan={uaf_scan} status={uaf_bs} rc={uaf_rc})"
        );

        let img2 = png(32, 32, 9, 8, 7);
        let p2 = env.up(&up, a, "manual.png", pub_v, img2.clone()).await;

        // CE-G3 regression: wildcard invalidation (`photo:*` and `*`) via SettingsStore MUST
        // evict BOTH PhotoService::delivery_cache (bumping epoch) AND CloudCache.
        let sk2 = &p2.short_key;
        assert_eq!(ps.lookup_delivery(sk2).await.unwrap().visibility, pub_v);
        let ok2 = || {
            let bytes = img2.clone();
            async move { Ok::<_, &str>(bytes) }
        };
        let c_warm = cc.get_or_transform(sk2, &spec, &cfg, mp, ok2).await.unwrap();
        assert!(!c_warm.cache_hit);
        assert!(cc.get_or_transform(sk2, &spec, &cfg, mp, err).await.unwrap().cache_hit);
        let ep_before = ps.delivery_invalidation_epoch();
        env.settings.invalidate("photo:*");
        assert!(
            ps.delivery_invalidation_epoch() > ep_before,
            "CE-G3: photo:* must bump delivery_invalidation_epoch"
        );
        let c_after_pw = cc.get_or_transform(sk2, &spec, &cfg, mp, ok2).await.unwrap();
        assert!(!c_after_pw.cache_hit, "CE-G3: photo:* must invalidate CloudCache");
        assert!(cc.get_or_transform(sk2, &spec, &cfg, mp, err).await.unwrap().cache_hit);
        env.settings.invalidate("*");
        let c_after_star = cc.get_or_transform(sk2, &spec, &cfg, mp, ok2).await.unwrap();
        assert!(!c_after_star.cache_hit, "CE-G3: * must invalidate CloudCache");

        // CE-G4 regression: update_photo visibility flip (public -> private) MUST evict BOTH
        // delivery_cache and CloudCache even if a subsequent rehydrate step errors out.
        let img_g4 = png(28, 28, 11, 22, 33);
        let p_g4 = env.up(&up, a, "vis_g4.png", pub_v, img_g4.clone()).await;
        let sk4 = &p_g4.short_key;
        assert_eq!(ps.lookup_delivery(sk4).await.unwrap().visibility, pub_v);
        let ok4 = || {
            let bytes = img_g4.clone();
            async move { Ok::<_, &str>(bytes) }
        };
        let _ = cc.get_or_transform(sk4, &spec, &cfg, mp, ok4).await.unwrap();
        assert!(cc.get_or_transform(sk4, &spec, &cfg, mp, err).await.unwrap().cache_hit);
        let p_g4_uuid = Uuid::parse_str(&p_g4.id).unwrap();
        env.exec(
            "DELETE FROM photo_details_hot WHERE photo_id = $1",
            &[&p_g4_uuid],
        )
        .await;
        env.exec(
            "UPDATE photo_routes SET detail_tier = 'cold' WHERE id = $1",
            &[&p_g4_uuid],
        )
        .await;
        // M05: atomic update_photo rolls back visibility if cold detail rehydration fails.
        assert!(
            ps.update_photo(
                &p_g4.id,
                a,
                false,
                PhotoUpdatePatch {
                    visibility: Some(VISIBILITY_PRIVATE.into()),
                    title: Some("trigger-cold-rehydrate".into()),
                    ..Default::default()
                },
            )
            .await
            .is_err()
        );
        assert_eq!(
            ps.lookup_delivery(sk4).await.unwrap().visibility,
            pub_v,
            "M05: visibility must not change when detail update fails"
        );
        // CE-G4: once visibility flip commits, both delivery_cache and CloudCache invalidate immediately.
        ps.update_photo(
            &p_g4.id,
            a,
            false,
            PhotoUpdatePatch {
                visibility: Some(VISIBILITY_PRIVATE.into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(
            ps.lookup_delivery(sk4).await.unwrap().visibility,
            VISIBILITY_PRIVATE,
            "CE-G4: delivery_cache must immediately reflect private visibility after commit"
        );
        let c_after_g4 = cc.get_or_transform(sk4, &spec, &cfg, mp, ok4).await.unwrap();
        assert!(
            !c_after_g4.cache_hit,
            "CE-G4: CloudCache must be invalidated after visibility flip"
        );
        // Cleanly soft-delete p_g4 so hot/cold detail invariant checks remain clean.
        ps.delete_photos(std::slice::from_ref(&p_g4.id), a, false)
            .await
            .unwrap();

        let sus = SCAN_STATUS_SUSPECT;
        ps.admin_update_scan_status(&p2.id, sus).await.unwrap();

        let tp = REPORT_TARGET_PHOTO;
        let rep = rs.create_report(Some(a), tp, &p.id, "spam").await.unwrap();
        let res = rs.list_admin_reports(1, 20, "pending", "", "").await;
        let (reps, tr) = res.unwrap();
        assert_eq!((tr, reps[0].id.as_str()), (1, rep.id.as_str()));
        let res = rs.update_status(&rep.id, REPORT_STATUS_RESOLVED).await;
        res.unwrap();
        rs.delete(&rep.id).await.unwrap();
        env.clean().await;
    })
    .await;
}

#[tokio::test]
async fn rehandle_cow_orphan_gc_and_ai_task_workflow() {
    with_env("rehandle_gc_ai", |env| async move {
        let alice = env.reg("alice").await;
        let (upload, ps) = (env.upload(env.mp(), false), env.photo());
        let (sf, cc) = (Some(env.sf.clone()), Some(env.cc.clone()));
        let rh = RehandleService::new(
            env.p(), env.st(), Some(env.cipher.clone()), sf.clone(), env.mp(),
            env.eval.clone(), cc, Some(ps.clone()), None,
        );
        let orph = OrphanService::new(env.p(), sf, None);
        let ai = AITaskService::new(
            env.p(), env.st(), env.cipher.clone(), env.sf.clone(), Some(ps.clone()), env.mp(), None, SITE,
        );

        let img = png(128, 96, 80, 140, 200);
        let p1 = env.up(&upload, &alice.id, "dup1.png", "", img.clone()).await;
        let p2 = env.up(&upload, &alice.id, "dup2.png", "", img).await;
        assert_eq!(p1.blob_id, p2.blob_id);

        let h_opts = json!({"max_width": 64, "target_format": "webp", "quality": 80, "strip_exif": true});
        let hid = env.add_drv(DRIVER_CATEGORY_HANDLE, "WebP 64", "local", &h_opts, false).await;

        rh.rehandle_photo(&p1.id, &hid).await.unwrap();
        let p1a = ps.get_photo(&p1.id, &alice.id, false).await.unwrap();
        let p2a = ps.get_photo(&p2.id, &alice.id, false).await.unwrap();
        assert!(p1a.blob_id != p2a.blob_id && p1a.width <= 64);
        assert_eq!((p1a.ext.as_str(), p2a.ext.as_str()), ("webp", "png"));

        ps.delete_photos(std::slice::from_ref(&p2.id), &alice.id, false).await.unwrap();
        // Migration 0010 (`orphaned_at` grace-window) regression: even when `created_at` is 30 days
        // old, a blob that JUST became orphaned (`orphaned_at = now()`) MUST NOT be swept by a 10m
        // grace scan; only once `orphaned_at` ages past the grace window may it be reclaimed!
        env.pool
            .get()
            .await
            .unwrap()
            .execute(
                "UPDATE file_blobs SET created_at = now() - interval '30 days' WHERE id::text = $1",
                &[&p2a.blob_id],
            )
            .await
            .unwrap();
        assert_eq!(
            orph.scan_and_enqueue_orphans_older_than(100, Some(std::time::Duration::from_secs(600)))
                .await
                .unwrap(),
            0,
            "Migration 0010: freshly orphaned old blob must respect orphaned_at grace window"
        );
        assert_eq!(orph.sweep_orphans(100).await.unwrap(), 1);
        let (drv, _) = env.sf.for_storage_id(&env.storage_id).await.unwrap();
        assert!(!drv.exists(&p2a.object_key).await.unwrap() && drv.exists(&p1a.object_key).await.unwrap());

        let a_opts = json!({"base_url": "https://api.openai.com/v1", "api_key": "sk-test", "vision_model": "gpt-4o-mini"});
        let ai_id = env.add_drv(DRIVER_CATEGORY_AI, "OpenAI", "openai_compat", &a_opts, true).await;
        let drvs = ai.list_enabled_drivers().await.unwrap();
        assert_eq!((drvs.len(), drvs[0].id.as_str()), (1, ai_id.as_str()));

        let t = ai.enqueue_task(&alice.id, false, &p1.id, &ai_id, AI_TASK_TYPE_TAGS, "").await.unwrap();
        assert_eq!(ai.get_task(&t.id, &alice.id, false).await.unwrap().id, t.id);
        let (tasks, total) = ai.list_tasks(&alice.id, false, &p1.id, 1, 20).await.unwrap();
        assert_eq!((total, tasks[0].id.as_str()), (1, t.id.as_str()));
        env.clean().await;
    })
    .await;
}

#[tokio::test]
async fn photo_exporter_zip64_formula_sanitization_multipart_resume_and_initiator_only_download() {
    with_env("exporter", |env| async move {
        use DownloadTarget::*;
        let (target, admin2) = (env.reg("exportee").await, env.reg("admin2").await);
        let up = env.upload(env.mp(), false);
        let evil = r#"=HYPERLINK("http://evil.com","click").png"#;
        let img = png(64, 64, 20, 180, 220);
        let ph = env.up(&up, &target.id, evil, VISIBILITY_PUBLIC, img).await;

        let (ex, aid, tid) = (env.exporter(), &env.admin_id, &target.id);
        let exp = ex.create_export(aid, tid, None).await.unwrap();
        ex.run_export(&exp.id).await.unwrap();
        let d = ex.get_export(&exp.id).await.unwrap();
        let ok_t = (d.status.as_str(), d.processed_photos, d.failed_photos);
        assert_eq!(ok_t, (PHOTO_EXPORT_STATUS_COMPLETED, 1, 0));

        let forb = ex.open_download(&exp.id, &admin2.id).await.unwrap_err();
        assert_eq!((forb.code.as_str(), forb.status), ("EXPORT_FORBIDDEN", 403));
        let LocalFile { path: zip_path, .. } = ex.open_download(&exp.id, aid).await.unwrap() else {
            panic!("expected LocalFile");
        };
        let mut ar = zip::ZipArchive::new(std::fs::File::open(&zip_path).unwrap()).unwrap();
        assert_eq!(ar.len(), 3);
        let mut buf = Vec::new();
        let mut mf = ar.by_name("manifest.csv").unwrap();
        mf.read_to_end(&mut buf).unwrap();
        assert!(buf.starts_with(&[0xEF, 0xBB, 0xBF]));
        let txt = std::str::from_utf8(&buf[3..]).unwrap();
        assert!(txt.contains(r#"'=HYPERLINK(""#) && txt.contains(&ph.short_key));

        let fo = Arc::new(AtomicUsize::new(0));
        let mut rexp = env.exporter();
        rexp.part_size = 512;
        rexp.on_after_upload_part = Some(Arc::new(move |n| {
            if n == 1 && fo.fetch_add(1, Ordering::SeqCst) == 0 {
                Err("simulated crash".into())
            } else {
                Ok(())
            }
        }));
        let sid = Some(env.storage_id.as_str());
        let e2 = rexp.create_export(aid, tid, sid).await.unwrap();
        assert!(rexp.run_export(&e2.id).await.is_err());
        let f = rexp.get_export(&e2.id).await.unwrap();
        assert!(f.status == PHOTO_EXPORT_STATUS_FAILED && f.checkpoint.parts.len() == 1);
        assert!(!f.checkpoint.multipart_id.is_empty());

        rexp.retry_export(&e2.id).await.unwrap();
        rexp.run_export(&e2.id).await.unwrap();
        let st2 = rexp.get_export(&e2.id).await.unwrap().status;
        assert_eq!(st2, PHOTO_EXPORT_STATUS_COMPLETED);
        let dl2 = rexp.open_download(&e2.id, aid).await.unwrap();
        assert!(matches!(dl2, Stream { .. } | Redirect { .. }));
        rexp.delete_export(&e2.id).await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn live_pg19_blob_refcount_and_capacity_conservation_state_machine() {
    with_env("prop_state", |env| async move {
        let mut uids = Vec::new();
        for i in 0..3 {
            uids.push(env.reg(&format!("propuser{i}")).await.id);
        }
        let (up, ps) = (env.upload(env.mp(), false), env.photo());
        let orph = OrphanService::new(env.p(), Some(env.sf.clone()), None);
        let corpus = [
            png(24, 24, 10, 20, 30),
            png(32, 24, 100, 150, 200),
            png(20, 40, 220, 80, 40),
        ];
        let mut seed: u64 = 0x5EED_CAFE_1234_5678;
        let mut next = || {
            let (a, c) = (6_364_136_223_846_793_005, 1_442_695_040_888_963_407);
            seed = seed.wrapping_mul(a).wrapping_add(c);
            seed
        };
        let mut created: Vec<(String, String)> = Vec::new();
        for step in 0..30 {
            let op = next() % 5;
            let uid = uids[(next() as usize) % uids.len()].clone();
            let img = &corpus[(next() as usize) % corpus.len()];
            match op {
                0 | 1 => {
                    let n = format!("s_{step}.png");
                    let dto = env.up(&up, &uid, &n, VISIBILITY_PUBLIC, img.clone()).await;
                    created.push((dto.id, uid));
                }
                2 if !created.is_empty() => {
                    let (pid, owner) = created[(next() as usize) % created.len()].clone();
                    ps.delete_photos(&[pid], &owner, false).await.unwrap();
                }
                3 => {
                    let pr = PrecheckRequest {
                        user_id: uid.clone(),
                        sha256: crypto::sha256_hex(img),
                        original_name: format!("pre_{step}.png"),
                        size_bytes: img.len() as i64,
                        ..Default::default()
                    };
                    if let Some(dto) = up.precheck(pr).await.unwrap().photo {
                        created.push((dto.id, uid));
                    }
                }
                _ => drop(orph.sweep_orphans(100).await.unwrap()),
            }
            env.clean().await;
        }
    })
    .await;
}

#[tokio::test]
async fn ce_auth_and_unlock_security_regressions() {
    with_env("ce_auth_sec", |env| async move {
        let auth1 = env.auth(true);
        let u = env.reg("secuser").await;
        let sec = &env.jwt_secret;
        let jwt = crypto::issue_session_jwt_with_version(sec, &u.id, &u.username, &u.role, 1, Duration::hours(2)).unwrap();
        let claims = auth1.verify_session_jwt(sec, &jwt).await.unwrap();

        // CE-A1 + CE-A7: single-session logout persists JTI and a fresh AuthService linearly rejects it.
        auth1.logout(&u.id, &claims.jti, None, false).await.unwrap();
        let auth2 = env.auth(true);
        assert!(auth2.is_session_jti_revoked_linearizable(&claims.jti).await);
        assert_eq!(auth2.verify_session_jwt(sec, &jwt).await.unwrap_err().code, "INVALID_TOKEN");

        // CE-A3: verify_codes retry secret is wiped on consume.
        let mail_h = env.add_mock_mailer().await;
        let auth_mail = env.auth(true);
        let otp = auth_mail.send_verify_code_verified("mail", "sec2@example.com", "register").await.unwrap();
        let enc = env.cipher.encrypt(otp.as_bytes()).unwrap();
        env.exec("UPDATE verify_codes SET dispatch_secret_enc = $1 WHERE target = 'sec2@example.com'", &[&enc]).await;
        auth_mail.verify_and_consume_code("sec2@example.com", "register", &otp).await.unwrap();
        let rem: i64 = env.q1("SELECT COUNT(*) FROM verify_codes WHERE target = 'sec2@example.com' AND dispatch_secret_enc IS NOT NULL", &[]).await;
        assert_eq!(rem, 0, "CE-A3: consumed verify code must wipe dispatch_secret_enc");

        // CE-A4: require_sms_verify cannot be bypassed by supplying an email OTP alongside phone.
        env.settings.set("auth", "require_sms_verify", &true, false).await.unwrap();
        let em_otp = auth_mail.send_verify_code_verified("mail", "bypass@example.com", "register").await.unwrap();
        mail_h.abort();
        let err = auth1.register(RegisterRequest {
            username: "bypass_u".into(), email: "bypass@example.com".into(), phone: "+15551234567".into(),
            password: "Password!123".into(), code: em_otp, ..Default::default()
        }).await.unwrap_err();
        assert_eq!(err.code, "INVALID_CODE", "CE-A4: email OTP must not satisfy SMS verification");

        // CE-S1: atomic same-row unlock token verification + rotation rejection for albums & shares.
        let gid = Uuid::parse_str(&env.group_id).unwrap();
        env.exec("UPDATE groups SET options = jsonb_set(options, '{allow_album_password}', 'true'::jsonb) WHERE id = $1", &[&gid]).await;
        env.settings.invalidate("group:*");
        let (up, als) = (env.upload(env.mp(), false), env.album());
        let ex = ExploreService::new(env.p(), env.st(), env.sg(), SITE);
        let sh = ShareService::new(env.p(), env.st(), env.sg(), SITE);
        let al = als.create_album(&u.id, "LockAlb", "", true).await.unwrap();
        let ph = env.up(&up, &u.id, "s1.png", VISIBILITY_PUBLIC, png(16, 16, 1, 2, 3)).await;
        als.add_photos(&al.id, &u.id, false, std::slice::from_ref(&ph.id)).await.unwrap();
        assert_eq!(als.verify_password_and_prefix(&al.id, "any").await.unwrap(), None);
        als.set_password(&al.id, &u.id, false, "oldpass1").await.unwrap();
        let pfx1 = als.verify_password_and_prefix(&al.id, "oldpass1").await.unwrap().unwrap();
        let key1 = [format!("{}:{pfx1}", al.id)];
        assert!(!ex.get_album_detail_with_unlocks(&al.id, "", false, &key1, 1, 10).await.unwrap().locked);
        als.set_password(&al.id, &u.id, false, "newpass2").await.unwrap();
        assert!(ex.get_album_detail_with_unlocks(&al.id, "", false, &key1, 1, 10).await.unwrap().locked, "CE-S1: rotated album password must invalidate old unlock token");

        let share = sh.create_share(&u.id, ShareUpsertRequest {
            title: "S1".into(), password: Some("spass1".into()), photo_ids: Some(vec![ph.id.clone()]), ..Default::default()
        }).await.unwrap();
        let spfx1 = sh.verify_password_and_prefix(&share.slug, "spass1").await.unwrap().unwrap();
        let skey1 = [format!("{}:{spfx1}", share.slug)];
        assert!(!sh.view_share_with_unlocks(&share.slug, "", false, &skey1, false, 1, 10).await.unwrap().0.locked);
        sh.update_share(&share.id, &u.id, false, ShareUpsertRequest { password: Some("spass2".into()), ..Default::default() }).await.unwrap();
        assert!(sh.view_share_with_unlocks(&share.slug, "", false, &skey1, false, 1, 10).await.unwrap().0.locked, "CE-S1: rotated share password must invalidate old unlock token");

        // CE-A5: concurrent pending-bind requests atomically serialize ticket checkout & cap failures at 5.
        let oauth_id = env.add_drv("oauth", "GitHub", "github", &json!({"client_id": "cid", "client_secret": "csec"}), true).await;
        let oauth = Arc::new(OAuthService::with_driver_factory(env.p(), Arc::clone(&env.df), Arc::clone(&auth1)));
        oauth.seed_pending_ticket_for_test("tkt-race", &oauth_id, "gh-race-1", "race@example.com", "race_u");
        let mut set = tokio::task::JoinSet::new();
        for _ in 0..8 {
            let s = Arc::clone(&oauth);
            set.spawn(async move {
                s.complete_pending_bind(OAuthCompleteRequest {
                    ticket: "tkt-race".into(), action: "bind".into(),
                    account: "secuser".into(), password: "wrong-password".into(), ..Default::default()
                }).await.unwrap_err().code
            });
        }
        let mut codes = Vec::new();
        while let Some(res) = set.join_next().await { codes.push(res.unwrap()); }
        assert!(codes.iter().filter(|c| c.as_str() == "INVALID_CREDENTIALS").count() <= 5, "CE-A5: >5 attempts allowed: {codes:?}");
        assert!(codes.iter().any(|c| c == "INVALID_OAUTH_TICKET"), "CE-A5: concurrent callers must see checkout rejection: {codes:?}");

        oauth.seed_pending_ticket_for_test("tkt-lock", &oauth_id, "gh-lock-1", "lock@example.com", "lock_u");
        for i in 0..5 {
            let code = oauth.complete_pending_bind(OAuthCompleteRequest {
                ticket: "tkt-lock".into(), action: "bind".into(),
                account: "secuser".into(), password: "wrong-password".into(), ..Default::default()
            }).await.unwrap_err().code;
            assert_eq!(code, if i < 4 { "INVALID_CREDENTIALS" } else { "OAUTH_BIND_LOCKED" });
        }
        let after_lock = oauth.complete_pending_bind(OAuthCompleteRequest {
            ticket: "tkt-lock".into(), action: "bind".into(),
            account: "secuser".into(), password: "Password!123".into(), ..Default::default()
        }).await.unwrap_err().code;
        assert_eq!(after_lock, "INVALID_OAUTH_TICKET", "CE-A5: locked ticket must be evicted");

        oauth.seed_pending_ticket_for_test("tkt-ok", &oauth_id, "gh-ok-1", "ok@example.com", "ok_u");
        let bound = oauth.complete_pending_bind(OAuthCompleteRequest {
            ticket: "tkt-ok".into(), action: "bind".into(),
            account: "secuser".into(), password: "Password!123".into(), ..Default::default()
        }).await.unwrap();
        assert_eq!(bound.id, u.id);
        assert_eq!(oauth.list_user_binds(&u.id).await.unwrap().len(), 1);
        oauth.unbind(&u.id, &oauth_id).await.unwrap();
        assert!(oauth.list_user_binds(&u.id).await.unwrap().is_empty());
        env.clean().await;
    })
    .await;
}

#[tokio::test]
async fn ce_media_integrity_idempotency_recovery_and_hot_path_perf() {
    with_env("ce_media_all", |env| async move {
        let alice = env.reg("alice").await;
        let (a, up, ps, als) = (alice.id.as_str(), env.upload(env.mp(), false), env.photo(), env.album());
        let ms = ModerationService::new(env.p(), env.st(), Some(env.cipher.clone()), Some(env.sf.clone()), Some(ps.clone()), Some(env.cc.clone()), None, env.sg(), SITE);
        let rh = RehandleService::new(env.p(), env.st(), Some(env.cipher.clone()), Some(env.sf.clone()), env.mp(), env.eval.clone(), Some(env.cc.clone()), Some(ps.clone()), None);

        // CE-B2 + CE-B3 + CE-B9: quarantine blocks rehandle; duplicate pending violation suppressed; missing quarantine file errors on restore.
        let p_q = env.up(&up, a, "q.png", VISIBILITY_PUBLIC, png(24, 24, 10, 20, 30)).await;
        let pol_q = ScanPolicy { driver_id: String::new(), provider: "m".into(), mode: MODE_SYNC.into(), blocked_action: BLOCKED_ACTION_QUARANTINE.into(), suspect_action: "review".into(), ..Default::default() };
        let blk = ScanResult { verdict: Verdict::Blocked, reason: "nsfw".into(), confidence: 0.95, raw: None };
        ms.apply_verdict(&p_q.id, &pol_q, &blk).await.unwrap();
        assert_eq!(rh.rehandle_photo(&p_q.id, "").await.unwrap_err().code, "PHOTO_NOT_FOUND", "CE-B3: rehandle must reject blocked photo");
        ps.admin_update_scan_status(&p_q.id, SCAN_STATUS_BLOCKED).await.unwrap();
        let v_cnt: i64 = env.q1("SELECT COUNT(*) FROM v_violations WHERE photo_id::text = $1 AND review_status = 'pending'", &[&p_q.id]).await;
        assert_eq!(v_cnt, 1, "CE-B9: no duplicate pending violations");
        let (viols, _) = ms.list_violations(1, 10, "pending", "").await.unwrap();
        let (drv, _) = env.sf.for_storage_id(&env.storage_id).await.unwrap();
        drv.delete(&format!("quarantine/{}", p_q.object_key)).await.unwrap();
        assert!(ms.restore_violation(&viols[0].id, false).await.is_err(), "CE-B2: restore must fail when quarantine object is missing");

        // CE-B5: BLOCKED_ACTION_DELETE soft-deletes & refunds quota atomically inside verdict tx.
        let uid_u = Uuid::parse_str(a).unwrap();
        let used_before: i64 = env.q1("SELECT used_capacity FROM users WHERE id = $1", &[&uid_u]).await;
        let p_del = env.up(&up, a, "del.png", VISIBILITY_PUBLIC, png(28, 28, 99, 88, 77)).await;
        let pol_d = ScanPolicy { blocked_action: BLOCKED_ACTION_DELETE.into(), ..pol_q };
        ms.apply_verdict(&p_del.id, &pol_d, &blk).await.unwrap();
        let used_after: i64 = env.q1("SELECT used_capacity FROM users WHERE id = $1", &[&uid_u]).await;
        assert_eq!(used_after, used_before, "CE-B5: BLOCKED_ACTION_DELETE must refund quota atomically");

        // CE-B4 + CE-B7 + CE-B10: concurrent AB/BA album moves stay deadlock-free & preserve live cover.
        let (al1, al2) = (als.create_album(a, "A1", "", true).await.unwrap(), als.create_album(a, "A2", "", true).await.unwrap());
        let p1 = env.up(&up, a, "m1.png", VISIBILITY_PUBLIC, png(20, 20, 1, 2, 3)).await;
        let p2 = env.up(&up, a, "m2.png", VISIBILITY_PUBLIC, png(20, 20, 4, 5, 6)).await;
        als.add_photos(&al1.id, a, false, std::slice::from_ref(&p1.id)).await.unwrap();
        als.add_photos(&al2.id, a, false, std::slice::from_ref(&p2.id)).await.unwrap();
        let (r1, r2) = tokio::join!(
            ps.move_photos_to_album(std::slice::from_ref(&p1.id), Some(&al2.id), a, false),
            ps.move_photos_to_album(std::slice::from_ref(&p2.id), Some(&al1.id), a, false),
        );
        assert_eq!((r1.unwrap(), r2.unwrap()), (1, 1), "CE-B4: concurrent AB/BA album move must not deadlock");
        ps.delete_photos(std::slice::from_ref(&p2.id), a, false).await.unwrap();
        let (al1_after, _, _) = als.get_user_album(&al1.id, a, false, 1, 10).await.unwrap();
        assert_eq!(al1_after.cover_photo_id, None, "CE-B7: deleted photo must not remain album cover");

        // CE-B8: frozen user upload rejected under FOR UPDATE.
        let bob = env.reg("frozen_b").await;
        let bob_u = Uuid::parse_str(&bob.id).unwrap();
        env.exec("UPDATE users SET status = $2 WHERE id = $1", &[&bob_u, &USER_STATUS_FROZEN]).await;
        assert_eq!(up.upload_bytes(uq(&bob.id, "f.png"), png(16, 16, 7, 8, 9)).await.unwrap_err().code, "ACCOUNT_FROZEN");

        // CE-D1: DriverFactory::invalidate(id) busts cached process_config immediately.
        let pid_d = env.add_drv(DRIVER_CATEGORY_PROCESS, "Proc", "local", &json!({"require_hmac_signature": false}), true).await;
        assert!(!env.df.resolve_process_config().await.require_hmac_signature);
        let enc_true = env.cipher.encrypt_json(&json!({"require_hmac_signature": true})).unwrap();
        let pid_u = Uuid::parse_str(&pid_d).unwrap();
        env.exec("UPDATE drivers SET options_encrypted = $2 WHERE id = $1", &[&pid_u, &enc_true]).await;
        env.df.invalidate(&pid_d);
        assert!(env.df.resolve_process_config().await.require_hmac_signature, "CE-D1: df cache must refresh");

        // CE-C2 + CE-E1: Idempotency-Key conflict 409 across different targets + export crash-while-running recovery.
        let ex = env.exporter();
        let e1 = ex.create_export_with_idempotency(&env.admin_id, a, None, Some("k-exp-1")).await.unwrap();
        let c2_err = ex.create_export_with_idempotency(&env.admin_id, &bob.id, None, Some("k-exp-1")).await.unwrap_err();
        assert_eq!((c2_err.code.as_str(), c2_err.status), ("IDEMPOTENCY_CONFLICT", 409));
        let e1_u = Uuid::parse_str(&e1.id).unwrap();
        env.exec("UPDATE photo_exports_hot SET status = $2 WHERE id = $1", &[&e1_u, &PHOTO_EXPORT_STATUS_RUNNING]).await;
        assert_eq!(ex.retry_export(&e1.id).await.unwrap_err().code, "EXPORT_IN_PROGRESS", "CE-E1: retry_export rejects active running row");
        ex.run_export(&e1.id).await.unwrap();
        assert_eq!(ex.get_export(&e1.id).await.unwrap().status, PHOTO_EXPORT_STATUS_COMPLETED, "CE-E1: worker retry reclaims crashed running export");

        let ai_id = env.add_drv(DRIVER_CATEGORY_AI, "AI2", "openai_compat", &json!({"base_url":"https://api.openai.com/v1","api_key":"sk","vision_model":"gpt-4o-mini"}), true).await;
        let ai = AITaskService::new(env.p(), env.st(), env.cipher.clone(), env.sf.clone(), Some(ps.clone()), env.mp(), None, SITE);
        let p_ai2 = env.up(&up, a, "ai2.png", VISIBILITY_PUBLIC, png(16, 16, 44, 55, 66)).await;
        let t1 = ai.enqueue_task_with_idempotency(a, false, &p1.id, &ai_id, AI_TASK_TYPE_TAGS, "", Some("k-ai-1")).await.unwrap();
        assert_eq!(ai.enqueue_task_with_idempotency(a, false, &p1.id, &ai_id, AI_TASK_TYPE_TAGS, "", Some("k-ai-1")).await.unwrap().id, t1.id);
        let ai_c2 = ai.enqueue_task_with_idempotency(a, false, &p_ai2.id, &ai_id, AI_TASK_TYPE_TAGS, "", Some("k-ai-1")).await.unwrap_err();
        assert_eq!((ai_c2.code.as_str(), ai_c2.status), ("IDEMPOTENCY_CONFLICT", 409));

        // Hot-path perf measurement: batch share (18 photos), batch delete (18 photos), 1000 cached delivery + DriverFactory hits.
        let perf_u = env.reg("perf_user").await;
        let mut batch_ids = Vec::with_capacity(18);
        for i in 0..18u8 {
            batch_ids.push(env.up(&up, &perf_u.id, &format!("b{i}.png"), VISIBILITY_PUBLIC, png(16, 16, i, i + 10, i + 20)).await.id);
        }
        let sh = ShareService::new(env.p(), env.st(), env.sg(), SITE);
        let t_sh = std::time::Instant::now();
        sh.create_share(&perf_u.id, ShareUpsertRequest { title: "Batch".into(), photo_ids: Some(batch_ids.clone()), ..Default::default() }).await.unwrap();
        let sh_ms = t_sh.elapsed().as_secs_f64() * 1000.0;
        let t_del = std::time::Instant::now();
        assert_eq!(ps.delete_photos(&batch_ids, &perf_u.id, false).await.unwrap(), 18);
        let del_ms = t_del.elapsed().as_secs_f64() * 1000.0;
        let _ = ps.lookup_delivery_arc(&p1.short_key).await.unwrap();
        let t_dlv = std::time::Instant::now();
        for _ in 0..1000 { let _ = ps.lookup_delivery_arc(&p1.short_key).await.unwrap(); }
        let dlv_ms = t_dlv.elapsed().as_secs_f64() * 1000.0;
        let _ = env.df.ai_by_id(&ai_id).await.unwrap();
        let t_df = std::time::Instant::now();
        for _ in 0..1000 { let _ = env.df.ai_by_id(&ai_id).await.unwrap(); }
        let df_ms = t_df.elapsed().as_secs_f64() * 1000.0;
        eprintln!("PERF: batch_share_18={sh_ms:.2}ms batch_delete_18={del_ms:.2}ms delivery_cache_1000={dlv_ms:.2}ms driver_cache_1000={df_ms:.2}ms");

        env.clean().await;
    })
    .await;
}

#[tokio::test]
async fn live_pg19_audit_fault_injection_m02_m04_m05_m06_m07_m08_lease() {
    with_env("audit_media", |env| async move {
        let up = env.upload(env.mp(), true);
        let ps = env.photo();
        let u = env.reg("audit_u").await;
        let uid = u.id.as_str();

        // M02: precheck enforces mandatory transform rules & propagates handle decryption failures.
        let p_base = env
            .up(&up, uid, "orig.png", VISIBILITY_PUBLIC, png(32, 32, 10, 20, 30))
            .await;
        let h_id = env
            .add_drv(
                DRIVER_CATEGORY_HANDLE,
                "Resize Mandatory",
                "local",
                &json!({ "max_width": 16, "strip_exif": true, "watermark_type": "none" }),
                true,
            )
            .await;
        let pre_miss = up
            .precheck(PrecheckRequest {
                user_id: uid.into(),
                sha256: p_base.sha256.clone(),
                original_name: "orig.png".into(),
                size_bytes: p_base.size_bytes,
                ..Default::default()
            })
            .await
            .unwrap();
        assert!(
            !pre_miss.hit,
            "M02: precheck must return hit=false when handle driver requires mandatory transform"
        );
        let h_u = Uuid::parse_str(&h_id).unwrap();
        let corrupt: Vec<u8> = vec![0xDE, 0xAD, 0xBE, 0xEF];
        env.exec(
            "UPDATE drivers SET options_encrypted = $2 WHERE id = $1",
            &[&h_u, &corrupt],
        )
        .await;
        let up_corrupt = UploadService::new(
            env.p(),
            env.st(),
            env.eval.clone(),
            env.sf.clone(),
            env.mp(),
            &env.data_dir,
            SITE,
        )
        .with_driver_factory(Arc::new(DriverFactory::new(
            env.p(),
            env.cipher.clone(),
        )));
        assert!(
            up_corrupt
                .precheck(PrecheckRequest {
                    user_id: uid.into(),
                    sha256: p_base.sha256.clone(),
                    original_name: "orig.png".into(),
                    size_bytes: p_base.size_bytes,
                    ..Default::default()
                })
                .await
                .is_err(),
            "M02: precheck must return error when handle driver resolution/decryption fails"
        );
        env.exec("DELETE FROM drivers WHERE id = $1", &[&h_u]).await;

        // M04: same-stem different-extension originals get distinct thumbnails under {orig_name}.{ext}.
        let sid_u = Uuid::parse_str(&env.storage_id).unwrap();
        env.exec(
            "UPDATE storages SET naming_rule = '{orig_name}.{ext}' WHERE id = $1",
            &[&sid_u],
        )
        .await;
        env.sf.invalidate(&env.storage_id);
        let (drv, st) = env.sf.for_storage_id(&env.storage_id).await.unwrap();
        let jpg_bytes = {
            let mut buf = Cursor::new(Vec::new());
            let mut img = RgbImage::new(24, 24);
            for p in img.pixels_mut() {
                *p = Rgb([200, 80, 40]);
            }
            img.write_to(&mut buf, ImageFormat::Jpeg).unwrap();
            buf.into_inner()
        };
        let p_png = env
            .up(&up, uid, "cat.png", VISIBILITY_PUBLIC, png(24, 24, 40, 80, 200))
            .await;
        let p_jpg = env
            .up(&up, uid, "cat.jpg", VISIBILITY_PUBLIC, jpg_bytes)
            .await;
        let tk_png: String = env
            .q1(
                "SELECT thumb_key FROM file_blobs WHERE id::text = $1",
                &[&p_png.blob_id],
            )
            .await;
        let tk_jpg: String = env
            .q1(
                "SELECT thumb_key FROM file_blobs WHERE id::text = $1",
                &[&p_jpg.blob_id],
            )
            .await;
        assert!(
            !tk_png.is_empty() && !tk_jpg.is_empty() && tk_png != tk_jpg,
            "M04: cat.png ({tk_png}) and cat.jpg ({tk_jpg}) must have distinct thumb_keys"
        );
        assert!(drv.exists(&tk_png).await.unwrap() && drv.exists(&tk_jpg).await.unwrap());
        ps.delete_photos(std::slice::from_ref(&p_png.id), uid, false)
            .await
            .unwrap();
        ps.hard_delete_photos(std::slice::from_ref(&p_png.id), uid, false)
            .await
            .unwrap();
        let orph = OrphanService::new(env.p(), Some(env.sf.clone()), None);
        let _ = orph.sweep_orphans(100).await.unwrap();
        assert!(
            drv.exists(&tk_jpg).await.unwrap(),
            "M04: deleting cat.png must not delete cat.jpg thumbnail"
        );

        // Independent Verification Item: cross-process PG object_key_lease prevents collision & protects committed blob on rollback.
        let (k1, res1) = omi_svc_media::common::reserve_key(
            (&env.pool, drv.as_ref(), &st),
            ("aa", "bb"),
            ("race_dup.png", uid, "png"),
            Utc::now(),
        )
        .await
        .unwrap();
        let (k2, res2) = omi_svc_media::common::reserve_key(
            (&env.pool, drv.as_ref(), &st),
            ("cc", "dd"),
            ("race_dup.png", uid, "png"),
            Utc::now(),
        )
        .await
        .unwrap();
        assert_ne!(
            k1, k2,
            "PG lease must prevent concurrent reservation of identical object_key"
        );
        drv.put(&k1, bytes::Bytes::from_static(b"winner-bytes"), "image/png")
            .await
            .unwrap();
        env.exec(
            "INSERT INTO file_blobs (storage_id, sha256, md5, object_key, thumb_key, size_bytes, width, height, mime_type, ext, ref_count, status) VALUES ($1,$2,$3,$4,'',12,1,1,'image/png','png',1,'active')",
            &[
                &sid_u,
                &crypto::sha256_hex(b"winner-bytes"),
                &"0123456789abcdef0123456789abcdef",
                &k1,
            ],
        )
        .await;
        res1.rollback_cleanup(&env.pool, drv.as_ref(), "").await;
        assert!(
            drv.exists(&k1).await.unwrap(),
            "rollback_cleanup must NEVER delete a committed file_blobs object"
        );
        env.exec(
            "DELETE FROM file_blobs WHERE storage_id = $1 AND object_key = $2",
            &[&sid_u, &k1],
        )
        .await;
        res2.release_lease_best_effort(&env.pool).await;
        env.exec(
            "UPDATE storages SET naming_rule = '{Y}/{m}/{d}/{uniqid}.{ext}' WHERE id = $1",
            &[&sid_u],
        )
        .await;
        env.sf.invalidate(&env.storage_id);

        // M05: update_photo is atomic — failure in detail update rolls back visibility change.
        let p_m5 = env
            .up(&up, uid, "atomic.png", VISIBILITY_PUBLIC, png(16, 16, 11, 22, 33))
            .await;
        let p_m5_u = Uuid::parse_str(&p_m5.id).unwrap();
        env.exec(
            "DELETE FROM photo_details_hot WHERE photo_id = $1",
            &[&p_m5_u],
        )
        .await;
        let err_m5 = ps
            .update_photo(
                &p_m5.id,
                uid,
                false,
                PhotoUpdatePatch {
                    visibility: Some(VISIBILITY_PRIVATE.into()),
                    title: Some("Should Rollback".into()),
                    tags: Some(vec!["tag1".into()]),
                    ..Default::default()
                },
            )
            .await
            .unwrap_err();
        assert_eq!(err_m5.code, "PHOTO_DETAIL_NOT_HOT");
        let vis_after: String = env
            .q1("SELECT visibility FROM photo_routes WHERE id = $1", &[&p_m5_u])
            .await;
        assert_eq!(
            vis_after, VISIBILITY_PUBLIC,
            "M05: visibility must roll back when detail update fails"
        );
        ps.delete_photos(std::slice::from_ref(&p_m5.id), uid, false)
            .await
            .unwrap();
        ps.hard_delete_photos(std::slice::from_ref(&p_m5.id), uid, false)
            .await
            .unwrap();

        // M06: checkpoint resume with missing staged file + missing backing blob updates manifest & counts honestly.
        let u_exp = env.reg("exp_m06").await;
        let _p_e1 = env
            .up(&up, &u_exp.id, "e1.png", VISIBILITY_PUBLIC, png(16, 16, 1, 2, 3))
            .await;
        let _p_e2 = env
            .up(&up, &u_exp.id, "e2.png", VISIBILITY_PUBLIC, png(16, 16, 4, 5, 6))
            .await;
        let tripped = Arc::new(AtomicUsize::new(0));
        let t_cl = Arc::clone(&tripped);
        let mut pexp = env.exporter();
        pexp.checkpoint_interval = 1;
        pexp.on_after_stage_checkpoint = Some(Arc::new(move |_| {
            if t_cl.fetch_add(1, Ordering::SeqCst) == 0 {
                Err("pause after first staged photo".into())
            } else {
                Ok(())
            }
        }));
        let exp = pexp
            .create_export(&env.admin_id, &u_exp.id, None)
            .await
            .unwrap();
        assert!(pexp.run_export(&exp.id).await.is_err());
        let paused = pexp.get_export(&exp.id).await.unwrap();
        assert_eq!(paused.checkpoint.manifest_rows.len(), 1);
        let vanished = &paused.checkpoint.manifest_rows[0];
        let staged_file = Path::new(&paused.checkpoint.staged_dir).join(&vanished.archive_path);
        std::fs::remove_file(&staged_file).unwrap();
        let vanished_obj: String = env
            .q1(
                "SELECT fb.object_key FROM photo_routes pr JOIN file_blobs fb ON fb.id = pr.blob_id WHERE pr.id::text = $1",
                &[&vanished.photo_id],
            )
            .await;
        drv.delete(&vanished_obj).await.unwrap();

        pexp.on_after_stage_checkpoint = None;
        pexp.run_export(&exp.id).await.unwrap();
        let done = pexp.get_export(&exp.id).await.unwrap();
        assert_eq!(
            (done.status.as_str(), done.processed_photos, done.failed_photos),
            (PHOTO_EXPORT_STATUS_COMPLETED, 1, 1),
            "M06: missing unrecoverable staged file must count as failed, not succeeded"
        );
        let mut ar =
            zip::ZipArchive::new(std::fs::File::open(&done.archive_object_key).unwrap()).unwrap();
        let mut manifest_txt = String::new();
        ar.by_name("manifest.csv")
            .unwrap()
            .read_to_string(&mut manifest_txt)
            .unwrap();
        let data_rows = manifest_txt.lines().count().saturating_sub(1);
        assert_eq!(
            data_rows, 1,
            "M06: manifest.csv must match exact ZIP entries (1)"
        );

        // M07 + M08: retry_export rolls back status if job enqueue fails; delete_export rejects running export.
        let qc = Arc::new(omi_core::worker::QueueClient::new(env.p()));
        let qexp = PhotoExporter::new(env.p(), env.sf.clone(), Some(Arc::clone(&qc)), &env.data_dir);
        let exp_m7 = qexp
            .create_export(&env.admin_id, &u_exp.id, None)
            .await
            .unwrap();
        let exp_m7_u = Uuid::parse_str(&exp_m7.id).unwrap();
        env.exec(
            "UPDATE photo_exports_hot SET status = $2 WHERE id = $1",
            &[&exp_m7_u, &PHOTO_EXPORT_STATUS_FAILED],
        )
        .await;
        {
            let c = env.pool.get().await.unwrap();
            c.batch_execute(
                "CREATE OR REPLACE FUNCTION omi_test_fail_enq() RETURNS trigger AS $$ \
                 BEGIN IF NEW.job_type = 'photo_export' THEN RAISE EXCEPTION 'simulated queue insert failure'; END IF; RETURN NEW; END; \
                 $$ LANGUAGE plpgsql; \
                 DROP TRIGGER IF EXISTS trg_fail_enq ON jobs; \
                 CREATE TRIGGER trg_fail_enq BEFORE INSERT ON jobs FOR EACH ROW EXECUTE FUNCTION omi_test_fail_enq();",
            )
            .await
            .unwrap();
        }
        assert!(
            qexp.retry_export(&exp_m7.id).await.is_err(),
            "M07: enqueue failure must return error"
        );
        assert_eq!(
            qexp.get_export(&exp_m7.id).await.unwrap().status,
            PHOTO_EXPORT_STATUS_FAILED,
            "M07: status must roll back to failed when enqueue fails"
        );
        {
            let c = env.pool.get().await.unwrap();
            c.batch_execute(
                "DROP TRIGGER IF EXISTS trg_fail_enq ON jobs; DROP FUNCTION IF EXISTS omi_test_fail_enq();",
            )
            .await
            .unwrap();
        }
        env.exec(
            "UPDATE photo_exports_hot SET status = $2 WHERE id = $1",
            &[&exp_m7_u, &PHOTO_EXPORT_STATUS_RUNNING],
        )
        .await;
        assert_eq!(
            qexp.delete_export(&exp_m7.id).await.unwrap_err().code,
            "EXPORT_IN_PROGRESS",
            "M08: delete_export must reject running export"
        );
        env.clean().await;
    })
    .await;
}
