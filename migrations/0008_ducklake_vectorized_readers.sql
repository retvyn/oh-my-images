-- Oh-My-Images Migration 0008: Fast-Path Tombstone Lookup & Pushdown DuckLake Cold Readers
-- Executed ONLY when pg_duckdb / DuckLake is enabled (filename contains "ducklake").
-- Eliminates per-row SPI `IF EXISTS (SELECT 1 FROM ducklake_catalog.tombstones ...)` queries
-- (1 query per cold row -> 0 queries when no tombstones exist, or 1 in-memory array lookup total)
-- while keeping pg_duckdb v1.2.2 queries strictly DuckDB-native (casting uuid/jsonb/inet in PG).

CREATE OR REPLACE FUNCTION ducklake_catalog.is_tombstoned(
    p_ids UUID[], p_ts TIMESTAMPTZ[], p_row_id UUID, p_row_ts TIMESTAMPTZ
) RETURNS BOOLEAN LANGUAGE plpgsql IMMUTABLE AS $$
DECLARE idx INT;
BEGIN
    IF p_ids IS NULL THEN RETURN FALSE; END IF;
    idx := array_position(p_ids, p_row_id);
    RETURN idx IS NOT NULL AND p_row_ts < p_ts[idx];
END; $$;

CREATE OR REPLACE FUNCTION ducklake_catalog.read_photo_details()
RETURNS TABLE (
    photo_id UUID, user_id UUID, original_name VARCHAR(255), title VARCHAR(255),
    description TEXT, raw_exif JSONB, ai_description TEXT, upload_ip INET,
    user_agent TEXT, created_at TIMESTAMPTZ
) LANGUAGE plpgsql STABLE SET duckdb.unsafe_allow_execution_inside_functions = on AS $$
DECLARE v_files TEXT; v_tids UUID[]; v_tts TIMESTAMPTZ[]; rec RECORD;
BEGIN
    v_files := ducklake_catalog.parquet_file_literals('photo_details');
    IF v_files IS NULL THEN RETURN; END IF;
    SELECT array_agg(row_id), array_agg(superseded_before) INTO v_tids, v_tts
    FROM ducklake_catalog.tombstones WHERE table_name = 'photo_details';
    FOR rec IN EXECUTE
        'SELECT r[''photo_id'']::text AS photo_id, r[''user_id'']::text AS user_id, ' ||
        'r[''original_name'']::text AS original_name, r[''title'']::text AS title, ' ||
        'r[''description'']::text AS description, r[''raw_exif'']::text AS raw_exif, ' ||
        'r[''ai_description'']::text AS ai_description, r[''upload_ip'']::text AS upload_ip, ' ||
        'r[''user_agent'']::text AS user_agent, r[''created_at'']::timestamptz AS created_at ' ||
        'FROM read_parquet(ARRAY[' || v_files || ']) r'
    LOOP
        photo_id := rec.photo_id::uuid; created_at := rec.created_at;
        IF v_tids IS NOT NULL AND ducklake_catalog.is_tombstoned(v_tids, v_tts, photo_id, created_at) THEN CONTINUE; END IF;
        user_id := NULLIF(rec.user_id, '')::uuid; original_name := COALESCE(rec.original_name, '');
        title := COALESCE(rec.title, ''); description := COALESCE(rec.description, '');
        raw_exif := COALESCE(NULLIF(rec.raw_exif, ''), '{}')::jsonb; ai_description := COALESCE(rec.ai_description, '');
        upload_ip := NULLIF(rec.upload_ip, '')::inet; user_agent := COALESCE(rec.user_agent, '');
        RETURN NEXT;
    END LOOP;
END; $$;

-- Predicate-pushdown helper: pushes photo_id IN (...) directly into DuckDB read_parquet!
CREATE OR REPLACE FUNCTION ducklake_catalog.read_photo_details_by_ids(p_photo_ids UUID[])
RETURNS TABLE (
    photo_id UUID, user_id UUID, original_name VARCHAR(255), title VARCHAR(255),
    description TEXT, raw_exif JSONB, ai_description TEXT, upload_ip INET,
    user_agent TEXT, created_at TIMESTAMPTZ
) LANGUAGE plpgsql STABLE SET duckdb.unsafe_allow_execution_inside_functions = on AS $$
DECLARE v_files TEXT; v_in TEXT; v_tids UUID[]; v_tts TIMESTAMPTZ[]; rec RECORD;
BEGIN
    IF p_photo_ids IS NULL OR array_length(p_photo_ids, 1) IS NULL THEN RETURN; END IF;
    v_files := ducklake_catalog.parquet_file_literals('photo_details');
    IF v_files IS NULL THEN RETURN; END IF;
    SELECT string_agg(quote_literal(x::text), ',') INTO v_in FROM unnest(p_photo_ids) AS x;
    SELECT array_agg(row_id), array_agg(superseded_before) INTO v_tids, v_tts
    FROM ducklake_catalog.tombstones WHERE table_name = 'photo_details' AND row_id = ANY(p_photo_ids);
    FOR rec IN EXECUTE
        'SELECT r[''photo_id'']::text AS photo_id, r[''user_id'']::text AS user_id, ' ||
        'r[''original_name'']::text AS original_name, r[''title'']::text AS title, ' ||
        'r[''description'']::text AS description, r[''raw_exif'']::text AS raw_exif, ' ||
        'r[''ai_description'']::text AS ai_description, r[''upload_ip'']::text AS upload_ip, ' ||
        'r[''user_agent'']::text AS user_agent, r[''created_at'']::timestamptz AS created_at ' ||
        'FROM read_parquet(ARRAY[' || v_files || ']) r WHERE r[''photo_id'']::text IN (' || v_in || ')'
    LOOP
        photo_id := rec.photo_id::uuid; created_at := rec.created_at;
        IF v_tids IS NOT NULL AND ducklake_catalog.is_tombstoned(v_tids, v_tts, photo_id, created_at) THEN CONTINUE; END IF;
        user_id := NULLIF(rec.user_id, '')::uuid; original_name := COALESCE(rec.original_name, '');
        title := COALESCE(rec.title, ''); description := COALESCE(rec.description, '');
        raw_exif := COALESCE(NULLIF(rec.raw_exif, ''), '{}')::jsonb; ai_description := COALESCE(rec.ai_description, '');
        upload_ip := NULLIF(rec.upload_ip, '')::inet; user_agent := COALESCE(rec.user_agent, '');
        RETURN NEXT;
    END LOOP;
END; $$;

CREATE OR REPLACE FUNCTION ducklake_catalog.read_orders()
RETURNS TABLE (
    id UUID, trade_no VARCHAR(64), user_id UUID, plan_id UUID, plan_price_id UUID,
    coupon_id UUID, amount_cents BIGINT, discount_cents BIGINT, payable_cents BIGINT,
    currency VARCHAR(8), status VARCHAR(16), paid_at TIMESTAMPTZ, expires_at TIMESTAMPTZ, created_at TIMESTAMPTZ
) LANGUAGE plpgsql STABLE SET duckdb.unsafe_allow_execution_inside_functions = on AS $$
DECLARE v_files TEXT; v_tids UUID[]; v_tts TIMESTAMPTZ[]; rec RECORD;
BEGIN
    v_files := ducklake_catalog.parquet_file_literals('orders');
    IF v_files IS NULL THEN RETURN; END IF;
    SELECT array_agg(row_id), array_agg(superseded_before) INTO v_tids, v_tts
    FROM ducklake_catalog.tombstones WHERE table_name = 'orders';
    FOR rec IN EXECUTE
        'SELECT r[''id'']::text AS id, r[''trade_no'']::text AS trade_no, r[''user_id'']::text AS user_id, ' ||
        'r[''plan_id'']::text AS plan_id, r[''plan_price_id'']::text AS plan_price_id, r[''coupon_id'']::text AS coupon_id, ' ||
        'r[''amount_cents'']::bigint AS amount_cents, r[''discount_cents'']::bigint AS discount_cents, ' ||
        'r[''payable_cents'']::bigint AS payable_cents, r[''currency'']::text AS currency, r[''status'']::text AS status, ' ||
        'r[''paid_at'']::timestamptz AS paid_at, r[''expires_at'']::timestamptz AS expires_at, r[''created_at'']::timestamptz AS created_at ' ||
        'FROM read_parquet(ARRAY[' || v_files || ']) r'
    LOOP
        id := rec.id::uuid; created_at := rec.created_at;
        IF v_tids IS NOT NULL AND ducklake_catalog.is_tombstoned(v_tids, v_tts, id, created_at) THEN CONTINUE; END IF;
        trade_no := rec.trade_no; user_id := rec.user_id::uuid; plan_id := rec.plan_id::uuid;
        plan_price_id := rec.plan_price_id::uuid; coupon_id := NULLIF(rec.coupon_id, '')::uuid;
        amount_cents := rec.amount_cents; discount_cents := rec.discount_cents; payable_cents := rec.payable_cents;
        currency := rec.currency; status := rec.status; paid_at := rec.paid_at; expires_at := rec.expires_at;
        RETURN NEXT;
    END LOOP;
END; $$;

CREATE OR REPLACE FUNCTION ducklake_catalog.read_order_payments()
RETURNS TABLE (
    id UUID, order_id UUID, trade_no VARCHAR(64), payment_no VARCHAR(64), driver_id UUID,
    channel VARCHAR(32), expected_cents BIGINT, actual_cents BIGINT, gateway_trade_no VARCHAR(128),
    status VARCHAR(16), raw_callback JSONB, created_at TIMESTAMPTZ
) LANGUAGE plpgsql STABLE SET duckdb.unsafe_allow_execution_inside_functions = on AS $$
DECLARE v_files TEXT; v_tids UUID[]; v_tts TIMESTAMPTZ[]; rec RECORD;
BEGIN
    v_files := ducklake_catalog.parquet_file_literals('order_payments');
    IF v_files IS NULL THEN RETURN; END IF;
    SELECT array_agg(row_id), array_agg(superseded_before) INTO v_tids, v_tts
    FROM ducklake_catalog.tombstones WHERE table_name = 'order_payments';
    FOR rec IN EXECUTE
        'SELECT r[''id'']::text AS id, r[''order_id'']::text AS order_id, r[''trade_no'']::text AS trade_no, ' ||
        'r[''payment_no'']::text AS payment_no, r[''driver_id'']::text AS driver_id, r[''channel'']::text AS channel, ' ||
        'r[''expected_cents'']::bigint AS expected_cents, r[''actual_cents'']::bigint AS actual_cents, ' ||
        'r[''gateway_trade_no'']::text AS gateway_trade_no, r[''status'']::text AS status, ' ||
        'r[''raw_callback'']::text AS raw_callback, r[''created_at'']::timestamptz AS created_at ' ||
        'FROM read_parquet(ARRAY[' || v_files || ']) r'
    LOOP
        id := rec.id::uuid; created_at := rec.created_at;
        IF v_tids IS NOT NULL AND ducklake_catalog.is_tombstoned(v_tids, v_tts, id, created_at) THEN CONTINUE; END IF;
        order_id := rec.order_id::uuid; trade_no := rec.trade_no; payment_no := rec.payment_no;
        driver_id := rec.driver_id::uuid; channel := rec.channel; expected_cents := rec.expected_cents;
        actual_cents := rec.actual_cents; gateway_trade_no := NULLIF(rec.gateway_trade_no, '');
        status := rec.status; raw_callback := COALESCE(NULLIF(rec.raw_callback, ''), '{}')::jsonb;
        RETURN NEXT;
    END LOOP;
END; $$;

CREATE OR REPLACE FUNCTION ducklake_catalog.read_tickets()
RETURNS TABLE (
    id UUID, issue_no VARCHAR(32), user_id UUID, subject VARCHAR(200),
    content TEXT, status VARCHAR(16), closed_at TIMESTAMPTZ, created_at TIMESTAMPTZ
) LANGUAGE plpgsql STABLE SET duckdb.unsafe_allow_execution_inside_functions = on AS $$
DECLARE v_files TEXT; v_tids UUID[]; v_tts TIMESTAMPTZ[]; rec RECORD;
BEGIN
    v_files := ducklake_catalog.parquet_file_literals('tickets');
    IF v_files IS NULL THEN RETURN; END IF;
    SELECT array_agg(row_id), array_agg(superseded_before) INTO v_tids, v_tts
    FROM ducklake_catalog.tombstones WHERE table_name = 'tickets';
    FOR rec IN EXECUTE
        'SELECT r[''id'']::text AS id, r[''issue_no'']::text AS issue_no, r[''user_id'']::text AS user_id, ' ||
        'r[''subject'']::text AS subject, r[''content'']::text AS content, r[''status'']::text AS status, ' ||
        'r[''closed_at'']::timestamptz AS closed_at, r[''created_at'']::timestamptz AS created_at ' ||
        'FROM read_parquet(ARRAY[' || v_files || ']) r'
    LOOP
        id := rec.id::uuid; created_at := rec.created_at;
        IF v_tids IS NOT NULL AND ducklake_catalog.is_tombstoned(v_tids, v_tts, id, created_at) THEN CONTINUE; END IF;
        issue_no := rec.issue_no; user_id := rec.user_id::uuid; subject := rec.subject;
        content := rec.content; status := rec.status; closed_at := rec.closed_at;
        RETURN NEXT;
    END LOOP;
END; $$;

CREATE OR REPLACE FUNCTION ducklake_catalog.read_ticket_replies()
RETURNS TABLE (id UUID, ticket_id UUID, user_id UUID, is_admin BOOLEAN, content TEXT, created_at TIMESTAMPTZ)
LANGUAGE plpgsql STABLE SET duckdb.unsafe_allow_execution_inside_functions = on AS $$
DECLARE v_files TEXT; v_tids UUID[]; v_tts TIMESTAMPTZ[]; rec RECORD;
BEGIN
    v_files := ducklake_catalog.parquet_file_literals('ticket_replies');
    IF v_files IS NULL THEN RETURN; END IF;
    SELECT array_agg(row_id), array_agg(superseded_before) INTO v_tids, v_tts
    FROM ducklake_catalog.tombstones WHERE table_name = 'ticket_replies';
    FOR rec IN EXECUTE
        'SELECT r[''id'']::text AS id, r[''ticket_id'']::text AS ticket_id, r[''user_id'']::text AS user_id, ' ||
        'r[''is_admin'']::boolean AS is_admin, r[''content'']::text AS content, r[''created_at'']::timestamptz AS created_at ' ||
        'FROM read_parquet(ARRAY[' || v_files || ']) r'
    LOOP
        id := rec.id::uuid; created_at := rec.created_at;
        IF v_tids IS NOT NULL AND ducklake_catalog.is_tombstoned(v_tids, v_tts, id, created_at) THEN CONTINUE; END IF;
        ticket_id := rec.ticket_id::uuid; user_id := rec.user_id::uuid; is_admin := rec.is_admin; content := rec.content;
        RETURN NEXT;
    END LOOP;
END; $$;

CREATE OR REPLACE FUNCTION ducklake_catalog.read_violations()
RETURNS TABLE (
    id UUID, photo_id UUID, user_id UUID, driver_id UUID, reason TEXT,
    confidence REAL, raw_result JSONB, review_status VARCHAR(16), created_at TIMESTAMPTZ
) LANGUAGE plpgsql STABLE SET duckdb.unsafe_allow_execution_inside_functions = on AS $$
DECLARE v_files TEXT; v_tids UUID[]; v_tts TIMESTAMPTZ[]; rec RECORD;
BEGIN
    v_files := ducklake_catalog.parquet_file_literals('violations');
    IF v_files IS NULL THEN RETURN; END IF;
    SELECT array_agg(row_id), array_agg(superseded_before) INTO v_tids, v_tts
    FROM ducklake_catalog.tombstones WHERE table_name = 'violations';
    FOR rec IN EXECUTE
        'SELECT r[''id'']::text AS id, r[''photo_id'']::text AS photo_id, r[''user_id'']::text AS user_id, ' ||
        'r[''driver_id'']::text AS driver_id, r[''reason'']::text AS reason, r[''confidence'']::real AS confidence, ' ||
        'r[''raw_result'']::text AS raw_result, r[''review_status'']::text AS review_status, r[''created_at'']::timestamptz AS created_at ' ||
        'FROM read_parquet(ARRAY[' || v_files || ']) r'
    LOOP
        id := rec.id::uuid; created_at := rec.created_at;
        IF v_tids IS NOT NULL AND ducklake_catalog.is_tombstoned(v_tids, v_tts, id, created_at) THEN CONTINUE; END IF;
        photo_id := rec.photo_id::uuid; user_id := NULLIF(rec.user_id, '')::uuid; driver_id := NULLIF(rec.driver_id, '')::uuid;
        reason := COALESCE(rec.reason, ''); confidence := COALESCE(rec.confidence, 0);
        raw_result := COALESCE(NULLIF(rec.raw_result, ''), '{}')::jsonb; review_status := rec.review_status;
        RETURN NEXT;
    END LOOP;
END; $$;

CREATE OR REPLACE FUNCTION ducklake_catalog.read_reports()
RETURNS TABLE (
    id UUID, reporter_user_id UUID, target_user_id UUID, target_type VARCHAR(16),
    target_id UUID, reason TEXT, status VARCHAR(16), created_at TIMESTAMPTZ
) LANGUAGE plpgsql STABLE SET duckdb.unsafe_allow_execution_inside_functions = on AS $$
DECLARE v_files TEXT; v_tids UUID[]; v_tts TIMESTAMPTZ[]; rec RECORD;
BEGIN
    v_files := ducklake_catalog.parquet_file_literals('reports');
    IF v_files IS NULL THEN RETURN; END IF;
    SELECT array_agg(row_id), array_agg(superseded_before) INTO v_tids, v_tts
    FROM ducklake_catalog.tombstones WHERE table_name = 'reports';
    FOR rec IN EXECUTE
        'SELECT r[''id'']::text AS id, r[''reporter_user_id'']::text AS reporter_user_id, ' ||
        'r[''target_user_id'']::text AS target_user_id, r[''target_type'']::text AS target_type, ' ||
        'r[''target_id'']::text AS target_id, r[''reason'']::text AS reason, r[''status'']::text AS status, ' ||
        'r[''created_at'']::timestamptz AS created_at FROM read_parquet(ARRAY[' || v_files || ']) r'
    LOOP
        id := rec.id::uuid; created_at := rec.created_at;
        IF v_tids IS NOT NULL AND ducklake_catalog.is_tombstoned(v_tids, v_tts, id, created_at) THEN CONTINUE; END IF;
        reporter_user_id := NULLIF(rec.reporter_user_id, '')::uuid; target_user_id := NULLIF(rec.target_user_id, '')::uuid;
        target_type := rec.target_type; target_id := rec.target_id::uuid; reason := rec.reason; status := rec.status;
        RETURN NEXT;
    END LOOP;
END; $$;

CREATE OR REPLACE FUNCTION ducklake_catalog.read_feedbacks()
RETURNS TABLE (id UUID, user_id UUID, contact VARCHAR(128), content TEXT, status VARCHAR(16), created_at TIMESTAMPTZ)
LANGUAGE plpgsql STABLE SET duckdb.unsafe_allow_execution_inside_functions = on AS $$
DECLARE v_files TEXT; v_tids UUID[]; v_tts TIMESTAMPTZ[]; rec RECORD;
BEGIN
    v_files := ducklake_catalog.parquet_file_literals('feedbacks');
    IF v_files IS NULL THEN RETURN; END IF;
    SELECT array_agg(row_id), array_agg(superseded_before) INTO v_tids, v_tts
    FROM ducklake_catalog.tombstones WHERE table_name = 'feedbacks';
    FOR rec IN EXECUTE
        'SELECT r[''id'']::text AS id, r[''user_id'']::text AS user_id, r[''contact'']::text AS contact, ' ||
        'r[''content'']::text AS content, r[''status'']::text AS status, r[''created_at'']::timestamptz AS created_at ' ||
        'FROM read_parquet(ARRAY[' || v_files || ']) r'
    LOOP
        id := rec.id::uuid; created_at := rec.created_at;
        IF v_tids IS NOT NULL AND ducklake_catalog.is_tombstoned(v_tids, v_tts, id, created_at) THEN CONTINUE; END IF;
        user_id := NULLIF(rec.user_id, '')::uuid; contact := COALESCE(rec.contact, '');
        content := rec.content; status := rec.status;
        RETURN NEXT;
    END LOOP;
END; $$;

CREATE OR REPLACE FUNCTION ducklake_catalog.read_ai_tasks()
RETURNS TABLE (
    id UUID, user_id UUID, photo_id UUID, driver_id UUID, task_type VARCHAR(16),
    status VARCHAR(16), result JSONB, error_msg TEXT, created_at TIMESTAMPTZ
) LANGUAGE plpgsql STABLE SET duckdb.unsafe_allow_execution_inside_functions = on AS $$
DECLARE v_files TEXT; v_tids UUID[]; v_tts TIMESTAMPTZ[]; rec RECORD;
BEGIN
    v_files := ducklake_catalog.parquet_file_literals('ai_tasks');
    IF v_files IS NULL THEN RETURN; END IF;
    SELECT array_agg(row_id), array_agg(superseded_before) INTO v_tids, v_tts
    FROM ducklake_catalog.tombstones WHERE table_name = 'ai_tasks';
    FOR rec IN EXECUTE
        'SELECT r[''id'']::text AS id, r[''user_id'']::text AS user_id, r[''photo_id'']::text AS photo_id, ' ||
        'r[''driver_id'']::text AS driver_id, r[''task_type'']::text AS task_type, r[''status'']::text AS status, ' ||
        'r[''result'']::text AS result, r[''error_msg'']::text AS error_msg, r[''created_at'']::timestamptz AS created_at ' ||
        'FROM read_parquet(ARRAY[' || v_files || ']) r'
    LOOP
        id := rec.id::uuid; created_at := rec.created_at;
        IF v_tids IS NOT NULL AND ducklake_catalog.is_tombstoned(v_tids, v_tts, id, created_at) THEN CONTINUE; END IF;
        user_id := rec.user_id::uuid; photo_id := rec.photo_id::uuid; driver_id := rec.driver_id::uuid;
        task_type := rec.task_type; status := rec.status;
        result := COALESCE(NULLIF(rec.result, ''), '{}')::jsonb; error_msg := COALESCE(rec.error_msg, '');
        RETURN NEXT;
    END LOOP;
END; $$;

CREATE OR REPLACE FUNCTION ducklake_catalog.read_photo_exports()
RETURNS TABLE (
    id UUID, admin_user_id UUID, target_user_id UUID, storage_id UUID, status VARCHAR(16),
    total_photos INT, processed_photos INT, failed_photos INT, checkpoint JSONB,
    archive_object_key TEXT, archive_size_bytes BIGINT, error_msg TEXT, created_at TIMESTAMPTZ
) LANGUAGE plpgsql STABLE SET duckdb.unsafe_allow_execution_inside_functions = on AS $$
DECLARE v_files TEXT; v_tids UUID[]; v_tts TIMESTAMPTZ[]; rec RECORD;
BEGIN
    v_files := ducklake_catalog.parquet_file_literals('photo_exports');
    IF v_files IS NULL THEN RETURN; END IF;
    SELECT array_agg(row_id), array_agg(superseded_before) INTO v_tids, v_tts
    FROM ducklake_catalog.tombstones WHERE table_name = 'photo_exports';
    FOR rec IN EXECUTE
        'SELECT r[''id'']::text AS id, r[''admin_user_id'']::text AS admin_user_id, ' ||
        'r[''target_user_id'']::text AS target_user_id, r[''storage_id'']::text AS storage_id, ' ||
        'r[''status'']::text AS status, r[''total_photos'']::int AS total_photos, ' ||
        'r[''processed_photos'']::int AS processed_photos, r[''failed_photos'']::int AS failed_photos, ' ||
        'r[''checkpoint'']::text AS checkpoint, r[''archive_object_key'']::text AS archive_object_key, ' ||
        'r[''archive_size_bytes'']::bigint AS archive_size_bytes, r[''error_msg'']::text AS error_msg, ' ||
        'r[''created_at'']::timestamptz AS created_at FROM read_parquet(ARRAY[' || v_files || ']) r'
    LOOP
        id := rec.id::uuid; created_at := rec.created_at;
        IF v_tids IS NOT NULL AND ducklake_catalog.is_tombstoned(v_tids, v_tts, id, created_at) THEN CONTINUE; END IF;
        admin_user_id := rec.admin_user_id::uuid; target_user_id := rec.target_user_id::uuid;
        storage_id := NULLIF(rec.storage_id, '')::uuid; status := rec.status; total_photos := rec.total_photos;
        processed_photos := rec.processed_photos; failed_photos := rec.failed_photos;
        checkpoint := COALESCE(NULLIF(rec.checkpoint, ''), '{}')::jsonb;
        archive_object_key := COALESCE(rec.archive_object_key, ''); archive_size_bytes := rec.archive_size_bytes;
        error_msg := COALESCE(rec.error_msg, '');
        RETURN NEXT;
    END LOOP;
END; $$;

CREATE OR REPLACE FUNCTION ducklake_catalog.read_admin_exports()
RETURNS TABLE (
    id UUID, admin_user_id UUID, resource_type VARCHAR(32), format VARCHAR(8),
    file_path TEXT, status VARCHAR(16), expires_at TIMESTAMPTZ, created_at TIMESTAMPTZ
) LANGUAGE plpgsql STABLE SET duckdb.unsafe_allow_execution_inside_functions = on AS $$
DECLARE v_files TEXT; v_tids UUID[]; v_tts TIMESTAMPTZ[]; rec RECORD;
BEGIN
    v_files := ducklake_catalog.parquet_file_literals('admin_exports');
    IF v_files IS NULL THEN RETURN; END IF;
    SELECT array_agg(row_id), array_agg(superseded_before) INTO v_tids, v_tts
    FROM ducklake_catalog.tombstones WHERE table_name = 'admin_exports';
    FOR rec IN EXECUTE
        'SELECT r[''id'']::text AS id, r[''admin_user_id'']::text AS admin_user_id, ' ||
        'r[''resource_type'']::text AS resource_type, r[''format'']::text AS format, ' ||
        'r[''file_path'']::text AS file_path, r[''status'']::text AS status, ' ||
        'r[''expires_at'']::timestamptz AS expires_at, r[''created_at'']::timestamptz AS created_at ' ||
        'FROM read_parquet(ARRAY[' || v_files || ']) r'
    LOOP
        id := rec.id::uuid; created_at := rec.created_at;
        IF v_tids IS NOT NULL AND ducklake_catalog.is_tombstoned(v_tids, v_tts, id, created_at) THEN CONTINUE; END IF;
        admin_user_id := rec.admin_user_id::uuid; resource_type := rec.resource_type; format := rec.format;
        file_path := COALESCE(rec.file_path, ''); status := rec.status; expires_at := rec.expires_at;
        RETURN NEXT;
    END LOOP;
END; $$;

CREATE OR REPLACE FUNCTION ducklake_catalog.read_notifications()
RETURNS TABLE (id UUID, user_id UUID, type VARCHAR(64), data JSONB, read_at TIMESTAMPTZ, created_at TIMESTAMPTZ)
LANGUAGE plpgsql STABLE SET duckdb.unsafe_allow_execution_inside_functions = on AS $$
DECLARE v_files TEXT; v_tids UUID[]; v_tts TIMESTAMPTZ[]; rec RECORD;
BEGIN
    v_files := ducklake_catalog.parquet_file_literals('notifications');
    IF v_files IS NULL THEN RETURN; END IF;
    SELECT array_agg(row_id), array_agg(superseded_before) INTO v_tids, v_tts
    FROM ducklake_catalog.tombstones WHERE table_name = 'notifications';
    FOR rec IN EXECUTE
        'SELECT r[''id'']::text AS id, r[''user_id'']::text AS user_id, r[''type'']::text AS type, ' ||
        'r[''data'']::text AS data, r[''read_at'']::timestamptz AS read_at, r[''created_at'']::timestamptz AS created_at ' ||
        'FROM read_parquet(ARRAY[' || v_files || ']) r'
    LOOP
        id := rec.id::uuid; created_at := rec.created_at;
        IF v_tids IS NOT NULL AND ducklake_catalog.is_tombstoned(v_tids, v_tts, id, created_at) THEN CONTINUE; END IF;
        user_id := rec.user_id::uuid; type := rec.type;
        data := COALESCE(NULLIF(rec.data, ''), '{}')::jsonb; read_at := rec.read_at;
        RETURN NEXT;
    END LOOP;
END; $$;

ALTER FUNCTION ducklake_catalog.read_photo_access_logs() STABLE;
ALTER FUNCTION ducklake_catalog.read_audit_logs() STABLE;
ALTER FUNCTION ducklake_catalog.read_billing_usage_rollups() STABLE;

-- MVCC-disjoint hot/detaching/cold view partitioning (fixes CE-I6.4 plan-vs-exec skew during DETACH CONCURRENTLY):
-- All 3 UNION ALL branches partition (-inf, +inf) strictly from the atomic MVCC snapshot of tiering_watermarks
-- (cold_before, detaching_partition, detaching_from, detaching_to), with zero reliance on pg_inherits / inhdetachpending.
DO $upgrade$
DECLARE
    rec RECORD;
    v_ret_cols TEXT;
    v_sel_cols TEXT;
    v_view_cols TEXT;
BEGIN
    FOR rec IN SELECT * FROM (VALUES
        ('photo_details', 'created_at'), ('orders', 'created_at'), ('order_payments', 'created_at'),
        ('tickets', 'created_at'), ('ticket_replies', 'created_at'), ('violations', 'created_at'),
        ('reports', 'created_at'), ('feedbacks', 'created_at'), ('ai_tasks', 'created_at'),
        ('photo_exports', 'created_at'), ('admin_exports', 'created_at'), ('notifications', 'created_at'),
        ('photo_access_logs', 'accessed_at'), ('audit_logs', 'occurred_at'), ('billing_usage_rollups', 'bucket_time')
    ) AS t(tbl, ts_col) LOOP
        SELECT
            string_agg(format('%I %s', a.attname, format_type(a.atttypid, a.atttypmod)), ', ' ORDER BY a.attnum),
            string_agg(format('t.%I', a.attname), ', ' ORDER BY a.attnum),
            string_agg(format('d.%I::%s AS %I', a.attname, format_type(a.atttypid, a.atttypmod), a.attname), ', ' ORDER BY a.attnum)
        INTO v_ret_cols, v_sel_cols, v_view_cols
        FROM pg_attribute a
        JOIN pg_class c ON c.oid = a.attrelid
        JOIN pg_namespace n ON n.oid = c.relnamespace
        WHERE n.nspname = current_schema() AND c.relname = rec.tbl || '_hot' AND a.attnum > 0 AND NOT a.attisdropped;

        EXECUTE format($fn$
            CREATE OR REPLACE FUNCTION tiering_read_detaching_%1$s()
            RETURNS TABLE (%2$s, is_hot BOOLEAN) LANGUAGE plpgsql STABLE AS $body$
            DECLARE v_det TEXT; v_cb TIMESTAMPTZ; v_from TIMESTAMPTZ; v_to TIMESTAMPTZ;
            BEGIN
                SELECT COALESCE(w.detaching_partition, ''), w.cold_before, w.detaching_from, w.detaching_to
                INTO v_det, v_cb, v_from, v_to FROM tiering_watermarks w WHERE w.table_name = %3$L;
                IF v_det IS NULL OR v_det = '' OR v_from IS NULL OR v_to IS NULL THEN RETURN; END IF;
                IF to_regclass(format('%%I.%%I', current_schema(), v_det)) IS NULL THEN RETURN; END IF;
                RETURN QUERY EXECUTE format(
                    'SELECT %4$s, true AS is_hot FROM %%I.%%I t WHERE t.%5$I >= $1 AND t.%5$I >= $2 AND t.%5$I < $3',
                    current_schema(), v_det
                ) USING v_cb, v_from, v_to;
            END; $body$;
        $fn$, rec.tbl, v_ret_cols, rec.tbl, v_sel_cols, rec.ts_col);

        EXECUTE format($vw$
            CREATE OR REPLACE VIEW v_%1$s AS
            SELECT h.*, true AS is_hot
            FROM %2$I h
            JOIN tiering_watermarks w ON w.table_name = %3$L
            WHERE h.%4$I >= w.cold_before
              AND (COALESCE(w.detaching_partition, '') = '' OR w.detaching_from IS NULL OR w.detaching_to IS NULL
                   OR h.%4$I < w.detaching_from OR h.%4$I >= w.detaching_to)
            UNION ALL
            SELECT %5$s, d.is_hot
            FROM tiering_read_detaching_%1$s() d
            UNION ALL
            SELECT c.*, false AS is_hot
            FROM ducklake_cold.%1$I c
            JOIN tiering_watermarks w ON w.table_name = %3$L
            WHERE c.%4$I < w.cold_before;
        $vw$, rec.tbl, rec.tbl || '_hot', rec.tbl, rec.ts_col, v_view_cols);
    END LOOP;
END $upgrade$;
