//! User-facing, media-pipeline, moderation, AI-task, and Zip64 photo-export services.

pub mod account_security;
pub mod ai_task;
pub mod album;
pub mod auth;
pub mod common;
pub mod explore;
pub mod factory;
pub mod moderation;
pub mod oauth;
pub mod orphan;
pub mod photo;
pub mod photo_exporter;
pub mod photo_ext;
pub mod rehandle;
pub mod report;
pub mod share;
pub mod token;
pub mod tus;
pub mod upload;
pub mod user_export;

pub use account_security::{
    AccountSecurityService, ClientConfigExportResponse, CopyTemplate, DeletionStatusResponse,
    LoginLogItem, PasskeyChallenge, PasskeyItem, TotpSetupResponse, TotpStatusResponse,
    UserPreferencesDTO, UserWebhookDTO, WebhookDeliveryDTO,
};
pub use ai_task::{AITaskService, AiChatPlanDTO};
pub use album::AlbumService;
pub use auth::{AuthService, AuthenticatedPat, CachedSessionUser, RegisterRequest};
pub use common::{
    JOB_TYPE_AI_TASK, JOB_TYPE_DELETE_ORPHAN_BLOB, JOB_TYPE_PHOTO_EXPORT, JOB_TYPE_PHOTO_REHANDLE,
    JOB_TYPE_PHOTO_SCAN, OrphanBlobTarget, STRICT_PUBLIC_PHOTO_FILTER, fnv1a_64,
    sanitize_public_exif,
};
pub use explore::{
    ActiveAuthorItem, ExplorePhotoItem, ExploreService, PopularTag, PublicProfileStats,
    PublicProfileUser, UserPublicProfile,
};
pub use factory::{
    DecryptedDriverRecord, DriverFactory, DriverRecord, DriverTestResult, StorageFactory,
    map_driver_err, map_storage_err,
};
pub use moderation::ModerationService;
pub use oauth::{OAuthCallbackOutcome, OAuthCompleteRequest, OAuthService};
pub use orphan::OrphanService;
pub use photo::{
    AdminPhotoFilter, AdminPhotoItem, DeliveryRecord, PhotoListFilter, PhotoService,
    PhotoUpdatePatch, PublicStats,
};
pub use photo_exporter::{
    DEFAULT_CHECKPOINT_INTERVAL, DEFAULT_MULTIPART_PART_SIZE, DownloadTarget, PhotoExporter,
    StageCheckpointHook, UploadPartHook, sanitize_csv_cell,
};
pub use photo_ext::{
    BlockedHashDTO, DuplicateConflictDTO, GuestDeletionInfoDTO, PhotoDailyStatDTO, PhotoExtService,
    PhotoExtendedMetaDTO, ReplacePhotoResult, TrashedPhotoDTO,
};
pub use rehandle::{
    AvailableHandleDriver, PhotoRehandleJobPayload, RehandleBatchStatus, RehandleService,
};
pub use report::ReportService;
pub use share::{ShareService, ShareUpsertRequest};
pub use token::TokenService;
pub use tus::{TUS_EXTENSIONS, TUS_VERSION, TusUploadInfo, TusUploadService};
pub use upload::{
    PrecheckRequest, PrecheckResult, SlotGuard, StagedUpload, UploadRequest, UploadService,
    UploadStager, parse_handle_driver_options,
};
pub use user_export::{UserExportJobDTO, UserExportService, UserExportVolumeDTO};
