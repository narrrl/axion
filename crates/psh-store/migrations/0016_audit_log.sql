-- Operator actions from the CLI and the dashboard. Entries name accounts by
-- username and invites by ID; they never hold secrets or file names.
CREATE TABLE audit_log (
    id      INTEGER PRIMARY KEY AUTOINCREMENT,
    at      INTEGER NOT NULL,
    actor   TEXT NOT NULL,
    action  TEXT NOT NULL,
    target  TEXT,
    outcome TEXT NOT NULL
) STRICT;

CREATE INDEX audit_log_at ON audit_log (at);
