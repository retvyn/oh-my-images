use std::borrow::Cow;
use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;

use async_trait::async_trait;
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64_STD};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;

type Ts = DateTime<Utc>;

pub const USER_STATUS_FROZEN: i16 = 0;
pub const USER_STATUS_ACTIVE: i16 = 1;

macro_rules! str_consts { ($( $n:ident = $v:literal ),+ $(,)?) => { $( pub const $n: &str = $v; )+ }; }

str_consts! {
    DRIVER_CATEGORY_HANDLE = "handle", DRIVER_CATEGORY_PROCESS = "process", DRIVER_CATEGORY_SCAN = "scan",
    DRIVER_CATEGORY_AI = "ai", DRIVER_CATEGORY_PAYMENT = "payment", DRIVER_CATEGORY_MAIL = "mail",
    DRIVER_CATEGORY_SMS = "sms", DRIVER_CATEGORY_OAUTH = "oauth",
    PLAN_TYPE_GROUP = "group", PLAN_TYPE_CAPACITY = "capacity",
    TICKET_STATUS_OPEN = "open", TICKET_STATUS_REPLIED = "replied", TICKET_STATUS_CLOSED = "closed",
    FEEDBACK_STATUS_PENDING = "pending", FEEDBACK_STATUS_REVIEWED = "reviewed", FEEDBACK_STATUS_RESOLVED = "resolved",
    PHOTO_EXPORT_STATUS_PENDING = "pending", PHOTO_EXPORT_STATUS_RUNNING = "running", PHOTO_EXPORT_STATUS_UPLOADING = "uploading",
    PHOTO_EXPORT_STATUS_COMPLETED = "completed", PHOTO_EXPORT_STATUS_FAILED = "failed",
    ADMIN_EXPORT_STATUS_PENDING = "pending", ADMIN_EXPORT_STATUS_RUNNING = "running", ADMIN_EXPORT_STATUS_COMPLETED = "completed",
    ADMIN_EXPORT_STATUS_FAILED = "failed", ADMIN_EXPORT_STATUS_EXPIRED = "expired",
    REPORT_STATUS_PENDING = "pending", REPORT_STATUS_RESOLVED = "resolved", REPORT_STATUS_DISMISSED = "dismissed",
    REPORT_TARGET_PHOTO = "photo", REPORT_TARGET_ALBUM = "album", REPORT_TARGET_SHARE = "share", REPORT_TARGET_USER = "user",
    AI_TASK_TYPE_TAGS = "tags", AI_TASK_TYPE_DESCRIPTION = "description", AI_TASK_TYPE_ENHANCE = "enhance",
    AI_TASK_TYPE_OCR = "ocr", AI_TASK_TYPE_REMOVE_BG = "remove_bg", AI_TASK_TYPE_FILENAME = "filename",
    VIOLATION_REVIEW_PENDING = "pending", VIOLATION_REVIEW_CONFIRMED = "confirmed", VIOLATION_REVIEW_RESTORED = "restored",
}

pub fn valid_storage_provider(p: &str) -> bool {
    matches!(
        p,
        "local" | "s3" | "oss" | "cos" | "qiniu" | "upyun" | "sftp" | "ftp" | "webdav" | "r2"
    )
}
pub fn valid_driver_category(c: &str) -> bool {
    matches!(
        c,
        "handle" | "process" | "scan" | "ai" | "payment" | "mail" | "sms" | "oauth"
    )
}

macro_rules! domain_enum {
    ($ty:ident, [$( $v:ident => $c:ident = $s:literal ),+ $(,)?]) => {
        $( pub const $c: &str = $s; )+
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
        #[serde(rename_all = "snake_case")]
        pub enum $ty { $( $v ),+ }
        impl $ty {
            pub const fn as_str(self) -> &'static str { match self { $( Self::$v => $c ),+ } }
        }
        impl AsRef<str> for $ty { fn as_ref(&self) -> &str { self.as_str() } }
        impl fmt::Display for $ty { fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { f.write_str(self.as_str()) } }
        impl FromStr for $ty {
            type Err = &'static str;
            fn from_str(s: &str) -> Result<Self, Self::Err> {
                match s { $( $c => Ok(Self::$v), )+ _ => Err(concat!("invalid ", stringify!($ty))) }
            }
        }
    };
    ($ty:ident, [$( $v:ident => $c:ident = $s:literal ),+ $(,)?], trans: $tr:pat) => {
        domain_enum!($ty, [$( $v => $c = $s ),+]);
        impl $ty {
            pub const fn is_terminal(self) -> bool { false }
            pub const fn can_transition_to(self, next: Self) -> bool { matches!((self, next), $tr) }
        }
    };
    ($ty:ident, [$( $v:ident => $c:ident = $s:literal ),+ $(,)?], term: $tp:pat, trans: $tr:pat) => {
        domain_enum!($ty, [$( $v => $c = $s ),+]);
        impl $ty {
            pub const fn is_terminal(self) -> bool { matches!(self, $tp) }
            pub const fn can_transition_to(self, next: Self) -> bool { matches!((self, next), $tr) }
        }
    };
}

domain_enum!(UserRole, [User => ROLE_USER = "user", Admin => ROLE_ADMIN = "admin"]);
domain_enum!(PhotoVisibility, [Public => VISIBILITY_PUBLIC = "public", Private => VISIBILITY_PRIVATE = "private"]);
domain_enum!(DetailTier, [Hot => DETAIL_TIER_HOT = "hot", Cold => DETAIL_TIER_COLD = "cold"]);
domain_enum!(CouponDiscountType, [Fixed => COUPON_TYPE_FIXED = "fixed", Percent => COUPON_TYPE_PERCENT = "percent"]);
domain_enum!(PageType, [Internal => PAGE_TYPE_INTERNAL = "internal", External => PAGE_TYPE_EXTERNAL = "external"]);

domain_enum!(BlobStatus, [Active => BLOB_STATUS_ACTIVE = "active", Quarantined => BLOB_STATUS_QUARANTINED = "quarantined", Orphan => BLOB_STATUS_ORPHAN = "orphan"],
    trans: (Self::Active, Self::Quarantined | Self::Orphan) | (Self::Quarantined, Self::Active | Self::Orphan) | (Self::Orphan, Self::Active));

domain_enum!(ScanStatus, [Pending => SCAN_STATUS_PENDING = "pending", Passed => SCAN_STATUS_PASSED = "passed", Suspect => SCAN_STATUS_SUSPECT = "suspect", Blocked => SCAN_STATUS_BLOCKED = "blocked"],
    trans: (Self::Pending, Self::Passed | Self::Suspect | Self::Blocked) | (Self::Suspect, Self::Passed | Self::Blocked) | (Self::Blocked, Self::Passed) | (Self::Passed, Self::Suspect | Self::Blocked));

domain_enum!(AiTaskStatus, [Pending => AI_TASK_STATUS_PENDING = "pending", Running => AI_TASK_STATUS_RUNNING = "running", Completed => AI_TASK_STATUS_COMPLETED = "completed", Failed => AI_TASK_STATUS_FAILED = "failed", Stale => AI_TASK_STATUS_STALE = "stale"],
    term: Self::Completed | Self::Stale,
    trans: (Self::Pending, Self::Running | Self::Failed | Self::Stale) | (Self::Running, Self::Running | Self::Completed | Self::Failed | Self::Stale) | (Self::Failed, Self::Running | Self::Stale));

domain_enum!(StorageMigrationStatus, [Pending => MIGRATION_STATUS_PENDING = "pending", Running => MIGRATION_STATUS_RUNNING = "running", Paused => MIGRATION_STATUS_PAUSED = "paused", Completed => MIGRATION_STATUS_COMPLETED = "completed", Failed => MIGRATION_STATUS_FAILED = "failed", Cancelled => MIGRATION_STATUS_CANCELLED = "cancelled"],
    term: Self::Completed | Self::Cancelled,
    trans: (Self::Pending, Self::Running | Self::Cancelled) | (Self::Running, Self::Paused | Self::Completed | Self::Failed | Self::Cancelled) | (Self::Paused, Self::Running | Self::Cancelled) | (Self::Failed, Self::Running | Self::Cancelled));

domain_enum!(FileChangeState, [Staged => FILE_CHANGE_STAGED = "staged", Committed => FILE_CHANGE_COMMITTED = "committed", Cleaned => FILE_CHANGE_CLEANED = "cleaned", RolledBack => FILE_CHANGE_ROLLED_BACK = "rolled_back"],
    term: Self::Cleaned | Self::RolledBack,
    trans: (Self::Staged, Self::Committed | Self::RolledBack) | (Self::Committed, Self::Cleaned));

domain_enum!(OrderStatus, [Pending => ORDER_STATUS_PENDING = "pending", Paid => ORDER_STATUS_PAID = "paid", Cancelled => ORDER_STATUS_CANCELLED = "cancelled", Expired => ORDER_STATUS_EXPIRED = "expired", Refunded => ORDER_STATUS_REFUNDED = "refunded"],
    term: Self::Cancelled | Self::Expired | Self::Refunded,
    trans: (Self::Pending, Self::Paid | Self::Cancelled | Self::Expired) | (Self::Paid, Self::Refunded));

domain_enum!(PaymentStatus, [Initiated => PAYMENT_STATUS_INITIATED = "initiated", Succeeded => PAYMENT_STATUS_SUCCEEDED = "succeeded", Closed => PAYMENT_STATUS_CLOSED = "closed", Failed => PAYMENT_STATUS_FAILED = "failed"],
    term: Self::Succeeded | Self::Closed | Self::Failed,
    trans: (Self::Initiated, Self::Succeeded | Self::Closed | Self::Failed));

pub(crate) fn is_default<T: Default + PartialEq>(v: &T) -> bool {
    *v == T::default()
}
pub(crate) fn is_empty_jmap(m: &Option<serde_json::Map<String, Value>>) -> bool {
    m.as_ref().is_none_or(serde_json::Map::is_empty)
}
pub(crate) fn is_empty_val(v: &Option<Value>) -> bool {
    matches!(v, None | Some(Value::Null))
}

pub(crate) mod serde_bytes_base64 {
    use super::*;
    pub fn serialize<S: Serializer>(b: &Vec<u8>, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&BASE64_STD.encode(b))
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
        let Some(s) = Option::<String>::deserialize(d)?.filter(|s| !s.is_empty()) else {
            return Ok(Vec::new());
        };
        BASE64_STD.decode(s).map_err(serde::de::Error::custom)
    }
}

fn redact_bytes(b: &[u8]) -> &'static str {
    if b.is_empty() { "[]" } else { "[REDACTED]" }
}
fn redact_jmap(m: &Option<serde_json::Map<String, Value>>) -> Option<&'static str> {
    m.as_ref().map(|_| "[REDACTED]")
}

impl std::fmt::Debug for User {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("User")
            .field("id", &self.id)
            .field("username", &self.username)
            .field("email", &self.email)
            .field("phone", &self.phone)
            .field(
                "password_hash",
                &crate::db::redact_secret(&self.password_hash),
            )
            .field("role", &self.role)
            .field("status", &self.status)
            .field("nickname", &self.nickname)
            .field("bio", &self.bio)
            .field("avatar_key", &self.avatar_key)
            .field("background_key", &self.background_key)
            .field("used_capacity", &self.used_capacity)
            .field("base_capacity", &self.base_capacity)
            .field("email_verified_at", &self.email_verified_at)
            .field("phone_verified_at", &self.phone_verified_at)
            .field("last_login_at", &self.last_login_at)
            .field("session_version", &self.session_version)
            .field("created_at", &self.created_at)
            .field("updated_at", &self.updated_at)
            .finish()
    }
}
impl std::fmt::Debug for PersonalAccessToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PersonalAccessToken")
            .field("id", &self.id)
            .field("user_id", &self.user_id)
            .field("name", &self.name)
            .field("token_hash", &crate::db::redact_secret(&self.token_hash))
            .field("abilities", &self.abilities)
            .field("last_used_at", &self.last_used_at)
            .field("expires_at", &self.expires_at)
            .field("created_at", &self.created_at)
            .finish()
    }
}
impl std::fmt::Debug for Storage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Storage")
            .field("id", &self.id)
            .field("name", &self.name)
            .field("intro", &self.intro)
            .field("prefix", &self.prefix)
            .field("provider", &self.provider)
            .field("options_encrypted", &redact_bytes(&self.options_encrypted))
            .field("options", &redact_jmap(&self.options))
            .field("naming_rule", &self.naming_rule)
            .field("enable_thumbnail", &self.enable_thumbnail)
            .field("is_enabled", &self.is_enabled)
            .field("created_at", &self.created_at)
            .field("updated_at", &self.updated_at)
            .finish()
    }
}
impl std::fmt::Debug for Driver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Driver")
            .field("id", &self.id)
            .field("category", &self.category)
            .field("provider", &self.provider)
            .field("name", &self.name)
            .field("options_encrypted", &redact_bytes(&self.options_encrypted))
            .field("options", &redact_jmap(&self.options))
            .field("is_enabled", &self.is_enabled)
            .field("is_default", &self.is_default)
            .field("webhook_url", &self.webhook_url)
            .field("return_url", &self.return_url)
            .field("created_at", &self.created_at)
            .field("updated_at", &self.updated_at)
            .finish()
    }
}

crate::dto! {
    #[derive(Eq)] @no_debug pub struct User { id: String, username: String, email: Option<String>, phone: Option<String>, password_hash: String => skip, role: String, status: i16, nickname: String, bio: String, avatar_key: String, background_key: String, used_capacity: i64, base_capacity: i64, email_verified_at: Option<Ts> => opt, phone_verified_at: Option<Ts> => opt, last_login_at: Option<Ts> => opt, session_version: i64 => skip, created_at: Ts, updated_at: Ts, }
    #[derive(Eq)] @no_debug pub struct PersonalAccessToken { id: String, user_id: String, name: String, token_hash: String => skip, abilities: Vec<String>, last_used_at: Option<Ts> => opt, expires_at: Option<Ts> => opt, created_at: Ts, }
    #[derive(Default, Eq)] #[serde(default)] pub struct RateLimits { per_minute: i32, per_hour: i32, per_day: i32, }
    #[derive(Eq)] #[serde(default)] pub struct GroupOptions { max_file_size_bytes: i64, concurrent_upload_limit: i32, allowed_extensions: Vec<String>, rate_limits: RateLimits, allow_rehandle: bool, allow_album_password: bool, skip_image_handle: bool, delete_photos_on_expiry: bool, expiry_retention_hours: i32, handle_driver_id: String => str, rehandle_driver_ids: Vec<String> => vec, scan_driver_ids: Vec<String> => vec, max_photo_count: i64 => def, monthly_traffic_bytes: i64 => def, ai_daily_limit: i32 => def, ai_monthly_limit: i32 => def, keep_original: bool => def, recycle_bin_days: i32 => def, tier: i32 => def, allowed_domain_ids: Vec<String> => vec, }
    #[derive(Eq)] pub struct Group { id: String, name: String, intro: String, options: GroupOptions, is_default: bool, is_guest: bool, storage_ids: Vec<String> => vec, created_at: Ts, updated_at: Ts, }
    @no_debug pub struct Storage { id: String, name: String, intro: String, prefix: String, provider: String, options_encrypted: Vec<u8> => skip, options: Option<serde_json::Map<String, Value>> => jmap, naming_rule: String, enable_thumbnail: bool, is_enabled: bool, created_at: Ts, updated_at: Ts, }
    @no_debug pub struct Driver { id: String, category: String, provider: String, name: String, options_encrypted: Vec<u8> => skip, options: Option<serde_json::Map<String, Value>> => jmap, is_enabled: bool, is_default: bool, webhook_url: String => str, return_url: String => str, created_at: Ts, updated_at: Ts, }
    #[derive(Eq)] pub struct FileBlob { id: String, storage_id: String, sha256: String, md5: String, object_key: String, thumb_key: String, size_bytes: i64, width: i32, height: i32, mime_type: String, ext: String, thumbhash: Vec<u8> => b64, phash: Option<i64> => opt, ref_count: i32, status: String, created_at: Ts, }
    #[derive(Default, Eq)] pub struct PhotoLinks { url: String, thumbnail_url: String => str, markdown: String, markdown_with_link: String, html: String, bbcode: String, }
    #[derive(Default)] pub struct PhotoDTO { id: String, short_key: String, blob_id: String, storage_id: String, user_id: Option<String> => opt, group_id: String, original_name: String, title: String, description: String, ai_description: String => str, visibility: String, scan_status: String, detail_tier: String, object_key: String, thumb_key: String => str, size_bytes: i64, width: i32, height: i32, mime_type: String, ext: String, sha256: String, md5: String, thumbhash: String => str, phash: Option<i64> => opt, raw_exif: Option<Value> => val, tags: Vec<String> => vec, url: String, thumbnail_url: String => str, links: PhotoLinks, expires_at: Option<Ts> => opt, created_at: Ts, }
    #[derive(Default, Eq)] pub struct PublicUserSummary { id: String => str, username: String, nickname: String, avatar_key: String, avatar_url: String => str, }
    #[derive(Eq)] pub struct Album { id: String, user_id: String, username: String => str, name: String, intro: String, cover_photo_id: Option<String> => opt, cover_url: String => str, cover_thumbhash: String => str, is_public: bool, has_password: bool, photo_count: i32, likes_count: i64 => def, liked: bool => def, owner: Option<PublicUserSummary> => opt, owner_username: String => str, created_at: Ts, updated_at: Ts, }
    #[derive(Eq)] pub struct Share { id: String, slug: String, user_id: String, username: String => str, title: String, has_password: bool, views: i64, likes_count: i64 => def, liked: bool => def, expires_at: Option<Ts> => opt, photo_ids: Vec<String> => vec, album_ids: Vec<String> => vec, photo_count: i32 => def, album_count: i32 => def, share_url: String => str, owner: Option<PublicUserSummary> => opt, owner_username: String => str, created_at: Ts, }
    pub struct OAuthIdentity { id: String, user_id: String => str, driver_id: String, driver_name: String => str, provider: String, provider_uid: String, profile: Option<Value> => val, created_at: Ts, }
    #[derive(Eq)] pub struct PlanPrice { id: String, plan_id: String, name: String, duration_days: Option<i32>, price_cents: i64, currency: String, }
    #[derive(Eq)] pub struct Plan { id: String, plan_type: String => type_key, name: String, intro: String, features: Vec<String>, is_renewable: bool, is_enabled: bool, sort_order: i32, group_ids: Vec<String> => vec, capacity_bytes: i64 => def, prices: Vec<PlanPrice>, created_at: Ts, }
    #[derive(Eq)] pub struct Coupon { id: String, code: String, discount_type: String, discount_value: i64, max_uses: Option<i32>, used_count: i32, applicable_plans: Vec<String>, valid_from: Option<Ts>, valid_until: Option<Ts>, is_enabled: bool, created_at: Ts, }
    #[derive(Eq)] pub struct OrderPreview { plan_id: String, plan_price_id: String, amount_cents: i64, discount_cents: i64, payable_cents: i64, currency: String, coupon_valid: bool, coupon_code: String => str, message: String => str, }
    pub struct OrderPayment { id: String, order_id: String, trade_no: String, payment_no: String, driver_id: String, channel: String, expected_cents: i64, actual_cents: Option<i64>, gateway_trade_no: Option<String>, status: String, raw_callback: Option<Value> => val, created_at: Ts, }
    pub struct Order { id: String, trade_no: String, user_id: String, username: String => str, email: String => str, plan_id: String, plan_name: String => str, plan_type: String => str, plan_price_id: String, price_name: String => str, duration_days: Option<i32> => opt, coupon_id: Option<String>, amount_cents: i64, discount_cents: i64, payable_cents: i64, currency: String, status: String, paid_at: Option<Ts>, expires_at: Ts, created_at: Ts, is_hot: bool, payments: Vec<OrderPayment> => vec, }
    #[derive(Eq)] pub struct UserGroupGrant { id: String, user_id: String, group_id: String, group_name: String => str, source_order_id: Option<String>, started_at: Ts, expired_at: Option<Ts>, created_at: Ts, }
    #[derive(Eq)] pub struct UserCapacityGrant { id: String, user_id: String, capacity_bytes: i64, source_order_id: Option<String>, started_at: Ts, expired_at: Option<Ts>, created_at: Ts, }
    #[derive(Eq)] pub struct TicketReply { id: String, ticket_id: String, user_id: String, username: String => str, is_admin: bool, content: String, created_at: Ts, }
    #[derive(Eq)] pub struct Ticket { id: String, issue_no: String, user_id: String, username: String => str, email: String => str, subject: String, content: String, status: String, closed_at: Option<Ts>, created_at: Ts, is_hot: bool, replies: Vec<TicketReply> => vec, }
    #[derive(Eq)] pub struct Notice { id: String, title: String, content: String, is_pinned: bool, is_popup: bool, is_enabled: bool, created_at: Ts, }
    #[derive(Eq)] pub struct Page { id: String, page_type: String => type_key, slug: String, name: String, icon: String, title: String, content: String, url: String, is_show: bool, show_in_nav: bool, show_in_footer: bool, footer_group: String => str, sort_order: i32, created_at: Ts, }
    #[derive(Eq)] pub struct Feedback { id: String, user_id: Option<String>, username: String => str, contact: String, content: String, status: String, created_at: Ts, }
    pub struct Notification { id: String, user_id: String, notification_type: String => type_key, data: Value, read_at: Option<Ts>, created_at: Ts, }
    #[derive(Eq)] pub struct PhotoExportManifestRow { photo_id: String, short_key: String, archive_path: String, original_name: String, mime_type: String, size_bytes: i64, visibility: String, scan_status: String, sha256: String, created_at: String, }
    #[derive(Eq)] pub struct ExportCompletedPart { part_number: i32, etag: String, }
    #[derive(Default, Eq)] pub struct PhotoExportCheckpoint { last_photo_id: String => str, staged_dir: String => str, local_zip_path: String => str, zip_completed: bool => def, multipart_id: String => str, parts: Vec<ExportCompletedPart> => vec, uploaded_offset: i64 => def, manifest_rows: Vec<PhotoExportManifestRow> => vec, error_lines: Vec<String> => vec, }
    #[derive(Eq)] pub struct PhotoExport { id: String, admin_user_id: String, target_user_id: String, target_username: String => str, storage_id: Option<String>, storage_name: String => str, status: String, total_photos: i32, processed_photos: i32, failed_photos: i32, checkpoint: PhotoExportCheckpoint, archive_object_key: String, archive_size_bytes: i64, error_msg: String, created_at: Ts, }
    #[derive(Eq)] pub struct AdminExport { id: String, admin_user_id: String, resource_type: String, format: String, file_path: String => skip, status: String, expires_at: Ts, created_at: Ts, }
    #[derive(Default, Eq)] pub struct ThemePayload { title: String => str, subtitle: String => str, background_url: String => str, css_vars: BTreeMap<String, String> => map, login_methods: ThemeLoginMethods => methods, assets: Vec<String> => vec, #[serde(default, deserialize_with = "deserialize_null_default", skip_serializing_if = "HomeConfig::is_empty")] home: HomeConfig, }
    #[derive(Eq)] pub struct Theme { id: String, name: String, version: String, payload: ThemePayload, is_active: bool, is_builtin: bool, created_at: Ts, updated_at: Ts, }
    #[derive(Eq)] pub struct Report { id: String, reporter_user_id: Option<String> => opt, reporter_username: String => str, target_user_id: Option<String> => opt, target_username: String => str, target_type: String, target_id: String, reason: String, status: String, target_user_report_count: i64, created_at: Ts, }
    pub struct Violation { id: String, photo_id: String, short_key: String => str, user_id: Option<String> => opt, username: String => str, driver_id: Option<String> => opt, driver_name: String => str, reason: String, confidence: f32, raw_result: Option<Value> => val, review_status: String, preview_url: String => str, thumbnail_url: String => str, photo_url: String => str, thumbhash: String => str, created_at: Ts, }
    pub struct AITask { id: String, user_id: String, photo_id: String, driver_id: String, task_type: String, status: String, result: Value, error_msg: String => str, created_at: Ts, }
    pub struct AlbumDetailResult { locked: bool, album: Option<Album>, photos: Vec<PhotoDTO>, total: i64, likes_count: i64, liked: bool, }
    pub struct ShareViewResult { locked: bool, share: Option<Share>, photos: Vec<PhotoDTO>, albums: Vec<Album>, total: i64, likes_count: i64, liked: bool, }
    #[derive(Default, Eq)] pub struct PayInitResult { payment_no: String, action_type: String => str, pay_url: String => str, qr_code: String => str, form_html: String => str, channel: String, status: String, expires_at: Ts, }
    #[derive(Copy, Eq)] pub struct PageMeta { page: i64, per_page: i64, total: i64, }
    #[derive(Eq)] pub struct ApiErrorEnvelope { status: Cow<'static, str>, code: String, message: String, }
    pub struct ApiSuccessEnvelope<T> { status: Cow<'static, str>, message: Cow<'static, str>, data: T, meta: Option<PageMeta> => opt, }
}

impl Default for GroupOptions {
    fn default() -> Self {
        default_group_options()
    }
}
pub fn default_group_options() -> GroupOptions {
    let exts = ["jpg", "jpeg", "png", "gif", "webp", "avif"];
    GroupOptions {
        max_file_size_bytes: 20 << 20,
        concurrent_upload_limit: 5,
        allowed_extensions: exts.map(String::from).into(),
        rate_limits: RateLimits {
            per_minute: 20,
            per_hour: 200,
            per_day: 1000,
        },
        allow_rehandle: false,
        allow_album_password: false,
        skip_image_handle: false,
        delete_photos_on_expiry: false,
        expiry_retention_hours: 168,
        handle_driver_id: String::new(),
        rehandle_driver_ids: Vec::new(),
        scan_driver_ids: Vec::new(),
        max_photo_count: 0,
        monthly_traffic_bytes: 0,
        ai_daily_limit: 0,
        ai_monthly_limit: 0,
        keep_original: false,
        recycle_bin_days: 0,
        tier: 0,
        allowed_domain_ids: Vec::new(),
    }
}

#[derive(Debug, Clone, Default, Serialize, PartialEq, Eq)]
#[serde(transparent)]
pub struct ThemeLoginMethods(pub Vec<String>);
impl ThemeLoginMethods {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}
impl<'de> Deserialize<'de> for ThemeLoginMethods {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum In {
            Null,
            List(Vec<String>),
            Map(BTreeMap<String, bool>),
        }
        Ok(Self(match Option::<In>::deserialize(d)? {
            None | Some(In::Null) => Vec::new(),
            Some(In::List(l)) => l,
            Some(In::Map(m)) => m
                .into_iter()
                .filter_map(|(k, on)| on.then_some(k))
                .collect(),
        }))
    }
}

fn deserialize_null_default<'de, D, T>(d: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::<T>::deserialize(d)?.unwrap_or_default())
}

crate::dto! {
    #[derive(Default, Eq)] #[serde(default)] pub struct HomeFeatureItem { title: String, desc: String => str, link: String => str, icon: String => str, }
    #[derive(Default, Eq)] #[serde(default)] pub struct HomeShowcaseItem { title: String => str, desc: String => str, points: Vec<String> => vec, image_url: String => str, }
    #[derive(Default, Eq)] #[serde(default)] pub struct HomeConfig { layout: String => str, hero_title: String => str, hero_subtitle: String => str, primary_cta_label: String => str, primary_cta_href: String => str, secondary_cta_label: String => str, secondary_cta_href: String => str, show_logo: Option<bool> => opt, show_recent_photos: Option<bool> => opt, show_features: Option<bool> => opt, features_title: String => str, features_subtitle: String => str, features: Vec<HomeFeatureItem> => vec, show_showcases: Option<bool> => opt, showcases: Vec<HomeShowcaseItem> => vec, closing_title: String => str, closing_desc: String => str, custom_markdown: String => str, }
    #[derive(Default, Eq)] #[serde(default)] pub struct FooterLinkItem { label: String, href: String => str, }
    #[derive(Default, Eq)] #[serde(default)] pub struct FooterColumn { title: String, links: Vec<FooterLinkItem> => vec, }
    #[derive(Default, Eq)] #[serde(default)] pub struct FooterContactItem { icon: String => str, label: String, value: String, href: String => str, }
    #[derive(Default, Eq)] #[serde(default)] pub struct FooterConfig { layout: String => str, description: String => str, columns: Vec<FooterColumn> => vec, contact_title: String => str, contacts: Vec<FooterContactItem> => vec, qr_mode: String => str, qr_image_url: String => str, qr_target_url: String => str, qr_title: String => str, qr_subtitle: String => str, }
}

impl HomeConfig {
    pub fn is_empty(&self) -> bool {
        is_default(self)
    }
}

impl FooterConfig {
    pub fn is_empty(&self) -> bool {
        is_default(self)
    }
}

macro_rules! impl_locked_view {
    ($ty:ident, $item:ident : $item_ty:ty, [$($extra:ident : $extra_ty:ty),*], $lock_err:literal, $cnt_err:literal) => {
        impl $ty {
            pub fn locked($item: Option<$item_ty>, likes: i64, liked: bool) -> Self { Self::locked_with_total($item, 0, likes, liked) }
            pub fn locked_with_total($item: Option<$item_ty>, t: i64, likes: i64, liked: bool) -> Self {
                let res = Self { locked: true, ..Self::unlocked($item, Vec::new(), $(Vec::<$extra_ty>::new(),)* t, likes, liked) };
                debug_assert!(res.validate_invariants().is_ok());
                res
            }
            pub fn unlocked($item: Option<$item_ty>, photos: Vec<PhotoDTO>, $($extra: Vec<$extra_ty>,)* t: i64, likes: i64, liked: bool) -> Self {
                let res = Self { locked: false, $item, photos, $($extra,)* total: t.max(0), likes_count: likes.max(0), liked };
                debug_assert!(res.validate_invariants().is_ok());
                res
            }
            pub fn validate_invariants(&self) -> Result<(), &'static str> {
                if self.locked && (!self.photos.is_empty() $(|| !self.$extra.is_empty())*) { return Err($lock_err); }
                if self.total < 0 || self.likes_count < 0 { return Err($cnt_err); }
                Ok(())
            }
        }
    };
}
impl_locked_view!(AlbumDetailResult, album: Album, [], "locked AlbumDetailResult must not contain photos", "AlbumDetailResult counters must be non-negative");
impl_locked_view!(ShareViewResult, share: Share, [albums: Album], "locked ShareViewResult must not contain photos or albums", "ShareViewResult counters must be non-negative");

macro_rules! pay_ctor {
    ($name:ident, $act:literal, ($($arg:ident => $field:ident),+)) => {
        pub fn $name(no: impl Into<String>, ch: impl Into<String>, $($arg: impl Into<String>,)+ exp: Ts) -> Self {
            Self { status: PAYMENT_STATUS_INITIATED.into(), action_type: $act.into(), $($field: $arg.into(),)+ ..Self::paid(no, ch, exp) }
        }
    };
}
impl PayInitResult {
    pub fn paid(no: impl Into<String>, ch: impl Into<String>, exp: Ts) -> Self {
        let res = Self {
            payment_no: no.into(),
            channel: ch.into(),
            status: ORDER_STATUS_PAID.into(),
            expires_at: exp,
            ..Self::default()
        };
        debug_assert!(res.validate_invariants().is_ok());
        res
    }
    pay_ctor!(redirect, "redirect", (u => pay_url));
    pay_ctor!(qr_code, "qr_code", (q => qr_code, u => pay_url));
    pay_ctor!(form_html, "form_html", (h => form_html));

    pub fn try_from_gateway(
        no: impl Into<String>,
        ch: impl Into<String>,
        u: &str,
        q: &str,
        h: &str,
        exp: Ts,
    ) -> Result<Self, &'static str> {
        let (u, q, h) = (u.trim(), q.trim(), h.trim());
        let res = if !h.is_empty() {
            Self::form_html(no, ch, h, exp)
        } else if !q.is_empty() {
            Self::qr_code(no, ch, q, u, exp)
        } else if !u.is_empty() {
            Self::redirect(no, ch, u, exp)
        } else {
            return Err("payment gateway returned no usable checkout action");
        };
        res.validate_invariants()?;
        Ok(res)
    }
    pub fn validate_invariants(&self) -> Result<(), &'static str> {
        let http = |u: &str| u.trim().starts_with("https://") || u.trim().starts_with("http://");
        let (a, u, q, h) = (
            self.action_type.as_str(),
            &self.pay_url,
            &self.qr_code,
            &self.form_html,
        );
        if self.status == ORDER_STATUS_PAID {
            let empty = a.is_empty() && u.is_empty() && q.is_empty() && h.is_empty();
            return empty
                .then_some(())
                .ok_or("paid PayInitResult must not include checkout action fields");
        }
        let ok = match a {
            "redirect" => http(u) && q.is_empty() && h.is_empty(),
            "qr_code" => !q.trim().is_empty() && h.is_empty() && (u.is_empty() || http(u)),
            "form_html" => !h.trim().is_empty() && q.is_empty(),
            _ => false,
        };
        ok.then_some(())
            .ok_or("invalid PayInitResult action payload")
    }
}

impl<T> ApiSuccessEnvelope<T> {
    pub fn ok(data: T) -> Self {
        Self {
            status: Cow::Borrowed("success"),
            message: Cow::Borrowed("ok"),
            data,
            meta: None,
        }
    }
    pub fn ok_with_meta(data: T, meta: PageMeta) -> Self {
        Self {
            meta: Some(meta),
            ..Self::ok(data)
        }
    }
}
impl ApiErrorEnvelope {
    pub fn new(code: impl Into<String>, msg: impl Into<String>) -> Self {
        Self {
            status: Cow::Borrowed("error"),
            code: code.into(),
            message: msg.into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct AppError {
    pub status: u16,
    pub code: String,
    pub message: String,
}

macro_rules! err_fns {
    (status: $( $n:ident => $s:literal ),+ $(,)?) => { $( pub fn $n(c: impl Into<String>, m: impl Into<String>) -> Self { Self::new($s, c, m) } )+ };
    (fixed: $( $n:ident => ($s:literal, $c:literal, $m:literal) ),+ $(,)?) => { $( pub fn $n() -> Self { Self::new($s, $c, $m) } )+ };
    (msg: $( $n:ident => ($s:literal, $c:literal) ),+ $(,)?) => { $( pub fn $n(m: impl Into<String>) -> Self { Self::new($s, $c, m) } )+ };
}

impl AppError {
    pub fn new(status: u16, code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            status,
            code: code.into(),
            message: message.into(),
        }
    }
    err_fns! { status:
        bad_request => 400, unauthorized => 401, forbidden => 403, not_found => 404, conflict => 409,
        gone => 410, payload_too_large => 413, unprocessable => 422, too_many_requests => 429,
        internal => 500, bad_gateway => 502, service_unavailable => 503,
    }
    err_fns! { fixed:
        invalid_captcha => (422, "INVALID_CAPTCHA", "invalid or expired captcha"),
        code_cooldown => (429, "TOO_MANY_REQUESTS", "please wait 60 seconds before requesting another verification code"),
        code_invalid_or_expired => (422, "INVALID_CODE", "verification code is invalid, expired, or exceeded maximum attempts"),
        invalid_credentials => (401, "INVALID_CREDENTIALS", "invalid account or password"), account_frozen => (403, "ACCOUNT_FROZEN", "account is frozen"),
        registration_disabled => (403, "REGISTRATION_DISABLED", "user registration is currently disabled"),
        email_domain_banned => (403, "EMAIL_DOMAIN_BANNED", "this email domain is not allowed for registration"),
        duplicate_account => (409, "DUPLICATE_ACCOUNT", "username, email, or phone is already registered"),
        user_not_found => (404, "USER_NOT_FOUND", "user account not found"), token_not_found => (404, "TOKEN_NOT_FOUND", "token not found"),
        guest_upload_disabled => (401, "GUEST_UPLOAD_DISABLED", "guest uploads are disabled; please sign in"),
        storage_not_allowed => (403, "STORAGE_NOT_ALLOWED", "selected storage is not allowed for your group"),
        file_too_large => (413, "FILE_TOO_LARGE", "file exceeds maximum allowed size"), quota_exceeded => (403, "QUOTA_EXCEEDED", "storage capacity quota exceeded"),
        unsupported_file_type => (422, "UNSUPPORTED_FILE", "unsupported or corrupted image file"), remote_url_blocked => (422, "REMOTE_URL_BLOCKED", "remote URL is invalid or blocked"),
        storage_unavailable => (503, "STORAGE_UNAVAILABLE", "no enabled storage backend available"), photo_not_found => (404, "PHOTO_NOT_FOUND", "photo not found"),
        photo_forbidden => (403, "FORBIDDEN", "you do not have permission to access this resource"), rehandle_job_not_found => (404, "REHANDLE_JOB_NOT_FOUND", "rehandle job not found"),
        album_not_found => (404, "ALBUM_NOT_FOUND", "album not found"), album_forbidden => (403, "FORBIDDEN", "you do not have permission to access this album or cover photo"),
        share_not_found => (404, "SHARE_NOT_FOUND", "share not found"), share_expired => (410, "SHARE_EXPIRED", "share link has expired"),
        share_forbidden => (403, "FORBIDDEN", "you do not have permission to access this share"), report_not_found => (404, "REPORT_NOT_FOUND", "report not found"),
        violation_not_found => (404, "VIOLATION_NOT_FOUND", "violation not found"), ai_task_not_found => (404, "AI_TASK_NOT_FOUND", "AI task not found"),
        no_ai_driver => (422, "NO_AI_DRIVER", "no enabled AI driver is configured"), oauth_driver_not_found => (404, "OAUTH_DRIVER_NOT_FOUND", "OAuth provider not found or disabled"),
        order_forbidden => (403, "FORBIDDEN", "forbidden"), driver_mismatch => (403, "DRIVER_MISMATCH", "webhook driver mismatch"),
        amount_mismatch => (400, "AMOUNT_MISMATCH", "webhook amount does not match expected amount"), capture_failed => (502, "CAPTURE_FAILED", "payment capture failed"),
        export_forbidden => (403, "EXPORT_FORBIDDEN", "only the initiating administrator may download this export"), group_not_found => (404, "GROUP_NOT_FOUND", "group not found"),
        duplicate_group => (409, "DUPLICATE_GROUP", "group name already exists"), storage_not_found => (404, "STORAGE_NOT_FOUND", "storage not found"),
        duplicate_storage_prefix => (409, "DUPLICATE_STORAGE_PREFIX", "storage prefix already exists"), driver_not_found => (404, "DRIVER_NOT_FOUND", "driver not found"),
        failed_job_not_found => (404, "FAILED_JOB_NOT_FOUND", "failed job not found"), not_installed => (503, "NOT_INSTALLED", "application is not installed yet"),
        private_photo => (403, "PRIVATE_PHOTO", "private image requires a valid signed URL"),
        content_blocked_hash => (403, "CONTENT_BLOCKED_HASH", "image matches a blocked perceptual hash"),
        photo_count_quota_exceeded => (403, "PHOTO_COUNT_QUOTA_EXCEEDED", "photo count quota exceeded"),
        traffic_quota_exceeded => (403, "TRAFFIC_QUOTA_EXCEEDED", "monthly traffic quota exceeded"),
        impersonation_forbidden => (403, "IMPERSONATION_FORBIDDEN", "this action is forbidden during administrator impersonation"),
    }
    err_fns! { msg:
        captcha_required => (422, "CAPTCHA_REQUIRED"), invalid_abilities => (422, "INVALID_ABILITIES"), extension_not_allowed => (422, "EXTENSION_NOT_ALLOWED"),
        rate_limit_exceeded => (429, "RATE_LIMIT_EXCEEDED"), media_engine_unavailable => (503, "MEDIA_ENGINE_UNAVAILABLE"), rehandle_forbidden => (403, "REHANDLE_FORBIDDEN"),
        album_password_forbidden => (403, "ALBUM_PASSWORD_FORBIDDEN"), ai_capability_disabled => (422, "AI_CAPABILITY_DISABLED"), invalid_oauth_state => (400, "INVALID_OAUTH_STATE"),
        invalid_oauth_ticket => (410, "INVALID_OAUTH_TICKET"), oauth_bind_locked => (429, "OAUTH_BIND_LOCKED"), oauth_already_bound => (409, "OAUTH_ALREADY_BOUND"),
        oauth_bind_not_found => (404, "OAUTH_BIND_NOT_FOUND"), plan_not_found => (404, "PLAN_NOT_FOUND"), coupon_not_found => (404, "COUPON_NOT_FOUND"),
        coupon_exists => (409, "COUPON_EXISTS"), coupon_invalid => (422, "COUPON_INVALID"), plan_not_renewable => (409, "PLAN_NOT_RENEWABLE"),
        order_not_found => (404, "ORDER_NOT_FOUND"), order_expired => (410, "ORDER_EXPIRED"), order_not_payable => (409, "ORDER_NOT_PAYABLE"),
        invalid_signature => (403, "INVALID_SIGNATURE"), url_expired => (403, "URL_EXPIRED"), payment_driver_invalid => (422, "PAYMENT_DRIVER_INVALID"),
        payment_config_invalid => (422, "PAYMENT_CONFIG_INVALID"), ticket_not_found => (404, "TICKET_NOT_FOUND"), ticket_closed => (409, "TICKET_CLOSED"),
        slug_conflict => (409, "SLUG_CONFLICT"), export_not_found => (404, "EXPORT_NOT_FOUND"), export_expired => (410, "EXPORT_EXPIRED"),
        export_not_ready => (409, "EXPORT_NOT_READY"), export_already_completed => (409, "EXPORT_ALREADY_COMPLETED"), theme_import_disabled => (403, "THEME_IMPORT_DISABLED"),
        theme_not_found => (404, "THEME_NOT_FOUND"), theme_exists => (409, "THEME_EXISTS"), theme_protected => (409, "THEME_PROTECTED"),
        unsafe_theme => (422, "UNSAFE_THEME"), hotlink_rule_not_found => (404, "HOTLINK_RULE_NOT_FOUND"), duplicate_domain => (409, "DUPLICATE_DOMAIN"),
        cannot_delete_system_group => (422, "CANNOT_DELETE_SYSTEM_GROUP"), group_in_use => (409, "GROUP_IN_USE"), storage_in_use => (409, "STORAGE_IN_USE"),
        validation_error => (422, "VALIDATION_ERROR"), invalid_token => (401, "INVALID_TOKEN"),
    }
}

#[async_trait]
pub trait PhotoCleaner: Send + Sync {
    async fn delete_photos(
        &self,
        ids: &[String],
        actor: &str,
        is_admin: bool,
    ) -> Result<usize, AppError>;
}
