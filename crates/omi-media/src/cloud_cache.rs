use std::collections::HashMap;
use std::fmt::Display;
use std::fs;
use std::future::Future;
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{
    AtomicI64, AtomicU64, AtomicUsize,
    Ordering::{AcqRel, Acquire as Acq, Relaxed as Rel, Release as Rls},
};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use bytes::Bytes;
use moka::Expiry;
use moka::sync::Cache;
use sha2::{Digest, Sha256};
use tokio::sync::{Notify, Semaphore, watch};

use crate::cloud_query::{CloudProcessConfig, CloudQuerySpec};
use crate::engine::{MediaError, MediaProcessor, ProcessOutput};

pub const MAX_HOT_ASSET_ENTRY_BYTES: usize = 256 << 10;
const HOT_ASSET_MAX_CAPACITY: u64 = 32 << 20;
const HOT_ASSET_TTL: Duration = Duration::from_secs(300);
const EPOCH_SLOTS: usize = 4_096;
const EPOCH_STRIPES: usize = 64;
const MAX_CONCURRENT_DISK_WRITES: usize = 16;
const HASH_OFFLOAD_THRESHOLD: u64 = 256 << 10;

static TMP_SEQ: AtomicU64 = AtomicU64::new(1);
static BOOT_SEQ: AtomicU64 = AtomicU64::new(1);

crate::err_enum!(
    enum CloudCacheError;
        #[error("cloud_cache: media engine returned empty output")] EmptyOutput,
        #[error("cloud_cache: fetch original failed: {0}")] FetchFailed(String),
        #[error("cloud_cache: transform failed: {0}")] TransformFailed(#[from] MediaError),
        #[error("cloud_cache: transform timed out")] Timeout,
        #[error("cloud_cache: singleflight leader cancelled")] Cancelled,
        #[error("cloud_cache: singleflight error: {0}")] SharedFailure(String),
        #[error("cloud_cache: I/O error: {0}")] Io(#[from] std::io::Error);
);

crate::pub_dto!(
    #[derive(Debug, Clone)] struct CloudCacheEntry;
        data: Bytes, mime: Arc<str>, ext: Arc<str>, etag: Arc<str>, size: u64, expires_at: SystemTime, cache_hit: bool;
    #[derive(Debug, Clone)] struct HotAssetEntry;
        data: Bytes, object_key: Arc<str>, content_type: Arc<str>, etag: Arc<str>, size: u64, expires_at: Option<SystemTime>;
);

type Fenced<V> = (u64, Instant, Arc<V>);
type Outcome = Result<Arc<CloudCacheEntry>, String>;
type FlightMap = Mutex<HashMap<String, watch::Receiver<Option<Outcome>>>>;
type Hdr<'a> = (u64, u64, u64, [&'a str; 4], usize);

struct Fence {
    epoch: AtomicU64,
    floor: AtomicU64,
    slots: Box<[AtomicU64]>,
    stripes: Box<[Mutex<()>]>,
}

impl Fence {
    fn new() -> Self {
        Self {
            epoch: Default::default(),
            floor: Default::default(),
            slots: std::iter::repeat_with(Default::default)
                .take(EPOCH_SLOTS)
                .collect(),
            stripes: std::iter::repeat_with(Default::default)
                .take(EPOCH_STRIPES)
                .collect(),
        }
    }

    #[inline]
    fn min_epoch(&self, slot: usize) -> u64 {
        self.floor.load(Acq).max(self.slots[slot].load(Acq))
    }
}

struct Disk {
    root: PathBuf,
    nonce: u64,
    quota_mu: Mutex<()>,
    bytes: AtomicI64,
    write_sem: Arc<Semaphore>,
    pending_writes: AtomicUsize,
    writes_idle: Notify,
}

struct WriteGuard(Arc<Disk>);
impl Drop for WriteGuard {
    fn drop(&mut self) {
        if self.0.pending_writes.fetch_sub(1, AcqRel) == 1 {
            self.0.writes_idle.notify_waiters();
        }
    }
}

struct DeadlineExpiry;
impl<V> Expiry<String, Fenced<V>> for DeadlineExpiry {
    fn expire_after_create(&self, _: &String, v: &Fenced<V>, now: Instant) -> Option<Duration> {
        Some(v.1.saturating_duration_since(now))
    }
}

#[inline]
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

#[inline]
fn fnv(h: u64, b: &[u8]) -> u64 {
    b.iter().fold(h, |a, &x| {
        (a ^ u64::from(x)).wrapping_mul(0x0000_0100_0000_01B3)
    })
}

#[inline]
fn slot_of(sk: &str) -> usize {
    (fnv(0xcbf2_9ce4_8422_2325, sk.as_bytes()) as usize) & (EPOCH_SLOTS - 1)
}

fn valid_ttl(exp: SystemTime) -> Option<Duration> {
    exp.duration_since(SystemTime::now())
        .ok()
        .filter(|d| !d.is_zero())
}

fn new_l1<V: Send + Sync + 'static>(
    cap: u64,
    oh: usize,
    len: fn(&V) -> usize,
) -> Cache<String, Fenced<V>> {
    let w =
        move |_: &String, v: &Fenced<V>| len(&v.2).saturating_add(oh).min(u32::MAX as usize) as u32;
    Cache::builder()
        .max_capacity(cap)
        .weigher(w)
        .expire_after(DeadlineExpiry)
        .build()
}

#[inline]
fn with_key<R>(a: &str, sep: u8, b: &str, f: impl FnOnce(&str) -> R) -> R {
    let (ab, bb, n) = (a.as_bytes(), b.as_bytes(), a.len() + 1 + b.len());
    if n <= 192 {
        let mut buf = [0u8; 192];
        buf[..ab.len()].copy_from_slice(ab);
        buf[ab.len()] = sep;
        buf[ab.len() + 1..n].copy_from_slice(bb);
        if let Ok(k) = std::str::from_utf8(&buf[..n]) {
            return f(k);
        }
    }
    f(&format!("{a}{}{b}", sep as char))
}

async fn make_entry(out: ProcessOutput, ttl_s: i64) -> CloudCacheEntry {
    let ttl = if ttl_s > 0 { ttl_s as u64 } else { 86_400 };
    let data = out.output_bytes;
    let size = data.len() as u64;
    let digest = if size <= HASH_OFFLOAD_THRESHOLD {
        Sha256::digest(&data)
    } else {
        let d = data.clone();
        tokio::task::spawn_blocking(move || Sha256::digest(&d))
            .await
            .unwrap_or_else(|_| Sha256::digest(&data))
    };
    CloudCacheEntry {
        etag: Arc::from(hex::encode(&digest[..16])),
        size,
        data,
        mime: Arc::from(out.mime),
        ext: Arc::from(out.ext),
        expires_at: SystemTime::now() + Duration::from_secs(ttl),
        cache_hit: false,
    }
}

pub struct CloudCache {
    disk: Arc<Disk>,
    fence: Arc<Fence>,
    mem: Cache<String, Fenced<CloudCacheEntry>>,
    hot: Cache<String, Fenced<HotAssetEntry>>,
    in_flight: FlightMap,
}

impl CloudCache {
    pub fn new(root_dir: impl Into<PathBuf>) -> Self {
        let ok = |p: &PathBuf| {
            !p.as_os_str().is_empty() && p.to_str().is_none_or(|s| !s.trim().is_empty())
        };
        let root = Some(root_dir.into())
            .filter(ok)
            .unwrap_or_else(|| PathBuf::from("./data/cloud_cache"));
        let ns = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos() as u64);
        let seq = BOOT_SEQ
            .fetch_add(1, Rel)
            .wrapping_mul(0x9E37_79B9_7F4A_7C15);
        let nonce = (ns ^ seq ^ (u64::from(std::process::id()) << 32)).max(1);
        let disk = Arc::new(Disk {
            root,
            nonce,
            quota_mu: Default::default(),
            bytes: Default::default(),
            write_sem: Arc::new(Semaphore::new(MAX_CONCURRENT_DISK_WRITES)),
            pending_writes: Default::default(),
            writes_idle: Notify::new(),
        });
        if disk.root.is_dir()
            && let Ok(handle) = tokio::runtime::Handle::try_current()
        {
            let d = Arc::clone(&disk);
            handle.spawn_blocking(move || d.reconcile_bytes());
        }
        Self {
            disk,
            fence: Arc::new(Fence::new()),
            mem: new_l1(64 << 20, 128, |e| e.data.len()),
            hot: new_l1(HOT_ASSET_MAX_CAPACITY, 160, |e| e.data.len()),
            in_flight: Default::default(),
        }
    }

    #[inline]
    fn insert_fenced<V: Send + Sync + 'static>(
        &self,
        sk: &str,
        expected: u64,
        l1: &Cache<String, Fenced<V>>,
        build: impl FnOnce() -> Option<(String, Duration, Arc<V>)>,
    ) -> bool {
        let slot = slot_of(sk);
        let _g = lock(&self.fence.stripes[slot & (EPOCH_STRIPES - 1)]);
        if expected < self.fence.min_epoch(slot) {
            return false;
        }
        if let Some((key, ttl, val)) = build() {
            // F-07: prevent a strictly older epoch install from overwriting a newer cached entry.
            if l1.get(&key).is_some_and(|(cur_ep, _, _)| expected < cur_ep) {
                return false;
            }
            l1.insert(key, (expected, Instant::now() + ttl, val));
        }
        true
    }

    #[inline]
    fn lookup_l1<V: Send + Sync + 'static>(
        &self,
        slot: usize,
        key: &str,
        l1: &Cache<String, Fenced<V>>,
    ) -> Option<Arc<V>> {
        let min_ep = self.fence.min_epoch(slot);
        let (ep, dl, entry) = l1.get(key)?;
        if ep < min_ep || Instant::now() >= dl {
            l1.invalidate(key);
            return None;
        }
        Some(entry)
    }

    #[inline]
    pub fn hot_asset_epoch(&self, _: &str) -> u64 {
        self.fence.epoch.load(Acq)
    }
    pub fn root_dir(&self) -> &Path {
        &self.disk.root
    }
    pub fn disk_bytes(&self) -> i64 {
        self.disk.bytes.load(Rel)
    }
    pub fn enforce_quota(&self, max_bytes: u64) {
        self.disk.enforce_quota(max_bytes, true);
    }

    /// Waits until all in-flight asynchronous disk write-backs spawned by this cache complete.
    pub async fn flush_disk_writes(&self) {
        loop {
            let notified = self.disk.writes_idle.notified();
            if self.disk.pending_writes.load(Acq) == 0 {
                return;
            }
            notified.await;
        }
    }

    #[inline]
    pub fn get_hot_asset(&self, sk: &str, thumb: bool, key: &str) -> Option<Arc<HotAssetEntry>> {
        let (slot, pfx) = (slot_of(sk), if thumb { "t" } else { "m" });
        let e = with_key(pfx, b':', sk, |k| self.lookup_l1(slot, k, &self.hot))?;
        (e.object_key.as_ref() == key).then_some(e)
    }

    #[expect(clippy::too_many_arguments)]
    pub fn put_hot_asset(
        &self,
        sk: &str,
        thumb: bool,
        object_key: &str,
        data: Bytes,
        content_type: &str,
        etag: &str,
        expires_at: Option<SystemTime>,
        expected_epoch: u64,
    ) -> Option<Arc<HotAssetEntry>> {
        if data.is_empty() || data.len() > MAX_HOT_ASSET_ENTRY_BYTES {
            return None;
        }
        let ttl = expires_at.map_or(Some(HOT_ASSET_TTL), |e| {
            valid_ttl(e).map(|d| d.min(HOT_ASSET_TTL))
        })?;
        let entry = Arc::new(HotAssetEntry {
            size: data.len() as u64,
            data,
            object_key: Arc::from(object_key),
            content_type: Arc::from(content_type),
            etag: Arc::from(etag),
            expires_at,
        });
        let key = with_key(if thumb { "t" } else { "m" }, b':', sk, str::to_owned);
        let ret = Arc::clone(&entry);
        self.insert_fenced(sk, expected_epoch, &self.hot, || Some((key, ttl, entry)))
            .then_some(ret)
    }

    pub fn invalidate_all(&self) {
        let _guards: Vec<_> = self.fence.stripes.iter().map(lock).collect();
        let next = self.fence.epoch.fetch_add(1, AcqRel) + 1;
        self.fence.floor.fetch_max(next, Rls);
        self.hot.invalidate_all();
        self.mem.invalidate_all();
    }

    pub async fn get_or_transform<F, Fut, B, E>(
        &self,
        sk: &str,
        spec: &CloudQuerySpec,
        cfg: &CloudProcessConfig,
        proc: &dyn MediaProcessor,
        fetch: F,
    ) -> Result<CloudCacheEntry, CloudCacheError>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = Result<B, E>>,
        B: Into<Bytes>,
        E: Display,
    {
        self.get_or_transform_local_fenced(sk, spec, cfg, proc, None, None, fetch)
            .await
    }

    #[expect(clippy::too_many_arguments)]
    pub async fn get_or_transform_local_fenced<F, Fut, B, E>(
        &self,
        sk: &str,
        spec: &CloudQuerySpec,
        cfg: &CloudProcessConfig,
        proc: &dyn MediaProcessor,
        local_src: Option<&Path>,
        expected_epoch: Option<u64>,
        fetch: F,
    ) -> Result<CloudCacheEntry, CloudCacheError>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = Result<B, E>>,
        B: Into<Bytes>,
        E: Display,
    {
        let cq = &spec.canonical_query;
        if let Some(entry) = self.lookup_mem(sk, cq) {
            return Ok(entry);
        }
        let slot = slot_of(sk);
        let start_ep = expected_epoch.unwrap_or_else(|| self.hot_asset_epoch(sk));
        let min_ep = self.fence.min_epoch(slot);
        let run = || async {
            let job = async {
                if let Some(p) = local_src
                    && !p.as_os_str().is_empty()
                {
                    match proc.process_local_file(p, spec.options.clone()).await {
                        Ok(o) => return Ok(o),
                        Err(
                            MediaError::SourceNotFound(_)
                            | MediaError::ForbiddenPath(_)
                            | MediaError::Io(_),
                        ) => {}
                        Err(e) => return Err(CloudCacheError::from(e)),
                    }
                }
                let orig = fetch()
                    .await
                    .map_err(|e| CloudCacheError::FetchFailed(e.to_string()))?;
                proc.process_bytes(orig.into(), spec.options.clone())
                    .await
                    .map_err(CloudCacheError::from)
            };
            let o = tokio::time::timeout(Duration::from_secs(60), job)
                .await
                .map_err(|_| CloudCacheError::Timeout)??;
            if o.output_bytes.is_empty() {
                Err(CloudCacheError::EmptyOutput)
            } else {
                Ok(make_entry(o, cfg.cache_ttl_seconds).await)
            }
        };
        if start_ep < min_ep {
            return run().await;
        }
        let disk_hit = {
            let (d, s, q) = (Arc::clone(&self.disk), sk.to_owned(), cq.clone());
            tokio::task::spawn_blocking(move || d.read(&s, &q, min_ep))
                .await
                .ok()
                .flatten()
        };
        if let Some(entry) = disk_hit {
            self.put_mem(sk, cq, &entry, start_ep);
            return Ok(entry);
        }
        let sf_key = format!("{sk}|{min_ep}|{cq}");
        let role = {
            let mut m = lock(&self.in_flight);
            m.get(&sf_key).cloned().ok_or_else(|| {
                let (tx, rx) = watch::channel(None);
                m.insert(sf_key.clone(), rx);
                tx
            })
        };
        let mut guard = match role {
            Err(tx) => Flight(&self.in_flight, sf_key, Some(tx)),
            Ok(mut rx) => {
                return match rx
                    .wait_for(|v| v.is_some())
                    .await
                    .ok()
                    .and_then(|g| g.clone())
                {
                    Some(Ok(e)) => Ok((*e).clone()),
                    Some(Err(m)) => Err(CloudCacheError::SharedFailure(m)),
                    None => Err(CloudCacheError::Cancelled),
                };
            }
        };
        if let Some(entry) = self.lookup_mem(sk, cq) {
            guard.done(Ok(Arc::new(entry.clone())));
            return Ok(entry);
        }
        let arc = Arc::new(
            run()
                .await
                .inspect_err(|e| guard.done(Err(e.to_string())))?,
        );
        let fenced_ok = self.put_mem(sk, cq, &arc, start_ep);
        guard.done(Ok(Arc::clone(&arc)));
        if fenced_ok && valid_ttl(arc.expires_at).is_some() {
            self.spawn_disk_write(
                sk,
                cq,
                slot,
                Arc::clone(&arc),
                start_ep,
                cfg.max_cache_bytes,
            );
        }
        Ok((*arc).clone())
    }

    fn spawn_disk_write(
        &self,
        sk: &str,
        cq: &str,
        slot: usize,
        entry: Arc<CloudCacheEntry>,
        start_ep: u64,
        max_b: i64,
    ) {
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let Ok(permit) = Arc::clone(&self.disk.write_sem).try_acquire_owned() else {
            return;
        };
        let disk = Arc::clone(&self.disk);
        let fence = Arc::clone(&self.fence);
        let (s, q) = (sk.to_owned(), cq.to_owned());
        disk.pending_writes.fetch_add(1, AcqRel);
        let wg = WriteGuard(Arc::clone(&disk));
        let h2 = handle.clone();
        handle.spawn_blocking(move || {
            let _wg = wg;
            let _permit = permit;
            let over_quota = disk
                .write(&s, &q, &entry, start_ep, max_b, || {
                    start_ep >= fence.min_epoch(slot)
                })
                .unwrap_or(false);
            if over_quota && max_b > 0 {
                let d2 = Arc::clone(&disk);
                drop(h2.spawn_blocking(move || d2.enforce_quota(max_b as u64, false)));
            }
        });
    }

    fn bump_photo_epoch(&self, sk: &str) -> u64 {
        let slot = slot_of(sk);
        let _g = lock(&self.fence.stripes[slot & (EPOCH_STRIPES - 1)]);
        let next = self.fence.epoch.fetch_add(1, AcqRel) + 1;
        self.fence.slots[slot].fetch_max(next, Rls);
        for pfx in ["m", "t"] {
            with_key(pfx, b':', sk, |k| self.hot.invalidate(k));
        }
        next
    }

    fn begin_invalidate(&self, sk: &str) -> Option<(Arc<Disk>, String, String, u64)> {
        let next = self.bump_photo_epoch(sk);
        let safe = sanitize_segment(sk);
        (!safe.is_empty()).then(|| (Arc::clone(&self.disk), sk.to_owned(), safe, next))
    }

    /// Synchronously fences all RAM & disk entries for `sk` immediately, then purges
    /// stale disk files (offloading onto Tokio's blocking pool when inside a runtime).
    pub fn invalidate_photo(&self, sk: &str) -> std::io::Result<()> {
        let Some((disk, sk_owned, safe, next)) = self.begin_invalidate(sk) else {
            return Ok(());
        };
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn_blocking(move || disk.purge_photo_before(&sk_owned, &safe, next));
            return Ok(());
        }
        disk.purge_photo_before(&sk_owned, &safe, next);
        Ok(())
    }

    /// Async variant of `invalidate_photo` that awaits disk purge completion off the reactor.
    pub async fn invalidate_photo_async(&self, sk: &str) -> std::io::Result<()> {
        let Some((disk, sk_owned, safe, next)) = self.begin_invalidate(sk) else {
            return Ok(());
        };
        let _ =
            tokio::task::spawn_blocking(move || disk.purge_photo_before(&sk_owned, &safe, next))
                .await;
        Ok(())
    }

    fn put_mem(&self, sk: &str, q: &str, e: &CloudCacheEntry, expected: u64) -> bool {
        self.insert_fenced(sk, expected, &self.mem, || {
            let ttl = valid_ttl(e.expires_at)?;
            if e.data.is_empty() || e.data.len() > MAX_HOT_ASSET_ENTRY_BYTES {
                return None;
            }
            let v = Arc::new(CloudCacheEntry {
                cache_hit: true,
                ..e.clone()
            });
            Some((with_key(sk, b'|', q, str::to_owned), ttl, v))
        })
    }

    #[inline]
    fn lookup_mem(&self, sk: &str, q: &str) -> Option<CloudCacheEntry> {
        let slot = slot_of(sk);
        with_key(sk, b'|', q, |k| {
            self.lookup_l1(slot, k, &self.mem).map(|e| (*e).clone())
        })
    }
}

impl Disk {
    fn entry_path(&self, sk: &str, cq: &str) -> PathBuf {
        let h = |s, x, a: &str, b: &str| fnv(fnv(fnv(s, a.as_bytes()), &[x]), b.as_bytes());
        let (h1, h2) = (
            h(0xcbf2_9ce4_8422_2325, 0, sk, cq),
            h(0x8422_2325_cbf2_9ce4, 1, cq, sk),
        );
        self.root
            .join(sanitize_segment(sk))
            .join(format!("{h1:016x}{h2:016x}.bin"))
    }

    fn add_bytes(&self, delta: i64) -> i64 {
        if delta == 0 {
            return self.bytes.load(Rel);
        }
        self.bytes
            .update(Rel, Rel, |cur| cur.saturating_add(delta).max(0))
            .saturating_add(delta)
            .max(0)
    }

    fn reconcile_bytes(&self) {
        let Ok(_g) = self.quota_mu.try_lock() else {
            return;
        };
        let before = self.bytes.load(Acq);
        let mut total = 0u64;
        sum_bins(&self.root, &mut total);
        if self.pending_writes.load(Acq) == 0 {
            let _ = self
                .bytes
                .compare_exchange(before, total as i64, AcqRel, Rel);
        }
    }

    fn read(&self, sk: &str, cq: &str, min_ep: u64) -> Option<CloudCacheEntry> {
        let path = self.entry_path(sk, cq);
        let mut f = fs::File::open(&path).ok()?;
        let file_len = f.metadata().ok()?.len();
        let mut head = [0u8; 512];
        let mut n = 0usize;
        while n < head.len() {
            match f.read(&mut head[n..]) {
                Ok(0) => break,
                Ok(k) => n += k,
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(_) => return None,
            }
        }
        let evict = || {
            if fs::remove_file(&path).is_ok() {
                self.add_bytes(-(file_len as i64));
            }
        };
        if n < 29 || &head[..3] != b"OM1" {
            drop(f);
            evict();
            return None;
        }
        let off = 29 + u16::from_le_bytes([head[27], head[28]]) as usize;
        let big_head;
        let hslice: &[u8] = if off <= n {
            &head[..n]
        } else {
            if (off as u64) >= file_len {
                drop(f);
                evict();
                return None;
            }
            let mut v = Vec::with_capacity(off);
            v.extend_from_slice(&head[..n]);
            v.resize(off, 0);
            if f.read_exact(&mut v[n..off]).is_err() {
                drop(f);
                evict();
                return None;
            }
            n = off;
            big_head = v;
            &big_head
        };
        let Some((nonce, ep, exp_ms, s, off)) = parse_hdr(hslice) else {
            drop(f);
            evict();
            return None;
        };
        if (off as u64) >= file_len || (!s[0].is_empty() && s[0] != sk) {
            return None;
        }
        let expires_at = UNIX_EPOCH + Duration::from_millis(exp_ms);
        // F-07: always treat prior-boot files (nonce != self.nonce) as stale on boot.
        let stale = nonce != self.nonce || ep < min_ep;
        if stale || (exp_ms > 0 && SystemTime::now() > expires_at) {
            drop(f);
            evict();
            return None;
        }
        let (mime, ext, etag) = (Arc::from(s[1]), Arc::from(s[2]), Arc::from(s[3]));
        let payload_len = (file_len as usize).saturating_sub(off);
        let mut payload = Vec::with_capacity(payload_len);
        payload.extend_from_slice(&hslice[off..n]);
        if payload.len() < payload_len {
            f.read_to_end(&mut payload).ok()?;
        }
        if payload.is_empty() {
            return None;
        }
        let size = payload.len() as u64;
        Some(CloudCacheEntry {
            data: Bytes::from(payload),
            mime,
            ext,
            etag,
            size,
            expires_at,
            cache_hit: true,
        })
    }

    fn purge_photo_before(&self, sk: &str, safe_seg: &str, min_ep: u64) {
        let (dir, mut rm) = (self.root.join(safe_seg), 0u64);
        for e in fs::read_dir(&dir).into_iter().flatten().flatten() {
            let p = e.path();
            if p.extension().is_none_or(|x| x != "bin") {
                continue;
            }
            let sz = e.metadata().map_or(0, |m| m.len());
            let should_rm = fs::File::open(&p).ok().and_then(|mut f| {
                let mut h = [0u8; 512];
                let n = f.read(&mut h).ok()?;
                parse_hdr(&h[..n]).map(|(nonce, ep, _, s, _)| {
                    let key_match = s[0].is_empty() || s[0] == sk;
                    let stale = nonce != self.nonce || ep < min_ep;
                    key_match && stale
                })
            });
            if should_rm.unwrap_or(true) && fs::remove_file(&p).is_ok() {
                rm = rm.saturating_add(sz);
            }
        }
        let _ = fs::remove_dir(&dir);
        self.add_bytes(-(rm as i64));
    }

    fn write(
        &self,
        sk: &str,
        cq: &str,
        e: &CloudCacheEntry,
        ep: u64,
        max_b: i64,
        fence_ok: impl Fn() -> bool,
    ) -> std::io::Result<bool> {
        if !fence_ok() {
            return Ok(false);
        }
        let path = self.entry_path(sk, cq);
        let exp = e
            .expires_at
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_millis().min(u64::MAX as u128) as u64);
        let hdr = format!("{sk}\0{}\0{}\0{}", e.mime, e.ext, e.etag);
        let hl = u16::try_from(hdr.len())
            .map_err(|_| std::io::Error::new(ErrorKind::InvalidInput, "hdr"))?;
        let mut hdr_buf = Vec::with_capacity(29 + hdr.len());
        hdr_buf.extend_from_slice(b"OM1");
        [self.nonce, ep, exp]
            .into_iter()
            .for_each(|v| hdr_buf.extend_from_slice(&v.to_le_bytes()));
        hdr_buf.extend_from_slice(&hl.to_le_bytes());
        hdr_buf.extend_from_slice(hdr.as_bytes());

        let tmp_dir = self.root.join("_tmp");
        fs::create_dir_all(&tmp_dir)?;
        let seq = TMP_SEQ.fetch_add(1, Rel);
        let tmp = tmp_dir.join(format!("{}.{seq}.tmp", std::process::id()));
        let write_res = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
            .and_then(|mut f| {
                f.write_all(&hdr_buf)?;
                f.write_all(&e.data)
            });
        if let Err(err) = write_res {
            let _ = fs::remove_file(&tmp);
            return Err(err);
        }
        if !fence_ok() {
            let _ = fs::remove_file(&tmp);
            return Ok(false);
        }
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        // D3-02: subtract replaced file's on-disk size on overwrite so disk_bytes stays accurate.
        let prev_sz = fs::metadata(&path).map_or(0, |m| m.len()) as i64;
        if let Err(err) = fs::rename(&tmp, &path) {
            let _ = fs::remove_file(&tmp);
            return Err(err);
        }
        let new_sz = (hdr_buf.len() + e.data.len()) as i64;
        // CE-G2: re-check epoch fence after rename; unlink immediately if invalidated concurrently.
        if !fence_ok() {
            if fs::remove_file(&path).is_ok() {
                self.add_bytes(-prev_sz);
            } else {
                self.add_bytes(new_sz - prev_sz);
            }
            return Ok(false);
        }
        let total = self.add_bytes(new_sz - prev_sz);
        Ok(max_b > 0 && total > max_b)
    }

    fn is_live_file(&self, p: &Path, now: SystemTime) -> bool {
        let Ok(mut f) = fs::File::open(p) else {
            return false;
        };
        let mut h = [0u8; 27];
        if f.read_exact(&mut h).is_err() || &h[..3] != b"OM1" {
            return false;
        }
        let nonce = u64::from_le_bytes(h[3..11].try_into().expect("8B"));
        let exp_ms = u64::from_le_bytes(h[19..27].try_into().expect("8B"));
        nonce == self.nonce && (exp_ms == 0 || now <= UNIX_EPOCH + Duration::from_millis(exp_ms))
    }

    fn enforce_quota(&self, max_bytes: u64, blocking: bool) {
        let _g = if blocking {
            lock(&self.quota_mu)
        } else if let Ok(g) = self.quota_mu.try_lock() {
            g
        } else {
            return;
        };
        let (mut files, mut total, now) = (Vec::new(), 0u64, SystemTime::now());
        collect_bins(&self.root, &mut files, &mut total, |p| {
            self.is_live_file(p, now)
        });
        if total > max_bytes {
            // Evict stale/expired files first, then oldest mtime.
            files.sort_by_key(|f| (f.2, f.3));
            for (p, sz, live, _) in files {
                if total <= max_bytes && live {
                    break;
                }
                if fs::remove_file(&p).is_ok() {
                    total = total.saturating_sub(sz);
                    if let Some(parent) = p.parent()
                        && parent != self.root
                    {
                        let _ = fs::remove_dir(parent);
                    }
                }
            }
        }
        self.bytes.store(total as i64, Rel);
    }
}

fn walk_bins(dir: &Path, on_file: &mut impl FnMut(PathBuf, fs::Metadata)) {
    for e in fs::read_dir(dir).into_iter().flatten().flatten() {
        let (p, Ok(ft)) = (e.path(), e.file_type()) else {
            continue;
        };
        if ft.is_dir() {
            if e.file_name() != "_tmp" {
                walk_bins(&p, on_file);
            }
        } else if ft.is_file()
            && p.extension().is_some_and(|x| x == "bin")
            && let Ok(m) = e.metadata()
        {
            on_file(p, m);
        }
    }
}

fn sum_bins(dir: &Path, total: &mut u64) {
    walk_bins(dir, &mut |_, m| *total = total.saturating_add(m.len()));
}

fn collect_bins(
    dir: &Path,
    out: &mut Vec<(PathBuf, u64, bool, SystemTime)>,
    total: &mut u64,
    is_live: impl Fn(&Path) -> bool + Copy,
) {
    walk_bins(dir, &mut |p, m| {
        let live = is_live(&p);
        out.push((p, m.len(), live, m.modified().unwrap_or(UNIX_EPOCH)));
        *total = total.saturating_add(m.len());
    });
}

fn parse_hdr(raw: &[u8]) -> Option<Hdr<'_>> {
    if raw.len() < 29 || &raw[..3] != b"OM1" {
        return None;
    }
    let off = 29 + u16::from_le_bytes([raw[27], raw[28]]) as usize;
    let mut p = std::str::from_utf8(raw.get(29..off)?).ok()?.split('\0');
    let u = |o| Some(u64::from_le_bytes(raw[o..o + 8].try_into().ok()?));
    Some((
        u(3)?,
        u(11)?,
        u(19)?,
        [p.next()?, p.next()?, p.next()?, p.next()?],
        off,
    ))
}

struct Flight<'a>(
    &'a FlightMap,
    String,
    Option<watch::Sender<Option<Outcome>>>,
);
impl Flight<'_> {
    fn done(&mut self, out: Outcome) {
        lock(self.0).remove(&self.1);
        if let Some(tx) = self.2.take() {
            let _ = tx.send(Some(out));
        }
    }
}
impl Drop for Flight<'_> {
    fn drop(&mut self) {
        if self.2.is_some() {
            self.done(Err("singleflight leader cancelled".into()));
        }
    }
}

fn sanitize_segment(raw: &str) -> String {
    raw.trim()
        .chars()
        .filter(|&c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        .collect()
}
