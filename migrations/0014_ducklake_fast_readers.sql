-- Oh-My-Images Migration 0014: Set-Based DuckLake Readers, Zone-Map Pruning & Pushdown Helpers
-- Executed ONLY when pg_duckdb / DuckLake is enabled (filename contains "ducklake").
--
-- Isolates DuckDB `read_parquet` inside `ducklake_catalog._raw_<table>(...)` returning only
-- DuckDB-native scalar types (text/bigint/int/smallint/real/boolean/timestamptz) so
-- pg_duckdb v1.2.2 executes the scan without intercepting PostgreSQL-only casts
-- (uuid/jsonb/inet/varchar) or the `ducklake_catalog.tombstones` hash anti-join.
-- Eliminates PL/pgSQL row-by-row `FOR ... LOOP` and O(N*T) `array_position` scans.

-- Zone-map-pruned Parquet file literal helper (overlapping [p_from, p_to)).
CREATE OR REPLACE FUNCTION ducklake_catalog.parquet_file_literals_range(
    p_table TEXT,
    p_from  TIMESTAMPTZ,
    p_to    TIMESTAMPTZ
) RETURNS TEXT
LANGUAGE sql
STABLE
AS $$
    SELECT string_agg(quote_literal(file_path), ',')
    FROM ducklake_catalog.parquet_files
    WHERE table_name = p_table
      AND (p_from IS NULL OR max_ts IS NULL OR max_ts >= p_from)
      AND (p_to   IS NULL OR min_ts IS NULL OR min_ts <  p_to);
$$;

-- Preserve 1-arg parquet_file_literals(TEXT) signature (no ambiguous overload).
CREATE OR REPLACE FUNCTION ducklake_catalog.parquet_file_literals(p_table TEXT)
RETURNS TEXT
LANGUAGE sql
STABLE
AS $$
    SELECT ducklake_catalog.parquet_file_literals_range(p_table, NULL, NULL);
$$;

-- Generate `_raw_<table>`, `read_<table>()`, `read_<table>_by_ids(...)` (12 Tier 2),
-- and `read_<table>_by_user_range(...)` (14 tables with a user/actor column) via one DO block.
DO $gen$
DECLARE
    rec          RECORD;
    v_ret_cols   TEXT;
    v_raw_cols   TEXT;
    v_duck_cols  TEXT;
    v_pg_cols    TEXT;
    v_tomb_join  TEXT;
    v_id_param   TEXT;
BEGIN
    FOR rec IN SELECT * FROM (VALUES
        -- Tier 2 (12 tables with tombstones)
        ('photo_details',         'photo_id', 'created_at',  'user_id',        'p_photo_ids'),
        ('orders',                'id',       'created_at',  'user_id',        'p_ids'),
        ('order_payments',        'id',       'created_at',  NULL::TEXT,       'p_ids'),
        ('tickets',               'id',       'created_at',  'user_id',        'p_ids'),
        ('ticket_replies',        'id',       'created_at',  'user_id',        'p_ids'),
        ('violations',            'id',       'created_at',  'user_id',        'p_ids'),
        ('reports',               'id',       'created_at',  'target_user_id', 'p_ids'),
        ('feedbacks',             'id',       'created_at',  'user_id',        'p_ids'),
        ('ai_tasks',              'id',       'created_at',  'user_id',        'p_ids'),
        ('photo_exports',         'id',       'created_at',  'target_user_id', 'p_ids'),
        ('admin_exports',         'id',       'created_at',  'admin_user_id',  'p_ids'),
        ('notifications',         'id',       'created_at',  'user_id',        'p_ids'),
        -- Tier 3 (3 telemetry tables without tombstones)
        ('photo_access_logs',     NULL::TEXT, 'accessed_at', 'user_id',        NULL::TEXT),
        ('audit_logs',            NULL::TEXT, 'occurred_at', 'actor_id',       NULL::TEXT),
        ('billing_usage_rollups', NULL::TEXT, 'bucket_time', 'user_id',        NULL::TEXT)
    ) AS t(tbl, id_col, ts_col, user_col, id_param) LOOP
        SELECT
            string_agg(
                format('%I %s', a.attname, format_type(a.atttypid, a.atttypmod)),
                ', ' ORDER BY a.attnum
            ),
            string_agg(
                format('%I %s', a.attname,
                    CASE format_type(a.atttypid, -1)
                        WHEN 'bigint'                   THEN 'bigint'
                        WHEN 'integer'                  THEN 'integer'
                        WHEN 'smallint'                 THEN 'smallint'
                        WHEN 'real'                     THEN 'real'
                        WHEN 'boolean'                  THEN 'boolean'
                        WHEN 'timestamp with time zone' THEN 'timestamptz'
                        ELSE                                 'text'
                    END
                ),
                ', ' ORDER BY a.attnum
            ),
            string_agg(
                CASE format_type(a.atttypid, -1)
                    WHEN 'bigint'                   THEN format('r[%L]::bigint AS %I',      a.attname, a.attname)
                    WHEN 'integer'                  THEN format('r[%L]::int AS %I',         a.attname, a.attname)
                    WHEN 'smallint'                 THEN format('r[%L]::smallint AS %I',    a.attname, a.attname)
                    WHEN 'real'                     THEN format('r[%L]::real AS %I',        a.attname, a.attname)
                    WHEN 'boolean'                  THEN format('r[%L]::boolean AS %I',     a.attname, a.attname)
                    WHEN 'timestamp with time zone' THEN format('r[%L]::timestamptz AS %I', a.attname, a.attname)
                    ELSE                                 format('r[%L]::text AS %I',        a.attname, a.attname)
                END,
                ', ' ORDER BY a.attnum
            ),
            string_agg(
                CASE format_type(a.atttypid, -1)
                    WHEN 'uuid'  THEN format('NULLIF(s.%I, '''')::uuid AS %I', a.attname, a.attname)
                    WHEN 'inet'  THEN format('NULLIF(s.%I, '''')::inet AS %I', a.attname, a.attname)
                    WHEN 'jsonb' THEN format('COALESCE(NULLIF(s.%I, ''''), ''{}'')::jsonb AS %I', a.attname, a.attname)
                    WHEN 'real'  THEN format('COALESCE(s.%I, 0::real) AS %I', a.attname, a.attname)
                    WHEN 'character varying' THEN
                        CASE
                            WHEN NOT a.attnotnull THEN
                                format('NULLIF(s.%I, '''')::%s AS %I', a.attname, format_type(a.atttypid, a.atttypmod), a.attname)
                            WHEN rec.tbl = 'audit_logs' AND a.attname = 'actor_role' THEN
                                format('COALESCE(s.%I, ''guest'')::%s AS %I', a.attname, format_type(a.atttypid, a.atttypmod), a.attname)
                            ELSE
                                format('COALESCE(s.%I, '''')::%s AS %I', a.attname, format_type(a.atttypid, a.atttypmod), a.attname)
                        END
                    WHEN 'text' THEN
                        CASE
                            WHEN NOT a.attnotnull THEN format('NULLIF(s.%I, '''') AS %I', a.attname, a.attname)
                            ELSE                       format('COALESCE(s.%I, '''') AS %I', a.attname, a.attname)
                        END
                    ELSE
                        format('s.%I::%s AS %I', a.attname, format_type(a.atttypid, a.atttypmod), a.attname)
                END,
                ', ' ORDER BY a.attnum
            )
        INTO v_ret_cols, v_raw_cols, v_duck_cols, v_pg_cols
        FROM pg_attribute a
        JOIN pg_class c ON c.oid = a.attrelid
        JOIN pg_namespace n ON n.oid = c.relnamespace
        WHERE n.nspname = current_schema()
          AND c.relname = rec.tbl || '_hot'
          AND a.attnum > 0
          AND NOT a.attisdropped;

        -- 0. DuckDB-native scan boundary SRF (no PG-only casts, single RETURN QUERY EXECUTE).
        EXECUTE format($fn$
            CREATE OR REPLACE FUNCTION ducklake_catalog._raw_%1$s(
                p_files   TEXT,
                p_ids     UUID[]      DEFAULT NULL,
                p_user_id UUID        DEFAULT NULL,
                p_from    TIMESTAMPTZ DEFAULT NULL,
                p_to      TIMESTAMPTZ DEFAULT NULL
            )
            RETURNS TABLE (%2$s)
            LANGUAGE plpgsql
            STABLE
            SET duckdb.unsafe_allow_execution_inside_functions = on
            AS $body$
            DECLARE
                v_sql  TEXT;
                v_pred TEXT := '';
                v_in   TEXT;
            BEGIN
                IF p_files IS NULL OR p_files = '' THEN RETURN; END IF;
                IF p_ids IS NOT NULL AND %4$L <> '' THEN
                    IF array_length(p_ids, 1) IS NULL THEN RETURN; END IF;
                    SELECT string_agg(quote_literal(x::text), ',') INTO v_in FROM unnest(p_ids) AS x;
                    IF v_in IS NULL THEN RETURN; END IF;
                    v_pred := v_pred || format(' AND r[%%L]::text IN (%%s)', %4$L, v_in);
                END IF;
                IF p_user_id IS NOT NULL AND %5$L <> '' THEN
                    v_pred := v_pred || format(' AND r[%%L]::text = %%s', %5$L, quote_literal(p_user_id::text));
                END IF;
                IF p_from IS NOT NULL THEN
                    v_pred := v_pred || format(' AND r[%%L]::timestamptz >= %%s::timestamptz', %6$L, quote_literal(p_from::text));
                END IF;
                IF p_to IS NOT NULL THEN
                    v_pred := v_pred || format(' AND r[%%L]::timestamptz < %%s::timestamptz', %6$L, quote_literal(p_to::text));
                END IF;
                v_sql := 'SELECT ' || %3$L || ' FROM read_parquet(ARRAY[' || p_files || ']) r';
                IF v_pred <> '' THEN
                    v_sql := v_sql || ' WHERE ' || substr(v_pred, 6);
                END IF;
                RETURN QUERY EXECUTE v_sql;
            END;
            $body$;
        $fn$, rec.tbl, v_raw_cols, v_duck_cols, COALESCE(rec.id_col, ''), COALESCE(rec.user_col, ''), rec.ts_col);

        IF rec.id_col IS NOT NULL THEN
            v_tomb_join := format(
                'LEFT JOIN ducklake_catalog.tombstones t ON t.table_name = %L AND t.row_id = NULLIF(s.%I, '''')::uuid AND s.%I < t.superseded_before',
                rec.tbl, rec.id_col, rec.ts_col
            );

            -- 1. Full-table reader `ducklake_catalog.read_<table>()`
            EXECUTE format($fn$
                CREATE OR REPLACE FUNCTION ducklake_catalog.read_%1$s()
                RETURNS TABLE (%2$s)
                LANGUAGE plpgsql
                STABLE
                AS $body$
                DECLARE
                    v_files TEXT;
                BEGIN
                    v_files := ducklake_catalog.parquet_file_literals(%3$L);
                    IF v_files IS NULL THEN RETURN; END IF;
                    IF EXISTS (SELECT 1 FROM ducklake_catalog.tombstones tb WHERE tb.table_name = %3$L) THEN
                        RETURN QUERY
                        SELECT %4$s
                        FROM ducklake_catalog._raw_%1$s(v_files) s
                        %5$s
                        WHERE t.row_id IS NULL;
                    ELSE
                        RETURN QUERY
                        SELECT %4$s
                        FROM ducklake_catalog._raw_%1$s(v_files) s;
                    END IF;
                END;
                $body$;
            $fn$, rec.tbl, v_ret_cols, rec.tbl, v_pg_cols, v_tomb_join);

            -- 2. ID-list pushdown reader `ducklake_catalog.read_<table>_by_ids(UUID[])`
            v_id_param := rec.id_param;
            EXECUTE format($fn$
                CREATE OR REPLACE FUNCTION ducklake_catalog.read_%1$s_by_ids(%6$I UUID[])
                RETURNS TABLE (%2$s)
                LANGUAGE plpgsql
                STABLE
                AS $body$
                DECLARE
                    v_files TEXT;
                BEGIN
                    IF %6$I IS NULL OR array_length(%6$I, 1) IS NULL THEN RETURN; END IF;
                    v_files := ducklake_catalog.parquet_file_literals(%3$L);
                    IF v_files IS NULL THEN RETURN; END IF;
                    IF EXISTS (
                        SELECT 1 FROM ducklake_catalog.tombstones tb
                        WHERE tb.table_name = %3$L AND tb.row_id = ANY(%6$I)
                    ) THEN
                        RETURN QUERY
                        SELECT %4$s
                        FROM ducklake_catalog._raw_%1$s(v_files, p_ids => %6$I) s
                        %5$s
                        WHERE t.row_id IS NULL;
                    ELSE
                        RETURN QUERY
                        SELECT %4$s
                        FROM ducklake_catalog._raw_%1$s(v_files, p_ids => %6$I) s;
                    END IF;
                END;
                $body$;
            $fn$, rec.tbl, v_ret_cols, rec.tbl, v_pg_cols, v_tomb_join, v_id_param);
        ELSE
            -- Tier 3 reader (no tombstones)
            EXECUTE format($fn$
                CREATE OR REPLACE FUNCTION ducklake_catalog.read_%1$s()
                RETURNS TABLE (%2$s)
                LANGUAGE plpgsql
                STABLE
                AS $body$
                DECLARE
                    v_files TEXT;
                BEGIN
                    v_files := ducklake_catalog.parquet_file_literals(%3$L);
                    IF v_files IS NULL THEN RETURN; END IF;
                    RETURN QUERY
                    SELECT %4$s
                    FROM ducklake_catalog._raw_%1$s(v_files) s;
                END;
                $body$;
            $fn$, rec.tbl, v_ret_cols, rec.tbl, v_pg_cols);
        END IF;

        -- 3. User + time-range pushdown reader `ducklake_catalog.read_<table>_by_user_range(...)`
        IF rec.user_col IS NOT NULL THEN
            IF rec.id_col IS NOT NULL THEN
                EXECUTE format($fn$
                    CREATE OR REPLACE FUNCTION ducklake_catalog.read_%1$s_by_user_range(
                        p_user_id UUID,
                        p_from    TIMESTAMPTZ DEFAULT NULL,
                        p_to      TIMESTAMPTZ DEFAULT NULL
                    )
                    RETURNS TABLE (%2$s)
                    LANGUAGE plpgsql
                    STABLE
                    AS $body$
                    DECLARE
                        v_files TEXT;
                    BEGIN
                        IF p_user_id IS NULL THEN RETURN; END IF;
                        v_files := ducklake_catalog.parquet_file_literals_range(%3$L, p_from, p_to);
                        IF v_files IS NULL THEN RETURN; END IF;
                        IF EXISTS (SELECT 1 FROM ducklake_catalog.tombstones tb WHERE tb.table_name = %3$L) THEN
                            RETURN QUERY
                            SELECT %4$s
                            FROM ducklake_catalog._raw_%1$s(v_files, p_user_id => p_user_id, p_from => p_from, p_to => p_to) s
                            %5$s
                            WHERE t.row_id IS NULL;
                        ELSE
                            RETURN QUERY
                            SELECT %4$s
                            FROM ducklake_catalog._raw_%1$s(v_files, p_user_id => p_user_id, p_from => p_from, p_to => p_to) s;
                        END IF;
                    END;
                    $body$;
                $fn$, rec.tbl, v_ret_cols, rec.tbl, v_pg_cols, v_tomb_join);
            ELSE
                EXECUTE format($fn$
                    CREATE OR REPLACE FUNCTION ducklake_catalog.read_%1$s_by_user_range(
                        p_user_id UUID,
                        p_from    TIMESTAMPTZ DEFAULT NULL,
                        p_to      TIMESTAMPTZ DEFAULT NULL
                    )
                    RETURNS TABLE (%2$s)
                    LANGUAGE plpgsql
                    STABLE
                    AS $body$
                    DECLARE
                        v_files TEXT;
                    BEGIN
                        IF p_user_id IS NULL THEN RETURN; END IF;
                        v_files := ducklake_catalog.parquet_file_literals_range(%3$L, p_from, p_to);
                        IF v_files IS NULL THEN RETURN; END IF;
                        RETURN QUERY
                        SELECT %4$s
                        FROM ducklake_catalog._raw_%1$s(v_files, p_user_id => p_user_id, p_from => p_from, p_to => p_to) s;
                    END;
                    $body$;
                $fn$, rec.tbl, v_ret_cols, rec.tbl, v_pg_cols);
            END IF;
        END IF;
    END LOOP;
END $gen$;
