//! The operator token that unlocks the dashboard's account actions.
//!
//! `psh admin token` makes a fresh random token, prints it once and stores
//! only its SHA-256 in `admin-token` in the data directory. The running
//! server reads that file on each request, so issuing a new token revokes
//! the old one without a restart. With no file, account actions are off.

use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

use anyhow::Context;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

const FILE: &str = "admin-token";
const TOKEN_BYTES: usize = 32;

/// Where the token hash lives for a data directory.
pub fn path(data_dir: &Path) -> PathBuf {
    data_dir.join(FILE)
}

/// Make a new token, replacing any earlier one, and return it.
pub fn issue(path: &Path) -> anyhow::Result<String> {
    let token = URL_SAFE_NO_PAD.encode(psh_domain::ids::random_bytes(TOKEN_BYTES));
    let hash = hex::encode(Sha256::digest(token.as_bytes()));
    let temp = path.with_extension("partial");
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options
        .open(&temp)
        .with_context(|| format!("writing {}", temp.display()))?;
    file.write_all(hash.as_bytes())?;
    file.sync_all()?;
    std::fs::rename(&temp, path)?;
    Ok(token)
}

/// Remove the token, turning account actions off.
pub fn revoke(path: &Path) -> anyhow::Result<bool> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.into()),
    }
}

/// What a presented token amounts to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Check {
    Valid,
    Invalid,
    /// No token was ever issued, or it was revoked.
    NotIssued,
}

pub fn check(path: &Path, presented: Option<&str>) -> Check {
    let stored = match std::fs::read_to_string(path) {
        Ok(stored) => stored,
        Err(error) => {
            if error.kind() != ErrorKind::NotFound {
                tracing::warn!(%error, "cannot read the admin token");
            }
            return Check::NotIssued;
        }
    };
    let Ok(stored) = hex::decode(stored.trim()) else {
        tracing::warn!("the admin token file is corrupt; issue a new token");
        return Check::NotIssued;
    };
    let Some(presented) = presented else {
        return Check::Invalid;
    };
    let digest = Sha256::digest(presented.as_bytes());
    if stored.len() == digest.len() && bool::from(digest.as_slice().ct_eq(&stored)) {
        Check::Valid
    } else {
        Check::Invalid
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn issued_tokens_check_and_replace_each_other() {
        let dir = tempfile::tempdir().unwrap();
        let path = path(dir.path());
        assert_eq!(check(&path, Some("anything")), Check::NotIssued);
        let first = issue(&path).unwrap();
        assert_eq!(check(&path, Some(&first)), Check::Valid);
        assert_eq!(check(&path, Some("wrong")), Check::Invalid);
        assert_eq!(check(&path, None), Check::Invalid);
        let second = issue(&path).unwrap();
        assert_eq!(check(&path, Some(&first)), Check::Invalid);
        assert_eq!(check(&path, Some(&second)), Check::Valid);
        // Only the hash is stored.
        assert!(!std::fs::read_to_string(&path).unwrap().contains(&second));
        assert!(revoke(&path).unwrap());
        assert_eq!(check(&path, Some(&second)), Check::NotIssued);
    }
}
