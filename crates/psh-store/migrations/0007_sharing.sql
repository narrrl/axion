-- Sharing with other users of the instance: standard shares on a node,
-- their members, and invitations to join them.
--
-- A standard share (type 2) is a share whose root is a node below a
-- volume's root. Its key is the owner's, locked with a passphrase that the
-- owner's client encrypted to the shared node's key and to the owner's
-- address key. Each member gets one more key packet for that passphrase,
-- addressed to the member's address key; the server splices it into the
-- message when the member reads the share. Nothing here is decryptable by
-- the server.

-- The node's passphrase and name session keys, re-encrypted to the share
-- key, so that holding the share key opens the shared node.
CREATE TABLE standard_shares (
    share_id              TEXT PRIMARY KEY NOT NULL REFERENCES shares(id) ON DELETE CASCADE,
    passphrase_key_packet TEXT NOT NULL,
    name_key_packet       TEXT NOT NULL
) STRICT;
-- A node has at most one standard share.
CREATE UNIQUE INDEX shares_standard_root ON shares(root_link_id) WHERE type = 2;

-- Deleting a shared node for good deletes its share, and with it the
-- members and invitations.
CREATE TRIGGER standard_share_root_deleted AFTER DELETE ON links
BEGIN
    DELETE FROM shares WHERE root_link_id = OLD.id AND type = 2;
END;

CREATE TABLE share_members (
    seq                   INTEGER PRIMARY KEY,
    id                    TEXT NOT NULL UNIQUE,
    share_id              TEXT NOT NULL REFERENCES shares(id) ON DELETE CASCADE,
    user_id               TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    -- The member's address the invitation was for, and its email.
    address_id            TEXT NOT NULL,
    email                 TEXT NOT NULL,
    inviter_email         TEXT NOT NULL,
    -- 4 viewer, 6 editor, 22 admin.
    permissions           INTEGER NOT NULL,
    -- The share passphrase's session key encrypted to the member's address
    -- key (base64 PKESK), the inviter's signature over it, and the member's
    -- signature over the session key, made when accepting.
    key_packet            TEXT NOT NULL,
    key_packet_signature  TEXT NOT NULL,
    session_key_signature TEXT NOT NULL,
    invited_at            INTEGER NOT NULL,
    created_at            INTEGER NOT NULL
) STRICT;
CREATE UNIQUE INDEX share_members_user ON share_members(share_id, user_id);
CREATE INDEX share_members_by_user ON share_members(user_id);

CREATE TABLE share_invitations (
    seq                  INTEGER PRIMARY KEY,
    id                   TEXT NOT NULL UNIQUE,
    share_id             TEXT NOT NULL REFERENCES shares(id) ON DELETE CASCADE,
    inviter_email        TEXT NOT NULL,
    -- As the inviter typed it; matched lowercase.
    invitee_email        TEXT NOT NULL,
    invitee_user_id      TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    invitee_address_id   TEXT NOT NULL,
    permissions          INTEGER NOT NULL,
    key_packet           TEXT NOT NULL,
    key_packet_signature TEXT NOT NULL,
    created_at           INTEGER NOT NULL
) STRICT;
CREATE UNIQUE INDEX share_invitations_invitee ON share_invitations(share_id, invitee_user_id);
CREATE INDEX share_invitations_by_invitee ON share_invitations(invitee_user_id);

-- Invitations to people without an account here. Clients sign them; turning
-- one into a real invitation needs a client that holds the share key.
CREATE TABLE share_external_invitations (
    seq                INTEGER PRIMARY KEY,
    id                 TEXT NOT NULL UNIQUE,
    share_id           TEXT NOT NULL REFERENCES shares(id) ON DELETE CASCADE,
    inviter_address_id TEXT NOT NULL,
    inviter_email      TEXT NOT NULL,
    invitee_email      TEXT NOT NULL,
    permissions        INTEGER NOT NULL,
    signature          TEXT NOT NULL,
    created_at         INTEGER NOT NULL
) STRICT;
CREATE UNIQUE INDEX share_external_invitations_invitee
    ON share_external_invitations(share_id, invitee_email);
