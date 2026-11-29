//! `x/v1/*`: endpoints proton-drive-selfhosted adds on top of the Proton API.
//!
//! Proton itself answers these paths with an error, so a client that probes
//! `GET x/v1/capabilities` learns whether it talks to a self-hosted instance
//! and which extras it may use.

use serde::Serialize;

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
