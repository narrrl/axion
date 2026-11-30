-- Accounts, keys, addresses, sessions.
--
-- The PostgreSQL twin of `migrations/0001_accounts.sql`. Every migration
-- here mirrors the SQLite one of the same version, so both schemas answer
-- the same queries: booleans are BIGINT 0/1, times are BIGINT Unix seconds,
-- binary values are BYTEA, and tables that SQLite lists by its implicit
-- `rowid` get an identity column of that name. Key material is stored exactly as clients produced it.

CREATE TABLE instance_meta (
    key   TEXT PRIMARY KEY NOT NULL,
    value BYTEA NOT NULL
);

CREATE TABLE users (
    id             TEXT PRIMARY KEY NOT NULL,
    username       TEXT NOT NULL UNIQUE,
    display_name   TEXT NOT NULL,
    email          TEXT NOT NULL,
    created_at     BIGINT NOT NULL,
    max_space      BIGINT NOT NULL,
    used_space     BIGINT NOT NULL DEFAULT 0,
    srp_version    BIGINT NOT NULL,
    srp_salt       BYTEA NOT NULL,
    srp_verifier   BYTEA NOT NULL,
    totp_secret    BYTEA,
    totp_last_step BIGINT,
    disabled       BIGINT NOT NULL DEFAULT 0
);

CREATE TABLE user_keys (
    -- SQLite's implicit rowid: insertion order for listings.
    rowid BIGINT GENERATED ALWAYS AS IDENTITY,
    id          TEXT PRIMARY KEY NOT NULL,
    user_id     TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    private_key TEXT NOT NULL,
    fingerprint TEXT NOT NULL,
    key_salt    BYTEA NOT NULL,
    is_primary  BIGINT NOT NULL,
    active      BIGINT NOT NULL
);
CREATE INDEX user_keys_user ON user_keys(user_id);

CREATE TABLE addresses (
    id           TEXT PRIMARY KEY NOT NULL,
    user_id      TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    email        TEXT NOT NULL UNIQUE,
    display_name TEXT NOT NULL,
    sort_order   BIGINT NOT NULL,
    enabled      BIGINT NOT NULL
);
CREATE INDEX addresses_user ON addresses(user_id);

CREATE TABLE address_keys (
    -- SQLite's implicit rowid: insertion order for listings.
    rowid BIGINT GENERATED ALWAYS AS IDENTITY,
    id          TEXT PRIMARY KEY NOT NULL,
    address_id  TEXT NOT NULL REFERENCES addresses(id) ON DELETE CASCADE,
    private_key TEXT NOT NULL,
    public_key  TEXT NOT NULL,
    fingerprint TEXT NOT NULL,
    token       TEXT,
    signature   TEXT,
    is_primary  BIGINT NOT NULL,
    active      BIGINT NOT NULL
);
CREATE INDEX address_keys_address ON address_keys(address_id);

CREATE TABLE srp_handshakes (
    id               TEXT PRIMARY KEY NOT NULL,
    username         TEXT NOT NULL,
    user_id          TEXT REFERENCES users(id) ON DELETE CASCADE,
    secret           BYTEA NOT NULL,
    server_ephemeral BYTEA NOT NULL,
    expires_at       BIGINT NOT NULL
);
CREATE INDEX srp_handshakes_expiry ON srp_handshakes(expires_at);

CREATE TABLE sessions (
    uid                  TEXT PRIMARY KEY NOT NULL,
    user_id              TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    access_hash          BYTEA NOT NULL,
    refresh_hash         BYTEA NOT NULL,
    access_expires_at    BIGINT NOT NULL,
    refresh_expires_at   BIGINT NOT NULL,
    password_scope_until BIGINT NOT NULL,
    awaiting_2fa         BIGINT NOT NULL,
    created_at           BIGINT NOT NULL,
    last_seen_at         BIGINT NOT NULL,
    app_version          TEXT NOT NULL,
    user_agent           TEXT
);
CREATE INDEX sessions_user ON sessions(user_id);
CREATE INDEX sessions_expiry ON sessions(refresh_expires_at);
