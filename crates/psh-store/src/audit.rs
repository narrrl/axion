use async_trait::async_trait;
use psh_domain::Result;
use psh_domain::model::AuditEntry;
use psh_domain::ports::AuditStore;
use psh_domain::time::UnixTime;
use sqlx::Row;

use crate::sql::query;
use crate::{SqlStore, db_error};

#[async_trait]
impl AuditStore for SqlStore {
    async fn append_audit(&self, entry: &AuditEntry) -> Result<()> {
        query("INSERT INTO audit_log (at, actor, action, target, outcome) VALUES (?, ?, ?, ?, ?)")
            .bind(entry.at.0)
            .bind(&entry.actor)
            .bind(&entry.action)
            .bind(&entry.target)
            .bind(&entry.outcome)
            .execute(&self.pool)
            .await
            .map_err(db_error)?;
        Ok(())
    }

    async fn audit(&self, before: Option<i64>, limit: u32) -> Result<Vec<AuditEntry>> {
        let rows = query(
            "SELECT id, at, actor, action, target, outcome FROM audit_log \
             WHERE id < ? ORDER BY id DESC LIMIT ?",
        )
        .bind(before.unwrap_or(i64::MAX))
        .bind(i64::from(limit))
        .fetch_all(&self.pool)
        .await
        .map_err(db_error)?;
        Ok(rows
            .iter()
            .map(|row| AuditEntry {
                id: row.get("id"),
                at: UnixTime(row.get("at")),
                actor: row.get("actor"),
                action: row.get("action"),
                target: row.get("target"),
                outcome: row.get("outcome"),
            })
            .collect())
    }

    async fn prune_audit(&self, cutoff: UnixTime) -> Result<u64> {
        let result = query("DELETE FROM audit_log WHERE at < ?")
            .bind(cutoff.0)
            .execute(&self.pool)
            .await
            .map_err(db_error)?;
        Ok(result.rows_affected())
    }
}
