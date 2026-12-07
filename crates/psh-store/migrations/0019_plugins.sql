-- Plugin repositories the operator trusts besides the official one, and
-- the plugins installed from them (see docs/PLUGINS.md). The files of an
-- installed plugin live in data_dir/plugins/<id>/<version>/.
CREATE TABLE plugin_repositories (
    url        TEXT PRIMARY KEY NOT NULL,
    public_key TEXT NOT NULL,
    added_at   INTEGER NOT NULL
) STRICT;

CREATE TABLE plugins (
    id           TEXT PRIMARY KEY NOT NULL,
    version      TEXT NOT NULL,
    repository   TEXT NOT NULL,
    enabled      INTEGER NOT NULL,
    -- The package's axion-plugin.toml as JSON, and the operator's grants.
    manifest     TEXT NOT NULL,
    permissions  TEXT NOT NULL,
    config       TEXT NOT NULL,
    installed_at INTEGER NOT NULL
) STRICT;
