//! Deterministic simulation tests for epoch-fenced snapshot caching (`SnapCache`)
//! and `SettingsStore` invalidation coherence under seeded adversarial interleavings.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::time::Duration;

use omi_core::config::SnapCache;
use tokio::sync::{Barrier, Notify};

/// Deterministic SplitMix64 PRNG (zero external RNG state, reproducible across platforms).
struct DetRng(u64);
impl DetRng {
    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }
    fn next_usize(&mut self, upper: usize) -> usize {
        (self.next_u64() % (upper as u64)) as usize
    }
}

#[tokio::test]
async fn dst_snap_cache_never_installs_stale_snapshot_across_invalidation_race() {
    // CE-G5 linearizability: if an invalidation fires while a load of v1 is in flight,
    // v1 MUST NOT be installed in the cache; a subsequent read MUST observe v2.
    let cache = Arc::new(SnapCache::<u64>::new(Duration::from_secs(60)));
    let version = Arc::new(AtomicU64::new(1));
    let entered_load = Arc::new(Notify::new());
    let release_load = Arc::new(Notify::new());

    let c1 = Arc::clone(&cache);
    let v1 = Arc::clone(&version);
    let el = Arc::clone(&entered_load);
    let rl = Arc::clone(&release_load);
    let reader = tokio::spawn(async move {
        let mut first = true;
        c1.get_or_load(false, || {
            let v = Arc::clone(&v1);
            let el = Arc::clone(&el);
            let rl = Arc::clone(&rl);
            let pause = std::mem::replace(&mut first, false);
            async move {
                let snap = v.load(Ordering::SeqCst);
                if pause {
                    el.notify_one();
                    rl.notified().await;
                }
                Ok::<u64, &'static str>(snap)
            }
        })
        .await
    });

    // Wait until load(v1) is strictly in flight, then bump state -> v2 and invalidate cache.
    entered_load.notified().await;
    version.store(2, Ordering::SeqCst);
    cache.invalidate();
    release_load.notify_one();

    let got_first = *reader.await.expect("join").expect("load ok");
    assert_eq!(
        got_first, 2,
        "epoch fence must retry and observe v2 when invalidated mid-flight"
    );

    // Subsequent cached read must also observe v2 (never stale v1).
    let loads_after = Arc::new(AtomicUsize::new(0));
    let la = Arc::clone(&loads_after);
    let got_cached = *cache
        .get_or_load(false, || {
            let la = Arc::clone(&la);
            async move {
                la.fetch_add(1, Ordering::SeqCst);
                Ok::<u64, &'static str>(999)
            }
        })
        .await
        .expect("cached ok");
    assert_eq!(got_cached, 2);
    assert_eq!(loads_after.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn dst_snap_cache_seeded_schedule_preserves_monotonicity_and_recovers_from_faults() {
    for seed in [0x0123_4567_89ab_cdef_u64, 0xfedc_ba98_7654_3210, 42] {
        let mut rng = DetRng(seed);
        let cache = Arc::new(SnapCache::<u64>::new(Duration::from_secs(60)));
        let truth = Arc::new(AtomicU64::new(1));
        let fail_next = Arc::new(AtomicBool::new(false));
        let mut last_committed_read = 0u64;

        for step in 0..80usize {
            match rng.next_usize(5) {
                // 0: Mutate backing truth + invalidate (write path)
                0 => {
                    truth.fetch_add(1, Ordering::SeqCst);
                    cache.invalidate();
                }
                // 1: Inject a transient backend failure on next load
                1 => {
                    fail_next.store(true, Ordering::SeqCst);
                    cache.invalidate();
                }
                // 2..4: Read path (sometimes forced reload, sometimes concurrent fan-in)
                mode => {
                    let force = mode == 2;
                    let fanout = if mode == 4 { 4 } else { 1 };
                    let barrier = Arc::new(Barrier::new(fanout));
                    let mut handles = Vec::with_capacity(fanout);
                    let min_expected = truth.load(Ordering::SeqCst);

                    for _ in 0..fanout {
                        let c = Arc::clone(&cache);
                        let t = Arc::clone(&truth);
                        let f = Arc::clone(&fail_next);
                        let b = Arc::clone(&barrier);
                        handles.push(tokio::spawn(async move {
                            b.wait().await;
                            c.get_or_load(force, || {
                                let t = Arc::clone(&t);
                                let f = Arc::clone(&f);
                                async move {
                                    if f.swap(false, Ordering::SeqCst) {
                                        return Err("injected transient DB fault");
                                    }
                                    tokio::task::yield_now().await;
                                    Ok::<u64, &'static str>(t.load(Ordering::SeqCst))
                                }
                            })
                            .await
                        }));
                    }

                    for h in handles {
                        if let Ok(val) = h.await.expect("join") {
                            let v = *val;
                            assert!(
                                v >= last_committed_read,
                                "seed={seed} step={step}: regressed snapshot {v} < {last_committed_read}"
                            );
                            if force {
                                assert!(
                                    v >= min_expected,
                                    "seed={seed} step={step}: forced reload saw stale {v} < {min_expected}"
                                );
                            }
                            last_committed_read = last_committed_read.max(v);
                        }
                    }
                }
            }
        }

        // After quiescing faults, cache MUST converge to the exact latest backing truth.
        fail_next.store(false, Ordering::SeqCst);
        let final_truth = truth.load(Ordering::SeqCst);
        let observed = *cache
            .get_or_load(false, || {
                let t = Arc::clone(&truth);
                async move { Ok::<u64, &'static str>(t.load(Ordering::SeqCst)) }
            })
            .await
            .expect("converged read");
        assert_eq!(
            observed, final_truth,
            "seed={seed}: cache failed to converge to latest truth"
        );
    }
}

#[tokio::test]
async fn dst_snap_cache_close_during_inflight_load_never_installs_entry() {
    let cache = Arc::new(SnapCache::<u64>::new(Duration::from_secs(60)));
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());

    let c1 = Arc::clone(&cache);
    let e1 = Arc::clone(&entered);
    let r1 = Arc::clone(&release);
    let loader = tokio::spawn(async move {
        c1.get_or_load(false, || {
            let e = Arc::clone(&e1);
            let r = Arc::clone(&r1);
            async move {
                e.notify_one();
                r.notified().await;
                Ok::<u64, &'static str>(42)
            }
        })
        .await
    });

    entered.notified().await;
    cache.close();
    release.notify_one();

    let first = *loader.await.expect("join").expect("load ok");
    assert_eq!(first, 42);

    // Closed cache must NOT have cached 42; next read must invoke loader directly.
    let calls = Arc::new(AtomicUsize::new(0));
    let cc = Arc::clone(&calls);
    let second = *cache
        .get_or_load(false, || {
            let cc = Arc::clone(&cc);
            async move {
                cc.fetch_add(1, Ordering::SeqCst);
                Ok::<u64, &'static str>(99)
            }
        })
        .await
        .expect("load after close ok");
    assert_eq!(second, 99);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}
