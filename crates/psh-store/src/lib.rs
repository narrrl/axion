//! SQLite adapter for the `psh-domain` ports.
//!
//! One database file holds all metadata; block contents will live in a
//! separate blob store. SQLite runs in WAL mode with foreign keys on, so
//! readers never block the single writer and deleting a user cascades.
//!
//! Queries are checked at runtime rather than with `sqlx::query!`, so
//! building needs no database and no checked-in query cache. Every query is
//! exercised by this crate's tests instead.

mod accounts;
mod albums;
mod devices;
mod diagnostics;
mod drive;
mod files;
mod photos;
mod public_links;
mod search_indexes;
mod sessions;
mod sharing;
mod trash;

use std::path::Path;
use std::str::FromStr;
use std::time::Duration;

use psh_domain::Error;
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous};
use sqlx::{Row, SqlitePool};

static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("./migrations");

#[derive(Debug, Clone)]
pub struct SqliteStore {
    pool: SqlitePool,
}

impl SqliteStore {
    /// Open (creating if needed) the database at `path` and migrate it.
    pub async fn open(path: &Path) -> Result<Self, StoreError> {
        let options = SqliteConnectOptions::new()
            .filename(path)
            .create_if_missing(true);
        Self::connect(options, 8).await
    }

    /// Open from a `sqlite:` URL, e.g. `sqlite::memory:` for tests.
    pub async fn open_url(url: &str) -> Result<Self, StoreError> {
        let options = SqliteConnectOptions::from_str(url)?.create_if_missing(true);
        // An in-memory database exists per connection: keep exactly one.
        let connections = if url.contains(":memory:") { 1 } else { 8 };
        Self::connect(options, connections).await
    }

    async fn connect(options: SqliteConnectOptions, connections: u32) -> Result<Self, StoreError> {
        let options = options
            .journal_mode(SqliteJournalMode::Wal)
            .synchronous(SqliteSynchronous::Normal)
            .foreign_keys(true)
            .busy_timeout(Duration::from_secs(5));
        let pool = SqlitePoolOptions::new()
            .max_connections(connections)
            .connect_with(options)
            .await?;
        MIGRATOR.run(&pool).await?;
        Ok(Self { pool })
    }

    /// A value from `instance_meta`, created with `init` on first use. Holds
    /// instance-wide secrets such as the decoy-salt key.
    pub async fn instance_secret(
        &self,
        key: &str,
        init: impl FnOnce() -> Vec<u8>,
    ) -> Result<Vec<u8>, StoreError> {
        sqlx::query("INSERT INTO instance_meta (key, value) VALUES (?, ?) ON CONFLICT DO NOTHING")
            .bind(key)
            .bind(init())
            .execute(&self.pool)
            .await?;
        let row = sqlx::query("SELECT value FROM instance_meta WHERE key = ?")
            .bind(key)
            .fetch_one(&self.pool)
            .await?;
        Ok(row.get("value"))
    }

    /// Whether the database answers.
    pub async fn ping(&self) -> Result<(), StoreError> {
        sqlx::query("SELECT 1").execute(&self.pool).await?;
        Ok(())
    }

    pub async fn close(&self) {
        self.pool.close().await;
    }
}

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error(transparent)]
    Sqlx(#[from] sqlx::Error),
    #[error(transparent)]
    Migrate(#[from] sqlx::migrate::MigrateError),
}

impl From<StoreError> for Error {
    fn from(error: StoreError) -> Self {
        Error::internal(error)
    }
}

/// Map a sqlx error to a domain error, recognising unique violations.
fn db_error(error: sqlx::Error) -> Error {
    if let sqlx::Error::Database(db) = &error
        && db.is_unique_violation()
    {
        return Error::AlreadyExists(db.message().to_owned());
    }
    Error::internal(error)
}

fn flag(value: bool) -> i64 {
    i64::from(value)
}

#[cfg(test)]
mod tests;
