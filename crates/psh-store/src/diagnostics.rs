//! [`DiagnosticsStore`] over SQL.

use std::collections::BTreeMap;

use async_trait::async_trait;
use psh_domain::Result;
use psh_domain::model::diagnostics::InstanceStats;
use psh_domain::ports::DiagnosticsStore;
use psh_domain::time::UnixTime;
use sqlx::Row;

use crate::sql::{query, query_scalar};
use crate::{Backend, SqlStore, db_error};

/// Counters with a fixed name: `(name, query)`, each query one integer.
const SCALARS: &[(&str, &str)] = &[
    ("blocks", "SELECT COUNT(*) FROM blocks"),
    (
        "blocks.bytes",
        "SELECT COALESCE(CAST(SUM(size) AS BIGINT), 0) FROM blocks",
    ),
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
        "SELECT COALESCE(CAST(SUM(size) AS BIGINT), 0) FROM search_indexes",
    ),
];

/// Counters split by a column: `(prefix, query)`. Each query yields a `key`
/// column (the split) and an integer `n`; the counter is `prefix.key`.
const GROUPED: &[(&str, &str)] = &[
    (
        "volumes",
        "SELECT (CASE type WHEN 1 THEN 'regular' WHEN 2 THEN 'photos' ELSE 'type' || type END) \
         || '.' || (CASE state WHEN 1 THEN 'active' ELSE 'state' || state END) AS key, \
         COUNT(*) AS n FROM volumes GROUP BY 1",
    ),
    (
        "volumes.bytes",
        "SELECT CASE type WHEN 1 THEN 'regular' WHEN 2 THEN 'photos' ELSE 'type' || type END \
         AS key, COALESCE(CAST(SUM(used_space) AS BIGINT), 0) AS n FROM volumes GROUP BY 1",
    ),
    (
        "shares",
        "SELECT CASE type WHEN 1 THEN 'main' WHEN 2 THEN 'standard' WHEN 3 THEN 'device' \
         WHEN 4 THEN 'photos' ELSE 'type' || type END AS key, COUNT(*) AS n \
         FROM shares GROUP BY 1",
    ),
    (
        "links",
        "SELECT (CASE type WHEN 1 THEN 'folder' WHEN 2 THEN 'file' WHEN 3 THEN 'album' \
         ELSE 'type' || type END) || '.' || (CASE state WHEN 0 THEN 'draft' \
         WHEN 1 THEN 'active' WHEN 2 THEN 'trashed' ELSE 'state' || state END) AS key, \
         COUNT(*) AS n FROM links GROUP BY 1",
    ),
    (
        "revisions",
        "SELECT CASE state WHEN 0 THEN 'draft' WHEN 1 THEN 'active' WHEN 2 THEN 'obsolete' \
         ELSE 'state' || state END AS key, COUNT(*) AS n FROM revisions GROUP BY 1",
    ),
    (
        "revisions.bytes",
        "SELECT CASE state WHEN 0 THEN 'draft' WHEN 1 THEN 'active' WHEN 2 THEN 'obsolete' \
         ELSE 'state' || state END AS key, COALESCE(CAST(SUM(size) AS BIGINT), 0) AS n \
         FROM revisions GROUP BY 1",
    ),
];

#[async_trait]
impl DiagnosticsStore for SqlStore {
    async fn instance_stats(&self, now: UnixTime) -> Result<InstanceStats> {
        // One read transaction, so every counter sees the same snapshot.
        // Read only: no write lock, rolled back below.
        let mut tx = self.pool.begin().await.map_err(db_error)?;
        if matches!(self.backend, Backend::Postgres) {
            query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
                .execute(&mut *tx)
                .await
                .map_err(db_error)?;
        }
        let mut users = 0i64;
        let mut disabled = 0i64;
        let mut totp = 0i64;
        let mut used = 0i64;
        let mut quota = 0i64;
        let mut full = 0i64;
        let accounts = query(
            "SELECT disabled, CAST(CASE WHEN totp_secret IS NULL THEN 0 ELSE 1 END AS BIGINT) AS has_totp, \
             used_space, max_space FROM users",
        )
        .fetch_all(&mut *tx)
        .await
        .map_err(db_error)?;
        for row in accounts {
            let max: i64 = row.get("max_space");
            let current: i64 = row.get("used_space");
            users += 1;
            disabled += i64::from(crate::flag_of(&row, "disabled"));
            totp += i64::from(crate::flag_of(&row, "has_totp"));
            used = used.saturating_add(current);
            quota = quota.saturating_add(max);
            full += i64::from(current >= max);
        }
        let mut counters = BTreeMap::from([
            ("users".to_owned(), users),
            ("users.disabled".to_owned(), disabled),
            ("users.totp".to_owned(), totp),
            ("quota.used_bytes".to_owned(), used),
            ("quota.limit_bytes".to_owned(), quota),
            ("quota.accounts_at_limit".to_owned(), full),
        ]);
        for (name, sql) in SCALARS {
            let n: i64 = query_scalar(sql)
                .fetch_one(&mut *tx)
                .await
                .map_err(db_error)?;
            counters.insert((*name).to_owned(), n);
        }
        for (prefix, sql) in GROUPED {
            for row in query(sql).fetch_all(&mut *tx).await.map_err(db_error)? {
                let key: String = row.get("key");
                counters.insert(format!("{prefix}.{key}"), row.get("n"));
            }
        }
        let live: i64 = query_scalar("SELECT COUNT(*) FROM sessions WHERE refresh_expires_at > ?")
            .bind(now.0)
            .fetch_one(&mut *tx)
            .await
            .map_err(db_error)?;
        counters.insert("sessions.live".to_owned(), live);
        let public: i64 = query_scalar("SELECT COUNT(*) FROM public_sessions WHERE expires_at > ?")
            .bind(now.0)
            .fetch_one(&mut *tx)
            .await
            .map_err(db_error)?;
        counters.insert("public_sessions.live".to_owned(), public);

        let schema_version: i64 =
            query_scalar("SELECT COALESCE(MAX(version), 0) FROM _sqlx_migrations WHERE success")
                .fetch_one(&mut *tx)
                .await
                .map_err(db_error)?;
        let database = match self.backend {
            Backend::Sqlite => {
                let version: String = query_scalar("SELECT sqlite_version()")
                    .fetch_one(&mut *tx)
                    .await
                    .map_err(db_error)?;
                format!("SQLite {version}")
            }
            Backend::Postgres => {
                let version: String = query_scalar("SHOW server_version")
                    .fetch_one(&mut *tx)
                    .await
                    .map_err(db_error)?;
                format!("PostgreSQL {version}")
            }
        };
        tx.rollback().await.map_err(db_error)?;
        Ok(InstanceStats {
            schema_version,
            database,
            counters,
        })
    }
}

#[cfg(test)]
mod tests;
