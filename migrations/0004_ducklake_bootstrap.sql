-- Oh-My-Images Migration 0004: pg_duckdb + DuckLake Cold Storage Bootstrap
-- Executed ONLY when pg_duckdb extension is available in PostgreSQL 19.

CREATE EXTENSION IF NOT EXISTS pg_duckdb;
-- Restore search_path after extension creation when executed inside a single multi-statement batch.
SET LOCAL search_path TO public, pg_catalog;

-- Catalog schema storing Parquet cold-file zone-maps and transactional rehydration tombstones.
CREATE SCHEMA IF NOT EXISTS ducklake_catalog;
CREATE SCHEMA IF NOT EXISTS ducklake_cold;

CREATE TABLE IF NOT EXISTS ducklake_catalog.config (
    key        VARCHAR(64) PRIMARY KEY,
    value      TEXT        NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

INSERT INTO ducklake_catalog.config (key, value) VALUES
    ('lakehouse_path', '/var/lib/lakehouse'),
    ('compression', 'zstd')
ON CONFLICT (key) DO NOTHING;

CREATE TABLE IF NOT EXISTS ducklake_catalog.parquet_files (
    id             UUID         PRIMARY KEY DEFAULT uuidv7(),
    table_name     VARCHAR(64)  NOT NULL,
    partition_name VARCHAR(128) NOT NULL UNIQUE,
    file_path      TEXT         NOT NULL,
    row_count      BIGINT       NOT NULL DEFAULT 0,
    size_bytes     BIGINT       NOT NULL DEFAULT 0,
    min_ts         TIMESTAMPTZ,
    max_ts         TIMESTAMPTZ,
    archived_at    TIMESTAMPTZ  NOT NULL DEFAULT now()
);
CREATE INDEX IF NOT EXISTS idx_ducklake_parquet_table_ts
    ON ducklake_catalog.parquet_files(table_name, min_ts, max_ts);

-- Tombstones track cold rows superseded by transactional Re-hydration back to hot storage.
-- Any cold row whose partition timestamp < superseded_before is excluded from ducklake_cold views.
CREATE TABLE IF NOT EXISTS ducklake_catalog.tombstones (
    table_name        VARCHAR(64) NOT NULL,
    row_id            UUID        NOT NULL,
    superseded_before TIMESTAMPTZ NOT NULL,
    created_at        TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (table_name, row_id)
);

-- Helper: return comma-separated SQL string literals of registered Parquet files for a table.
CREATE OR REPLACE FUNCTION ducklake_catalog.parquet_file_literals(p_table TEXT)
RETURNS TEXT
LANGUAGE sql
STABLE
AS $$
    SELECT string_agg(quote_literal(file_path), ',')
    FROM ducklake_catalog.parquet_files
    WHERE table_name = p_table;
$$;

-- ============================================================================
-- Tier 2 Cold Readers (ducklake_catalog.read_*) + ducklake_cold.* Views
-- ============================================================================

-- 1. photo_details
CREATE OR REPLACE FUNCTION ducklake_catalog.read_photo_details()
RETURNS TABLE (
    photo_id       UUID,
    user_id        UUID,
    original_name  VARCHAR(255),
    title          VARCHAR(255),
    description    TEXT,
    raw_exif       JSONB,
    ai_description TEXT,
    upload_ip      INET,
    user_agent     TEXT,
    created_at     TIMESTAMPTZ
)
LANGUAGE plpgsql
SET duckdb.unsafe_allow_execution_inside_functions = on
AS $$
DECLARE
    v_files TEXT;
    rec     RECORD;
BEGIN
    v_files := ducklake_catalog.parquet_file_literals('photo_details');
    IF v_files IS NULL THEN
        RETURN;
    END IF;
    FOR rec IN EXECUTE
        'SELECT ' ||
        'r[''photo_id'']::text AS photo_id, ' ||
        'r[''user_id'']::text AS user_id, ' ||
        'r[''original_name'']::text AS original_name, ' ||
        'r[''title'']::text AS title, ' ||
        'r[''description'']::text AS description, ' ||
        'r[''raw_exif'']::text AS raw_exif, ' ||
        'r[''ai_description'']::text AS ai_description, ' ||
        'r[''upload_ip'']::text AS upload_ip, ' ||
        'r[''user_agent'']::text AS user_agent, ' ||
        'r[''created_at'']::timestamptz AS created_at ' ||
        'FROM read_parquet(ARRAY[' || v_files || ']) r'
    LOOP
        photo_id       := rec.photo_id::uuid;
        created_at     := rec.created_at;
        IF EXISTS (
            SELECT 1 FROM ducklake_catalog.tombstones t
            WHERE t.table_name = 'photo_details' AND t.row_id = rec.photo_id::uuid AND rec.created_at < t.superseded_before
        ) THEN
            CONTINUE;
        END IF;
        user_id        := NULLIF(rec.user_id, '')::uuid;
        original_name  := COALESCE(rec.original_name, '');
        title          := COALESCE(rec.title, '');
        description    := COALESCE(rec.description, '');
        raw_exif       := COALESCE(NULLIF(rec.raw_exif, ''), '{}')::jsonb;
        ai_description := COALESCE(rec.ai_description, '');
        upload_ip      := NULLIF(rec.upload_ip, '')::inet;
        user_agent     := COALESCE(rec.user_agent, '');
        RETURN NEXT;
    END LOOP;
END;
$$;
CREATE OR REPLACE VIEW ducklake_cold.photo_details AS
SELECT
    photo_id,
    user_id,
    original_name::VARCHAR(255) AS original_name,
    title::VARCHAR(255)         AS title,
    description,
    raw_exif,
    ai_description,
    upload_ip,
    user_agent,
    created_at
FROM ducklake_catalog.read_photo_details();

-- 2. orders
CREATE OR REPLACE FUNCTION ducklake_catalog.read_orders()
RETURNS TABLE (
    id             UUID,
    trade_no       VARCHAR(64),
    user_id        UUID,
    plan_id        UUID,
    plan_price_id  UUID,
    coupon_id      UUID,
    amount_cents   BIGINT,
    discount_cents BIGINT,
    payable_cents  BIGINT,
    currency       VARCHAR(8),
    status         VARCHAR(16),
    paid_at        TIMESTAMPTZ,
    expires_at     TIMESTAMPTZ,
    created_at     TIMESTAMPTZ
)
LANGUAGE plpgsql
SET duckdb.unsafe_allow_execution_inside_functions = on
AS $$
DECLARE
    v_files TEXT;
    rec     RECORD;
BEGIN
    v_files := ducklake_catalog.parquet_file_literals('orders');
    IF v_files IS NULL THEN
        RETURN;
    END IF;
    FOR rec IN EXECUTE
        'SELECT ' ||
        'r[''id'']::text AS id, ' ||
        'r[''trade_no'']::text AS trade_no, ' ||
        'r[''user_id'']::text AS user_id, ' ||
        'r[''plan_id'']::text AS plan_id, ' ||
        'r[''plan_price_id'']::text AS plan_price_id, ' ||
        'r[''coupon_id'']::text AS coupon_id, ' ||
        'r[''amount_cents'']::bigint AS amount_cents, ' ||
        'r[''discount_cents'']::bigint AS discount_cents, ' ||
        'r[''payable_cents'']::bigint AS payable_cents, ' ||
        'r[''currency'']::text AS currency, ' ||
        'r[''status'']::text AS status, ' ||
        'r[''paid_at'']::timestamptz AS paid_at, ' ||
        'r[''expires_at'']::timestamptz AS expires_at, ' ||
        'r[''created_at'']::timestamptz AS created_at ' ||
        'FROM read_parquet(ARRAY[' || v_files || ']) r'
    LOOP
        id         := rec.id::uuid;
        created_at := rec.created_at;
        IF EXISTS (
            SELECT 1 FROM ducklake_catalog.tombstones t
            WHERE t.table_name = 'orders' AND t.row_id = rec.id::uuid AND rec.created_at < t.superseded_before
        ) THEN
            CONTINUE;
        END IF;
        trade_no       := rec.trade_no;
        user_id        := rec.user_id::uuid;
        plan_id        := rec.plan_id::uuid;
        plan_price_id  := rec.plan_price_id::uuid;
        coupon_id      := NULLIF(rec.coupon_id, '')::uuid;
        amount_cents   := rec.amount_cents;
        discount_cents := rec.discount_cents;
        payable_cents  := rec.payable_cents;
        currency       := rec.currency;
        status         := rec.status;
        paid_at        := rec.paid_at;
        expires_at     := rec.expires_at;
        RETURN NEXT;
    END LOOP;
END;
$$;
CREATE OR REPLACE VIEW ducklake_cold.orders AS
SELECT
    id,
    trade_no::VARCHAR(64) AS trade_no,
    user_id,
    plan_id,
    plan_price_id,
    coupon_id,
    amount_cents,
    discount_cents,
    payable_cents,
    currency::VARCHAR(8)  AS currency,
    status::VARCHAR(16)   AS status,
    paid_at,
    expires_at,
    created_at
FROM ducklake_catalog.read_orders();

-- 3. order_payments
CREATE OR REPLACE FUNCTION ducklake_catalog.read_order_payments()
RETURNS TABLE (
    id               UUID,
    order_id         UUID,
    trade_no         VARCHAR(64),
    payment_no       VARCHAR(64),
    driver_id        UUID,
    channel          VARCHAR(32),
    expected_cents   BIGINT,
    actual_cents     BIGINT,
    gateway_trade_no VARCHAR(128),
    status           VARCHAR(16),
    raw_callback     JSONB,
    created_at       TIMESTAMPTZ
)
LANGUAGE plpgsql
SET duckdb.unsafe_allow_execution_inside_functions = on
AS $$
DECLARE
    v_files TEXT;
    rec     RECORD;
BEGIN
    v_files := ducklake_catalog.parquet_file_literals('order_payments');
    IF v_files IS NULL THEN
        RETURN;
    END IF;
    FOR rec IN EXECUTE
        'SELECT ' ||
        'r[''id'']::text AS id, ' ||
        'r[''order_id'']::text AS order_id, ' ||
        'r[''trade_no'']::text AS trade_no, ' ||
        'r[''payment_no'']::text AS payment_no, ' ||
        'r[''driver_id'']::text AS driver_id, ' ||
        'r[''channel'']::text AS channel, ' ||
        'r[''expected_cents'']::bigint AS expected_cents, ' ||
        'r[''actual_cents'']::bigint AS actual_cents, ' ||
        'r[''gateway_trade_no'']::text AS gateway_trade_no, ' ||
        'r[''status'']::text AS status, ' ||
        'r[''raw_callback'']::text AS raw_callback, ' ||
        'r[''created_at'']::timestamptz AS created_at ' ||
        'FROM read_parquet(ARRAY[' || v_files || ']) r'
    LOOP
        id         := rec.id::uuid;
        created_at := rec.created_at;
        IF EXISTS (
            SELECT 1 FROM ducklake_catalog.tombstones t
            WHERE t.table_name = 'order_payments' AND t.row_id = rec.id::uuid AND rec.created_at < t.superseded_before
        ) THEN
            CONTINUE;
        END IF;
        order_id         := rec.order_id::uuid;
        trade_no         := rec.trade_no;
        payment_no       := rec.payment_no;
        driver_id        := rec.driver_id::uuid;
        channel          := rec.channel;
        expected_cents   := rec.expected_cents;
        actual_cents     := rec.actual_cents;
        gateway_trade_no := NULLIF(rec.gateway_trade_no, '');
        status           := rec.status;
        raw_callback     := COALESCE(NULLIF(rec.raw_callback, ''), '{}')::jsonb;
        RETURN NEXT;
    END LOOP;
END;
$$;
CREATE OR REPLACE VIEW ducklake_cold.order_payments AS
SELECT
    id,
    order_id,
    trade_no::VARCHAR(64)          AS trade_no,
    payment_no::VARCHAR(64)        AS payment_no,
    driver_id,
    channel::VARCHAR(32)           AS channel,
    expected_cents,
    actual_cents,
    gateway_trade_no::VARCHAR(128) AS gateway_trade_no,
    status::VARCHAR(16)            AS status,
    raw_callback,
    created_at
FROM ducklake_catalog.read_order_payments();

-- 4. tickets
CREATE OR REPLACE FUNCTION ducklake_catalog.read_tickets()
RETURNS TABLE (
    id         UUID,
    issue_no   VARCHAR(32),
    user_id    UUID,
    subject    VARCHAR(200),
    content    TEXT,
    status     VARCHAR(16),
    closed_at  TIMESTAMPTZ,
    created_at TIMESTAMPTZ
)
LANGUAGE plpgsql
SET duckdb.unsafe_allow_execution_inside_functions = on
AS $$
DECLARE
    v_files TEXT;
    rec     RECORD;
BEGIN
    v_files := ducklake_catalog.parquet_file_literals('tickets');
    IF v_files IS NULL THEN
        RETURN;
    END IF;
    FOR rec IN EXECUTE
        'SELECT ' ||
        'r[''id'']::text AS id, ' ||
        'r[''issue_no'']::text AS issue_no, ' ||
        'r[''user_id'']::text AS user_id, ' ||
        'r[''subject'']::text AS subject, ' ||
        'r[''content'']::text AS content, ' ||
        'r[''status'']::text AS status, ' ||
        'r[''closed_at'']::timestamptz AS closed_at, ' ||
        'r[''created_at'']::timestamptz AS created_at ' ||
        'FROM read_parquet(ARRAY[' || v_files || ']) r'
    LOOP
        id         := rec.id::uuid;
        created_at := rec.created_at;
        IF EXISTS (
            SELECT 1 FROM ducklake_catalog.tombstones t
            WHERE t.table_name = 'tickets' AND t.row_id = rec.id::uuid AND rec.created_at < t.superseded_before
        ) THEN
            CONTINUE;
        END IF;
        issue_no  := rec.issue_no;
        user_id   := rec.user_id::uuid;
        subject   := rec.subject;
        content   := rec.content;
        status    := rec.status;
        closed_at := rec.closed_at;
        RETURN NEXT;
    END LOOP;
END;
$$;
CREATE OR REPLACE VIEW ducklake_cold.tickets AS
SELECT
    id,
    issue_no::VARCHAR(32) AS issue_no,
    user_id,
    subject::VARCHAR(200) AS subject,
    content,
    status::VARCHAR(16)   AS status,
    closed_at,
    created_at
FROM ducklake_catalog.read_tickets();

-- 5. ticket_replies
CREATE OR REPLACE FUNCTION ducklake_catalog.read_ticket_replies()
RETURNS TABLE (
    id         UUID,
    ticket_id  UUID,
    user_id    UUID,
    is_admin   BOOLEAN,
    content    TEXT,
    created_at TIMESTAMPTZ
)
LANGUAGE plpgsql
SET duckdb.unsafe_allow_execution_inside_functions = on
AS $$
DECLARE
    v_files TEXT;
    rec     RECORD;
BEGIN
    v_files := ducklake_catalog.parquet_file_literals('ticket_replies');
    IF v_files IS NULL THEN
        RETURN;
    END IF;
    FOR rec IN EXECUTE
        'SELECT ' ||
        'r[''id'']::text AS id, ' ||
        'r[''ticket_id'']::text AS ticket_id, ' ||
        'r[''user_id'']::text AS user_id, ' ||
        'r[''is_admin'']::boolean AS is_admin, ' ||
        'r[''content'']::text AS content, ' ||
        'r[''created_at'']::timestamptz AS created_at ' ||
        'FROM read_parquet(ARRAY[' || v_files || ']) r'
    LOOP
        id         := rec.id::uuid;
        created_at := rec.created_at;
        IF EXISTS (
            SELECT 1 FROM ducklake_catalog.tombstones t
            WHERE t.table_name = 'ticket_replies' AND t.row_id = rec.id::uuid AND rec.created_at < t.superseded_before
        ) THEN
            CONTINUE;
        END IF;
        ticket_id := rec.ticket_id::uuid;
        user_id   := rec.user_id::uuid;
        is_admin  := rec.is_admin;
        content   := rec.content;
        RETURN NEXT;
    END LOOP;
END;
$$;
CREATE OR REPLACE VIEW ducklake_cold.ticket_replies AS SELECT * FROM ducklake_catalog.read_ticket_replies();

-- 6. violations
CREATE OR REPLACE FUNCTION ducklake_catalog.read_violations()
RETURNS TABLE (
    id            UUID,
    photo_id      UUID,
    user_id       UUID,
    driver_id     UUID,
    reason        TEXT,
    confidence    REAL,
    raw_result    JSONB,
    review_status VARCHAR(16),
    created_at    TIMESTAMPTZ
)
LANGUAGE plpgsql
SET duckdb.unsafe_allow_execution_inside_functions = on
AS $$
DECLARE
    v_files TEXT;
    rec     RECORD;
BEGIN
    v_files := ducklake_catalog.parquet_file_literals('violations');
    IF v_files IS NULL THEN
        RETURN;
    END IF;
    FOR rec IN EXECUTE
        'SELECT ' ||
        'r[''id'']::text AS id, ' ||
        'r[''photo_id'']::text AS photo_id, ' ||
        'r[''user_id'']::text AS user_id, ' ||
        'r[''driver_id'']::text AS driver_id, ' ||
        'r[''reason'']::text AS reason, ' ||
        'r[''confidence'']::real AS confidence, ' ||
        'r[''raw_result'']::text AS raw_result, ' ||
        'r[''review_status'']::text AS review_status, ' ||
        'r[''created_at'']::timestamptz AS created_at ' ||
        'FROM read_parquet(ARRAY[' || v_files || ']) r'
    LOOP
        id         := rec.id::uuid;
        created_at := rec.created_at;
        IF EXISTS (
            SELECT 1 FROM ducklake_catalog.tombstones t
            WHERE t.table_name = 'violations' AND t.row_id = rec.id::uuid AND rec.created_at < t.superseded_before
        ) THEN
            CONTINUE;
        END IF;
        photo_id      := rec.photo_id::uuid;
        user_id       := NULLIF(rec.user_id, '')::uuid;
        driver_id     := NULLIF(rec.driver_id, '')::uuid;
        reason        := COALESCE(rec.reason, '');
        confidence    := COALESCE(rec.confidence, 0);
        raw_result    := COALESCE(NULLIF(rec.raw_result, ''), '{}')::jsonb;
        review_status := rec.review_status;
        RETURN NEXT;
    END LOOP;
END;
$$;
CREATE OR REPLACE VIEW ducklake_cold.violations AS
SELECT
    id,
    photo_id,
    user_id,
    driver_id,
    reason,
    confidence,
    raw_result,
    review_status::VARCHAR(16) AS review_status,
    created_at
FROM ducklake_catalog.read_violations();

-- 7. reports
CREATE OR REPLACE FUNCTION ducklake_catalog.read_reports()
RETURNS TABLE (
    id               UUID,
    reporter_user_id UUID,
    target_user_id   UUID,
    target_type      VARCHAR(16),
    target_id        UUID,
    reason           TEXT,
    status           VARCHAR(16),
    created_at       TIMESTAMPTZ
)
LANGUAGE plpgsql
SET duckdb.unsafe_allow_execution_inside_functions = on
AS $$
DECLARE
    v_files TEXT;
    rec     RECORD;
BEGIN
    v_files := ducklake_catalog.parquet_file_literals('reports');
    IF v_files IS NULL THEN
        RETURN;
    END IF;
    FOR rec IN EXECUTE
        'SELECT ' ||
        'r[''id'']::text AS id, ' ||
        'r[''reporter_user_id'']::text AS reporter_user_id, ' ||
        'r[''target_user_id'']::text AS target_user_id, ' ||
        'r[''target_type'']::text AS target_type, ' ||
        'r[''target_id'']::text AS target_id, ' ||
        'r[''reason'']::text AS reason, ' ||
        'r[''status'']::text AS status, ' ||
        'r[''created_at'']::timestamptz AS created_at ' ||
        'FROM read_parquet(ARRAY[' || v_files || ']) r'
    LOOP
        id         := rec.id::uuid;
        created_at := rec.created_at;
        IF EXISTS (
            SELECT 1 FROM ducklake_catalog.tombstones t
            WHERE t.table_name = 'reports' AND t.row_id = rec.id::uuid AND rec.created_at < t.superseded_before
        ) THEN
            CONTINUE;
        END IF;
        reporter_user_id := NULLIF(rec.reporter_user_id, '')::uuid;
        target_user_id   := NULLIF(rec.target_user_id, '')::uuid;
        target_type      := rec.target_type;
        target_id        := rec.target_id::uuid;
        reason           := rec.reason;
        status           := rec.status;
        RETURN NEXT;
    END LOOP;
END;
$$;
CREATE OR REPLACE VIEW ducklake_cold.reports AS
SELECT
    id,
    reporter_user_id,
    target_user_id,
    target_type::VARCHAR(16) AS target_type,
    target_id,
    reason,
    status::VARCHAR(16)      AS status,
    created_at
FROM ducklake_catalog.read_reports();

-- 8. feedbacks
CREATE OR REPLACE FUNCTION ducklake_catalog.read_feedbacks()
RETURNS TABLE (
    id         UUID,
    user_id    UUID,
    contact    VARCHAR(128),
    content    TEXT,
    status     VARCHAR(16),
    created_at TIMESTAMPTZ
)
LANGUAGE plpgsql
SET duckdb.unsafe_allow_execution_inside_functions = on
AS $$
DECLARE
    v_files TEXT;
    rec     RECORD;
BEGIN
    v_files := ducklake_catalog.parquet_file_literals('feedbacks');
    IF v_files IS NULL THEN
        RETURN;
    END IF;
    FOR rec IN EXECUTE
        'SELECT ' ||
        'r[''id'']::text AS id, ' ||
        'r[''user_id'']::text AS user_id, ' ||
        'r[''contact'']::text AS contact, ' ||
        'r[''content'']::text AS content, ' ||
        'r[''status'']::text AS status, ' ||
        'r[''created_at'']::timestamptz AS created_at ' ||
        'FROM read_parquet(ARRAY[' || v_files || ']) r'
    LOOP
        id         := rec.id::uuid;
        created_at := rec.created_at;
        IF EXISTS (
            SELECT 1 FROM ducklake_catalog.tombstones t
            WHERE t.table_name = 'feedbacks' AND t.row_id = rec.id::uuid AND rec.created_at < t.superseded_before
        ) THEN
            CONTINUE;
        END IF;
        user_id := NULLIF(rec.user_id, '')::uuid;
        contact := COALESCE(rec.contact, '');
        content := rec.content;
        status  := rec.status;
        RETURN NEXT;
    END LOOP;
END;
$$;
CREATE OR REPLACE VIEW ducklake_cold.feedbacks AS
SELECT
    id,
    user_id,
    contact::VARCHAR(128) AS contact,
    content,
    status::VARCHAR(16)   AS status,
    created_at
FROM ducklake_catalog.read_feedbacks();

-- 9. ai_tasks
CREATE OR REPLACE FUNCTION ducklake_catalog.read_ai_tasks()
RETURNS TABLE (
    id         UUID,
    user_id    UUID,
    photo_id   UUID,
    driver_id  UUID,
    task_type  VARCHAR(16),
    status     VARCHAR(16),
    result     JSONB,
    error_msg  TEXT,
    created_at TIMESTAMPTZ
)
LANGUAGE plpgsql
SET duckdb.unsafe_allow_execution_inside_functions = on
AS $$
DECLARE
    v_files TEXT;
    rec     RECORD;
BEGIN
    v_files := ducklake_catalog.parquet_file_literals('ai_tasks');
    IF v_files IS NULL THEN
        RETURN;
    END IF;
    FOR rec IN EXECUTE
        'SELECT ' ||
        'r[''id'']::text AS id, ' ||
        'r[''user_id'']::text AS user_id, ' ||
        'r[''photo_id'']::text AS photo_id, ' ||
        'r[''driver_id'']::text AS driver_id, ' ||
        'r[''task_type'']::text AS task_type, ' ||
        'r[''status'']::text AS status, ' ||
        'r[''result'']::text AS result, ' ||
        'r[''error_msg'']::text AS error_msg, ' ||
        'r[''created_at'']::timestamptz AS created_at ' ||
        'FROM read_parquet(ARRAY[' || v_files || ']) r'
    LOOP
        id         := rec.id::uuid;
        created_at := rec.created_at;
        IF EXISTS (
            SELECT 1 FROM ducklake_catalog.tombstones t
            WHERE t.table_name = 'ai_tasks' AND t.row_id = rec.id::uuid AND rec.created_at < t.superseded_before
        ) THEN
            CONTINUE;
        END IF;
        user_id   := rec.user_id::uuid;
        photo_id  := rec.photo_id::uuid;
        driver_id := rec.driver_id::uuid;
        task_type := rec.task_type;
        status    := rec.status;
        result    := COALESCE(NULLIF(rec.result, ''), '{}')::jsonb;
        error_msg := COALESCE(rec.error_msg, '');
        RETURN NEXT;
    END LOOP;
END;
$$;
CREATE OR REPLACE VIEW ducklake_cold.ai_tasks AS
SELECT
    id,
    user_id,
    photo_id,
    driver_id,
    task_type::VARCHAR(16) AS task_type,
    status::VARCHAR(16)    AS status,
    result,
    error_msg,
    created_at
FROM ducklake_catalog.read_ai_tasks();

-- 10. photo_exports
CREATE OR REPLACE FUNCTION ducklake_catalog.read_photo_exports()
RETURNS TABLE (
    id                 UUID,
    admin_user_id      UUID,
    target_user_id     UUID,
    storage_id         UUID,
    status             VARCHAR(16),
    total_photos       INT,
    processed_photos   INT,
    failed_photos      INT,
    checkpoint         JSONB,
    archive_object_key TEXT,
    archive_size_bytes BIGINT,
    error_msg          TEXT,
    created_at         TIMESTAMPTZ
)
LANGUAGE plpgsql
SET duckdb.unsafe_allow_execution_inside_functions = on
AS $$
DECLARE
    v_files TEXT;
    rec     RECORD;
BEGIN
    v_files := ducklake_catalog.parquet_file_literals('photo_exports');
    IF v_files IS NULL THEN
        RETURN;
    END IF;
    FOR rec IN EXECUTE
        'SELECT ' ||
        'r[''id'']::text AS id, ' ||
        'r[''admin_user_id'']::text AS admin_user_id, ' ||
        'r[''target_user_id'']::text AS target_user_id, ' ||
        'r[''storage_id'']::text AS storage_id, ' ||
        'r[''status'']::text AS status, ' ||
        'r[''total_photos'']::int AS total_photos, ' ||
        'r[''processed_photos'']::int AS processed_photos, ' ||
        'r[''failed_photos'']::int AS failed_photos, ' ||
        'r[''checkpoint'']::text AS checkpoint, ' ||
        'r[''archive_object_key'']::text AS archive_object_key, ' ||
        'r[''archive_size_bytes'']::bigint AS archive_size_bytes, ' ||
        'r[''error_msg'']::text AS error_msg, ' ||
        'r[''created_at'']::timestamptz AS created_at ' ||
        'FROM read_parquet(ARRAY[' || v_files || ']) r'
    LOOP
        id         := rec.id::uuid;
        created_at := rec.created_at;
        IF EXISTS (
            SELECT 1 FROM ducklake_catalog.tombstones t
            WHERE t.table_name = 'photo_exports' AND t.row_id = rec.id::uuid AND rec.created_at < t.superseded_before
        ) THEN
            CONTINUE;
        END IF;
        admin_user_id      := rec.admin_user_id::uuid;
        target_user_id     := rec.target_user_id::uuid;
        storage_id         := NULLIF(rec.storage_id, '')::uuid;
        status             := rec.status;
        total_photos       := rec.total_photos;
        processed_photos   := rec.processed_photos;
        failed_photos      := rec.failed_photos;
        checkpoint         := COALESCE(NULLIF(rec.checkpoint, ''), '{}')::jsonb;
        archive_object_key := COALESCE(rec.archive_object_key, '');
        archive_size_bytes := rec.archive_size_bytes;
        error_msg          := COALESCE(rec.error_msg, '');
        RETURN NEXT;
    END LOOP;
END;
$$;
CREATE OR REPLACE VIEW ducklake_cold.photo_exports AS
SELECT
    id,
    admin_user_id,
    target_user_id,
    storage_id,
    status::VARCHAR(16) AS status,
    total_photos,
    processed_photos,
    failed_photos,
    checkpoint,
    archive_object_key,
    archive_size_bytes,
    error_msg,
    created_at
FROM ducklake_catalog.read_photo_exports();

-- 11. admin_exports
CREATE OR REPLACE FUNCTION ducklake_catalog.read_admin_exports()
RETURNS TABLE (
    id            UUID,
    admin_user_id UUID,
    resource_type VARCHAR(32),
    format        VARCHAR(8),
    file_path     TEXT,
    status        VARCHAR(16),
    expires_at    TIMESTAMPTZ,
    created_at    TIMESTAMPTZ
)
LANGUAGE plpgsql
SET duckdb.unsafe_allow_execution_inside_functions = on
AS $$
DECLARE
    v_files TEXT;
    rec     RECORD;
BEGIN
    v_files := ducklake_catalog.parquet_file_literals('admin_exports');
    IF v_files IS NULL THEN
        RETURN;
    END IF;
    FOR rec IN EXECUTE
        'SELECT ' ||
        'r[''id'']::text AS id, ' ||
        'r[''admin_user_id'']::text AS admin_user_id, ' ||
        'r[''resource_type'']::text AS resource_type, ' ||
        'r[''format'']::text AS format, ' ||
        'r[''file_path'']::text AS file_path, ' ||
        'r[''status'']::text AS status, ' ||
        'r[''expires_at'']::timestamptz AS expires_at, ' ||
        'r[''created_at'']::timestamptz AS created_at ' ||
        'FROM read_parquet(ARRAY[' || v_files || ']) r'
    LOOP
        id         := rec.id::uuid;
        created_at := rec.created_at;
        IF EXISTS (
            SELECT 1 FROM ducklake_catalog.tombstones t
            WHERE t.table_name = 'admin_exports' AND t.row_id = rec.id::uuid AND rec.created_at < t.superseded_before
        ) THEN
            CONTINUE;
        END IF;
        admin_user_id := rec.admin_user_id::uuid;
        resource_type := rec.resource_type;
        format        := rec.format;
        file_path     := COALESCE(rec.file_path, '');
        status        := rec.status;
        expires_at    := rec.expires_at;
        RETURN NEXT;
    END LOOP;
END;
$$;
CREATE OR REPLACE VIEW ducklake_cold.admin_exports AS
SELECT
    id,
    admin_user_id,
    resource_type::VARCHAR(32) AS resource_type,
    format::VARCHAR(8)         AS format,
    file_path,
    status::VARCHAR(16)        AS status,
    expires_at,
    created_at
FROM ducklake_catalog.read_admin_exports();

-- 12. notifications
CREATE OR REPLACE FUNCTION ducklake_catalog.read_notifications()
RETURNS TABLE (
    id         UUID,
    user_id    UUID,
    type       VARCHAR(64),
    data       JSONB,
    read_at    TIMESTAMPTZ,
    created_at TIMESTAMPTZ
)
LANGUAGE plpgsql
SET duckdb.unsafe_allow_execution_inside_functions = on
AS $$
DECLARE
    v_files TEXT;
    rec     RECORD;
BEGIN
    v_files := ducklake_catalog.parquet_file_literals('notifications');
    IF v_files IS NULL THEN
        RETURN;
    END IF;
    FOR rec IN EXECUTE
        'SELECT ' ||
        'r[''id'']::text AS id, ' ||
        'r[''user_id'']::text AS user_id, ' ||
        'r[''type'']::text AS type, ' ||
        'r[''data'']::text AS data, ' ||
        'r[''read_at'']::timestamptz AS read_at, ' ||
        'r[''created_at'']::timestamptz AS created_at ' ||
        'FROM read_parquet(ARRAY[' || v_files || ']) r'
    LOOP
        id         := rec.id::uuid;
        created_at := rec.created_at;
        IF EXISTS (
            SELECT 1 FROM ducklake_catalog.tombstones t
            WHERE t.table_name = 'notifications' AND t.row_id = rec.id::uuid AND rec.created_at < t.superseded_before
        ) THEN
            CONTINUE;
        END IF;
        user_id := rec.user_id::uuid;
        type    := rec.type;
        data    := COALESCE(NULLIF(rec.data, ''), '{}')::jsonb;
        read_at := rec.read_at;
        RETURN NEXT;
    END LOOP;
END;
$$;
CREATE OR REPLACE VIEW ducklake_cold.notifications AS
SELECT
    id,
    user_id,
    type::VARCHAR(64) AS type,
    data,
    read_at,
    created_at
FROM ducklake_catalog.read_notifications();

-- ============================================================================
-- Tier 3 Cold Readers (ducklake_catalog.read_*) + ducklake_cold.* Views
-- ============================================================================

-- 13. photo_access_logs
CREATE OR REPLACE FUNCTION ducklake_catalog.read_photo_access_logs()
RETURNS TABLE (
    accessed_at        TIMESTAMPTZ,
    photo_id           UUID,
    user_id            UUID,
    storage_id         UUID,
    bytes_sent         BIGINT,
    referer_domain     VARCHAR(255),
    status_code        SMALLINT,
    client_ip          INET,
    is_cloud_processed BOOLEAN
)
LANGUAGE plpgsql
SET duckdb.unsafe_allow_execution_inside_functions = on
AS $$
DECLARE
    v_files TEXT;
    rec     RECORD;
BEGIN
    v_files := ducklake_catalog.parquet_file_literals('photo_access_logs');
    IF v_files IS NULL THEN
        RETURN;
    END IF;
    FOR rec IN EXECUTE
        'SELECT ' ||
        'r[''accessed_at'']::timestamptz AS accessed_at, ' ||
        'r[''photo_id'']::text AS photo_id, ' ||
        'r[''user_id'']::text AS user_id, ' ||
        'r[''storage_id'']::text AS storage_id, ' ||
        'r[''bytes_sent'']::bigint AS bytes_sent, ' ||
        'r[''referer_domain'']::text AS referer_domain, ' ||
        'r[''status_code'']::smallint AS status_code, ' ||
        'r[''client_ip'']::text AS client_ip, ' ||
        'r[''is_cloud_processed'']::boolean AS is_cloud_processed ' ||
        'FROM read_parquet(ARRAY[' || v_files || ']) r'
    LOOP
        accessed_at        := rec.accessed_at;
        photo_id           := rec.photo_id::uuid;
        user_id            := NULLIF(rec.user_id, '')::uuid;
        storage_id         := rec.storage_id::uuid;
        bytes_sent         := rec.bytes_sent;
        referer_domain     := COALESCE(rec.referer_domain, '');
        status_code        := rec.status_code;
        client_ip          := NULLIF(rec.client_ip, '')::inet;
        is_cloud_processed := rec.is_cloud_processed;
        RETURN NEXT;
    END LOOP;
END;
$$;
CREATE OR REPLACE VIEW ducklake_cold.photo_access_logs AS
SELECT
    accessed_at,
    photo_id,
    user_id,
    storage_id,
    bytes_sent,
    referer_domain::VARCHAR(255) AS referer_domain,
    status_code,
    client_ip,
    is_cloud_processed
FROM ducklake_catalog.read_photo_access_logs();

-- 14. audit_logs
CREATE OR REPLACE FUNCTION ducklake_catalog.read_audit_logs()
RETURNS TABLE (
    occurred_at TIMESTAMPTZ,
    actor_id    UUID,
    actor_role  VARCHAR(16),
    action      VARCHAR(64),
    target_type VARCHAR(32),
    target_id   VARCHAR(64),
    ip          INET,
    detail      JSONB
)
LANGUAGE plpgsql
SET duckdb.unsafe_allow_execution_inside_functions = on
AS $$
DECLARE
    v_files TEXT;
    rec     RECORD;
BEGIN
    v_files := ducklake_catalog.parquet_file_literals('audit_logs');
    IF v_files IS NULL THEN
        RETURN;
    END IF;
    FOR rec IN EXECUTE
        'SELECT ' ||
        'r[''occurred_at'']::timestamptz AS occurred_at, ' ||
        'r[''actor_id'']::text AS actor_id, ' ||
        'r[''actor_role'']::text AS actor_role, ' ||
        'r[''action'']::text AS action, ' ||
        'r[''target_type'']::text AS target_type, ' ||
        'r[''target_id'']::text AS target_id, ' ||
        'r[''ip'']::text AS ip, ' ||
        'r[''detail'']::text AS detail ' ||
        'FROM read_parquet(ARRAY[' || v_files || ']) r'
    LOOP
        occurred_at := rec.occurred_at;
        actor_id    := NULLIF(rec.actor_id, '')::uuid;
        actor_role  := COALESCE(rec.actor_role, 'guest');
        action      := rec.action;
        target_type := COALESCE(rec.target_type, '');
        target_id   := COALESCE(rec.target_id, '');
        ip          := NULLIF(rec.ip, '')::inet;
        detail      := COALESCE(NULLIF(rec.detail, ''), '{}')::jsonb;
        RETURN NEXT;
    END LOOP;
END;
$$;
CREATE OR REPLACE VIEW ducklake_cold.audit_logs AS
SELECT
    occurred_at,
    actor_id,
    actor_role::VARCHAR(16)  AS actor_role,
    action::VARCHAR(64)      AS action,
    target_type::VARCHAR(32) AS target_type,
    target_id::VARCHAR(64)   AS target_id,
    ip,
    detail
FROM ducklake_catalog.read_audit_logs();

-- 15. billing_usage_rollups
CREATE OR REPLACE FUNCTION ducklake_catalog.read_billing_usage_rollups()
RETURNS TABLE (
    bucket_time   TIMESTAMPTZ,
    user_id       UUID,
    group_id      UUID,
    storage_id    UUID,
    upload_count  BIGINT,
    bytes_in      BIGINT,
    bytes_out     BIGINT,
    request_count BIGINT
)
LANGUAGE plpgsql
SET duckdb.unsafe_allow_execution_inside_functions = on
AS $$
DECLARE
    v_files TEXT;
    rec     RECORD;
BEGIN
    v_files := ducklake_catalog.parquet_file_literals('billing_usage_rollups');
    IF v_files IS NULL THEN
        RETURN;
    END IF;
    FOR rec IN EXECUTE
        'SELECT ' ||
        'r[''bucket_time'']::timestamptz AS bucket_time, ' ||
        'r[''user_id'']::text AS user_id, ' ||
        'r[''group_id'']::text AS group_id, ' ||
        'r[''storage_id'']::text AS storage_id, ' ||
        'r[''upload_count'']::bigint AS upload_count, ' ||
        'r[''bytes_in'']::bigint AS bytes_in, ' ||
        'r[''bytes_out'']::bigint AS bytes_out, ' ||
        'r[''request_count'']::bigint AS request_count ' ||
        'FROM read_parquet(ARRAY[' || v_files || ']) r'
    LOOP
        bucket_time   := rec.bucket_time;
        user_id       := NULLIF(rec.user_id, '')::uuid;
        group_id      := NULLIF(rec.group_id, '')::uuid;
        storage_id    := NULLIF(rec.storage_id, '')::uuid;
        upload_count  := rec.upload_count;
        bytes_in      := rec.bytes_in;
        bytes_out     := rec.bytes_out;
        request_count := rec.request_count;
        RETURN NEXT;
    END LOOP;
END;
$$;
CREATE OR REPLACE VIEW ducklake_cold.billing_usage_rollups AS SELECT * FROM ducklake_catalog.read_billing_usage_rollups();

-- ============================================================================
-- Upgrade all 15 v_* Transparent Watermark UNION ALL Views (Blueprint 3.6)
-- ============================================================================

CREATE OR REPLACE VIEW v_photo_details AS
SELECT h.*, true AS is_hot
FROM photo_details_hot h
WHERE h.created_at >= (SELECT cold_before FROM tiering_watermarks WHERE table_name = 'photo_details')
UNION ALL
SELECT c.*, false AS is_hot
FROM ducklake_cold.photo_details c
WHERE c.created_at < (SELECT cold_before FROM tiering_watermarks WHERE table_name = 'photo_details');

CREATE OR REPLACE VIEW v_orders AS
SELECT h.*, true AS is_hot
FROM orders_hot h
WHERE h.created_at >= (SELECT cold_before FROM tiering_watermarks WHERE table_name = 'orders')
UNION ALL
SELECT c.*, false AS is_hot
FROM ducklake_cold.orders c
WHERE c.created_at < (SELECT cold_before FROM tiering_watermarks WHERE table_name = 'orders');

CREATE OR REPLACE VIEW v_order_payments AS
SELECT h.*, true AS is_hot
FROM order_payments_hot h
WHERE h.created_at >= (SELECT cold_before FROM tiering_watermarks WHERE table_name = 'order_payments')
UNION ALL
SELECT c.*, false AS is_hot
FROM ducklake_cold.order_payments c
WHERE c.created_at < (SELECT cold_before FROM tiering_watermarks WHERE table_name = 'order_payments');

CREATE OR REPLACE VIEW v_tickets AS
SELECT h.*, true AS is_hot
FROM tickets_hot h
WHERE h.created_at >= (SELECT cold_before FROM tiering_watermarks WHERE table_name = 'tickets')
UNION ALL
SELECT c.*, false AS is_hot
FROM ducklake_cold.tickets c
WHERE c.created_at < (SELECT cold_before FROM tiering_watermarks WHERE table_name = 'tickets');

CREATE OR REPLACE VIEW v_ticket_replies AS
SELECT h.*, true AS is_hot
FROM ticket_replies_hot h
WHERE h.created_at >= (SELECT cold_before FROM tiering_watermarks WHERE table_name = 'ticket_replies')
UNION ALL
SELECT c.*, false AS is_hot
FROM ducklake_cold.ticket_replies c
WHERE c.created_at < (SELECT cold_before FROM tiering_watermarks WHERE table_name = 'ticket_replies');

CREATE OR REPLACE VIEW v_violations AS
SELECT h.*, true AS is_hot
FROM violations_hot h
WHERE h.created_at >= (SELECT cold_before FROM tiering_watermarks WHERE table_name = 'violations')
UNION ALL
SELECT c.*, false AS is_hot
FROM ducklake_cold.violations c
WHERE c.created_at < (SELECT cold_before FROM tiering_watermarks WHERE table_name = 'violations');

CREATE OR REPLACE VIEW v_reports AS
SELECT h.*, true AS is_hot
FROM reports_hot h
WHERE h.created_at >= (SELECT cold_before FROM tiering_watermarks WHERE table_name = 'reports')
UNION ALL
SELECT c.*, false AS is_hot
FROM ducklake_cold.reports c
WHERE c.created_at < (SELECT cold_before FROM tiering_watermarks WHERE table_name = 'reports');

CREATE OR REPLACE VIEW v_feedbacks AS
SELECT h.*, true AS is_hot
FROM feedbacks_hot h
WHERE h.created_at >= (SELECT cold_before FROM tiering_watermarks WHERE table_name = 'feedbacks')
UNION ALL
SELECT c.*, false AS is_hot
FROM ducklake_cold.feedbacks c
WHERE c.created_at < (SELECT cold_before FROM tiering_watermarks WHERE table_name = 'feedbacks');

CREATE OR REPLACE VIEW v_ai_tasks AS
SELECT h.*, true AS is_hot
FROM ai_tasks_hot h
WHERE h.created_at >= (SELECT cold_before FROM tiering_watermarks WHERE table_name = 'ai_tasks')
UNION ALL
SELECT c.*, false AS is_hot
FROM ducklake_cold.ai_tasks c
WHERE c.created_at < (SELECT cold_before FROM tiering_watermarks WHERE table_name = 'ai_tasks');

CREATE OR REPLACE VIEW v_photo_exports AS
SELECT h.*, true AS is_hot
FROM photo_exports_hot h
WHERE h.created_at >= (SELECT cold_before FROM tiering_watermarks WHERE table_name = 'photo_exports')
UNION ALL
SELECT c.*, false AS is_hot
FROM ducklake_cold.photo_exports c
WHERE c.created_at < (SELECT cold_before FROM tiering_watermarks WHERE table_name = 'photo_exports');

CREATE OR REPLACE VIEW v_admin_exports AS
SELECT h.*, true AS is_hot
FROM admin_exports_hot h
WHERE h.created_at >= (SELECT cold_before FROM tiering_watermarks WHERE table_name = 'admin_exports')
UNION ALL
SELECT c.*, false AS is_hot
FROM ducklake_cold.admin_exports c
WHERE c.created_at < (SELECT cold_before FROM tiering_watermarks WHERE table_name = 'admin_exports');

CREATE OR REPLACE VIEW v_notifications AS
SELECT h.*, true AS is_hot
FROM notifications_hot h
WHERE h.created_at >= (SELECT cold_before FROM tiering_watermarks WHERE table_name = 'notifications')
UNION ALL
SELECT c.*, false AS is_hot
FROM ducklake_cold.notifications c
WHERE c.created_at < (SELECT cold_before FROM tiering_watermarks WHERE table_name = 'notifications');

CREATE OR REPLACE VIEW v_photo_access_logs AS
SELECT h.*, true AS is_hot
FROM photo_access_logs_hot h
WHERE h.accessed_at >= (SELECT cold_before FROM tiering_watermarks WHERE table_name = 'photo_access_logs')
UNION ALL
SELECT c.*, false AS is_hot
FROM ducklake_cold.photo_access_logs c
WHERE c.accessed_at < (SELECT cold_before FROM tiering_watermarks WHERE table_name = 'photo_access_logs');

CREATE OR REPLACE VIEW v_audit_logs AS
SELECT h.*, true AS is_hot
FROM audit_logs_hot h
WHERE h.occurred_at >= (SELECT cold_before FROM tiering_watermarks WHERE table_name = 'audit_logs')
UNION ALL
SELECT c.*, false AS is_hot
FROM ducklake_cold.audit_logs c
WHERE c.occurred_at < (SELECT cold_before FROM tiering_watermarks WHERE table_name = 'audit_logs');

CREATE OR REPLACE VIEW v_billing_usage_rollups AS
SELECT h.*, true AS is_hot
FROM billing_usage_rollups_hot h
WHERE h.bucket_time >= (SELECT cold_before FROM tiering_watermarks WHERE table_name = 'billing_usage_rollups')
UNION ALL
SELECT c.*, false AS is_hot
FROM ducklake_cold.billing_usage_rollups c
WHERE c.bucket_time < (SELECT cold_before FROM tiering_watermarks WHERE table_name = 'billing_usage_rollups');

UPDATE tiering_watermarks SET ducklake_enabled = true;
