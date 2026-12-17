-- 0012_pages_placement.sql
-- Independent primary-navigation (desktop top bar + mobile drawer) vs footer placement
-- and optional footer column grouping for custom pages.

ALTER TABLE pages
    ADD COLUMN IF NOT EXISTS show_in_nav    BOOLEAN     NOT NULL DEFAULT false,
    ADD COLUMN IF NOT EXISTS show_in_footer BOOLEAN     NOT NULL DEFAULT true,
    ADD COLUMN IF NOT EXISTS footer_group   VARCHAR(64) NOT NULL DEFAULT '';
