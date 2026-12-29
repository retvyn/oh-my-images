#![expect(clippy::unwrap_used)]

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use omi_net::{
    NetError, SafeClientConfig, SafeHttpClient, SsrfDnsResolver, build_storage_client,
    extract_ssrf_error, is_ip_blocked, is_loopback_ip, is_metadata_hostname,
    is_metadata_or_link_local_ip, is_private_or_special_ip, validate_storage_redirect_url,
    validate_target_url,
};
use proptest::prelude::*;
use reqwest::Method;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use url::Url;

fn cfg() -> ProptestConfig {
    ProptestConfig {
        failure_persistence: None,
        ..ProptestConfig::default()
    }
}

fn expected_v4_always_blocked(ip: Ipv4Addr) -> bool {
    let [a, b, _, _] = ip.octets();
    a == 0
        || (a == 100 && (64..=127).contains(&b))
        || (a == 169 && b == 254)
        || (a == 198 && (18..=19).contains(&b))
        || (224..=239).contains(&a)
        || a >= 240
}

fn expected_v4_private_or_loopback(ip: Ipv4Addr) -> bool {
    let [a, b, _, _] = ip.octets();
    a == 10 || a == 127 || (a == 172 && (16..=31).contains(&b)) || (a == 192 && b == 168)
}

fn arb_ipv4() -> impl Strategy<Value = Ipv4Addr> {
    any::<(u8, u8, u8, u8)>().prop_map(|(a, b, c, d)| Ipv4Addr::new(a, b, c, d))
}

fn arb_public_ipv4() -> impl Strategy<Value = Ipv4Addr> {
    arb_ipv4().prop_filter("must be globally routable IPv4", |ip| {
        !expected_v4_always_blocked(*ip) && !expected_v4_private_or_loopback(*ip)
    })
}

fn arb_metadata_or_special_ipv4() -> impl Strategy<Value = Ipv4Addr> {
    prop_oneof![
        (any::<u8>(), any::<u8>(), any::<u8>()).prop_map(|(b, c, d)| Ipv4Addr::new(0, b, c, d)),
        (any::<u8>(), any::<u8>()).prop_map(|(c, d)| Ipv4Addr::new(169, 254, c, d)),
        (64u8..=127, any::<u8>(), any::<u8>()).prop_map(|(b, c, d)| Ipv4Addr::new(100, b, c, d)),
        (18u8..=19, any::<u8>(), any::<u8>()).prop_map(|(b, c, d)| Ipv4Addr::new(198, b, c, d)),
        (224u8..=255, any::<u8>(), any::<u8>(), any::<u8>())
            .prop_map(|(a, b, c, d)| Ipv4Addr::new(a, b, c, d)),
        Just(Ipv4Addr::new(169, 254, 169, 254)),
    ]
}

fn arb_private_ipv4() -> impl Strategy<Value = Ipv4Addr> {
    prop_oneof![
        (any::<u8>(), any::<u8>(), any::<u8>()).prop_map(|(b, c, d)| Ipv4Addr::new(10, b, c, d)),
        (any::<u8>(), any::<u8>(), any::<u8>()).prop_map(|(b, c, d)| Ipv4Addr::new(127, b, c, d)),
        (16u8..=31, any::<u8>(), any::<u8>()).prop_map(|(b, c, d)| Ipv4Addr::new(172, b, c, d)),
        (any::<u8>(), any::<u8>()).prop_map(|(c, d)| Ipv4Addr::new(192, 168, c, d)),
    ]
}

fn arb_blocked_ip_strict() -> impl Strategy<Value = IpAddr> {
    prop_oneof![
        arb_metadata_or_special_ipv4().prop_map(IpAddr::V4),
        arb_private_ipv4().prop_map(IpAddr::V4),
        arb_private_ipv4().prop_map(|v4| IpAddr::V6(v4.to_ipv6_mapped())),
        arb_metadata_or_special_ipv4().prop_map(|v4| IpAddr::V6(v4.to_ipv6_mapped())),
        Just(IpAddr::V6(Ipv6Addr::LOCALHOST)),
        Just(IpAddr::V6(Ipv6Addr::UNSPECIFIED)),
        Just(IpAddr::V6(Ipv6Addr::from([
            0xfd00, 0x0ec2, 0, 0, 0, 0, 0, 0x0254
        ]))),
        any::<[u16; 7]>().prop_map(|tail| IpAddr::V6(Ipv6Addr::from([
            0xfe80 | (tail[0] & 0x003f),
            tail[1],
            tail[2],
            tail[3],
            tail[4],
            tail[5],
            tail[6],
            tail[0],
        ]))),
        any::<[u16; 7]>().prop_map(|tail| IpAddr::V6(Ipv6Addr::from([
            0xfc00 | (tail[0] & 0x01ff),
            tail[1],
            tail[2],
            tail[3],
            tail[4],
            tail[5],
            tail[6],
            tail[0],
        ]))),
    ]
}

fn arb_metadata_host() -> impl Strategy<Value = String> {
    let exact = prop::sample::select(vec![
        "metadata.google.internal",
        "metadata.goog",
        "metadata.azure.internal",
        "instance-data",
        "instance-data.ec2.internal",
        "metadata.tencentyun.com",
        "metadata.packet.net",
    ])
    .prop_map(str::to_owned);
    let suffix = prop::sample::select(vec![
        "metadata.google.internal",
        "metadata.goog",
        "instance-data",
    ]);
    let sub = ("[a-z][a-z0-9]{0,8}", suffix).prop_map(|(s, sfx)| format!("{s}.{sfx}"));
    (prop_oneof![exact, sub], any::<u32>(), any::<bool>()).prop_map(|(h, mask, dot)| {
        let mut out: String = h
            .chars()
            .enumerate()
            .map(|(i, c)| {
                if ((mask >> (i % 32)) & 1) == 1 {
                    c.to_ascii_uppercase()
                } else {
                    c
                }
            })
            .collect();
        if dot {
            out.push('.');
        }
        out
    })
}

fn arb_bad_scheme() -> impl Strategy<Value = &'static str> {
    prop::sample::select(vec!["file", "ftp", "gopher", "ws", "wss", "data", "dict"])
}

fn arb_label() -> impl Strategy<Value = String> {
    "[a-z][a-z0-9]{1,8}".prop_filter("avoid reserved localhost/metadata", |s| {
        s != "localhost" && s != "instance-data" && s != "metadata"
    })
}

proptest! {
    #![proptest_config(cfg())]

    #[test]
    fn prop_ipv4_classification_matches_spec_and_is_monotonic(ip in arb_ipv4()) {
        let addr = IpAddr::V4(ip);
        let always = expected_v4_always_blocked(ip);
        let priv_or_lo = expected_v4_private_or_loopback(ip);
        prop_assert_eq!(is_metadata_or_link_local_ip(addr), always);
        prop_assert_eq!(is_private_or_special_ip(addr), always || priv_or_lo);
        if is_metadata_or_link_local_ip(addr) {
            prop_assert!(is_private_or_special_ip(addr));
        }
    }

    #[test]
    fn prop_ipv4_embedded_ipv6_encodings_never_bypass_ssrf(
        ip in arb_ipv4(),
        block_private in any::<bool>(),
        pad in any::<[u16; 3]>(),
    ) {
        let [a, b, c, d] = ip.octets();
        let hi = u16::from_be_bytes([a, b]);
        let lo = u16::from_be_bytes([c, d]);
        let v4_blocked = is_ip_blocked(IpAddr::V4(ip), block_private);
        let v4_lo = ip.is_loopback();

        // ::ffff:a.b.c.d (IPv4-mapped)
        let mapped = IpAddr::V6(ip.to_ipv6_mapped());
        prop_assert_eq!(is_ip_blocked(mapped, block_private), v4_blocked);
        prop_assert_eq!(is_loopback_ip(mapped), v4_lo);

        // 64:ff9b::a.b.c.d (RFC 6052 well-known NAT64 prefix)
        let nat64 = IpAddr::V6(Ipv6Addr::from([0x0064, 0xff9b, 0, 0, 0, 0, hi, lo]));
        prop_assert_eq!(is_ip_blocked(nat64, block_private), v4_blocked);
        prop_assert_eq!(is_loopback_ip(nat64), v4_lo);

        // 64:ff9b:1:: (local NAT64), 2002::/16 (6to4), 2001:0::/32 (Teredo) are always blocked
        let nat64_local = IpAddr::V6(Ipv6Addr::from([0x0064, 0xff9b, 1, pad[0], pad[1], pad[2], hi, lo]));
        let six_to_four = IpAddr::V6(Ipv6Addr::from([0x2002, hi, lo, pad[0], pad[1], pad[2], 0, 1]));
        let teredo = IpAddr::V6(Ipv6Addr::from([0x2001, 0, pad[0], pad[1], pad[2], 0, !hi, !lo]));
        prop_assert!(is_ip_blocked(nat64_local, block_private));
        prop_assert!(is_ip_blocked(six_to_four, block_private));
        prop_assert!(is_ip_blocked(teredo, block_private));
        prop_assert_eq!(is_loopback_ip(nat64_local), v4_lo);
        prop_assert_eq!(is_loopback_ip(six_to_four), v4_lo);
        prop_assert_eq!(is_loopback_ip(teredo), v4_lo);

        // ::a.b.c.d (deprecated IPv4-compatible), excluding :: and ::1
        let compat_v6 = Ipv6Addr::from([0, 0, 0, 0, 0, 0, hi, lo]);
        if !compat_v6.is_unspecified() && !compat_v6.is_loopback() {
            prop_assert_eq!(is_ip_blocked(IpAddr::V6(compat_v6), block_private), v4_blocked);
            prop_assert_eq!(is_loopback_ip(IpAddr::V6(compat_v6)), v4_lo);
        }
    }

    #[test]
    fn prop_ipv6_classification_is_monotonic_and_guards_special_ranges(segs in any::<[u16; 8]>()) {
        let v6 = Ipv6Addr::from(segs);
        let addr = IpAddr::V6(v6);
        let meta = is_metadata_or_link_local_ip(addr);
        let priv_or_meta = is_private_or_special_ip(addr);
        if meta {
            prop_assert!(priv_or_meta);
        }
        if v6.is_unspecified()
            || segs == [0xfd00, 0x0ec2, 0, 0, 0, 0, 0, 0x0254]
            || (segs[0] & 0xffc0) == 0xfe80
            || (segs[0] & 0xff00) == 0xff00
            || segs[0] == 0x2002
            || (segs[0] == 0x2001 && segs[1] == 0)
            || (segs[0] == 0x0064 && segs[1] == 0xff9b && segs[2] == 1)
        {
            prop_assert!(meta);
        }
        if v6.is_loopback() || (segs[0] & 0xfe00) == 0xfc00 || (segs[0] & 0xffc0) == 0xfec0 {
            prop_assert!(priv_or_meta);
        }
    }

    #[test]
    fn prop_metadata_hosts_and_ips_cannot_be_allowlisted(
        host in arb_metadata_host(),
        meta_v4 in arb_metadata_or_special_ipv4(),
        scheme in arb_bad_scheme(),
        port in 1u16..=65535,
        block_private in any::<bool>(),
    ) {
        prop_assert!(is_metadata_hostname(&host));

        let url_host = Url::parse(&format!("http://{host}:{port}/latest")).unwrap();
        let allow_host = vec![host.clone(), format!("{host}:{port}")];
        prop_assert!(matches!(
            validate_target_url(&url_host, block_private, &allow_host),
            Err(NetError::SsrfBlocked(_))
        ));

        let url_ip = Url::parse(&format!("http://{meta_v4}:{port}/latest")).unwrap();
        let allow_ip = vec![meta_v4.to_string(), format!("{meta_v4}:{port}")];
        prop_assert!(matches!(
            validate_target_url(&url_ip, block_private, &allow_ip),
            Err(NetError::SsrfBlocked(_))
        ));

        let mapped = meta_v4.to_ipv6_mapped();
        let url_v6 = Url::parse(&format!("http://[{mapped}]:{port}/latest")).unwrap();
        let allow_v6 = vec![format!("[{mapped}]:{port}"), mapped.to_string()];
        prop_assert!(matches!(
            validate_target_url(&url_v6, block_private, &allow_v6),
            Err(NetError::SsrfBlocked(_))
        ));

        let aws_v6 = Url::parse("http://[fd00:ec2::254]/latest/meta-data/").unwrap();
        let allow_aws = vec!["fd00:ec2::254".to_owned(), "[fd00:ec2::254]:80".to_owned()];
        prop_assert!(matches!(
            validate_target_url(&aws_v6, block_private, &allow_aws),
            Err(NetError::SsrfBlocked(_))
        ));

        if let Ok(bad_scheme_url) = Url::parse(&format!("{scheme}://example.com/x")) {
            prop_assert!(matches!(
                validate_target_url(&bad_scheme_url, block_private, &["example.com".to_owned()]),
                Err(NetError::SsrfBlocked(_))
            ));
        }
    }

    #[test]
    fn prop_storage_redirect_forbids_cross_host_port_and_metadata(
        h1 in arb_label(),
        h2 in arb_label(),
        p1 in 1u16..=65535,
        p2 in 1u16..=65535,
        https1 in any::<bool>(),
        https2 in any::<bool>(),
        meta_host in arb_metadata_host(),
        meta_v4 in arb_metadata_or_special_ipv4(),
    ) {
        let s1 = if https1 { "https" } else { "http" };
        let s2 = if https2 { "https" } else { "http" };
        let origin = Url::parse(&format!("{s1}://{h1}.example.com:{p1}/bucket/obj")).unwrap();
        let target = Url::parse(&format!("{s2}://{h2}.example.com:{p2}/bucket/obj2")).unwrap();

        let same_host = h1.eq_ignore_ascii_case(&h2);
        let upgrade = s1 == "http" && p1 == 80 && s2 == "https" && p2 == 443;
        let expected_ok = same_host && (p1 == p2 || upgrade);
        prop_assert_eq!(validate_storage_redirect_url(&origin, &target).is_ok(), expected_ok);

        let to_meta_host = Url::parse(&format!("http://{meta_host}/latest")).unwrap();
        prop_assert!(validate_storage_redirect_url(&origin, &to_meta_host).is_err());

        let to_meta_ip = Url::parse(&format!("http://{meta_v4}/latest")).unwrap();
        prop_assert!(validate_storage_redirect_url(&origin, &to_meta_ip).is_err());
    }

    #[test]
    fn prop_dns_resolver_rejects_any_blocked_ip_in_multi_record_set(
        pub_ip in arb_public_ipv4(),
        bad_ip in arb_blocked_ip_strict(),
        bad_first in any::<bool>(),
    ) {
        let ips = if bad_first {
            vec![bad_ip, IpAddr::V4(pub_ip)]
        } else {
            vec![IpAddr::V4(pub_ip), bad_ip]
        };
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async move {
            let resolver = SsrfDnsResolver::new(
                true,
                vec![],
                Some(Arc::new(move |_| {
                    let list = ips.clone();
                    Box::pin(async move { Ok(list) })
                })),
            );
            let err = resolver
                .resolve_host("rebind.invalid")
                .await
                .expect_err("DNS set containing blocked IP must fail");
            assert!(
                matches!(err, NetError::SsrfBlocked(_)),
                "expected SSRF error, got: {err:?}"
            );
        });
    }
}

#[tokio::test]
async fn safe_http_client_rejects_dns_rebinding_end_to_end() {
    let cfg = SafeClientConfig::strict(Duration::from_millis(100)).with_lookup_fn(Arc::new(|_| {
        Box::pin(async {
            Ok(vec![
                IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34)),
                IpAddr::V4(Ipv4Addr::new(169, 254, 169, 254)),
            ])
        })
    }));
    let client = SafeHttpClient::new(cfg).unwrap();
    let err = client
        .request(Method::GET, "http://rebind.invalid/probe")
        .send()
        .await
        .expect_err("DNS set containing metadata IP must fail");
    assert!(
        extract_ssrf_error(&err).is_some(),
        "expected SSRF error, got: {err:?}"
    );
}

#[tokio::test]
async fn storage_dns_resolver_rejects_loopback_unless_opted_in_and_always_blocks_metadata() {
    let ep = Url::parse("http://bucket.invalid/").unwrap();
    let blocked_lo = build_storage_client(
        Duration::from_millis(100),
        Duration::from_millis(100),
        &ep,
        false,
        Some(Arc::new(|_| {
            Box::pin(async { Ok(vec![IpAddr::V4(Ipv4Addr::LOCALHOST)]) })
        })),
    )
    .unwrap();
    let err = blocked_lo
        .get("http://bucket.invalid/k")
        .send()
        .await
        .expect_err("loopback DNS must be rejected when allow_loopback_dns=false");
    assert!(extract_ssrf_error(&err).is_some(), "{err:?}");

    let blocked_meta = build_storage_client(
        Duration::from_millis(100),
        Duration::from_millis(100),
        &ep,
        true,
        Some(Arc::new(|_| {
            Box::pin(async { Ok(vec![IpAddr::V4(Ipv4Addr::new(169, 254, 169, 254))]) })
        })),
    )
    .unwrap();
    let err = blocked_meta
        .get("http://bucket.invalid/k")
        .send()
        .await
        .expect_err("metadata DNS must remain rejected even when allow_loopback_dns=true");
    assert!(extract_ssrf_error(&err).is_some(), "{err:?}");
}

async fn read_http_head(stream: &mut tokio::net::TcpStream) {
    let mut rd = BufReader::new(stream);
    let mut line = String::new();
    while rd.read_line(&mut line).await.unwrap_or(0) > 0 && !line.trim().is_empty() {
        line.clear();
    }
}

async fn spawn_post_counter<F, Fut>(
    handler: F,
) -> (String, Arc<AtomicUsize>, tokio::task::JoinHandle<()>)
where
    F: Fn(tokio::net::TcpStream) -> Fut + Send + Sync + 'static,
    Fut: std::future::Future<Output = ()> + Send + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let hits = Arc::new(AtomicUsize::new(0));
    let hc = Arc::clone(&hits);
    let h = Arc::new(handler);
    let task = tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            hc.fetch_add(1, Ordering::SeqCst);
            let h = Arc::clone(&h);
            tokio::spawn(async move { h(stream).await });
        }
    });
    (format!("http://{addr}/pay"), hits, task)
}

/// PAY-03: `SafeHttpClient` MUST never automatically retry a non-idempotent POST on
/// 429/5xx responses, abrupt EOF, or request timeout.
#[tokio::test]
async fn live_loopback_pay03_safe_http_client_never_retries_post_on_5xx_429_eof_or_timeout() {
    for status in [429u16, 500, 502, 503, 504] {
        let (url, hits, task) = spawn_post_counter(move |mut s| async move {
            read_http_head(&mut s).await;
            let resp = format!(
                "HTTP/1.1 {status} Err\r\nContent-Length: 2\r\nConnection: close\r\n\r\nno"
            );
            s.write_all(resp.as_bytes()).await.ok();
            s.shutdown().await.ok();
        })
        .await;
        let client = SafeHttpClient::for_endpoint(Duration::from_secs(2), &url).unwrap();
        let resp = client
            .request(Method::POST, &url)
            .body(r#"{"amount":100}"#)
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status().as_u16(), status);
        assert_eq!(
            hits.load(Ordering::SeqCst),
            1,
            "POST was retried on HTTP {status}"
        );
        task.abort();
    }

    // Abrupt EOF before response headers.
    let (url, hits, task) = spawn_post_counter(|mut s| async move {
        read_http_head(&mut s).await;
        s.shutdown().await.ok();
    })
    .await;
    let client = SafeHttpClient::for_endpoint(Duration::from_secs(2), &url).unwrap();
    let res = client
        .request(Method::POST, &url)
        .body(r#"{"amount":100}"#)
        .send()
        .await;
    assert!(res.is_err(), "expected EOF error");
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(hits.load(Ordering::SeqCst), 1, "POST was retried on EOF");
    task.abort();

    // Request timeout before response arrives.
    let (url, hits, task) = spawn_post_counter(|mut s| async move {
        read_http_head(&mut s).await;
        tokio::time::sleep(Duration::from_secs(2)).await;
        s.shutdown().await.ok();
    })
    .await;
    let client = SafeHttpClient::for_endpoint(Duration::from_millis(150), &url).unwrap();
    let res = client
        .request(Method::POST, &url)
        .body(r#"{"amount":100}"#)
        .send()
        .await;
    assert!(res.is_err(), "expected timeout error");
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(
        hits.load(Ordering::SeqCst),
        1,
        "POST was retried on timeout"
    );
    task.abort();
}

#[tokio::test]
async fn live_loopback_redirect_to_blocked_targets_and_loop_are_rejected() {
    let (victim_url, victim_hits, victim_task) = spawn_post_counter(|mut s| async move {
        read_http_head(&mut s).await;
        s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 6\r\nConnection: close\r\n\r\nSECRET")
            .await
            .ok();
        s.shutdown().await.ok();
    })
    .await;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let origin_hits = Arc::new(AtomicUsize::new(0));
    let oh = Arc::clone(&origin_hits);
    let vu = victim_url.clone();
    let srv_task = tokio::spawn(async move {
        while let Ok((mut s, _)) = listener.accept().await {
            oh.fetch_add(1, Ordering::SeqCst);
            let mut rd = BufReader::new(&mut s);
            let mut first = String::new();
            rd.read_line(&mut first).await.ok();
            let mut line = String::new();
            while rd.read_line(&mut line).await.unwrap_or(0) > 0 && !line.trim().is_empty() {
                line.clear();
            }
            let path = first.split_whitespace().nth(1).unwrap_or("/");
            let (code, loc) = match path {
                "/meta-ip" => (302, "http://169.254.169.254/latest/meta-data/"),
                "/meta-host" => (302, "http://metadata.google.internal/"),
                "/mapped" => (302, "http://[::ffff:127.0.0.1]:80/"),
                "/file" => (302, "file:///etc/passwd"),
                "/victim" => (302, vu.as_str()),
                "/victim-307" => (307, vu.as_str()),
                "/loop" => (302, "/loop"),
                _ => (200, ""),
            };
            let resp = if loc.is_empty() {
                "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".to_owned()
            } else {
                format!(
                    "HTTP/1.1 {code} Found\r\nLocation: {loc}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                )
            };
            s.write_all(resp.as_bytes()).await.ok();
            s.shutdown().await.ok();
        }
    });

    let base = format!("http://{addr}");
    let client = SafeHttpClient::for_endpoint(Duration::from_secs(2), &base).unwrap();
    for path in ["/meta-ip", "/meta-host", "/mapped", "/victim", "/loop"] {
        let err = client
            .request(Method::GET, format!("{base}{path}"))
            .send()
            .await
            .expect_err(&format!("GET {path} must be blocked"));
        assert!(
            extract_ssrf_error(&err).is_some(),
            "GET {path} expected SSRF error, got {err:?}"
        );
    }

    // reqwest declines non-http(s) redirect schemes without invoking Policy::custom; verify it
    // never follows `file://` and `validate_url` explicitly rejects the `Location` target.
    match client
        .request(Method::GET, format!("{base}/file"))
        .send()
        .await
    {
        Err(err) => assert!(extract_ssrf_error(&err).is_some(), "{err:?}"),
        Ok(resp) => {
            assert_eq!(resp.status().as_u16(), 302);
            assert_eq!(resp.url().as_str(), format!("{base}/file"));
            let loc = resp
                .headers()
                .get(reqwest::header::LOCATION)
                .unwrap()
                .to_str()
                .unwrap();
            assert!(matches!(
                client.validate_url(loc),
                Err(NetError::SsrfBlocked(_))
            ));
        }
    }

    let post_before = origin_hits.load(Ordering::SeqCst);
    let err = client
        .request(Method::POST, format!("{base}/victim-307"))
        .body("payload")
        .send()
        .await
        .expect_err("POST 307 redirect to non-allowlisted loopback must be blocked");
    assert!(extract_ssrf_error(&err).is_some(), "{err:?}");
    assert_eq!(origin_hits.load(Ordering::SeqCst) - post_before, 1);
    assert_eq!(victim_hits.load(Ordering::SeqCst), 0);

    srv_task.abort();
    victim_task.abort();
}
