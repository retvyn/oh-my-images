-- Oh-My-Images Migration 0003: Tier 3 High-Volume Telemetry & Billing Analytics Tables (3 tables)

-- 46. 公网图片访问、防盗链 Referer 与流量明细（微批刷入 DuckLake Zstd Parquet）
CREATE TABLE IF NOT EXISTS photo_access_logs_hot (
    accessed_at        TIMESTAMPTZ  NOT NULL,
    photo_id           UUID         NOT NULL,
    user_id            UUID,
    storage_id         UUID         NOT NULL,
    bytes_sent         BIGINT       NOT NULL DEFAULT 0,
    referer_domain     VARCHAR(255) NOT NULL DEFAULT '',
    status_code        SMALLINT     NOT NULL DEFAULT 200,
    client_ip          INET,
    is_cloud_processed BOOLEAN      NOT NULL DEFAULT false
) PARTITION BY RANGE (accessed_at);
CREATE INDEX IF NOT EXISTS idx_photo_access_logs_photo ON photo_access_logs_hot(photo_id, accessed_at DESC);
CREATE INDEX IF NOT EXISTS idx_photo_access_logs_user  ON photo_access_logs_hot(user_id, accessed_at DESC);

-- 47. 全站安全审计流水
CREATE TABLE IF NOT EXISTS audit_logs_hot (
    occurred_at TIMESTAMPTZ NOT NULL,
    actor_id    UUID,
    actor_role  VARCHAR(16) NOT NULL DEFAULT 'guest',
    action      VARCHAR(64) NOT NULL,
    target_type VARCHAR(32) NOT NULL DEFAULT '',
    target_id   VARCHAR(64) NOT NULL DEFAULT '',
    ip          INET,
    detail      JSONB       NOT NULL DEFAULT '{}'::jsonb
) PARTITION BY RANGE (occurred_at);
CREATE INDEX IF NOT EXISTS idx_audit_logs_actor  ON audit_logs_hot(actor_id, occurred_at DESC);
CREATE INDEX IF NOT EXISTS idx_audit_logs_action ON audit_logs_hot(action, occurred_at DESC);

-- 48. 小时/日粒度容量与带宽账单聚合（供后台 BI 仪表盘毫秒出图）
CREATE TABLE IF NOT EXISTS billing_usage_rollups_hot (
    bucket_time   TIMESTAMPTZ NOT NULL,
    user_id       UUID,
    group_id      UUID,
    storage_id    UUID,
    upload_count  BIGINT      NOT NULL DEFAULT 0,
    bytes_in      BIGINT      NOT NULL DEFAULT 0,
    bytes_out     BIGINT      NOT NULL DEFAULT 0,
    request_count BIGINT      NOT NULL DEFAULT 0
) PARTITION BY RANGE (bucket_time);
CREATE INDEX IF NOT EXISTS idx_billing_rollups_user ON billing_usage_rollups_hot(user_id, bucket_time DESC);

-- 预创建当前月 -1 至 +3 个月的月度分区（UTC 边界）
DO $$
DECLARE
    tbl         TEXT;
    month_off   INT;
    start_ts    TIMESTAMPTZ;
    end_ts      TIMESTAMPTZ;
    part_name   TEXT;
    tier3_tbls  TEXT[] := ARRAY[
        'photo_access_logs_hot',
        'audit_logs_hot',
        'billing_usage_rollups_hot'
    ];
BEGIN
    FOREACH tbl IN ARRAY tier3_tbls LOOP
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

-- 初始化 Tier 3 冷热分层水位线记录
INSERT INTO tiering_watermarks (table_name, retention_days) VALUES
    ('photo_access_logs',      30),
    ('audit_logs',             90),
    ('billing_usage_rollups', 180)
ON CONFLICT (table_name) DO NOTHING;

-- 纯 PG 19 模式降级透明视图
CREATE OR REPLACE VIEW v_photo_access_logs     AS SELECT t.*, true AS is_hot FROM photo_access_logs_hot     t;
CREATE OR REPLACE VIEW v_audit_logs            AS SELECT t.*, true AS is_hot FROM audit_logs_hot            t;
CREATE OR REPLACE VIEW v_billing_usage_rollups AS SELECT t.*, true AS is_hot FROM billing_usage_rollups_hot t;
