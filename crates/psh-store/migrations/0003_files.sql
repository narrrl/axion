-- Files: revisions, their content and thumbnail blocks, and the queue of
-- block payloads to delete from the blob store.
--
-- A file link is a draft (state 0) until its first revision is sealed. Each
-- file has at most one draft revision and at most one active revision; older
-- sealed revisions are obsolete (state 2) and stay restorable.

ALTER TABLE links ADD COLUMN media_type TEXT;
-- Base64 PKESK of the content key, addressed to the node key.
ALTER TABLE links ADD COLUMN content_key_packet TEXT;
ALTER TABLE links ADD COLUMN content_key_packet_signature TEXT;

CREATE TABLE revisions (
    seq                INTEGER PRIMARY KEY,
    id                 TEXT NOT NULL UNIQUE,
    link_id            TEXT NOT NULL REFERENCES links(id) ON DELETE CASCADE,
    state              INTEGER NOT NULL,
    created_at         INTEGER NOT NULL,
    -- Encrypted bytes of all blocks and thumbnails, set when sealed.
    size               INTEGER NOT NULL DEFAULT 0,
    -- The client session that opened the draft, so it can clear its own
    -- abandoned drafts.
    client_uid         TEXT,
    intended_size      INTEGER,
    manifest_signature TEXT,
    signature_email    TEXT,
    xattr              TEXT
) STRICT;
CREATE INDEX revisions_link ON revisions(link_id, seq);
CREATE UNIQUE INDEX revisions_one_draft ON revisions(link_id) WHERE state = 0;
CREATE UNIQUE INDEX revisions_one_active ON revisions(link_id) WHERE state = 1;

-- Content blocks and thumbnails share this table: both are encrypted
-- payloads in the blob store, keyed by `blob_id`. An uploaded block's blob
-- has the block's own ID; a copied file's blocks share the original's
-- blobs. A content block has an `idx` (1-based) and a verifier token; a
-- thumbnail has a `thumbnail_type`.
CREATE TABLE blocks (
    id             TEXT PRIMARY KEY NOT NULL,
    blob_id        TEXT NOT NULL,
    revision_id    TEXT NOT NULL REFERENCES revisions(id) ON DELETE CASCADE,
    idx            INTEGER,
    thumbnail_type INTEGER,
    size           INTEGER NOT NULL,
    -- Base64 SHA-256 of the payload.
    hash           TEXT NOT NULL,
    enc_signature  TEXT,
    verifier_token BLOB,
    stored         INTEGER NOT NULL DEFAULT 0,
    CHECK ((idx IS NULL) <> (thumbnail_type IS NULL))
) STRICT;
CREATE UNIQUE INDEX blocks_content ON blocks(revision_id, idx) WHERE idx IS NOT NULL;
CREATE UNIQUE INDEX blocks_thumbnail ON blocks(revision_id, thumbnail_type)
    WHERE thumbnail_type IS NOT NULL;
CREATE INDEX blocks_blob ON blocks(blob_id);

-- Payloads no block refers to any more. Filled by trigger, so every way a
-- block row disappears (a revision, a link or a whole user deleted) is
-- covered; a background task deletes the payloads and then these rows.
-- Blob IDs are never reused, so a queued blob cannot gain a new reference.
CREATE TABLE orphan_blobs (
    id TEXT PRIMARY KEY NOT NULL
) STRICT;

CREATE TRIGGER blocks_orphan AFTER DELETE ON blocks
WHEN NOT EXISTS (SELECT 1 FROM blocks WHERE blob_id = old.blob_id) BEGIN
    INSERT OR IGNORE INTO orphan_blobs (id) VALUES (old.blob_id);
END;
