-- Oh-My-Images Migration 0013: Performance Indexes & Redundant Index Cleanup
-- Forward-only Tier 1/2/3 DDL; executes in BOTH pure PostgreSQL 19 and PG19+DuckLake modes.

-- ============================================================================
-- 1. High-Impact Hot-Path & Maintenance Indexes
-- ============================================================================

-- Authenticated upload rate-limit queries count rows including soft-deleted ones,
-- so they cannot use idx_photos_user_created (which filters WHERE is_deleted = false).
CREATE INDEX IF NOT EXISTS idx_photo_routes_user_created_all
    ON photo_routes (user_id, created_at DESC);

-- Guest upload rate-limit lookups by client IP.
CREATE INDEX IF NOT EXISTS idx_photo_details_hot_guest_ip
    ON photo_details_hot (upload_ip, created_at DESC)
    WHERE user_id IS NULL;

-- Orphan sweep orders by COALESCE(orphaned_at, created_at) WHERE ref_count = 0.
CREATE INDEX IF NOT EXISTS idx_blobs_orphan_effective
    ON file_blobs (COALESCE(orphaned_at, created_at))
    WHERE ref_count = 0;

-- Album cover-photo reverse lookup / ON DELETE SET NULL maintenance.
CREATE INDEX IF NOT EXISTS idx_albums_cover_photo
    ON albums (cover_photo_id)
    WHERE cover_photo_id IS NOT NULL;

-- Pending-order expiration scanner & coupon usage lookups.
CREATE INDEX IF NOT EXISTS idx_orders_hot_pending_expires
    ON orders_hot (expires_at)
    WHERE status = 'pending';

CREATE INDEX IF NOT EXISTS idx_orders_hot_coupon
    ON orders_hot (coupon_id)
    WHERE coupon_id IS NOT NULL;

-- Unread notification badge & listing on hot partition table.
CREATE INDEX IF NOT EXISTS idx_notifications_hot_unread
    ON notifications_hot (user_id)
    WHERE read_at IS NULL;

-- Ordered album photo pagination.
CREATE INDEX IF NOT EXISTS idx_album_photos_album_order
    ON album_photos (album_id, sort_order ASC, created_at DESC);

-- Verification-code expiry cleanup & encrypted retry-secret sweeper.
CREATE INDEX IF NOT EXISTS idx_verify_codes_expires
    ON verify_codes (expires_at);

CREATE INDEX IF NOT EXISTS idx_verify_codes_expires_secret
    ON verify_codes (expires_at)
    WHERE dispatch_secret_enc IS NOT NULL;

-- Ledger retention cleanup & failed-job listing.
CREATE INDEX IF NOT EXISTS idx_webhook_deliveries_created
    ON webhook_deliveries (created_at);

CREATE INDEX IF NOT EXISTS idx_job_effect_ledger_prunable
    ON job_effect_ledger (created_at)
    WHERE effect_scope <> 'order_settled_payment';

CREATE INDEX IF NOT EXISTS idx_failed_jobs_failed_at
    ON failed_jobs (failed_at DESC);

-- Missing leading foreign-key indexes for joins and DELETE RESTRICT/CASCADE checks.
CREATE INDEX IF NOT EXISTS idx_photo_routes_group_id
    ON photo_routes (group_id);

CREATE INDEX IF NOT EXISTS idx_shares_user_id
    ON shares (user_id);

CREATE INDEX IF NOT EXISTS idx_user_groups_group_id
    ON user_groups (group_id);

CREATE INDEX IF NOT EXISTS idx_plan_prices_plan_id
    ON plan_prices (plan_id);

CREATE INDEX IF NOT EXISTS idx_group_storages_storage_id
    ON group_storages (storage_id);

CREATE INDEX IF NOT EXISTS idx_group_drivers_driver_id
    ON group_drivers (driver_id);

CREATE INDEX IF NOT EXISTS idx_storage_drivers_driver_id
    ON storage_drivers (driver_id);

CREATE INDEX IF NOT EXISTS idx_plan_groups_group_id
    ON plan_groups (group_id);

-- ============================================================================
-- 2. Drop Redundant / Subsumed Indexes & Constraints
-- ============================================================================

-- Exact duplicate of idx_photos_explore (0001) with reordered AND predicates.
DROP INDEX IF EXISTS idx_photo_routes_explore_public;

-- Strictly subsumed by idx_blobs_storage_object_key UNIQUE (storage_id, object_key) (0001).
ALTER TABLE file_blobs
    DROP CONSTRAINT IF EXISTS file_blobs_storage_id_sha256_object_key_key;

-- Strict prefix of idx_oauth_user_driver UNIQUE (user_id, driver_id) (0007).
DROP INDEX IF EXISTS idx_oauth_user;

-- Strict prefix of idx_billing_rollups_unique_dim (bucket_time, user_id, group_id, storage_id) (0007).
DROP INDEX IF EXISTS idx_billing_rollups_bucket;

-- Superseded by idx_blobs_orphan_effective / idx_blobs_orphaned_at (0010).
DROP INDEX IF EXISTS idx_blobs_orphan;

-- Merge photo_routes_short_key_key (UNIQUE (short_key)) and idx_photo_routes_delivery_cover
-- (non-unique INCLUDE covering index) into a single UNIQUE (short_key) INCLUDE (...) constraint.
DO $$
BEGIN
    IF NOT EXISTS (
        SELECT 1
        FROM pg_index i
        JOIN pg_class c ON c.oid = i.indexrelid
        JOIN pg_namespace n ON n.oid = c.relnamespace
        WHERE n.nspname = current_schema()
          AND c.relname = 'photo_routes_short_key_key'
          AND i.indisunique
          AND i.indnatts > i.indnkeyatts
    ) THEN
        CREATE UNIQUE INDEX IF NOT EXISTS idx_photo_routes_short_key_cover_uniq
            ON photo_routes (short_key)
            INCLUDE (id, blob_id, user_id, group_id, visibility, scan_status, is_deleted, expires_at);
        ALTER TABLE photo_routes
            DROP CONSTRAINT IF EXISTS photo_routes_short_key_key;
        ALTER TABLE photo_routes
            ADD CONSTRAINT photo_routes_short_key_key
            UNIQUE USING INDEX idx_photo_routes_short_key_cover_uniq;
    END IF;
END $$;

DROP INDEX IF EXISTS idx_photo_routes_delivery_cover;
