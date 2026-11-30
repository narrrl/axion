//! `psh diagnose`: a report on the instance that is safe to share.
//!
//! It carries versions, settings that change behaviour, and counts and sizes
//! from the database and the blob store. It never carries usernames, emails,
//! the instance's domain or address, IDs, tokens or key material, so it can
//! be pasted into an issue as is.

use std::collections::BTreeMap;
use std::path::Path;

use psh_domain::time::{Clock, SystemClock};
use serde::Serialize;

use crate::config::Config;
use crate::server::Services;

#[derive(Debug, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct Report {
    pub server: &'static str,
    pub version: &'static str,
    pub generated_at: i64,
    pub platform: Platform,
    pub config: ConfigSummary,
    pub database: Database,
    pub blobs: Blobs,
    pub counters: BTreeMap<String, i64>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct Platform {
    pub os: &'static str,
    pub arch: &'static str,
}

/// Settings that change how clients see the server. The listen address,
/// public URL and domain are left out: they locate the instance.
#[derive(Debug, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct ConfigSummary {
    pub public_url_set: bool,
    pub access_token_ttl_seconds: u64,
    pub refresh_token_ttl_seconds: u64,
    pub default_quota: String,
    pub log_format: String,
    pub metrics_enabled: bool,
    pub faults_enabled: bool,
    pub fault_control_enabled: bool,
    pub trace_export_enabled: bool,
    pub own_srp_modulus: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct Database {
    pub engine: String,
    pub schema_version: i64,
    /// Size of the database file, without its write-ahead log.
    pub file_bytes: Option<u64>,
}

/// What the blob store holds. Compared with `blocks.bytes` and
/// `orphan_blobs`, it shows payloads the database lost track of.
#[derive(Debug, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct Blobs {
    /// `filesystem` or `s3`.
    pub backend: &'static str,
    /// Files, or objects under the bucket prefix.
    pub files: u64,
    pub bytes: u64,
}

pub async fn report(config: &Config, services: &Services) -> anyhow::Result<Report> {
    let stats = services.diagnostics.instance_stats().await?;
    let blobs = match &config.storage.s3 {
        Some(s3) => {
            let usage = psh_blobs::ObjectBlobs::s3(&s3.settings())?.usage().await?;
            Blobs {
                backend: "s3",
                files: usage.objects,
                bytes: usage.bytes,
            }
        }
        None => {
            let blocks = config.blocks_path();
            tokio::task::spawn_blocking(move || walk(&blocks)).await??
        }
    };
    Ok(Report {
        server: "proton-drive-selfhosted",
        version: env!("CARGO_PKG_VERSION"),
        generated_at: SystemClock.now().0,
        platform: Platform {
            os: std::env::consts::OS,
            arch: std::env::consts::ARCH,
        },
        config: ConfigSummary {
            public_url_set: config.server.public_url.is_some(),
            access_token_ttl_seconds: config.auth.access_token_ttl.as_secs(),
            refresh_token_ttl_seconds: config.auth.refresh_token_ttl.as_secs(),
            default_quota: config.instance.default_quota.clone(),
            log_format: format!("{:?}", config.log.format).to_lowercase(),
            metrics_enabled: config.metrics.listen.is_some(),
            faults_enabled: config.faults.profile().is_ok_and(|p| p.is_active()),
            fault_control_enabled: config.metrics.listen.is_some() && config.metrics.fault_control,
            trace_export_enabled: config.telemetry.otlp_endpoint.is_some(),
            own_srp_modulus: config.auth.srp_modulus.is_some(),
        },
        database: Database {
            engine: stats.database,
            schema_version: stats.schema_version,
            file_bytes: config
                .storage
                .database_url
                .is_none()
                .then(|| std::fs::metadata(config.database_path()).ok())
                .flatten()
                .map(|m| m.len()),
        },
        blobs,
        counters: stats.counters,
    })
}

/// Count the files under `root` and their bytes. A missing directory is an
/// empty store.
fn walk(root: &Path) -> std::io::Result<Blobs> {
    let mut blobs = Blobs {
        backend: "filesystem",
        files: 0,
        bytes: 0,
    };
    let mut pending = vec![root.to_path_buf()];
    while let Some(dir) = pending.pop() {
        let entries = match std::fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        for entry in entries {
            let entry = entry?;
            let kind = entry.file_type()?;
            if kind.is_dir() {
                pending.push(entry.path());
            } else if kind.is_file() {
                blobs.files += 1;
                blobs.bytes += entry.metadata()?.len();
            }
        }
    }
    Ok(blobs)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn walking_counts_nested_files_and_tolerates_a_missing_store() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("ab/cd")).unwrap();
        std::fs::write(dir.path().join("ab/cd/one"), [0u8; 10]).unwrap();
        std::fs::write(dir.path().join("ab/two"), [0u8; 5]).unwrap();
        let blobs = walk(dir.path()).unwrap();
        assert_eq!((blobs.files, blobs.bytes), (2, 15));

        let missing = walk(&dir.path().join("nothing")).unwrap();
        assert_eq!((missing.files, missing.bytes), (0, 0));
    }
}
