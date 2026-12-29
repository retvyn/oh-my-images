#![expect(clippy::unwrap_used)]

mod common;

use std::collections::HashMap;
use std::future::Future;
use std::hint::black_box;
use std::net::IpAddr;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use axum::Router;
use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, Uri, header};
use axum::middleware as axum_mw;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use bytes::Bytes;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use futures_util::TryStreamExt;
use omi_core::config::EnvConfig;
use omi_core::model::{SCAN_STATUS_PASSED, VISIBILITY_PRIVATE, VISIBILITY_PUBLIC};
use omi_media::CloudCache;
use omi_media::cloud_cache::MAX_HOT_ASSET_ENTRY_BYTES;
use omi_server::AppState;
use omi_server::access_log::{
    AccessLogCollector, access_log_dropped_total, extract_referer_domain,
};
use omi_server::handler::delivery::{compute_delivery_etag, deliver_cached_or_storage_object};
use omi_server::middleware::{RateLimiter, TrustedProxies, edge_middleware};
use omi_server::webdist::{WebAssetSource, resolve_web_assets, serve_spa_request};
use omi_storage::{
    ByteStream, ListResult, LocalDriver, ObjectInfo, PROVIDER_LOCAL, StorageDriver, StorageOptions,
    StorageResult,
};
use omi_svc_admin::IpRule;
use omi_svc_admin::security::{CompiledIpRules, extract_referer_host_fast};
use omi_svc_media::DeliveryRecord;
use tempfile::TempDir;

type SFut<'a, T> = Pin<Box<dyn Future<Output = StorageResult<T>> + Send + 'a>>;

struct Stats {
    mean_us: f64,
    p50_us: f64,
    p99_us: f64,
    rps: f64,
}

impl Stats {
    fn from_batches(mut per_op_ns: Vec<f64>, total_ops: usize, total: Duration) -> Self {
        per_op_ns.sort_by(|a, b| a.total_cmp(b));
        let n = per_op_ns.len().max(1);
        let secs = total.as_secs_f64().max(1e-9);
        Self {
            mean_us: secs * 1e6 / (total_ops.max(1) as f64),
            p50_us: per_op_ns[n / 2] / 1e3,
            p99_us: per_op_ns[((n * 99) / 100).min(n - 1)] / 1e3,
            rps: (total_ops as f64) / secs,
        }
    }
}

/// Batched sync benchmark: avoids `Instant::now()` syscall distortion on sub-microsecond hot paths.
fn bench_sync(batches: usize, batch_ops: usize, mut f: impl FnMut()) -> Stats {
    let mut samples = Vec::with_capacity(batches);
    let t_all = Instant::now();
    for _ in 0..batches {
        let t0 = Instant::now();
        for _ in 0..batch_ops {
            f();
        }
        samples.push(t0.elapsed().as_nanos() as f64 / (batch_ops as f64));
    }
    Stats::from_batches(samples, batches * batch_ops, t_all.elapsed())
}

async fn bench_async<F, Fut>(batches: usize, batch_ops: usize, mut f: F) -> Stats
where
    F: FnMut() -> Fut,
    Fut: Future<Output = ()>,
{
    let mut samples = Vec::with_capacity(batches);
    let t_all = Instant::now();
    for _ in 0..batches {
        let t0 = Instant::now();
        for _ in 0..batch_ops {
            f().await;
        }
        samples.push(t0.elapsed().as_nanos() as f64 / (batch_ops as f64));
    }
    Stats::from_batches(samples, batches * batch_ops, t_all.elapsed())
}

struct CountingLocalDriver {
    inner: LocalDriver,
    get_calls: Arc<AtomicU64>,
    stat_calls: Arc<AtomicU64>,
}

macro_rules! fwd_drv {
    ($fn_name:ident (& $self:ident $(, $a:ident : $t:ty)*) -> $r:ty; [$($lt:lifetime),*]; $b:expr) => {
        fn $fn_name<$($lt,)* 'r>(&'a $self, $($a: $t),*) -> SFut<'r, $r> where $($lt: 'r,)* Self: 'r { $b }
    };
}

impl StorageDriver for CountingLocalDriver {
    fn provider(&self) -> &str {
        self.inner.provider()
    }
    fn public_url(&self, k: &str) -> String {
        self.inner.public_url(k)
    }
    fn as_local(&self) -> Option<&LocalDriver> {
        Some(&self.inner)
    }
    fwd_drv!(put(&self, k: &'b str, d: Bytes, ct: &'c str) -> (); ['a, 'b, 'c]; self.inner.put(k, d, ct));
    fwd_drv!(put_stream(&self, k: &'b str, st: ByteStream, sz: Option<u64>, ct: &'c str) -> (); ['a, 'b, 'c]; self.inner.put_stream(k, st, sz, ct));
    fwd_drv!(get(&self, k: &'b str) -> (ByteStream, ObjectInfo); ['a, 'b]; { self.get_calls.fetch_add(1, Ordering::Relaxed); self.inner.get(k) });
    fwd_drv!(stat(&self, k: &'b str) -> ObjectInfo; ['a, 'b]; { self.stat_calls.fetch_add(1, Ordering::Relaxed); self.inner.stat(k) });
    fwd_drv!(delete(&self, k: &'b str) -> (); ['a, 'b]; self.inner.delete(k));
    fwd_drv!(list(&self, p: &'b str, tok: Option<&'c str>, max: usize) -> ListResult; ['a, 'b, 'c]; self.inner.list(p, tok, max));
    fwd_drv!(signed_url(&self, k: &'b str, ttl: Duration) -> String; ['a, 'b]; self.inner.signed_url(k, ttl));
    fwd_drv!(test_connection(&self) -> (); ['a]; self.inner.test_connection());
}

struct BenchEnv {
    _tmp: TempDir,
    drv: Arc<dyn StorageDriver>,
    cloud_cache: Arc<CloudCache>,
    get_calls: Arc<AtomicU64>,
    stat_calls: Arc<AtomicU64>,
}

impl BenchEnv {
    fn new() -> Self {
        let tmp = TempDir::new().unwrap();
        let inner = LocalDriver::new(StorageOptions {
            root_dir: tmp.path().join("uploads").to_string_lossy().into_owned(),
            ..Default::default()
        })
        .unwrap();
        let (get_calls, stat_calls) = (Arc::new(AtomicU64::new(0)), Arc::new(AtomicU64::new(0)));
        let drv = Arc::new(CountingLocalDriver {
            inner,
            get_calls: Arc::clone(&get_calls),
            stat_calls: Arc::clone(&stat_calls),
        });
        let cloud_cache = Arc::new(CloudCache::new(tmp.path().join("cloud_cache")));
        Self {
            _tmp: tmp,
            drv,
            cloud_cache,
            get_calls,
            stat_calls,
        }
    }
    async fn put_jpg(&self, key: &str, bytes: &[u8]) {
        self.drv
            .put(key, Bytes::copy_from_slice(bytes), "image/jpeg")
            .await
            .unwrap();
    }
    async fn deliver(
        &self,
        m: &Method,
        thumb: bool,
        hdrs: &HeaderMap,
        rec: &DeliveryRecord,
        priv_flag: bool,
    ) -> Response {
        deliver_cached_or_storage_object(
            m,
            thumb,
            hdrs,
            rec,
            PROVIDER_LOCAL,
            &self.drv,
            &self.cloud_cache,
            priv_flag,
        )
        .await
    }
    fn gets(&self) -> u64 {
        self.get_calls.load(Ordering::Relaxed)
    }
    fn stats(&self) -> u64 {
        self.stat_calls.load(Ordering::Relaxed)
    }
    fn reset(&self) {
        self.get_calls.store(0, Ordering::Relaxed);
        self.stat_calls.store(0, Ordering::Relaxed);
    }
}

fn make_record(
    sk: &str,
    obj: &str,
    th: &str,
    size: i64,
    vis: &str,
    exp: Option<DateTime<Utc>>,
) -> DeliveryRecord {
    DeliveryRecord {
        photo_id: "11111111-1111-1111-1111-111111111111".into(),
        short_key: sk.into(),
        storage_id: "22222222-2222-2222-2222-222222222222".into(),
        user_id: Some("33333333-3333-3333-3333-333333333333".into()),
        group_id: "44444444-4444-4444-4444-444444444444".into(),
        object_key: obj.into(),
        thumb_key: th.into(),
        mime_type: "image/jpeg".into(),
        ext: "jpg".into(),
        size_bytes: size,
        visibility: vis.into(),
        scan_status: SCAN_STATUS_PASSED.into(),
        blob_status: "active".into(),
        expires_at: exp,
    }
}

async fn read_body(resp: Response) -> Bytes {
    axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap()
}
fn inm_headers(etag: &str) -> HeaderMap {
    let mut h = HeaderMap::new();
    h.insert(header::IF_NONE_MATCH, HeaderValue::from_str(etag).unwrap());
    h
}

/// Pre-optimization baseline delivery: opens file via `StorageDriver::get()` on EVERY request (incl. 304 & HEAD).
async fn baseline_cold_disk_delivery(
    method: &Method,
    query: &HashMap<String, String>,
    req_headers: &HeaderMap,
    rec: &DeliveryRecord,
    drv: &Arc<dyn StorageDriver>,
) -> Response {
    let want_thumb = query
        .get("thumb")
        .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
    let target_key = if want_thumb && !rec.thumb_key.is_empty() {
        &rec.thumb_key
    } else {
        &rec.object_key
    };
    let Ok((stream, info)) = drv.get(target_key).await else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let mut h = HeaderMap::new();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_str(&rec.mime_type).unwrap(),
    );
    let quoted = format!("\"{}\"", info.etag.trim_matches('"'));
    h.insert(header::ETAG, HeaderValue::from_str(&quoted).unwrap());
    h.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("public, max-age=300, must-revalidate"),
    );
    if req_headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|s| s.trim() == quoted)
    {
        let mut r = Response::new(Body::empty());
        (*r.status_mut(), *r.headers_mut()) = (StatusCode::NOT_MODIFIED, h);
        return r;
    }
    if info.size > 0 {
        h.insert(
            header::CONTENT_LENGTH,
            HeaderValue::from_str(&info.size.to_string()).unwrap(),
        );
    }
    let body = if *method == Method::HEAD {
        Body::empty()
    } else {
        Body::from_stream(stream.map_err(|e| std::io::Error::other(e.to_string())))
    };
    let mut r = Response::new(body);
    (*r.status_mut(), *r.headers_mut()) = (StatusCode::OK, h);
    r
}

#[derive(Clone)]
struct BenchState {
    rec: DeliveryRecord,
    drv: Arc<dyn StorageDriver>,
    cloud_cache: Arc<CloudCache>,
}

async fn opt_handler(
    State(bs): State<BenchState>,
    method: Method,
    Path(_): Path<String>,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    let thumb = uri
        .query()
        .is_some_and(|q| q == "thumb=1" || q.eq_ignore_ascii_case("thumb=true"));
    deliver_cached_or_storage_object(
        &method,
        thumb,
        &headers,
        &bs.rec,
        PROVIDER_LOCAL,
        &bs.drv,
        &bs.cloud_cache,
        false,
    )
    .await
}

async fn base_handler(
    State(bs): State<BenchState>,
    method: Method,
    Path(_): Path<String>,
    Query(query): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> Response {
    baseline_cold_disk_delivery(&method, &query, &headers, &bs.rec, &bs.drv).await
}

#[tokio::test]
async fn safety_hot_asset_privacy_expiry_invalidation_size_cap_ratelimit_and_webdist() {
    let env = BenchEnv::new();
    let (main_b, thumb_b, big_b) = (
        vec![0xABu8; 32 << 10],
        vec![0xCDu8; 8 << 10],
        vec![0xEFu8; MAX_HOT_ASSET_ENTRY_BYTES + 4096],
    );
    for (k, b) in [
        ("2026/12/pub.jpg", &main_b),
        ("thumbs/2026/12/pub.jpg", &thumb_b),
        ("2026/12/priv.jpg", &main_b),
        ("2026/12/big.jpg", &big_b),
    ] {
        env.put_jpg(k, b).await;
    }

    // 1. Private photo MUST NEVER enter hot-asset RAM cache or return 304.
    let priv_rec = make_record(
        "privKey01",
        "2026/12/priv.jpg",
        "",
        main_b.len() as i64,
        VISIBILITY_PRIVATE,
        None,
    );
    let priv_etag = format!(
        "\"{}\"",
        compute_delivery_etag(&priv_rec, &priv_rec.object_key, false)
    );
    let r_priv = env
        .deliver(
            &Method::GET,
            false,
            &inm_headers(&priv_etag),
            &priv_rec,
            true,
        )
        .await;
    assert_eq!(
        (
            r_priv.status(),
            r_priv
                .headers()
                .get(header::CACHE_CONTROL)
                .unwrap()
                .as_bytes()
        ),
        (StatusCode::OK, b"private, no-store".as_slice())
    );
    assert!(
        env.cloud_cache
            .get_hot_asset(&priv_rec.short_key, false, &priv_rec.object_key)
            .is_none()
    );
    let _ = read_body(r_priv).await;

    // 2. Public hot asset populates RAM + L0 on 1st GET, 0-syscall on subsequent GET/HEAD, evicts both on invalidate_photo.
    let pub_rec = make_record(
        "pubKey01",
        "2026/12/pub.jpg",
        "thumbs/2026/12/pub.jpg",
        main_b.len() as i64,
        VISIBILITY_PUBLIC,
        None,
    );
    let empty = HeaderMap::new();
    let g0 = env.gets();
    for _ in 0..3 {
        let r = env
            .deliver(&Method::GET, false, &empty, &pub_rec, false)
            .await;
        assert_eq!(
            (r.status(), read_body(r).await.as_ref()),
            (StatusCode::OK, main_b.as_slice())
        );
    }
    assert_eq!(env.gets(), g0 + 1);

    assert_eq!(
        read_body(
            env.deliver(&Method::GET, true, &empty, &pub_rec, false)
                .await
        )
        .await
        .as_ref(),
        thumb_b.as_slice()
    );
    let s0 = env.stats();
    let rh = env
        .deliver(&Method::HEAD, true, &empty, &pub_rec, false)
        .await;
    assert_eq!(
        (
            rh.status(),
            rh.headers()
                .get(header::CONTENT_LENGTH)
                .unwrap()
                .to_str()
                .unwrap()
        ),
        (StatusCode::OK, thumb_b.len().to_string().as_str())
    );
    assert_eq!(env.stats(), s0);

    let updated = vec![0x99u8; 32 << 10];
    env.put_jpg("2026/12/pub.jpg", &updated).await;
    env.cloud_cache
        .invalidate_photo(&pub_rec.short_key)
        .unwrap();
    assert!(
        env.cloud_cache
            .get_hot_asset(&pub_rec.short_key, false, &pub_rec.object_key)
            .is_none()
    );
    assert!(
        env.cloud_cache
            .get_hot_asset(&pub_rec.short_key, true, &pub_rec.thumb_key)
            .is_none()
    );
    assert_eq!(
        read_body(
            env.deliver(&Method::GET, false, &empty, &pub_rec, false)
                .await
        )
        .await
        .as_ref(),
        updated.as_slice()
    );

    // CE-G1 epoch fencing prevents stale write-back racing with `invalidate_photo`.
    let stale_ep = env.cloud_cache.hot_asset_epoch("raceKey");
    env.cloud_cache.invalidate_photo("raceKey").unwrap();
    assert!(
        env.cloud_cache
            .put_hot_asset(
                "raceKey",
                false,
                "2026/12/race.jpg",
                Bytes::from(vec![1u8; 64]),
                "image/jpeg",
                "etag",
                None,
                stale_ep
            )
            .is_none()
    );

    // 3. Expiry eviction & Cache-Control clamp.
    let ep = env.cloud_cache.hot_asset_epoch("expKey");
    assert!(
        env.cloud_cache
            .put_hot_asset(
                "expKey",
                false,
                "2026/12/exp.jpg",
                Bytes::from(vec![7u8; 128]),
                "image/jpeg",
                "etag-exp",
                Some(SystemTime::now() + Duration::from_millis(40)),
                ep
            )
            .is_some()
    );
    tokio::time::sleep(Duration::from_millis(60)).await;
    assert!(
        env.cloud_cache
            .get_hot_asset("expKey", false, "2026/12/exp.jpg")
            .is_none()
    );
    let exp_rec = make_record(
        "expClamp",
        "2026/12/pub.jpg",
        "",
        main_b.len() as i64,
        VISIBILITY_PUBLIC,
        Some(Utc::now() + ChronoDuration::seconds(45)),
    );
    let cc = env
        .deliver(&Method::HEAD, false, &empty, &exp_rec, false)
        .await
        .headers()
        .get(header::CACHE_CONTROL)
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    assert!(
        cc.starts_with("public, max-age=") && !cc.contains("max-age=300"),
        "got {cc}"
    );

    // 4. Oversized (> 256 KiB) streams without caching.
    let big_rec = make_record(
        "bigKey01",
        "2026/12/big.jpg",
        "",
        big_b.len() as i64,
        VISIBILITY_PUBLIC,
        None,
    );
    let r_big = env
        .deliver(&Method::GET, false, &empty, &big_rec, false)
        .await;
    assert_eq!(
        (r_big.status(), read_body(r_big).await.len()),
        (StatusCode::OK, big_b.len())
    );
    assert!(
        env.cloud_cache
            .get_hot_asset(&big_rec.short_key, false, &big_rec.object_key)
            .is_none()
    );

    // 5. Non-blocking AccessLogCollector drop counter + fast referer domain parity.
    let d0 = access_log_dropped_total();
    AccessLogCollector::closed_for_test().record_delivery(
        Arc::new(pub_rec),
        123,
        None,
        200,
        None,
        false,
    );
    assert!(access_log_dropped_total() > d0);
    for raw in [
        "",
        "https://Example.COM/path?a=1",
        "http://sub.domain.org:8443/gallery#top",
        "https://user:pass@auth.example.net/x",
        "https://[::1]:8080/img",
        "not-a-valid-url",
    ] {
        let want = url::Url::parse(raw.trim())
            .ok()
            .and_then(|u| u.host_str().map(|h| h.trim().to_ascii_lowercase()))
            .unwrap_or_default();
        assert_eq!(extract_referer_domain(raw), want, "referer {raw:?}");
    }

    // 6. RateLimiter: per-IP isolation, burst=10, and CE-A8 bounded cap under 10k-key flood.
    let rl = RateLimiter::new();
    for _ in 0..10 {
        assert!(rl.allow_login("203.0.113.10", "Victim"));
    }
    assert!(!rl.allow_login("203.0.113.10", "victim") && rl.allow_login("203.0.113.11", "victim"));
    for i in 0..10_000u32 {
        assert!(rl.allow_login(&format!("10.0.{}.{}", i >> 8, i & 0xff), "flood"));
    }

    // 7. Embedded webdist: prebuilt ETag 304, traversal rejection, missing .js 404.
    let src = WebAssetSource::Embedded {
        origin: "embedded".into(),
    };
    let r_idx = serve_spa_request(&src, &Method::GET, "/", &empty).await;
    assert_eq!(r_idx.status(), StatusCode::OK);
    let etag = r_idx
        .headers()
        .get(header::ETAG)
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    assert_eq!(
        serve_spa_request(&src, &Method::GET, "/", &inm_headers(&etag))
            .await
            .status(),
        StatusCode::NOT_MODIFIED
    );
    assert_eq!(
        serve_spa_request(&src, &Method::GET, "/../etc/passwd", &empty)
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        serve_spa_request(&src, &Method::GET, "/missing.js", &empty)
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn perf_delivery_bench_cold_vs_hot_ram_vs_zero_syscall_304_and_head() {
    let env = BenchEnv::new();
    let (asset_b, thumb_b) = (vec![0x5Au8; 64 << 10], vec![0x3Cu8; 16 << 10]);
    env.put_jpg("2026/12/bench01.jpg", &asset_b).await;
    env.put_jpg("thumbs/2026/12/bench01.jpg", &thumb_b).await;
    let rec = make_record(
        "bench01",
        "2026/12/bench01.jpg",
        "thumbs/2026/12/bench01.jpg",
        asset_b.len() as i64,
        VISIBILITY_PUBLIC,
        None,
    );

    let (empty_m, empty_h) = (HashMap::new(), HeaderMap::new());
    let (cold_n, hot_b, hot_k, http_n) = if cfg!(debug_assertions) {
        (10, 10, 20, 10)
    } else {
        (500, 200, 100, 500)
    };

    let first_base =
        baseline_cold_disk_delivery(&Method::GET, &empty_m, &empty_h, &rec, &env.drv).await;
    let base_etag = first_base
        .headers()
        .get(header::ETAG)
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    let _ = read_body(first_base).await;

    env.reset();
    let cold_get = bench_async(cold_n, 1, || async {
        let r =
            baseline_cold_disk_delivery(&Method::GET, &HashMap::new(), &empty_h, &rec, &env.drv)
                .await;
        assert_eq!(
            (r.status(), read_body(r).await.len()),
            (StatusCode::OK, asset_b.len())
        );
    })
    .await;
    assert_eq!(env.gets(), cold_n as u64);

    let base_inm = inm_headers(&base_etag);
    env.reset();
    let base_304 = bench_async(cold_n, 1, || async {
        let r =
            baseline_cold_disk_delivery(&Method::GET, &HashMap::new(), &base_inm, &rec, &env.drv)
                .await;
        assert_eq!(r.status(), StatusCode::NOT_MODIFIED);
        black_box(r);
    })
    .await;

    let det_etag = format!(
        "\"{}\"",
        compute_delivery_etag(&rec, &rec.object_key, false)
    );
    let inm = inm_headers(&det_etag);
    env.reset();
    let opt_304 = bench_async(hot_b, hot_k, || async {
        let r = env.deliver(&Method::GET, false, &inm, &rec, false).await;
        assert_eq!(r.status(), StatusCode::NOT_MODIFIED);
        black_box(r);
    })
    .await;
    let opt_head = bench_async(hot_b, hot_k, || async {
        let r = env
            .deliver(&Method::HEAD, false, &empty_h, &rec, false)
            .await;
        assert_eq!(r.status(), StatusCode::OK);
        black_box(r);
    })
    .await;
    assert_eq!((env.gets(), env.stats()), (0, 0));

    let _ = read_body(
        env.deliver(&Method::GET, false, &empty_h, &rec, false)
            .await,
    )
    .await;
    let opt_hot_get = bench_async(hot_b, hot_k, || async {
        let r = env
            .deliver(&Method::GET, false, &empty_h, &rec, false)
            .await;
        assert_eq!(
            (r.status(), read_body(r).await.len()),
            (StatusCode::OK, asset_b.len())
        );
    })
    .await;
    let _ = read_body(env.deliver(&Method::GET, true, &empty_h, &rec, false).await).await;
    let opt_thumb = bench_async(hot_b, hot_k, || async {
        let r = env.deliver(&Method::GET, true, &empty_h, &rec, false).await;
        assert_eq!(
            (r.status(), read_body(r).await.len()),
            (StatusCode::OK, thumb_b.len())
        );
    })
    .await;
    assert_eq!(env.gets(), 2);

    // End-to-End Loopback HTTP over Single Fused `edge_middleware` vs Uncached Baseline
    let bs = BenchState {
        rec,
        drv: Arc::clone(&env.drv),
        cloud_cache: Arc::clone(&env.cloud_cache),
    };
    let mut cfg = EnvConfig::load_from_maps(".env", &Default::default(), &Default::default());
    cfg.data_dir = env._tmp.path().to_string_lossy().into_owned();
    let app_state = AppState::new(cfg, None, None, None, None, "bench");

    let opt_router = Router::new()
        .route("/i/{short_key}", get(opt_handler).head(opt_handler))
        .with_state(bs.clone())
        .layer(axum_mw::from_fn_with_state(
            (Arc::clone(&app_state), TrustedProxies::default()),
            edge_middleware,
        ));
    let base_router = Router::new()
        .route("/i/{short_key}", get(base_handler).head(base_handler))
        .with_state(bs);
    let ((opt_url, opt_h), (base_url, base_h)) = (
        common::spawn_router(opt_router).await,
        common::spawn_router(base_router).await,
    );
    omi_core::crypto::install_default_tls_provider();
    let client = reqwest::Client::new();
    for u in [&opt_url, &base_url] {
        let _ = client
            .get(format!("{u}/i/bench01"))
            .send()
            .await
            .unwrap()
            .bytes()
            .await
            .unwrap();
    }

    let http_cold = bench_async(http_n, 1, || async {
        let r = client
            .get(format!("{base_url}/i/bench01"))
            .send()
            .await
            .unwrap();
        assert_eq!(
            (r.status(), r.bytes().await.unwrap().len()),
            (StatusCode::OK, asset_b.len())
        );
    })
    .await;
    let g_http = env.gets();
    let http_hot = bench_async(http_n, 1, || async {
        let r = client
            .get(format!("{opt_url}/i/bench01"))
            .send()
            .await
            .unwrap();
        assert_eq!(
            (r.status(), r.bytes().await.unwrap().len()),
            (StatusCode::OK, asset_b.len())
        );
    })
    .await;
    let http_304 = bench_async(http_n, 1, || async {
        let r = client
            .get(format!("{opt_url}/i/bench01"))
            .header(header::IF_NONE_MATCH, &det_etag)
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::NOT_MODIFIED);
    })
    .await;
    assert_eq!(env.gets(), g_http);
    opt_h.abort();
    base_h.abort();

    // Static asset (`webdist`) BEFORE (disk read per req) vs AFTER (precomputed zero-copy embedded + 304)
    let web_tmp = TempDir::new().unwrap();
    std::fs::write(
        web_tmp.path().join("index.html"),
        b"<!doctype html><title>Oh-My-Images</title>",
    )
    .unwrap();
    let disk_src = resolve_web_assets(&web_tmp.path().to_string_lossy());
    let emb_src = WebAssetSource::Embedded {
        origin: "embedded".into(),
    };
    let emb_etag = serve_spa_request(&emb_src, &Method::GET, "/", &empty_h)
        .await
        .headers()
        .get(header::ETAG)
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    let emb_inm = inm_headers(&emb_etag);
    let web_disk = bench_async(cold_n, 1, || async {
        black_box(serve_spa_request(&disk_src, &Method::GET, "/", &empty_h).await);
    })
    .await;
    let web_emb = bench_async(hot_b, hot_k, || async {
        black_box(serve_spa_request(&emb_src, &Method::GET, "/", &empty_h).await);
    })
    .await;
    let web_304 = bench_async(hot_b, hot_k, || async {
        black_box(serve_spa_request(&emb_src, &Method::GET, "/", &emb_inm).await);
    })
    .await;

    let (get_x, inm_x) = (
        cold_get.mean_us / opt_hot_get.mean_us.max(1e-4),
        base_304.mean_us / opt_304.mean_us.max(1e-4),
    );
    println!("\n=== omi-server Edge/Delivery Benchmark (mean / p50 / p99 us | req/s) ===");
    for (lbl, b, a) in [
        ("1. Core GET 200 (64 KiB)", &cold_get, &opt_hot_get),
        ("3. Core Conditional 304 ", &base_304, &opt_304),
        ("6. Webdist SPA Static   ", &web_disk, &web_emb),
    ] {
        println!(
            "{lbl}: BEFORE={:.2}/{:.2}/{:.2}us ({:.0}/s) -> AFTER={:.2}/{:.2}/{:.2}us ({:.0}/s) | {:.1}x",
            b.mean_us,
            b.p50_us,
            b.p99_us,
            b.rps,
            a.mean_us,
            a.p50_us,
            a.p99_us,
            a.rps,
            b.mean_us / a.mean_us.max(1e-4)
        );
    }
    println!(
        "2. Core GET ?thumb=1    : AFTER={:.2}/{:.2}/{:.2}us ({:.0}/s) | 0 syscalls",
        opt_thumb.mean_us, opt_thumb.p50_us, opt_thumb.p99_us, opt_thumb.rps
    );
    println!(
        "4. Core HEAD 200        : AFTER={:.2}/{:.2}/{:.2}us ({:.0}/s) | {:.1}x vs disk",
        opt_head.mean_us,
        opt_head.p50_us,
        opt_head.p99_us,
        opt_head.rps,
        base_304.mean_us / opt_head.mean_us.max(1e-4)
    );
    println!(
        "5. HTTP+FusedEdge (TCP) : BEFORE={:.1}/{:.1}/{:.1}us ({:.0}/s) -> GET={:.1}/{:.1}/{:.1}us ({:.0}/s, {:.2}x) | 304={:.1}/{:.1}/{:.1}us ({:.0}/s, {:.2}x)",
        http_cold.mean_us,
        http_cold.p50_us,
        http_cold.p99_us,
        http_cold.rps,
        http_hot.mean_us,
        http_hot.p50_us,
        http_hot.p99_us,
        http_hot.rps,
        http_cold.mean_us / http_hot.mean_us.max(1e-4),
        http_304.mean_us,
        http_304.p50_us,
        http_304.p99_us,
        http_304.rps,
        http_cold.mean_us / http_304.mean_us.max(1e-4)
    );
    println!(
        "6b. Webdist SPA 304     : AFTER={:.2}/{:.2}/{:.2}us ({:.0}/s)",
        web_304.mean_us, web_304.p50_us, web_304.p99_us, web_304.rps
    );

    // 7. 10k-key working set (thrashing L0 TLS cache to exercise real CloudCache + epoch path).
    let n_keys = if cfg!(debug_assertions) { 512 } else { 10_000 };
    let small_b = vec![0x5Au8; 1024];
    for s in 0..64usize {
        env.put_jpg(&format!("2026/12/wk_{s:02}.jpg"), &small_b)
            .await;
    }
    let recs_10k: Vec<DeliveryRecord> = (0..n_keys)
        .map(|i| {
            make_record(
                &format!("wk{i:05}"),
                &format!("2026/12/wk_{:02}.jpg", i % 64),
                "",
                small_b.len() as i64,
                VISIBILITY_PUBLIC,
                None,
            )
        })
        .collect();
    for r in &recs_10k {
        let resp = env.deliver(&Method::GET, false, &empty_h, r, false).await;
        assert_eq!(resp.status(), StatusCode::OK);
        let _ = read_body(resp).await;
    }
    let mut cursor = 0usize;
    let (env_ref, hdr_ref) = (&env, &empty_h);
    let hot_10k = bench_async(hot_b, hot_k, || {
        let r = &recs_10k[cursor % n_keys];
        cursor = cursor.wrapping_add(1);
        async move {
            let resp = env_ref
                .deliver(&Method::GET, false, hdr_ref, r, false)
                .await;
            black_box(resp.status());
        }
    })
    .await;
    println!(
        "7. {n_keys}-Key Hot GET      : AFTER={:.2}/{:.2}/{:.2}us ({:.0}/s)",
        hot_10k.mean_us, hot_10k.p50_us, hot_10k.p99_us, hot_10k.rps
    );

    if !cfg!(debug_assertions) {
        assert!(
            get_x >= 20.0,
            "expected >=20x hot RAM GET speedup, got {get_x:.1}x"
        );
        assert!(
            inm_x >= 10.0 && opt_304.mean_us <= 2.0,
            "expected >=10x zero-syscall 304 speedup and <=2.0us latency, got {inm_x:.1}x ({:.2}us)",
            opt_304.mean_us
        );
    }
}

fn legacy_check_ip_blocked(rules_json: &str, client_ip: &str, now: DateTime<Utc>) -> bool {
    let (Ok(rules), Ok(ip)) = (
        serde_json::from_str::<Vec<IpRule>>(rules_json),
        client_ip.trim().parse::<IpAddr>(),
    ) else {
        return false;
    };
    let matches = |lt: &str| {
        rules.iter().any(|r| {
            if !r.enabled || r.list_type != lt || r.expires_at.is_some_and(|e| e <= now) {
                return false;
            }
            match r.cidr_or_ip.split_once('/') {
                Some((n, p)) => match (n.parse::<IpAddr>().ok(), p.parse::<u8>().ok(), ip) {
                    (Some(IpAddr::V4(n)), Some(p), IpAddr::V4(t)) if p <= 32 => {
                        let mask = if p == 0 { 0 } else { !0u32 << (32 - p) };
                        (u32::from(n) & mask) == (u32::from(t) & mask)
                    }
                    _ => false,
                },
                None => r.cidr_or_ip.parse::<IpAddr>().ok() == Some(ip),
            }
        })
    };
    !matches("allow") && matches("block")
}

#[test]
fn perf_and_safety_security_ip_rules_referer_and_ratelimiter() {
    let now = Utc::now();
    let mk = |id: String, cidr: String, list: &str, exp: Option<DateTime<Utc>>| IpRule {
        id,
        cidr_or_ip: cidr,
        list_type: list.into(),
        note: String::new(),
        enabled: true,
        expires_at: exp,
        created_at: now,
    };
    let mut rules: Vec<IpRule> = (1..=60u8)
        .map(|i| {
            mk(
                format!("blk-{i}"),
                format!("198.51.{i}.0/24"),
                "block",
                Some(now + ChronoDuration::hours(24)),
            )
        })
        .collect();
    rules.extend([
        mk("v4".into(), "203.0.113.0/24".into(), "block", None),
        mk("v6".into(), "::ffff:192.0.2.0/120".into(), "block", None),
        mk("allow".into(), "203.0.113.42".into(), "allow", None),
        mk(
            "exp".into(),
            "10.99.0.0/16".into(),
            "block",
            Some(now - ChronoDuration::seconds(1)),
        ),
    ]);

    let rules_json = serde_json::to_string(&rules).unwrap();
    let compiled = CompiledIpRules::from_rules(&rules);
    for (ip, blocked) in [
        ("203.0.113.5", true),
        ("::ffff:203.0.113.5", true),
        ("::ffff:203.0.113.42", false),
        ("192.0.2.77", true),
        ("::ffff:192.0.2.77", true),
        ("10.99.1.2", false),
        ("198.51.200.1", false),
    ] {
        assert_eq!(
            compiled.is_blocked(ip.parse().unwrap(), now),
            blocked,
            "ip={ip}"
        );
    }

    let (leg_b, leg_k, fast_b, fast_k) = if cfg!(debug_assertions) {
        (10, 5, 20, 25)
    } else {
        (100, 20, 200, 1000)
    };
    let test_ip = "198.51.200.1";
    let leg_ip = bench_sync(leg_b, leg_k, || {
        black_box(legacy_check_ip_blocked(
            black_box(&rules_json),
            black_box(test_ip),
            now,
        ));
    });
    let fast_ip = bench_sync(fast_b, fast_k, || {
        black_box(compiled.is_blocked(black_box(test_ip).parse::<IpAddr>().unwrap(), now));
    });

    let ref_url = "https://cdn.example.com:8443/gallery/2026/photo?ref=home#top";
    let url_ref = bench_sync(fast_b, fast_k, || {
        black_box(
            url::Url::parse(black_box(ref_url))
                .ok()
                .and_then(|u| u.host_str().map(str::to_ascii_lowercase)),
        );
    });
    let fast_ref = bench_sync(fast_b, fast_k, || {
        black_box(extract_referer_host_fast(black_box(ref_url)));
    });
    assert!(matches!(
        extract_referer_host_fast(ref_url),
        Some(std::borrow::Cow::Borrowed("cdn.example.com"))
    ));

    let (legacy_rl, fast_rl) = (
        Mutex::new(HashMap::<String, u64>::new()),
        RateLimiter::new(),
    );
    let leg_rl = bench_sync(fast_b, fast_k, || {
        let k = format!(
            "{}|{}",
            black_box("203.0.113.50"),
            black_box("Alice@Example.com").to_ascii_lowercase()
        );
        *legacy_rl.lock().unwrap().entry(k).or_insert(0) += 1;
    });
    let opt_rl = bench_sync(fast_b, fast_k, || {
        black_box(fast_rl.allow_login(black_box("203.0.113.50"), black_box("Alice@Example.com")));
    });

    println!("\n=== Security & RateLimiter Hot-Path Benchmark (mean / p50 / p99 ns | ops/s) ===");
    for (lbl, b, a) in [
        ("1. IP Banlist (64 CIDRs)", &leg_ip, &fast_ip),
        ("2. Hotlink Referer Parse", &url_ref, &fast_ref),
        ("3. RateLimiter Check    ", &leg_rl, &opt_rl),
    ] {
        println!(
            "{lbl}: BEFORE={:.1}/{:.1}/{:.1}ns -> AFTER={:.1}/{:.1}/{:.1}ns ({:.1}M/s) | {:.1}x",
            b.mean_us * 1e3,
            b.p50_us * 1e3,
            b.p99_us * 1e3,
            a.mean_us * 1e3,
            a.p50_us * 1e3,
            a.p99_us * 1e3,
            a.rps / 1e6,
            b.mean_us / a.mean_us.max(1e-4)
        );
    }
    if !cfg!(debug_assertions) {
        assert!(leg_ip.mean_us / fast_ip.mean_us.max(1e-4) >= 100.0);
        assert!(url_ref.mean_us / fast_ref.mean_us.max(1e-4) >= 3.0);
    }
}

/// Live-PG19 end-to-end delivery benchmark over the real `new_router` + `AppServices` stack.
/// Kept `#[ignore]` so offline `make perf-release` never requires a running database;
/// run with `cargo test --release --locked -p omi-server --test perf_delivery_bench -- --ignored --nocapture`.
#[tokio::test]
#[ignore = "requires live PG19; run with -- --ignored"]
async fn live_pg19_perf_delivery_full_router_and_app_services() {
    use omi_core::db::DbExt;

    common::with_temp_db("perf_deliv", |pool, dsn| async move {
        let srv = common::setup_installed_server(pool.clone(), dsn, None).await;
        let payload = vec![0x42u8; 4096];
        let rel = "2026/12/full_router_bench.jpg";
        let full = srv.data_dir.join("uploads").join(rel);
        tokio::fs::create_dir_all(full.parent().unwrap())
            .await
            .unwrap();
        tokio::fs::write(&full, &payload).await.unwrap();

        let (sid, gid, uid): (uuid::Uuid, uuid::Uuid, uuid::Uuid) = {
            let r = pool
                .q_one(
                    "SELECT (SELECT id FROM storages WHERE prefix='local' LIMIT 1), \
                            (SELECT id FROM groups WHERE is_default=true LIMIT 1), \
                            (SELECT id FROM users WHERE role='admin' LIMIT 1)",
                    &[],
                )
                .await
                .unwrap();
            (r.get(0), r.get(1), r.get(2))
        };
        let n_keys: usize = if cfg!(debug_assertions) { 64 } else { 1_000 };
        let sz = payload.len() as i64;
        let rc = n_keys as i32;
        let bid: uuid::Uuid = pool
            .q_val(
                "INSERT INTO file_blobs (storage_id,sha256,md5,object_key,size_bytes,width,height,mime_type,ext,ref_count,status) \
                 VALUES ($1,repeat('a',64),repeat('b',32),$2,$3,64,64,'image/jpeg','jpg',$4,'active') RETURNING id",
                &[&sid, &rel, &sz, &rc],
            )
            .await
            .unwrap();
        for i in 0..n_keys {
            let sk = format!("frb{i:04}");
            let pid: uuid::Uuid = pool
                .q_val(
                    "INSERT INTO photo_routes (short_key,blob_id,user_id,group_id,visibility,scan_status,detail_tier) \
                     VALUES ($1,$2,$3,$4,'public','passed','hot') RETURNING id",
                    &[&sk, &bid, &uid, &gid],
                )
                .await
                .unwrap();
            pool.q_exec(
                "INSERT INTO photo_details_hot (photo_id,user_id,original_name,title) VALUES ($1,$2,$3,$3)",
                &[&pid, &uid, &format!("{sk}.jpg")],
            )
            .await
            .unwrap();
        }
        omi_core::crypto::install_default_tls_provider();
        let client = reqwest::Client::builder().pool_max_idle_per_host(16).build().unwrap();
        let url0 = format!("{}/i/frb0000", srv.base_url);
        let warm = client.get(&url0).send().await.unwrap();
        assert_eq!(warm.status(), reqwest::StatusCode::OK);
        let etag = warm
            .headers()
            .get(reqwest::header::ETAG)
            .unwrap()
            .to_str()
            .unwrap()
            .to_owned();
        assert_eq!(warm.bytes().await.unwrap().len(), payload.len());
        let (batches, ops) = if cfg!(debug_assertions) { (4, 8) } else { (20, 50) };
        let get_s = bench_async(batches, ops, || {
            let (c, u) = (client.clone(), url0.clone());
            async move {
                let r = c.get(&u).send().await.unwrap();
                assert_eq!(r.status(), reqwest::StatusCode::OK);
                black_box(r.bytes().await.unwrap().len());
            }
        })
        .await;
        let inm_s = bench_async(batches, ops, || {
            let (c, u, e) = (client.clone(), url0.clone(), etag.clone());
            async move {
                let r = c
                    .get(&u)
                    .header(reqwest::header::IF_NONE_MATCH, e)
                    .send()
                    .await
                    .unwrap();
                assert_eq!(r.status(), reqwest::StatusCode::NOT_MODIFIED);
            }
        })
        .await;
        println!(
            "\n=== Full-Router AppServices Delivery ({n_keys} rows seeded, 4 KiB) ===\n\
             GET 200: {:.1}/{:.1}/{:.1}us ({:.0}/s)\n\
             GET 304: {:.1}/{:.1}/{:.1}us ({:.0}/s)",
            get_s.mean_us, get_s.p50_us, get_s.p99_us, get_s.rps,
            inm_s.mean_us, inm_s.p50_us, inm_s.p99_us, inm_s.rps
        );
        srv.shutdown().await;
    })
    .await;
}
