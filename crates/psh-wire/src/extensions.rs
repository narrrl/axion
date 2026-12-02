//! `x/v1/*`: endpoints proton-drive-selfhosted adds on top of the Proton API.
//!
//! Proton itself answers these paths with an error, so a client that probes
//! `GET x/v1/capabilities` learns whether it talks to a self-hosted instance
//! and which extras it may use.

use serde::{Deserialize, Serialize};

/// Self-hosted profile extension. `DisplayName` follows the upstream `User`
/// schema in `sdk/client/js/src/internal/apiService/coreTypes.ts`.
#[derive(Debug, Deserialize, Serialize)]
pub struct AccountProfile {
    #[serde(rename = "DisplayName")]
    pub display_name: String,
}

/// `GET x/v1/capabilities`
#[derive(Debug, Serialize)]
pub struct CapabilitiesResponse {
    #[serde(rename = "Server")]
    pub server: &'static str,
    #[serde(rename = "Version")]
    pub version: &'static str,
    /// Stable feature names, e.g. `"auth"`, `"drive.tree"`.
    #[serde(rename = "Features")]
    pub features: Vec<&'static str>,
}

// ---- Search indexes ---------------------------------------------------------

/// One synced search index, without its content.
#[derive(Debug, Serialize)]
pub struct SearchIndexInfo {
    #[serde(rename = "Name")]
    pub name: String,
    #[serde(rename = "Revision")]
    pub revision: i64,
    /// Bytes of content.
    #[serde(rename = "Size")]
    pub size: i64,
    #[serde(rename = "ModifyTime")]
    pub modify_time: i64,
}

/// `GET x/v1/search-indexes`
#[derive(Debug, Serialize)]
pub struct SearchIndexesResponse {
    #[serde(rename = "Indexes")]
    pub indexes: Vec<SearchIndexInfo>,
    /// Largest content one index may hold, in bytes.
    #[serde(rename = "MaxSize")]
    pub max_size: usize,
    /// Most indexes one user may keep.
    #[serde(rename = "MaxCount")]
    pub max_count: usize,
}

/// `GET x/v1/search-indexes/{name}`
#[derive(Debug, Serialize)]
pub struct SearchIndexResponse {
    #[serde(rename = "Index")]
    pub index: SearchIndexInfo,
    /// The content, base64. Encrypted by the client; opaque here.
    #[serde(rename = "Data")]
    pub data: String,
}

/// `PUT x/v1/search-indexes/{name}`
#[derive(Debug, Deserialize)]
pub struct PutSearchIndexRequest {
    /// The revision the client last read, 0 to create the index. Any other
    /// value than the stored one is refused with `2000`.
    #[serde(rename = "Revision")]
    pub revision: i64,
    /// The content, base64.
    #[serde(rename = "Data")]
    pub data: String,
}

/// `PUT x/v1/search-indexes/{name}` answer.
#[derive(Debug, Serialize)]
pub struct PutSearchIndexResponse {
    #[serde(rename = "Index")]
    pub index: SearchIndexInfo,
}

/// `DELETE x/v1/search-indexes/{name}` query.
#[derive(Debug, Default, Deserialize)]
pub struct DeleteSearchIndexQuery {
    /// When given, the delete is refused with `2000` unless the index is
    /// still at this revision.
    #[serde(rename = "Revision", default)]
    pub revision: Option<i64>,
}
