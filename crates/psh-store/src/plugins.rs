use async_trait::async_trait;
use psh_domain::model::plugins::{InstalledPlugin, PluginRepository};
use psh_domain::ports::PluginStore;
use psh_domain::time::UnixTime;
use psh_domain::{Error, Result};
use sqlx::Row;

use crate::sql::{query, query_scalar};
use crate::{SqlStore, db_error, flag_of};

#[async_trait]
impl PluginStore for SqlStore {
    async fn plugin_repositories(&self) -> Result<Vec<PluginRepository>> {
        let rows = query(
            "SELECT url, public_key, added_at FROM plugin_repositories ORDER BY added_at, url",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(db_error)?;
        Ok(rows
            .iter()
            .map(|row| PluginRepository {
                url: row.get("url"),
                public_key: row.get("public_key"),
                added_at: UnixTime(row.get("added_at")),
            })
            .collect())
    }

    async fn put_plugin_repository(&self, repository: &PluginRepository) -> Result<()> {
        let mut tx = self.write().await?;
        query(
            "INSERT INTO plugin_repositories (url, public_key, added_at) VALUES (?, ?, ?) \
             ON CONFLICT (url) DO UPDATE SET public_key = excluded.public_key",
        )
        .bind(&repository.url)
        .bind(&repository.public_key)
        .bind(repository.added_at.0)
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
        tx.commit().await.map_err(db_error)
    }

    async fn delete_plugin_repository(&self, url: &str) -> Result<()> {
        let mut tx = self.write().await?;
        let done = query("DELETE FROM plugin_repositories WHERE url = ?")
            .bind(url)
            .execute(&mut *tx)
            .await
            .map_err(db_error)?;
        if done.rows_affected() == 0 {
            return Err(Error::NotFound("plugin repository"));
        }
        tx.commit().await.map_err(db_error)
    }

    async fn plugins(&self) -> Result<Vec<InstalledPlugin>> {
        let rows = query(
            "SELECT id, version, repository, enabled, manifest, permissions, config, installed_at \
             FROM plugins ORDER BY id",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(db_error)?;
        Ok(rows
            .iter()
            .map(|row| InstalledPlugin {
                id: row.get("id"),
                version: row.get("version"),
                repository: row.get("repository"),
                enabled: flag_of(row, "enabled"),
                manifest: row.get("manifest"),
                permissions: row.get("permissions"),
                config: row.get("config"),
                installed_at: UnixTime(row.get("installed_at")),
            })
            .collect())
    }

    async fn put_plugin(&self, plugin: &InstalledPlugin) -> Result<()> {
        let mut tx = self.write().await?;
        query(
            "INSERT INTO plugins (id, version, repository, enabled, manifest, permissions, config, installed_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?) \
             ON CONFLICT (id) DO UPDATE SET version = excluded.version, \
             repository = excluded.repository, enabled = excluded.enabled, \
             manifest = excluded.manifest, permissions = excluded.permissions, \
             config = excluded.config, installed_at = excluded.installed_at",
        )
        .bind(&plugin.id)
        .bind(&plugin.version)
        .bind(&plugin.repository)
        .bind(i64::from(plugin.enabled))
        .bind(&plugin.manifest)
        .bind(&plugin.permissions)
        .bind(&plugin.config)
        .bind(plugin.installed_at.0)
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
        tx.commit().await.map_err(db_error)
    }

    async fn delete_plugin(&self, id: &str) -> Result<()> {
        let mut tx = self.write().await?;
        let done = query("DELETE FROM plugins WHERE id = ?")
            .bind(id)
            .execute(&mut *tx)
            .await
            .map_err(db_error)?;
        if done.rows_affected() == 0 {
            return Err(Error::NotFound("plugin"));
        }
        query("DELETE FROM plugin_kv WHERE plugin_id = ?")
            .bind(id)
            .execute(&mut *tx)
            .await
            .map_err(db_error)?;
        tx.commit().await.map_err(db_error)
    }

    async fn plugin_kv_get(&self, plugin: &str, key: &str) -> Result<Option<String>> {
        query_scalar("SELECT value FROM plugin_kv WHERE plugin_id = ? AND key = ?")
            .bind(plugin)
            .bind(key)
            .fetch_optional(&self.pool)
            .await
            .map_err(db_error)
    }

    async fn plugin_kv_put(
        &self,
        plugin: &str,
        key: &str,
        value: Option<&str>,
        max_keys: u32,
    ) -> Result<()> {
        let mut tx = self.write().await?;
        let Some(value) = value else {
            query("DELETE FROM plugin_kv WHERE plugin_id = ? AND key = ?")
                .bind(plugin)
                .bind(key)
                .execute(&mut *tx)
                .await
                .map_err(db_error)?;
            return tx.commit().await.map_err(db_error);
        };
        let exists: Option<i64> =
            query_scalar("SELECT 1 FROM plugin_kv WHERE plugin_id = ? AND key = ?")
                .bind(plugin)
                .bind(key)
                .fetch_optional(&mut *tx)
                .await
                .map_err(db_error)?;
        if exists.is_none() {
            let count: i64 = query_scalar("SELECT COUNT(*) FROM plugin_kv WHERE plugin_id = ?")
                .bind(plugin)
                .fetch_one(&mut *tx)
                .await
                .map_err(db_error)?;
            if count >= i64::from(max_keys) {
                return Err(Error::QuotaExceeded);
            }
        }
        query(
            "INSERT INTO plugin_kv (plugin_id, key, value) VALUES (?, ?, ?) \
             ON CONFLICT (plugin_id, key) DO UPDATE SET value = excluded.value",
        )
        .bind(plugin)
        .bind(key)
        .bind(value)
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
        tx.commit().await.map_err(db_error)
    }
}
