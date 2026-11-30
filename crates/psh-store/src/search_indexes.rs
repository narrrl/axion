//! [`SearchIndexStore`] over SQL.

use async_trait::async_trait;
use psh_domain::ids::{BlockId, UserId};
use psh_domain::model::extensions::{SearchIndex, SearchIndexWrite};
use psh_domain::ports::SearchIndexStore;
use psh_domain::time::UnixTime;
use psh_domain::{Error, Result};
use sqlx::Row;
use sqlx::any::AnyRow;

use crate::sql::{query, query_scalar};
use crate::{SqlStore, db_error};

const COLUMNS: &str = "name, revision, blob_id, size, modify_time";

fn index_from_row(row: &AnyRow) -> SearchIndex {
    SearchIndex {
        name: row.get("name"),
        revision: row.get("revision"),
        blob_id: BlockId::new(row.get::<String, _>("blob_id")),
        size: row.get("size"),
        modify_time: UnixTime(row.get("modify_time")),
    }
}

fn stale(current: i64) -> Error {
    Error::StaleState(format!("the search index is at revision {current}"))
}

#[async_trait]
impl SearchIndexStore for SqlStore {
    async fn search_indexes(&self, user: &UserId) -> Result<Vec<SearchIndex>> {
        let rows = query(&format!(
            "SELECT {COLUMNS} FROM search_indexes WHERE user_id = ? ORDER BY name"
        ))
        .bind(user.as_str())
        .fetch_all(&self.pool)
        .await
        .map_err(db_error)?;
        Ok(rows.iter().map(index_from_row).collect())
    }

    async fn search_index(&self, user: &UserId, name: &str) -> Result<Option<SearchIndex>> {
        let row = query(&format!(
            "SELECT {COLUMNS} FROM search_indexes WHERE user_id = ? AND name = ?"
        ))
        .bind(user.as_str())
        .bind(name)
        .fetch_optional(&self.pool)
        .await
        .map_err(db_error)?;
        Ok(row.as_ref().map(index_from_row))
    }

    async fn put_search_index(
        &self,
        user: &UserId,
        write: &SearchIndexWrite,
        now: UnixTime,
    ) -> Result<SearchIndex> {
        let mut tx = self.write().await?;
        let current: Option<i64> =
            query_scalar("SELECT revision FROM search_indexes WHERE user_id = ? AND name = ?")
                .bind(user.as_str())
                .bind(&write.name)
                .fetch_optional(&mut *tx)
                .await
                .map_err(db_error)?;
        let current_revision = current.unwrap_or(0);
        if current_revision != write.expected_revision {
            return Err(stale(current_revision));
        }
        if current.is_none() {
            let count: i64 = query_scalar("SELECT COUNT(*) FROM search_indexes WHERE user_id = ?")
                .bind(user.as_str())
                .fetch_one(&mut *tx)
                .await
                .map_err(db_error)?;
            if usize::try_from(count).unwrap_or(usize::MAX) >= write.max_count {
                return Err(Error::IncompatibleState(format!(
                    "at most {} search indexes per user",
                    write.max_count
                )));
            }
        }

        let index = SearchIndex {
            name: write.name.clone(),
            revision: current_revision + 1,
            blob_id: write.blob_id.clone(),
            size: write.size,
            modify_time: now,
        };
        query(
            "INSERT INTO search_indexes (user_id, name, revision, blob_id, size, modify_time) \
             VALUES (?, ?, ?, ?, ?, ?) \
             ON CONFLICT (user_id, name) DO UPDATE SET revision = excluded.revision, \
             blob_id = excluded.blob_id, size = excluded.size, \
             modify_time = excluded.modify_time",
        )
        .bind(user.as_str())
        .bind(&index.name)
        .bind(index.revision)
        .bind(index.blob_id.as_str())
        .bind(index.size)
        .bind(index.modify_time.0)
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
        tx.commit().await.map_err(db_error)?;
        Ok(index)
    }

    async fn delete_search_index(
        &self,
        user: &UserId,
        name: &str,
        expected_revision: Option<i64>,
    ) -> Result<()> {
        let mut tx = self.write().await?;
        let current: i64 =
            query_scalar("SELECT revision FROM search_indexes WHERE user_id = ? AND name = ?")
                .bind(user.as_str())
                .bind(name)
                .fetch_optional(&mut *tx)
                .await
                .map_err(db_error)?
                .ok_or(Error::NotFound("search index"))?;
        if expected_revision.is_some_and(|expected| expected != current) {
            return Err(stale(current));
        }
        query("DELETE FROM search_indexes WHERE user_id = ? AND name = ?")
            .bind(user.as_str())
            .bind(name)
            .execute(&mut *tx)
            .await
            .map_err(db_error)?;
        tx.commit().await.map_err(db_error)
    }
}

#[cfg(test)]
mod tests;
