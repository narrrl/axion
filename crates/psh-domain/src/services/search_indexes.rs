//! `axion/v1/search-indexes`: search indexes clients build, encrypt and sync.
//!
//! The server cannot index names or content it never sees, so search is the
//! client's job: an app indexes locally, encrypts the index with a key only
//! the user holds, and stores it here so the user's other devices can fetch
//! it instead of rebuilding it. Each index is an opaque blob with a name, a
//! size and a revision. Writers send the revision they last read, so two
//! devices writing at once cannot silently overwrite each other.

use std::sync::Arc;

use bytes::Bytes;

use crate::ids::BlockId;
use crate::model::Scope;
use crate::model::extensions::{SearchIndex, SearchIndexWrite};
use crate::ports::{BlobStore, SearchIndexStore};
use crate::services::auth::AuthContext;
use crate::time::Clock;
use crate::{Error, Result};

/// Largest index a client may store, in bytes.
pub const MAX_SEARCH_INDEX_SIZE: usize = 32 * 1024 * 1024;
/// Most indexes one user may keep.
pub const MAX_SEARCH_INDEXES: usize = 16;
/// Longest index name, in bytes.
pub const MAX_SEARCH_INDEX_NAME: usize = 64;

#[derive(Debug, Clone)]
pub struct SearchIndexService {
    store: Arc<dyn SearchIndexStore>,
    blobs: Arc<dyn BlobStore>,
    clock: Arc<dyn Clock>,
}

impl SearchIndexService {
    pub fn new(
        store: Arc<dyn SearchIndexStore>,
        blobs: Arc<dyn BlobStore>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            store,
            blobs,
            clock,
        }
    }

    /// `GET axion/v1/search-indexes`
    pub async fn list(&self, ctx: &AuthContext) -> Result<Vec<SearchIndex>> {
        ctx.require(Scope::Full)?;
        self.store.search_indexes(ctx.user_id()).await
    }

    /// `GET axion/v1/search-indexes/{name}`: the index and its content.
    pub async fn get(&self, ctx: &AuthContext, name: &str) -> Result<(SearchIndex, Bytes)> {
        ctx.require(Scope::Full)?;
        check_name(name)?;
        let index = self
            .store
            .search_index(ctx.user_id(), name)
            .await?
            .ok_or(Error::NotFound("search index"))?;
        let data = self
            .blobs
            .get(&index.blob_id)
            .await?
            .ok_or_else(|| Error::internal("a search index lost its blob"))?;
        Ok((index, data))
    }

    /// `PUT axion/v1/search-indexes/{name}`: store a new revision.
    /// `expected_revision` is the revision the client last read, 0 to create
    /// the index.
    pub async fn put(
        &self,
        ctx: &AuthContext,
        name: &str,
        expected_revision: i64,
        data: Bytes,
    ) -> Result<SearchIndex> {
        ctx.require(Scope::Full)?;
        check_name(name)?;
        if expected_revision < 0 {
            return Err(Error::invalid("Revision must not be negative"));
        }
        if data.is_empty() {
            return Err(Error::invalid("a search index must not be empty"));
        }
        if data.len() > MAX_SEARCH_INDEX_SIZE {
            return Err(Error::invalid(format!(
                "a search index holds at most {MAX_SEARCH_INDEX_SIZE} bytes"
            )));
        }

        // The payload goes in first under a fresh key, so the row never
        // points at a missing blob. A refused write deletes it again.
        let blob_id = BlockId::generate();
        let size = i64::try_from(data.len()).map_err(Error::internal)?;
        self.blobs.put(&blob_id, data).await?;
        let write = SearchIndexWrite {
            name: name.to_owned(),
            expected_revision,
            blob_id: blob_id.clone(),
            size,
            max_count: MAX_SEARCH_INDEXES,
        };
        match self
            .store
            .put_search_index(ctx.user_id(), &write, self.clock.now())
            .await
        {
            Ok(index) => Ok(index),
            Err(error) => {
                if let Err(cleanup) = self.blobs.delete(&blob_id).await {
                    tracing::warn!(error = %cleanup, "could not delete a refused search index blob");
                }
                Err(error)
            }
        }
    }

    /// `DELETE axion/v1/search-indexes/{name}`
    pub async fn delete(
        &self,
        ctx: &AuthContext,
        name: &str,
        expected_revision: Option<i64>,
    ) -> Result<()> {
        ctx.require(Scope::Full)?;
        check_name(name)?;
        self.store
            .delete_search_index(ctx.user_id(), name, expected_revision)
            .await
    }
}

/// Names are chosen by clients and visible to the server, so they are kept
/// to a short, plain alphabet: ASCII letters, digits, `.`, `_` and `-`.
fn check_name(name: &str) -> Result<()> {
    let plain = name
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'));
    if name.is_empty() || name.len() > MAX_SEARCH_INDEX_NAME || !plain {
        return Err(Error::invalid(format!(
            "a search index name is 1 to {MAX_SEARCH_INDEX_NAME} of A-Z, a-z, 0-9, '.', '_' and '-'"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_short_and_plain() {
        assert!(check_name("drive-names.v1_2").is_ok());
        assert!(check_name("").is_err());
        assert!(check_name("a/b").is_err());
        assert!(check_name("naïve").is_err());
        assert!(check_name(&"a".repeat(MAX_SEARCH_INDEX_NAME)).is_ok());
        assert!(check_name(&"a".repeat(MAX_SEARCH_INDEX_NAME + 1)).is_err());
    }
}
