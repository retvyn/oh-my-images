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
  OS<'nickname' | 'avatar_url' | 'avatar_key'> &
  NS<'email' | 'phone'> &
  Partial<N<'used_capacity' | 'total_capacity'>> & { role: 'user' | 'admin' };
export type OAuthProviderPublic = S<'id' | 'name' | 'provider'> & OS<'icon_url'>;
type SiteThemeConfig = OS<'id' | 'name' | 'version'> & {
  payload?: ThemePayload & Record<string, unknown>;
};
export type SiteConfigs = B<'installed'> & {
  site?: OS<'name' | 'title' | 'subtitle' | 'description' | 'url' | 'logo' | 'icp' | 'version'>;
  appearance?: OS<'footer_text'> & {
    admin_style?: 'comfortable' | 'compact';
    default_color_mode?: ThemeMode;
    footer_config?: FooterConfig;
  };
  theme?: SiteThemeConfig;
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
  >;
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
  NS<'thumbhash' | 'expires_at' | 'user_id'> &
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
type AiTaskResult = OS<'description' | 'enhanced_photo_id' | 'url'> &
  ON<'width' | 'height' | 'original_ratio' | 'output_ratio'> & { tags?: string[] } & Rec;
export type AiTaskItem = IdT &
  S<'photo_id' | 'driver_id'> &
  OS<'user_id' | 'error_msg'> & {
    task_type: 'tags' | 'description' | 'enhance';
    status: 'pending' | 'running' | 'completed' | 'failed';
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
export type PaymentChannelPublic = S<'driver_id' | 'name' | 'provider'>;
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
  ducklake_enabled: boolean;
  kpi: DashboardKpi;
  daily_series: DashboardDailyPoint[];
  top_referers: DashboardRefererItem[];
  storage_breakdown: DashboardStorageBreakdown[];
};
type QueueDepthItem = S<'queue'> & N<'pending' | 'reserved' | 'failed'>;
type HomeLayout = 'minimal' | 'hero_only' | 'split' | '';
export const HOME_FEATURE_ICONS = [
  'upload',
  'images',
  'folder',
  'share',
  'key',
  'hard-drive',
  'shield',
  'sparkles',
  'zap',
  'compass',
  'globe',
  'layers',
] as const;
export type HomeFeatureIcon = (typeof HOME_FEATURE_ICONS)[number];
export interface HomeFeatureItem {
  title: string;
  desc?: string;
  link?: string;
  icon?: string;
}
export interface HomeShowcaseItem {
  title?: string;
  desc?: string;
  points?: string[];
  image_url?: string;
}
export interface HomeConfig {
  layout?: HomeLayout;
  hero_title?: string;
  hero_subtitle?: string;
  primary_cta_label?: string;
  primary_cta_href?: string;
  secondary_cta_label?: string;
  secondary_cta_href?: string;
  show_logo?: boolean;
  show_recent_photos?: boolean;
  show_features?: boolean;
  features_title?: string;
  features_subtitle?: string;
  features?: HomeFeatureItem[];
  show_showcases?: boolean;
  showcases?: HomeShowcaseItem[];
  closing_title?: string;
  closing_desc?: string;
  custom_markdown?: string;
}
export type ThemePayload = OS<'title' | 'subtitle' | 'background_url'> & {
  css_vars?: Record<string, string>;
  login_methods?: string[];
  assets?: string[];
  home?: HomeConfig;
};
export type ThemeItem = S<'id' | 'name'> &
  OS<'version' | 'created_at' | 'updated_at'> &
  B<'is_active'> &
  OB<'is_builtin'> & { payload: ThemePayload };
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
