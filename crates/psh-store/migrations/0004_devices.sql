-- Devices (computers whose folders a desktop client backs up) and an index
-- for the trash listing.
--
-- A device owns a share of type 3 in the user's regular volume, whose root
-- folder is the device's top folder; the device's name is that folder's
-- encrypted name.

CREATE TABLE devices (
    id             TEXT PRIMARY KEY NOT NULL,
    volume_id      TEXT NOT NULL REFERENCES volumes(id) ON DELETE CASCADE,
    share_id       TEXT NOT NULL REFERENCES shares(id) ON DELETE CASCADE,
    -- 1 Windows, 2 macOS, 3 Linux.
    type           INTEGER NOT NULL,
    sync_state     INTEGER NOT NULL,
    created_at     INTEGER NOT NULL,
    last_sync_time INTEGER
) STRICT;
CREATE INDEX devices_volume ON devices(volume_id);

-- Trashed links of a volume, newest first.
CREATE INDEX links_trash ON links(volume_id, trashed_at) WHERE state = 2;
