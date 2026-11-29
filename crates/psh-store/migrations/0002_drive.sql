-- The drive tree: volumes, shares, links and the per-volume event stream.
--
-- `seq` columns are INTEGER PRIMARY KEY (the rowid): a stable order for
-- listings and the event stream that never leaves the server. Clients only
-- ever see the random TEXT ids.

CREATE TABLE volumes (
    id           TEXT PRIMARY KEY NOT NULL,
    user_id      TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    type         INTEGER NOT NULL,
    state        INTEGER NOT NULL,
    created_at   INTEGER NOT NULL,
    modified_at  INTEGER NOT NULL,
    used_space   INTEGER NOT NULL DEFAULT 0,
    share_id     TEXT NOT NULL,
    root_link_id TEXT NOT NULL
) STRICT;
CREATE INDEX volumes_user ON volumes(user_id);
-- At most one active volume of each type per user.
CREATE UNIQUE INDEX volumes_one_active ON volumes(user_id, type) WHERE state = 1;

CREATE TABLE shares (
    id                   TEXT PRIMARY KEY NOT NULL,
    volume_id            TEXT NOT NULL REFERENCES volumes(id) ON DELETE CASCADE,
    type                 INTEGER NOT NULL,
    root_link_id         TEXT NOT NULL,
    creator_email        TEXT NOT NULL,
    address_id           TEXT NOT NULL,
    address_key_id       TEXT NOT NULL,
    key                  TEXT NOT NULL,
    passphrase           TEXT NOT NULL,
    passphrase_signature TEXT NOT NULL,
    created_at           INTEGER NOT NULL,
    modified_at          INTEGER NOT NULL
) STRICT;
CREATE INDEX shares_volume ON shares(volume_id);

CREATE TABLE links (
    seq                       INTEGER PRIMARY KEY,
    id                        TEXT NOT NULL UNIQUE,
    volume_id                 TEXT NOT NULL REFERENCES volumes(id) ON DELETE CASCADE,
    parent_id                 TEXT REFERENCES links(id) ON DELETE CASCADE,
    type                      INTEGER NOT NULL,
    state                     INTEGER NOT NULL,
    created_at                INTEGER NOT NULL,
    modified_at               INTEGER NOT NULL,
    trashed_at                INTEGER,
    name                      TEXT NOT NULL,
    name_hash                 TEXT,
    node_key                  TEXT NOT NULL,
    node_passphrase           TEXT NOT NULL,
    node_passphrase_signature TEXT NOT NULL,
    signature_email           TEXT,
    name_signature_email      TEXT,
    -- Folders only.
    node_hash_key             TEXT,
    xattr                     TEXT
) STRICT;
CREATE INDEX links_volume ON links(volume_id);
CREATE INDEX links_children ON links(parent_id, state, seq);
-- Drafts and active links hold their name; trashed ones do not.
CREATE UNIQUE INDEX links_sibling_name ON links(parent_id, name_hash) WHERE state IN (0, 1);

CREATE TABLE volume_events (
    seq        INTEGER PRIMARY KEY,
    id         TEXT NOT NULL UNIQUE,
    volume_id  TEXT NOT NULL REFERENCES volumes(id) ON DELETE CASCADE,
    type       INTEGER NOT NULL,
    -- No foreign key: a delete event outlives its link.
    link_id    TEXT NOT NULL,
    parent_id  TEXT,
    is_trashed INTEGER NOT NULL,
    is_shared  INTEGER NOT NULL,
    created_at INTEGER NOT NULL
) STRICT;
CREATE INDEX volume_events_volume ON volume_events(volume_id, seq);
