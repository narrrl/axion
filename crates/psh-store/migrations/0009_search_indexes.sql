-- Search indexes that clients build, encrypt and sync through
-- `x/v1/search-indexes` (docs/ARCHITECTURE.md, Extensions). The server keeps
-- each one as an opaque blob; only its name, size and revision are visible.

CREATE TABLE search_indexes (
    user_id     TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    -- Chosen by the client, e.g. "drive-names-v1".
    name        TEXT NOT NULL,
    -- Starts at 1 and grows by one per write; writers send the revision they
    -- read, so a concurrent write is refused instead of lost.
    revision    INTEGER NOT NULL,
    -- Key in the blob store. Never reused: every write stores a new blob.
    blob_id     TEXT NOT NULL,
    size        INTEGER NOT NULL,
    modify_time INTEGER NOT NULL,
    PRIMARY KEY (user_id, name)
) STRICT;

-- A replaced or deleted index leaves its blob to the orphan sweep, the same
-- way a deleted block does, whatever removed the row (a write, a delete, or
-- the user's deletion).
CREATE TRIGGER search_indexes_replaced AFTER UPDATE OF blob_id ON search_indexes
WHEN old.blob_id != new.blob_id BEGIN
    INSERT OR IGNORE INTO orphan_blobs (id) VALUES (old.blob_id);
END;

CREATE TRIGGER search_indexes_deleted AFTER DELETE ON search_indexes BEGIN
    INSERT OR IGNORE INTO orphan_blobs (id) VALUES (old.blob_id);
END;
