-- Oh-My-Images Migration 0010: Track exact orphan transition timestamp on file_blobs
-- Forward-only Tier 1 DDL; executes cleanly in BOTH pure PostgreSQL 19 and PG19+DuckLake modes.

ALTER TABLE file_blobs
    ADD COLUMN IF NOT EXISTS orphaned_at TIMESTAMPTZ;

UPDATE file_blobs
SET orphaned_at = COALESCE(orphaned_at, created_at)
WHERE (ref_count <= 0 OR status = 'orphan') AND orphaned_at IS NULL;

CREATE INDEX IF NOT EXISTS idx_blobs_orphaned_at
    ON file_blobs (orphaned_at)
    WHERE ref_count = 0;
