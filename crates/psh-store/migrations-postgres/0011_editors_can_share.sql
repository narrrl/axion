-- Whether editors of a standard share may invite others and manage its
-- public link (upstream `EditorsCanShare`).
ALTER TABLE standard_shares ADD COLUMN editors_can_share BIGINT NOT NULL DEFAULT 0;
