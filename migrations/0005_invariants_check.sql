-- Oh-My-Images Migration 0005: Relational Invariant CHECK Constraints

DO $$
BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint
        WHERE conname = 'chk_orders_payable_math' AND conrelid = 'orders_hot'::regclass
    ) THEN
        ALTER TABLE orders_hot
            ADD CONSTRAINT chk_orders_payable_math
            CHECK (discount_cents >= 0 AND amount_cents >= discount_cents AND payable_cents = amount_cents - discount_cents);
    END IF;

    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint
        WHERE conname = 'chk_orders_paid_timestamp' AND conrelid = 'orders_hot'::regclass
    ) THEN
        ALTER TABLE orders_hot
            ADD CONSTRAINT chk_orders_paid_timestamp
            CHECK (status <> 'paid' OR paid_at IS NOT NULL);
    END IF;

    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint
        WHERE conname = 'chk_coupons_usage_bounds' AND conrelid = 'coupons'::regclass
    ) THEN
        ALTER TABLE coupons
            ADD CONSTRAINT chk_coupons_usage_bounds
            CHECK (used_count >= 0 AND (max_uses IS NULL OR used_count <= max_uses));
    END IF;

    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint
        WHERE conname = 'chk_coupons_value_bounds' AND conrelid = 'coupons'::regclass
    ) THEN
        ALTER TABLE coupons
            ADD CONSTRAINT chk_coupons_value_bounds
            CHECK (
                (discount_type = 'percent' AND discount_value BETWEEN 1 AND 99)
                OR (discount_type = 'fixed' AND discount_value > 0)
            );
    END IF;

    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint
        WHERE conname = 'chk_exports_progress_bounds' AND conrelid = 'photo_exports_hot'::regclass
    ) THEN
        ALTER TABLE photo_exports_hot
            ADD CONSTRAINT chk_exports_progress_bounds
            CHECK (total_photos >= 0 AND processed_photos >= 0 AND failed_photos >= 0 AND processed_photos + failed_photos <= total_photos);
    END IF;
END $$;
