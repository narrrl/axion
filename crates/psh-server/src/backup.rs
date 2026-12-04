//! `psh backup` and `psh restore`: copy an instance's metadata and block
//! payloads to a directory, and back into an empty data directory.
//!
//! A backup directory holds `psh.sqlite`, a consistent snapshot taken with
//! `VACUUM INTO`, `blocks/` in the layout of the data directory, and
//! `backup.json`. The snapshot is taken first and the blocks copied after,
//! so every block the snapshot refers to is either copied or was deleted
//! while the backup ran (and then belonged to a deleted file). Blocks never
//! change once written, so backing up into the same directory again copies
//! only new ones.
//!
//! PostgreSQL metadata is backed up with `pg_dump`, before `psh backup`
//! copies the blocks; S3 payloads with the bucket's own tooling.

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use anyhow::{Context, bail};
use psh_store::SqlStore;
use serde::{Deserialize, Serialize};

use crate::config::Config;

const MANIFEST: &str = "backup.json";
const DATABASE: &str = "psh.sqlite";
const BLOCKS: &str = "blocks";
const HISTORY: &str = "history";
const FORMAT: u32 = 1;

/// `backup.json`: what a backup holds.
#[derive(Debug, Serialize, Deserialize)]
pub struct Manifest {
    pub format: u32,
    /// Unix seconds when the database snapshot was taken.
    pub created_at: i64,
    pub server_version: String,
    /// Whether `psh.sqlite` is in the backup (not for PostgreSQL).
    pub database: bool,
    /// Whether `blocks/` is in the backup (not for S3).
    pub blocks: bool,
}

/// What a backup or restore did.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Report {
    /// Blocks copied.
    pub copied: u64,
    /// Blocks already present with the same size.
    pub skipped: u64,
    /// Bytes of block payload copied.
    pub bytes: u64,
}

/// Back up the instance `config` describes into `target`, created if
/// missing. The server may keep running.
pub async fn backup(config: &Config, store: &SqlStore, target: &Path) -> anyhow::Result<Report> {
    fs::create_dir_all(target).with_context(|| format!("creating {}", target.display()))?;
    let database = config.storage.database_url.is_none();
    if database {
        // VACUUM INTO refuses an existing file: write beside, then replace.
        let temp = target.join(format!("{DATABASE}.partial"));
        remove_if_present(&temp)?;
        store
            .snapshot_to(&temp)
            .await
            .context("snapshotting the database")?;
        fs::rename(&temp, target.join(DATABASE)).context("replacing the database copy")?;
    }
    let created_at = now();

    let blocks = config.storage.s3.is_none();
    let report = if blocks {
        let from = config.blocks_path();
        let to = target.join(BLOCKS);
        tokio::task::spawn_blocking(move || copy_blocks(&from, &to)).await??
    } else {
        Report::default()
    };

    let manifest = Manifest {
        format: FORMAT,
        created_at,
        server_version: env!("CARGO_PKG_VERSION").to_owned(),
        database,
        blocks,
    };
    write_atomically(
        &target.join(MANIFEST),
        &serde_json::to_vec_pretty(&manifest)?,
    )?;
    Ok(report)
}

/// A scheduled backup: [`backup`] into `target`, after moving the previous
/// database snapshot to `history/psh-<unix seconds>.sqlite` and keeping
/// only the newest `keep` of those. Blocks are never removed from the
/// backup, so every kept snapshot stays restorable: copy it over
/// `psh.sqlite` first.
pub async fn scheduled(
    config: &Config,
    store: &SqlStore,
    target: &Path,
    keep: u32,
) -> anyhow::Result<Report> {
    let current = target.join(DATABASE);
    let manifest = target.join(MANIFEST);
    if keep > 0 && current.exists() {
        let created = fs::read(&manifest)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Manifest>(&bytes).ok())
            .map_or_else(now, |manifest| manifest.created_at);
        let history = target.join(HISTORY);
        fs::create_dir_all(&history).with_context(|| format!("creating {}", history.display()))?;
        fs::copy(&current, history.join(format!("psh-{created}.sqlite")))
            .context("keeping the previous snapshot")?;
    }
    let report = backup(config, store, target).await?;
    prune_history(&target.join(HISTORY), keep)?;
    Ok(report)
}

/// Deletes all but the newest `keep` snapshots in `history`.
fn prune_history(history: &Path, keep: u32) -> anyhow::Result<()> {
    let mut snapshots: Vec<(i64, PathBuf)> = match fs::read_dir(history) {
        Ok(entries) => entries
            .filter_map(Result::ok)
            .filter_map(|entry| {
                let name = entry.file_name().into_string().ok()?;
                let time = name
                    .strip_prefix("psh-")?
                    .strip_suffix(".sqlite")?
                    .parse()
                    .ok()?;
                Some((time, entry.path()))
            })
            .collect(),
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error).context("listing backup history"),
    };
    snapshots.sort_by_key(|(time, _)| std::cmp::Reverse(*time));
    for (_, path) in snapshots.into_iter().skip(keep as usize) {
        remove_if_present(&path)?;
    }
    Ok(())
}

/// Restore the backup in `source` into the data directory of `config`. The
/// server must not be running, and the data directory must not hold a
/// database yet.
pub async fn restore(config: &Config, source: &Path) -> anyhow::Result<Report> {
    let manifest: Manifest = serde_json::from_slice(
        &fs::read(source.join(MANIFEST))
            .with_context(|| format!("{} is not a backup", source.display()))?,
    )
    .context("reading backup.json")?;
    if manifest.format != FORMAT {
        bail!("backup format {} is not supported", manifest.format);
    }
    let database = config.storage.database_url.is_none();
    if database != manifest.database {
        bail!(if database {
            "the backup has no database (it was taken from PostgreSQL); restore it with pg_restore and set storage.database_url"
        } else {
            "the backup holds a SQLite database, but storage.database_url points at PostgreSQL"
        });
    }

    fs::create_dir_all(&config.storage.data_dir)?;
    if database {
        let path = config.database_path();
        for existing in [path.clone(), sidecar(&path, "-wal"), sidecar(&path, "-shm")] {
            if existing.exists() {
                bail!(
                    "{} exists: restore only into an empty data directory",
                    existing.display()
                );
            }
        }
        let temp = sidecar(&path, ".partial");
        fs::copy(source.join(DATABASE), &temp).context("copying the database")?;
        fs::File::open(&temp)?.sync_all()?;
        fs::rename(&temp, &path)?;
    }

    if !manifest.blocks {
        return Ok(Report::default());
    }
    if config.storage.s3.is_some() {
        bail!(
            "the backup holds block files, but storage.s3 is set; upload blocks/ to the bucket instead"
        );
    }
    let from = source.join(BLOCKS);
    let to = config.blocks_path();
    tokio::task::spawn_blocking(move || copy_blocks(&from, &to)).await?
}

/// Copy `from/xx/<name>` block files to `to`, skipping temporaries and
/// files already present with the same size. Each file is written to a
/// temporary name and renamed, so an interrupted copy leaves no partial
/// block under its final name.
fn copy_blocks(from: &Path, to: &Path) -> anyhow::Result<Report> {
    let mut report = Report::default();
    let shards = match fs::read_dir(from) {
        Ok(shards) => shards,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(report),
        Err(error) => return Err(error).context("reading the block directory"),
    };
    for shard in shards {
        let shard = shard?;
        if !shard.file_type()?.is_dir() || is_temporary(&shard.file_name()) {
            continue;
        }
        let target_dir = to.join(shard.file_name());
        fs::create_dir_all(&target_dir)?;
        for block in fs::read_dir(shard.path())? {
            let block = block?;
            let name = block.file_name();
            if !block.file_type()?.is_file() || is_temporary(&name) {
                continue;
            }
            let size = match block.metadata() {
                Ok(metadata) => metadata.len(),
                // Deleted since listing it.
                Err(error) if error.kind() == ErrorKind::NotFound => continue,
                Err(error) => return Err(error.into()),
            };
            let target = target_dir.join(&name);
            if fs::metadata(&target).is_ok_and(|existing| existing.len() == size) {
                report.skipped += 1;
                continue;
            }
            let temp = target_dir.join(format!(".tmp-{}", name.to_string_lossy()));
            match fs::copy(block.path(), &temp) {
                Ok(bytes) => report.bytes += bytes,
                Err(error) if error.kind() == ErrorKind::NotFound => continue,
                Err(error) => return Err(error).context("copying a block"),
            }
            fs::File::open(&temp)?.sync_all()?;
            fs::rename(&temp, &target)?;
            report.copied += 1;
        }
    }
    Ok(report)
}

fn is_temporary(name: &std::ffi::OsStr) -> bool {
    name.to_string_lossy().starts_with('.')
}

fn sidecar(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

fn remove_if_present(path: &Path) -> anyhow::Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() != ErrorKind::NotFound => Err(error.into()),
        _ => Ok(()),
    }
}

fn write_atomically(path: &Path, data: &[u8]) -> anyhow::Result<()> {
    let temp = sidecar(path, ".partial");
    fs::write(&temp, data)?;
    fs::rename(&temp, path)?;
    Ok(())
}

fn now() -> i64 {
    use psh_domain::time::{Clock, SystemClock};
    SystemClock.now().0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::Services;
    use bytes::Bytes;
    use psh_domain::ids::BlockId;
    use psh_domain::ports::BlobStore;

    fn config(dir: &Path) -> Config {
        let mut config = Config::default();
        config.storage.data_dir = dir.to_owned();
        config
    }

    #[tokio::test]
    async fn scheduled_backups_keep_the_newest_snapshots() {
        let temp = tempfile::tempdir().unwrap();
        let config = config(&temp.path().join("data"));
        let services = Services::open(&config).await.unwrap();
        let target = temp.path().join("backups");
        for created in [100, 200, 300, 400] {
            scheduled(&config, &services.store, &target, 2)
                .await
                .unwrap();
            // Each run's manifest names when its snapshot was taken.
            let manifest = Manifest {
                format: FORMAT,
                created_at: created,
                server_version: String::new(),
                database: true,
                blocks: true,
            };
            fs::write(
                target.join(MANIFEST),
                serde_json::to_vec(&manifest).unwrap(),
            )
            .unwrap();
        }
        scheduled(&config, &services.store, &target, 2)
            .await
            .unwrap();
        let mut kept: Vec<String> = fs::read_dir(target.join(HISTORY))
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        kept.sort();
        assert_eq!(kept, ["psh-300.sqlite", "psh-400.sqlite"]);
        assert!(target.join(DATABASE).exists());

        // keep = 0 keeps no history at all.
        scheduled(&config, &services.store, &target, 0)
            .await
            .unwrap();
        assert_eq!(fs::read_dir(target.join(HISTORY)).unwrap().count(), 0);
    }

    #[tokio::test]
    async fn backup_restores_into_an_empty_data_directory() {
        let temp = tempfile::tempdir().unwrap();
        let original = config(&temp.path().join("data"));
        let services = Services::open(&original).await.unwrap();
        let spec = psh_provision::AccountSpec {
            username: "alice".into(),
            display_name: "alice".into(),
            email: "alice@backup.test".into(),
            password: zeroize::Zeroizing::new("pw".into()),
            max_space: 1 << 30,
            modulus: services.moduli.current().clone(),
        };
        let provisioned = tokio::task::spawn_blocking(move || {
            psh_provision::build_account(&spec, psh_domain::time::UnixTime(1_700_000_000))
        })
        .await
        .unwrap()
        .unwrap();
        services
            .admin
            .create_account(provisioned.account)
            .await
            .unwrap();
        let blobs = psh_blobs::FsBlobs::open(original.blocks_path())
            .await
            .unwrap();
        let id = BlockId::new("block-1");
        blobs
            .put(&id, Bytes::from_static(b"payload"))
            .await
            .unwrap();

        let target = temp.path().join("backup");
        let report = backup(&original, &services.store, &target).await.unwrap();
        assert_eq!(report.copied, 1);
        // Again: nothing new to copy.
        let again = backup(&original, &services.store, &target).await.unwrap();
        assert_eq!((again.copied, again.skipped), (0, 1));
        services.store.close().await;

        let restored = config(&temp.path().join("restored"));
        let report = restore(&restored, &target).await.unwrap();
        assert_eq!(report.copied, 1);
        let services = Services::open(&restored).await.unwrap();
        let users = services.admin.users().await.unwrap();
        assert_eq!(users.len(), 1);
        let blobs = psh_blobs::FsBlobs::open(restored.blocks_path())
            .await
            .unwrap();
        assert_eq!(blobs.get(&id).await.unwrap().unwrap(), &b"payload"[..]);

        // Never over an existing database.
        assert!(restore(&restored, &target).await.is_err());
    }
}
