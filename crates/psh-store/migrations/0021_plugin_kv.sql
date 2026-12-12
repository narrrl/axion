-- Each server plugin's own key-value store (the `kv` permission, see
-- docs/PLUGINS.md). Values are text the plugin chose; removing the plugin
-- removes its keys.
CREATE TABLE plugin_kv (
    plugin_id TEXT NOT NULL,
    key       TEXT NOT NULL,
    value     TEXT NOT NULL,
    PRIMARY KEY (plugin_id, key)
) STRICT;
