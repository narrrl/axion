-- Albums: links of type 3 in a photos volume's root folder, and the photos
-- added to them.
--
-- An album is a folder-shaped link (its own node key and hash key) whose
-- members stay where they are: adding a photo records its name and node
-- passphrase re-encrypted to the album key, so whoever holds only the album
-- key can open it, while the photo keeps its place in the timeline.

-- Album names are not unique (Proton allows two albums of the same name), so
-- only folders and files hold their name among siblings.
DROP INDEX links_sibling_name;
CREATE UNIQUE INDEX links_sibling_name ON links(parent_id, name_hash)
    WHERE state IN (0, 1) AND type IN (1, 2);

CREATE TABLE albums (
    link_id          TEXT PRIMARY KEY NOT NULL REFERENCES links(id) ON DELETE CASCADE,
    volume_id        TEXT NOT NULL REFERENCES volumes(id) ON DELETE CASCADE,
    -- A locked album takes no new photos.
    locked           INTEGER NOT NULL DEFAULT 0,
    cover_link_id    TEXT REFERENCES links(id) ON DELETE SET NULL,
    -- Last time photos were added or removed.
    last_activity_at INTEGER NOT NULL
) STRICT;
CREATE INDEX albums_volume ON albums(volume_id);

CREATE TABLE album_photos (
    seq                       INTEGER PRIMARY KEY,
    album_id                  TEXT NOT NULL REFERENCES albums(link_id) ON DELETE CASCADE,
    photo_id                  TEXT NOT NULL REFERENCES links(id) ON DELETE CASCADE,
    -- The photo's name encrypted to the album key, and its HMAC under the
    -- album's hash key.
    name                      TEXT NOT NULL,
    name_hash                 TEXT NOT NULL,
    name_signature_email      TEXT NOT NULL,
    -- The photo's node passphrase re-encrypted to the album key.
    node_passphrase           TEXT NOT NULL,
    node_passphrase_signature TEXT,
    signature_email           TEXT,
    -- HMAC of the plaintext SHA-1 under the album's hash key.
    content_hash              TEXT NOT NULL,
    added_at                  INTEGER NOT NULL
) STRICT;
CREATE UNIQUE INDEX album_photos_member ON album_photos(album_id, photo_id);
CREATE INDEX album_photos_photo ON album_photos(photo_id);
