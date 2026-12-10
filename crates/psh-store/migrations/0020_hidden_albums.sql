-- Hidden albums (Axion's `hidden-albums` extension, docs/AXION.md).
--
-- A hidden album, and every photo whose parent is a hidden album, is left
-- out of every listing the Proton API serves: album lists, folder
-- children, trash, and events (where it reads as deleted). It is still
-- reachable by ID. `hidden` is what upstream's `AlbumDto.Hidden` reports.
ALTER TABLE albums ADD COLUMN hidden INTEGER NOT NULL DEFAULT 0;

-- Whether the link was hidden when the event was recorded, so events can
-- be served as deletions to clients that must not see it.
ALTER TABLE volume_events ADD COLUMN is_hidden INTEGER NOT NULL DEFAULT 0;

-- A photo moved out of the timeline into a hidden album keeps its timeline
-- entry here: its name and node passphrase encrypted to the photos root,
-- and its hashes under the root's hash key. Unhiding puts them back, and
-- duplicate checks still find the photo, so a backup does not upload it
-- into the timeline again.
CREATE TABLE timeline_entries (
    photo_id                  TEXT PRIMARY KEY NOT NULL REFERENCES links(id) ON DELETE CASCADE,
    volume_id                 TEXT NOT NULL REFERENCES volumes(id) ON DELETE CASCADE,
    name                      TEXT NOT NULL,
    name_hash                 TEXT NOT NULL,
    name_signature_email      TEXT,
    node_passphrase           TEXT NOT NULL,
    node_passphrase_signature TEXT NOT NULL,
    signature_email           TEXT,
    content_hash              TEXT NOT NULL
) STRICT;
CREATE INDEX timeline_entries_name ON timeline_entries(volume_id, name_hash);
