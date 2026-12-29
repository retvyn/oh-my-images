use std::future::Future;
use std::path::PathBuf;
#[cfg(any(test, feature = "test-utils"))]
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, OnceLock, RwLock, RwLockReadGuard, RwLockWriteGuard};
use std::time::{Duration, Instant, SystemTime};

use axum::http::HeaderValue;
use bytes::Bytes;
use chrono::{DateTime, Utc};
use omi_core::config::{EnvConfig, SettingsStore, SnapCache};
use omi_core::crypto::{Cipher, URLSigner, decode_secret_bytes};
use omi_core::db::PgPool;
#[cfg(any(test, feature = "test-utils"))]
use omi_core::db::ProbeResult;
use omi_core::model::PhotoCleaner;
use omi_core::policy::Evaluator as PolicyEvaluator;
use omi_core::worker::{QueueClient, Runner};
use omi_media::{CloudCache, CloudProcessConfig, MediaProcessor, default_cloud_process_config};
use omi_svc_admin::{
    AccessLogStore, AdminDriverService, AdminExporter, AdminGroupService, AdminQueueService,
    AdminStorageService, AdminTieringService, AdminUserService, AnalyticsService,
    AppearanceService, CouponService, DeliveryOpsService, GovernanceService, HealthService,
    InstallerConfig, InstallerService, OpsService, OrderService, PlanService, SecurityService,
    SubscriptionCleanupService, ThemeService, TicketService,
};
use omi_svc_media::{
    AITaskService, AccountSecurityService, AlbumService, AuthService, DriverFactory,
    ExploreService, ModerationService, OAuthService, OrphanService, PhotoExporter, PhotoExtService,
    PhotoService, RehandleService, ReportService, ShareService, StorageFactory, TokenService,
    TusUploadService, UploadService, UserExportService,
};

use crate::access_log::AccessLogCollector;
use crate::middleware::RateLimiter;

pub type OnInstalledCallback =
    Arc<dyn Fn(PgPool, Arc<SettingsStore>, Cipher) + Send + Sync + 'static>;
#[cfg(any(test, feature = "test-utils"))]
pub type ProbeDbFuture = Pin<Box<dyn Future<Output = Result<ProbeResult, String>> + Send>>;
#[cfg(any(test, feature = "test-utils"))]
pub type ProbeDbOverride = Arc<dyn Fn(String, String) -> ProbeDbFuture + Send + Sync + 'static>;

pub(crate) struct CachedPublicConfig {
    pub(crate) prefix: Bytes,
    pub(crate) anon_json: Bytes,
    pub(crate) etag: HeaderValue,
}

#[derive(Clone, Copy)]
pub(crate) struct HealthProbe {
    pub(crate) installed: bool,
    pub(crate) db_ok: bool,
    pub(crate) media_ok: bool,
    pub(crate) media_req: bool,
}

fn non_empty_or(raw: &str, fb: &str) -> String {
    let t = raw.trim();
    if t.is_empty() { fb } else { t }.into()
}

fn close_resources(st: Option<Arc<SettingsStore>>, pool: Option<PgPool>) {
    if let Some(s) = st {
        s.close();
    }
    if let Some(p) = pool {
        p.close();
    }
}

fn with_opt<T, U: Clone>(v: T, opt: Option<&U>, f: impl FnOnce(T, U) -> T) -> T {
    if let Some(u) = opt {
        f(v, u.clone())
    } else {
        v
    }
}

fn with_df<T>(v: T, df: Option<&Arc<DriverFactory>>, f: fn(T, Arc<DriverFactory>) -> T) -> Arc<T> {
    Arc::new(with_opt(v, df, f))
}

fn register_cron_job<T, F, Fut, R, E>(runner: &Runner, name: &'static str, svc: &Arc<T>, f: F)
where
    T: Send + Sync + 'static,
    F: Fn(Arc<T>) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Result<R, E>> + Send + 'static,
    E: std::fmt::Display,
{
    let handle = Arc::clone(svc);
    let f = Arc::new(f);
    runner.register_fn(name, move |_, cancel| {
        let svc = Arc::clone(&handle);
        let f = Arc::clone(&f);
        async move {
            if cancel.is_cancelled() {
                return Err("cancelled".into());
            }
            f(svc).await.map(|_| ()).map_err(|e| e.to_string())
        }
    });
}

/// Service container keeping `PgPool` private so HTTP handlers never touch DB pools directly.
pub struct AppServices {
    _pool: PgPool,
    pub settings: Arc<SettingsStore>,
    pub cipher: Option<Cipher>,
    pub jwt_secret: Vec<u8>,
    pub url_signer: Option<URLSigner>,
    pub queue: Arc<QueueClient>,
    pub evaluator: PolicyEvaluator,
    pub storage_factory: Option<Arc<StorageFactory>>,
    pub driver_factory: Option<Arc<DriverFactory>>,
    pub cloud_cache: Arc<CloudCache>,
    pub auth: Arc<AuthService>,
    pub tokens: Arc<TokenService>,
    pub upload: Option<Arc<UploadService>>,
    pub photos: Arc<PhotoService>,
    pub orphans: Arc<OrphanService>,
    pub rehandle: Arc<RehandleService>,
    pub albums: Arc<AlbumService>,
    pub shares: Arc<ShareService>,
    pub explore: Arc<ExploreService>,
    pub reports: Arc<ReportService>,
    pub moderation: Arc<ModerationService>,
    pub ai_tasks: Option<Arc<AITaskService>>,
    pub oauth: Option<Arc<OAuthService>>,
    pub plans: Arc<PlanService>,
    pub coupons: Arc<CouponService>,
    pub orders: Option<Arc<OrderService>>,
    pub subscription_cleanup: Arc<SubscriptionCleanupService>,
    pub tickets: Arc<TicketService>,
    pub ops: Arc<OpsService>,
    pub photo_exporter: Option<Arc<PhotoExporter>>,
    pub admin_exporter: Arc<AdminExporter>,
    pub themes: Arc<ThemeService>,
    pub analytics: Arc<AnalyticsService>,
    pub health: Arc<HealthService>,
    pub security: Arc<SecurityService>,
    pub admin_users: Arc<AdminUserService>,
    pub admin_groups: Arc<AdminGroupService>,
    pub admin_drivers: Option<Arc<AdminDriverService>>,
    pub admin_queues: Arc<AdminQueueService>,
    pub admin_storages: Option<Arc<AdminStorageService>>,
    pub admin_tiering: Arc<AdminTieringService>,
    pub account_security: Arc<AccountSecurityService>,
    pub photo_ext: Arc<PhotoExtService>,
    pub tus: Option<Arc<TusUploadService>>,
    pub user_export: Option<Arc<UserExportService>>,
    pub appearance: Arc<AppearanceService>,
    pub delivery_ops: Arc<DeliveryOpsService>,
    pub governance: Arc<GovernanceService>,
    pub access_log: Arc<AccessLogCollector>,
    pub(crate) public_config_cache: Arc<SnapCache<CachedPublicConfig>>,
}

omi_core::impl_opaque_debug!(AppServices);

impl AppServices {
    pub fn build(
        cfg: &EnvConfig,
        pool: PgPool,
        settings: Arc<SettingsStore>,
        cipher: Option<Cipher>,
        media_proc: Option<Arc<dyn MediaProcessor>>,
    ) -> Arc<Self> {
        let data_dir = non_empty_or(&cfg.data_dir, "./data");
        let lakehouse = non_empty_or(&cfg.lakehouse_path, "/var/lib/lakehouse");
        let site_url = cfg.site_url.trim().to_string();
        let media_url = cfg.media_url.as_deref().unwrap_or("").trim().to_string();
        let allowed_local_roots = cfg.effective_allowed_local_roots();
        let watermark_allowed_dirs = vec![PathBuf::from(&data_dir).join("watermarks")];
        let max_upload_bytes = cfg.max_upload_bytes;
        let allow_filename = cfg.allow_filename_naming_rule;

        let jwt_secret = decode_secret_bytes(if cfg.jwt_secret.trim().is_empty() {
            &cfg.app_key
        } else {
            &cfg.jwt_secret
        });
        let hmac_secret = match decode_secret_bytes(&cfg.hmac_secret) {
            v if v.is_empty() => jwt_secret.clone(),
            v => v,
        };
        let url_signer = (!hmac_secret.is_empty())
            .then(|| URLSigner::new(&hmac_secret).ok())
            .flatten();

        let queue = Arc::new(QueueClient::new(pool.clone()));
        let evaluator = PolicyEvaluator::new(pool.clone());
        evaluator.bind_settings(&settings);
        let cloud_cache = Arc::new(CloudCache::new(
            PathBuf::from(&data_dir).join("cloud_cache"),
        ));

        let opt_settings = Some(settings.clone());
        let opt_queue = Some(queue.clone());
        let opt_cache = Some(cloud_cache.clone());

        let cipher_factories = cipher.map(|c| {
            let sf = Arc::new(
                StorageFactory::new(pool.clone(), c.clone())
                    .with_allowed_local_roots(allowed_local_roots.clone()),
            );
            sf.bind_settings(&settings);
            let df = Arc::new(DriverFactory::new(pool.clone(), c.clone()));
            df.bind_settings(&settings);
            (c, sf, df)
        });
        let storage_factory = cipher_factories.as_ref().map(|(_, sf, _)| Arc::clone(sf));
        let driver_factory = cipher_factories.as_ref().map(|(_, _, df)| Arc::clone(df));

        let auth = AuthService::with_driver_factory(
            pool.clone(),
            opt_settings.clone(),
            driver_factory.clone(),
            opt_queue.clone(),
        );
        let photos = Arc::new(
            PhotoService::new(
                pool.clone(),
                opt_settings.clone(),
                storage_factory.clone(),
                opt_cache.clone(),
                opt_queue.clone(),
                url_signer.clone(),
                &site_url,
            )
            .with_media_url(&media_url),
        );
        photos.enable_delivery_cache();
        let opt_photos = Some(photos.clone());

        let moderation = with_df(
            ModerationService::new(
                pool.clone(),
                opt_settings.clone(),
                None,
                storage_factory.clone(),
                opt_photos.clone(),
                opt_cache.clone(),
                opt_queue.clone(),
                url_signer.clone(),
                &site_url,
            )
            .with_media_url(&media_url),
            driver_factory.as_ref(),
            ModerationService::with_driver_factory,
        );
        let plans = Arc::new(PlanService::new(pool.clone(), driver_factory.clone()));
        let coupons = Arc::new(CouponService::new(pool.clone()));
        let cleaner: Arc<dyn PhotoCleaner> = photos.clone();
        let health = Arc::new(
            HealthService::new(pool.clone(), storage_factory.clone(), &lakehouse)
                .with_data_dir(&data_dir),
        );
        health.bind_settings(&settings);
        let public_config_cache = Arc::new(SnapCache::new(Duration::from_secs(30)));
        let pcc = Arc::clone(&public_config_cache);
        settings.on_invalidate(move |k| {
            if !k.starts_with("auth:user:")
                && !k.starts_with("storage:")
                && !k.starts_with("group:")
            {
                pcc.invalidate();
            }
        });

        // CE-A6: synchronously invalidate auth cache + bump local epoch before admin mutation returns.
        let auth_weak = Arc::downgrade(&auth);
        let admin_users = Arc::new(
            AdminUserService::new(pool.clone())
                .with_settings(settings.clone())
                .with_photo_cleaner(cleaner.clone())
                .with_auth_invalidate_hook(Arc::new(move |u| {
                    if let Some(a) = auth_weak.upgrade() {
                        a.invalidate_user_auth_local(u);
                    }
                })),
        );

        let rehandle = with_df(
            RehandleService::new(
                pool.clone(),
                opt_settings.clone(),
                None,
                storage_factory.clone(),
                media_proc.clone(),
                evaluator.clone(),
                opt_cache,
                opt_photos.clone(),
                opt_queue.clone(),
            ),
            driver_factory.as_ref(),
            RehandleService::with_driver_factory,
        );
        let (
            cipher,
            upload,
            ai_tasks,
            oauth,
            orders,
            photo_exporter,
            admin_drivers,
            admin_storages,
        ) = match cipher_factories {
            Some((c, sf, df)) => {
                let mut upload_builder = UploadService::new(
                    pool.clone(),
                    opt_settings.clone(),
                    evaluator.clone(),
                    Arc::clone(&sf),
                    media_proc.clone(),
                    &data_dir,
                    &site_url,
                )
                .with_media_url(&media_url)
                .with_max_upload_bytes_ceiling(max_upload_bytes)
                .with_allow_filename_naming_rule(allow_filename)
                .with_moderation(moderation.clone())
                .with_driver_factory(Arc::clone(&df));
                if let Some(ref signer) = url_signer {
                    upload_builder = upload_builder.with_url_signer(signer.clone());
                }
                let upload = Arc::new(upload_builder);
                let mut ai_builder = AITaskService::new(
                    pool.clone(),
                    opt_settings.clone(),
                    c.clone(),
                    Arc::clone(&sf),
                    opt_photos,
                    media_proc,
                    opt_queue.clone(),
                    &site_url,
                )
                .with_media_url(&media_url)
                .with_max_upload_bytes_ceiling(max_upload_bytes)
                .with_moderation(moderation.clone())
                .with_driver_factory(Arc::clone(&df));
                if let Some(ref signer) = url_signer {
                    ai_builder = ai_builder.with_url_signer(signer.clone());
                }
                let ai_tasks = Arc::new(ai_builder);
                let orders = Arc::new(OrderService::new(
                    pool.clone(),
                    opt_settings.clone(),
                    plans.clone(),
                    coupons.clone(),
                    Arc::clone(&df),
                    opt_queue.clone(),
                    &site_url,
                ));
                let oauth = Arc::new(OAuthService::with_driver_factory(
                    pool.clone(),
                    Arc::clone(&df),
                    auth.clone(),
                ));
                let photo_exporter = Arc::new(PhotoExporter::new(
                    pool.clone(),
                    Arc::clone(&sf),
                    opt_queue.clone(),
                    &data_dir,
                ));
                let admin_drivers = Arc::new(
                    AdminDriverService::new(pool.clone(), c.clone())
                        .with_settings(settings.clone())
                        .with_driver_factory(Arc::clone(&df))
                        .with_watermark_allowed_dirs(watermark_allowed_dirs),
                );
                let admin_storages = Arc::new(
                    AdminStorageService::new(pool.clone(), c.clone())
                        .with_settings(settings.clone())
                        .with_storage_loader(Arc::clone(&sf))
                        .with_allowed_local_roots(allowed_local_roots)
                        .with_site_url(&site_url)
                        .with_allow_filename_naming_rule(allow_filename),
                );
                (
                    Some(c),
                    Some(upload),
                    Some(ai_tasks),
                    Some(oauth),
                    Some(orders),
                    Some(photo_exporter),
                    Some(admin_drivers),
                    Some(admin_storages),
                )
            }
            None => (None, None, None, None, None, None, None, None),
        };

        let tokens = Arc::new(TokenService::with_auth_service(pool.clone(), auth.clone()));
        let orphans = Arc::new(OrphanService::new(
            pool.clone(),
            storage_factory.clone(),
            opt_queue.clone(),
        ));
        let albums = Arc::new(
            AlbumService::new(
                pool.clone(),
                opt_settings.clone(),
                evaluator.clone(),
                &site_url,
            )
            .with_media_url(&media_url)
            .with_url_signer(url_signer.clone()),
        );
        let shares = Arc::new(
            ShareService::new(
                pool.clone(),
                opt_settings.clone(),
                url_signer.clone(),
                &site_url,
            )
            .with_media_url(&media_url),
        );
        let explore = Arc::new(
            ExploreService::new(
                pool.clone(),
                opt_settings.clone(),
                url_signer.clone(),
                &site_url,
            )
            .with_media_url(&media_url),
        );
        let reports = Arc::new(ReportService::new(pool.clone()));
        let subscription_cleanup = Arc::new(SubscriptionCleanupService::new(pool.clone(), cleaner));
        let tickets = Arc::new(TicketService::new(pool.clone()));
        let ops = Arc::new(OpsService::new(pool.clone()));
        let admin_exporter = Arc::new(AdminExporter::new(pool.clone(), opt_queue, &data_dir));
        let themes =
            Arc::new(ThemeService::new(pool.clone(), &data_dir).with_settings(settings.clone()));
        let analytics =
            Arc::new(AnalyticsService::new(pool.clone()).with_settings(settings.clone()));
        let security = Arc::new(
            SecurityService::new(pool.clone(), opt_settings.clone(), &site_url)
                .with_paths(&data_dir, &lakehouse),
        );
        let admin_groups =
            Arc::new(AdminGroupService::new(pool.clone()).with_settings(settings.clone()));
        let admin_queues = Arc::new(AdminQueueService::new(pool.clone()));
        let admin_tiering =
            Arc::new(AdminTieringService::new(pool.clone(), &lakehouse).with_data_dir(&data_dir));
        let account_security = Arc::new(AccountSecurityService::new(
            pool.clone(),
            cipher.clone(),
            tokens.clone(),
            &site_url,
        ));
        let photo_ext = Arc::new(PhotoExtService::new(
            pool.clone(),
            opt_settings.clone(),
            storage_factory.clone(),
            photos.clone(),
            url_signer.clone(),
            &site_url,
            &media_url,
        ));
        let tus = upload.as_ref().map(|u| {
            Arc::new(TusUploadService::new(
                pool.clone(),
                Arc::clone(u),
                &data_dir,
            ))
        });
        let user_export = storage_factory.as_ref().map(|sf| {
            Arc::new(UserExportService::new(
                pool.clone(),
                Arc::clone(sf),
                &data_dir,
            ))
        });
        let appearance = Arc::new(AppearanceService::new(
            pool.clone(),
            opt_settings.clone(),
            storage_factory.clone(),
            &data_dir,
            &site_url,
        ));
        let delivery_ops = Arc::new(DeliveryOpsService::new(
            pool.clone(),
            cipher.clone(),
            storage_factory.clone(),
            opt_settings.clone(),
        ));
        let governance = Arc::new(GovernanceService::new(
            pool.clone(),
            opt_settings,
            storage_factory.clone(),
            &data_dir,
        ));
        let access_log = Arc::new(AccessLogCollector::new(AccessLogStore::new(pool.clone())));

        Arc::new(Self {
            _pool: pool,
            settings,
            cipher,
            jwt_secret,
            url_signer,
            queue,
            evaluator,
            storage_factory,
            driver_factory,
            cloud_cache,
            auth,
            tokens,
            upload,
            photos,
            orphans,
            rehandle,
            albums,
            shares,
            explore,
            reports,
            moderation,
            ai_tasks,
            oauth,
            plans,
            coupons,
            orders,
            subscription_cleanup,
            tickets,
            ops,
            photo_exporter,
            admin_exporter,
            themes,
            analytics,
            health,
            security,
            admin_users,
            admin_groups,
            admin_drivers,
            admin_queues,
            admin_storages,
            admin_tiering,
            account_security,
            photo_ext,
            tus,
            user_export,
            appearance,
            delivery_ops,
            governance,
            access_log,
            public_config_cache,
        })
    }

    pub async fn resolve_process_config(&self) -> Arc<CloudProcessConfig> {
        match self.driver_factory {
            Some(ref df) => df.resolve_process_config().await,
            None => Arc::new(default_cloud_process_config()),
        }
    }

    pub fn register_worker_handlers(&self, runner: &Runner, data_dir: &str) {
        if let (Some(ai_tasks), Some(orders), Some(photo_exporter)) =
            (&self.ai_tasks, &self.orders, &self.photo_exporter)
        {
            self.orphans.register_worker_handler(runner);
            self.rehandle.register_worker_handler(runner);
            self.moderation.register_worker_handler(runner);
            ai_tasks.register_worker_handler(runner);
            orders.register_worker_handler(runner);
            photo_exporter.register_worker_handler(runner);
            self.auth.register_verify_worker_handlers(runner);
        }
        self.admin_exporter.register_worker_handler(runner);

        register_cron_job(runner, "scan_orphan_blobs", &self.orphans, |s| async move {
            s.scan_and_enqueue_orphans_older_than(500, Some(Duration::from_secs(300)))
                .await
        });
        register_cron_job(
            runner,
            "cleanup_expired_photos",
            &self.photos,
            |s| async move { s.cleanup_expired_photos(200).await },
        );
        register_cron_job(
            runner,
            "cleanup_expired_admin_exports",
            &self.admin_exporter,
            |s| async move { s.expire_old_exports().await },
        );
        register_cron_job(
            runner,
            "cleanup_expired_subscriptions",
            &self.subscription_cleanup,
            |s| async move { s.run_once(Some(Utc::now())).await },
        );
        register_cron_job(
            runner,
            "cleanup_expired_trash",
            &self.photo_ext,
            |s| async move { s.cleanup_expired_trash().await },
        );
        if let Some(ref tus) = self.tus {
            register_cron_job(runner, "cleanup_expired_tus", tus, |s| async move {
                s.cleanup_expired().await
            });
        }
        if let Some(ref uexp) = self.user_export {
            register_cron_job(
                runner,
                "advance_expired_user_exports",
                uexp,
                |s| async move { s.advance_expired_volumes().await },
            );
        }
        register_cron_job(
            runner,
            "process_cdn_refreshes",
            &self.delivery_ops,
            |s| async move { s.process_pending_cdn_refreshes(30).await },
        );
        register_cron_job(
            runner,
            "grant_matured_referrals",
            &self.governance,
            |s| async move { s.grant_matured_referrals().await },
        );
        let sec = Arc::clone(&self.account_security);
        let adm_u = Arc::clone(&self.admin_users);
        runner.register_fn("execute_due_account_deletions", move |_, cancel| {
            let sec = Arc::clone(&sec);
            let adm_u = Arc::clone(&adm_u);
            async move {
                if cancel.is_cancelled() {
                    return Err("cancelled".into());
                }
                let uids = sec
                    .list_due_deletion_user_ids(50)
                    .await
                    .map_err(|e| e.to_string())?;
                for uid in uids {
                    if cancel.is_cancelled() {
                        break;
                    }
                    if let Err(e) = adm_u.delete_user(&uid).await {
                        tracing::warn!(user_id = %uid, err = %e, "scheduled self-deletion failed");
                    }
                }
                Ok(())
            }
        });

        let dirs = [
            PathBuf::from(data_dir).join("tmp"),
            PathBuf::from(data_dir).join("cloud_cache").join("_tmp"),
        ];
        runner.register_fn("cleanup_orphan_temp_files", move |_, cancel| {
            let dirs = dirs.clone();
            async move {
                let cutoff = SystemTime::now()
                    .checked_sub(Duration::from_secs(7200))
                    .unwrap_or(SystemTime::UNIX_EPOCH);
                for dir in dirs {
                    if cancel.is_cancelled() {
                        return Err("cancelled".into());
                    }
                    let Ok(mut rd) = tokio::fs::read_dir(&dir).await else {
                        continue;
                    };
                    while let Ok(Some(e)) = rd.next_entry().await {
                        if cancel.is_cancelled() {
                            return Err("cancelled".into());
                        }
                        if e.metadata()
                            .await
                            .is_ok_and(|m| m.is_file() && m.modified().is_ok_and(|t| t < cutoff))
                        {
                            tokio::fs::remove_file(e.path()).await.ok();
                        }
                    }
                }
                Ok(())
            }
        });
    }
}

#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Lifecycle {
    Uninstalled = 0,
    Running = 1,
    Draining = 2,
    UninstalledDraining = 3,
}

impl Lifecycle {
    #[inline]
    fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Running,
            2 => Self::Draining,
            3 => Self::UninstalledDraining,
            _ => Self::Uninstalled,
        }
    }

    #[inline]
    fn is_installed(self) -> bool {
        matches!(self, Self::Running | Self::Draining)
    }

    #[inline]
    fn is_draining(self) -> bool {
        matches!(self, Self::Draining | Self::UninstalledDraining)
    }
}

struct AppStateInner {
    env_cfg: EnvConfig,
    pool: Option<PgPool>,
    settings: Option<Arc<SettingsStore>>,
    services: Option<Arc<AppServices>>,
    on_installed: Option<OnInstalledCallback>,
    #[cfg(any(test, feature = "test-utils"))]
    probe_db_override: Option<ProbeDbOverride>,
}

pub struct AppState {
    lifecycle: AtomicU8,
    fast_valid: AtomicBool,
    site_https: AtomicBool,
    allow_theme_import: AtomicBool,
    media_enforce_host: AtomicBool,
    cookie_secure: Option<bool>,
    media_required: bool,
    started_at: DateTime<Utc>,
    version: String,
    metrics_token: String,
    installer: Arc<InstallerService>,
    rate_limiter: Arc<RateLimiter>,
    media_proc: Option<Arc<dyn MediaProcessor>>,
    services_fast: OnceLock<Arc<AppServices>>,
    pub(crate) readyz_cache: RwLock<Option<(Instant, HealthProbe)>>,
    inner: RwLock<AppStateInner>,
}

omi_core::impl_opaque_debug!(AppState, version);

impl AppState {
    pub fn new(
        env_cfg: EnvConfig,
        pool: Option<PgPool>,
        settings: Option<Arc<SettingsStore>>,
        cipher: Option<Cipher>,
        media_proc: Option<Arc<dyn MediaProcessor>>,
        version: impl Into<String>,
    ) -> Arc<Self> {
        omi_storage::set_allow_storage_loopback_dns(env_cfg.storage_allow_loopback_dns);
        let ver = non_empty_or(&version.into(), "dev");
        let metrics_token = env_cfg.metrics_token.trim().to_string();
        let cookie_secure = env_cfg.cookie_secure;
        let media_required = env_cfg.media_required;
        let installer = Arc::new(InstallerService::new(InstallerConfig::from_env_config(
            &env_cfg, &ver,
        )));
        let st = settings.or_else(|| {
            pool.as_ref()
                .map(|p| Arc::new(SettingsStore::new(Some(p.clone()))))
        });
        let services = pool.as_ref().zip(st.as_ref()).map(|(p, s)| {
            AppServices::build(
                &env_cfg,
                p.clone(),
                s.clone(),
                cipher.clone(),
                media_proc.clone(),
            )
        });
        let services_fast = OnceLock::new();
        let fast_valid = services
            .as_ref()
            .is_some_and(|s| services_fast.set(s.clone()).is_ok());
        let init_lifecycle = if env_cfg.is_installed() || installer.is_installed() {
            Lifecycle::Running
        } else {
            Lifecycle::Uninstalled
        };
        Arc::new(Self {
            lifecycle: AtomicU8::new(init_lifecycle as u8),
            fast_valid: AtomicBool::new(fast_valid),
            site_https: AtomicBool::new(env_cfg.site_url.trim().starts_with("https://")),
            allow_theme_import: AtomicBool::new(env_cfg.allow_theme_import),
            media_enforce_host: AtomicBool::new(env_cfg.media_enforce_host),
            cookie_secure,
            media_required,
            started_at: Utc::now(),
            version: ver,
            metrics_token,
            installer,
            rate_limiter: Arc::new(RateLimiter::new()),
            media_proc,
            services_fast,
            readyz_cache: RwLock::new(None),
            inner: RwLock::new(AppStateInner {
                env_cfg,
                pool,
                settings: st,
                services,
                on_installed: None,
                #[cfg(any(test, feature = "test-utils"))]
                probe_db_override: None,
            }),
        })
    }

    #[inline]
    fn read(&self) -> RwLockReadGuard<'_, AppStateInner> {
        self.inner.read().unwrap_or_else(|p| p.into_inner())
    }

    #[inline]
    fn write(&self) -> RwLockWriteGuard<'_, AppStateInner> {
        self.inner.write().unwrap_or_else(|p| p.into_inner())
    }

    #[inline]
    fn lifecycle_state(&self) -> Lifecycle {
        Lifecycle::from_u8(self.lifecycle.load(Ordering::Acquire))
    }

    #[inline]
    fn mark_installed(&self) {
        self.lifecycle
            .try_update(
                Ordering::AcqRel,
                Ordering::Acquire,
                |cur| match Lifecycle::from_u8(cur) {
                    Lifecycle::Uninstalled => Some(Lifecycle::Running as u8),
                    Lifecycle::UninstalledDraining => Some(Lifecycle::Draining as u8),
                    Lifecycle::Running | Lifecycle::Draining => None,
                },
            )
            .ok();
    }

    #[inline]
    pub fn is_installed(&self) -> bool {
        if self.lifecycle_state().is_installed() {
            true
        } else if self.installer.is_installed() {
            self.mark_installed();
            true
        } else {
            false
        }
    }

    pub async fn check_installed_in_db(&self) -> bool {
        if self.is_installed() {
            return true;
        }
        let pool = self.read().pool.clone();
        if let Some(pool) = pool
            && self.installer.is_installed_in_db(&pool).await
        {
            self.mark_installed();
            true
        } else {
            false
        }
    }

    #[inline]
    pub fn services_ref(&self) -> Option<&AppServices> {
        self.fast_valid
            .load(Ordering::Acquire)
            .then(|| self.services_fast.get().map(Arc::as_ref))
            .flatten()
    }

    #[inline]
    pub fn services(&self) -> Option<Arc<AppServices>> {
        if self.fast_valid.load(Ordering::Acquire)
            && let Some(x) = self.services_fast.get()
        {
            Some(x.clone())
        } else {
            self.read().services.clone()
        }
    }

    #[inline]
    pub fn started_at(&self) -> DateTime<Utc> {
        self.started_at
    }

    #[inline]
    pub fn version(&self) -> &str {
        &self.version
    }

    #[inline]
    pub fn metrics_token(&self) -> &str {
        &self.metrics_token
    }

    #[inline]
    pub fn installer(&self) -> &Arc<InstallerService> {
        &self.installer
    }

    #[inline]
    pub fn install_token(&self) -> String {
        self.installer.install_token()
    }

    #[inline]
    pub fn rate_limiter(&self) -> &Arc<RateLimiter> {
        &self.rate_limiter
    }

    #[inline]
    pub fn settings(&self) -> Option<Arc<SettingsStore>> {
        self.services()
            .map(|x| x.settings.clone())
            .or_else(|| self.read().settings.clone())
    }

    #[inline]
    pub fn media_processor(&self) -> Option<Arc<dyn MediaProcessor>> {
        self.media_proc.clone()
    }

    #[inline]
    pub fn access_log_collector(&self) -> Option<Arc<AccessLogCollector>> {
        self.services().map(|x| x.access_log.clone())
    }

    #[inline]
    pub fn env_config(&self) -> EnvConfig {
        self.read().env_cfg.clone()
    }

    #[inline]
    pub fn env_site_url(&self) -> String {
        self.read()
            .env_cfg
            .site_url
            .trim()
            .trim_end_matches('/')
            .into()
    }

    #[inline]
    pub fn data_dir_path(&self) -> PathBuf {
        PathBuf::from(non_empty_or(&self.read().env_cfg.data_dir, "./data"))
    }

    #[inline]
    pub fn allow_theme_import(&self) -> bool {
        self.allow_theme_import.load(Ordering::Acquire)
    }

    #[inline]
    pub fn site_url_is_https(&self) -> bool {
        self.site_https.load(Ordering::Acquire)
    }

    #[inline]
    pub fn media_enforce_host(&self) -> bool {
        self.media_enforce_host.load(Ordering::Acquire)
    }

    #[inline]
    pub fn cookie_secure(&self) -> Option<bool> {
        self.cookie_secure
    }

    #[inline]
    pub fn media_required(&self) -> bool {
        self.media_required
    }

    #[inline]
    pub fn env_media_url(&self) -> Option<String> {
        self.read()
            .env_cfg
            .media_url
            .as_deref()
            .map(|s| s.trim().trim_end_matches('/').to_string())
            .filter(|s| !s.is_empty())
    }

    #[inline]
    pub fn host_origins(&self) -> (Option<String>, Option<String>) {
        let g = self.read();
        let app = omi_core::db::nil_if_empty(&g.env_cfg.site_url)
            .map(|s| s.trim_end_matches('/').to_string());
        let media = g
            .env_cfg
            .media_url
            .as_deref()
            .and_then(omi_core::db::nil_if_empty)
            .map(|s| s.trim_end_matches('/').to_string());
        (app, media)
    }

    #[cfg(any(test, feature = "test-utils"))]
    #[inline]
    pub fn probe_db_override(&self) -> Option<ProbeDbOverride> {
        self.read().probe_db_override.clone()
    }

    #[inline]
    pub fn is_draining(&self) -> bool {
        self.lifecycle_state().is_draining()
    }

    #[inline]
    pub fn db_pool_metrics(&self) -> Option<omi_svc_admin::health::DbPoolMetrics> {
        self.services_ref()
            .map(|x| x.health.pool_metrics())
            .or_else(|| self.services().map(|x| x.health.pool_metrics()))
    }

    #[cfg(any(test, feature = "test-utils"))]
    #[inline]
    pub fn set_allow_theme_import(&self, allow: bool) {
        self.allow_theme_import.store(allow, Ordering::Release);
        self.write().env_cfg.allow_theme_import = allow;
    }

    #[inline]
    pub fn set_on_installed(&self, cb: OnInstalledCallback) {
        self.write().on_installed = Some(cb);
    }

    #[cfg(any(test, feature = "test-utils"))]
    #[inline]
    pub fn set_probe_db_override(&self, f: Option<ProbeDbOverride>) {
        self.write().probe_db_override = f;
    }

    #[inline]
    pub fn begin_drain(&self) {
        self.lifecycle
            .try_update(
                Ordering::AcqRel,
                Ordering::Acquire,
                |cur| match Lifecycle::from_u8(cur) {
                    Lifecycle::Uninstalled => Some(Lifecycle::UninstalledDraining as u8),
                    Lifecycle::Running => Some(Lifecycle::Draining as u8),
                    Lifecycle::Draining | Lifecycle::UninstalledDraining => None,
                },
            )
            .ok();
    }

    pub async fn hot_cold_object_counts(&self) -> (i64, i64) {
        match self.services() {
            Some(svc) => svc.health.hot_cold_object_counts().await,
            None => (0, 0),
        }
    }

    pub async fn activate_installed(&self, res: omi_svc_admin::ExecuteResult) {
        let (old_svc, old_st, old_p, cb) = {
            let mut g = self.write();
            g.env_cfg.database_url = res.dsn.clone();
            g.env_cfg.app_key = res.app_key.clone();
            g.env_cfg.jwt_secret = res.jwt_secret.clone();
            g.env_cfg.hmac_secret = res.hmac_secret.clone();
            g.env_cfg.lakehouse_path = res.lakehouse_path.clone();
            if !res.site_url.trim().is_empty() {
                g.env_cfg.site_url = res.site_url.clone();
            }
            self.site_https.store(
                g.env_cfg.site_url.trim().starts_with("https://"),
                Ordering::Release,
            );
            let new_svc = AppServices::build(
                &g.env_cfg,
                res.db_pool.clone(),
                res.settings.clone(),
                Some(res.cipher.clone()),
                self.media_proc.clone(),
            );
            self.fast_valid.store(
                self.services_fast.set(new_svc.clone()).is_ok(),
                Ordering::Release,
            );
            (
                g.services.replace(new_svc),
                g.settings.replace(res.settings.clone()),
                g.pool.replace(res.db_pool.clone()),
                g.on_installed.clone(),
            )
        };
        self.mark_installed();
        *self.readyz_cache.write().unwrap_or_else(|p| p.into_inner()) = None;
        if let Some(s) = old_svc {
            s.public_config_cache.close();
            s.access_log.close().await;
        }
        close_resources(old_st, old_p);
        if let Some(cb) = cb {
            let (p, st, cp) = (res.db_pool, res.settings, res.cipher);
            tokio::spawn(async move { cb(p, st, cp) });
        }
    }

    pub async fn close(&self) {
        *self.readyz_cache.write().unwrap_or_else(|p| p.into_inner()) = None;
        let (svc, st, p) = {
            let mut g = self.write();
            self.fast_valid.store(false, Ordering::Release);
            (g.services.take(), g.settings.take(), g.pool.take())
        };
        if let Some(s) = svc {
            if let Err(e) = s.shares.flush_views().await {
                tracing::warn!(err = %e, "flush share views on shutdown failed");
            }
            s.public_config_cache.close();
            s.access_log.close().await;
        }
        close_resources(st, p);
    }
}
