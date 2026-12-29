-- Oh-My-Images Migration 0002: Tier 2 Monthly Range-Partitioned Business Tables (12 tables)

-- 34. 图片重元数据表（与 photo_routes 解耦，90 天后卸载至 DuckLake）
CREATE TABLE IF NOT EXISTS photo_details_hot (
    photo_id       UUID         NOT NULL,
    user_id        UUID,
    original_name  VARCHAR(255) NOT NULL DEFAULT '',
    title          VARCHAR(255) NOT NULL DEFAULT '',
    description    TEXT         NOT NULL DEFAULT '',
    raw_exif       JSONB        NOT NULL DEFAULT '{}'::jsonb,
    ai_description TEXT         NOT NULL DEFAULT '',
    upload_ip      INET,
    user_agent     TEXT         NOT NULL DEFAULT '',
    created_at     TIMESTAMPTZ  NOT NULL DEFAULT now(),
    PRIMARY KEY (photo_id, created_at)
) PARTITION BY RANGE (created_at);
CREATE INDEX IF NOT EXISTS idx_photo_details_hot_user ON photo_details_hot(user_id, created_at DESC);

-- 35. 商业订单（180 天后已完结分区卸载至 DuckLake）
CREATE TABLE IF NOT EXISTS orders_hot (
    id             UUID        NOT NULL DEFAULT uuidv7(),
    trade_no       VARCHAR(64) NOT NULL,
    user_id        UUID        NOT NULL,
    plan_id        UUID        NOT NULL,
    plan_price_id  UUID        NOT NULL,
    coupon_id      UUID,
    amount_cents   BIGINT      NOT NULL CHECK (amount_cents >= 0),
    discount_cents BIGINT      NOT NULL DEFAULT 0,
    payable_cents  BIGINT      NOT NULL CHECK (payable_cents >= 0),
    currency       VARCHAR(8)  NOT NULL DEFAULT 'CNY',
    status         VARCHAR(16) NOT NULL CHECK (status IN ('pending','paid','cancelled','expired','refunded')),
    paid_at        TIMESTAMPTZ,
    expires_at     TIMESTAMPTZ NOT NULL,
    created_at     TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (id, created_at)
) PARTITION BY RANGE (created_at);
CREATE INDEX IF NOT EXISTS idx_orders_hot_trade ON orders_hot(trade_no);
CREATE INDEX IF NOT EXISTS idx_orders_hot_user  ON orders_hot(user_id, created_at DESC);

-- 36. 防重放支付流水账本
CREATE TABLE IF NOT EXISTS order_payments_hot (
    id                 UUID        NOT NULL DEFAULT uuidv7(),
    order_id           UUID        NOT NULL,
    trade_no           VARCHAR(64) NOT NULL,
    payment_no         VARCHAR(64) NOT NULL, -- 本次拉起支付生成的唯一外部商户单号
    driver_id          UUID        NOT NULL,
    channel            VARCHAR(32) NOT NULL,
    expected_cents     BIGINT      NOT NULL,
    actual_cents       BIGINT,
    gateway_trade_no   VARCHAR(128),
    status             VARCHAR(16) NOT NULL CHECK (status IN ('initiated','succeeded','closed','failed')),
    raw_callback       JSONB       NOT NULL DEFAULT '{}'::jsonb,
    created_at         TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (id, created_at)
) PARTITION BY RANGE (created_at);
CREATE INDEX IF NOT EXISTS idx_order_payments_no    ON order_payments_hot(payment_no);
CREATE INDEX IF NOT EXISTS idx_order_payments_order ON order_payments_hot(order_id, created_at DESC);

-- 37. 工单（已结单 90 天后卸载）
CREATE TABLE IF NOT EXISTS tickets_hot (
    id          UUID         NOT NULL DEFAULT uuidv7(),
    issue_no    VARCHAR(32)  NOT NULL,
    user_id     UUID         NOT NULL,
    subject     VARCHAR(200) NOT NULL,
    content     TEXT         NOT NULL,
    status      VARCHAR(16)  NOT NULL CHECK (status IN ('open','replied','closed')),
    closed_at   TIMESTAMPTZ,
    created_at  TIMESTAMPTZ  NOT NULL DEFAULT now(),
    PRIMARY KEY (id, created_at)
) PARTITION BY RANGE (created_at);
CREATE INDEX IF NOT EXISTS idx_tickets_hot_issue_no ON tickets_hot(issue_no);
CREATE INDEX IF NOT EXISTS idx_tickets_hot_user     ON tickets_hot(user_id, created_at DESC);

-- 38. 工单回复
CREATE TABLE IF NOT EXISTS ticket_replies_hot (
    id         UUID        NOT NULL DEFAULT uuidv7(),
    ticket_id  UUID        NOT NULL,
    user_id    UUID        NOT NULL,
    is_admin   BOOLEAN     NOT NULL DEFAULT false,
    content    TEXT        NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (id, created_at)
) PARTITION BY RANGE (created_at);
CREATE INDEX IF NOT EXISTS idx_ticket_replies_hot_ticket ON ticket_replies_hot(ticket_id, created_at ASC);

-- 39. 违规审核记录（180 天后卸载）
CREATE TABLE IF NOT EXISTS violations_hot (
    id            UUID        NOT NULL DEFAULT uuidv7(),
    photo_id      UUID        NOT NULL,
    user_id       UUID,
    driver_id     UUID,
    reason        TEXT        NOT NULL DEFAULT '',
    confidence    REAL        NOT NULL DEFAULT 0,
    raw_result    JSONB       NOT NULL DEFAULT '{}'::jsonb,
    review_status VARCHAR(16) NOT NULL CHECK (review_status IN ('pending','confirmed','restored')),
    created_at    TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (id, created_at)
) PARTITION BY RANGE (created_at);
CREATE INDEX IF NOT EXISTS idx_violations_hot_photo  ON violations_hot(photo_id);
CREATE INDEX IF NOT EXISTS idx_violations_hot_status ON violations_hot(review_status, created_at DESC);

-- 40. 举报记录
CREATE TABLE IF NOT EXISTS reports_hot (
    id               UUID        NOT NULL DEFAULT uuidv7(),
    reporter_user_id UUID,
    target_user_id   UUID,
    target_type      VARCHAR(16) NOT NULL CHECK (target_type IN ('photo','album','share','user')),
    target_id        UUID        NOT NULL,
    reason           TEXT        NOT NULL,
    status           VARCHAR(16) NOT NULL DEFAULT 'pending' CHECK (status IN ('pending','resolved','dismissed')),
    created_at       TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (id, created_at)
) PARTITION BY RANGE (created_at);
CREATE INDEX IF NOT EXISTS idx_reports_hot_target_user ON reports_hot(target_user_id);

-- 41. 意见反馈
CREATE TABLE IF NOT EXISTS feedbacks_hot (
    id         UUID         NOT NULL DEFAULT uuidv7(),
    user_id    UUID,
    contact    VARCHAR(128) NOT NULL DEFAULT '',
    content    TEXT         NOT NULL,
    status     VARCHAR(16)  NOT NULL DEFAULT 'pending',
    created_at TIMESTAMPTZ  NOT NULL DEFAULT now(),
    PRIMARY KEY (id, created_at)
) PARTITION BY RANGE (created_at);

-- 42. AI 视觉与润色任务
CREATE TABLE IF NOT EXISTS ai_tasks_hot (
    id         UUID        NOT NULL DEFAULT uuidv7(),
    user_id    UUID        NOT NULL,
    photo_id   UUID        NOT NULL,
    driver_id  UUID        NOT NULL,
    task_type  VARCHAR(16) NOT NULL CHECK (task_type IN ('tags','description','enhance')),
    status     VARCHAR(16) NOT NULL CHECK (status IN ('pending','running','completed','failed')),
    result     JSONB       NOT NULL DEFAULT '{}'::jsonb,
    error_msg  TEXT        NOT NULL DEFAULT '',
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (id, created_at)
) PARTITION BY RANGE (created_at);
CREATE INDEX IF NOT EXISTS idx_ai_tasks_hot_user  ON ai_tasks_hot(user_id, created_at DESC);
CREATE INDEX IF NOT EXISTS idx_ai_tasks_hot_photo ON ai_tasks_hot(photo_id, created_at DESC);

-- 43. 断点续传 Zip64 打包下载任务
CREATE TABLE IF NOT EXISTS photo_exports_hot (
    id                  UUID        NOT NULL DEFAULT uuidv7(),
    admin_user_id       UUID        NOT NULL,
    target_user_id      UUID        NOT NULL,
    storage_id          UUID,       -- NULL 表示存服务器本地
    status              VARCHAR(16) NOT NULL CHECK (status IN ('pending','running','uploading','completed','failed')),
    total_photos        INT         NOT NULL DEFAULT 0,
    processed_photos    INT         NOT NULL DEFAULT 0,
    failed_photos       INT         NOT NULL DEFAULT 0,
    checkpoint          JSONB       NOT NULL DEFAULT '{}'::jsonb, -- {last_photo_id, local_zip_path, multipart_id, parts:[]}
    archive_object_key  TEXT        NOT NULL DEFAULT '',
    archive_size_bytes  BIGINT      NOT NULL DEFAULT 0,
    error_msg           TEXT        NOT NULL DEFAULT '',
    created_at          TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (id, created_at)
) PARTITION BY RANGE (created_at);
CREATE INDEX IF NOT EXISTS idx_photo_exports_hot_target ON photo_exports_hot(target_user_id, created_at DESC);

-- 44. 后台异步数据导出任务
CREATE TABLE IF NOT EXISTS admin_exports_hot (
    id            UUID         NOT NULL DEFAULT uuidv7(),
    admin_user_id UUID         NOT NULL, -- 仅发起人可下载
    resource_type VARCHAR(32)  NOT NULL,
    format        VARCHAR(8)   NOT NULL CHECK (format IN ('csv','xlsx')),
    file_path     TEXT         NOT NULL DEFAULT '',
    status        VARCHAR(16)  NOT NULL,
    expires_at    TIMESTAMPTZ  NOT NULL, -- 默认 7 天
    created_at    TIMESTAMPTZ  NOT NULL DEFAULT now(),
    PRIMARY KEY (id, created_at)
) PARTITION BY RANGE (created_at);
CREATE INDEX IF NOT EXISTS idx_admin_exports_hot_admin ON admin_exports_hot(admin_user_id, created_at DESC);

-- 45. 站内通知
CREATE TABLE IF NOT EXISTS notifications_hot (
    id         UUID        NOT NULL DEFAULT uuidv7(),
    user_id    UUID        NOT NULL,
    type       VARCHAR(64) NOT NULL,
    data       JSONB       NOT NULL DEFAULT '{}'::jsonb,
    read_at    TIMESTAMPTZ,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (id, created_at)
) PARTITION BY RANGE (created_at);
CREATE INDEX IF NOT EXISTS idx_notifications_hot_user ON notifications_hot(user_id, created_at DESC);

-- 预创建当前月 -1 至 +3 个月的月度分区（UTC 边界）
DO $$
DECLARE
    tbl         TEXT;
    month_off   INT;
    start_ts    TIMESTAMPTZ;
    end_ts      TIMESTAMPTZ;
    part_name   TEXT;
    tier2_tbls  TEXT[] := ARRAY[
        'photo_details_hot',
        'orders_hot',
        'order_payments_hot',
        'tickets_hot',
        'ticket_replies_hot',
        'violations_hot',
        'reports_hot',
        'feedbacks_hot',
        'ai_tasks_hot',
        'photo_exports_hot',
        'admin_exports_hot',
        'notifications_hot'
    ];
BEGIN
    FOREACH tbl IN ARRAY tier2_tbls LOOP
        FOR month_off IN -1..3 LOOP
            start_ts  := (date_trunc('month', now() AT TIME ZONE 'UTC') + make_interval(months => month_off)) AT TIME ZONE 'UTC';
            end_ts    := (date_trunc('month', now() AT TIME ZONE 'UTC') + make_interval(months => month_off + 1)) AT TIME ZONE 'UTC';
            part_name := format('%s_%s', tbl, to_char(start_ts AT TIME ZONE 'UTC', 'YYYY_MM'));
            EXECUTE format(
                'CREATE TABLE IF NOT EXISTS %I PARTITION OF %I FOR VALUES FROM (%L) TO (%L)',
                part_name, tbl, start_ts, end_ts
            );
        END LOOP;
    END LOOP;
END $$;

-- 初始化 Tier 2 冷热分层水位线记录
INSERT INTO tiering_watermarks (table_name, retention_days) VALUES
    ('photo_details',   90),
    ('orders',         180),
    ('order_payments', 180),
    ('tickets',         90),
    ('ticket_replies',  90),
    ('violations',     180),
    ('reports',        180),
    ('feedbacks',      180),
    ('ai_tasks',        60),
    ('photo_exports',   60),
    ('admin_exports',   30),
    ('notifications',   90)
ON CONFLICT (table_name) DO NOTHING;

-- 纯 PG 19 模式降级透明视图（安装 pg_duckdb 后由 0004_ducklake_bootstrap.sql 升级为冷热 UNION ALL 视图）
CREATE OR REPLACE VIEW v_photo_details  AS SELECT t.*, true AS is_hot FROM photo_details_hot  t;
CREATE OR REPLACE VIEW v_orders         AS SELECT t.*, true AS is_hot FROM orders_hot         t;
CREATE OR REPLACE VIEW v_order_payments AS SELECT t.*, true AS is_hot FROM order_payments_hot t;
CREATE OR REPLACE VIEW v_tickets        AS SELECT t.*, true AS is_hot FROM tickets_hot        t;
CREATE OR REPLACE VIEW v_ticket_replies AS SELECT t.*, true AS is_hot FROM ticket_replies_hot t;
CREATE OR REPLACE VIEW v_violations     AS SELECT t.*, true AS is_hot FROM violations_hot     t;
CREATE OR REPLACE VIEW v_reports        AS SELECT t.*, true AS is_hot FROM reports_hot        t;
CREATE OR REPLACE VIEW v_feedbacks      AS SELECT t.*, true AS is_hot FROM feedbacks_hot      t;
CREATE OR REPLACE VIEW v_ai_tasks       AS SELECT t.*, true AS is_hot FROM ai_tasks_hot       t;
CREATE OR REPLACE VIEW v_photo_exports  AS SELECT t.*, true AS is_hot FROM photo_exports_hot  t;
CREATE OR REPLACE VIEW v_admin_exports  AS SELECT t.*, true AS is_hot FROM admin_exports_hot  t;
CREATE OR REPLACE VIEW v_notifications  AS SELECT t.*, true AS is_hot FROM notifications_hot  t;
