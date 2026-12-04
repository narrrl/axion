use async_trait::async_trait;
use psh_domain::Result;
use psh_domain::ports::SettingsStore;
use sqlx::Row;

use crate::sql::query;
use crate::{SqlStore, db_error};

#[async_trait]
impl SettingsStore for SqlStore {
    async fn settings(&self) -> Result<Vec<(String, String)>> {
        let rows = query("SELECT key, value FROM instance_settings ORDER BY key")
            .fetch_all(&self.pool)
            .await
            .map_err(db_error)?;
        Ok(rows
            .iter()
            .map(|row| (row.get("key"), row.get("value")))
            .collect())
    }

    async fn put_settings(&self, changes: &[(String, Option<String>)]) -> Result<()> {
        let mut tx = self.write().await?;
        for (key, value) in changes {
            match value {
                Some(value) => query(
                    "INSERT INTO instance_settings (key, value) VALUES (?, ?) \
                     ON CONFLICT (key) DO UPDATE SET value = excluded.value",
                )
                .bind(key)
                .bind(value),
                None => query("DELETE FROM instance_settings WHERE key = ?").bind(key),
            }
            .execute(&mut *tx)
            .await
            .map_err(db_error)?;
        }
        tx.commit().await.map_err(db_error)
    }
}
