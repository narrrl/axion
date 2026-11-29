-- Public links: a standard share opened to anyone who holds its URL, the
-- handshakes and sessions of its visitors, and links users saved.
--
-- The URL's fragment is a password the server never sees. The client seals
-- the share passphrase's session key with it (a SKESK) and hands over an
-- SRP verifier, so visitors prove the password without revealing it.

CREATE TABLE share_urls (
    seq                         INTEGER PRIMARY KEY,
    id                          TEXT NOT NULL UNIQUE,
    token                       TEXT NOT NULL UNIQUE,
    share_id                    TEXT NOT NULL REFERENCES shares(id) ON DELETE CASCADE,
    creator_email               TEXT NOT NULL,
    -- 4 viewer, 6 editor.
    permissions                 INTEGER NOT NULL,
    -- 2 generated password, 3 with a custom password.
    flags                       INTEGER NOT NULL,
    share_password_salt         TEXT NOT NULL,
    share_passphrase_key_packet TEXT NOT NULL,
    -- The link password encrypted to the creator's address key.
    password                    TEXT NOT NULL,
    srp_salt                    BLOB NOT NULL,
    srp_verifier                BLOB NOT NULL,
    expires_at                  INTEGER,
    max_accesses                INTEGER NOT NULL,
    num_accesses                INTEGER NOT NULL DEFAULT 0,
    created_at                  INTEGER NOT NULL
) STRICT;
-- One link per share, as Proton's clients expect.
CREATE UNIQUE INDEX share_urls_share ON share_urls(share_id);

CREATE TABLE public_handshakes (
    id               TEXT PRIMARY KEY NOT NULL,
    url_id           TEXT NOT NULL REFERENCES share_urls(id) ON DELETE CASCADE,
    secret           BLOB NOT NULL,
    server_ephemeral BLOB NOT NULL,
    expires_at       INTEGER NOT NULL
) STRICT;
CREATE INDEX public_handshakes_expiry ON public_handshakes(expires_at);

-- Visitor sessions have an access token only; visitors run the handshake
-- again when one expires.
CREATE TABLE public_sessions (
    uid         TEXT PRIMARY KEY NOT NULL,
    url_id      TEXT NOT NULL REFERENCES share_urls(id) ON DELETE CASCADE,
    access_hash BLOB NOT NULL,
    expires_at  INTEGER NOT NULL,
    created_at  INTEGER NOT NULL
) STRICT;
CREATE INDEX public_sessions_expiry ON public_sessions(expires_at);
CREATE INDEX public_sessions_url ON public_sessions(url_id);

CREATE TABLE bookmarks (
    seq                    INTEGER PRIMARY KEY,
    user_id                TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    url_id                 TEXT NOT NULL REFERENCES share_urls(id) ON DELETE CASCADE,
    -- The link password, encrypted and signed to the user's address key.
    encrypted_url_password TEXT NOT NULL,
    address_id             TEXT NOT NULL,
    address_key_id         TEXT NOT NULL,
    created_at             INTEGER NOT NULL
) STRICT;
CREATE UNIQUE INDEX bookmarks_user_url ON bookmarks(user_id, url_id);
