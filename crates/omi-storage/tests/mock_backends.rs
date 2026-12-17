use std::collections::{BTreeMap, HashMap};
use std::future::Future;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use chrono::DateTime;
use omi_net::sigv4::sha256_hex;
use omi_storage::{
    CompletedPart, FtpDriver, ListResult, MultipartUploader, ObjectInfo, S3Driver, SftpDriver,
    StorageDriver, StorageError, StorageOptions, UpyunDriver, WebDavDriver,
};
use russh::keys::{HashAlg, PrivateKey};
use russh::server::{Auth, Handler};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};

type MultipartParts = Arc<Mutex<HashMap<String, BTreeMap<u32, Vec<u8>>>>>;
type SimpleStore = Arc<Mutex<BTreeMap<String, (Vec<u8>, String)>>>;

const KV_S3: usize = 0;
const KV_UPYUN: usize = 1;
const KV_DAV: usize = 2;

struct Req {
    method: String,
    target: String,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

struct Resp(u16, Vec<(String, String)>, Vec<u8>);

fn r(status: u16, body: impl Into<Vec<u8>>, hs: &[(&str, &str)]) -> Resp {
    let hs = hs.iter().map(|&(k, v)| (k.into(), v.into())).collect();
    Resp(status, hs, body.into())
}

fn st(status: u16) -> Resp {
    Resp(status, Vec::new(), Vec::new())
}

fn s3_err(status: u16, c: &str, m: &str) -> Resp {
    let xml = format!("<Error><Code>{c}</Code><Message>{m}</Message></Error>");
    r(status, xml, &[])
}

fn hdr<'a>(req: &'a Req, k: &str) -> &'a str {
    req.headers.get(k).map(String::as_str).unwrap_or("")
}

fn kv_crud(store: &SimpleStore, key: Option<&str>, req: Req, i: usize) -> Resp {
    let key = key.unwrap_or(&req.target);
    let mut map = store.lock().expect("s");
    match req.method.as_str() {
        "PUT" => {
            let ct = req.headers.get("content-type").map(String::as_str);
            let ct = ct.unwrap_or("application/octet-stream").into();
            map.insert(key.into(), (req.body, ct));
            let hs = &[("ETag", "\"put-etag\"")][..usize::from(i == KV_S3)];
            r([200, 200, 201][i], [], hs)
        }
        "GET" | "HEAD" => match map.get(key) {
            None if i == KV_S3 && req.method == "GET" => s3_err(404, "NoSuchKey", "not found"),
            None => st(404),
            Some((d, ct)) if req.method == "GET" => {
                let tag = ["\"get-etag\"", "\"upyun-etag\"", "\"dav-etag\""][i];
                r(200, d.clone(), &[("Content-Type", ct), ("ETag", tag)])
            }
            Some((d, ct)) => {
                let (lh, th, tv) = [
                    ("Content-Length", "ETag", "\"head-etag\""),
                    ("x-upyun-file-size", "Content-MD5", "md5hex123"),
                    ("Content-Length", "ETag", "\"dav-etag\""),
                ][i];
                let len = d.len().to_string();
                r(200, [], &[(lh, &len), ("Content-Type", ct), (th, tv)])
            }
        },
        "DELETE" => {
            let hit = usize::from(map.remove(key).is_some());
            st([[204, 204], [404, 200], [404, 204]][i][hit])
        }
        _ => st(405),
    }
}

fn s3_opts(endpoint: String, bucket: &str) -> StorageOptions {
    StorageOptions {
        endpoint,
        region: "us-east-1".into(),
        bucket: bucket.into(),
        access_key: "AK_TEST".into(),
        secret_key: "SK_TEST".into(),
        operator: "op1".into(),
        password: "pw1".into(),
        url_prefix: "https://cdn.example.com".into(),
        ..Default::default()
    }
}

fn net_opts(addr: SocketAddr, user: &str, pass: &str, hk: &str) -> StorageOptions {
    StorageOptions {
        host: addr.ip().to_string(),
        port: addr.port(),
        endpoint: format!("http://{addr}/dav"),
        username: user.into(),
        password: pass.into(),
        host_key: hk.into(),
        root_dir: "/uploads".into(),
        url_prefix: "https://cdn.example.com".into(),
        ..Default::default()
    }
}

async fn spawn_tcp<C, F, Fut>(ctx: C, on_conn: F) -> SocketAddr
where
    C: Clone + Send + Sync + 'static,
    F: Fn(TcpStream, C) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = ()> + Send + 'static,
{
    let l = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let (addr, h) = (l.local_addr().expect("addr"), Arc::new(on_conn));
    tokio::spawn(async move {
        while let Ok((s, _)) = l.accept().await {
            let (hc, c) = (Arc::clone(&h), ctx.clone());
            tokio::spawn(async move { hc(s, c).await });
        }
    });
    addr
}

async fn spawn_http<F: Fn(Req) -> Resp + Send + Sync + 'static>(h: F) -> SocketAddr {
    spawn_tcp(Arc::new(h), |s, h| async move {
        let _ = serve_http(s, h).await;
    })
    .await
}

async fn check_crud(
    drv: &dyn StorageDriver,
    k: &str,
    b: &'static [u8],
    ct: &str,
    pref: &str,
    get_nf: bool,
) -> (ObjectInfo, ObjectInfo, ListResult) {
    drv.test_connection().await.expect("conn");
    drv.put(k, Bytes::from_static(b), ct).await.expect("put");
    let info = drv.stat(k).await.expect("stat");
    assert!(info.size == b.len() as u64 && info.content_type == ct);
    let (body, gi) = drv.get_bytes(k).await.expect("get");
    assert_eq!(body, b);
    let l = drv.list(pref, None, 10).await.expect("list");
    assert_eq!(l.objects.len(), 1);
    drv.delete(k).await.expect("d1");
    drv.delete(k).await.expect("d2");
    let err = if get_nf {
        drv.get(k).await.err()
    } else {
        drv.stat(k).await.err()
    };
    assert!(matches!(err, Some(StorageError::NotFound)));
    (info, gi, l)
}

async fn check_mp(
    drv: &dyn MultipartUploader,
    key: &str,
    ct: &str,
    want_uid: &str,
    chunks: &[&'static [u8]],
) -> (String, Vec<CompletedPart>) {
    let uid = drv.initiate_multipart(key, ct).await.expect("init");
    assert_eq!(uid, want_uid);
    let mut parts = Vec::new();
    for (i, &c) in chunks.iter().enumerate() {
        let part_number = (i + 1) as u32;
        let b = Bytes::from_static(c);
        let etag = drv.upload_part(key, &uid, part_number, b).await.expect("p");
        parts.push(CompletedPart { part_number, etag });
    }
    drv.complete_multipart(key, &uid, &parts).await.expect("ok");
    (uid, parts)
}

async fn serve_http<F: Fn(Req) -> Resp + Send + Sync>(
    mut stream: TcpStream,
    h: Arc<F>,
) -> std::io::Result<()> {
    let (mut rd, mut line) = (BufReader::new(&mut stream), String::new());
    let _ = rd.read_line(&mut line).await?;
    let mut p = line.split_whitespace();
    let (Some(m), Some(t)) = (p.next(), p.next()) else {
        return Ok(());
    };
    let (method, target, mut headers, mut len) = (m.to_owned(), t.to_owned(), HashMap::new(), 0);
    line.clear();
    while rd.read_line(&mut line).await? > 0 && !line.trim().is_empty() {
        if let Some((k, v)) = line.split_once(':') {
            let (lk, val) = (k.trim().to_ascii_lowercase(), v.trim().to_owned());
            if lk == "content-length" {
                len = val.parse().unwrap_or(0);
            }
            headers.insert(lk, val);
        }
        line.clear();
    }
    let mut body = vec![0; len];
    rd.read_exact(&mut body).await?;
    let is_head = method == "HEAD";
    let Resp(code, hs, rbody) = h(Req {
        method,
        target,
        headers,
        body,
    });
    let mut out = format!("HTTP/1.1 {code} OK\r\nConnection: close\r\n");
    let mut has_cl = false;
    for (k, v) in &hs {
        has_cl |= k.eq_ignore_ascii_case("content-length");
        out.push_str(&format!("{k}: {v}\r\n"));
    }
    if !has_cl {
        out.push_str(&format!("Content-Length: {}\r\n", rbody.len()));
    }
    out.push_str("\r\n");
    let mut wire = out.into_bytes();
    if !is_head {
        wire.extend_from_slice(&rbody);
    }
    rd.into_inner().write_all(&wire).await
}

#[tokio::test]
async fn s3_compatible_crud_list_multipart_and_errors() {
    let (sc, mpc) = (SimpleStore::default(), MultipartParts::default());
    let put_hdrs: Arc<Mutex<HashMap<String, String>>> = Arc::default();
    let phc = Arc::clone(&put_hdrs);

    let addr = spawn_http(move |req| {
        let ok = hdr(&req, "authorization").starts_with("AWS4-HMAC-SHA256 Credential=AK_TEST/")
            && req.headers.contains_key("x-amz-date")
            && req.headers.contains_key("x-amz-content-sha256");
        if !ok {
            return s3_err(403, "AccessDenied", "no sig");
        }
        let target = req.target.clone();
        let (path, q) = target.split_once('?').unwrap_or((&target, ""));
        if path == "/my-bucket" {
            return match (req.method.as_str(), q.contains("list-type=2")) {
                ("HEAD", _) => st(200),
                ("GET", true) => {
                    let mut body = String::from(r#"<?xml version="1.0" encoding="UTF-8"?><ListBucketResult><IsTruncated>true</IsTruncated><NextContinuationToken>tok-2</NextContinuationToken>"#);
                    for (k, (d, _)) in sc.lock().expect("l").iter() {
                        body.push_str(&format!("<Contents><Key>{k}</Key><Size>{}</Size><ETag>\"etag-{k}\"</ETag></Contents>", d.len()));
                    }
                    r(200, body + "</ListBucketResult>", &[("Content-Type", "application/xml")])
                }
                _ => st(404),
            };
        }
        let Some(key) = path.strip_prefix("/my-bucket/") else { return st(404) };
        const S3_INIT: &[u8] = b"<InitiateMultipartUploadResult><UploadId>up-123</UploadId></InitiateMultipartUploadResult>";
        const S3_DONE: &[u8] =
            b"<CompleteMultipartUploadResult><ETag>\"done\"</ETag></CompleteMultipartUploadResult>";
        match (req.method.as_str(), q) {
            ("POST", q) if q.contains("uploads") => r(200, S3_INIT, &[]),
            ("PUT", q) if q.contains("uploadId=up-123") => {
                let pn = q.split('&').find_map(|s| s.strip_prefix("partNumber="));
                let pn = pn.and_then(|v| v.parse().ok()).unwrap_or(0);
                let et = format!("\"{}\"", sha256_hex(&req.body));
                mpc.lock().expect("mp").entry(key.into()).or_default().insert(pn, req.body);
                r(200, [], &[("ETag", &et)])
            }
            ("POST", q) if q.contains("uploadId=up-123") => {
                if key == "inline-error.bin" {
                    return s3_err(200, "InternalError", "assembly failed");
                }
                let parts = mpc.lock().expect("mp").remove(key).unwrap_or_default();
                let data: Vec<u8> = parts.into_values().flatten().collect();
                sc.lock().expect("s").insert(key.into(), (data, "application/zip".into()));
                r(200, S3_DONE, &[])
            }
            ("DELETE", q) if q.contains("uploadId=") => {
                if mpc.lock().expect("mp").remove(key).is_some() {
                    st(204)
                } else {
                    s3_err(404, "NoSuchUpload", "gone")
                }
            }
            _ => {
                if req.method == "PUT" {
                    if hdr(&req, "x-amz-content-sha256") != sha256_hex(&req.body) {
                        return s3_err(400, "XAmzContentSHA256Mismatch", "bad sha");
                    }
                    if hdr(&req, "if-none-match") == "*" && sc.lock().expect("s").contains_key(key) {
                        return s3_err(412, "PreconditionFailed", "exists");
                    }
                    *phc.lock().expect("h") = req.headers.clone();
                }
                kv_crud(&sc, Some(key), req, KV_S3)
            }
        }
    })
    .await;

    let mut opts = s3_opts(format!("http://{addr}"), "my-bucket");
    opts.use_path_style = true;
    opts.custom_params =
        HashMap::from([("ACL".into(), "".into()), ("Author".into(), "omi".into())]);
    let drv = S3Driver::new("s3", opts).expect("s3");
    let (k, mk) = ("2026/12/photo.webp", "2026/12/exp.zip");

    let (info, gi, l) = check_crud(&drv, k, b"webp-data", "image/webp", "2026/", true).await;
    let o = &l.objects[0];
    assert!(info.etag == "head-etag" && gi.etag == "get-etag" && o.key == k && o.size == 9);
    assert!(l.is_truncated && l.next_continuation_token.as_deref() == Some("tok-2"));
    let h = put_hdrs.lock().expect("h").clone();
    assert!(!h.contains_key("x-amz-acl") && h.get("x-amz-meta-author").is_some_and(|v| v == "omi"));

    let ts = DateTime::from_timestamp(1_796_947_200, 0).expect("ts");
    let url = |d: &S3Driver, key, s| d.signed_url_at(key, Duration::from_secs(s), ts).expect("u");
    let sig = url(&drv, k, 300);
    assert!(
        sig.starts_with(&format!("http://{addr}/my-bucket/{k}?"))
            && sig.contains("X-Amz-Algorithm=AWS4-HMAC-SHA256")
            && sig.contains("X-Amz-Expires=300")
            && sig.contains("&X-Amz-Signature=")
    );

    let chunks: &[&[u8]] = &[b"HELLO-", b"WORLD"];
    let (uid, _) = check_mp(&drv, mk, "application/zip", "up-123", chunks).await;
    assert_eq!(drv.get_bytes(mk).await.expect("mp").0, b"HELLO-WORLD"[..]);
    let err = drv.complete_multipart("inline-error.bin", &uid, &[]).await;
    assert!(matches!(err, Err(StorageError::Backend { .. })));
    drv.abort_multipart("2026/12/abort.zip", &uid)
        .await
        .expect("a");
    drv.abort_multipart("2026/12/abort.zip", &uid)
        .await
        .expect("a2");
    let once = "2026/12/once.txt";
    assert!(
        drv.put_if_absent(once, Bytes::from_static(b"v1"), "text/plain")
            .await
            .expect("pia1")
    );
    assert!(
        !drv.put_if_absent(once, Bytes::from_static(b"v2"), "text/plain")
            .await
            .expect("pia2")
    );
    assert_eq!(drv.get_bytes(once).await.expect("g").0, b"v1"[..]);

    let mut q_opts = s3_opts(String::new(), "q-bucket");
    q_opts.region.clear();
    let q = S3Driver::new_qiniu(q_opts).expect("q");
    assert_eq!(q.provider(), "qiniu");
    assert!(url(&q, "a.png", 60).starts_with("https://q-bucket.s3.cn-east-1.qiniucs.com/a.png?"));
    for (prov, host, bkt, path_style) in [
        ("r2", "acct.r2.cloudflarestorage.com", "r2-b", true),
        ("oss", "oss-cn-hangzhou.aliyuncs.com", "oss-b", false),
        ("cos", "cos.ap-shanghai.myqcloud.com", "cos-b", false),
    ] {
        let d = S3Driver::new(prov, s3_opts(format!("https://{host}"), bkt)).expect(prov);
        let pre = &[format!("{bkt}.{host}"), format!("{host}/{bkt}")][usize::from(path_style)];
        assert!(url(&d, "a.png", 60).starts_with(&format!("https://{pre}/a.png?")));
    }
}

#[tokio::test]
async fn webdav_propfind_fallbacks_when_options_and_head_return_405() {
    let body = br#"<?xml version="1.0" encoding="utf-8"?><D:multistatus xmlns:D="DAV:"><D:response><D:href>/dav/uploads/item.webp</D:href><D:propstat><D:prop><D:resourcetype/><D:getcontentlength>128</D:getcontentlength><D:getcontenttype>image/webp</D:getcontenttype><D:getetag>"pf-etag"</D:getetag></D:prop></D:propstat></D:response></D:multistatus>"#;
    let addr = spawn_http(move |req| match req.method.as_str() {
        "OPTIONS" | "HEAD" => st(405),
        "PROPFIND" => r(207, body.to_vec(), &[("Content-Type", "application/xml")]),
        _ => st(404),
    })
    .await;
    let drv = WebDavDriver::new(net_opts(addr, "u", "p", "")).expect("dav");
    drv.test_connection().await.expect("405 opt");
    let info = drv.stat("item.webp").await.expect("405 head");
    assert!(info.size == 128 && info.etag == "pf-etag" && info.content_type == "image/webp");
}

#[tokio::test]
async fn upyun_mock_auth_crud_list_and_multipart() {
    let sc = SimpleStore::default();
    let aborted = Arc::new(AtomicBool::new(false));
    let ac = Arc::clone(&aborted);
    let val = UpyunDriver::new(s3_opts("http://127.0.0.1:1".into(), "svc")).expect("val");

    let addr = spawn_http(move |req| {
        let (m, t) = (&req.method, &req.target);
        let sig = val.sign_request(m, t, hdr(&req, "date"), hdr(&req, "content-md5"));
        if hdr(&req, "authorization") != sig {
            return r(401, "bad sig", &[]);
        }
        if t == "/svc/" && m == "GET" {
            let j = br#"{"files":[{"name":"a.webp","type":"N","length":10},{"name":"sub","type":"F","length":0}],"iter":"g2gCZAAEbmV4dGQAA2VvZg"}"#;
            return r(200, j, &[("Content-Type", "application/json")]);
        }
        let target = req.target.clone();
        let Some(key) = target.strip_prefix("/svc/") else { return st(404) };
        match (req.method.as_str(), hdr(&req, "x-upyun-multi-stage")) {
            (_, "initiate") => r(204, [], &[("X-Upyun-Multi-Uuid", "upyun-uuid-42")]),
            (_, "upload") => r(204, [], &[("ETag", "\"part-etag\"")]),
            (_, "complete") => st(201),
            ("DELETE", _) if req.headers.contains_key("x-upyun-multi-uuid") => {
                st(if ac.swap(true, Ordering::SeqCst) { 404 } else { 204 })
            }
            (_, "") => kv_crud(&sc, Some(key), req, KV_UPYUN),
            _ => st(400),
        }
    })
    .await;

    let drv = UpyunDriver::new(s3_opts(format!("http://{addr}"), "svc")).expect("up");
    let (k, mk) = ("2026/a.webp", "2026/mp.bin");
    let (info, gi, l) = check_crud(&drv, k, b"upyun-body", "image/webp", "", false).await;
    assert!(info.etag == "md5hex123" && gi.etag == "upyun-etag");
    assert!(l.objects[0].key == "a.webp" && !l.is_truncated);
    let ct = "application/octet-stream";
    let (uid, parts) = check_mp(&drv, mk, ct, "upyun-uuid-42", &[b"chunk1"]).await;
    assert_eq!(parts[0].etag, "part-etag");
    drv.abort_multipart(mk, &uid).await.expect("a");
    drv.abort_multipart(mk, &uid).await.expect("a2");
}

#[tokio::test]
async fn webdav_mock_put_mkcol_get_head_propfind_delete() {
    let sc = SimpleStore::default();
    let mkcols: Arc<Mutex<Vec<String>>> = Arc::default();
    let mc = Arc::clone(&mkcols);

    let addr = spawn_http(move |req| {
        if hdr(&req, "authorization") != "Basic dXNlcjpwYXNz" {
            return st(401);
        }
        match req.method.as_str() {
            "OPTIONS" => r(200, [], &[("DAV", "1,2")]),
            "MKCOL" => {
                mc.lock().expect("m").push(req.target);
                st(201)
            }
            "PUT" => {
                let parent = req.target.rsplit_once('/').map(|(p, _)| format!("{p}/"));
                if let Some(p) = parent
                    && p != "/dav/"
                    && !mc.lock().expect("m").contains(&p)
                {
                    st(409)
                } else {
                    kv_crud(&sc, None, req, KV_DAV)
                }
            }
            "PROPFIND" => {
                let mut xml = String::from(r#"<?xml version="1.0" encoding="utf-8"?><d:multistatus xmlns:d="DAV:"><d:response><d:href>/dav/uploads/2026/</d:href><d:propstat><d:prop><d:resourcetype><d:collection/></d:resourcetype></d:prop></d:propstat></d:response>"#);
                for (path, (d, ct)) in sc.lock().expect("s").iter() {
                    xml.push_str(&format!(r#"<d:response><d:href>{path}</d:href><d:propstat><d:prop><d:resourcetype/><d:getcontentlength>{}</d:getcontentlength><d:getcontenttype>{ct}</d:getcontenttype><d:getetag>"dav-etag"</d:getetag></d:prop></d:propstat></d:response>"#, d.len()));
                }
                r(207, xml + "</d:multistatus>", &[("Content-Type", "application/xml")])
            }
            _ => kv_crud(&sc, None, req, KV_DAV),
        }
    })
    .await;

    let drv = WebDavDriver::new(net_opts(addr, "user", "pass", "")).expect("dav");
    let k = "2026/a.png";
    let (info, _, l) = check_crud(&drv, k, b"png-bytes", "image/png", "2026/", false).await;
    assert!(info.etag == "dav-etag" && l.objects[0].key == k);
    let dirs = mkcols.lock().expect("m").clone();
    assert!(dirs.contains(&"/dav/uploads/".into()) && dirs.contains(&"/dav/uploads/2026/".into()));
    let n_mkcol = dirs.len();
    drv.put("2026/b.png", Bytes::from_static(b"b"), "image/png")
        .await
        .expect("put2");
    assert_eq!(mkcols.lock().expect("m").len(), n_mkcol);
}

struct MockSshSession;
impl Handler for MockSshSession {
    type Error = russh::Error;
    async fn auth_password(&mut self, u: &str, p: &str) -> Result<Auth, Self::Error> {
        Ok(if u == "omi" && p == "secret" {
            Auth::Accept
        } else {
            Auth::reject()
        })
    }
}

#[tokio::test]
async fn sftp_live_ssh_handshake_enforces_s14_host_key() {
    let new_key = |seed: [u8; 32]| {
        PrivateKey::from(russh::keys::ssh_key::private::Ed25519Keypair::from_seed(
            &seed,
        ))
    };
    let fp = |k: &PrivateKey| k.public_key().fingerprint(HashAlg::Sha256).to_string();
    let (srv_k, bad_k) = (new_key([0x33; 32]), new_key([0x44; 32]));
    let (srv_fp, bad_fp) = (fp(&srv_k), fp(&bad_k));
    let mut cfg = russh::server::Config::default();
    cfg.keys.push(srv_k);
    let addr = spawn_tcp(Arc::new(cfg), |s, c| async move {
        let _ = russh::server::run_stream(c, s, MockSshSession).await;
    })
    .await;
    let mk = |hk: &str| SftpDriver::new(net_opts(addr, "omi", "secret", hk)).expect("sftp");
    let err = mk(&bad_fp).test_connection().await;
    assert!(matches!(err, Err(StorageError::HostKeyMismatch(_))));
    let res = mk(&srv_fp).test_connection().await;
    use StorageError::{Auth as AuthErr, HostKeyMismatch};
    assert!(
        !matches!(res, Err(HostKeyMismatch(_) | AuthErr(_))),
        "{res:?}"
    );
}

#[tokio::test]
async fn ftp_mock_server_crud_and_test_connection() {
    let files: Arc<Mutex<BTreeMap<String, Vec<u8>>>> = Arc::default();
    files
        .lock()
        .expect("f")
        .insert("/uploads/2026/.omi-tmp-stale".into(), b"tmp".to_vec());
    let addr = spawn_tcp(files, |s, st| async move {
        let _ = serve_ftp(s, st).await;
    })
    .await;
    let drv = FtpDriver::new(net_opts(addr, "u", "p", "")).expect("ftp");
    let k = "2026/pic.jpg";
    let (_, _, l) = check_crud(&drv, k, b"jpeg-bytes", "image/jpeg", "2026/", false).await;
    assert_eq!(l.objects[0].key, k);
    assert!(matches!(
        drv.stat("2026/forbidden.bin").await,
        Err(StorageError::Backend { .. })
    ));

    // M09: verify FtpDriver::put_stream streams multiple chunks cleanly without whole-file buffering.
    let chunks: Vec<omi_storage::StorageResult<Bytes>> = (0..8u8)
        .map(|i| Ok(Bytes::from(vec![b'A' + i; 16 * 1024])))
        .collect();
    let expected: Vec<u8> = (0..8u8).flat_map(|i| vec![b'A' + i; 16 * 1024]).collect();
    let stream = Box::pin(futures_util::stream::iter(chunks));
    drv.put_stream(
        "2026/archive.zip",
        stream,
        Some(expected.len() as u64),
        "application/zip",
    )
    .await
    .expect("ftp put_stream");
    let (got, _) = drv.get_bytes("2026/archive.zip").await.expect("ftp get");
    assert_eq!(got.as_ref(), expected.as_slice());
}

async fn serve_ftp(
    stream: TcpStream,
    files: Arc<Mutex<BTreeMap<String, Vec<u8>>>>,
) -> std::io::Result<()> {
    let (rd, mut wr) = stream.into_split();
    let (mut rd, mut dl, mut rnfr, mut line) = (
        BufReader::new(rd),
        None::<TcpListener>,
        None::<String>,
        String::new(),
    );
    let lck = || files.lock().expect("l");
    wr.write_all(b"220 Ready\r\n").await?;
    while rd.read_line(&mut line).await? > 0 {
        let (c, a) = line.trim().split_once(' ').unwrap_or((line.trim(), ""));
        let (cmd, arg) = (c.to_ascii_uppercase(), a.trim().to_owned());
        line.clear();
        if cmd == "QUIT" {
            return wr.write_all(b"221 Bye\r\n").await;
        }
        let reply: String = match cmd.as_str() {
            "USER" => "331 Pass\r\n".into(),
            "PASS" => "230 Ok\r\n".into(),
            "TYPE" | "NOOP" => "200 Ok\r\n".into(),
            "MKD" => "257 Mkdir\r\n".into(),
            "PASV" => {
                let l = TcpListener::bind("127.0.0.1:0").await?;
                let p = l.local_addr()?.port();
                dl = Some(l);
                format!("227 Passive (127,0,0,1,{},{})\r\n", p / 256, p % 256)
            }
            "SIZE" => {
                if arg.ends_with("/forbidden.bin") {
                    "550 Permission denied\r\n".into()
                } else {
                    match lck().get(&arg) {
                        Some(v) => format!("213 {}\r\n", v.len()),
                        None => "550 Missing\r\n".into(),
                    }
                }
            }
            "RNFR" => {
                if lck().contains_key(&arg) {
                    rnfr = Some(arg);
                    "350 Pending\r\n".into()
                } else {
                    "550 Missing\r\n".into()
                }
            }
            "RNTO" => match rnfr.take().and_then(|from| lck().remove(&from)) {
                Some(data) => {
                    lck().insert(arg, data);
                    "250 Ok\r\n".into()
                }
                None => "550 Missing\r\n".into(),
            },
            "DELE" => {
                ["550 Missing\r\n", "250 Ok\r\n"][usize::from(lck().remove(&arg).is_some())].into()
            }
            "STOR" | "RETR" | "NLST" => {
                let data = match cmd.as_str() {
                    "STOR" => Some(Vec::new()),
                    "RETR" => lck().get(&arg).cloned(),
                    _ => {
                        let p = format!("{}/", arg.trim_end_matches('/'));
                        let mut ks = String::new();
                        for k in lck().keys().filter(|k| k.starts_with(&p)) {
                            ks.push_str(&format!("{k}\r\n"));
                        }
                        Some(ks.into_bytes())
                    }
                };
                match (data, dl.take()) {
                    (None, _) => "550 Missing\r\n".into(),
                    (_, None) => "425 No PASV\r\n".into(),
                    (Some(data), Some(l)) => {
                        wr.write_all(b"150 Data\r\n").await?;
                        let (mut s, _) = l.accept().await?;
                        if cmd == "STOR" {
                            let mut buf = Vec::new();
                            s.read_to_end(&mut buf).await?;
                            lck().insert(arg, buf);
                        } else {
                            s.write_all(&data).await?;
                            s.shutdown().await?;
                        }
                        "226 Done\r\n".into()
                    }
                }
            }
            _ => "502 Unimpl\r\n".into(),
        };
        wr.write_all(reply.as_bytes()).await?;
    }
    Ok(())
}
