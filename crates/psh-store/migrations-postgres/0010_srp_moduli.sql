-- An instance can serve its own SRP modulus. Verifiers are bound to the
-- modulus they were made over, so each records its modulus. Rows made
-- before this migration are over Proton's published modulus.

ALTER TABLE users ADD COLUMN srp_modulus_id TEXT NOT NULL DEFAULT 'psh-modulus-1';
ALTER TABLE share_urls ADD COLUMN srp_modulus_id TEXT NOT NULL DEFAULT 'psh-modulus-1';
