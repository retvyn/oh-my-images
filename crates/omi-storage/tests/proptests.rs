use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use bytes::Bytes;
use chrono::{TimeZone, Utc};
use omi_net::sigv4::{
    EMPTY_PAYLOAD_SHA256, SigV4Credentials, percent_encode, presign_url, sha256_hex, sign_headers,
};
use omi_storage::util::{
    StorageLookupFn, build_metadata_safe_http_client_with_lookup, is_loopback_ip,
    is_metadata_hostname, is_metadata_or_link_local_ip, validate_storage_redirect_url,
};
use omi_storage::{
    CompletedPart, HostKeyVerifier, LocalDriver, MultipartUploader, S3Driver, SECRET_MASK_SENTINEL,
    SftpDriver, StorageDriver, StorageError, StorageOptions, UpyunDriver, WebDavDriver,
    bytes_to_stream, clean_key, mask_storage_options, merge_storage_secrets, remote_path,
    validate_list_prefix,
};
use proptest::prelude::*;
use russh::keys::{HashAlg, PrivateKey};
use serde_json::{Map, Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use url::Url;

fn evil_alphabet() -> impl Strategy<Value = String> {
    let alpha: Vec<char> = "a0._-/\\\x00\x01\t\n\r\x1f\x7f ".chars().collect();
    prop::collection::vec(prop::sample::select(alpha), 0..32)
        .prop_map(|cs| cs.into_iter().collect())
}

fn prop_cfg(local_cases: u32) -> ProptestConfig {
    let cases = std::env::var("PROPTEST_CASES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(local_cases);
    ProptestConfig {
        cases,
        failure_persistence: None,
        ..ProptestConfig::default()
    }
}

proptest! {
    #![proptest_config(prop_cfg(96))]

    #[test]
    fn prop_path_traversal_prefix_remote_and_local_confinement(
        raw in evil_alphabet(), seg_a in "[a-z0-9_-]{1,8}", seg_b in "[a-z0-9_-]{1,8}",
    ) {
        let root = tempfile::tempdir().expect("tmp");
        let drv = LocalDriver::new(StorageOptions { root_dir: root.path().to_string_lossy().into(), ..Default::default() }).expect("local");
        match clean_key(&raw) {
            Ok(c) => {
                prop_assert!(!c.is_empty() && !c.starts_with('/') && !c.ends_with('/') && !c.contains('\\'));
                prop_assert!(!c.bytes().any(|b| b < 0x20 || b == 0x7f));
                for seg in c.split('/') { prop_assert!(!seg.is_empty() && seg != "." && seg != ".."); }
                prop_assert_eq!(clean_key(&c).ok(), Some(c.clone()));
                let rp = remote_path("/uploads", &c).expect("rp");
                prop_assert!(rp.starts_with("/uploads/") && !rp.split('/').any(|s| s == "." || s == ".."));
                let lp = drv.local_path(&c).expect("lp");
                prop_assert!(lp.starts_with(std::fs::canonicalize(root.path()).expect("canon")));
            }
            Err(e) => {
                prop_assert!(e.is_invalid_key() && remote_path("/uploads", &raw).is_err() && drv.local_path(&raw).is_err());
            }
        }
        for evil in [format!("{seg_a}/../{seg_b}"), format!("../{seg_a}"), format!("{seg_a}\\{seg_b}"), format!("/{seg_a}/{seg_b}")] {
            prop_assert!(clean_key(&evil).is_err() && validate_list_prefix(&evil).is_err() && remote_path("/uploads", &evil).is_err() && drv.local_path(&evil).is_err());
        }
        let ok_pref = format!("{seg_a}/{seg_b}/");
        prop_assert!(validate_list_prefix(&ok_pref).is_ok());
    }

    #[test]
    fn prop_clean_key_and_prefix_reject_any_null_or_control_byte(
        prefix in "[a-z0-9]{0,8}", ctrl in prop_oneof![0u8..0x20u8, Just(0x7fu8)], suffix in "[a-z0-9]{0,8}",
    ) {
        let s = format!("{prefix}{}{suffix}", char::from(ctrl));
        prop_assert!(clean_key(&s).is_err() && validate_list_prefix(&s).is_err());
    }

    #[test]
    fn prop_secret_mask_and_merge_safety(
        old_s in "[A-Za-z0-9_]{1,24}", new_s in "[A-Za-z0-9_]{1,24}",
        old_b in "[a-z0-9-]{1,16}", new_b in "[a-z0-9-]{1,16}",
    ) {
        let orig: Map<String, Value> = serde_json::from_value(json!({
            "access_key": "AK1", "secret_key": old_s, "password": old_s,
            "private_key": old_s, "passphrase": old_s, "bucket": old_b
        })).expect("obj");
        let masked = mask_storage_options(&orig);
        for k in ["secret_key", "password", "private_key", "passphrase"] { prop_assert_eq!(masked[k].as_str(), Some(SECRET_MASK_SENTINEL)); }
        prop_assert_eq!(masked["access_key"].as_str(), Some("AK1"));

        let inc: Map<String, Value> = serde_json::from_value(json!({"secret_key": SECRET_MASK_SENTINEL, "password": "", "bucket": new_b})).expect("inc");
        let merged = merge_storage_secrets(&orig, &inc);
        for k in ["secret_key", "password", "private_key"] { prop_assert_eq!(merged[k].as_str(), Some(old_s.as_str())); }
        prop_assert_eq!(merged["bucket"].as_str(), Some(new_b.as_str()));
        if new_s != SECRET_MASK_SENTINEL {
            let rot: Map<String, Value> = serde_json::from_value(json!({"secret_key": new_s})).expect("rot");
            let rotated = merge_storage_secrets(&orig, &rot);
            prop_assert_eq!(rotated["secret_key"].as_str(), Some(new_s.as_str()));
        }
    }

    #[test]
    fn prop_sigv4_determinism(
        seg in "[a-zA-Z0-9._~-]{1,16}", region in "[a-z]{2}-[a-z]{4}-[1-9]",
        ak in "[A-Z0-9]{8,20}", sk in "[A-Za-z0-9/+]{16,40}",
        body in prop::collection::vec(any::<u8>(), 0..64), ts_off in 0i64..100_000_000i64, exp in 1u64..86_400u64,
    ) {
        let now = Utc.timestamp_opt(1_700_000_000 + ts_off, 0).single().expect("ts");
        let creds = SigV4Credentials { access_key: &ak, secret_key: &sk, region: &region, service: "s3" };
        let (uri, ph, extra) = (format!("/bucket/{seg}"), sha256_hex(&body), vec![("content-type".into(), "image/webp".into())]);
        let s1 = sign_headers(&creds, "PUT", &uri, &[], "s3.example.com", &extra, &ph, now);
        prop_assert_eq!(&s1, &sign_headers(&creds, "PUT", &uri, &[], "s3.example.com", &extra, &ph, now));
        prop_assert!(s1.signature.len() == 64 && s1.authorization.starts_with("AWS4-HMAC-SHA256 Credential="));
        let u1 = presign_url(&creds, "GET", "https", "s3.example.com", &uri, &[], exp, now);
        prop_assert_eq!(&u1, &presign_url(&creds, "GET", "https", "s3.example.com", &uri, &[], exp, now));
        prop_assert!(u1.contains("X-Amz-Algorithm=AWS4-HMAC-SHA256") && u1.contains("X-Amz-SignedHeaders=host") && u1.contains("&X-Amz-Signature="));
        prop_assert!(!percent_encode(&seg, true).contains(' '));
    }

    #[test]
    fn prop_sftp_host_key_rejects_garbage(
        prefix in prop::sample::select(vec!["", "SHA256:", "sha256:", "ssh-ed25519 ", "ssh-rsa "]),
        garbage in "[a-zA-Z0-9 !@#$%^&*()_+=-]{0,36}",
    ) {
        let candidate = format!("{prefix}{garbage}");
        // Any valid SHA256 fingerprint is 43 base64 chars; valid OpenSSH ed25519 pubkey is >=68 chars.
        if prefix.is_empty() || garbage.len() < 40 {
            prop_assert!(HostKeyVerifier::parse(&candidate).is_err(), "{candidate:?}");
        }
    }

    #[test]
    fn prop_storage_ssrf_blocks_metadata_cgnat_mapped_and_redirect_pivots(
        a in any::<u8>(), b in any::<u8>(), sub in "[a-z0-9]{1,8}", p1 in 1024u16..65000u16,
    ) {
        let (ab, ll) = (u16::from_be_bytes([a, b]), u16::from_be_bytes([169, 254]));
        let (meta4, cgnat) = (Ipv4Addr::new(169, 254, a, b), Ipv4Addr::new(100, 64 + (a & 0x3f), b, 1));
        let v6 = |s: [u16; 8]| IpAddr::V6(Ipv6Addr::from(s));
        let meta_ips = [
            IpAddr::V4(meta4), IpAddr::V4(cgnat), IpAddr::V6(meta4.to_ipv6_mapped()), IpAddr::V6(cgnat.to_ipv6_mapped()),
            v6([0xfd00, 0x0ec2, 0, 0, 0, 0, 0, 0x0254]), v6([0x0064, 0xff9b, 0, 0, 0, 0, ll, ab]),
            v6([0x2002, ll, ab, 0, 0, 0, 0, 1]), v6([0x2001, 0, 0, 0, 0, 0, ab, 1]),
            v6([0xfe80 | (u16::from(a) & 0x003f), u16::from(b), 0, 0, 0, 0, 0, 1]),
        ];
        for ip in meta_ips { prop_assert!(is_metadata_or_link_local_ip(ip), "{ip}"); }
        prop_assert!(is_loopback_ip(IpAddr::V6(Ipv4Addr::new(127, a, b, 1).to_ipv6_mapped())));
        for h in [format!("{sub}.metadata.google.internal"), format!("{sub}.metadata.goog"), format!("{sub}.instance-data"), "metadata.azure.internal".into()] {
            prop_assert!(is_metadata_hostname(&h));
        }
        let p2 = if p1 == 65000 { 1024 } else { p1 + 1 };
        let pu = |s: String| Url::parse(&s).expect("u");
        let (origin, pp, hp, same) = (
            pu(format!("http://s3.example.com:{p1}/b/k")),
            pu(format!("http://s3.example.com:{p2}/b/k")),
            pu(format!("http://{sub}.evil.example:{p1}/b/k")),
            pu(format!("http://s3.example.com:{p1}/b/other")),
        );
        prop_assert!(validate_storage_redirect_url("s3", &origin, &pp).is_err());
        prop_assert!(validate_storage_redirect_url("s3", &origin, &hp).is_err());
        prop_assert!(validate_storage_redirect_url("s3", &origin, &same).is_ok());
    }
}

#[test]
fn sigv4_matches_aws_official_s3_vectors() {
    let creds = SigV4Credentials {
        access_key: "AKIAIOSFODNN7EXAMPLE",
        secret_key: "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY",
        region: "us-east-1",
        service: "s3",
    };
    let now = Utc
        .with_ymd_and_hms(2013, 5, 24, 0, 0, 0)
        .single()
        .expect("ts");
    let (host, hdrs) = (
        "examplebucket.s3.amazonaws.com",
        [("range".into(), "bytes=0-9".into())],
    );
    let s = sign_headers(
        &creds,
        "GET",
        "/test.txt",
        &[],
        host,
        &hdrs,
        EMPTY_PAYLOAD_SHA256,
        now,
    );
    assert_eq!(
        s.signature,
        "f0e8bdb87c964420e857bd35b5d6ed310bd44f0170aba48dd91039c6036bdb41"
    );
    assert_eq!(
        s.signed_headers,
        "host;range;x-amz-content-sha256;x-amz-date"
    );
    let url = presign_url(&creds, "GET", "https", host, "/test.txt", &[], 86400, now);
    assert!(url.ends_with(
        "&X-Amz-Signature=aeeed9bbccd4d02ee5c0109b86d86835f995330da4c265957d157751f604d404"
    ));
    // Verify daily derived signing-key cache rotates cleanly across days, regions, and secrets.
    let next_day = Utc
        .with_ymd_and_hms(2013, 5, 25, 0, 0, 0)
        .single()
        .expect("ts2");
    let s_day2 = sign_headers(
        &creds,
        "GET",
        "/test.txt",
        &[],
        host,
        &hdrs,
        EMPTY_PAYLOAD_SHA256,
        next_day,
    );
    assert_ne!(s.signature, s_day2.signature);
    let mut alt = creds;
    alt.region = "eu-west-1";
    assert_ne!(
        s.signature,
        sign_headers(
            &alt,
            "GET",
            "/test.txt",
            &[],
            host,
            &hdrs,
            EMPTY_PAYLOAD_SHA256,
            now
        )
        .signature
    );
    alt.region = "us-east-1";
    alt.secret_key = "DIFFERENT_SECRET_KEY";
    assert_ne!(
        s.signature,
        sign_headers(
            &alt,
            "GET",
            "/test.txt",
            &[],
            host,
            &hdrs,
            EMPTY_PAYLOAD_SHA256,
            now
        )
        .signature
    );
}

#[tokio::test]
async fn local_driver_symlink_escape_crud_multipart_and_list() {
    let (root, outside) = (
        tempfile::tempdir().expect("r"),
        tempfile::tempdir().expect("o"),
    );
    let secret = outside.path().join("host_secret.txt");
    std::fs::write(&secret, b"TOP-SECRET").expect("w");
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        symlink(outside.path(), root.path().join("escape")).expect("dir");
        symlink(&secret, root.path().join("file_escape.txt")).expect("file");
        symlink(
            outside.path().join("missing.txt"),
            root.path().join("dangling.txt"),
        )
        .expect("d");
    }
    let opts = StorageOptions {
        root_dir: root.path().to_string_lossy().into(),
        url_prefix: "/i".into(),
        ..Default::default()
    };
    let (drv, b) = (LocalDriver::new(opts).expect("local"), Bytes::from_static);
    drv.test_connection().await.expect("conn");
    #[cfg(unix)]
    {
        for k in ["escape/host_secret.txt", "file_escape.txt", "dangling.txt"] {
            assert!(
                drv.get(k).await.is_err()
                    && drv.get_bytes(k).await.is_err()
                    && drv.put(k, b(b"pwn"), "text/plain").await.is_err()
            );
            assert!(
                drv.stat(k).await.is_err()
                    && drv.delete(k).await.is_err()
                    && drv.local_path(k).is_err()
            );
        }
        assert_eq!(std::fs::read(&secret).expect("intact"), b"TOP-SECRET");
    }
    let (ka, payload) = ("2026/12/a.webp", b(b"hello-local-storage-payload"));
    drv.put(ka, payload.clone(), "image/webp")
        .await
        .expect("put");
    assert!(drv.exists(ka).await.expect("ex"));
    let (got, info) = drv.get_bytes(ka).await.expect("get");
    assert!(
        got == payload
            && info.size == payload.len() as u64
            && info.content_type == "image/webp"
            && !info.etag.is_empty()
    );
    assert_eq!(drv.stat(ka).await.expect("st").size, payload.len() as u64);
    assert_eq!(drv.public_url(ka), "/i/2026/12/a.webp");
    assert_eq!(
        drv.signed_url(ka, Duration::from_secs(60))
            .await
            .expect("s"),
        "/i/2026/12/a.webp"
    );

    drv.put_stream(
        "2026/12/b.png",
        bytes_to_stream(b(b"streamed-png")),
        Some(12),
        "image/png",
    )
    .await
    .expect("st");
    let staged = root.path().join(".staged-file.tmp");
    std::fs::write(&staged, b"moved-payload").expect("w");
    drv.put_local_file_move("2026/12/c.jpg", &staged)
        .await
        .expect("mv");
    assert!(
        !staged.exists()
            && drv.get_bytes("2026/12/c.jpg").await.expect("g").0 == b(b"moved-payload")
    );

    let p1 = drv.list("2026/12/", None, 2).await.expect("p1");
    assert!(
        p1.is_truncated
            && p1.objects.len() == 2
            && p1.objects[0].key == ka
            && p1.objects[1].key == "2026/12/b.png"
    );
    let p2 = drv
        .list("2026/12/", p1.next_continuation_token.as_deref(), 2)
        .await
        .expect("p2");
    assert!(!p2.is_truncated && p2.objects.len() == 1 && p2.objects[0].key == "2026/12/c.jpg");
    let all = drv.list("", None, 100).await.expect("all");
    assert!(
        all.objects
            .iter()
            .all(|o| !o.key.contains("escape") && !o.key.contains("host_secret"))
    );

    let mk = "2026/12/archive.zip";
    let uid = drv
        .initiate_multipart(mk, "application/zip")
        .await
        .expect("i");
    let e2 = drv
        .upload_part(mk, &uid, 2, b(b"-PART2"))
        .await
        .expect("p2");
    let e1 = drv.upload_part(mk, &uid, 1, b(b"PART1")).await.expect("p1");
    let cp = |n, etag| CompletedPart {
        part_number: n,
        etag,
    };
    let sorted =
        omi_storage::sort_parts(&[cp(1, "old".into()), cp(2, e2.clone()), cp(1, e1.clone())]);
    assert_eq!(sorted.len(), 2);
    assert_eq!(sorted[0].etag, e1);
    drv.complete_multipart(mk, &uid, &[cp(1, "old".into()), cp(2, e2), cp(1, e1)])
        .await
        .expect("c");
    assert_eq!(drv.get_bytes(mk).await.expect("mp").0, b(b"PART1-PART2"));
    assert!(
        drv.put_if_absent("2026/12/once.txt", b(b"v1"), "text/plain")
            .await
            .expect("pia1")
    );
    assert!(
        !drv.put_if_absent("2026/12/once.txt", b(b"v2"), "text/plain")
            .await
            .expect("pia2")
    );
    assert_eq!(
        drv.get_bytes("2026/12/once.txt").await.expect("g").0,
        b(b"v1")
    );

    let ak = "2026/12/aborted.zip";
    let aid = drv
        .initiate_multipart(ak, "application/zip")
        .await
        .expect("ai");
    let _ = drv.upload_part(ak, &aid, 1, b(b"tmp")).await.expect("ap");
    drv.abort_multipart(ak, &aid).await.expect("ab");
    assert!(!root.path().join(".multipart").join(&aid).exists());

    drv.delete(ka).await.expect("d1");
    assert!(
        !drv.exists(ka).await.expect("ex")
            && matches!(drv.stat(ka).await, Err(StorageError::NotFound))
    );
    drv.delete(ka).await.expect("d2");
}

#[test]
fn s14_sftp_mandatory_host_key_enforcement() {
    let no_hk = StorageOptions {
        host: "127.0.0.1".into(),
        port: 22,
        username: "u".into(),
        password: "p".into(),
        ..Default::default()
    };
    assert!(matches!(
        SftpDriver::new(no_hk),
        Err(StorageError::InvalidConfig(_))
    ));
    for bad in ["", "   ", "SHA256:", "SHA256:   "] {
        assert!(HostKeyVerifier::parse(bad).is_err(), "{bad:?}");
    }
    for bad in "SHA256:short SHA256:!!!invalid!!!".split_whitespace() {
        assert!(HostKeyVerifier::parse(bad).is_err(), "{bad:?}");
    }
    assert!(HostKeyVerifier::parse("ssh-ed25519 NOT_VALID_BASE64").is_err());
    let mk_key = |seed: [u8; 32]| {
        PrivateKey::from(russh::keys::ssh_key::private::Ed25519Keypair::from_seed(
            &seed,
        ))
    };
    let (ka, kb) = (mk_key([0x11; 32]), mk_key([0x22; 32]));
    let (pa, pb) = (ka.public_key(), kb.public_key());
    let fp = pa.fingerprint(HashAlg::Sha256).to_string();
    let v_fp = HostKeyVerifier::parse(&fp).expect("fp");
    assert!(
        v_fp.verify(pa).is_ok() && matches!(v_fp.verify(pb), Err(StorageError::HostKeyMismatch(_)))
    );
    let lp = format!("sha256:{}=", fp.strip_prefix("SHA256:").expect("p"));
    assert!(HostKeyVerifier::parse(&lp).expect("lp").verify(pa).is_ok());
    let v_pk = HostKeyVerifier::parse(&pa.to_openssh().expect("ssh")).expect("pk");
    assert!(
        v_pk.verify(pa).is_ok() && matches!(v_pk.verify(pb), Err(StorageError::HostKeyMismatch(_)))
    );
}

fn ssrf_opts(ep: String) -> StorageOptions {
    StorageOptions {
        endpoint: ep,
        bucket: "b".into(),
        access_key: "ak".into(),
        secret_key: "sk".into(),
        use_path_style: true,
        operator: "op".into(),
        username: "u".into(),
        password: "p".into(),
        ..Default::default()
    }
}

#[tokio::test]
async fn storage_http_drivers_block_live_redirects_and_dns_rebinding() {
    let hits = Arc::new(AtomicUsize::new(0));
    let (vl, hc) = (
        TcpListener::bind("127.0.0.1:0").await.expect("bv"),
        Arc::clone(&hits),
    );
    let va = vl.local_addr().expect("va");
    tokio::spawn(async move {
        while let Ok((mut s, _)) = vl.accept().await {
            hc.fetch_add(1, Ordering::SeqCst);
            let _ = s
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 6\r\nConnection: close\r\n\r\nSECRET",
                )
                .await;
        }
    });
    let rl = TcpListener::bind("127.0.0.1:0").await.expect("br");
    let (ra, loc_v) = (rl.local_addr().expect("ra"), format!("http://{va}/secret"));
    tokio::spawn(async move {
        while let Ok((mut s, _)) = rl.accept().await {
            let lv = loc_v.clone();
            tokio::spawn(async move {
                let (mut rd, mut line) = (BufReader::new(&mut s), String::new());
                if rd.read_line(&mut line).await.is_ok() {
                    let loc = if line.contains("pivot") {
                        lv.as_str()
                    } else {
                        "http://169.254.169.254/latest/meta-data/"
                    };
                    let r = format!(
                        "HTTP/1.1 302 Found\r\nLocation: {loc}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    );
                    let _ = rd.into_inner().write_all(r.as_bytes()).await;
                }
            });
        }
    });
    let base = ssrf_opts(format!("http://{ra}"));
    let s3 = S3Driver::new("s3", base.clone()).expect("s3");
    // Construct a second pooled client for a different host (`va`) to verify pool isolation.
    let _s3_other = S3Driver::new("s3", ssrf_opts(format!("http://{va}"))).expect("s3_other");
    let up = UpyunDriver::new(base.clone()).expect("up");
    let dav = WebDavDriver::new(ssrf_opts(format!("http://{ra}/dav"))).expect("dav");
    for d in [&s3 as &dyn StorageDriver, &up, &dav] {
        assert!(d.test_connection().await.is_err() && d.get("pivot.png").await.is_err());
    }
    assert_eq!(hits.load(Ordering::SeqCst), 0);
    // CE-H1: metadata endpoints rejected at driver construction time.
    for bad_ep in ["http://169.254.169.254", "http://metadata.google.internal"] {
        assert!(
            S3Driver::new("s3", ssrf_opts(bad_ep.into())).is_err(),
            "{bad_ep}"
        );
    }

    let ep = Url::parse("http://rebind.evil.example/").expect("ep");
    for raw in "169.254.169.254 169.254.170.2 fd00:ec2::254 127.0.0.1 ::1".split_whitespace() {
        let ip: IpAddr = raw.parse().expect("ip");
        let lookup: StorageLookupFn = Arc::new(move |_| Box::pin(async move { Ok(vec![ip]) }));
        let c = build_metadata_safe_http_client_with_lookup(
            "s3",
            Duration::from_secs(5),
            &ep,
            Some(lookup),
        )
        .expect("c");
        assert!(
            c.get("http://rebind.evil.example/b/k")
                .send()
                .await
                .is_err(),
            "{ip}"
        );
    }
}
