-- Photos: what the server knows about files on a photos volume.
--
-- A photo is an ordinary file link; sealing a revision with a `Photo` block
-- records its capture time, content hash and tags here. All of these are
-- visible to the server on Proton too: the timeline is sorted by capture
-- time, and duplicate detection compares name and content HMACs.

CREATE TABLE photos (
    link_id            TEXT PRIMARY KEY NOT NULL REFERENCES links(id) ON DELETE CASCADE,
    volume_id          TEXT NOT NULL REFERENCES volumes(id) ON DELETE CASCADE,
    capture_time       INTEGER NOT NULL,
    -- Lowercase hex HMAC-SHA256 of the plaintext SHA-1, under the photos
    -- root's hash key.
    content_hash       TEXT NOT NULL,
    -- Set on a related photo (the video of a live photo, a burst sibling):
    -- the main photo it belongs to. Related photos are not on the timeline.
    main_photo_link_id TEXT REFERENCES links(id) ON DELETE SET NULL
) STRICT;
CREATE INDEX photos_timeline ON photos(volume_id, capture_time);
CREATE INDEX photos_related ON photos(main_photo_link_id) WHERE main_photo_link_id IS NOT NULL;

-- Proton's `TagType`: 0 favorite, 1 screenshot, 2 video, 3 live photo,
-- 4 motion photo, 5 selfie, 6 portrait, 7 burst, 8 panorama, 9 RAW.
CREATE TABLE photo_tags (
    link_id TEXT NOT NULL REFERENCES photos(link_id) ON DELETE CASCADE,
    tag     INTEGER NOT NULL,
    PRIMARY KEY (link_id, tag)
) STRICT;
CREATE INDEX photo_tags_tag ON photo_tags(tag, link_id);
