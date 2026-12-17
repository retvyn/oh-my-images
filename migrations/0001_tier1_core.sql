-- Oh-My-Images Migration 0001: Tier 1 Core Hot Tables (33 tables)
-- PostgreSQL 19 (requires >= 18.0 for native uuidv7())

-- 1. 用户与容量账本
CREATE TABLE IF NOT EXISTS users (
    id                UUID PRIMARY KEY DEFAULT uuidv7(),
    username          VARCHAR(64)  NOT NULL UNIQUE,
    email             VARCHAR(255) UNIQUE,
    phone             VARCHAR(32)  UNIQUE,
    password_hash     TEXT         NOT NULL,
    role              VARCHAR(16)  NOT NULL DEFAULT 'user' CHECK (role IN ('user', 'admin')),
    status            SMALLINT     NOT NULL DEFAULT 1, -- 1=正常, 0=冻结
    nickname          VARCHAR(64)  NOT NULL DEFAULT '',
    bio               TEXT         NOT NULL DEFAULT '',
    avatar_key        TEXT         NOT NULL DEFAULT '',
    background_key    TEXT         NOT NULL DEFAULT '',
    used_capacity     BIGINT       NOT NULL DEFAULT 0 CHECK (used_capacity >= 0),
    base_capacity     BIGINT       NOT NULL DEFAULT 5368709120, -- 初始容量(字节)
    email_verified_at TIMESTAMPTZ,
    phone_verified_at TIMESTAMPTZ,
    last_login_at     TIMESTAMPTZ,
    session_version   BIGINT       NOT NULL DEFAULT 1,
    created_at        TIMESTAMPTZ  NOT NULL DEFAULT now(),
    updated_at        TIMESTAMPTZ  NOT NULL DEFAULT now()
);

-- 2. 细粒度 API 令牌
CREATE TABLE IF NOT EXISTS personal_access_tokens (
    id           UUID PRIMARY KEY DEFAULT uuidv7(),
    user_id      UUID         NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    name         VARCHAR(100) NOT NULL,
    token_hash   CHAR(64)     NOT NULL UNIQUE, -- SHA-256 hex
    abilities    JSONB        NOT NULL DEFAULT '["*"]'::jsonb,
    last_used_at TIMESTAMPTZ,
    expires_at   TIMESTAMPTZ,
    created_at   TIMESTAMPTZ  NOT NULL DEFAULT now()
);
CREATE INDEX IF NOT EXISTS idx_pat_user ON personal_access_tokens(user_id);

-- 3. 角色组策略表
CREATE TABLE IF NOT EXISTS groups (
    id         UUID PRIMARY KEY DEFAULT uuidv7(),
    name       VARCHAR(100) NOT NULL UNIQUE,
    intro      TEXT         NOT NULL DEFAULT '',
    options    JSONB        NOT NULL DEFAULT '{}'::jsonb,
    is_default BOOLEAN      NOT NULL DEFAULT false,
    is_guest   BOOLEAN      NOT NULL DEFAULT false,
    created_at TIMESTAMPTZ  NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ  NOT NULL DEFAULT now()
);

-- 4. 储存驱动配置表（10 种储存）
CREATE TABLE IF NOT EXISTS storages (
    id                UUID PRIMARY KEY DEFAULT uuidv7(),
    name              VARCHAR(100) NOT NULL,
    intro             TEXT         NOT NULL DEFAULT '',
    prefix            VARCHAR(128) NOT NULL UNIQUE,
    provider          VARCHAR(32)  NOT NULL CHECK (provider IN (
                          'local','s3','oss','cos','qiniu','upyun','sftp','ftp','webdav','r2'
                      )),
    options_encrypted BYTEA        NOT NULL, -- AES-256-GCM 加密的 JSON 配置
    naming_rule       VARCHAR(255) NOT NULL DEFAULT '{Y}/{m}/{d}/{uniqid}.{ext}',
    enable_thumbnail  BOOLEAN      NOT NULL DEFAULT true,
    is_enabled        BOOLEAN      NOT NULL DEFAULT true,
    created_at        TIMESTAMPTZ  NOT NULL DEFAULT now(),
    updated_at        TIMESTAMPTZ  NOT NULL DEFAULT now()
);

-- 5. 统一功能驱动器表（8 大类）
CREATE TABLE IF NOT EXISTS drivers (
    id                UUID PRIMARY KEY DEFAULT uuidv7(),
    category          VARCHAR(32)  NOT NULL CHECK (category IN (
                          'handle','process','scan','ai','payment','mail','sms','oauth'
                      )),
    provider          VARCHAR(64)  NOT NULL,
    name              VARCHAR(100) NOT NULL,
    options_encrypted BYTEA        NOT NULL,
    is_enabled        BOOLEAN      NOT NULL DEFAULT true,
    is_default        BOOLEAN      NOT NULL DEFAULT false,
    created_at        TIMESTAMPTZ  NOT NULL DEFAULT now(),
    updated_at        TIMESTAMPTZ  NOT NULL DEFAULT now()
);
CREATE INDEX IF NOT EXISTS idx_drivers_cat_enabled ON drivers(category, is_enabled);

-- 6. 第三方登录身份绑定（严防跨驱动撞车与重复绑定）
CREATE TABLE IF NOT EXISTS oauth_identities (
    id           UUID PRIMARY KEY DEFAULT uuidv7(),
    user_id      UUID         NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    driver_id    UUID         NOT NULL REFERENCES drivers(id) ON DELETE CASCADE,
    provider_uid VARCHAR(255) NOT NULL, -- 允许 "0"
    profile      JSONB        NOT NULL DEFAULT '{}'::jsonb,
    created_at   TIMESTAMPTZ  NOT NULL DEFAULT now(),
    UNIQUE (driver_id, provider_uid)
);
CREATE INDEX IF NOT EXISTS idx_oauth_user ON oauth_identities(user_id);

-- 7. 邮箱/短信验证码防爆破账本
CREATE TABLE IF NOT EXISTS verify_codes (
    id           UUID PRIMARY KEY DEFAULT uuidv7(),
    target       VARCHAR(255) NOT NULL, -- 规范化后的邮箱或手机号
    event        VARCHAR(32)  NOT NULL, -- register | login | reset_password | bind
    code_hash    CHAR(64)     NOT NULL,
    attempts     SMALLINT     NOT NULL DEFAULT 0, -- >=5 立即失效
    last_sent_at TIMESTAMPTZ  NOT NULL DEFAULT now(),
    expires_at   TIMESTAMPTZ  NOT NULL,
    consumed_at  TIMESTAMPTZ,
    created_at   TIMESTAMPTZ  NOT NULL DEFAULT now()
);
CREATE INDEX IF NOT EXISTS idx_verify_codes_target_event ON verify_codes(target, event, created_at DESC);

-- 8~10. 角色组与储存/驱动器多对多绑定表
CREATE TABLE IF NOT EXISTS group_storages (
    group_id   UUID NOT NULL REFERENCES groups(id)   ON DELETE CASCADE,
    storage_id UUID NOT NULL REFERENCES storages(id) ON DELETE CASCADE,
    PRIMARY KEY (group_id, storage_id)
);

CREATE TABLE IF NOT EXISTS group_drivers (
    group_id  UUID        NOT NULL REFERENCES groups(id)  ON DELETE CASCADE,
    driver_id UUID        NOT NULL REFERENCES drivers(id) ON DELETE CASCADE,
    category  VARCHAR(32) NOT NULL,
    PRIMARY KEY (group_id, driver_id)
);

CREATE TABLE IF NOT EXISTS storage_drivers (
    storage_id UUID        NOT NULL REFERENCES storages(id) ON DELETE CASCADE,
    driver_id  UUID        NOT NULL REFERENCES drivers(id)  ON DELETE CASCADE,
    category   VARCHAR(32) NOT NULL,
    PRIMARY KEY (storage_id, driver_id)
);

-- 11~12. 用户订阅的角色组与附加容量包时间轴
CREATE TABLE IF NOT EXISTS user_groups (
    id              UUID PRIMARY KEY DEFAULT uuidv7(),
    user_id         UUID        NOT NULL REFERENCES users(id)  ON DELETE CASCADE,
    group_id        UUID        NOT NULL REFERENCES groups(id) ON DELETE RESTRICT,
    source_order_id UUID,
    started_at      TIMESTAMPTZ NOT NULL DEFAULT now(),
    expired_at      TIMESTAMPTZ, -- NULL 表示永久
    created_at      TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX IF NOT EXISTS idx_user_groups_lookup ON user_groups(user_id, group_id, expired_at);

CREATE TABLE IF NOT EXISTS user_capacities (
    id              UUID PRIMARY KEY DEFAULT uuidv7(),
    user_id         UUID        NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    capacity_bytes  BIGINT      NOT NULL CHECK (capacity_bytes > 0),
    source_order_id UUID,
    started_at      TIMESTAMPTZ NOT NULL DEFAULT now(),
    expired_at      TIMESTAMPTZ,
    created_at      TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX IF NOT EXISTS idx_user_capacities_lookup ON user_capacities(user_id, expired_at);

-- 13. 物理文件去重与引用计数账本（核心防误删表）
CREATE TABLE IF NOT EXISTS file_blobs (
    id         UUID PRIMARY KEY DEFAULT uuidv7(),
    storage_id UUID         NOT NULL REFERENCES storages(id) ON DELETE RESTRICT,
    sha256     CHAR(64)     NOT NULL,
    md5        CHAR(32)     NOT NULL,
    object_key TEXT         NOT NULL,
    thumb_key  TEXT         NOT NULL DEFAULT '',
    size_bytes BIGINT       NOT NULL CHECK (size_bytes >= 0),
    width      INT          NOT NULL DEFAULT 0,
    height     INT          NOT NULL DEFAULT 0,
    mime_type  VARCHAR(128) NOT NULL,
    ext        VARCHAR(16)  NOT NULL,
    thumbhash  BYTEA,       -- 28 字节 ThumbHash 丝滑模糊占位图（画廊列表零延迟直接随 Tier 1 返回）
    phash      BIGINT,      -- 64 位感知哈希（供相似图去重与违规特征检索）
    ref_count  INT          NOT NULL DEFAULT 1 CHECK (ref_count >= 0),
    status     VARCHAR(16)  NOT NULL DEFAULT 'active' CHECK (status IN ('active','quarantined','orphan')),
    created_at TIMESTAMPTZ  NOT NULL DEFAULT now(),
    UNIQUE (storage_id, sha256, object_key)
);
CREATE UNIQUE INDEX IF NOT EXISTS idx_blobs_storage_object_key ON file_blobs(storage_id, object_key);
CREATE INDEX IF NOT EXISTS idx_blobs_dedup  ON file_blobs(storage_id, sha256) WHERE status = 'active';
CREATE INDEX IF NOT EXISTS idx_blobs_phash  ON file_blobs(phash) WHERE phash IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_blobs_orphan ON file_blobs(status, created_at) WHERE ref_count = 0;

-- 14. 极简图片热路由表（~80B/行，保证所有年代图片外链访问 <1ms）
CREATE TABLE IF NOT EXISTS photo_routes (
    id           UUID PRIMARY KEY DEFAULT uuidv7(),
    short_key    VARCHAR(32) NOT NULL UNIQUE,
    blob_id      UUID        NOT NULL REFERENCES file_blobs(id) ON DELETE RESTRICT,
    user_id      UUID        REFERENCES users(id) ON DELETE SET NULL, -- NULL 表示游客上传
    group_id     UUID        NOT NULL REFERENCES groups(id) ON DELETE RESTRICT,
    visibility   VARCHAR(16) NOT NULL DEFAULT 'private' CHECK (visibility IN ('public','private')),
    scan_status  VARCHAR(16) NOT NULL DEFAULT 'passed'  CHECK (scan_status IN ('pending','passed','suspect','blocked')),
    detail_tier  VARCHAR(8)  NOT NULL DEFAULT 'hot'     CHECK (detail_tier IN ('hot','cold')),
    is_deleted   BOOLEAN     NOT NULL DEFAULT false,
    expires_at   TIMESTAMPTZ,
    created_at   TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX IF NOT EXISTS idx_photos_user_created ON photo_routes(user_id, created_at DESC) WHERE is_deleted = false;
CREATE INDEX IF NOT EXISTS idx_photos_explore      ON photo_routes(created_at DESC) WHERE visibility = 'public' AND scan_status = 'passed' AND is_deleted = false;
CREATE INDEX IF NOT EXISTS idx_photos_group_user   ON photo_routes(user_id, group_id) WHERE is_deleted = false;
CREATE INDEX IF NOT EXISTS idx_photos_expires      ON photo_routes(expires_at) WHERE expires_at IS NOT NULL AND is_deleted = false;

-- 15~21. 相册(含访问密码)、标签、分享与点赞
CREATE TABLE IF NOT EXISTS albums (
    id             UUID PRIMARY KEY DEFAULT uuidv7(),
    user_id        UUID         NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    name           VARCHAR(128) NOT NULL,
    intro          TEXT         NOT NULL DEFAULT '',
    cover_photo_id UUID         REFERENCES photo_routes(id) ON DELETE SET NULL,
    is_public      BOOLEAN      NOT NULL DEFAULT false,
    password_hash  TEXT,        -- 非空表示加密相册，广场与公开主页严格隐藏
    photo_count    INT          NOT NULL DEFAULT 0,
    created_at     TIMESTAMPTZ  NOT NULL DEFAULT now(),
    updated_at     TIMESTAMPTZ  NOT NULL DEFAULT now()
);
CREATE INDEX IF NOT EXISTS idx_albums_user ON albums(user_id, created_at DESC);
CREATE INDEX IF NOT EXISTS idx_albums_public_open ON albums(created_at DESC) WHERE is_public = true AND password_hash IS NULL;

CREATE TABLE IF NOT EXISTS album_photos (
    album_id   UUID NOT NULL REFERENCES albums(id)       ON DELETE CASCADE,
    photo_id   UUID NOT NULL REFERENCES photo_routes(id) ON DELETE CASCADE,
    sort_order INT  NOT NULL DEFAULT 0,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (album_id, photo_id)
);
CREATE INDEX IF NOT EXISTS idx_album_photos_photo ON album_photos(photo_id);

CREATE TABLE IF NOT EXISTS tags (
    id          UUID PRIMARY KEY DEFAULT uuidv7(),
    name        VARCHAR(64) NOT NULL UNIQUE,
    usage_count INT         NOT NULL DEFAULT 0,
    created_at  TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS taggables (
    tag_id      UUID        NOT NULL REFERENCES tags(id) ON DELETE CASCADE,
    target_type VARCHAR(16) NOT NULL CHECK (target_type IN ('photo','album')),
    target_id   UUID        NOT NULL,
    PRIMARY KEY (tag_id, target_type, target_id)
);
CREATE INDEX IF NOT EXISTS idx_taggables_target ON taggables(target_type, target_id);

CREATE TABLE IF NOT EXISTS shares (
    id            UUID PRIMARY KEY DEFAULT uuidv7(),
    slug          VARCHAR(32)  NOT NULL UNIQUE,
    user_id       UUID         NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    title         VARCHAR(128) NOT NULL DEFAULT '',
    password_hash TEXT,
    views         BIGINT       NOT NULL DEFAULT 0,
    expires_at    TIMESTAMPTZ,
    created_at    TIMESTAMPTZ  NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS shareables (
    share_id    UUID        NOT NULL REFERENCES shares(id) ON DELETE CASCADE,
    target_type VARCHAR(16) NOT NULL CHECK (target_type IN ('photo','album')),
    target_id   UUID        NOT NULL,
    PRIMARY KEY (share_id, target_type, target_id)
);

CREATE TABLE IF NOT EXISTS likes (
    user_id     UUID        NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    target_type VARCHAR(16) NOT NULL CHECK (target_type IN ('photo','album','share')),
    target_id   UUID        NOT NULL,
    created_at  TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (user_id, target_type, target_id)
);

-- 22~30. 商业套餐、优惠券、站点内容、主题与动态配置
CREATE TABLE IF NOT EXISTS plans (
    id           UUID PRIMARY KEY DEFAULT uuidv7(),
    type         VARCHAR(16)  NOT NULL CHECK (type IN ('group','capacity')),
    name         VARCHAR(100) NOT NULL,
    intro        TEXT         NOT NULL DEFAULT '',
    features     JSONB        NOT NULL DEFAULT '[]'::jsonb,
    is_renewable BOOLEAN      NOT NULL DEFAULT true,
    is_enabled   BOOLEAN      NOT NULL DEFAULT true,
    sort_order   INT          NOT NULL DEFAULT 0,
    created_at   TIMESTAMPTZ  NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS plan_prices (
    id            UUID PRIMARY KEY DEFAULT uuidv7(),
    plan_id       UUID           NOT NULL REFERENCES plans(id) ON DELETE CASCADE,
    name          VARCHAR(64)    NOT NULL,
    duration_days INT,           -- NULL 表示永久
    price_cents   BIGINT         NOT NULL CHECK (price_cents >= 0),
    currency      VARCHAR(8)     NOT NULL DEFAULT 'CNY'
);

CREATE TABLE IF NOT EXISTS plan_groups (
    plan_id  UUID NOT NULL REFERENCES plans(id)  ON DELETE CASCADE,
    group_id UUID NOT NULL REFERENCES groups(id) ON DELETE RESTRICT,
    PRIMARY KEY (plan_id, group_id)
);

CREATE TABLE IF NOT EXISTS plan_capacities (
    plan_id        UUID   PRIMARY KEY REFERENCES plans(id) ON DELETE CASCADE,
    capacity_bytes BIGINT NOT NULL CHECK (capacity_bytes > 0)
);

CREATE TABLE IF NOT EXISTS coupons (
    id                 UUID PRIMARY KEY DEFAULT uuidv7(),
    code               VARCHAR(64) NOT NULL UNIQUE,
    discount_type      VARCHAR(16) NOT NULL CHECK (discount_type IN ('fixed','percent')),
    discount_value     BIGINT      NOT NULL CHECK (discount_value > 0), -- fixed=分, percent=1..99(表示折减百分比)
    max_uses           INT,
    used_count         INT         NOT NULL DEFAULT 0,
    applicable_plans   JSONB       NOT NULL DEFAULT '[]'::jsonb,
    valid_from         TIMESTAMPTZ,
    valid_until        TIMESTAMPTZ,
    is_enabled         BOOLEAN     NOT NULL DEFAULT true,
    created_at         TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS pages (
    id         UUID PRIMARY KEY DEFAULT uuidv7(),
    type       VARCHAR(16)  NOT NULL CHECK (type IN ('internal','external')),
    slug       VARCHAR(64)  NOT NULL UNIQUE,
    name       VARCHAR(100) NOT NULL,
    icon       VARCHAR(64)  NOT NULL DEFAULT '',
    title      VARCHAR(200) NOT NULL DEFAULT '',
    content    TEXT         NOT NULL DEFAULT '',
    url        TEXT         NOT NULL DEFAULT '',
    is_show    BOOLEAN      NOT NULL DEFAULT true,
    sort_order INT          NOT NULL DEFAULT 0,
    created_at TIMESTAMPTZ  NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS notices (
    id         UUID PRIMARY KEY DEFAULT uuidv7(),
    title      VARCHAR(200) NOT NULL,
    content    TEXT         NOT NULL,
    is_pinned  BOOLEAN      NOT NULL DEFAULT false,
    is_popup   BOOLEAN      NOT NULL DEFAULT false,
    is_enabled BOOLEAN      NOT NULL DEFAULT true,
    created_at TIMESTAMPTZ  NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS themes (
    id         VARCHAR(64) PRIMARY KEY,
    name       VARCHAR(100) NOT NULL,
    version    VARCHAR(32)  NOT NULL DEFAULT '1.0.0',
    payload    JSONB        NOT NULL DEFAULT '{}'::jsonb,
    is_active  BOOLEAN      NOT NULL DEFAULT false,
    created_at TIMESTAMPTZ  NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ  NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS settings (
    "group"    VARCHAR(64)  NOT NULL,
    name       VARCHAR(128) NOT NULL,
    payload    JSONB        NOT NULL,
    is_secret  BOOLEAN      NOT NULL DEFAULT false,
    updated_at TIMESTAMPTZ  NOT NULL DEFAULT now(),
    PRIMARY KEY ("group", name)
);

-- 31~33. PG 原生并发队列、失败队列与冷热分层水位线
CREATE TABLE IF NOT EXISTS jobs (
    id           BIGSERIAL PRIMARY KEY,
    queue        VARCHAR(64) NOT NULL DEFAULT 'default', -- critical | default | media | photo_export_upload
    job_type     VARCHAR(64) NOT NULL,
    payload      JSONB       NOT NULL,
    attempts     SMALLINT    NOT NULL DEFAULT 0,
    max_attempts SMALLINT    NOT NULL DEFAULT 3,
    available_at     TIMESTAMPTZ NOT NULL DEFAULT now(),
    reserved_at      TIMESTAMPTZ,
    claim_token      VARCHAR(64) NOT NULL DEFAULT '',
    lease_expires_at TIMESTAMPTZ,
    created_at       TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX IF NOT EXISTS idx_jobs_claim ON jobs(queue, available_at, id) WHERE reserved_at IS NULL;

CREATE TABLE IF NOT EXISTS failed_jobs (
    id         BIGSERIAL PRIMARY KEY,
    queue      VARCHAR(64) NOT NULL,
    job_type   VARCHAR(64) NOT NULL,
    payload    JSONB       NOT NULL,
    exception  TEXT        NOT NULL,
    failed_at  TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS tiering_watermarks (
    table_name       VARCHAR(64) PRIMARY KEY,
    retention_days   INT         NOT NULL DEFAULT 90,
    cold_before      TIMESTAMPTZ NOT NULL DEFAULT '1970-01-01T00:00:00Z',
    ducklake_enabled BOOLEAN     NOT NULL DEFAULT false,
    last_archived_at    TIMESTAMPTZ,
    cold_row_count      BIGINT       NOT NULL DEFAULT 0,
    cold_bytes          BIGINT       NOT NULL DEFAULT 0,
    detaching_partition VARCHAR(128) NOT NULL DEFAULT '',
    detaching_from      TIMESTAMPTZ,
    detaching_to        TIMESTAMPTZ
);
