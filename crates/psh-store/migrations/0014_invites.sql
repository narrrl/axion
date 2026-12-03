-- One-time sign-up links an operator hands out. Only the SHA-256 of the
-- token is stored. A redeemed invite keeps its row, with the account it
-- made, until the operator removes it.
CREATE TABLE invites (
    id         TEXT PRIMARY KEY NOT NULL,
    token_hash BLOB NOT NULL UNIQUE,
    -- Quota in bytes for the account it creates.
    max_space  INTEGER NOT NULL,
    created_at INTEGER NOT NULL,
    expires_at INTEGER NOT NULL,
    used_at    INTEGER,
    used_by    TEXT REFERENCES users(id) ON DELETE SET NULL
) STRICT;
