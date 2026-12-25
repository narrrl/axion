//! Block payload storage: adapters for the `psh-domain` [`BlobStore`] port.
//!
//! - [`FsBlobs`] keeps each block in its own file under a data directory.
//! - [`ObjectBlobs`] keeps each block as an object in an S3-compatible
//!   bucket (AWS, MinIO, Garage, Ceph and the like).
//! - [`MemoryBlobs`] keeps them in a map, for tests.
//!
//! Payloads are encrypted by clients and opaque here.

use std::collections::HashMap;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use async_trait::async_trait;
use bytes::Bytes;
use psh_domain::ids::{BlockId, random_bytes};
use psh_domain::ports::BlobStore;
use psh_domain::{Error, Result};
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;

mod object;

pub use object::{ObjectBlobs, S3Settings, Usage};

/// Blocks as files: `<root>/<aa>/<sha256(id) in hex>`.
///
/// File names are a hash of the block ID, so they are filesystem safe and
/// spread evenly over 256 directories. A write goes to a temporary file in
/// the target directory, is synced, then renamed into place, so a crash
/// never leaves a partial block under its final name. The directory is synced
/// too before `put` returns: until then a power cut can undo the rename, and
/// the database would know a block that is gone.
#[derive(Debug, Clone)]
pub struct FsBlobs {
    root: PathBuf,
}

impl FsBlobs {
    /// Use (and create) `root` for block files.
    pub async fn open(root: impl Into<PathBuf>) -> Result<Self> {
        let root = root.into();
        let prepare = async {
            // All 256 directories now, so that no write has to sync a new one.
            for prefix in 0..=u8::MAX {
                tokio::fs::create_dir_all(root.join(hex::encode([prefix]))).await?;
            }
            sync_dir(&root).await
        };
        prepare.await.map_err(Error::internal)?;
        Ok(Self { root })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    fn path(&self, id: &BlockId) -> PathBuf {
        let name = blob_name(id);
        self.root.join(&name[..2]).join(name)
    }
}

/// Make the names in `dir` survive a power cut.
#[cfg(unix)]
async fn sync_dir(dir: &Path) -> std::io::Result<()> {
    tokio::fs::File::open(dir).await?.sync_all().await
}

/// Elsewhere a directory cannot be opened for this.
#[cfg(not(unix))]
async fn sync_dir(_: &Path) -> std::io::Result<()> {
    Ok(())
}

/// A block's name in a store: SHA-256 of its ID, in hex. It keeps IDs out of
/// file and object names and spreads names evenly over prefixes.
fn blob_name(id: &BlockId) -> String {
    hex::encode(Sha256::digest(id.as_str().as_bytes()))
}

#[async_trait]
impl BlobStore for FsBlobs {
    async fn put(&self, id: &BlockId, data: Bytes) -> Result<()> {
        let path = self.path(id);
        let dir = path.parent().expect("block paths have a directory");
        let temp = dir.join(format!(".tmp-{}", hex::encode(random_bytes(8))));
        let written = async {
            let mut file = tokio::fs::File::create(&temp).await?;
            file.write_all(&data).await?;
            file.sync_all().await?;
            tokio::fs::rename(&temp, &path).await?;
            sync_dir(dir).await
        }
        .await;
        if let Err(error) = written {
            let _ = tokio::fs::remove_file(&temp).await;
            return Err(Error::internal(error));
        }
        Ok(())
    }

    async fn get(&self, id: &BlockId) -> Result<Option<Bytes>> {
        match tokio::fs::read(self.path(id)).await {
            Ok(data) => Ok(Some(Bytes::from(data))),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
            Err(error) => Err(Error::internal(error)),
        }
    }

    async fn delete(&self, id: &BlockId) -> Result<bool> {
        match tokio::fs::remove_file(self.path(id)).await {
            Ok(()) => Ok(true),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
            Err(error) => Err(Error::internal(error)),
        }
    }
}

/// Blocks in memory. For tests.
#[derive(Debug, Default)]
pub struct MemoryBlobs {
    blocks: Mutex<HashMap<BlockId, Bytes>>,
}

impl MemoryBlobs {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.blocks.lock().expect("not poisoned").len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[async_trait]
impl BlobStore for MemoryBlobs {
    async fn put(&self, id: &BlockId, data: Bytes) -> Result<()> {
        self.blocks
            .lock()
            .expect("not poisoned")
            .insert(id.clone(), data);
        Ok(())
    }

    async fn get(&self, id: &BlockId) -> Result<Option<Bytes>> {
        Ok(self.blocks.lock().expect("not poisoned").get(id).cloned())
    }

    async fn delete(&self, id: &BlockId) -> Result<bool> {
        Ok(self
            .blocks
            .lock()
            .expect("not poisoned")
            .remove(id)
            .is_some())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(crate) async fn round_trip(store: &dyn BlobStore) {
        let id = BlockId::generate();
        assert_eq!(store.get(&id).await.unwrap(), None);
        store.put(&id, Bytes::from_static(b"first")).await.unwrap();
        store.put(&id, Bytes::from_static(b"second")).await.unwrap();
        assert_eq!(
            store.get(&id).await.unwrap().as_deref(),
            Some(&b"second"[..])
        );
        assert!(store.delete(&id).await.unwrap());
        assert!(!store.delete(&id).await.unwrap());
        assert_eq!(store.get(&id).await.unwrap(), None);
    }

    #[tokio::test]
    async fn files_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let store = FsBlobs::open(dir.path().join("blocks")).await.unwrap();
        round_trip(&store).await;
    }

    #[tokio::test]
    async fn memory_round_trips() {
        round_trip(&MemoryBlobs::new()).await;
    }

    #[tokio::test]
    async fn file_names_hide_block_ids_and_leave_no_temporaries() {
        let dir = tempfile::tempdir().unwrap();
        let store = FsBlobs::open(dir.path()).await.unwrap();
        let id = BlockId::generate();
        store.put(&id, Bytes::from_static(b"data")).await.unwrap();

        let mut files = Vec::new();
        for shard in std::fs::read_dir(dir.path()).unwrap() {
            for file in std::fs::read_dir(shard.unwrap().path()).unwrap() {
                files.push(file.unwrap().file_name().into_string().unwrap());
            }
        }
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].len(), 64);
        assert!(!files[0].contains(id.as_str()));
    }
}
