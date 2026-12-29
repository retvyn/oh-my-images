-- Oh-My-Images Migration 0016: Lsky Pro+ 3.1.0 Benchmark Capabilities
-- Covers: 4-band MIH pHash + blocked_hashes, keep_original, visual metadata (dominant colors, RGB histogram, GPS, taken_at),
-- China AIGC metadata preservation, Recycle Bin, revision tracking, guest deletion tokens,
-- block-based page_layouts + revisions + site_assets, named image_presets,
-- storage_domains + group_domains + cdn_refreshes + storage_migrations + photo_file_changes + image_placeholders,
-- tus_uploads, user sliding-window multi-volume exports, RBAC admin_roles, TOTP + recovery + Passkeys + login_logs + deletion cooling-off,
-- admin impersonations, versioned agreements + acceptances, db_backups,
-- commercialization (group tiers, promo prices, trials, targeted coupons, scheduled downgrades, redeem codes, referrals, traffic grants),
-- smart albums, admin_saved_views, user_preferences, ai_task_meta, ai_chat_plans, user_webhooks, notification_templates,
-- daily_metrics_snapshots, and migration_imports.

-- 1. file_blobs: 4-band MIH pHash, keep_original, visual & EXIF metadata
ALTER TABLE file_blobs
    ADD COLUMN IF NOT EXISTS phash_band_0        SMALLINT,
    ADD COLUMN IF NOT EXISTS phash_band_1        SMALLINT,
    ADD COLUMN IF NOT EXISTS phash_band_2        SMALLINT,
    ADD COLUMN IF NOT EXISTS phash_band_3        SMALLINT,
    ADD COLUMN IF NOT EXISTS original_object_key TEXT         NOT NULL DEFAULT '',
    ADD COLUMN IF NOT EXISTS original_size_bytes BIGINT       NOT NULL DEFAULT 0,
    ADD COLUMN IF NOT EXISTS original_mime_type  VARCHAR(128) NOT NULL DEFAULT '',
    ADD COLUMN IF NOT EXISTS dominant_colors     JSONB        NOT NULL DEFAULT '[]'::jsonb,
    ADD COLUMN IF NOT EXISTS rgb_histogram       JSONB,
    ADD COLUMN IF NOT EXISTS has_gps             BOOLEAN      NOT NULL DEFAULT false,
    ADD COLUMN IF NOT EXISTS taken_at            TIMESTAMPTZ;

UPDATE file_blobs
SET phash_band_0 = (((phash >> 48) & 65535) - 32768)::smallint,
    phash_band_1 = (((phash >> 32) & 65535) - 32768)::smallint,
    phash_band_2 = (((phash >> 16) & 65535) - 32768)::smallint,
    phash_band_3 = ((phash & 65535) - 32768)::smallint
WHERE phash IS NOT NULL AND phash_band_0 IS NULL;

CREATE INDEX IF NOT EXISTS idx_blobs_phash_b0 ON file_blobs(phash_band_0) WHERE phash_band_0 IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_blobs_phash_b1 ON file_blobs(phash_band_1) WHERE phash_band_1 IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_blobs_phash_b2 ON file_blobs(phash_band_2) WHERE phash_band_2 IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_blobs_phash_b3 ON file_blobs(phash_band_3) WHERE phash_band_3 IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_blobs_taken_at ON file_blobs(taken_at DESC) WHERE taken_at IS NOT NULL;

-- 2. photo_routes: revision, recycle bin (deleted_at/purge_after), OCR full-text
ALTER TABLE photo_routes
    ADD COLUMN IF NOT EXISTS revision    INT         NOT NULL DEFAULT 1,
    ADD COLUMN IF NOT EXISTS deleted_at  TIMESTAMPTZ,
    ADD COLUMN IF NOT EXISTS purge_after TIMESTAMPTZ,
    ADD COLUMN IF NOT EXISTS ocr_text    TEXT        NOT NULL DEFAULT '';

CREATE INDEX IF NOT EXISTS idx_photos_trash_user ON photo_routes(user_id, deleted_at DESC)
    WHERE is_deleted = true AND deleted_at IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_photos_purge_after ON photo_routes(purge_after)
    WHERE is_deleted = true AND deleted_at IS NOT NULL AND purge_after IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_photos_ocr_fts ON photo_routes
    USING gin (to_tsvector('simple', ocr_text)) WHERE ocr_text <> '';

-- 3. Blocked perceptual hashes (4-band MIH blacklist)
CREATE TABLE IF NOT EXISTS blocked_hashes (
    id              UUID        PRIMARY KEY DEFAULT uuidv7(),
    phash           BIGINT      NOT NULL UNIQUE,
    band_0          SMALLINT    NOT NULL,
    band_1          SMALLINT    NOT NULL,
    band_2          SMALLINT    NOT NULL,
    band_3          SMALLINT    NOT NULL,
    source_photo_id UUID,
    reason          TEXT        NOT NULL DEFAULT '',
    created_by      UUID        REFERENCES users(id) ON DELETE SET NULL,
    created_at      TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX IF NOT EXISTS idx_blocked_hashes_b0 ON blocked_hashes(band_0);
CREATE INDEX IF NOT EXISTS idx_blocked_hashes_b1 ON blocked_hashes(band_1);
CREATE INDEX IF NOT EXISTS idx_blocked_hashes_b2 ON blocked_hashes(band_2);
CREATE INDEX IF NOT EXISTS idx_blocked_hashes_b3 ON blocked_hashes(band_3);

-- 4. Guest upload self-deletion tokens
CREATE TABLE IF NOT EXISTS guest_deletion_tokens (
    token_hash  CHAR(64)    PRIMARY KEY,
    photo_id    UUID        NOT NULL REFERENCES photo_routes(id) ON DELETE CASCADE,
    expires_at  TIMESTAMPTZ,
    consumed_at TIMESTAMPTZ,
    created_at  TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX IF NOT EXISTS idx_guest_del_photo ON guest_deletion_tokens(photo_id);

-- 5. Block-based Page Layouts, Revisions & Site Assets
CREATE TABLE IF NOT EXISTS page_layouts (
    id                UUID         PRIMARY KEY DEFAULT uuidv7(),
    slug              VARCHAR(64)  NOT NULL UNIQUE,
    page_kind         VARCHAR(32)  NOT NULL DEFAULT 'home' CHECK (page_kind IN ('home','pricing','custom')),
    title             VARCHAR(200) NOT NULL DEFAULT '',
    seo_title         VARCHAR(200) NOT NULL DEFAULT '',
    seo_description   TEXT         NOT NULL DEFAULT '',
    seo_keywords      TEXT         NOT NULL DEFAULT '',
    og_image          TEXT         NOT NULL DEFAULT '',
    draft_blocks      JSONB        NOT NULL DEFAULT '[]'::jsonb,
    published_blocks  JSONB        NOT NULL DEFAULT '[]'::jsonb,
    draft_version     INT          NOT NULL DEFAULT 1,
    published_version INT          NOT NULL DEFAULT 0,
    theme_tokens      JSONB        NOT NULL DEFAULT '{}'::jsonb,
    updated_at        TIMESTAMPTZ  NOT NULL DEFAULT now(),
    published_at      TIMESTAMPTZ
);

CREATE TABLE IF NOT EXISTS page_layout_revisions (
    id           UUID        PRIMARY KEY DEFAULT uuidv7(),
    layout_id    UUID        NOT NULL REFERENCES page_layouts(id) ON DELETE CASCADE,
    version      INT         NOT NULL,
    blocks       JSONB       NOT NULL DEFAULT '[]'::jsonb,
    theme_tokens JSONB       NOT NULL DEFAULT '{}'::jsonb,
    note         TEXT        NOT NULL DEFAULT '',
    created_by   UUID        REFERENCES users(id) ON DELETE SET NULL,
    created_at   TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (layout_id, version)
);
CREATE INDEX IF NOT EXISTS idx_page_revisions_layout ON page_layout_revisions(layout_id, version DESC);

CREATE TABLE IF NOT EXISTS site_assets (
    id         UUID         PRIMARY KEY DEFAULT uuidv7(),
    name       VARCHAR(200) NOT NULL,
    category   VARCHAR(32)  NOT NULL DEFAULT 'image' CHECK (category IN ('logo','background','video','font','icon','image')),
    sha256     CHAR(64)     NOT NULL,
    storage_id UUID         REFERENCES storages(id) ON DELETE SET NULL,
    object_key TEXT         NOT NULL,
    mime_type  VARCHAR(128) NOT NULL,
    size_bytes BIGINT       NOT NULL DEFAULT 0 CHECK (size_bytes >= 0),
    width      INT          NOT NULL DEFAULT 0,
    height     INT          NOT NULL DEFAULT 0,
    url        TEXT         NOT NULL DEFAULT '',
    created_by UUID         REFERENCES users(id) ON DELETE SET NULL,
    created_at TIMESTAMPTZ  NOT NULL DEFAULT now()
);
CREATE INDEX IF NOT EXISTS idx_site_assets_sha256 ON site_assets(sha256);
CREATE INDEX IF NOT EXISTS idx_site_assets_cat ON site_assets(category, created_at DESC);

-- 6. Named Image Presets
CREATE TABLE IF NOT EXISTS image_presets (
    id         UUID         PRIMARY KEY DEFAULT uuidv7(),
    slug       VARCHAR(64)  NOT NULL UNIQUE,
    name       VARCHAR(100) NOT NULL,
    options    JSONB        NOT NULL DEFAULT '{}'::jsonb,
    revision   INT          NOT NULL DEFAULT 1,
    is_enabled BOOLEAN      NOT NULL DEFAULT true,
    created_at TIMESTAMPTZ  NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ  NOT NULL DEFAULT now()
);

-- 7. Multi-domain Delivery, CDN Refreshes, Storage Migrations, File Changes & Placeholders
CREATE TABLE IF NOT EXISTS storage_domains (
    id                   UUID         PRIMARY KEY DEFAULT uuidv7(),
    storage_id           UUID         NOT NULL REFERENCES storages(id) ON DELETE CASCADE,
    domain               VARCHAR(255) NOT NULL,
    access_mode          VARCHAR(16)  NOT NULL DEFAULT 'proxy' CHECK (access_mode IN ('proxy','signed','direct')),
    is_default           BOOLEAN      NOT NULL DEFAULT false,
    is_enabled           BOOLEAN      NOT NULL DEFAULT true,
    cdn_provider         VARCHAR(32)  NOT NULL DEFAULT '',
    cdn_config_encrypted BYTEA,
    created_at           TIMESTAMPTZ  NOT NULL DEFAULT now(),
    updated_at           TIMESTAMPTZ  NOT NULL DEFAULT now(),
    UNIQUE (storage_id, domain)
);
CREATE INDEX IF NOT EXISTS idx_storage_domains_storage ON storage_domains(storage_id, is_enabled);

CREATE TABLE IF NOT EXISTS group_domains (
    group_id  UUID NOT NULL REFERENCES groups(id) ON DELETE CASCADE,
    domain_id UUID NOT NULL REFERENCES storage_domains(id) ON DELETE CASCADE,
    PRIMARY KEY (group_id, domain_id)
);

CREATE TABLE IF NOT EXISTS cdn_refreshes (
    id            UUID        PRIMARY KEY DEFAULT uuidv7(),
    domain_id     UUID        REFERENCES storage_domains(id) ON DELETE SET NULL,
    provider      VARCHAR(32) NOT NULL,
    urls          JSONB       NOT NULL DEFAULT '[]'::jsonb,
    status        VARCHAR(16) NOT NULL DEFAULT 'pending' CHECK (status IN ('pending','running','completed','failed')),
    attempts      SMALLINT    NOT NULL DEFAULT 0,
    max_attempts  SMALLINT    NOT NULL DEFAULT 5,
    next_retry_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    last_error    TEXT        NOT NULL DEFAULT '',
    completed_at  TIMESTAMPTZ,
    created_at    TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX IF NOT EXISTS idx_cdn_refreshes_pending ON cdn_refreshes(status, next_retry_at);

CREATE TABLE IF NOT EXISTS storage_migrations (
    id                UUID        PRIMARY KEY DEFAULT uuidv7(),
    source_storage_id UUID        NOT NULL REFERENCES storages(id) ON DELETE RESTRICT,
    target_storage_id UUID        NOT NULL REFERENCES storages(id) ON DELETE RESTRICT,
    filter            JSONB       NOT NULL DEFAULT '{}'::jsonb,
    status            VARCHAR(16) NOT NULL DEFAULT 'pending' CHECK (status IN ('pending','running','paused','completed','failed','cancelled')),
    total_blobs       INT         NOT NULL DEFAULT 0,
    migrated_blobs    INT         NOT NULL DEFAULT 0,
    failed_blobs      INT         NOT NULL DEFAULT 0,
    delete_source     BOOLEAN     NOT NULL DEFAULT false,
    last_blob_id      UUID,
    error_msg         TEXT        NOT NULL DEFAULT '',
    created_by        UUID        REFERENCES users(id) ON DELETE SET NULL,
    created_at        TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at        TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS photo_file_changes (
    id             UUID        PRIMARY KEY DEFAULT uuidv7(),
    blob_id        UUID        NOT NULL REFERENCES file_blobs(id) ON DELETE CASCADE,
    migration_id   UUID        REFERENCES storage_migrations(id) ON DELETE SET NULL,
    op_type        VARCHAR(24) NOT NULL CHECK (op_type IN ('migration','replacement','rehandle')),
    old_storage_id UUID,
    old_object_key TEXT        NOT NULL DEFAULT '',
    new_storage_id UUID,
    new_object_key TEXT        NOT NULL DEFAULT '',
    state          VARCHAR(16) NOT NULL DEFAULT 'staged' CHECK (state IN ('staged','committed','cleaned','rolled_back')),
    created_at     TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at     TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX IF NOT EXISTS idx_photo_file_changes_state ON photo_file_changes(state, created_at);

CREATE TABLE IF NOT EXISTS image_placeholders (
    kind       VARCHAR(32)  PRIMARY KEY CHECK (kind IN ('blocked','hotlink','quota_exceeded','not_found')),
    mime_type  VARCHAR(128) NOT NULL,
    data       BYTEA        NOT NULL,
    asset_url  TEXT         NOT NULL DEFAULT '',
    updated_at TIMESTAMPTZ  NOT NULL DEFAULT now()
);

-- 8. tus Resumable Uploads & User Self-Service Sliding-Window Multi-Volume Exports
CREATE TABLE IF NOT EXISTS tus_uploads (
    id            UUID        PRIMARY KEY DEFAULT uuidv7(),
    user_id       UUID        REFERENCES users(id) ON DELETE CASCADE,
    storage_id    UUID        REFERENCES storages(id) ON DELETE SET NULL,
    upload_length BIGINT      NOT NULL CHECK (upload_length >= 0),
    upload_offset BIGINT      NOT NULL DEFAULT 0 CHECK (upload_offset >= 0 AND upload_offset <= upload_length),
    metadata      JSONB       NOT NULL DEFAULT '{}'::jsonb,
    temp_path     TEXT        NOT NULL,
    status        VARCHAR(16) NOT NULL DEFAULT 'active' CHECK (status IN ('active','finalizing','completed','expired','cancelled','failed')),
    expires_at    TIMESTAMPTZ NOT NULL,
    created_at    TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at    TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX IF NOT EXISTS idx_tus_uploads_exp ON tus_uploads(status, expires_at);

CREATE TABLE IF NOT EXISTS user_export_jobs (
    id                  UUID        PRIMARY KEY DEFAULT uuidv7(),
    user_id             UUID        NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    status              VARCHAR(16) NOT NULL DEFAULT 'pending' CHECK (status IN ('pending','running','waiting_download','completed','aborted','failed')),
    total_photos        INT         NOT NULL DEFAULT 0,
    total_volumes       INT         NOT NULL DEFAULT 0,
    current_volume      INT         NOT NULL DEFAULT 0,
    undownloaded_streak SMALLINT    NOT NULL DEFAULT 0,
    max_volume_bytes    BIGINT      NOT NULL DEFAULT 2147483648,
    max_volume_photos   INT         NOT NULL DEFAULT 10000,
    error_msg           TEXT        NOT NULL DEFAULT '',
    created_at          TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at          TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX IF NOT EXISTS idx_user_export_jobs_user ON user_export_jobs(user_id, created_at DESC);

CREATE TABLE IF NOT EXISTS user_export_volumes (
    id              UUID        PRIMARY KEY DEFAULT uuidv7(),
    job_id          UUID        NOT NULL REFERENCES user_export_jobs(id) ON DELETE CASCADE,
    volume_index    INT         NOT NULL,
    status          VARCHAR(16) NOT NULL DEFAULT 'pending' CHECK (status IN ('pending','building','ready','downloaded','expired','stale')),
    photo_ids       JSONB       NOT NULL DEFAULT '[]'::jsonb,
    photo_revisions JSONB       NOT NULL DEFAULT '{}'::jsonb,
    file_path       TEXT        NOT NULL DEFAULT '',
    size_bytes      BIGINT      NOT NULL DEFAULT 0,
    downloaded_at   TIMESTAMPTZ,
    expires_at      TIMESTAMPTZ,
    created_at      TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (job_id, volume_index)
);

-- 9. Fine-Grained Admin RBAC, TOTP, Recovery Codes, Passkeys, Login Logs, Self-Deletion, Impersonation, Agreements, AIGC, Backups
CREATE TABLE IF NOT EXISTS admin_roles (
    id          UUID         PRIMARY KEY DEFAULT uuidv7(),
    name        VARCHAR(100) NOT NULL UNIQUE,
    description TEXT         NOT NULL DEFAULT '',
    permissions JSONB        NOT NULL DEFAULT '[]'::jsonb,
    is_system   BOOLEAN      NOT NULL DEFAULT false,
    created_at  TIMESTAMPTZ  NOT NULL DEFAULT now(),
    updated_at  TIMESTAMPTZ  NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS user_admin_roles (
    user_id UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    role_id UUID NOT NULL REFERENCES admin_roles(id) ON DELETE CASCADE,
    PRIMARY KEY (user_id, role_id)
);

CREATE TABLE IF NOT EXISTS user_totp (
    user_id          UUID        PRIMARY KEY REFERENCES users(id) ON DELETE CASCADE,
    secret_encrypted BYTEA       NOT NULL,
    enabled          BOOLEAN     NOT NULL DEFAULT false,
    verified_at      TIMESTAMPTZ,
    created_at       TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS user_recovery_codes (
    id         UUID        PRIMARY KEY DEFAULT uuidv7(),
    user_id    UUID        NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    code_hash  CHAR(64)    NOT NULL,
    used_at    TIMESTAMPTZ,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX IF NOT EXISTS idx_recovery_codes_user ON user_recovery_codes(user_id) WHERE used_at IS NULL;

CREATE TABLE IF NOT EXISTS user_passkeys (
    id              UUID         PRIMARY KEY DEFAULT uuidv7(),
    user_id         UUID         NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    credential_id   TEXT         NOT NULL UNIQUE,
    name            VARCHAR(100) NOT NULL DEFAULT 'Passkey',
    public_key_cose BYTEA        NOT NULL,
    sign_count      BIGINT       NOT NULL DEFAULT 0,
    transports      JSONB        NOT NULL DEFAULT '[]'::jsonb,
    last_used_at    TIMESTAMPTZ,
    created_at      TIMESTAMPTZ  NOT NULL DEFAULT now()
);
CREATE INDEX IF NOT EXISTS idx_user_passkeys_user ON user_passkeys(user_id);

CREATE TABLE IF NOT EXISTS user_login_logs (
    id         UUID        PRIMARY KEY DEFAULT uuidv7(),
    user_id    UUID        NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    ip         INET,
    user_agent TEXT        NOT NULL DEFAULT '',
    method     VARCHAR(32) NOT NULL DEFAULT 'password',
    succeeded  BOOLEAN     NOT NULL DEFAULT true,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX IF NOT EXISTS idx_user_login_logs_user ON user_login_logs(user_id, created_at DESC);

CREATE TABLE IF NOT EXISTS account_deletion_requests (
    user_id       UUID        PRIMARY KEY REFERENCES users(id) ON DELETE CASCADE,
    reason        TEXT        NOT NULL DEFAULT '',
    requested_at  TIMESTAMPTZ NOT NULL DEFAULT now(),
    execute_after TIMESTAMPTZ NOT NULL,
    cancelled_at  TIMESTAMPTZ
);

CREATE TABLE IF NOT EXISTS impersonations (
    id                     UUID        PRIMARY KEY DEFAULT uuidv7(),
    admin_user_id          UUID        NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    target_user_id         UUID        NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    token_hash             CHAR(64)    NOT NULL UNIQUE,
    reason                 TEXT        NOT NULL,
    target_session_version BIGINT      NOT NULL,
    expires_at             TIMESTAMPTZ NOT NULL,
    ended_at               TIMESTAMPTZ,
    created_at             TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX IF NOT EXISTS idx_impersonations_active ON impersonations(target_user_id, expires_at) WHERE ended_at IS NULL;

CREATE TABLE IF NOT EXISTS agreements (
    id           UUID         PRIMARY KEY DEFAULT uuidv7(),
    kind         VARCHAR(32)  NOT NULL CHECK (kind IN ('terms','privacy','cookie','upload_policy')),
    version      VARCHAR(32)  NOT NULL,
    title        VARCHAR(200) NOT NULL,
    content      TEXT         NOT NULL,
    is_active    BOOLEAN      NOT NULL DEFAULT true,
    published_at TIMESTAMPTZ  NOT NULL DEFAULT now(),
    UNIQUE (kind, version)
);

CREATE TABLE IF NOT EXISTS agreement_acceptances (
    id           UUID        PRIMARY KEY DEFAULT uuidv7(),
    user_id      UUID        NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    agreement_id UUID        NOT NULL REFERENCES agreements(id) ON DELETE CASCADE,
    ip           INET,
    accepted_at  TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (user_id, agreement_id)
);

CREATE TABLE IF NOT EXISTS photo_aigc_metadata (
    photo_id         UUID         PRIMARY KEY REFERENCES photo_routes(id) ON DELETE CASCADE,
    label            VARCHAR(64)  NOT NULL DEFAULT '',
    content_producer VARCHAR(255) NOT NULL DEFAULT '',
    produce_id       VARCHAR(255) NOT NULL DEFAULT '',
    raw_metadata     JSONB        NOT NULL DEFAULT '{}'::jsonb,
    created_at       TIMESTAMPTZ  NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS db_backups (
    id           UUID        PRIMARY KEY DEFAULT uuidv7(),
    storage_id   UUID        REFERENCES storages(id) ON DELETE SET NULL,
    object_key   TEXT        NOT NULL DEFAULT '',
    size_bytes   BIGINT      NOT NULL DEFAULT 0,
    status       VARCHAR(16) NOT NULL DEFAULT 'pending' CHECK (status IN ('pending','running','completed','failed')),
    error_msg    TEXT        NOT NULL DEFAULT '',
    created_at   TIMESTAMPTZ NOT NULL DEFAULT now(),
    completed_at TIMESTAMPTZ
);

-- 10. Commercialization 3D Quotas, Tiers, Promo, Trials, Targeted Coupons, Redeem Codes, Referrals, Traffic Packs
ALTER TABLE groups
    ADD COLUMN IF NOT EXISTS tier INT NOT NULL DEFAULT 0;

ALTER TABLE plan_prices
    ADD COLUMN IF NOT EXISTS promo_price_cents BIGINT,
    ADD COLUMN IF NOT EXISTS promo_starts_at   TIMESTAMPTZ,
    ADD COLUMN IF NOT EXISTS promo_ends_at     TIMESTAMPTZ,
    ADD COLUMN IF NOT EXISTS trial_days        INT NOT NULL DEFAULT 0;

ALTER TABLE coupons
    ADD COLUMN IF NOT EXISTS target_user_ids JSONB NOT NULL DEFAULT '[]'::jsonb;

CREATE TABLE IF NOT EXISTS scheduled_downgrades (
    id              UUID        PRIMARY KEY DEFAULT uuidv7(),
    user_id         UUID        NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    target_group_id UUID        NOT NULL REFERENCES groups(id) ON DELETE CASCADE,
    effective_at    TIMESTAMPTZ NOT NULL,
    status          VARCHAR(16) NOT NULL DEFAULT 'pending' CHECK (status IN ('pending','applied','cancelled')),
    created_at      TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX IF NOT EXISTS idx_sched_downgrades_due ON scheduled_downgrades(status, effective_at);

CREATE TABLE IF NOT EXISTS redeem_codes (
    id             UUID        PRIMARY KEY DEFAULT uuidv7(),
    code           VARCHAR(64) NOT NULL UNIQUE,
    reward_type    VARCHAR(24) NOT NULL CHECK (reward_type IN ('group','capacity','traffic')),
    group_id       UUID        REFERENCES groups(id) ON DELETE SET NULL,
    duration_days  INT,
    capacity_bytes BIGINT      NOT NULL DEFAULT 0,
    traffic_bytes  BIGINT      NOT NULL DEFAULT 0,
    max_uses       INT         NOT NULL DEFAULT 1 CHECK (max_uses > 0),
    used_count     INT         NOT NULL DEFAULT 0 CHECK (used_count >= 0 AND used_count <= max_uses),
    expires_at     TIMESTAMPTZ,
    is_enabled     BOOLEAN     NOT NULL DEFAULT true,
    created_at     TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS redeem_code_uses (
    id          UUID        PRIMARY KEY DEFAULT uuidv7(),
    code_id     UUID        NOT NULL REFERENCES redeem_codes(id) ON DELETE CASCADE,
    user_id     UUID        NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    redeemed_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (code_id, user_id)
);

CREATE TABLE IF NOT EXISTS referral_codes (
    user_id    UUID        PRIMARY KEY REFERENCES users(id) ON DELETE CASCADE,
    code       VARCHAR(32) NOT NULL UNIQUE,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS referral_rewards (
    id                    UUID        PRIMARY KEY DEFAULT uuidv7(),
    inviter_id            UUID        NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    invitee_id            UUID        NOT NULL UNIQUE REFERENCES users(id) ON DELETE CASCADE,
    status                VARCHAR(16) NOT NULL DEFAULT 'pending' CHECK (status IN ('pending','granted','revoked')),
    reward_capacity_bytes BIGINT      NOT NULL DEFAULT 0,
    reward_days           INT         NOT NULL DEFAULT 0,
    grant_capacity_id     UUID,
    mature_at             TIMESTAMPTZ NOT NULL,
    granted_at            TIMESTAMPTZ,
    revoked_at            TIMESTAMPTZ,
    created_at            TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX IF NOT EXISTS idx_referral_rewards_mature ON referral_rewards(status, mature_at);

CREATE TABLE IF NOT EXISTS user_traffic_grants (
    id              UUID        PRIMARY KEY DEFAULT uuidv7(),
    user_id         UUID        NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    traffic_bytes   BIGINT      NOT NULL CHECK (traffic_bytes > 0),
    source_order_id UUID,
    started_at      TIMESTAMPTZ NOT NULL DEFAULT now(),
    expired_at      TIMESTAMPTZ,
    created_at      TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX IF NOT EXISTS idx_user_traffic_grants_user ON user_traffic_grants(user_id, expired_at);

-- 11. Smart Albums, Admin Saved Views, User Preferences, AI Meta/Chat Plans, Webhooks, Notification Templates, Metrics Snapshots, Migration Importer
ALTER TABLE albums
    ADD COLUMN IF NOT EXISTS is_smart    BOOLEAN NOT NULL DEFAULT false,
    ADD COLUMN IF NOT EXISTS smart_rules JSONB;

CREATE TABLE IF NOT EXISTS admin_saved_views (
    id            UUID         PRIMARY KEY DEFAULT uuidv7(),
    admin_user_id UUID         NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    resource      VARCHAR(32)  NOT NULL,
    name          VARCHAR(100) NOT NULL,
    filters       JSONB        NOT NULL DEFAULT '{}'::jsonb,
    created_at    TIMESTAMPTZ  NOT NULL DEFAULT now()
);
CREATE INDEX IF NOT EXISTS idx_admin_saved_views_owner ON admin_saved_views(admin_user_id, resource);

CREATE TABLE IF NOT EXISTS user_preferences (
    user_id               UUID        PRIMARY KEY REFERENCES users(id) ON DELETE CASCADE,
    default_storage_id    UUID        REFERENCES storages(id) ON DELETE SET NULL,
    default_album_id      UUID        REFERENCES albums(id) ON DELETE SET NULL,
    default_visibility    VARCHAR(16) NOT NULL DEFAULT 'public',
    duplicate_strategy    VARCHAR(16) NOT NULL DEFAULT 'ask',
    auto_copy_format      VARCHAR(32) NOT NULL DEFAULT 'url',
    auto_ai_on_upload     BOOLEAN     NOT NULL DEFAULT false,
    copy_templates        JSONB       NOT NULL DEFAULT '[]'::jsonb,
    notification_channels JSONB       NOT NULL DEFAULT '{}'::jsonb,
    updated_at            TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- Sidecar metadata for ai_tasks_hot (avoids mutating partitioned table columns / DuckLake schemas)
CREATE TABLE IF NOT EXISTS ai_task_meta (
    task_id           UUID        PRIMARY KEY,
    photo_id          UUID        NOT NULL,
    photo_revision    INT         NOT NULL DEFAULT 1,
    suggestion_status VARCHAR(16) NOT NULL DEFAULT 'pending' CHECK (suggestion_status IN ('pending','accepted','dismissed','stale')),
    updated_at        TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX IF NOT EXISTS idx_ai_task_meta_photo ON ai_task_meta(photo_id, photo_revision);

-- Expand ai_tasks_hot CHECK constraints safely for new task types and stale status
DO $$
DECLARE
    c_name TEXT;
BEGIN
    FOR c_name IN
        SELECT conname FROM pg_constraint
        WHERE conrelid = 'ai_tasks_hot'::regclass
          AND contype = 'c'
          AND (pg_get_constraintdef(oid) LIKE '%task_type%' OR pg_get_constraintdef(oid) LIKE '%status%')
    LOOP
        EXECUTE format('ALTER TABLE ai_tasks_hot DROP CONSTRAINT IF EXISTS %I', c_name);
    END LOOP;
    ALTER TABLE ai_tasks_hot
        ADD CONSTRAINT chk_ai_tasks_hot_task_type CHECK (task_type IN ('tags','description','enhance','ocr','remove_bg','filename'));
    ALTER TABLE ai_tasks_hot
        ADD CONSTRAINT chk_ai_tasks_hot_status CHECK (status IN ('pending','running','completed','failed','stale'));
END $$;

CREATE TABLE IF NOT EXISTS ai_chat_plans (
    id                 UUID        PRIMARY KEY DEFAULT uuidv7(),
    user_id            UUID        NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    creator_token_hash CHAR(64)    NOT NULL,
    prompt             TEXT        NOT NULL,
    plan_summary       TEXT        NOT NULL,
    actions            JSONB       NOT NULL DEFAULT '[]'::jsonb,
    status             VARCHAR(16) NOT NULL DEFAULT 'pending' CHECK (status IN ('pending','confirmed','cancelled','expired')),
    expires_at         TIMESTAMPTZ NOT NULL,
    confirmed_at       TIMESTAMPTZ,
    result             JSONB,
    created_at         TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX IF NOT EXISTS idx_ai_chat_plans_user ON ai_chat_plans(user_id, created_at DESC);

CREATE TABLE IF NOT EXISTS user_webhooks (
    id               UUID         PRIMARY KEY DEFAULT uuidv7(),
    user_id          UUID         NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    name             VARCHAR(100) NOT NULL,
    url              TEXT         NOT NULL,
    secret_encrypted BYTEA        NOT NULL,
    events           JSONB        NOT NULL DEFAULT '[]'::jsonb,
    is_enabled       BOOLEAN      NOT NULL DEFAULT true,
    created_at       TIMESTAMPTZ  NOT NULL DEFAULT now(),
    updated_at       TIMESTAMPTZ  NOT NULL DEFAULT now()
);
CREATE INDEX IF NOT EXISTS idx_user_webhooks_user ON user_webhooks(user_id, is_enabled);

CREATE TABLE IF NOT EXISTS user_webhook_deliveries (
    id              UUID        PRIMARY KEY DEFAULT uuidv7(),
    webhook_id      UUID        NOT NULL REFERENCES user_webhooks(id) ON DELETE CASCADE,
    event           VARCHAR(64) NOT NULL,
    payload         JSONB       NOT NULL DEFAULT '{}'::jsonb,
    response_status INT,
    response_body   TEXT        NOT NULL DEFAULT '',
    duration_ms     INT         NOT NULL DEFAULT 0,
    succeeded       BOOLEAN     NOT NULL DEFAULT false,
    created_at      TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX IF NOT EXISTS idx_user_webhook_deliveries_hook ON user_webhook_deliveries(webhook_id, created_at DESC);

CREATE TABLE IF NOT EXISTS notification_templates (
    code           VARCHAR(64)  PRIMARY KEY,
    name           VARCHAR(100) NOT NULL,
    title_template TEXT         NOT NULL,
    body_template  TEXT         NOT NULL,
    channels       JSONB        NOT NULL DEFAULT '["in_app"]'::jsonb,
    is_enabled     BOOLEAN      NOT NULL DEFAULT true,
    updated_at     TIMESTAMPTZ  NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS daily_metrics_snapshots (
    metric_date   DATE        NOT NULL,
    timezone      VARCHAR(64) NOT NULL,
    uploads       BIGINT      NOT NULL DEFAULT 0,
    requests      BIGINT      NOT NULL DEFAULT 0,
    bytes_in      BIGINT      NOT NULL DEFAULT 0,
    bytes_out     BIGINT      NOT NULL DEFAULT 0,
    revenue_cents BIGINT      NOT NULL DEFAULT 0,
    new_users     BIGINT      NOT NULL DEFAULT 0,
    computed_at   TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (metric_date, timezone)
);

CREATE TABLE IF NOT EXISTS migration_imports (
    id             UUID        PRIMARY KEY DEFAULT uuidv7(),
    admin_user_id  UUID        NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    source_type    VARCHAR(32) NOT NULL CHECK (source_type IN ('lsky2','chevereto','easyimage')),
    status         VARCHAR(16) NOT NULL DEFAULT 'pending' CHECK (status IN ('pending','running','completed','failed')),
    total_items    INT         NOT NULL DEFAULT 0,
    imported_items INT         NOT NULL DEFAULT 0,
    failed_items   INT         NOT NULL DEFAULT 0,
    config         JSONB       NOT NULL DEFAULT '{}'::jsonb,
    error_log      JSONB       NOT NULL DEFAULT '[]'::jsonb,
    created_at     TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at     TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- Seed system admin roles
INSERT INTO admin_roles (name, description, permissions, is_system) VALUES
    ('super_admin', 'Full unrestricted administration access', '["*"]'::jsonb, true),
    ('content_moderator', 'Content moderation, violations, reports, and blocked hashes', '["dashboard:read","photos:read","photos:write","photos:delete","albums:read","shares:read","violations:manage","reports:manage","blocked_hashes:manage"]'::jsonb, true),
    ('commerce_manager', 'Plans, coupons, redeem codes, orders, referrals, and tickets', '["dashboard:read","plans:manage","coupons:manage","orders:manage","referrals:manage","tickets:manage"]'::jsonb, true),
    ('ops_manager', 'Notices, pages, appearance editor, site assets, and notifications', '["dashboard:read","notices:manage","pages:manage","appearance:manage","assets:manage","feedbacks:manage"]'::jsonb, true)
ON CONFLICT (name) DO NOTHING;

-- Legacy upgrade safety: backfill pre-existing role='admin' users into super_admin when user_admin_roles is empty
INSERT INTO user_admin_roles (user_id, role_id)
SELECT u.id, r.id
FROM users u
CROSS JOIN admin_roles r
WHERE u.role = 'admin'
  AND r.name = 'super_admin'
  AND NOT EXISTS (SELECT 1 FROM user_admin_roles)
ON CONFLICT DO NOTHING;

-- Seed default notification templates
INSERT INTO notification_templates (code, name, title_template, body_template, channels, is_enabled) VALUES
    ('order_paid', 'Order Paid', 'Order {{trade_no}} confirmed', 'Your payment for {{plan_name}} has been confirmed.', '["in_app","email"]'::jsonb, true),
    ('violation_blocked', 'Content Blocked', 'Image moderation notice', 'Your image {{short_key}} was blocked: {{reason}}.', '["in_app"]'::jsonb, true),
    ('quota_warning', 'Quota Warning', 'Storage or traffic quota alert', 'Your usage has reached {{percent}}% of your quota.', '["in_app","email"]'::jsonb, true),
    ('migration_completed', 'Storage Migration Completed', 'Storage migration finished', 'Migrated {{migrated}} blobs successfully.', '["in_app"]'::jsonb, true),
    ('system_broadcast', 'System Broadcast', '{{title}}', '{{body}}', '["in_app"]'::jsonb, true)
ON CONFLICT (code) DO NOTHING;

-- Seed default block-based page layouts
INSERT INTO page_layouts (slug, page_kind, title, seo_title, seo_description, draft_blocks, published_blocks, draft_version, published_version) VALUES
    ('home', 'home', 'Home', 'Oh-My-Images', 'Fast, reliable cloud image hosting and visual archive.', '[]'::jsonb, '[]'::jsonb, 1, 1),
    ('pricing', 'pricing', 'Pricing', 'Plans & Pricing', 'Flexible storage and bandwidth plans.', '[]'::jsonb, '[]'::jsonb, 1, 1)
ON CONFLICT (slug) DO NOTHING;
