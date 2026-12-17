-- Oh-My-Images Migration 0007: Hot-Path Indexes, Singleton Uniqueness & Relational Invariants
-- Executes in BOTH pure PostgreSQL 19 and PG19+DuckLake modes.

-- 1. Critical Hot-Path Indexes (eliminates O(N*M) seq-scans on dedup, explore, delivery, auth, worker)
CREATE INDEX IF NOT EXISTS idx_photo_routes_blob_id
    ON photo_routes (blob_id);

CREATE INDEX IF NOT EXISTS idx_likes_target
    ON likes (target_type, target_id);

CREATE INDEX IF NOT EXISTS idx_shareables_target
    ON shareables (target_type, target_id);

CREATE INDEX IF NOT EXISTS idx_photo_routes_delivery_cover
    ON photo_routes (short_key)
    INCLUDE (id, blob_id, user_id, group_id, visibility, scan_status, is_deleted, expires_at);

CREATE INDEX IF NOT EXISTS idx_photo_routes_explore_public
    ON photo_routes (created_at DESC)
    WHERE is_deleted = false AND visibility = 'public' AND scan_status = 'passed';

CREATE INDEX IF NOT EXISTS idx_verify_codes_target_sent
    ON verify_codes (target, last_sent_at DESC);

CREATE INDEX IF NOT EXISTS idx_jobs_stale_lease
    ON jobs (lease_expires_at)
    WHERE reserved_at IS NOT NULL;

CREATE INDEX IF NOT EXISTS idx_billing_rollups_bucket
    ON billing_usage_rollups_hot (bucket_time DESC);

-- 2. Billing Rollup Upsert Key (prevents hourly row explosion on AccessLogCollector flushes)
WITH agg AS (
    SELECT bucket_time, user_id, group_id, storage_id,
           SUM(upload_count) AS upload_count,
           SUM(bytes_in) AS bytes_in,
           SUM(bytes_out) AS bytes_out,
           SUM(request_count) AS request_count
    FROM billing_usage_rollups_hot
    GROUP BY bucket_time, user_id, group_id, storage_id
    HAVING COUNT(*) > 1
),
deleted AS (
    DELETE FROM billing_usage_rollups_hot b
    USING agg a
    WHERE b.bucket_time = a.bucket_time
      AND b.user_id IS NOT DISTINCT FROM a.user_id
      AND b.group_id IS NOT DISTINCT FROM a.group_id
      AND b.storage_id IS NOT DISTINCT FROM a.storage_id
)
INSERT INTO billing_usage_rollups_hot (bucket_time, user_id, group_id, storage_id, upload_count, bytes_in, bytes_out, request_count)
SELECT bucket_time, user_id, group_id, storage_id, upload_count, bytes_in, bytes_out, request_count
FROM agg;

CREATE UNIQUE INDEX IF NOT EXISTS idx_billing_rollups_unique_dim
    ON billing_usage_rollups_hot (bucket_time, user_id, group_id, storage_id)
    NULLS NOT DISTINCT;

-- 3. Idempotent Deduplication & Singleton/Identity Partial Unique Indexes
WITH ranked_default AS (
    SELECT id, ROW_NUMBER() OVER (ORDER BY created_at ASC, id ASC) AS rn
    FROM groups WHERE is_default = true
)
UPDATE groups SET is_default = false
WHERE id IN (SELECT id FROM ranked_default WHERE rn > 1);

WITH ranked_guest AS (
    SELECT id, ROW_NUMBER() OVER (ORDER BY created_at ASC, id ASC) AS rn
    FROM groups WHERE is_guest = true
)
UPDATE groups SET is_guest = false
WHERE id IN (SELECT id FROM ranked_guest WHERE rn > 1);

WITH ranked_drivers AS (
    SELECT id, ROW_NUMBER() OVER (PARTITION BY category ORDER BY created_at ASC, id ASC) AS rn
    FROM drivers WHERE is_default = true
)
UPDATE drivers SET is_default = false
WHERE id IN (SELECT id FROM ranked_drivers WHERE rn > 1);

WITH ranked_themes AS (
    SELECT id, ROW_NUMBER() OVER (ORDER BY created_at ASC, id ASC) AS rn
    FROM themes WHERE is_active = true
)
UPDATE themes SET is_active = false
WHERE id IN (SELECT id FROM ranked_themes WHERE rn > 1);

CREATE UNIQUE INDEX IF NOT EXISTS idx_groups_single_default
    ON groups (is_default) WHERE is_default = true;

CREATE UNIQUE INDEX IF NOT EXISTS idx_groups_single_guest
    ON groups (is_guest) WHERE is_guest = true;

CREATE UNIQUE INDEX IF NOT EXISTS idx_drivers_single_default_per_cat
    ON drivers (category) WHERE is_default = true;

CREATE UNIQUE INDEX IF NOT EXISTS idx_themes_single_active
    ON themes (is_active) WHERE is_active = true;

UPDATE users
SET email = lower(btrim(email))
WHERE email IS NOT NULL AND email <> lower(btrim(email));

CREATE UNIQUE INDEX IF NOT EXISTS idx_users_email_lower
    ON users (lower(email)) WHERE email IS NOT NULL;

CREATE UNIQUE INDEX IF NOT EXISTS idx_oauth_user_driver
    ON oauth_identities (user_id, driver_id);

CREATE UNIQUE INDEX IF NOT EXISTS idx_user_groups_order_group
    ON user_groups (source_order_id, group_id) WHERE source_order_id IS NOT NULL;

CREATE UNIQUE INDEX IF NOT EXISTS idx_user_capacities_order
    ON user_capacities (source_order_id) WHERE source_order_id IS NOT NULL;

-- 4. Safe Relational CHECK Constraints
DO $$
BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint
        WHERE conname = 'chk_file_blobs_nonneg_orphan' AND conrelid = 'file_blobs'::regclass
    ) THEN
        ALTER TABLE file_blobs
            ADD CONSTRAINT chk_file_blobs_nonneg_orphan
            CHECK (ref_count >= 0 AND NOT (status = 'orphan' AND ref_count > 0));
    END IF;

    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint
        WHERE conname = 'chk_albums_photo_count_nonneg' AND conrelid = 'albums'::regclass
    ) THEN
        ALTER TABLE albums
            ADD CONSTRAINT chk_albums_photo_count_nonneg
            CHECK (photo_count >= 0);
    END IF;

    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint
        WHERE conname = 'chk_tags_usage_count_nonneg' AND conrelid = 'tags'::regclass
    ) THEN
        ALTER TABLE tags
            ADD CONSTRAINT chk_tags_usage_count_nonneg
            CHECK (usage_count >= 0);
    END IF;

    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint
        WHERE conname = 'chk_shares_views_nonneg' AND conrelid = 'shares'::regclass
    ) THEN
        ALTER TABLE shares
            ADD CONSTRAINT chk_shares_views_nonneg
            CHECK (views >= 0);
    END IF;

    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint
        WHERE conname = 'chk_jobs_attempts_bounds' AND conrelid = 'jobs'::regclass
    ) THEN
        UPDATE jobs SET attempts = LEAST(GREATEST(attempts, 0), GREATEST(max_attempts, 1)),
                        max_attempts = GREATEST(max_attempts, 1)
        WHERE attempts < 0 OR max_attempts <= 0 OR attempts > max_attempts;
        ALTER TABLE jobs
            ADD CONSTRAINT chk_jobs_attempts_bounds
            CHECK (attempts >= 0 AND max_attempts > 0 AND attempts <= max_attempts);
    END IF;

    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint
        WHERE conname = 'chk_tickets_closed_at_parity' AND conrelid = 'tickets_hot'::regclass
    ) THEN
        UPDATE tickets_hot SET closed_at = COALESCE(closed_at, now()) WHERE status = 'closed' AND closed_at IS NULL;
        UPDATE tickets_hot SET closed_at = NULL WHERE status <> 'closed' AND closed_at IS NOT NULL;
        ALTER TABLE tickets_hot
            ADD CONSTRAINT chk_tickets_closed_at_parity
            CHECK ((status = 'closed') = (closed_at IS NOT NULL));
    END IF;
END $$;
