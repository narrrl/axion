//! SQL adapter for the `psh-domain` ports, over SQLite or PostgreSQL.
//!
//! One database holds all metadata; block contents live in a separate blob
//! store. Both backends run the same statements through sqlx's `Any`
//! driver (see [`sql`]), and each has its own migrations: `migrations/`
//! for SQLite and `migrations-postgres/`, kept version for version.
//!
//! SQLite runs in WAL mode with foreign keys on, so readers never block the
//! single writer and deleting a user cascades. Writes on PostgreSQL take
//! one transaction-scoped advisory lock, so they run one at a time as on
//! SQLite and the checks a write depends on cannot interleave with another
//! writer; reads stay concurrent.
//!
//! Queries are checked at runtime rather than with `sqlx::query!`, so
//! building needs no database and no checked-in query cache. Every query is
//! exercised by this crate's tests instead, on SQLite always and on
//! PostgreSQL when `PSH_TEST_POSTGRES_URL` is set.

mod accounts;
mod albums;
mod audit;
mod devices;
mod diagnostics;
mod drive;
mod files;
mod hidden;
mod mail;
mod photos;
mod plugins;
mod public_links;
mod search_indexes;
mod sessions;
mod settings;
mod sharing;
mod sql;
mod trash;

use std::path::Path;
use std::time::Duration;

use psh_domain::Error;
use psh_domain::ids::VolumeId;
use sqlx::any::{AnyConnectOptions, AnyPoolOptions};
use sqlx::{AnyPool, Row};

use crate::drive::Tx;
use crate::sql::{query, query_scalar};

static SQLITE_MIGRATIONS: sqlx::migrate::Migrator = sqlx::migrate!("./migrations");
static POSTGRES_MIGRATIONS: sqlx::migrate::Migrator = sqlx::migrate!("./migrations-postgres");

/// Every PostgreSQL write holds this transaction-scoped advisory lock.
const WRITE_LOCK: i64 = 0x7073_685f_7772_6974; // "psh_writ"

/// The database behind a [`SqlStore`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Backend {
    Sqlite,
    Postgres,
}

#[derive(Debug, Clone)]
pub struct SqlStore {
    pool: AnyPool,
    backend: Backend,
}

impl SqlStore {
    /// Open (creating if needed) the SQLite database at `path` and migrate
    /// it.
    pub async fn open(path: &Path) -> Result<Self, StoreError> {
        Self::open_url(&sqlite_url(path)).await
    }

    /// Open from a URL and migrate: `sqlite://path` (created if missing),
    /// `sqlite::memory:` for tests, or `postgres://user:pass@host/db`.
    pub async fn open_url(url: &str) -> Result<Self, StoreError> {
        sqlx::any::install_default_drivers();
        let backend = if url.starts_with("postgres:") || url.starts_with("postgresql:") {
            Backend::Postgres
        } else if url.starts_with("sqlite:") {
            Backend::Sqlite
        } else {
            return Err(StoreError::Url);
        };
        let pool = match backend {
            Backend::Sqlite => {
                let url = if url.contains(":memory:") || url.contains("mode=") {
                    url.to_owned()
                } else if url.contains('?') {
                    format!("{url}&mode=rwc")
                } else {
                    format!("{url}?mode=rwc")
                };
                let options: AnyConnectOptions = url.parse()?;
                // An in-memory database exists per connection: keep exactly
                // one, for good.
                let memory = url.contains(":memory:");
                AnyPoolOptions::new()
                    .max_connections(if memory { 1 } else { 8 })
                    .idle_timeout((!memory).then_some(Duration::from_secs(600)))
                    .max_lifetime((!memory).then_some(Duration::from_secs(1800)))
                    .after_connect(|conn, _| {
                        Box::pin(async move {
                            sqlx::Executor::execute(
                                conn,
                                "PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL; \
                                 PRAGMA foreign_keys = ON; PRAGMA busy_timeout = 5000;",
                            )
                            .await?;
                            Ok(())
                        })
                    })
                    .connect_with(options)
                    .await?
            }
            Backend::Postgres => {
                let options: AnyConnectOptions = url.parse()?;
                AnyPoolOptions::new()
                    .max_connections(16)
                    .connect_with(options)
                    .await?
            }
        };
        match backend {
            Backend::Sqlite => SQLITE_MIGRATIONS.run(&pool).await?,
            Backend::Postgres => POSTGRES_MIGRATIONS.run(&pool).await?,
        }
        Ok(Self { pool, backend })
    }

    pub fn backend(&self) -> Backend {
        self.backend
    }

    /// Begin a write: on SQLite the write lock is taken up front
    /// (`BEGIN IMMEDIATE`); on PostgreSQL every writer takes the same
    /// advisory lock. Either way a check and the write that depends on it
    /// cannot interleave with another writer.
    pub(crate) async fn write(&self) -> psh_domain::Result<Tx> {
        match self.backend {
            Backend::Sqlite => self
                .pool
                .begin_with("BEGIN IMMEDIATE")
                .await
                .map_err(db_error),
            Backend::Postgres => {
                let mut tx = self.pool.begin().await.map_err(db_error)?;
                query("SELECT pg_advisory_xact_lock(?)")
                    .bind(WRITE_LOCK)
                    .execute(&mut *tx)
                    .await
                    .map_err(db_error)?;
                Ok(tx)
            }
        }
    }

    /// Begin a write confined to the volumes `volumes` and their owners'
    /// accounts (quota). On SQLite this is [`write`](Self::write). On
    /// PostgreSQL it holds the instance write lock shared, so instance-wide
    /// writers still exclude it, and an exclusive lock per owning account,
    /// taken in a fixed order so two writers cannot deadlock. Writers on
    /// different accounts then run in parallel.
    ///
    /// Use it only for writes that read and change nothing outside these
    /// volumes and their owners' `users` rows.
    pub(crate) async fn write_volumes(&self, volumes: &[&VolumeId]) -> psh_domain::Result<Tx> {
        if self.backend == Backend::Sqlite {
            return self.write().await;
        }
        let mut tx = self.pool.begin().await.map_err(db_error)?;
        query("SELECT pg_advisory_xact_lock_shared(?)")
            .bind(WRITE_LOCK)
            .execute(&mut *tx)
            .await
            .map_err(db_error)?;
        // A volume's owner never changes, so reading it before the lock
        // is safe. An unknown volume takes no lock; the write then fails.
        let mut keys = Vec::with_capacity(volumes.len());
        for volume in volumes {
            let owner: Option<String> = query_scalar("SELECT user_id FROM volumes WHERE id = ?")
                .bind(volume.as_str())
                .fetch_optional(&mut *tx)
                .await
                .map_err(db_error)?;
            if let Some(owner) = owner {
                keys.push(account_lock(&owner));
            }
        }
        keys.sort_unstable();
        keys.dedup();
        for key in keys {
            query("SELECT pg_advisory_xact_lock(?)")
                .bind(key)
                .execute(&mut *tx)
                .await
                .map_err(db_error)?;
        }
        Ok(tx)
    }

    /// Begin a write confined to one account's own rows (its `users` row
    /// and rows keyed by it, such as mail). On PostgreSQL it takes the same
    /// locks as [`write_volumes`](Self::write_volumes) for that account.
    pub(crate) async fn write_account(&self, user: &str) -> psh_domain::Result<Tx> {
        if self.backend == Backend::Sqlite {
            return self.write().await;
        }
        let mut tx = self.pool.begin().await.map_err(db_error)?;
        query("SELECT pg_advisory_xact_lock_shared(?)")
            .bind(WRITE_LOCK)
            .execute(&mut *tx)
            .await
            .map_err(db_error)?;
        query("SELECT pg_advisory_xact_lock(?)")
            .bind(account_lock(user))
            .execute(&mut *tx)
            .await
            .map_err(db_error)?;
        Ok(tx)
    }

    /// A value from `instance_meta`, created with `init` on first use. Holds
    /// instance-wide secrets such as the decoy-salt key.
    pub async fn instance_secret(
        &self,
        key: &str,
        init: impl FnOnce() -> Vec<u8>,
    ) -> Result<Vec<u8>, StoreError> {
        query("INSERT INTO instance_meta (key, value) VALUES (?, ?) ON CONFLICT DO NOTHING")
            .bind(key)
            .bind(init())
            .execute(&self.pool)
            .await?;
        let row = query("SELECT value FROM instance_meta WHERE key = ?")
            .bind(key)
            .fetch_one(&self.pool)
            .await?;
        Ok(row.get("value"))
    }

    /// Whether the database answers.
    pub async fn ping(&self) -> Result<(), StoreError> {
        query_scalar::<i32>("SELECT 1")
            .fetch_one(&self.pool)
            .await?;
        Ok(())
    }

    /// Write a consistent copy of a SQLite database to `path`, which must
    /// not exist, with `VACUUM INTO`. Writers may continue meanwhile; the
    /// copy is the state at one instant. PostgreSQL databases are backed
    /// up with `pg_dump` instead.
    pub async fn snapshot_to(&self, path: &Path) -> Result<(), StoreError> {
        if self.backend != Backend::Sqlite {
            return Err(StoreError::Unsupported(
                "snapshots of PostgreSQL databases: use pg_dump",
            ));
        }
        let target = path.to_str().ok_or(StoreError::Unsupported(
            "snapshot paths that are not valid UTF-8",
        ))?;
        query("VACUUM INTO ?")
            .bind(target)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn close(&self) {
        self.pool.close().await;
    }
}

/// The advisory lock key of an account's writes. A collision with another
/// account, or with [`WRITE_LOCK`], only serialises writers needlessly.
/// FNV-1a: stable across versions, which matters while two server versions
/// share a database during a rolling restart.
fn account_lock(user: &str) -> i64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in b"psh-account-lock:".iter().chain(user.as_bytes()) {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash as i64
}

/// `sqlite://` URL of a file, with the characters SQLite's URL parsing
/// would take for syntax escaped.
fn sqlite_url(path: &Path) -> String {
    let mut url = String::from("sqlite://");
    for c in path.to_string_lossy().chars() {
        match c {
            '%' | '?' | '#' | ' ' => url.push_str(&format!("%{:02X}", c as u32)),
            c => url.push(c),
        }
    }
    url
}

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error(transparent)]
    Sqlx(#[from] sqlx::Error),
    #[error(transparent)]
    Migrate(#[from] sqlx::migrate::MigrateError),
    #[error("the database URL must start with sqlite: or postgres:")]
    Url,
    #[error("not supported: {0}")]
    Unsupported(&'static str),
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

/// A 0/1 column as a boolean. Both schemas keep booleans as integers, and
/// the `Any` driver decodes `bool` only from a real boolean column.
fn flag_of(row: &sqlx::any::AnyRow, column: &str) -> bool {
    row.get::<i64, _>(column) != 0
}

#[cfg(test)]
mod tests;

/// Stores for tests, in this crate and others.
pub mod testing {
    use crate::SqlStore;

    /// A fresh, empty store: an in-memory SQLite database, or, when
    /// `PSH_TEST_POSTGRES_URL` names a PostgreSQL server, a new database on
    /// it. The user in the URL must be allowed to create databases; test
    /// databases are named `psh_test_…` and left behind for inspection.
    pub async fn store() -> SqlStore {
        let url = scratch_postgres()
            .await
            .unwrap_or_else(|| "sqlite::memory:".to_owned());
        SqlStore::open_url(&url)
            .await
            .expect("open the test database")
    }

    /// With `PSH_TEST_POSTGRES_URL` set, the URL of a new database on that
    /// server.
    pub async fn scratch_postgres() -> Option<String> {
        match std::env::var("PSH_TEST_POSTGRES_URL") {
            Ok(url) if !url.is_empty() => Some(create_database(&url).await),
            _ => None,
        }
    }

    /// Create a new database on the server at `url`; its URL.
    async fn create_database(url: &str) -> String {
        use sqlx::AnyConnection;
        use sqlx::Connection;
        use sqlx::Executor;

        sqlx::any::install_default_drivers();
        let name = psh_domain::ids::random_bytes(8)
            .iter()
            .fold("psh_test_".to_owned(), |name, b| format!("{name}{b:02x}"));
        let mut admin = AnyConnection::connect(url)
            .await
            .expect("connect to PSH_TEST_POSTGRES_URL");
        admin
            .execute(sqlx::AssertSqlSafe(format!("CREATE DATABASE {name}")))
            .await
            .expect("create a test database");
        admin.close().await.ok();
        let (base, query) = match url.split_once('?') {
            Some((base, query)) => (base, format!("?{query}")),
            None => (url, String::new()),
        };
        let server = match base.rfind('/') {
            Some(slash) if slash > base.find("//").map_or(0, |i| i + 1) => &base[..slash],
            _ => base,
        };
        format!("{server}/{name}{query}")
    }
}
