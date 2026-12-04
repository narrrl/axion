-- Operator actions from the CLI and the dashboard. Entries name accounts by
-- username and invites by ID; they never hold secrets or file names.
CREATE TABLE audit_log (
    id      BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    at      BIGINT NOT NULL,
    actor   TEXT NOT NULL,
    action  TEXT NOT NULL,
    target  TEXT,
    outcome TEXT NOT NULL
);

CREATE INDEX audit_log_at ON audit_log (at);
