-- Mail received for addresses on this instance (`x/v1/mail`). Each message
-- is encrypted to its recipient on arrival: the body is a blob, and the
-- header summary is an armored OpenPGP message. Only the mailbox, the flags,
-- the arrival time and the size are visible here.

CREATE TABLE mail_messages (
    id          TEXT PRIMARY KEY NOT NULL,
    user_id     TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    address_id  TEXT NOT NULL REFERENCES addresses(id) ON DELETE CASCADE,
    -- 0 inbox, 1 archive, 2 spam, 3 trash.
    mailbox     BIGINT NOT NULL,
    seen        BIGINT NOT NULL DEFAULT 0,
    flagged     BIGINT NOT NULL DEFAULT 0,
    received_at BIGINT NOT NULL,
    -- Bytes of the encrypted body, charged to the user's quota.
    size        BIGINT NOT NULL,
    -- Key in the blob store. Never reused.
    blob_id     TEXT NOT NULL,
    header      TEXT NOT NULL
);

CREATE INDEX mail_messages_by_mailbox
    ON mail_messages (user_id, mailbox, received_at DESC, id DESC);

-- A deleted message leaves its body to the orphan sweep, whatever removed
-- the row.
CREATE FUNCTION mail_messages_orphan() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    INSERT INTO orphan_blobs (id) VALUES (OLD.blob_id) ON CONFLICT DO NOTHING;
    RETURN NULL;
END;
$$;
CREATE TRIGGER mail_messages_deleted AFTER DELETE ON mail_messages
FOR EACH ROW EXECUTE FUNCTION mail_messages_orphan();
