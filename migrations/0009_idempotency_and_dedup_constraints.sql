-- Oh-My-Images Migration 0009: Idempotency Keys, Webhook Deduplication, Job Effect Ledger & Queue Constraints
-- Forward-only Tier 1 DDL; executes cleanly in BOTH pure PostgreSQL 19 and PG19+DuckLake modes.

-- 1. Client/API Idempotency Keys (create_order, initiate_payment, ai_task, admin_export, photo_export)
CREATE TABLE IF NOT EXISTS idempotency_keys (
    scope           VARCHAR(64)  NOT NULL,
    actor_key       VARCHAR(128) NOT NULL,
    idempotency_key VARCHAR(192) NOT NULL,
    request_hash    CHAR(64)     NOT NULL,
    response_json   JSONB,
    created_at      TIMESTAMPTZ  NOT NULL DEFAULT now(),
    expires_at      TIMESTAMPTZ  NOT NULL DEFAULT (now() + interval '24 hours'),
    PRIMARY KEY (scope, actor_key, idempotency_key)
);
CREATE INDEX IF NOT EXISTS idx_idempotency_keys_expires
    ON idempotency_keys (expires_at);

-- 2. Verified Payment Webhook & Return Delivery Ledger
CREATE TABLE IF NOT EXISTS webhook_deliveries (
    driver_id        UUID         NOT NULL,
    delivery_key     VARCHAR(192) NOT NULL,
    payment_no       VARCHAR(64)  NOT NULL DEFAULT '',
    trade_no         VARCHAR(64)  NOT NULL DEFAULT '',
    order_status     VARCHAR(16)  NOT NULL DEFAULT '',
    payment_status   VARCHAR(16)  NOT NULL DEFAULT '',
    ack_body         TEXT         NOT NULL DEFAULT '',
    ack_content_type VARCHAR(128) NOT NULL DEFAULT '',
    created_at       TIMESTAMPTZ  NOT NULL DEFAULT now(),
    PRIMARY KEY (driver_id, delivery_key)
);
CREATE INDEX IF NOT EXISTS idx_webhook_deliveries_payment
    ON webhook_deliveries (payment_no) WHERE payment_no <> '';

-- 3. Exactly-Once Side-Effect Ledger (order_settled_payment, photo_scan_verdict, ai_enhance, photo_rehandle)
CREATE TABLE IF NOT EXISTS job_effect_ledger (
    effect_scope VARCHAR(64)  NOT NULL,
    effect_key   VARCHAR(192) NOT NULL,
    result_json  JSONB        NOT NULL DEFAULT '{}'::jsonb,
    created_at   TIMESTAMPTZ  NOT NULL DEFAULT now(),
    PRIMARY KEY (effect_scope, effect_key)
);

-- 4. Queue Active Job Deduplication Key
ALTER TABLE jobs ADD COLUMN IF NOT EXISTS idempotency_key VARCHAR(192);
CREATE UNIQUE INDEX IF NOT EXISTS idx_jobs_active_idempotency_key
    ON jobs (queue, job_type, idempotency_key)
    WHERE idempotency_key IS NOT NULL;

-- 5. Atomic Verification Code Dispatch Claim Timestamp
ALTER TABLE verify_codes ADD COLUMN IF NOT EXISTS dispatched_at TIMESTAMPTZ;
