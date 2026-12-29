-- Oh-My-Images Migration 0006: DuckLake DETACH CONCURRENTLY Read Visibility Bridge
-- Closes the invisible-row window across all 15 v_* views between DETACH PARTITION ... CONCURRENTLY
-- internal Tx1/Tx2 (inhdetachpending / pg_inherits removal) and Step 4 watermark commit.

-- 1. photo_details (TimeColumn: created_at)
CREATE OR REPLACE FUNCTION tiering_read_detaching_photo_details()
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
    created_at     TIMESTAMPTZ,
    is_hot         BOOLEAN
)
LANGUAGE plpgsql
STABLE
AS $$
DECLARE
    v_detaching          TEXT;
    v_cold_before        TIMESTAMPTZ;
    v_still_normal_child BOOLEAN;
BEGIN
    SELECT COALESCE(w.detaching_partition, ''), w.cold_before
    INTO v_detaching, v_cold_before
    FROM tiering_watermarks w
    WHERE w.table_name = 'photo_details';

    IF v_detaching IS NULL OR v_detaching = '' THEN
        RETURN;
    END IF;

    SELECT EXISTS (
        SELECT 1
        FROM pg_inherits i
        JOIN pg_class c ON c.oid = i.inhrelid
        JOIN pg_namespace n ON n.oid = c.relnamespace
        WHERE n.nspname = current_schema()
          AND c.relname = v_detaching
          AND NOT i.inhdetachpending
    ) INTO v_still_normal_child;

    IF v_still_normal_child THEN
        RETURN;
    END IF;

    IF to_regclass(format('%I.%I', current_schema(), v_detaching)) IS NULL THEN
        RETURN;
    END IF;

    RETURN QUERY EXECUTE format(
        'SELECT t.photo_id, t.user_id, t.original_name, t.title, t.description, t.raw_exif, t.ai_description, t.upload_ip, t.user_agent, t.created_at, true AS is_hot FROM %I.%I t WHERE t.created_at >= $1',
        current_schema(), v_detaching
    ) USING v_cold_before;
END;
$$;

CREATE OR REPLACE VIEW v_photo_details AS
SELECT h.*, true AS is_hot
FROM photo_details_hot h
WHERE h.created_at >= (SELECT cold_before FROM tiering_watermarks WHERE table_name = 'photo_details')
UNION ALL
SELECT
    d.photo_id,
    d.user_id,
    d.original_name::VARCHAR(255) AS original_name,
    d.title::VARCHAR(255)         AS title,
    d.description,
    d.raw_exif,
    d.ai_description,
    d.upload_ip,
    d.user_agent,
    d.created_at,
    d.is_hot
FROM tiering_read_detaching_photo_details() d
UNION ALL
SELECT c.*, false AS is_hot
FROM ducklake_cold.photo_details c
WHERE c.created_at < (SELECT cold_before FROM tiering_watermarks WHERE table_name = 'photo_details');

-- 2. orders (TimeColumn: created_at)
CREATE OR REPLACE FUNCTION tiering_read_detaching_orders()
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
    created_at     TIMESTAMPTZ,
    is_hot         BOOLEAN
)
LANGUAGE plpgsql
STABLE
AS $$
DECLARE
    v_detaching          TEXT;
    v_cold_before        TIMESTAMPTZ;
    v_still_normal_child BOOLEAN;
BEGIN
    SELECT COALESCE(w.detaching_partition, ''), w.cold_before
    INTO v_detaching, v_cold_before
    FROM tiering_watermarks w
    WHERE w.table_name = 'orders';

    IF v_detaching IS NULL OR v_detaching = '' THEN
        RETURN;
    END IF;

    SELECT EXISTS (
        SELECT 1
        FROM pg_inherits i
        JOIN pg_class c ON c.oid = i.inhrelid
        JOIN pg_namespace n ON n.oid = c.relnamespace
        WHERE n.nspname = current_schema()
          AND c.relname = v_detaching
          AND NOT i.inhdetachpending
    ) INTO v_still_normal_child;

    IF v_still_normal_child THEN
        RETURN;
    END IF;

    IF to_regclass(format('%I.%I', current_schema(), v_detaching)) IS NULL THEN
        RETURN;
    END IF;

    RETURN QUERY EXECUTE format(
        'SELECT t.id, t.trade_no, t.user_id, t.plan_id, t.plan_price_id, t.coupon_id, t.amount_cents, t.discount_cents, t.payable_cents, t.currency, t.status, t.paid_at, t.expires_at, t.created_at, true AS is_hot FROM %I.%I t WHERE t.created_at >= $1',
        current_schema(), v_detaching
    ) USING v_cold_before;
END;
$$;

CREATE OR REPLACE VIEW v_orders AS
SELECT h.*, true AS is_hot
FROM orders_hot h
WHERE h.created_at >= (SELECT cold_before FROM tiering_watermarks WHERE table_name = 'orders')
UNION ALL
SELECT
    d.id,
    d.trade_no::VARCHAR(64) AS trade_no,
    d.user_id,
    d.plan_id,
    d.plan_price_id,
    d.coupon_id,
    d.amount_cents,
    d.discount_cents,
    d.payable_cents,
    d.currency::VARCHAR(8)  AS currency,
    d.status::VARCHAR(16)   AS status,
    d.paid_at,
    d.expires_at,
    d.created_at,
    d.is_hot
FROM tiering_read_detaching_orders() d
UNION ALL
SELECT c.*, false AS is_hot
FROM ducklake_cold.orders c
WHERE c.created_at < (SELECT cold_before FROM tiering_watermarks WHERE table_name = 'orders');

-- 3. order_payments (TimeColumn: created_at)
CREATE OR REPLACE FUNCTION tiering_read_detaching_order_payments()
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
    created_at       TIMESTAMPTZ,
    is_hot           BOOLEAN
)
LANGUAGE plpgsql
STABLE
AS $$
DECLARE
    v_detaching          TEXT;
    v_cold_before        TIMESTAMPTZ;
    v_still_normal_child BOOLEAN;
BEGIN
    SELECT COALESCE(w.detaching_partition, ''), w.cold_before
    INTO v_detaching, v_cold_before
    FROM tiering_watermarks w
    WHERE w.table_name = 'order_payments';

    IF v_detaching IS NULL OR v_detaching = '' THEN
        RETURN;
    END IF;

    SELECT EXISTS (
        SELECT 1
        FROM pg_inherits i
        JOIN pg_class c ON c.oid = i.inhrelid
        JOIN pg_namespace n ON n.oid = c.relnamespace
        WHERE n.nspname = current_schema()
          AND c.relname = v_detaching
          AND NOT i.inhdetachpending
    ) INTO v_still_normal_child;

    IF v_still_normal_child THEN
        RETURN;
    END IF;

    IF to_regclass(format('%I.%I', current_schema(), v_detaching)) IS NULL THEN
        RETURN;
    END IF;

    RETURN QUERY EXECUTE format(
        'SELECT t.id, t.order_id, t.trade_no, t.payment_no, t.driver_id, t.channel, t.expected_cents, t.actual_cents, t.gateway_trade_no, t.status, t.raw_callback, t.created_at, true AS is_hot FROM %I.%I t WHERE t.created_at >= $1',
        current_schema(), v_detaching
    ) USING v_cold_before;
END;
$$;

CREATE OR REPLACE VIEW v_order_payments AS
SELECT h.*, true AS is_hot
FROM order_payments_hot h
WHERE h.created_at >= (SELECT cold_before FROM tiering_watermarks WHERE table_name = 'order_payments')
UNION ALL
SELECT
    d.id,
    d.order_id,
    d.trade_no::VARCHAR(64)          AS trade_no,
    d.payment_no::VARCHAR(64)        AS payment_no,
    d.driver_id,
    d.channel::VARCHAR(32)           AS channel,
    d.expected_cents,
    d.actual_cents,
    d.gateway_trade_no::VARCHAR(128) AS gateway_trade_no,
    d.status::VARCHAR(16)            AS status,
    d.raw_callback,
    d.created_at,
    d.is_hot
FROM tiering_read_detaching_order_payments() d
UNION ALL
SELECT c.*, false AS is_hot
FROM ducklake_cold.order_payments c
WHERE c.created_at < (SELECT cold_before FROM tiering_watermarks WHERE table_name = 'order_payments');

-- 4. tickets (TimeColumn: created_at)
CREATE OR REPLACE FUNCTION tiering_read_detaching_tickets()
RETURNS TABLE (
    id         UUID,
    issue_no   VARCHAR(32),
    user_id    UUID,
    subject    VARCHAR(200),
    content    TEXT,
    status     VARCHAR(16),
    closed_at  TIMESTAMPTZ,
    created_at TIMESTAMPTZ,
    is_hot     BOOLEAN
)
LANGUAGE plpgsql
STABLE
AS $$
DECLARE
    v_detaching          TEXT;
    v_cold_before        TIMESTAMPTZ;
    v_still_normal_child BOOLEAN;
BEGIN
    SELECT COALESCE(w.detaching_partition, ''), w.cold_before
    INTO v_detaching, v_cold_before
    FROM tiering_watermarks w
    WHERE w.table_name = 'tickets';

    IF v_detaching IS NULL OR v_detaching = '' THEN
        RETURN;
    END IF;

    SELECT EXISTS (
        SELECT 1
        FROM pg_inherits i
        JOIN pg_class c ON c.oid = i.inhrelid
        JOIN pg_namespace n ON n.oid = c.relnamespace
        WHERE n.nspname = current_schema()
          AND c.relname = v_detaching
          AND NOT i.inhdetachpending
    ) INTO v_still_normal_child;

    IF v_still_normal_child THEN
        RETURN;
    END IF;

    IF to_regclass(format('%I.%I', current_schema(), v_detaching)) IS NULL THEN
        RETURN;
    END IF;

    RETURN QUERY EXECUTE format(
        'SELECT t.id, t.issue_no, t.user_id, t.subject, t.content, t.status, t.closed_at, t.created_at, true AS is_hot FROM %I.%I t WHERE t.created_at >= $1',
        current_schema(), v_detaching
    ) USING v_cold_before;
END;
$$;

CREATE OR REPLACE VIEW v_tickets AS
SELECT h.*, true AS is_hot
FROM tickets_hot h
WHERE h.created_at >= (SELECT cold_before FROM tiering_watermarks WHERE table_name = 'tickets')
UNION ALL
SELECT
    d.id,
    d.issue_no::VARCHAR(32) AS issue_no,
    d.user_id,
    d.subject::VARCHAR(200) AS subject,
    d.content,
    d.status::VARCHAR(16)   AS status,
    d.closed_at,
    d.created_at,
    d.is_hot
FROM tiering_read_detaching_tickets() d
UNION ALL
SELECT c.*, false AS is_hot
FROM ducklake_cold.tickets c
WHERE c.created_at < (SELECT cold_before FROM tiering_watermarks WHERE table_name = 'tickets');

-- 5. ticket_replies (TimeColumn: created_at)
CREATE OR REPLACE FUNCTION tiering_read_detaching_ticket_replies()
RETURNS TABLE (
    id         UUID,
    ticket_id  UUID,
    user_id    UUID,
    is_admin   BOOLEAN,
    content    TEXT,
    created_at TIMESTAMPTZ,
    is_hot     BOOLEAN
)
LANGUAGE plpgsql
STABLE
AS $$
DECLARE
    v_detaching          TEXT;
    v_cold_before        TIMESTAMPTZ;
    v_still_normal_child BOOLEAN;
BEGIN
    SELECT COALESCE(w.detaching_partition, ''), w.cold_before
    INTO v_detaching, v_cold_before
    FROM tiering_watermarks w
    WHERE w.table_name = 'ticket_replies';

    IF v_detaching IS NULL OR v_detaching = '' THEN
        RETURN;
    END IF;

    SELECT EXISTS (
        SELECT 1
        FROM pg_inherits i
        JOIN pg_class c ON c.oid = i.inhrelid
        JOIN pg_namespace n ON n.oid = c.relnamespace
        WHERE n.nspname = current_schema()
          AND c.relname = v_detaching
          AND NOT i.inhdetachpending
    ) INTO v_still_normal_child;

    IF v_still_normal_child THEN
        RETURN;
    END IF;

    IF to_regclass(format('%I.%I', current_schema(), v_detaching)) IS NULL THEN
        RETURN;
    END IF;

    RETURN QUERY EXECUTE format(
        'SELECT t.id, t.ticket_id, t.user_id, t.is_admin, t.content, t.created_at, true AS is_hot FROM %I.%I t WHERE t.created_at >= $1',
        current_schema(), v_detaching
    ) USING v_cold_before;
END;
$$;

CREATE OR REPLACE VIEW v_ticket_replies AS
SELECT h.*, true AS is_hot
FROM ticket_replies_hot h
WHERE h.created_at >= (SELECT cold_before FROM tiering_watermarks WHERE table_name = 'ticket_replies')
UNION ALL
SELECT
    d.id,
    d.ticket_id,
    d.user_id,
    d.is_admin,
    d.content,
    d.created_at,
    d.is_hot
FROM tiering_read_detaching_ticket_replies() d
UNION ALL
SELECT c.*, false AS is_hot
FROM ducklake_cold.ticket_replies c
WHERE c.created_at < (SELECT cold_before FROM tiering_watermarks WHERE table_name = 'ticket_replies');

-- 6. violations (TimeColumn: created_at)
CREATE OR REPLACE FUNCTION tiering_read_detaching_violations()
RETURNS TABLE (
    id            UUID,
    photo_id      UUID,
    user_id       UUID,
    driver_id     UUID,
    reason        TEXT,
    confidence    REAL,
    raw_result    JSONB,
    review_status VARCHAR(16),
    created_at    TIMESTAMPTZ,
    is_hot        BOOLEAN
)
LANGUAGE plpgsql
STABLE
AS $$
DECLARE
    v_detaching          TEXT;
    v_cold_before        TIMESTAMPTZ;
    v_still_normal_child BOOLEAN;
BEGIN
    SELECT COALESCE(w.detaching_partition, ''), w.cold_before
    INTO v_detaching, v_cold_before
    FROM tiering_watermarks w
    WHERE w.table_name = 'violations';

    IF v_detaching IS NULL OR v_detaching = '' THEN
        RETURN;
    END IF;

    SELECT EXISTS (
        SELECT 1
        FROM pg_inherits i
        JOIN pg_class c ON c.oid = i.inhrelid
        JOIN pg_namespace n ON n.oid = c.relnamespace
        WHERE n.nspname = current_schema()
          AND c.relname = v_detaching
          AND NOT i.inhdetachpending
    ) INTO v_still_normal_child;

    IF v_still_normal_child THEN
        RETURN;
    END IF;

    IF to_regclass(format('%I.%I', current_schema(), v_detaching)) IS NULL THEN
        RETURN;
    END IF;

    RETURN QUERY EXECUTE format(
        'SELECT t.id, t.photo_id, t.user_id, t.driver_id, t.reason, t.confidence, t.raw_result, t.review_status, t.created_at, true AS is_hot FROM %I.%I t WHERE t.created_at >= $1',
        current_schema(), v_detaching
    ) USING v_cold_before;
END;
$$;

CREATE OR REPLACE VIEW v_violations AS
SELECT h.*, true AS is_hot
FROM violations_hot h
WHERE h.created_at >= (SELECT cold_before FROM tiering_watermarks WHERE table_name = 'violations')
UNION ALL
SELECT
    d.id,
    d.photo_id,
    d.user_id,
    d.driver_id,
    d.reason,
    d.confidence,
    d.raw_result,
    d.review_status::VARCHAR(16) AS review_status,
    d.created_at,
    d.is_hot
FROM tiering_read_detaching_violations() d
UNION ALL
SELECT c.*, false AS is_hot
FROM ducklake_cold.violations c
WHERE c.created_at < (SELECT cold_before FROM tiering_watermarks WHERE table_name = 'violations');

-- 7. reports (TimeColumn: created_at)
CREATE OR REPLACE FUNCTION tiering_read_detaching_reports()
RETURNS TABLE (
    id               UUID,
    reporter_user_id UUID,
    target_user_id   UUID,
    target_type      VARCHAR(16),
    target_id        UUID,
    reason           TEXT,
    status           VARCHAR(16),
    created_at       TIMESTAMPTZ,
    is_hot           BOOLEAN
)
LANGUAGE plpgsql
STABLE
AS $$
DECLARE
    v_detaching          TEXT;
    v_cold_before        TIMESTAMPTZ;
    v_still_normal_child BOOLEAN;
BEGIN
    SELECT COALESCE(w.detaching_partition, ''), w.cold_before
    INTO v_detaching, v_cold_before
    FROM tiering_watermarks w
    WHERE w.table_name = 'reports';

    IF v_detaching IS NULL OR v_detaching = '' THEN
        RETURN;
    END IF;

    SELECT EXISTS (
        SELECT 1
        FROM pg_inherits i
        JOIN pg_class c ON c.oid = i.inhrelid
        JOIN pg_namespace n ON n.oid = c.relnamespace
        WHERE n.nspname = current_schema()
          AND c.relname = v_detaching
          AND NOT i.inhdetachpending
    ) INTO v_still_normal_child;

    IF v_still_normal_child THEN
        RETURN;
    END IF;

    IF to_regclass(format('%I.%I', current_schema(), v_detaching)) IS NULL THEN
        RETURN;
    END IF;

    RETURN QUERY EXECUTE format(
        'SELECT t.id, t.reporter_user_id, t.target_user_id, t.target_type, t.target_id, t.reason, t.status, t.created_at, true AS is_hot FROM %I.%I t WHERE t.created_at >= $1',
        current_schema(), v_detaching
    ) USING v_cold_before;
END;
$$;

CREATE OR REPLACE VIEW v_reports AS
SELECT h.*, true AS is_hot
FROM reports_hot h
WHERE h.created_at >= (SELECT cold_before FROM tiering_watermarks WHERE table_name = 'reports')
UNION ALL
SELECT
    d.id,
    d.reporter_user_id,
    d.target_user_id,
    d.target_type::VARCHAR(16) AS target_type,
    d.target_id,
    d.reason,
    d.status::VARCHAR(16)      AS status,
    d.created_at,
    d.is_hot
FROM tiering_read_detaching_reports() d
UNION ALL
SELECT c.*, false AS is_hot
FROM ducklake_cold.reports c
WHERE c.created_at < (SELECT cold_before FROM tiering_watermarks WHERE table_name = 'reports');

-- 8. feedbacks (TimeColumn: created_at)
CREATE OR REPLACE FUNCTION tiering_read_detaching_feedbacks()
RETURNS TABLE (
    id         UUID,
    user_id    UUID,
    contact    VARCHAR(128),
    content    TEXT,
    status     VARCHAR(16),
    created_at TIMESTAMPTZ,
    is_hot     BOOLEAN
)
LANGUAGE plpgsql
STABLE
AS $$
DECLARE
    v_detaching          TEXT;
    v_cold_before        TIMESTAMPTZ;
    v_still_normal_child BOOLEAN;
BEGIN
    SELECT COALESCE(w.detaching_partition, ''), w.cold_before
    INTO v_detaching, v_cold_before
    FROM tiering_watermarks w
    WHERE w.table_name = 'feedbacks';

    IF v_detaching IS NULL OR v_detaching = '' THEN
        RETURN;
    END IF;

    SELECT EXISTS (
        SELECT 1
        FROM pg_inherits i
        JOIN pg_class c ON c.oid = i.inhrelid
        JOIN pg_namespace n ON n.oid = c.relnamespace
        WHERE n.nspname = current_schema()
          AND c.relname = v_detaching
          AND NOT i.inhdetachpending
    ) INTO v_still_normal_child;

    IF v_still_normal_child THEN
        RETURN;
    END IF;

    IF to_regclass(format('%I.%I', current_schema(), v_detaching)) IS NULL THEN
        RETURN;
    END IF;

    RETURN QUERY EXECUTE format(
        'SELECT t.id, t.user_id, t.contact, t.content, t.status, t.created_at, true AS is_hot FROM %I.%I t WHERE t.created_at >= $1',
        current_schema(), v_detaching
    ) USING v_cold_before;
END;
$$;

CREATE OR REPLACE VIEW v_feedbacks AS
SELECT h.*, true AS is_hot
FROM feedbacks_hot h
WHERE h.created_at >= (SELECT cold_before FROM tiering_watermarks WHERE table_name = 'feedbacks')
UNION ALL
SELECT
    d.id,
    d.user_id,
    d.contact::VARCHAR(128) AS contact,
    d.content,
    d.status::VARCHAR(16)   AS status,
    d.created_at,
    d.is_hot
FROM tiering_read_detaching_feedbacks() d
UNION ALL
SELECT c.*, false AS is_hot
FROM ducklake_cold.feedbacks c
WHERE c.created_at < (SELECT cold_before FROM tiering_watermarks WHERE table_name = 'feedbacks');

-- 9. ai_tasks (TimeColumn: created_at)
CREATE OR REPLACE FUNCTION tiering_read_detaching_ai_tasks()
RETURNS TABLE (
    id         UUID,
    user_id    UUID,
    photo_id   UUID,
    driver_id  UUID,
    task_type  VARCHAR(16),
    status     VARCHAR(16),
    result     JSONB,
    error_msg  TEXT,
    created_at TIMESTAMPTZ,
    is_hot     BOOLEAN
)
LANGUAGE plpgsql
STABLE
AS $$
DECLARE
    v_detaching          TEXT;
    v_cold_before        TIMESTAMPTZ;
    v_still_normal_child BOOLEAN;
BEGIN
    SELECT COALESCE(w.detaching_partition, ''), w.cold_before
    INTO v_detaching, v_cold_before
    FROM tiering_watermarks w
    WHERE w.table_name = 'ai_tasks';

    IF v_detaching IS NULL OR v_detaching = '' THEN
        RETURN;
    END IF;

    SELECT EXISTS (
        SELECT 1
        FROM pg_inherits i
        JOIN pg_class c ON c.oid = i.inhrelid
        JOIN pg_namespace n ON n.oid = c.relnamespace
        WHERE n.nspname = current_schema()
          AND c.relname = v_detaching
          AND NOT i.inhdetachpending
    ) INTO v_still_normal_child;

    IF v_still_normal_child THEN
        RETURN;
    END IF;

    IF to_regclass(format('%I.%I', current_schema(), v_detaching)) IS NULL THEN
        RETURN;
    END IF;

    RETURN QUERY EXECUTE format(
        'SELECT t.id, t.user_id, t.photo_id, t.driver_id, t.task_type, t.status, t.result, t.error_msg, t.created_at, true AS is_hot FROM %I.%I t WHERE t.created_at >= $1',
        current_schema(), v_detaching
    ) USING v_cold_before;
END;
$$;

CREATE OR REPLACE VIEW v_ai_tasks AS
SELECT h.*, true AS is_hot
FROM ai_tasks_hot h
WHERE h.created_at >= (SELECT cold_before FROM tiering_watermarks WHERE table_name = 'ai_tasks')
UNION ALL
SELECT
    d.id,
    d.user_id,
    d.photo_id,
    d.driver_id,
    d.task_type::VARCHAR(16) AS task_type,
    d.status::VARCHAR(16)    AS status,
    d.result,
    d.error_msg,
    d.created_at,
    d.is_hot
FROM tiering_read_detaching_ai_tasks() d
UNION ALL
SELECT c.*, false AS is_hot
FROM ducklake_cold.ai_tasks c
WHERE c.created_at < (SELECT cold_before FROM tiering_watermarks WHERE table_name = 'ai_tasks');

-- 10. photo_exports (TimeColumn: created_at)
CREATE OR REPLACE FUNCTION tiering_read_detaching_photo_exports()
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
    created_at         TIMESTAMPTZ,
    is_hot             BOOLEAN
)
LANGUAGE plpgsql
STABLE
AS $$
DECLARE
    v_detaching          TEXT;
    v_cold_before        TIMESTAMPTZ;
    v_still_normal_child BOOLEAN;
BEGIN
    SELECT COALESCE(w.detaching_partition, ''), w.cold_before
    INTO v_detaching, v_cold_before
    FROM tiering_watermarks w
    WHERE w.table_name = 'photo_exports';

    IF v_detaching IS NULL OR v_detaching = '' THEN
        RETURN;
    END IF;

    SELECT EXISTS (
        SELECT 1
        FROM pg_inherits i
        JOIN pg_class c ON c.oid = i.inhrelid
        JOIN pg_namespace n ON n.oid = c.relnamespace
        WHERE n.nspname = current_schema()
          AND c.relname = v_detaching
          AND NOT i.inhdetachpending
    ) INTO v_still_normal_child;

    IF v_still_normal_child THEN
        RETURN;
    END IF;

    IF to_regclass(format('%I.%I', current_schema(), v_detaching)) IS NULL THEN
        RETURN;
    END IF;

    RETURN QUERY EXECUTE format(
        'SELECT t.id, t.admin_user_id, t.target_user_id, t.storage_id, t.status, t.total_photos, t.processed_photos, t.failed_photos, t.checkpoint, t.archive_object_key, t.archive_size_bytes, t.error_msg, t.created_at, true AS is_hot FROM %I.%I t WHERE t.created_at >= $1',
        current_schema(), v_detaching
    ) USING v_cold_before;
END;
$$;

CREATE OR REPLACE VIEW v_photo_exports AS
SELECT h.*, true AS is_hot
FROM photo_exports_hot h
WHERE h.created_at >= (SELECT cold_before FROM tiering_watermarks WHERE table_name = 'photo_exports')
UNION ALL
SELECT
    d.id,
    d.admin_user_id,
    d.target_user_id,
    d.storage_id,
    d.status::VARCHAR(16) AS status,
    d.total_photos,
    d.processed_photos,
    d.failed_photos,
    d.checkpoint,
    d.archive_object_key,
    d.archive_size_bytes,
    d.error_msg,
    d.created_at,
    d.is_hot
FROM tiering_read_detaching_photo_exports() d
UNION ALL
SELECT c.*, false AS is_hot
FROM ducklake_cold.photo_exports c
WHERE c.created_at < (SELECT cold_before FROM tiering_watermarks WHERE table_name = 'photo_exports');

-- 11. admin_exports (TimeColumn: created_at)
CREATE OR REPLACE FUNCTION tiering_read_detaching_admin_exports()
RETURNS TABLE (
    id            UUID,
    admin_user_id UUID,
    resource_type VARCHAR(32),
    format        VARCHAR(8),
    file_path     TEXT,
    status        VARCHAR(16),
    expires_at    TIMESTAMPTZ,
    created_at    TIMESTAMPTZ,
    is_hot        BOOLEAN
)
LANGUAGE plpgsql
STABLE
AS $$
DECLARE
    v_detaching          TEXT;
    v_cold_before        TIMESTAMPTZ;
    v_still_normal_child BOOLEAN;
BEGIN
    SELECT COALESCE(w.detaching_partition, ''), w.cold_before
    INTO v_detaching, v_cold_before
    FROM tiering_watermarks w
    WHERE w.table_name = 'admin_exports';

    IF v_detaching IS NULL OR v_detaching = '' THEN
        RETURN;
    END IF;

    SELECT EXISTS (
        SELECT 1
        FROM pg_inherits i
        JOIN pg_class c ON c.oid = i.inhrelid
        JOIN pg_namespace n ON n.oid = c.relnamespace
        WHERE n.nspname = current_schema()
          AND c.relname = v_detaching
          AND NOT i.inhdetachpending
    ) INTO v_still_normal_child;

    IF v_still_normal_child THEN
        RETURN;
    END IF;

    IF to_regclass(format('%I.%I', current_schema(), v_detaching)) IS NULL THEN
        RETURN;
    END IF;

    RETURN QUERY EXECUTE format(
        'SELECT t.id, t.admin_user_id, t.resource_type, t.format, t.file_path, t.status, t.expires_at, t.created_at, true AS is_hot FROM %I.%I t WHERE t.created_at >= $1',
        current_schema(), v_detaching
    ) USING v_cold_before;
END;
$$;

CREATE OR REPLACE VIEW v_admin_exports AS
SELECT h.*, true AS is_hot
FROM admin_exports_hot h
WHERE h.created_at >= (SELECT cold_before FROM tiering_watermarks WHERE table_name = 'admin_exports')
UNION ALL
SELECT
    d.id,
    d.admin_user_id,
    d.resource_type::VARCHAR(32) AS resource_type,
    d.format::VARCHAR(8)         AS format,
    d.file_path,
    d.status::VARCHAR(16)        AS status,
    d.expires_at,
    d.created_at,
    d.is_hot
FROM tiering_read_detaching_admin_exports() d
UNION ALL
SELECT c.*, false AS is_hot
FROM ducklake_cold.admin_exports c
WHERE c.created_at < (SELECT cold_before FROM tiering_watermarks WHERE table_name = 'admin_exports');

-- 12. notifications (TimeColumn: created_at)
CREATE OR REPLACE FUNCTION tiering_read_detaching_notifications()
RETURNS TABLE (
    id         UUID,
    user_id    UUID,
    type       VARCHAR(64),
    data       JSONB,
    read_at    TIMESTAMPTZ,
    created_at TIMESTAMPTZ,
    is_hot     BOOLEAN
)
LANGUAGE plpgsql
STABLE
AS $$
DECLARE
    v_detaching          TEXT;
    v_cold_before        TIMESTAMPTZ;
    v_still_normal_child BOOLEAN;
BEGIN
    SELECT COALESCE(w.detaching_partition, ''), w.cold_before
    INTO v_detaching, v_cold_before
    FROM tiering_watermarks w
    WHERE w.table_name = 'notifications';

    IF v_detaching IS NULL OR v_detaching = '' THEN
        RETURN;
    END IF;

    SELECT EXISTS (
        SELECT 1
        FROM pg_inherits i
        JOIN pg_class c ON c.oid = i.inhrelid
        JOIN pg_namespace n ON n.oid = c.relnamespace
        WHERE n.nspname = current_schema()
          AND c.relname = v_detaching
          AND NOT i.inhdetachpending
    ) INTO v_still_normal_child;

    IF v_still_normal_child THEN
        RETURN;
    END IF;

    IF to_regclass(format('%I.%I', current_schema(), v_detaching)) IS NULL THEN
        RETURN;
    END IF;

    RETURN QUERY EXECUTE format(
        'SELECT t.id, t.user_id, t.type, t.data, t.read_at, t.created_at, true AS is_hot FROM %I.%I t WHERE t.created_at >= $1',
        current_schema(), v_detaching
    ) USING v_cold_before;
END;
$$;

CREATE OR REPLACE VIEW v_notifications AS
SELECT h.*, true AS is_hot
FROM notifications_hot h
WHERE h.created_at >= (SELECT cold_before FROM tiering_watermarks WHERE table_name = 'notifications')
UNION ALL
SELECT
    d.id,
    d.user_id,
    d.type::VARCHAR(64) AS type,
    d.data,
    d.read_at,
    d.created_at,
    d.is_hot
FROM tiering_read_detaching_notifications() d
UNION ALL
SELECT c.*, false AS is_hot
FROM ducklake_cold.notifications c
WHERE c.created_at < (SELECT cold_before FROM tiering_watermarks WHERE table_name = 'notifications');

-- 13. photo_access_logs (TimeColumn: accessed_at)
CREATE OR REPLACE FUNCTION tiering_read_detaching_photo_access_logs()
RETURNS TABLE (
    accessed_at        TIMESTAMPTZ,
    photo_id           UUID,
    user_id            UUID,
    storage_id         UUID,
    bytes_sent         BIGINT,
    referer_domain     VARCHAR(255),
    status_code        SMALLINT,
    client_ip          INET,
    is_cloud_processed BOOLEAN,
    is_hot             BOOLEAN
)
LANGUAGE plpgsql
STABLE
AS $$
DECLARE
    v_detaching          TEXT;
    v_cold_before        TIMESTAMPTZ;
    v_still_normal_child BOOLEAN;
BEGIN
    SELECT COALESCE(w.detaching_partition, ''), w.cold_before
    INTO v_detaching, v_cold_before
    FROM tiering_watermarks w
    WHERE w.table_name = 'photo_access_logs';

    IF v_detaching IS NULL OR v_detaching = '' THEN
        RETURN;
    END IF;

    SELECT EXISTS (
        SELECT 1
        FROM pg_inherits i
        JOIN pg_class c ON c.oid = i.inhrelid
        JOIN pg_namespace n ON n.oid = c.relnamespace
        WHERE n.nspname = current_schema()
          AND c.relname = v_detaching
          AND NOT i.inhdetachpending
    ) INTO v_still_normal_child;

    IF v_still_normal_child THEN
        RETURN;
    END IF;

    IF to_regclass(format('%I.%I', current_schema(), v_detaching)) IS NULL THEN
        RETURN;
    END IF;

    RETURN QUERY EXECUTE format(
        'SELECT t.accessed_at, t.photo_id, t.user_id, t.storage_id, t.bytes_sent, t.referer_domain, t.status_code, t.client_ip, t.is_cloud_processed, true AS is_hot FROM %I.%I t WHERE t.accessed_at >= $1',
        current_schema(), v_detaching
    ) USING v_cold_before;
END;
$$;

CREATE OR REPLACE VIEW v_photo_access_logs AS
SELECT h.*, true AS is_hot
FROM photo_access_logs_hot h
WHERE h.accessed_at >= (SELECT cold_before FROM tiering_watermarks WHERE table_name = 'photo_access_logs')
UNION ALL
SELECT
    d.accessed_at,
    d.photo_id,
    d.user_id,
    d.storage_id,
    d.bytes_sent,
    d.referer_domain::VARCHAR(255) AS referer_domain,
    d.status_code,
    d.client_ip,
    d.is_cloud_processed,
    d.is_hot
FROM tiering_read_detaching_photo_access_logs() d
UNION ALL
SELECT c.*, false AS is_hot
FROM ducklake_cold.photo_access_logs c
WHERE c.accessed_at < (SELECT cold_before FROM tiering_watermarks WHERE table_name = 'photo_access_logs');

-- 14. audit_logs (TimeColumn: occurred_at)
CREATE OR REPLACE FUNCTION tiering_read_detaching_audit_logs()
RETURNS TABLE (
    occurred_at TIMESTAMPTZ,
    actor_id    UUID,
    actor_role  VARCHAR(16),
    action      VARCHAR(64),
    target_type VARCHAR(32),
    target_id   VARCHAR(64),
    ip          INET,
    detail      JSONB,
    is_hot      BOOLEAN
)
LANGUAGE plpgsql
STABLE
AS $$
DECLARE
    v_detaching          TEXT;
    v_cold_before        TIMESTAMPTZ;
    v_still_normal_child BOOLEAN;
BEGIN
    SELECT COALESCE(w.detaching_partition, ''), w.cold_before
    INTO v_detaching, v_cold_before
    FROM tiering_watermarks w
    WHERE w.table_name = 'audit_logs';

    IF v_detaching IS NULL OR v_detaching = '' THEN
        RETURN;
    END IF;

    SELECT EXISTS (
        SELECT 1
        FROM pg_inherits i
        JOIN pg_class c ON c.oid = i.inhrelid
        JOIN pg_namespace n ON n.oid = c.relnamespace
        WHERE n.nspname = current_schema()
          AND c.relname = v_detaching
          AND NOT i.inhdetachpending
    ) INTO v_still_normal_child;

    IF v_still_normal_child THEN
        RETURN;
    END IF;

    IF to_regclass(format('%I.%I', current_schema(), v_detaching)) IS NULL THEN
        RETURN;
    END IF;

    RETURN QUERY EXECUTE format(
        'SELECT t.occurred_at, t.actor_id, t.actor_role, t.action, t.target_type, t.target_id, t.ip, t.detail, true AS is_hot FROM %I.%I t WHERE t.occurred_at >= $1',
        current_schema(), v_detaching
    ) USING v_cold_before;
END;
$$;

CREATE OR REPLACE VIEW v_audit_logs AS
SELECT h.*, true AS is_hot
FROM audit_logs_hot h
WHERE h.occurred_at >= (SELECT cold_before FROM tiering_watermarks WHERE table_name = 'audit_logs')
UNION ALL
SELECT
    d.occurred_at,
    d.actor_id,
    d.actor_role::VARCHAR(16)  AS actor_role,
    d.action::VARCHAR(64)      AS action,
    d.target_type::VARCHAR(32) AS target_type,
    d.target_id::VARCHAR(64)   AS target_id,
    d.ip,
    d.detail,
    d.is_hot
FROM tiering_read_detaching_audit_logs() d
UNION ALL
SELECT c.*, false AS is_hot
FROM ducklake_cold.audit_logs c
WHERE c.occurred_at < (SELECT cold_before FROM tiering_watermarks WHERE table_name = 'audit_logs');

-- 15. billing_usage_rollups (TimeColumn: bucket_time)
CREATE OR REPLACE FUNCTION tiering_read_detaching_billing_usage_rollups()
RETURNS TABLE (
    bucket_time   TIMESTAMPTZ,
    user_id       UUID,
    group_id      UUID,
    storage_id    UUID,
    upload_count  BIGINT,
    bytes_in      BIGINT,
    bytes_out     BIGINT,
    request_count BIGINT,
    is_hot        BOOLEAN
)
LANGUAGE plpgsql
STABLE
AS $$
DECLARE
    v_detaching          TEXT;
    v_cold_before        TIMESTAMPTZ;
    v_still_normal_child BOOLEAN;
BEGIN
    SELECT COALESCE(w.detaching_partition, ''), w.cold_before
    INTO v_detaching, v_cold_before
    FROM tiering_watermarks w
    WHERE w.table_name = 'billing_usage_rollups';

    IF v_detaching IS NULL OR v_detaching = '' THEN
        RETURN;
    END IF;

    SELECT EXISTS (
        SELECT 1
        FROM pg_inherits i
        JOIN pg_class c ON c.oid = i.inhrelid
        JOIN pg_namespace n ON n.oid = c.relnamespace
        WHERE n.nspname = current_schema()
          AND c.relname = v_detaching
          AND NOT i.inhdetachpending
    ) INTO v_still_normal_child;

    IF v_still_normal_child THEN
        RETURN;
    END IF;

    IF to_regclass(format('%I.%I', current_schema(), v_detaching)) IS NULL THEN
        RETURN;
    END IF;

    RETURN QUERY EXECUTE format(
        'SELECT t.bucket_time, t.user_id, t.group_id, t.storage_id, t.upload_count, t.bytes_in, t.bytes_out, t.request_count, true AS is_hot FROM %I.%I t WHERE t.bucket_time >= $1',
        current_schema(), v_detaching
    ) USING v_cold_before;
END;
$$;

CREATE OR REPLACE VIEW v_billing_usage_rollups AS
SELECT h.*, true AS is_hot
FROM billing_usage_rollups_hot h
WHERE h.bucket_time >= (SELECT cold_before FROM tiering_watermarks WHERE table_name = 'billing_usage_rollups')
UNION ALL
SELECT
    d.bucket_time,
    d.user_id,
    d.group_id,
    d.storage_id,
    d.upload_count,
    d.bytes_in,
    d.bytes_out,
    d.request_count,
    d.is_hot
FROM tiering_read_detaching_billing_usage_rollups() d
UNION ALL
SELECT c.*, false AS is_hot
FROM ducklake_cold.billing_usage_rollups c
WHERE c.bucket_time < (SELECT cold_before FROM tiering_watermarks WHERE table_name = 'billing_usage_rollups');
