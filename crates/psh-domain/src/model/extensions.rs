//! What the `axion/v1` extensions keep: features this server adds on top of the
//! Proton API.

use crate::ids::BlockId;
use crate::time::UnixTime;

/// A search index a client built, encrypted and synced. The server sees its
/// name, size and revision, never its content.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchIndex {
    pub name: String,
    /// 1 for the first write, one more for each write after it.
    pub revision: i64,
    pub blob_id: BlockId,
    pub size: i64,
    pub modify_time: UnixTime,
}

/// A new revision of a search index, its payload already in the blob store.
#[derive(Debug, Clone)]
pub struct SearchIndexWrite {
    pub name: String,
    /// The revision the writer last read; 0 when it creates the index.
    pub expected_revision: i64,
    pub blob_id: BlockId,
    pub size: i64,
    /// How many indexes a user may keep, checked when this write adds one.
    pub max_count: usize,
}
