-- Product settings the operator changes from the dashboard without a
-- restart. Each overrides the configuration file's default while set.
CREATE TABLE instance_settings (
    key   TEXT PRIMARY KEY NOT NULL,
    value TEXT NOT NULL
) STRICT;
