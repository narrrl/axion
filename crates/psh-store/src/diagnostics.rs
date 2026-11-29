//! [`DiagnosticsStore`] over SQLite.

use std::collections::BTreeMap;

use async_trait::async_trait;
use psh_domain::Result;
use psh_domain::model::diagnostics::InstanceStats;
use psh_domain::ports::DiagnosticsStore;
use psh_domain::time::UnixTime;
use sqlx::Row;

use crate::{SqliteStore, db_error};

/// Counters with a fixed name: `(name, query)`, each query one integer.
const SCALARS: &[(&str, &str)] = &[
    ("users", "SELECT COUNT(*) FROM users"),
    (
        "users.disabled",
        "SELECT COUNT(*) FROM users WHERE disabled != 0",
    ),
    (
        "users.totp",
        "SELECT COUNT(*) FROM users WHERE totp_secret IS NOT NULL",
    ),
    ("blocks", "SELECT COUNT(*) FROM blocks"),
    ("blocks.bytes", "SELECT COALESCE(SUM(size), 0) FROM blocks"),
    (
        "blocks.thumbnails",
        "SELECT COUNT(*) FROM blocks WHERE thumbnail_type IS NOT NULL",
    ),
    ("orphan_blobs", "SELECT COUNT(*) FROM orphan_blobs"),
    ("volume_events", "SELECT COUNT(*) FROM volume_events"),
    ("devices", "SELECT COUNT(*) FROM devices"),
    ("albums", "SELECT COUNT(*) FROM albums"),
    ("album_photos", "SELECT COUNT(*) FROM album_photos"),
    ("photos", "SELECT COUNT(*) FROM photos"),
    ("standard_shares", "SELECT COUNT(*) FROM standard_shares"),
    ("share_members", "SELECT COUNT(*) FROM share_members"),
    (
        "share_invitations",
        "SELECT COUNT(*) FROM share_invitations",
    ),
    (
        "share_external_invitations",
        "SELECT COUNT(*) FROM share_external_invitations",
    ),
    ("share_urls", "SELECT COUNT(*) FROM share_urls"),
    ("bookmarks", "SELECT COUNT(*) FROM bookmarks"),
    ("search_indexes", "SELECT COUNT(*) FROM search_indexes"),
    (
        "search_indexes.bytes",
        "SELECT COALESCE(SUM(size), 0) FROM search_indexes",
    ),
];

/// Counters split by a column: `(prefix, query)`. Each query yields a `key`
/// column (the split) and an integer `n`; the counter is `prefix.key`.
const GROUPED: &[(&str, &str)] = &[
    (
        "volumes",
        "SELECT (CASE type WHEN 1 THEN 'regular' WHEN 2 THEN 'photos' ELSE 'type' || type END) \
         || '.' || (CASE state WHEN 1 THEN 'active' ELSE 'state' || state END) AS key, \
         COUNT(*) AS n FROM volumes GROUP BY key",
    ),
    (
        "volumes.bytes",
        "SELECT CASE type WHEN 1 THEN 'regular' WHEN 2 THEN 'photos' ELSE 'type' || type END \
         AS key, COALESCE(SUM(used_space), 0) AS n FROM volumes GROUP BY key",
    ),
    (
        "shares",
        "SELECT CASE type WHEN 1 THEN 'main' WHEN 2 THEN 'standard' WHEN 3 THEN 'device' \
         WHEN 4 THEN 'photos' ELSE 'type' || type END AS key, COUNT(*) AS n \
         FROM shares GROUP BY key",
    ),
    (
        "links",
        "SELECT (CASE type WHEN 1 THEN 'folder' WHEN 2 THEN 'file' WHEN 3 THEN 'album' \
         ELSE 'type' || type END) || '.' || (CASE state WHEN 0 THEN 'draft' \
         WHEN 1 THEN 'active' WHEN 2 THEN 'trashed' ELSE 'state' || state END) AS key, \
         COUNT(*) AS n FROM links GROUP BY key",
    ),
    (
        "revisions",
        "SELECT CASE state WHEN 0 THEN 'draft' WHEN 1 THEN 'active' WHEN 2 THEN 'obsolete' \
         ELSE 'state' || state END AS key, COUNT(*) AS n FROM revisions GROUP BY key",
    ),
    (
        "revisions.bytes",
        "SELECT CASE state WHEN 0 THEN 'draft' WHEN 1 THEN 'active' WHEN 2 THEN 'obsolete' \
         ELSE 'state' || state END AS key, COALESCE(SUM(size), 0) AS n \
         FROM revisions GROUP BY key",
    ),
];

#[async_trait]
impl DiagnosticsStore for SqliteStore {
    async fn instance_stats(&self, now: UnixTime) -> Result<InstanceStats> {
        // One read transaction, so every counter sees the same snapshot.
        let mut tx = self.pool.begin().await.map_err(db_error)?;
        let mut counters = BTreeMap::new();
        for (name, sql) in SCALARS {
            let n: i64 = sqlx::query_scalar(sql)
                .fetch_one(&mut *tx)
                .await
                .map_err(db_error)?;
            counters.insert((*name).to_owned(), n);
        }
        for (prefix, sql) in GROUPED {
            for row in sqlx::query(sql)
                .fetch_all(&mut *tx)
                .await
                .map_err(db_error)?
            {
                let key: String = row.get("key");
                counters.insert(format!("{prefix}.{key}"), row.get("n"));
            }
        }
        let live: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM sessions WHERE refresh_expires_at > ?")
                .bind(now.0)
                .fetch_one(&mut *tx)
                .await
                .map_err(db_error)?;
        counters.insert("sessions.live".to_owned(), live);
        let public: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM public_sessions WHERE expires_at > ?")
                .bind(now.0)
                .fetch_one(&mut *tx)
                .await
                .map_err(db_error)?;
        counters.insert("public_sessions.live".to_owned(), public);

        let schema_version: i64 = sqlx::query_scalar(
            "SELECT COALESCE(MAX(version), 0) FROM _sqlx_migrations WHERE success = 1",
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(db_error)?;
        let sqlite: String = sqlx::query_scalar("SELECT sqlite_version()")
            .fetch_one(&mut *tx)
            .await
            .map_err(db_error)?;
        tx.rollback().await.map_err(db_error)?;
        Ok(InstanceStats {
            schema_version,
            database: format!("SQLite {sqlite}"),
            counters,
        })
    }
}

#[cfg(test)]
mod tests;
