//! Installed plugins and the repositories they come from. Packages,
//! signatures and files are handled by `psh-server`; the store only keeps
//! the operator's decisions (see docs/PLUGINS.md).

use crate::time::UnixTime;

/// A repository the operator added with its signing key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginRepository {
    pub url: String,
    /// Ed25519 public key, base64.
    pub public_key: String,
    pub added_at: UnixTime,
}

/// An installed plugin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledPlugin {
    pub id: String,
    pub version: String,
    /// The URL of the repository it was installed from.
    pub repository: String,
    pub enabled: bool,
    /// The package's manifest, as JSON.
    pub manifest: String,
    /// The permissions the operator granted, as a JSON array.
    pub permissions: String,
    /// The operator's settings for it, as a JSON object.
    pub config: String,
    pub installed_at: UnixTime,
}
