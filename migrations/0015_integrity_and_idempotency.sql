-- Oh-My-Images Migration 0015: Integrity CHECKs, Install Sentinel, Idempotency & Payment Ledgers
-- Forward-only Tier 1/2 DDL; executes cleanly in BOTH pure PostgreSQL 19 and PG19+DuckLake modes.
-- Idempotent on re-run (CREATE ... IF NOT EXISTS, ADD COLUMN IF NOT EXISTS, pg_constraint guards).

-- ---------------------------------------------------------------------------
-- 1. Installer bootstrap singleton sentinel (ADM-15)
-- ---------------------------------------------------------------------------
CREATE SCHEMA IF NOT EXISTS omi_meta;

CREATE TABLE IF NOT EXISTS omi_meta.install_state (
    id              INT         PRIMARY KEY DEFAULT 1 CHECK (id = 1),
    installed_at    TIMESTAMPTZ NOT NULL DEFAULT now(),
    version         VARCHAR(64) NOT NULL DEFAULT '',
    key_fingerprint CHAR(64)    NOT NULL DEFAULT ''
);

-- ---------------------------------------------------------------------------
-- 2. order_payments_hot: 'initiating' status (PAY-02) & monotonic capture_state (PAY-04 / F-03)
-- ---------------------------------------------------------------------------
ALTER TABLE order_payments_hot
    ADD COLUMN IF NOT EXISTS capture_state VARCHAR(24);

DO $$
DECLARE
    v_conname TEXT;
BEGIN
    -- Replace the inline 0002 status CHECK to allow 'initiating' persisted before gw.initiate().
    FOR v_conname IN
        SELECT conname
        FROM pg_constraint
        WHERE conrelid = 'order_payments_hot'::regclass
          AND contype = 'c'
          AND conname <> 'chk_order_payments_status'
          AND conname <> 'chk_order_payments_capture_state'
          AND pg_get_constraintdef(oid) LIKE '%initiated%'
          AND pg_get_constraintdef(oid) LIKE '%succeeded%'
    LOOP
        EXECUTE format('ALTER TABLE order_payments_hot DROP CONSTRAINT %I', v_conname);
    END LOOP;

    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint
        WHERE conname = 'chk_order_payments_status'
          AND conrelid = 'order_payments_hot'::regclass
    ) THEN
        ALTER TABLE order_payments_hot
            ADD CONSTRAINT chk_order_payments_status
            CHECK (status IN ('initiating', 'initiated', 'succeeded', 'closed', 'failed'));
    END IF;

    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint
        WHERE conname = 'chk_order_payments_capture_state'
          AND conrelid = 'order_payments_hot'::regclass
    ) THEN
        ALTER TABLE order_payments_hot
            ADD CONSTRAINT chk_order_payments_capture_state
            CHECK (capture_state IS NULL OR capture_state IN ('capturing', 'captured', 'capture_uncertain', 'capture_failed'));
    END IF;
END $$;

-- Enforce monotonic capture_state transitions on order_payments_hot:
--   NULL               -> any valid capture_state
--   capturing          -> captured | capture_uncertain | capture_failed
--   capture_uncertain  -> captured | capture_failed  (must resolve via gateway lookup, not blind re-capture)
--   capture_failed     -> capturing | captured       (retry or late webhook settlement)
--   captured           -> terminal (no regression)
--   no non-NULL state may be cleared back to NULL; same-value updates are allowed.
CREATE OR REPLACE FUNCTION omi_order_payments_capture_state_guard()
RETURNS TRIGGER
LANGUAGE plpgsql
AS $$
BEGIN
    IF NEW.capture_state IS NOT DISTINCT FROM OLD.capture_state THEN
        RETURN NEW;
    END IF;

    IF OLD.capture_state IS NULL THEN
        RETURN NEW;
    END IF;

    IF NEW.capture_state IS NULL THEN
        RAISE EXCEPTION 'cannot clear order_payments_hot.capture_state from % to NULL', OLD.capture_state
            USING ERRCODE = 'check_violation';
    END IF;

    IF OLD.capture_state = 'captured' THEN
        RAISE EXCEPTION 'order_payments_hot.capture_state is terminal (captured -> %)', NEW.capture_state
            USING ERRCODE = 'check_violation';
    END IF;

    IF OLD.capture_state = 'capture_uncertain' AND NEW.capture_state = 'capturing' THEN
        RAISE EXCEPTION 'order_payments_hot.capture_state cannot regress capture_uncertain -> capturing'
            USING ERRCODE = 'check_violation';
    END IF;

    RETURN NEW;
END;
$$;

DROP TRIGGER IF EXISTS trg_order_payments_capture_state_monotonic ON order_payments_hot;
CREATE TRIGGER trg_order_payments_capture_state_monotonic
    BEFORE UPDATE OF capture_state ON order_payments_hot
    FOR EACH ROW
    EXECUTE FUNCTION omi_order_payments_capture_state_guard();

CREATE INDEX IF NOT EXISTS idx_order_payments_capture_active
    ON order_payments_hot (capture_state, created_at)
    WHERE capture_state IN ('capturing', 'capture_uncertain');

-- ---------------------------------------------------------------------------
-- 3. idempotency_keys in-flight lease & HTTP status columns (IDEM-02 / IDEM-03)
--    Defaults preserve existing rows and Phase 1 INSERTs until Wave 2.1 updates them.
-- ---------------------------------------------------------------------------
ALTER TABLE idempotency_keys
    ADD COLUMN IF NOT EXISTS status           VARCHAR(16) NOT NULL DEFAULT 'completed',
    ADD COLUMN IF NOT EXISTS http_status      SMALLINT    NOT NULL DEFAULT 200,
    ADD COLUMN IF NOT EXISTS updated_at       TIMESTAMPTZ NOT NULL DEFAULT now(),
    ADD COLUMN IF NOT EXISTS lease_expires_at TIMESTAMPTZ;

DO $$
BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint
        WHERE conname = 'chk_idempotency_keys_status'
          AND conrelid = 'idempotency_keys'::regclass
    ) THEN
        ALTER TABLE idempotency_keys
            ADD CONSTRAINT chk_idempotency_keys_status
            CHECK (status IN ('in_flight', 'completed', 'failed'));
    END IF;

    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint
        WHERE conname = 'chk_idempotency_keys_http_status'
          AND conrelid = 'idempotency_keys'::regclass
    ) THEN
        ALTER TABLE idempotency_keys
            ADD CONSTRAINT chk_idempotency_keys_http_status
            CHECK (http_status BETWEEN 100 AND 599);
    END IF;
END $$;

CREATE INDEX IF NOT EXISTS idx_idempotency_keys_in_flight_lease
    ON idempotency_keys (lease_expires_at)
    WHERE status = 'in_flight';

-- ---------------------------------------------------------------------------
-- 4. failed_jobs: preserve idempotency_key across dead-letter & requeue (F-01)
-- ---------------------------------------------------------------------------
ALTER TABLE failed_jobs
    ADD COLUMN IF NOT EXISTS idempotency_key VARCHAR(192);

-- ---------------------------------------------------------------------------
-- 5. access_log_batches deduplication ledger (D10-06)
-- ---------------------------------------------------------------------------
CREATE TABLE IF NOT EXISTS access_log_batches (
    batch_id   UUID        PRIMARY KEY,
    applied_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_access_log_batches_applied_at
    ON access_log_batches (applied_at);

-- ---------------------------------------------------------------------------
-- 6. payment_reconciliation_queue (PAY-08)
-- ---------------------------------------------------------------------------
CREATE TABLE IF NOT EXISTS payment_reconciliation_queue (
    id               UUID         PRIMARY KEY DEFAULT uuidv7(),
    order_id         UUID,
    trade_no         VARCHAR(64)  NOT NULL DEFAULT '',
    payment_no       VARCHAR(64)  NOT NULL DEFAULT '',
    driver_id        UUID,
    gateway_trade_no VARCHAR(128) NOT NULL DEFAULT '',
    reason           VARCHAR(64)  NOT NULL,
    actual_cents     BIGINT       NOT NULL DEFAULT 0 CHECK (actual_cents >= 0),
    currency         VARCHAR(8)   NOT NULL DEFAULT '',
    status           VARCHAR(16)  NOT NULL DEFAULT 'pending' CHECK (status IN ('pending', 'resolved', 'ignored')),
    payload          JSONB        NOT NULL DEFAULT '{}'::jsonb,
    note             TEXT         NOT NULL DEFAULT '',
    resolved_by      UUID         REFERENCES users(id) ON DELETE SET NULL,
    resolved_at      TIMESTAMPTZ,
    created_at       TIMESTAMPTZ  NOT NULL DEFAULT now(),
    updated_at       TIMESTAMPTZ  NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_payment_recon_status_created
    ON payment_reconciliation_queue (status, created_at DESC);

CREATE UNIQUE INDEX IF NOT EXISTS idx_payment_recon_dedup_gateway
    ON payment_reconciliation_queue (driver_id, gateway_trade_no, reason)
    WHERE driver_id IS NOT NULL AND gateway_trade_no <> '';

-- ---------------------------------------------------------------------------
-- 7. order_refunds ledger (PAY-12)
--    order_id / payment_id omit FKs because orders_hot / order_payments_hot are
--    range-partitioned with composite PK (id, created_at).
-- ---------------------------------------------------------------------------
CREATE TABLE IF NOT EXISTS order_refunds (
    id                UUID         PRIMARY KEY DEFAULT uuidv7(),
    refund_no         VARCHAR(64)  NOT NULL UNIQUE,
    order_id          UUID         NOT NULL,
    payment_id        UUID,
    payment_no        VARCHAR(64)  NOT NULL DEFAULT '',
    driver_id         UUID,
    gateway_refund_no VARCHAR(128) NOT NULL DEFAULT '',
    amount_cents      BIGINT       NOT NULL CHECK (amount_cents > 0),
    currency          VARCHAR(8)   NOT NULL DEFAULT 'CNY',
    reason            TEXT         NOT NULL DEFAULT '',
    status            VARCHAR(16)  NOT NULL DEFAULT 'pending' CHECK (status IN ('pending', 'succeeded', 'failed')),
    idempotency_key   VARCHAR(192),
    raw_response      JSONB        NOT NULL DEFAULT '{}'::jsonb,
    error_message     TEXT         NOT NULL DEFAULT '',
    created_by        UUID         REFERENCES users(id) ON DELETE SET NULL,
    refunded_at       TIMESTAMPTZ,
    created_at        TIMESTAMPTZ  NOT NULL DEFAULT now(),
    updated_at        TIMESTAMPTZ  NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_order_refunds_order_created
    ON order_refunds (order_id, created_at DESC);

CREATE UNIQUE INDEX IF NOT EXISTS idx_order_refunds_idempotency_key
    ON order_refunds (order_id, idempotency_key)
    WHERE idempotency_key IS NOT NULL;

-- ---------------------------------------------------------------------------
-- 8. Deduplication unique indexes (ADM-02, coupons case-insensitive code)
-- ---------------------------------------------------------------------------
CREATE UNIQUE INDEX IF NOT EXISTS idx_user_groups_manual_unique
    ON user_groups (user_id, group_id)
    WHERE source_order_id IS NULL;

CREATE UNIQUE INDEX IF NOT EXISTS idx_coupons_code_upper
    ON coupons (UPPER(code));

-- ---------------------------------------------------------------------------
-- 9. Missing domain CHECK constraints (verified against existing seeds & tests)
--    Deferred to Wave 2.2 due to pre-Wave-2.1 test/code conflicts:
--      * file_blobs: (status = 'orphan') = (ref_count = 0)
--          (live_pg19_behavior.rs:182 inserts ref_count=0 with default status='active';
--           moderation.rs:434,465 also pending F-02 fix in Wave 2.1.)
--      * verify_codes: dispatch_secret_enc IS NULL OR dispatch_state IN ('pending', 'claimed')
--          (bug_regressions_props.rs:1215-1216 inserts dispatch_state='sent' with non-NULL
--           dispatch_secret_enc to test CE-A3 wipe-on-consume; auth/worker terminal sweep
--           lands in Wave 2.1.)
-- ---------------------------------------------------------------------------
DO $$
DECLARE
    spec RECORD;
BEGIN
    FOR spec IN
        SELECT *
        FROM (VALUES
            ('users',              'chk_users_status',                        'status IN (0, 1)'),
            ('users',              'chk_users_base_capacity_nonneg',          'base_capacity >= 0'),
            ('users',              'chk_users_session_version_pos',           'session_version >= 1'),
            ('verify_codes',       'chk_verify_codes_event',                  'event IN (''register'', ''login'', ''reset_password'', ''bind'')'),
            ('verify_codes',       'chk_verify_codes_attempts_nonneg',        'attempts >= 0'),
            ('verify_codes',       'chk_verify_codes_dispatch_secret_consumed','consumed_at IS NULL OR dispatch_secret_enc IS NULL'),
            ('verify_codes',       'chk_verify_codes_claimed_expiry',         'dispatch_state <> ''claimed'' OR dispatch_claim_expires_at IS NOT NULL'),
            ('groups',             'chk_groups_not_default_and_guest',        'NOT (is_default AND is_guest)'),
            ('file_blobs',         'chk_file_blobs_dims_nonneg',              'width >= 0 AND height >= 0'),
            ('plan_prices',        'chk_plan_prices_duration_pos',            'duration_days IS NULL OR duration_days > 0'),
            ('coupons',            'chk_coupons_validity_window',             'valid_from IS NULL OR valid_until IS NULL OR valid_from <= valid_until'),
            ('feedbacks_hot',      'chk_feedbacks_status',                    'status IN (''pending'', ''reviewed'', ''resolved'')'),
            ('admin_exports_hot',  'chk_admin_exports_status',                'status IN (''pending'', ''running'', ''completed'', ''failed'', ''expired'')'),
            ('jobs',               'chk_jobs_queue',                          'queue IN (''critical'', ''default'', ''media'', ''photo_export_upload'')'),
            ('jobs',               'chk_jobs_lease_coherence',                '(reserved_at IS NULL AND claim_token = '''' AND lease_expires_at IS NULL) OR (reserved_at IS NOT NULL AND claim_token <> '''' AND lease_expires_at IS NOT NULL)'),
            ('tiering_watermarks', 'chk_tiering_watermarks_retention_pos',    'retention_days > 0'),
            ('tiering_watermarks', 'chk_tiering_watermarks_detaching_parity', '(detaching_partition = '''' AND detaching_from IS NULL AND detaching_to IS NULL) OR (detaching_partition <> '''' AND detaching_from IS NOT NULL AND detaching_to IS NOT NULL AND detaching_from < detaching_to)'),
            ('orders_hot',         'chk_orders_paid_at_parity',               '(status IN (''paid'', ''refunded'')) = (paid_at IS NOT NULL)')
        ) AS t(tbl, con, expr)
    LOOP
        IF NOT EXISTS (
            SELECT 1 FROM pg_constraint
            WHERE conname = spec.con
              AND conrelid = spec.tbl::regclass
        ) THEN
            EXECUTE format(
                'ALTER TABLE %I ADD CONSTRAINT %I CHECK (%s)',
                spec.tbl, spec.con, spec.expr
            );
        END IF;
    END LOOP;
END $$;
