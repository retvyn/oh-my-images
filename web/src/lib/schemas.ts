import { z } from 'zod/v4-mini';
import type {
  AdminPhotoItem,
  AlbumDetailResponse,
  ExplorePhotoItem,
  InstallSSEEvent,
  PayInitResponse,
  PhotoItem,
  ProviderSchema,
  SchemaFieldType,
  ShareVisitorResponse,
  SiteConfigs,
  TrashedPhotoItem,
  UploadPrecheckResponse,
} from '@/lib/types';
import { isSafeUrl } from '@/lib/utils';

const Str = z.string().check(z.minLength(1));
const TrimmedStr = z.string().check(z.trim(), z.minLength(1));
const SafeUrl = z
  .string()
  .check(z.trim(), z.minLength(1), z.refine(isSafeUrl, 'must be a safe http(s) URL'));
const NonNegInt = z.number().check(z.int(), z.nonnegative());
const EmptyArr = z.array(z.never()).check(z.maxLength(0));

export const SCHEMA_FIELD_TYPES = [
  'text',
  'password',
  'number',
  'boolean',
  'select',
  'textarea',
  'json',
  'capacity',
  'duration',
  'pem_file',
  'tags',
] as const satisfies readonly SchemaFieldType[];

export const SchemaFieldTypeSchema = z.enum(SCHEMA_FIELD_TYPES);

export const SchemaFieldSchema = z.object({
  name: Str,
  label: Str,
  type: SchemaFieldTypeSchema,
  required: z.optional(z.boolean()),
  default: z.optional(z.unknown()),
  placeholder: z.optional(z.string()),
  description: z.optional(z.string()),
  options: z.optional(z.array(z.object({ label: z.string(), value: z.string() }))),
});

export const ProviderSchemaZod: z.ZodMiniType<ProviderSchema> = z.object({
  provider: Str,
  name: Str,
  label: z.optional(z.string()),
  category: z.optional(z.string()),
  description: z.optional(z.string()),
  fields: z.array(SchemaFieldSchema),
});

export const ProviderSchemaListSchema: z.ZodMiniType<ProviderSchema[]> = z.array(ProviderSchemaZod);

export const DriverCatalogSchema = z.union([
  ProviderSchemaListSchema,
  z.record(z.string(), ProviderSchemaListSchema),
]);

export const PhotoItemSchema: z.ZodMiniType<PhotoItem> = z
  .looseObject({
    id: Str,
    short_key: Str,
    url: SafeUrl,
    original_name: z.string(),
    mime_type: z.string(),
    ext: z.string(),
    size_bytes: NonNegInt,
    width: NonNegInt,
    height: NonNegInt,
    visibility: z.enum(['public', 'private']),
    created_at: Str,
    group_id: z.optional(z.string()),
    thumbnail_url: z.optional(
      z
        .string()
        .check(z.refine((v) => v === '' || isSafeUrl(v), 'must be empty or a safe http(s) URL')),
    ),
    title: z.optional(z.string()),
    description: z.optional(z.string()),
    ai_description: z.optional(z.string()),
    storage_id: z.optional(z.string()),
    storage_name: z.optional(z.string()),
    blob_id: z.optional(z.string()),
    object_key: z.optional(z.string()),
    thumb_key: z.optional(z.string()),
    sha256: z.optional(z.string()),
    md5: z.optional(z.string()),
    thumbhash: z.optional(z.nullable(z.string())),
    expires_at: z.optional(z.nullable(z.string())),
    user_id: z.optional(z.nullable(z.string())),
    scan_status: z.optional(z.enum(['pending', 'passed', 'suspect', 'blocked'])),
    phash: z.optional(z.nullable(z.union([z.number(), z.string()]))),
    raw_exif: z.optional(z.record(z.string(), z.unknown())),
    tags: z.optional(z.array(z.string())),
    detail_tier: z.optional(z.enum(['hot', 'cold'])),
  })
  .check(
    z.refine((v) => !('is_hot' in v), 'legacy is_hot field must not appear on PhotoDTO'),
  ) as z.ZodMiniType<PhotoItem>;

export const PhotoListSchema: z.ZodMiniType<PhotoItem[]> = z.array(PhotoItemSchema);
export const ExplorePhotoListSchema = PhotoListSchema as z.ZodMiniType<ExplorePhotoItem[]>;
export const AdminPhotoListSchema = PhotoListSchema as z.ZodMiniType<AdminPhotoItem[]>;
export const TrashedPhotoListSchema: z.ZodMiniType<TrashedPhotoItem[]> = z.array(
  z.intersection(
    PhotoItemSchema,
    z.looseObject({
      deleted_at: z.nullable(z.string()),
      purge_after: z.nullable(z.string()),
    }),
  ),
) as z.ZodMiniType<TrashedPhotoItem[]>;

const AlbumSummarySchema = z.looseObject({
  id: Str,
  created_at: Str,
  name: z.string(),
  is_public: z.boolean(),
  has_password: z.boolean(),
  photo_count: NonNegInt,
});

const ShareSummarySchema = z.looseObject({
  id: Str,
  created_at: Str,
  slug: Str,
  title: z.string(),
  has_password: z.boolean(),
  views: NonNegInt,
});

const VisitorMeta = {
  total: NonNegInt,
  likes_count: NonNegInt,
  liked: z.boolean(),
};

export const AlbumDetailResponseSchema = z.discriminatedUnion('locked', [
  z.looseObject({
    locked: z.literal(true),
    album: z.nullable(AlbumSummarySchema),
    photos: EmptyArr,
    ...VisitorMeta,
  }),
  z.looseObject({
    locked: z.literal(false),
    album: z.nullable(AlbumSummarySchema),
    photos: z.array(PhotoItemSchema),
    ...VisitorMeta,
  }),
]) as z.ZodMiniType<AlbumDetailResponse>;

export const ShareVisitorResponseSchema = z.discriminatedUnion('locked', [
  z.looseObject({
    locked: z.literal(true),
    share: z.nullable(ShareSummarySchema),
    photos: EmptyArr,
    albums: EmptyArr,
    ...VisitorMeta,
  }),
  z.looseObject({
    locked: z.literal(false),
    share: z.nullable(ShareSummarySchema),
    photos: z.array(PhotoItemSchema),
    albums: z.array(AlbumSummarySchema),
    ...VisitorMeta,
  }),
]) as z.ZodMiniType<ShareVisitorResponse>;

export const PayInitResponseSchema: z.ZodMiniType<PayInitResponse> = z.union([
  z.strictObject({
    payment_no: z.string(),
    channel: z.string(),
    status: z.literal('paid'),
    expires_at: Str,
  }),
  z.strictObject({
    payment_no: Str,
    channel: Str,
    status: z.literal('initiated'),
    expires_at: Str,
    action_type: z.literal('redirect'),
    pay_url: SafeUrl,
  }),
  z.strictObject({
    payment_no: Str,
    channel: Str,
    status: z.literal('initiated'),
    expires_at: Str,
    action_type: z.literal('qr_code'),
    qr_code: TrimmedStr,
    pay_url: z.optional(SafeUrl),
  }),
  z.strictObject({
    payment_no: Str,
    channel: Str,
    status: z.literal('initiated'),
    expires_at: Str,
    action_type: z.literal('form_html'),
    form_html: z.string().check(
      z.trim(),
      z.minLength(1),
      z.refine((h) => !h.toLowerCase().includes('<script'), 'form_html must not contain <script'),
    ),
  }),
]);

export const UploadPrecheckResponseSchema: z.ZodMiniType<UploadPrecheckResponse> =
  z.discriminatedUnion('hit', [
    z.object({ hit: z.literal(true), photo: PhotoItemSchema }),
    z.object({ hit: z.literal(false) }),
  ]);

export const InstallSSEEventSchema: z.ZodMiniType<InstallSSEEvent> = z.union([
  z.object({
    step: z.literal('done'),
    percent: z.number(),
    message: z.string(),
    installed: z.literal(true),
  }),
  z.object({
    step: z.literal('error'),
    percent: z.number(),
    message: z.string(),
    installed: z.optional(z.literal(false)),
    error: z.optional(z.string()),
  }),
  z.object({
    step: Str,
    percent: z.number(),
    message: z.string(),
    installed: z.optional(z.boolean()),
  }),
]);

const CurrentUserSchema = z.looseObject({
  id: Str,
  username: Str,
  role: z.enum(['user', 'admin']),
  email: z.optional(z.nullable(z.string())),
  phone: z.optional(z.nullable(z.string())),
  nickname: z.optional(z.string()),
  avatar_url: z.optional(z.string()),
  avatar_key: z.optional(z.string()),
  used_capacity: z.optional(z.number()),
  total_capacity: z.optional(z.number()),
});

export const SiteConfigsSchema = z.looseObject({
  installed: z.boolean(),
  site: z.optional(z.looseObject({})),
  appearance: z.optional(
    z.looseObject({
      admin_style: z.optional(z.enum(['comfortable', 'compact'])),
      default_color_mode: z.optional(z.enum(['light', 'dark', 'system'])),
      footer_text: z.optional(z.string()),
    }),
  ),
  theme: z.optional(z.looseObject({})),
  auth: z.optional(z.looseObject({})),
  oauth_providers: z.optional(
    z.array(
      z.looseObject({
        id: Str,
        name: Str,
        provider: Str,
        icon_url: z.optional(z.string()),
      }),
    ),
  ),
  user: z.optional(z.nullable(CurrentUserSchema)),
}) as z.ZodMiniType<SiteConfigs>;
