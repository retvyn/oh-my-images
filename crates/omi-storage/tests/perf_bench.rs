use std::hint::black_box;
use std::net::{IpAddr, Ipv4Addr};
use std::time::{Duration, Instant};

use bytes::Bytes;
use chrono::{TimeZone, Utc};
use omi_net::sigv4::{EMPTY_PAYLOAD_SHA256, SigV4Credentials, presign_url, sign_headers};
use omi_storage::util::{
    build_metadata_safe_http_client, clean_key, is_metadata_hostname, is_metadata_or_link_local_ip,
    mime_from_ext, validate_storage_redirect_url,
};
use omi_storage::{LocalDriver, StorageDriver, StorageOptions, list_schemas};
use url::Url;

fn report(name: &str, iters: u64, elapsed: Duration) {
    let ns = elapsed.as_nanos() as f64 / iters as f64;
    println!(
        "BENCH storage/{name:<34} {ns:10.1} ns/op  ({:11.0} ops/s)",
        1e9 / ns.max(0.01)
    );
}

fn bench(name: &str, iters: u64, mut f: impl FnMut()) {
    for _ in 0..iters.min(20) {
        f();
    }
    let t0 = Instant::now();
    for _ in 0..iters {
        f();
    }
    report(name, iters, t0.elapsed());
}

#[tokio::test]
async fn perf_storage_microbench() {
    let ep = Url::parse("https://s3.us-east-1.amazonaws.com").expect("u");
    bench("client_metadata_safe_new", 2_000, || {
        black_box(
            build_metadata_safe_http_client(
                black_box("s3"),
                Duration::from_secs(300),
                black_box(&ep),
            )
            .expect("c"),
        );
    });

    let creds = SigV4Credentials {
        access_key: "AKIAIOSFODNN7EXAMPLE",
        secret_key: "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY",
        region: "us-east-1",
        service: "s3",
    };
    let now = Utc
        .with_ymd_and_hms(2026, 6, 1, 12, 0, 0)
        .single()
        .expect("ts");
    let extra = vec![
        ("content-type".to_string(), "image/webp".to_string()),
        ("x-amz-meta-author".to_string(), "omi".to_string()),
    ];
    let q = [
        ("list-type", "2"),
        ("max-keys", "1000"),
        ("prefix", "2026/12/"),
    ];
    bench("sigv4_sign_headers", 30_000, || {
        black_box(sign_headers(
            black_box(&creds),
            "PUT",
            black_box("/my-bucket/2026/12/photo 01.webp"),
            black_box(&q),
            "s3.us-east-1.amazonaws.com",
            black_box(&extra),
            EMPTY_PAYLOAD_SHA256,
            black_box(now),
        ));
    });
    bench("sigv4_presign_url", 30_000, || {
        black_box(presign_url(
            black_box(&creds),
            "GET",
            "https",
            "s3.us-east-1.amazonaws.com",
            black_box("/my-bucket/2026/12/photo.webp"),
            &[],
            900,
            black_box(now),
        ));
    });

    let orig = Url::parse("https://s3.us-east-1.amazonaws.com/b/k1").expect("o");
    let same = Url::parse("https://S3.US-EAST-1.AMAZONAWS.COM/b/k2").expect("s");
    let ip = IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34));
    bench("ssrf_host_ip_redirect_checks", 100_000, || {
        black_box(is_metadata_hostname(black_box(
            "s3.us-east-1.amazonaws.com",
        )));
        black_box(is_metadata_hostname(black_box(
            "sub.metadata.google.internal.",
        )));
        black_box(is_metadata_or_link_local_ip(black_box(ip)));
        black_box(validate_storage_redirect_url(
            "s3",
            black_box(&orig),
            black_box(&same),
        ))
        .ok();
    });

    bench("mime_from_ext_and_clean_key", 100_000, || {
        black_box(mime_from_ext(black_box("2026/12/photo.webp")));
        black_box(mime_from_ext(black_box("2026/12/archive.zip")));
        black_box(clean_key(black_box("2026/12/photo.webp")).expect("k"));
    });

    bench("list_schemas_fetch", 5_000, || {
        black_box(list_schemas());
    });

    let dir = tempfile::tempdir().expect("tmp");
    let drv = LocalDriver::new(StorageOptions {
        root_dir: dir.path().to_string_lossy().into(),
        url_prefix: "/i".into(),
        ..Default::default()
    })
    .expect("local");
    let payload = Bytes::from(vec![0xABu8; 64 * 1024]);
    let keys: Vec<String> = (0..16).map(|i| format!("2026/12/obj_{i}.webp")).collect();
    let n = 300u64;

    // Warmup populates root directory & canon_root cache (realistic steady-state disk ops).
    for k in &keys {
        drv.put(k, payload.clone(), "image/webp")
            .await
            .expect("warm");
    }
    let t0 = Instant::now();
    for i in 0..n {
        drv.put(&keys[(i as usize) % 16], payload.clone(), "image/webp")
            .await
            .expect("put");
    }
    report("local_atomic_put_64kb", n, t0.elapsed());

    let t0 = Instant::now();
    for i in 0..n {
        black_box(drv.stat(&keys[(i as usize) % 16]).await.expect("stat"));
    }
    report("local_stat", n, t0.elapsed());

    let t0 = Instant::now();
    for i in 0..n {
        black_box(drv.get_bytes(&keys[(i as usize) % 16]).await.expect("get"));
    }
    report("local_get_bytes_64kb", n, t0.elapsed());
}
