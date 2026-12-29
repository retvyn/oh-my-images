use std::num::{NonZeroU8, NonZeroU32};
use std::sync::atomic::AtomicU8;

use omi_core::config::SnapCache;
use omi_core::model::{
    DRIVER_CATEGORY_AI, DRIVER_CATEGORY_HANDLE, DRIVER_CATEGORY_MAIL, DRIVER_CATEGORY_OAUTH,
    DRIVER_CATEGORY_PAYMENT, DRIVER_CATEGORY_PROCESS, DRIVER_CATEGORY_SCAN, DRIVER_CATEGORY_SMS,
};
use omi_drivers::ai::{self, AiProvider, DriverSummary};
use omi_drivers::mail::{self, MailMessage, Mailer};
use omi_drivers::oauth::{self, OAuthProvider};
use omi_drivers::payment::{self, ChannelSummary, PaymentGateway};
use omi_drivers::scan::{self, ScanPolicy, Scanner};
use omi_drivers::sms::{self, SmsSender};
use omi_drivers::util::{opt_bool, opt_i64, opt_string, opt_string_slice};
use omi_drivers::{DriverError, DriverOptions};
use omi_media::TransformOptions;
use omi_media::cloud_query::{CloudProcessConfig, default_cloud_process_config};
use omi_storage::{StorageError, build_from_map};

use crate::common::*;
use crate::upload::{DEFAULT_THUMBNAIL_MAX_DIM, parse_handle_driver_options};

type BuildFn<T> = fn(&str, &DriverOptions) -> omi_drivers::Result<Box<T>>;
type HandleResKey = (Option<Uuid>, Vec<Uuid>, Option<Uuid>);
type ScanChain = Vec<(Arc<dyn Scanner>, ScanPolicy)>;

sql_consts!(
    PROC_CFG_Q = "SELECT options_encrypted FROM drivers WHERE category = $1 AND is_enabled = true ORDER BY is_default DESC, created_at ASC LIMIT 1",
    STOR_Q = "SELECT id::text, name, intro, prefix, provider, options_encrypted, naming_rule, enable_thumbnail, is_enabled, created_at, updated_at FROM storages WHERE id = $1",
    DRV_BY_ID_Q = "SELECT id::text, name, provider, options_encrypted, is_enabled FROM drivers WHERE id = $1 AND category = $2 AND (NOT $3 OR is_enabled = true)",
    DRV_DEF_Q = "SELECT id::text, name, provider, options_encrypted, is_enabled FROM drivers WHERE category = $1 AND is_enabled = true ORDER BY is_default DESC, created_at ASC LIMIT 1",
    DRV_SCAN_ANY_Q = "SELECT id::text, name, provider, options_encrypted, is_enabled FROM drivers WHERE category = $1 AND is_enabled = true AND id = ANY($2)",
    DRV_AI_LIST_Q = "SELECT id::text, name, provider, is_default, options_encrypted FROM drivers WHERE category = 'ai' AND is_enabled = true ORDER BY is_default DESC, created_at ASC",
    DRV_PAY_LIST_Q = "SELECT id::text, name, provider, options_encrypted FROM drivers WHERE category = 'payment' AND is_enabled = true ORDER BY is_default DESC, created_at ASC",
    DRV_ROW_Q = "SELECT id::text, name, provider, options_encrypted, is_enabled, category, is_default FROM drivers WHERE id = $1",
    DRV_OAUTH_PROV_Q =
        "SELECT provider FROM drivers WHERE id = $1 AND category = 'oauth' AND is_enabled = true",
    DRV_HDL_RES_Q = "SELECT d.id::text, d.options_encrypted FROM drivers d LEFT JOIN LATERAL (SELECT 1 AS prio WHERE $2::uuid IS NOT NULL AND d.id = $2 UNION ALL SELECT 2 FROM group_drivers gd WHERE gd.driver_id = d.id AND gd.category = $1 AND gd.group_id = ANY($3) AND d.is_enabled = true UNION ALL SELECT 3 FROM storage_drivers sd WHERE sd.driver_id = d.id AND sd.category = $1 AND sd.storage_id = $4 AND d.is_enabled = true UNION ALL SELECT 4 WHERE d.is_enabled = true) p ON true WHERE d.category = $1 AND p.prio IS NOT NULL ORDER BY p.prio ASC, d.is_default DESC, d.created_at ASC LIMIT 1",
    DRV_GRP_SCAN_Q = "WITH g_ord AS (SELECT id, ord FROM unnest($1::uuid[]) WITH ORDINALITY AS u(id, ord)), opt_ids AS (SELECT g_ord.ord AS g_ord, 0 AS src, s.ord AS s_ord, s.val::uuid AS driver_id FROM g_ord JOIN groups g ON g.id = g_ord.id CROSS JOIN LATERAL jsonb_array_elements_text(COALESCE(g.options->'scan_driver_ids', '[]'::jsonb)) WITH ORDINALITY AS s(val, ord) WHERE s.val ~ '^[0-9a-fA-F-]{36}$'), leg_ids AS (SELECT g_ord.ord AS g_ord, 1 AS src, 0::bigint AS s_ord, gd.driver_id FROM g_ord JOIN groups g ON g.id = g_ord.id JOIN group_drivers gd ON gd.group_id = g.id AND gd.category = $2 WHERE jsonb_array_length(COALESCE(g.options->'scan_driver_ids', '[]'::jsonb)) = 0), all_ids AS (SELECT * FROM opt_ids UNION ALL SELECT * FROM leg_ids) SELECT DISTINCT ON (d.id) d.id::text, d.name, d.provider, d.options_encrypted, d.is_enabled, a.g_ord, a.src, a.s_ord, d.created_at FROM all_ids a JOIN drivers d ON d.id = a.driver_id WHERE d.category = $2 AND d.is_enabled = true ORDER BY d.id, a.g_ord ASC, a.src ASC, a.s_ord ASC",
);

priv_struct! {
    #[derive(Debug, Clone)] pub struct DriverRecord { pub id: String, pub name: String, pub provider: String, pub options: DriverOptions, pub icon_url: String }
    #[derive(Debug, Clone)] pub struct DecryptedDriverRecord { pub id: String, pub category: String, pub provider: String, pub name: String, pub options: DriverOptions, pub is_enabled: bool, pub is_default: bool }
    #[derive(Clone)] pub struct StorageFactory {
        pool: PgPool, cipher: Cipher, cache: Arc<FencedMap<(Arc<Drv>, Arc<Storage>)>>,
        sf: Arc<Singleflight<Uuid>>, fence: Arc<StripedFence>,
        allowed_local_roots: Option<Arc<Vec<PathBuf>>>,
    }
    #[derive(Clone)] pub struct DriverFactory {
        pool: PgPool, cipher: Cipher, mail: Arc<TypedCache<dyn Mailer>>, sms: Arc<TypedCache<dyn SmsSender>>,
        oauth: Arc<TypedCache<dyn OAuthProvider>>, scan: Arc<TypedCache<dyn Scanner>>,
        ai: Arc<TypedCache<dyn AiProvider>>, payment: Arc<TypedCache<dyn PaymentGateway>>,
        handle_cache: Arc<FencedMap<(Vec<u8>, TransformOptions)>>,
        handle_res_cache: Cache<HandleResKey, Option<TransformOptions>>,
        group_scan_cache: Cache<Vec<Uuid>, Arc<ScanChain>>,
        has_handle_drivers: Arc<AtomicU8>,
        res_epoch: Arc<AtomicU64>,
        res_mu: Arc<Mutex<()>>,
        process_cfg: Arc<SnapCache<CloudProcessConfig>>,
        ai_list: Arc<SnapCache<Vec<DriverSummary>>>,
        payment_list: Arc<SnapCache<Vec<ChannelSummary>>>,
        fence: Arc<StripedFence>,
    }
}
impl_opaque_debug!(StorageFactory);
impl_opaque_debug!(DriverFactory);

pub_dto! {
    #[derive(PartialEq, Eq)] pub struct DriverTestResult {
        #[serde(skip_serializing_if = "Option::is_none")] pub sent: Option<bool>,
        #[serde(skip_serializing_if = "Option::is_none")] pub valid: Option<bool>,
        #[serde(skip_serializing_if = "String::is_empty", default)] pub category: String, pub provider: String,
    }
}

pub fn map_driver_err(err: DriverError) -> AppError {
    match err {
        DriverError::InvalidSignature(_) => {
            AppError::invalid_signature("webhook signature verification failed")
        }
        DriverError::UnknownProvider { .. } => AppError::payment_driver_invalid(err.to_string()),
        DriverError::MissingCertificates(_) | DriverError::InvalidConfig(_) => {
            AppError::payment_config_invalid(err.to_string())
        }
        DriverError::CaptureNotSupported => AppError::capture_failed(),
        DriverError::RefundNotSupported => AppError::unprocessable(
            "REFUND_NOT_SUPPORTED",
            "refund is not supported for this payment gateway",
        ),
        DriverError::CapabilityDisabled(m) => AppError::ai_capability_disabled(m),
        o => AppError::bad_gateway("DRIVER_ERROR", o.to_string()),
    }
}
pub fn map_storage_err(err: StorageError) -> AppError {
    match err {
        StorageError::NotFound => AppError::storage_not_found(),
        StorageError::InvalidConfig(m) | StorageError::UnsupportedProvider(m) => verr(m),
        o => AppError::unprocessable("STORAGE_TEST_FAILED", o.to_string()),
    }
}

#[inline]
fn uuid_hash(id: Uuid) -> u64 {
    omi_core::db::fnv1a_64(id.as_bytes())
}

fn finalize_handle_opts(mut o: TransformOptions, th: bool) -> TransformOptions {
    o.compute_hashes = true;
    o.thumbnail_max_dim = th
        .then(|| NonZeroU32::new(DEFAULT_THUMBNAIL_MAX_DIM))
        .flatten();
    o
}

async fn load_process_cfg(
    slot: &SnapCache<CloudProcessConfig>,
    db: &PgPool,
    cp: &Cipher,
) -> Arc<CloudProcessConfig> {
    let loaded = slot
        .get_or_load(false, || async {
            let mut cfg = default_cloud_process_config();
            let Some(b) = sql!(opt_val Vec<u8>; db, PROC_CFG_Q, DRIVER_CATEGORY_PROCESS)? else {
                return Ok::<_, AppError>(cfg);
            };
            let raw = cp
                .decrypt_json::<JMap>(&b)
                .map_err(ierr("DRIVER_DECRYPT_ERROR"))?;
            let al = opt_string_slice(&raw, "allowed_params", &[]);
            if !al.is_empty() {
                cfg.allowed_params = al;
            }
            cfg.require_hmac_signature = opt_bool(&raw, "require_hmac_signature", false);
            if let v @ 1.. = opt_i64(&raw, "cache_ttl", 86_400) {
                cfg.cache_ttl_seconds = v;
            }
            if let v @ 1.. = opt_i64(&raw, "max_cache_bytes", 1 << 30) {
                cfg.max_cache_bytes = v;
            }
            Ok(cfg)
        })
        .await;
    match loaded {
        Ok(arc) => arc,
        Err(err) => {
            // F-09: never cache fallback on DB/decrypt failure; fail closed with HMAC required.
            warn!(err = %err, "failed resolving cloud process config; failing closed");
            let mut cfg = default_cloud_process_config();
            cfg.require_hmac_signature = true;
            Arc::new(cfg)
        }
    }
}
pub(crate) fn default_handle_opts(en_th: bool) -> TransformOptions {
    TransformOptions {
        quality: NonZeroU8::new(80),
        compute_hashes: true,
        thumbnail_max_dim: en_th
            .then(|| NonZeroU32::new(DEFAULT_THUMBNAIL_MAX_DIM))
            .flatten(),
        ..Default::default()
    }
}

struct FencedMap<V>(RwLock<HashMap<Uuid, V>>);
impl<V> FencedMap<V> {
    fn new() -> Self {
        Self(RwLock::new(HashMap::new()))
    }
    fn insert_fenced(&self, fence: &StripedFence, k: Uuid, tok: FenceTok, v: V) {
        let h = uuid_hash(k);
        match tok {
            FenceTok::Token(t) => {
                fence.insert_with_token(h, t, || {
                    write_rw(&self.0).insert(k, v);
                });
            }
            FenceTok::Epoch(ep) => {
                fence.insert_at_epoch(h, ep, || {
                    write_rw(&self.0).insert(k, v);
                });
            }
        }
    }
    fn remove(&self, k: &Uuid) {
        write_rw(&self.0).remove(k);
    }
    fn clear(&self) {
        write_rw(&self.0).clear();
    }
}
#[derive(Clone, Copy)]
enum FenceTok {
    Token((u64, u64)),
    Epoch(u64),
}

impl StorageFactory {
    pub fn new(pool: PgPool, cipher: Cipher) -> Self {
        Self {
            pool,
            cipher,
            cache: Arc::new(FencedMap::new()),
            sf: Arc::new(Singleflight::new()),
            fence: Arc::new(StripedFence::new()),
            allowed_local_roots: None,
        }
    }
    pub fn with_allowed_local_roots(mut self, roots: Vec<PathBuf>) -> Self {
        self.allowed_local_roots = Some(Arc::new(roots));
        self
    }
    pub fn bind_settings(self: &Arc<Self>, st: &SettingsStore) {
        let weak = Arc::downgrade(self);
        st.on_invalidate(move |k| {
            let Some(sf) = weak.upgrade() else { return };
            if matches!(k, "" | "*" | "storage:" | "storage:*") {
                sf.invalidate_all();
            } else if let Some(sid) = k.strip_prefix("storage:") {
                sf.invalidate(sid);
            }
        });
    }
    pub fn invalidate(&self, sid: &str) {
        if let Ok(u) = Uuid::parse_str(sid.trim()) {
            self.fence.invalidate_key(uuid_hash(u), || {
                self.cache.remove(&u);
            });
        }
    }
    pub fn invalidate_all(&self) {
        self.fence.invalidate_all(|| {
            self.cache.clear();
        });
    }
    pub async fn for_storage_id(&self, sid: &str) -> Res<(Arc<Drv>, Storage)> {
        let (d, s) = self.for_storage_id_arc(sid).await?;
        Ok((d, (*s).clone()))
    }
    pub async fn for_storage_id_arc(&self, sid_s: &str) -> Res<(Arc<Drv>, Arc<Storage>)> {
        let sid = req_u(sid_s, "storage_id")?;
        loop {
            if let Some((d, m)) = read_rw(&self.cache.0).get(&sid) {
                return Ok((Arc::clone(d), Arc::clone(m)));
            }
            match self.sf.acquire(sid) {
                SfRole::Follower(w) => {
                    w.wait().await;
                    continue;
                }
                SfRole::Leader(_guard) => {
                    if let Some((d, m)) = read_rw(&self.cache.0).get(&sid) {
                        return Ok((Arc::clone(d), Arc::clone(m)));
                    }
                    let tok = FenceTok::Token(self.fence.read_token(uuid_hash(sid)));
                    return self.load_fresh_uuid(sid, tok).await;
                }
            }
        }
    }
    pub async fn for_storage_id_fresh(&self, sid_s: &str) -> Res<(Arc<Drv>, Storage)> {
        let sid = req_u(sid_s, "storage_id")?;
        let tok = FenceTok::Epoch(self.fence.epoch());
        let (d, s) = self.load_fresh_uuid(sid, tok).await?;
        Ok((d, (*s).clone()))
    }
    async fn load_fresh_uuid(&self, sid: Uuid, tok: FenceTok) -> Res<(Arc<Drv>, Arc<Storage>)> {
        let Some(r) = sql!(opt self.pool, STOR_Q, sid)? else {
            self.fence.invalidate_key(uuid_hash(sid), || {
                self.cache.remove(&sid);
            });
            return Err(AppError::storage_not_found());
        };
        let mut st = from_row!(Storage, &r, 0; id, name, intro, prefix, provider, options_encrypted, naming_rule, enable_thumbnail, is_enabled, created_at, updated_at; options: None);
        let prev = read_rw(&self.cache.0).get(&sid).cloned();
        let drv = if let Some((pd, pm)) = prev
            && pm.provider == st.provider
            && pm.options_encrypted == st.options_encrypted
        {
            st.options = pm.options.clone();
            pd
        } else {
            let raw = self
                .cipher
                .decrypt_json::<JMap>(&st.options_encrypted)
                .map_err(ierr("STORAGE_DECRYPT_ERROR"))?;
            if st.provider.eq_ignore_ascii_case("local")
                && let Some(ref roots) = self.allowed_local_roots
            {
                let root_dir = raw
                    .get("root_dir")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("./data/uploads");
                omi_core::config::ensure_path_under_bases(Path::new(root_dir), roots, false)
                    .map_err(|m| AppError::unprocessable("STORAGE_FORBIDDEN_ROOT", m))?;
            }
            let d = build_from_map(&st.provider, &raw).map_err(ierr("STORAGE_INIT_ERROR"))?;
            st.options = Some(raw);
            d
        };
        let m = Arc::new(st);
        self.cache
            .insert_fenced(&self.fence, sid, tok, (Arc::clone(&drv), Arc::clone(&m)));
        Ok((drv, m))
    }
}

struct CachedDrv<T: ?Sized> {
    enc: Vec<u8>,
    is_enabled: bool,
    rec: DriverRecord,
    inst: Arc<T>,
}
struct TypedCache<T: ?Sized> {
    cat: &'static str,
    build: BuildFn<T>,
    cache: FencedMap<CachedDrv<T>>,
    sf: Singleflight<Uuid>,
}
impl<T: ?Sized> TypedCache<T> {
    fn new(cat: &'static str, build: BuildFn<T>) -> Arc<Self> {
        Arc::new(Self {
            cat,
            build,
            cache: FencedMap::new(),
            sf: Singleflight::new(),
        })
    }
}

macro_rules! driver_pair {
    ($def:ident, $by_id:ident, $f:ident, $tr:path) => {
        pub async fn $def(&self) -> Res<Option<(Arc<dyn $tr>, DriverRecord)>> {
            self.load(&self.$f, None, true).await
        }
        pub async fn $by_id(&self, id: &str, req_en: bool) -> Res<(Arc<dyn $tr>, DriverRecord)> {
            self.load(&self.$f, Some(id), req_en)
                .await?
                .ok_or_else(AppError::driver_not_found)
        }
    };
}
macro_rules! clear_typed {
    ($s:expr, $op:ident $(, $a:expr)?) => {{
        $s.mail.cache.$op($($a)?); $s.sms.cache.$op($($a)?); $s.oauth.cache.$op($($a)?);
        $s.scan.cache.$op($($a)?); $s.ai.cache.$op($($a)?); $s.payment.cache.$op($($a)?);
        $s.handle_cache.$op($($a)?);
    }};
}
fn unproc(c: &'static str) -> impl FnOnce(DriverError) -> AppError {
    move |e| AppError::unprocessable(c, e.to_string())
}

impl DriverFactory {
    pub fn new(pool: PgPool, cipher: Cipher) -> Self {
        Self {
            mail: TypedCache::new(DRIVER_CATEGORY_MAIL, mail::build),
            sms: TypedCache::new(DRIVER_CATEGORY_SMS, sms::build),
            oauth: TypedCache::new(DRIVER_CATEGORY_OAUTH, oauth::build),
            scan: TypedCache::new(DRIVER_CATEGORY_SCAN, scan::build),
            ai: TypedCache::new(DRIVER_CATEGORY_AI, ai::build),
            payment: TypedCache::new(DRIVER_CATEGORY_PAYMENT, payment::build),
            handle_cache: Arc::new(FencedMap::new()),
            handle_res_cache: ttl_cache_k(4096, 60),
            group_scan_cache: ttl_cache_k(4096, 60),
            has_handle_drivers: Arc::new(AtomicU8::new(0)),
            res_epoch: Arc::new(AtomicU64::new(0)),
            res_mu: Arc::new(Mutex::new(())),
            process_cfg: Arc::new(SnapCache::new(StdDuration::from_secs(15))),
            ai_list: Arc::new(SnapCache::new(StdDuration::from_secs(15))),
            payment_list: Arc::new(SnapCache::new(StdDuration::from_secs(15))),
            fence: Arc::new(StripedFence::new()),
            pool,
            cipher,
        }
    }
    pub fn bind_settings(self: &Arc<Self>, st: &SettingsStore) {
        let weak = Arc::downgrade(self);
        st.on_invalidate(move |k| {
            let Some(df) = weak.upgrade() else { return };
            if matches!(k, "" | "*" | "driver:" | "driver:*") {
                df.invalidate_all();
            } else if let Some(did) = k.strip_prefix("driver:") {
                df.invalidate(did);
            } else if k.starts_with("group:") || k.starts_with("storage:") {
                df.invalidate_group_bindings();
            }
        });
    }
    pub fn cipher(&self) -> &Cipher {
        &self.cipher
    }
    fn invalidate_group_bindings(&self) {
        let _g = lock_m(&self.res_mu);
        self.res_epoch.fetch_add(1, Ordering::AcqRel);
        self.has_handle_drivers.store(0, Ordering::Release);
        self.handle_res_cache.invalidate_all();
        self.group_scan_cache.invalidate_all();
    }
    fn clear_cache(&self, id: OptS<'_>) {
        // CE-D1: invalidate TTL snapshot caches + group resolution bindings + fenced driver maps.
        self.process_cfg.invalidate();
        self.ai_list.invalidate();
        self.payment_list.invalidate();
        self.invalidate_group_bindings();
        match id {
            Some(k) => {
                if let Ok(u) = Uuid::parse_str(k.trim()) {
                    self.fence
                        .invalidate_key(uuid_hash(u), || clear_typed!(self, remove, &u));
                }
            }
            None => self.fence.invalidate_all(|| clear_typed!(self, clear)),
        }
    }
    pub fn invalidate(&self, id: &str) {
        self.clear_cache(Some(id));
    }
    pub fn invalidate_all(&self) {
        self.clear_cache(None);
    }

    async fn load<T: ?Sized>(
        &self,
        c: &TypedCache<T>,
        id: OptS<'_>,
        req_en: bool,
    ) -> Res<Option<(Arc<T>, DriverRecord)>> {
        if let Some(id_s) = id {
            let did = req_u(id_s, "driver_id")?;
            loop {
                if let Some(h) = read_rw(&c.cache.0).get(&did)
                    && (!req_en || h.is_enabled)
                {
                    return Ok(Some((Arc::clone(&h.inst), h.rec.clone())));
                }
                match c.sf.acquire(did) {
                    SfRole::Follower(w) => {
                        w.wait().await;
                        continue;
                    }
                    SfRole::Leader(_guard) => {
                        if let Some(h) = read_rw(&c.cache.0).get(&did)
                            && (!req_en || h.is_enabled)
                        {
                            return Ok(Some((Arc::clone(&h.inst), h.rec.clone())));
                        }
                        let tok = FenceTok::Token(self.fence.read_token(uuid_hash(did)));
                        let Some(r) = sql!(opt self.pool, DRV_BY_ID_Q, did, c.cat, req_en)? else {
                            c.cache.remove(&did);
                            return Ok(None);
                        };
                        return self.resolve(c, &r, tok).map(Some);
                    }
                }
            }
        }
        let tok = FenceTok::Epoch(self.fence.epoch());
        sql!(opt self.pool, DRV_DEF_Q, c.cat)?
            .as_ref()
            .map(|r| self.resolve(c, r, tok))
            .transpose()
    }
    fn resolve<T: ?Sized>(
        &self,
        c: &TypedCache<T>,
        r: &Row,
        tok: FenceTok,
    ) -> Res<(Arc<T>, DriverRecord)> {
        let (id, name, prov, enc) = row_get!(r; String, String, String, Vec<u8>);
        let is_enabled = r.try_get::<_, bool>(4).unwrap_or(true);
        let did = Uuid::parse_str(id.trim()).ok();
        let hit = did.and_then(|u| {
            read_rw(&c.cache.0)
                .get(&u)
                .filter(|h| h.rec.provider == prov && h.enc == enc)
                .map(|h| (Arc::clone(&h.inst), h.rec.clone()))
        });
        if let Some((inst, mut rec)) = hit {
            rec.name = name;
            return Ok((inst, rec));
        }
        let options = self
            .cipher
            .decrypt_json::<DriverOptions>(&enc)
            .map_err(ierr("DRIVER_DECRYPT_ERROR"))?;
        let map_e = |e| {
            if c.cat == DRIVER_CATEGORY_PAYMENT {
                map_driver_err(e)
            } else {
                ierr("DRIVER_INIT_ERROR")(e)
            }
        };
        let inst: Arc<T> = Arc::from((c.build)(&prov, &options).map_err(map_e)?);
        let icon_url = opt_string(&options, "icon_url", "");
        let rec = DriverRecord {
            id,
            name,
            provider: prov,
            options,
            icon_url,
        };
        if let Some(u) = did {
            c.cache.insert_fenced(
                &self.fence,
                u,
                tok,
                CachedDrv {
                    enc,
                    is_enabled,
                    rec: rec.clone(),
                    inst: Arc::clone(&inst),
                },
            );
        }
        Ok((inst, rec))
    }

    driver_pair!(default_mailer, mailer_by_id, mail, Mailer);
    driver_pair!(default_sms, sms_by_id, sms, SmsSender);

    pub(crate) async fn oauth_by_id(
        &self,
        id: &str,
    ) -> Res<(Arc<dyn OAuthProvider>, DriverRecord)> {
        self.load(&self.oauth, Some(id), true)
            .await?
            .ok_or_else(AppError::oauth_driver_not_found)
    }
    fn build_scan(&self, r: &Row, ep: u64) -> Res<(Arc<dyn Scanner>, ScanPolicy)> {
        let (sc, rec) = self.resolve(&self.scan, r, FenceTok::Epoch(ep))?;
        Ok((sc, scan::parse_policy(&rec.id, &rec.provider, &rec.options)))
    }
    pub(crate) async fn resolve_ordered_scans(
        &self,
        ordered: &[String],
    ) -> Res<Vec<(Arc<dyn Scanner>, ScanPolicy)>> {
        if ordered.len() == 1 {
            let (sc, r) = self
                .load(&self.scan, Some(&ordered[0]), false)
                .await?
                .ok_or_else(AppError::driver_not_found)?;
            return Ok(vec![(
                sc,
                scan::parse_policy(&r.id, &r.provider, &r.options),
            )]);
        }
        let uuids: Vec<Uuid> = dedup_clean_ids(ordered)
            .into_iter()
            .filter_map(|s| Uuid::parse_str(&s).ok())
            .collect();
        ret_if!(uuids.is_empty(), Ok(vec![]));
        let ep = self.fence.epoch();
        let by_id: HashMap<Uuid, Row> =
            sql!(all self.pool, DRV_SCAN_ANY_Q, DRIVER_CATEGORY_SCAN, uuids)?
                .into_iter()
                .filter_map(|r| {
                    let s: String = r.get(0);
                    Uuid::parse_str(s.trim()).ok().map(|u| (u, r))
                })
                .collect();
        uuids
            .iter()
            .filter_map(|u| by_id.get(u))
            .map(|r| self.build_scan(r, ep))
            .collect()
    }
    pub(crate) async fn resolve_group_scans(
        &self,
        gids_s: &[String],
    ) -> Res<Vec<(Arc<dyn Scanner>, ScanPolicy)>> {
        let gids = req_us(gids_s, "group_id")?;
        ret_if!(gids.is_empty(), Ok(vec![]));
        if let Some(hit) = self.group_scan_cache.get(&gids) {
            return Ok((*hit).clone());
        }
        let (r_ep, d_ep) = (self.res_epoch.load(Ordering::Acquire), self.fence.epoch());
        let mut rows = sql!(all self.pool, DRV_GRP_SCAN_Q, gids, DRIVER_CATEGORY_SCAN)?;
        rows.sort_by_key(|r| row_get!(r, 5; i64, i32, i64, Ts));
        let chain: ScanChain = rows
            .iter()
            .map(|r| self.build_scan(r, d_ep))
            .collect::<Res<_>>()?;
        let _g = lock_m(&self.res_mu);
        if self.res_epoch.load(Ordering::Acquire) == r_ep {
            self.group_scan_cache.insert(gids, Arc::new(chain.clone()));
        }
        Ok(chain)
    }
    pub async fn ai_by_id(&self, id: &str) -> Res<(Arc<dyn AiProvider>, String)> {
        let t = id.trim();
        let (p, r) = self
            .load(&self.ai, (!t.is_empty()).then_some(t), true)
            .await?
            .ok_or_else(AppError::no_ai_driver)?;
        Ok((p, r.id))
    }
    pub async fn list_enabled_ai(&self) -> Res<Vec<DriverSummary>> {
        self.ai_list
            .with_or_load(
                false,
                || async {
                    sql!(map self.pool, |r| {
                        let (id, nm, pv, def, enc) = row_get!(r; String, String, String, bool, Vec<u8>);
                        ai::summarize_options(&id, &nm, &pv, def, &self.cipher.decrypt_json(&enc).unwrap_or_default())
                    }, DRV_AI_LIST_Q)
                },
                |list| (**list).clone(),
            )
            .await
    }
    pub(crate) async fn resolve_handle_options(
        &self,
        eid: &str,
        gids: &[String],
        sid: &str,
        skip: bool,
        th: bool,
    ) -> Res<(TransformOptions, bool)> {
        ret_if!(skip, Ok((default_handle_opts(th), false)));
        let (eu, gu, su) = (opt_u(eid)?, req_us(gids, "group_id")?, opt_u(sid)?);
        if eu.is_none() && self.has_handle_drivers.load(Ordering::Acquire) == 1 {
            return Ok((default_handle_opts(th), false));
        }
        let key: HandleResKey = (eu, gu, su);
        if let Some(hit) = self.handle_res_cache.get(&key) {
            return Ok(match hit {
                Some(o) => (finalize_handle_opts(o, th), true),
                None => (default_handle_opts(th), false),
            });
        }
        let r_ep = self.res_epoch.load(Ordering::Acquire);
        let parsed = match sql!(opt self.pool, DRV_HDL_RES_Q, DRIVER_CATEGORY_HANDLE, key.0, key.1, key.2)?
        {
            Some(r) => {
                let (id, enc) = row_get!(r; String, Vec<u8>);
                Some(self.decrypt_handle_cached(&id, &enc, false)?)
            }
            None => None,
        };
        {
            let _g = lock_m(&self.res_mu);
            if self.res_epoch.load(Ordering::Acquire) == r_ep {
                if parsed.is_some() {
                    self.has_handle_drivers.store(2, Ordering::Release);
                } else if key.0.is_none() {
                    self.has_handle_drivers.store(1, Ordering::Release);
                }
                self.handle_res_cache.insert(key, parsed.clone());
            }
        }
        Ok(match parsed {
            Some(o) => (finalize_handle_opts(o, th), true),
            None => (default_handle_opts(th), false),
        })
    }
    pub(crate) fn decrypt_handle_cached(
        &self,
        did: &str,
        enc: &[u8],
        th: bool,
    ) -> Res<TransformOptions> {
        let uid = Uuid::parse_str(did.trim()).ok();
        let tok = uid.map(|u| FenceTok::Token(self.fence.read_token(uuid_hash(u))));
        let o = if let Some(u) = uid
            && let Some((ce, co)) = read_rw(&self.handle_cache.0).get(&u)
            && ce.as_slice() == enc
        {
            co.clone()
        } else {
            let p = parse_handle_driver_options(
                &self
                    .cipher
                    .decrypt_json::<JMap>(enc)
                    .map_err(ierr("DRIVER_DECRYPT_ERROR"))?,
            );
            if let (Some(u), Some(t)) = (uid, tok) {
                self.handle_cache
                    .insert_fenced(&self.fence, u, t, (enc.to_vec(), p.clone()));
            }
            p
        };
        Ok(finalize_handle_opts(o, th))
    }
    pub async fn resolve_process_config(&self) -> Arc<CloudProcessConfig> {
        load_process_cfg(&self.process_cfg, &self.pool, &self.cipher).await
    }
    async fn fetch_row(&self, did: &str, exp: OptS<'_>, req_en: bool) -> Res<Row> {
        let nf = |m: &'static str| {
            if exp == Some(DRIVER_CATEGORY_PAYMENT) {
                AppError::payment_driver_invalid(m)
            } else {
                AppError::driver_not_found()
            }
        };
        let id = Uuid::parse_str(did.trim()).map_err(|_| nf("payment driver not found"))?;
        let r = sql!(opt self.pool, DRV_ROW_Q, id)?
            .ok_or_else(|| nf("payment driver not found or disabled"))?;
        ensure!(
            !exp.is_some_and(|e| r.get::<_, String>(5) != e),
            nf("driver is not a payment driver")
        );
        ensure!(
            !req_en || r.get::<_, bool>(4),
            nf("payment driver is disabled")
        );
        Ok(r)
    }
    pub async fn load_by_id(
        &self,
        did: &str,
        exp: OptS<'_>,
        req_en: bool,
    ) -> Res<DecryptedDriverRecord> {
        let r = self.fetch_row(did, exp, req_en).await?;
        let options = self
            .cipher
            .decrypt_json::<DriverOptions>(&r.get::<_, Vec<u8>>(3))
            .map_err(ierr("DRIVER_DECRYPT_FAILED"))?;
        Ok(DecryptedDriverRecord {
            id: r.get(0),
            name: r.get(1),
            provider: r.get(2),
            is_enabled: r.get(4),
            category: r.get(5),
            is_default: r.get(6),
            options,
        })
    }
    pub async fn payment_gateway_for_driver_id(
        &self,
        did: &str,
    ) -> Res<(Arc<dyn PaymentGateway>, String, DriverOptions)> {
        if let Ok(u) = Uuid::parse_str(did.trim())
            && let Some(h) = read_rw(&self.payment.cache.0).get(&u)
            && h.is_enabled
        {
            return Ok((
                Arc::clone(&h.inst),
                h.rec.provider.clone(),
                h.rec.options.clone(),
            ));
        }
        let tok = FenceTok::Epoch(self.fence.epoch());
        let (gw, rec) = self.resolve(
            &self.payment,
            &self
                .fetch_row(did, Some(DRIVER_CATEGORY_PAYMENT), true)
                .await?,
            tok,
        )?;
        Ok((gw, rec.provider, rec.options))
    }
    pub async fn list_enabled_payment_channels(&self) -> Res<Vec<ChannelSummary>> {
        self.payment_list
            .with_or_load(
                false,
                || async {
                    let rows = sql!(all self.pool, DRV_PAY_LIST_Q)?;
                    let mut out = Vec::with_capacity(rows.len());
                    for r in rows {
                        let driver_id: String = r.get(0);
                        let name: String = r.get(1);
                        let provider: String = r.get(2);
                        let opts = self
                            .cipher
                            .decrypt_json::<DriverOptions>(&r.get::<_, Vec<u8>>(3))
                            .unwrap_or_default();
                        let currency = opt_string(&opts, "currency", "CNY").to_ascii_uppercase();
                        if provider.eq_ignore_ascii_case("epay") {
                            let chans = omi_drivers::payment::epay_configured_channels(&opts);
                            if chans.len() > 1 {
                                for (code, label) in chans {
                                    out.push(ChannelSummary {
                                        driver_id: driver_id.clone(),
                                        name: format!("{name} ({label})"),
                                        provider: provider.clone(),
                                        currency: currency.clone(),
                                        sub_channel: code,
                                    });
                                }
                                continue;
                            }
                        }
                        out.push(ChannelSummary {
                            driver_id,
                            name,
                            provider,
                            currency,
                            sub_channel: String::new(),
                        });
                    }
                    Ok(out)
                },
                |list| (**list).clone(),
            )
            .await
    }
    pub async fn test_driver(
        &self,
        did: &str,
        rcpt: &str,
        subj: OptS<'_>,
    ) -> Res<DriverTestResult> {
        let rec = self.load_by_id(did, None, false).await?;
        let (tgt, send) = (
            rcpt.trim(),
            matches!(
                rec.category.as_str(),
                DRIVER_CATEGORY_MAIL | DRIVER_CATEGORY_SMS
            ),
        );
        let (bad_o, fail_t) = (
            unproc("INVALID_DRIVER_OPTIONS"),
            unproc("DRIVER_TEST_FAILED"),
        );
        if send {
            chk(
                !tgt.is_empty(),
                "recipient ('to'/'phone'/'target') is required",
            )?;
            if rec.category == DRIVER_CATEGORY_MAIL {
                let s = subj
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("Oh-My-Images Test Email");
                let m = MailMessage {
                    to: tgt.into(), subject: s.into(), html_body: String::new(),
                    text_body: "This is a test email from Oh-My-Images confirming your mail driver configuration is working.".into(),
                };
                mail::build(&rec.provider, &rec.options)
                    .map_err(bad_o)?
                    .send(&m)
                    .await
                    .map_err(fail_t)?;
            } else {
                sms::build(&rec.provider, &rec.options)
                    .map_err(bad_o)?
                    .send_code(tgt, "123456", "test")
                    .await
                    .map_err(fail_t)?;
            }
        } else {
            omi_drivers::validate_driver_config(&rec.category, &rec.provider, &rec.options)
                .map_err(bad_o)?;
        }
        Ok(DriverTestResult {
            sent: send.then_some(true),
            valid: (!send).then_some(true),
            category: rec.category,
            provider: rec.provider,
        })
    }
    pub async fn lookup_enabled_oauth_provider(&self, did: &str) -> String {
        let Ok(u) = Uuid::parse_str(did.trim()) else {
            return String::new();
        };
        if let Some(h) = read_rw(&self.oauth.cache.0).get(&u)
            && h.is_enabled
        {
            return h.rec.provider.clone();
        }
        match sql!(opt_val self.pool, DRV_OAUTH_PROV_Q, u) {
            Ok(v) => v.unwrap_or_default(),
            Err(e) => {
                tracing::warn!(driver_id = %u, error = %e, "oauth provider lookup failed");
                String::new()
            }
        }
    }
}
