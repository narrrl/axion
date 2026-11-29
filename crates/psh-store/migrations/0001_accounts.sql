-- Accounts, keys, addresses, sessions.
--
-- Booleans are INTEGER 0/1, times are INTEGER Unix seconds, binary values
-- are BLOB. Key material is stored exactly as clients produced it.

CREATE TABLE instance_meta (
    key   TEXT PRIMARY KEY NOT NULL,
    value BLOB NOT NULL
) STRICT;

CREATE TABLE users (
    id             TEXT PRIMARY KEY NOT NULL,
    username       TEXT NOT NULL UNIQUE,
    display_name   TEXT NOT NULL,
    email          TEXT NOT NULL,
    created_at     INTEGER NOT NULL,
    max_space      INTEGER NOT NULL,
    used_space     INTEGER NOT NULL DEFAULT 0,
    srp_version    INTEGER NOT NULL,
    srp_salt       BLOB NOT NULL,
    srp_verifier   BLOB NOT NULL,
    totp_secret    BLOB,
    totp_last_step INTEGER,
    disabled       INTEGER NOT NULL DEFAULT 0
) STRICT;

CREATE TABLE user_keys (
    id          TEXT PRIMARY KEY NOT NULL,
    user_id     TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    private_key TEXT NOT NULL,
    fingerprint TEXT NOT NULL,
    key_salt    BLOB NOT NULL,
    is_primary  INTEGER NOT NULL,
    active      INTEGER NOT NULL
) STRICT;
CREATE INDEX user_keys_user ON user_keys(user_id);

CREATE TABLE addresses (
    id           TEXT PRIMARY KEY NOT NULL,
    user_id      TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    email        TEXT NOT NULL UNIQUE,
    display_name TEXT NOT NULL,
    sort_order   INTEGER NOT NULL,
    enabled      INTEGER NOT NULL
) STRICT;
CREATE INDEX addresses_user ON addresses(user_id);

CREATE TABLE address_keys (
    id          TEXT PRIMARY KEY NOT NULL,
    address_id  TEXT NOT NULL REFERENCES addresses(id) ON DELETE CASCADE,
    private_key TEXT NOT NULL,
    public_key  TEXT NOT NULL,
    fingerprint TEXT NOT NULL,
    token       TEXT,
    signature   TEXT,
    is_primary  INTEGER NOT NULL,
    active      INTEGER NOT NULL
) STRICT;
CREATE INDEX address_keys_address ON address_keys(address_id);

CREATE TABLE srp_handshakes (
    id               TEXT PRIMARY KEY NOT NULL,
    username         TEXT NOT NULL,
    user_id          TEXT REFERENCES users(id) ON DELETE CASCADE,
    secret           BLOB NOT NULL,
    server_ephemeral BLOB NOT NULL,
    expires_at       INTEGER NOT NULL
) STRICT;
CREATE INDEX srp_handshakes_expiry ON srp_handshakes(expires_at);

CREATE TABLE sessions (
    uid                  TEXT PRIMARY KEY NOT NULL,
    user_id              TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    access_hash          BLOB NOT NULL,
    refresh_hash         BLOB NOT NULL,
    access_expires_at    INTEGER NOT NULL,
    refresh_expires_at   INTEGER NOT NULL,
    password_scope_until INTEGER NOT NULL,
    awaiting_2fa         INTEGER NOT NULL,
    created_at           INTEGER NOT NULL,
    last_seen_at         INTEGER NOT NULL,
    app_version          TEXT NOT NULL,
    user_agent           TEXT
) STRICT;
CREATE INDEX sessions_user ON sessions(user_id);
CREATE INDEX sessions_expiry ON sessions(refresh_expires_at);
