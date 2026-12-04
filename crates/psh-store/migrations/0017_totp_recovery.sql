-- One-time recovery codes for accounts with an authenticator app. Each code
-- is stored as its SHA-256 digest and removed when used.
CREATE TABLE totp_recovery_codes (
    user_id   TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    code_hash BLOB NOT NULL,
    PRIMARY KEY (user_id, code_hash)
) STRICT;
