type S<K extends string> = Record<K, string>;
type OS<K extends string> = Partial<Record<K, string>>;
type N<K extends string> = Record<K, number>;
type B<K extends string> = Record<K, boolean>;
type OB<K extends string> = Partial<Record<K, boolean>>;

type NS<K extends string> = Partial<Record<K, string | null>>;
type ON<K extends string> = Partial<Record<K, number>>;
type Rec = Record<string, unknown>;
type IdT = S<'id' | 'created_at'>;

export type ThemeMode = 'light' | 'dark' | 'system';

export type PaginationMeta = N<'page' | 'per_page' | 'total'>;

export type CurrentUser = S<'id' | 'username'> &
  OS<'nickname' | 'avatar_url' | 'avatar_key' | 'impersonated_by'> &
  NS<'email' | 'phone'> &
  Partial<N<'used_capacity' | 'total_capacity'>> & {
    role: 'user' | 'admin';
    admin_permissions?: string[];
  };
export type OAuthProviderPublic = S<'id' | 'name' | 'provider'> & OS<'icon_url'>;
export type SiteConfigs = B<'installed'> & {
  site?: OS<
    'name' | 'title' | 'subtitle' | 'description' | 'url' | 'logo' | 'icp' | 'version' | 'timezone'
  >;
  appearance?: OS<'footer_text'> & {
    admin_style?: 'comfortable' | 'compact';
    default_color_mode?: ThemeMode;
    footer_config?: FooterConfig;
    modular_config?: SiteAppearanceConfig;
    published_home_blocks?: PageBlockItem[];
    published_pricing_blocks?: PageBlockItem[];
    published_custom_layout_slugs?: string[];
  };
  auth?: OB<
    | 'allow_register'
    | 'allow_guest_upload'
    | 'allow_public_explore'
    | 'require_email_verify'
    | 'require_phone_verify'
    | 'require_sms_verify'
    | 'mail_enabled'
    | 'sms_enabled'
    | 'captcha_enabled'
  > & {
    explore_visibility?: 'off' | 'auth_only' | 'public';
    profile_visibility?: 'off' | 'auth_only' | 'public';
  };
  oauth_providers?: OAuthProviderPublic[];
  user?: CurrentUser | null;
};
type InstallCheckItem = S<'name' | 'detail'> & B<'passed'>;
export type InstallStatusResponse = B<'installed' | 'data_dir_writable' | 'media_engine_healthy'> &
  OB<'install_token_required'> & { checks: InstallCheckItem[] };
export type CheckDBRequest = S<'host' | 'user' | 'password' | 'database'> &
  OS<'install_token'> & {
    port: number;
    sslmode: 'disable' | 'prefer' | 'require' | 'verify-ca' | 'verify-full';
  };
export type CheckDBResponse = S<'pg_version' | 'lakehouse_path'> &
  B<'supported' | 'pg_duckdb_available' | 'ducklake_ready'> & { pg_major: number };
export type InstallSSEEvent =
  | { step: 'done'; percent: number; message: string; installed: true }
  | { step: 'error'; percent: number; message: string; installed?: false; error?: string }
  | { step: string; percent: number; message: string; installed?: boolean };
export type SchemaFieldType =
  | 'text'
  | 'password'
  | 'number'
  | 'boolean'
  | 'select'
  | 'textarea'
  | 'json'
  | 'capacity'
  | 'duration'
  | 'pem_file'
  | 'tags';
type SchemaFieldOption = S<'label' | 'value'>;
export type SchemaField = S<'name' | 'label'> &
  OS<'placeholder' | 'description'> &
  OB<'required'> & { type: SchemaFieldType; default?: unknown; options?: SchemaFieldOption[] };
export type ProviderSchema = S<'provider' | 'name'> &
  OS<'label' | 'category' | 'description'> & { fields: SchemaField[] };
export type LocalizedProviderSchema = ProviderSchema & { label: string };
export type DriverCategory =
  'handle' | 'process' | 'scan' | 'ai' | 'payment' | 'mail' | 'sms' | 'oauth';
type AdminExportStatus = 'pending' | 'running' | 'completed' | 'failed' | 'expired';
export type AdminExportResponse = S<'id' | 'resource_type'> & {
  status: AdminExportStatus;
  format: 'csv' | 'xlsx';
};

export type StoragePublic = S<'id' | 'name'> &
  OS<'intro' | 'prefix' | 'provider'> &
  OB<'is_default'>;
export type HandleDriverPublic = S<'id' | 'name' | 'provider'> & OB<'is_default'>;
export type GroupRateLimits = N<'per_minute' | 'per_hour' | 'per_day'>;
export type GroupOptions = N<
  'max_file_size_bytes' | 'concurrent_upload_limit' | 'expiry_retention_hours'
> &
  B<'allow_rehandle' | 'allow_album_password' | 'skip_image_handle' | 'delete_photos_on_expiry'> & {
    allowed_extensions: string[];
    rate_limits: GroupRateLimits;
    handle_driver_id?: string;
    rehandle_driver_ids?: string[];
    scan_driver_ids?: string[];
    max_photo_count?: number;
    monthly_traffic_bytes?: number;
    ai_daily_limit?: number;
    ai_monthly_limit?: number;
    keep_original?: boolean;
    recycle_bin_days?: number;
    tier?: number;
  };
export type UserProfile = CurrentUser &
  OS<'bio' | 'avatar_key' | 'background_key' | 'background_url' | 'created_at'> &
  NS<'email_verified_at' | 'phone_verified_at' | 'last_login_at'> &
  N<'used_capacity' | 'base_capacity' | 'total_capacity'> & {
    status?: number;
    group?: { id: string; name: string; options?: Partial<GroupOptions> };
  };
export type PhotoItem = IdT &
  S<'short_key' | 'url' | 'original_name' | 'mime_type' | 'ext'> &
  OS<
    | 'group_id'
    | 'thumbnail_url'
    | 'title'
    | 'description'
    | 'storage_id'
    | 'storage_name'
    | 'ai_description'
    | 'blob_id'
    | 'object_key'
    | 'thumb_key'
    | 'sha256'
    | 'md5'
  > &
  NS<'thumbhash' | 'expires_at' | 'user_id' | 'taken_at'> &
  N<'size_bytes' | 'width' | 'height'> & {
    visibility: 'public' | 'private';
    scan_status?: 'pending' | 'passed' | 'suspect' | 'blocked';
    /** Rust serializes Option<i64> as JSON number (values > 2^53-1 lose precision in JS). */
    phash?: number | string | null;
    raw_exif?: Rec;
    tags?: string[];
    detail_tier?: 'hot' | 'cold';
    links?: S<'url'> & OS<'thumbnail_url' | 'markdown' | 'markdown_with_link' | 'html' | 'bbcode'>;
  };
export type UploadPrecheckResponse = { hit: true; photo: PhotoItem } | { hit: false };
export type PersonalAccessToken = IdT &
  S<'name'> &
  OS<'token'> &
  NS<'last_used_at' | 'expires_at'> & { abilities: string[] };
export type AdminUser = IdT &
  S<'username'> &
  OS<'nickname' | 'group_id' | 'group_name'> &
  NS<'email' | 'phone' | 'last_login_at'> &
  N<'status' | 'used_capacity' | 'base_capacity'> &
  ON<'total_capacity' | 'photo_count'> & { role: 'user' | 'admin' };
export type AdminGroup = IdT &
  S<'name' | 'intro'> &
  OS<'updated_at'> &
  B<'is_default' | 'is_guest'> &
  ON<'user_count'> & { options: GroupOptions; storage_ids?: string[] };
export type AdminStorage = IdT &
  S<'name' | 'intro' | 'prefix' | 'provider' | 'naming_rule'> &
  OS<'updated_at'> &
  B<'enable_thumbnail' | 'is_enabled'> &
  ON<'photo_count' | 'used_bytes'> & { options?: Rec };
export type AdminDriver = IdT &
  S<'provider' | 'name'> &
  OS<'webhook_url' | 'return_url' | 'updated_at'> &
  B<'is_enabled' | 'is_default'> & { category: DriverCategory; options?: Rec };
export type RehandleStartResponse = {
  job_id: string;
  status: 'pending' | 'running' | 'completed' | 'failed';
  total: number;
};
export type RehandleStatusResponse = RehandleStartResponse &
  N<'processed' | 'succeeded' | 'failed'> & { errors?: string[] };
type AlbumOwnerSummary = S<'username'> & OS<'id' | 'nickname' | 'avatar_key' | 'avatar_url'>;
export type AlbumItem = IdT &
  S<'name'> &
  OS<'user_id' | 'username' | 'owner_username' | 'intro' | 'updated_at'> &
  NS<'cover_photo_id' | 'cover_url' | 'cover_thumbhash'> &
  B<'is_public' | 'has_password'> &
  OB<'liked'> &
  N<'photo_count'> &
  ON<'likes_count'> & { owner?: AlbumOwnerSummary };
export type AlbumDetailResponse =
  | {
      locked: true;
      album: AlbumItem | null;
      photos: [];
      total: number;
      likes_count: number;
      liked: boolean;
    }
  | {
      locked: false;
      album: AlbumItem | null;
      photos: PhotoItem[];
      total: number;
      likes_count: number;
      liked: boolean;
    };
export type ShareItem = IdT &
  S<'slug' | 'title'> &
  OS<'user_id' | 'username' | 'owner_username' | 'share_url'> &
  NS<'expires_at'> &
  B<'has_password'> &
  OB<'liked'> &
  N<'views'> &
  ON<'likes_count' | 'photo_count' | 'album_count'> & {
    owner?: AlbumOwnerSummary;
    photo_ids?: string[];
    album_ids?: string[];
  };
export type ShareVisitorResponse =
  | {
      locked: true;
      share: ShareItem | null;
      photos: [];
      albums: [];
      total: number;
      likes_count: number;
      liked: boolean;
    }
  | {
      locked: false;
      share: ShareItem | null;
      photos: PhotoItem[];
      albums: AlbumItem[];
      total: number;
      likes_count: number;
      liked: boolean;
    };
export type PopularTag = { id?: string; name: string; usage_count: number };
export type ExplorePhotoItem = PhotoItem &
  OS<'username' | 'nickname' | 'avatar_url'> &
  ON<'likes_count'> &
  OB<'liked'>;
export type PublicUserProfile = S<'username'> &
  OS<'id' | 'nickname' | 'bio' | 'avatar_url' | 'background_url' | 'created_at'> &
  ON<'photo_count' | 'album_count'> & { photos?: ExplorePhotoItem[]; albums?: AlbumItem[] };
export type AdminPhotoItem = PhotoItem & OS<'username' | 'group_name'>;
export type AdminReportItem = IdT &
  S<'target_id' | 'reason'> &
  OS<'reporter_username' | 'target_username' | 'target_summary'> &
  NS<'reporter_user_id' | 'target_user_id'> &
  N<'target_user_report_count'> & {
    target_type: 'photo' | 'album' | 'share' | 'user';
    status: 'pending' | 'resolved' | 'dismissed';
  };
export type OAuthBindItem = IdT &
  S<'driver_id' | 'provider' | 'provider_uid'> &
  OS<'driver_name'> & { profile?: Rec };
export type OIDCDiscoveryResult = S<'auth_url' | 'token_url' | 'userinfo_url'> &
  OS<'issuer'> &
  OB<'pkce'> & { scopes?: string | string[] };
export type AiDriverPublic = S<'id' | 'name' | 'provider'> &
  OS<'provider_group' | 'vision_model' | 'enhance_model'> & { capabilities?: string[] };
type AiTaskResult = OS<
  | 'description'
  | 'enhanced_photo_id'
  | 'url'
  | 'ocr_text'
  | 'text'
  | 'filename'
  | 'suggested_filename'
  | 'suggestion_status'
> &
  ON<'width' | 'height' | 'original_ratio' | 'output_ratio'> & { tags?: string[] } & Rec;
export type AiTaskItem = IdT &
  S<'photo_id' | 'driver_id'> &
  OS<'user_id' | 'error_msg'> & {
    task_type: 'tags' | 'description' | 'enhance' | 'ocr' | 'remove_bg' | 'filename';
    status: 'pending' | 'running' | 'completed' | 'failed' | 'stale';
    result?: AiTaskResult | null;
  };
export type AdminViolationItem = IdT &
  S<'photo_id' | 'reason'> &
  OS<'short_key' | 'username' | 'driver_name' | 'preview_url' | 'thumbnail_url' | 'photo_url'> &
  NS<'user_id' | 'driver_id' | 'thumbhash'> &
  N<'confidence'> & { raw_result?: Rec; review_status: 'pending' | 'confirmed' | 'restored' };
export type PlanPriceItem = S<'name' | 'currency'> &
  OS<'id' | 'plan_id'> &
  N<'price_cents'> & { duration_days: number | null };
export type PlanItem = S<'id' | 'name' | 'intro'> &
  OS<'created_at'> &
  B<'is_renewable' | 'is_enabled'> &
  N<'sort_order'> &
  ON<'capacity_bytes'> & {
    type: 'group' | 'capacity';
    features: string[];
    group_ids?: string[];
    prices: PlanPriceItem[];
  };
export type PaymentChannelPublic = S<'driver_id' | 'name' | 'provider'> & OS<'sub_channel'>;
export type PlansCatalogResponse = { plans: PlanItem[]; payment_channels: PaymentChannelPublic[] };
export type OrderPreviewResponse = N<'amount_cents' | 'discount_cents' | 'payable_cents'> &
  S<'currency'> &
  OB<'coupon_valid'> &
  OS<'plan_id' | 'plan_price_id' | 'coupon_code' | 'message'>;
type OrderPaymentAttempt = IdT &
  S<'payment_no' | 'driver_id' | 'channel'> &
  OS<'order_id' | 'trade_no'> &
  NS<'gateway_trade_no'> &
  N<'expected_cents'> & {
    actual_cents?: number | null;
    raw_callback?: unknown;
    status: 'initiated' | 'succeeded' | 'closed' | 'failed';
  };
export type OrderItem = IdT &
  S<'trade_no' | 'user_id' | 'plan_id' | 'plan_price_id' | 'currency' | 'expires_at'> &
  OS<'username' | 'email' | 'plan_name' | 'plan_type' | 'price_name'> &
  NS<'coupon_id' | 'paid_at'> &
  N<'amount_cents' | 'discount_cents' | 'payable_cents'> &
  OB<'is_hot'> & {
    duration_days?: number | null;
    status: 'pending' | 'paid' | 'cancelled' | 'expired' | 'refunded';
    payments?: OrderPaymentAttempt[];
  };
export type PayInitResponse =
  | (S<'payment_no' | 'channel' | 'expires_at'> & { status: 'paid' })
  | (S<'payment_no' | 'channel' | 'pay_url' | 'expires_at'> & {
      status: 'initiated';
      action_type: 'redirect';
    })
  | (S<'payment_no' | 'channel' | 'qr_code' | 'expires_at'> &
      OS<'pay_url'> & { status: 'initiated'; action_type: 'qr_code' })
  | (S<'payment_no' | 'channel' | 'form_html' | 'expires_at'> & {
      status: 'initiated';
      action_type: 'form_html';
    });
export type CouponItem = IdT &
  S<'code'> &
  NS<'valid_from' | 'valid_until'> &
  N<'discount_value' | 'used_count'> &
  B<'is_enabled'> & {
    discount_type: 'fixed' | 'percent';
    max_uses?: number | null;
    applicable_plans: string[];
  };
type TicketReplyItem = IdT &
  S<'ticket_id' | 'user_id' | 'content'> &
  OS<'username'> &
  B<'is_admin'>;
export type TicketItem = IdT &
  S<'issue_no' | 'user_id' | 'subject' | 'content'> &
  OS<'username' | 'email'> &
  NS<'closed_at'> &
  OB<'is_hot'> & { status: 'open' | 'replied' | 'closed'; replies?: TicketReplyItem[] };
export type NoticeItem = IdT & S<'title' | 'content'> & B<'is_pinned' | 'is_popup' | 'is_enabled'>;
export type CustomPageItem = S<'id' | 'slug' | 'name'> &
  OS<'icon' | 'title' | 'content' | 'url' | 'footer_group' | 'created_at'> &
  B<'is_show'> &
  OB<'show_in_nav' | 'show_in_footer'> &
  N<'sort_order'> & { type: 'internal' | 'external' };
export type FeedbackStatus = 'pending' | 'reviewed' | 'resolved';
export type FeedbackItem = IdT &
  S<'contact' | 'content'> &
  OS<'username'> &
  NS<'user_id'> & { status: FeedbackStatus };
export type PhotoExportItem = IdT &
  S<'admin_user_id' | 'target_user_id'> &
  OS<'target_username' | 'storage_name' | 'archive_object_key' | 'error_msg'> &
  NS<'storage_id'> &
  N<'total_photos' | 'processed_photos' | 'failed_photos' | 'archive_size_bytes'> & {
    status: 'pending' | 'running' | 'uploading' | 'completed' | 'failed';
    checkpoint?: Rec;
  };
export type AdminExportItem = IdT &
  S<'admin_user_id' | 'resource_type' | 'expires_at'> & {
    status: AdminExportStatus;
    format: 'csv' | 'xlsx';
  };
export type NotificationItem = IdT & S<'user_id' | 'type'> & NS<'read_at'> & { data?: Rec };
type DashboardKpi = N<
  | 'total_users'
  | 'total_photos'
  | 'total_storage_bytes'
  | 'total_requests'
  | 'total_bytes_out'
  | 'total_bytes_in'
  | 'paid_revenue_cents'
  | 'paid_orders_count'
  | 'pending_violations'
  | 'open_tickets'
>;
export type DashboardDailyPoint = S<'date'> &
  N<'uploads' | 'requests' | 'bytes_in' | 'bytes_out' | 'revenue_cents'>;
export type DashboardRefererItem = S<'domain'> & N<'requests' | 'bytes_out' | 'blocked_count'>;
export type DashboardStorageBreakdown = S<'storage_id' | 'name' | 'provider'> &
  N<'photo_count' | 'bytes'>;
export type DashboardOverviewResponse = {
  days: number;
  timezone?: string;
  ducklake_enabled: boolean;
  kpi: DashboardKpi;
  daily_series: DashboardDailyPoint[];
  top_referers: DashboardRefererItem[];
  storage_breakdown: DashboardStorageBreakdown[];
};
type QueueDepthItem = S<'queue'> & N<'pending' | 'reserved' | 'failed'>;
export type HomeFeatureIcon =
  | 'upload'
  | 'images'
  | 'folder'
  | 'share'
  | 'key'
  | 'hard-drive'
  | 'shield'
  | 'sparkles'
  | 'zap'
  | 'compass'
  | 'globe'
  | 'layers';
type FooterLayout = 'compact' | 'columns' | '';
type FooterQrMode = 'none' | 'auto_site' | 'custom_image' | '';
export interface FooterLinkItem {
  label: string;
  href?: string;
}
export interface FooterColumn {
  title: string;
  links: FooterLinkItem[];
}
export interface FooterContactItem {
  icon?: string;
  label: string;
  value: string;
  href?: string;
}
export interface FooterConfig {
  layout?: FooterLayout;
  description?: string;
  columns?: FooterColumn[];
  contact_title?: string;
  contacts?: FooterContactItem[];
  qr_mode?: FooterQrMode;
  qr_image_url?: string;
  qr_target_url?: string;
  qr_title?: string;
  qr_subtitle?: string;
}
export type SettingsGroupKey =
  'general' | 'appearance' | 'auth' | 'control' | 'storage' | 'security';
export type AdminSettingsResponse = Partial<Record<SettingsGroupKey, Rec>>;
type HotlinkMode = 'off' | 'whitelist' | 'blacklist';
export type HotlinkListType = 'whitelist' | 'blacklist';
export type HotlinkRule = IdT & S<'domain' | 'note' | 'updated_at'> & B<'enabled'>;
export type HotlinkConfigResponse = {
  mode: HotlinkMode;
  allow_empty_referer: boolean;
  whitelist: HotlinkRule[];
  blacklist: HotlinkRule[];
};
export type TieringWatermarkItem = S<'table_name' | 'cold_before'> &
  NS<'last_archived_at'> &
  N<'retention_days' | 'cold_row_count' | 'cold_bytes'> &
  B<'ducklake_enabled'>;
export type TieringWatermarksResponse = S<'lakehouse_path'> &
  B<'ducklake_enabled' | 'pg_duckdb_available'> & { watermarks: TieringWatermarkItem[] };
export type TieringRunResponse = ON<
  'ensured_partitions' | 'archived_partitions' | 'archived_rows'
> &
  OS<'message'> & {
    tables?: Array<
      S<'table_name'> & ON<'archived_partitions' | 'archived_rows'> & OS<'status' | 'detail'>
    >;
  };
export type QueueStatsResponse = N<'total_pending' | 'total_reserved' | 'total_failed'> & {
  queues: QueueDepthItem[];
};
export type FailedJobItem = {
  id: number;
  queue: string;
  job_type: string;
  payload: unknown;
  exception: string;
  failed_at: string;
};

// ---- Modular Appearance Studio, Page Layouts & Site Assets ----
export interface ColorSchemeInput {
  name: string;
  background: string;
  text: string;
  accent: string;
}
interface DerivedColorScheme {
  name: string;
  is_dark: boolean;
  text_contrast: number;
  accent_contrast: number;
  css_vars: Record<string, string>;
}
export interface SiteAppearanceTypography {
  heading_font: string;
  body_font: string;
  radius: 'small' | 'standard' | 'large';
  button_style: 'solid' | 'outline';
  shadow: 'none' | 'soft' | 'standard' | 'elevated';
  border_scope: 'none' | 'overlays' | 'all';
  density: 'compact' | 'standard' | 'comfortable';
}
export interface AuthPageAppearance {
  layout: 'centered' | 'split' | 'fullscreen';
  background_images: string[];
  background_video: string;
  effect_layer: boolean;
}
export interface SiteAppearanceConfig {
  color_schemes: ColorSchemeInput[];
  derived_schemes: DerivedColorScheme[];
  typography: SiteAppearanceTypography;
  auth_page: AuthPageAppearance;
  active_scheme_index: number;
}
export interface BlockStyleConfig {
  bgMode?: 'default' | 'color' | 'gradient' | 'image';
  bgColor?: string;
  bgGradient?: string;
  bgImage?: string;
  containerWidth?: 'narrow' | 'standard' | 'wide' | 'full';
  paddingY?: 'none' | 'sm' | 'md' | 'lg';
  hideOnDesktop?: boolean;
  hideOnMobile?: boolean;
}
export interface ActiveAuthorItem {
  id: string;
  username: string;
  nickname: string;
  avatar_url?: string;
  bio?: string;
  photo_count: number;
  likes_count: number;
}
export interface PageBlockItem {
  id: string;
  type: string;
  visible: boolean;
  props: Record<string, unknown>;
}
export interface PageLayoutItem {
  id: string;
  slug: string;
  page_kind: string;
  title: string;
  seo_title: string;
  seo_description: string;
  seo_keywords: string;
  og_image: string;
  draft_blocks: PageBlockItem[];
  published_blocks: PageBlockItem[];
  draft_version: number;
  published_version: number;
  theme_tokens: Record<string, unknown>;
  updated_at: string;
  published_at: string | null;
}
export interface PageRevisionItem {
  id: string;
  version: number;
  blocks: PageBlockItem[];
  theme_tokens: Record<string, unknown>;
  note: string;
  created_by: string | null;
  created_at: string;
}
export interface PageTemplateItem {
  id: string;
  name: string;
  description: string;
  blocks: PageBlockItem[];
  appearance: SiteAppearanceConfig;
}
export interface SiteAssetItem {
  id: string;
  name: string;
  category: string;
  sha256: string;
  storage_id: string | null;
  object_key: string;
  mime_type: string;
  size_bytes: number;
  width: number;
  height: number;
  url: string;
  created_at: string;
}

// ---- Extended Media, Security, Developer, Billing & Ops ----
export interface PhotoExtendedMeta {
  photo_id: string;
  short_key: string;
  revision: number;
  dominant_colors: string[];
  rgb_histogram: { r: number[]; g: number[]; b: number[] } | null;
  has_gps: boolean;
  taken_at: string | null;
  ocr_text: string;
  has_original: boolean;
  aigc_metadata: Record<string, unknown> | null;
}
export type TrashedPhotoItem = PhotoItem & {
  deleted_at: string | null;
  purge_after: string | null;
};
export interface PhotoDailyStat {
  date: string;
  requests: number;
  bytes_sent: number;
}
export interface GuestDeletionInfo {
  short_key: string;
  original_name: string;
  thumbnail_url: string;
  created_at: string;
  expires_at: string | null;
}
export interface AiChatPlanItem {
  id: string;
  prompt: string;
  plan_summary: string;
  actions: Array<Record<string, unknown>>;
  status: string;
  result?: Record<string, unknown> | null;
  expires_at: string;
  confirmed_at?: string | null;
  created_at: string;
}
export interface TotpStatus {
  enabled: boolean;
  recovery_codes_remaining: number;
}
export interface TotpSetup {
  secret: string;
  otpauth_uri: string;
}
export interface PasskeyItem {
  id: string;
  name: string;
  credential_id: string;
  transports: string[];
  last_used_at: string | null;
  created_at: string;
}
export interface PasskeyChallenge {
  challenge_id: string;
  challenge: string;
  rp_id: string;
  rp_name: string;
  timeout_ms: number;
}
export interface LoginLogItem {
  id: string;
  ip: string | null;
  user_agent: string;
  method: string;
  succeeded: boolean;
  created_at: string;
}
export interface DeletionStatus {
  pending: boolean;
  execute_after: string | null;
  requested_at?: string | null;
  reason: string;
}
interface CopyTemplate {
  id: string;
  name: string;
  template: string;
}
export interface UserPreferences {
  default_storage_id: string | null;
  default_album_id?: string | null;
  default_visibility: 'public' | 'private';
  duplicate_strategy: 'ask' | 'reuse' | 'allow';
  auto_copy_format: string;
  auto_ai_on_upload: boolean;
  copy_templates: CopyTemplate[];
  notification_channels: Record<string, boolean>;
}
export interface UserWebhookItem {
  id: string;
  name: string;
  url: string;
  events: string[];
  is_enabled: boolean;
  created_at: string;
  updated_at?: string;
  secret?: string;
}
export interface WebhookDeliveryItem {
  id: string;
  webhook_id?: string;
  event: string;
  response_status: number | null;
  response_body: string;
  duration_ms?: number;
  succeeded: boolean;
  created_at: string;
}
export interface ClientConfigExport {
  client: string;
  filename: string;
  content_type: string;
  content: string;
  token_name: string;
  abilities: string[];
}
interface UserExportVolumeItem {
  id: string;
  volume_index: number;
  photo_count: number;
  size_bytes: number;
  status: string;
  downloaded_at: string | null;
  expires_at: string | null;
}
export interface UserExportJob {
  id: string;
  status: string;
  total_photos: number;
  total_volumes: number;
  error_msg: string;
  created_at: string;
  volumes: UserExportVolumeItem[];
}
export interface ReferralSummary {
  code: string;
  total_invited: number;
  pending_rewards: number;
  granted_rewards: number;
  revoked_rewards: number;
}
export interface ReferralRewardItem {
  id: string;
  inviter_id: string;
  inviter_username: string;
  invitee_id: string;
  invitee_username: string;
  status: string;
  reward_capacity_bytes: number;
  reward_days: number;
  mature_at: string;
  granted_at: string | null;
  revoked_at: string | null;
  created_at: string;
}
export interface RedeemCodeItem {
  id: string;
  code: string;
  reward_type: 'group' | 'capacity' | 'traffic';
  group_id: string | null;
  duration_days: number | null;
  capacity_bytes: number;
  traffic_bytes: number;
  max_uses: number;
  used_count: number;
  expires_at: string | null;
  is_enabled: boolean;
  created_at: string;
}
export interface AgreementItem {
  id: string;
  kind: string;
  version: string;
  title: string;
  content: string;
  is_active: boolean;
  published_at: string;
}
export interface BlockedHashItem {
  id: string;
  phash: string;
  source_photo_id: string | null;
  reason: string;
  created_by: string | null;
  created_at: string;
}
export interface AdminRoleItem {
  id: string;
  name: string;
  description: string;
  permissions: string[];
  is_system: boolean;
  assigned_user_count?: number;
  created_at: string;
}
export interface ImpersonationItem {
  id: string;
  admin_user_id: string;
  target_user_id: string;
  target_username: string;
  reason: string;
  expires_at: string;
  ended_at: string | null;
  created_at: string;
  token?: string;
}
export interface ImagePresetItem {
  id: string;
  slug: string;
  name: string;
  options: Record<string, unknown>;
  revision: number;
  is_enabled: boolean;
  created_at: string;
  updated_at: string;
}
export interface StorageDomainItem {
  id: string;
  storage_id: string;
  domain: string;
  access_mode: 'proxy' | 'signed' | 'direct';
  is_default: boolean;
  is_enabled: boolean;
  cdn_provider: string;
  created_at: string;
  updated_at: string;
}
export interface CdnRefreshItem {
  id: string;
  domain_id: string | null;
  provider: string;
  urls: string[];
  status: string;
  attempts: number;
  max_attempts: number;
  last_error: string;
  completed_at: string | null;
  created_at: string;
}
export interface StorageMigrationItem {
  id: string;
  source_storage_id: string;
  target_storage_id: string;
  status: string;
  total_blobs: number;
  migrated_blobs: number;
  failed_blobs: number;
  delete_source: boolean;
  error_msg: string;
  created_at: string;
  updated_at: string;
}
export interface ImagePlaceholderItem {
  kind: string;
  mime_type: string;
  asset_url: string;
  size_bytes: number;
  updated_at: string;
}
export interface DbBackupItem {
  id: string;
  storage_id: string | null;
  object_key: string;
  size_bytes: number;
  status: string;
  error_msg: string;
  created_at: string;
  completed_at: string | null;
}
export interface NotificationTemplateItem {
  code: string;
  name: string;
  title_template: string;
  body_template: string;
  channels: string[];
  is_enabled: boolean;
  updated_at: string;
}
export interface MigrationImportItem {
  id: string;
  source_type: string;
  status: string;
  total_items: number;
  imported_items: number;
  failed_items: number;
  created_at: string;
  updated_at: string;
}
