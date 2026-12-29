-- Oh-My-Images Migration 0011: Protected verify-code dispatch state machine & short-lived encrypted retry secret
-- Forward-only Tier 1 DDL; executes cleanly in BOTH pure PostgreSQL 19 and PG19+DuckLake modes.

ALTER TABLE verify_codes
    ADD COLUMN IF NOT EXISTS dispatch_state VARCHAR(16) NOT NULL DEFAULT 'pending',
    ADD COLUMN IF NOT EXISTS dispatch_claim_expires_at TIMESTAMPTZ,
    ADD COLUMN IF NOT EXISTS dispatch_secret_enc BYTEA;

UPDATE verify_codes
SET dispatch_state = 'sent',
    dispatch_secret_enc = NULL,
    dispatch_claim_expires_at = NULL
WHERE dispatched_at IS NOT NULL AND dispatch_state = 'pending';

DO $$
BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint
        WHERE conname = 'chk_verify_codes_dispatch_state' AND conrelid = 'verify_codes'::regclass
    ) THEN
        ALTER TABLE verify_codes
            ADD CONSTRAINT chk_verify_codes_dispatch_state
            CHECK (dispatch_state IN ('pending', 'claimed', 'sent', 'uncertain', 'failed'));
    END IF;
END $$;
