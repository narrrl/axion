//! A plugin repository: a static folder (HTTPS or local) with
//! `index.json`, its Ed25519 signature `index.json.sig` (base64), and the
//! packages the index lists with their SHA-256.

use std::path::Path;
use std::time::Duration;

use anyhow::{Context, bail};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::manifest::{Manifest, parse_version};
use super::package;

pub const INDEX: &str = "index.json";
pub const SIGNATURE: &str = "index.json.sig";
const MAX_INDEX: u64 = 4 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Index {
    /// Format of this file.
    pub format: u32,
    pub plugins: Vec<Entry>,
}

/// One version of one plugin in an index.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    pub manifest: Manifest,
    /// The package's file name next to the index.
    pub file: String,
    pub sha256: String,
    pub size: u64,
}

impl Index {
    /// The newest version of each plugin.
    pub fn latest(&self) -> Vec<&Entry> {
        let mut latest: Vec<&Entry> = Vec::new();
        for entry in &self.plugins {
            match latest
                .iter_mut()
                .find(|known| known.manifest.id == entry.manifest.id)
            {
                Some(known) if newer(entry, known) => *known = entry,
                Some(_) => {}
                None => latest.push(entry),
            }
        }
        latest.sort_by(|a, b| a.manifest.id.cmp(&b.manifest.id));
        latest
    }

    /// `version`, or the newest, of plugin `id`.
    pub fn find(&self, id: &str, version: Option<&str>) -> Option<&Entry> {
        match version {
            Some(version) => self
                .plugins
                .iter()
                .find(|entry| entry.manifest.id == id && entry.manifest.version == version),
            None => self
                .latest()
                .into_iter()
                .find(|entry| entry.manifest.id == id),
        }
    }
}

fn newer(a: &Entry, b: &Entry) -> bool {
    parse_version(&a.manifest.version) > parse_version(&b.manifest.version)
}

pub fn public_key(text: &str) -> anyhow::Result<VerifyingKey> {
    let bytes: [u8; 32] = BASE64
        .decode(text.trim())
        .ok()
        .and_then(|bytes| bytes.try_into().ok())
        .ok_or_else(|| anyhow::anyhow!("a repository key is 32 bytes in base64"))?;
    VerifyingKey::from_bytes(&bytes).context("not an Ed25519 public key")
}

/// A new signing key: the secret (base64, for the maintainer to keep)
/// and the public key (base64, for `psh plugin repo add --key`).
pub fn generate_key() -> anyhow::Result<(String, String)> {
    let mut seed = zeroize::Zeroizing::new([0u8; 32]);
    getrandom::fill(seed.as_mut()).map_err(|_| anyhow::anyhow!("no randomness"))?;
    let key = SigningKey::from_bytes(&seed);
    Ok((
        BASE64.encode(key.to_bytes()),
        BASE64.encode(key.verifying_key().to_bytes()),
    ))
}

/// Writes `index.json` and its signature for every package in `dir`.
pub fn sign(dir: &Path, secret: &str) -> anyhow::Result<Index> {
    let seed: [u8; 32] = BASE64
        .decode(secret.trim())
        .ok()
        .and_then(|bytes| bytes.try_into().ok())
        .ok_or_else(|| anyhow::anyhow!("the signing key is 32 bytes in base64"))?;
    let key = SigningKey::from_bytes(&seed);
    let mut names: Vec<String> = std::fs::read_dir(dir)?
        .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
        .filter(|name| name.ends_with(".tar.gz"))
        .collect();
    names.sort();
    let mut plugins = Vec::new();
    for name in names {
        let bytes = std::fs::read(dir.join(&name))?;
        let manifest = package::open(&bytes, None).with_context(|| format!("checking {name}"))?;
        if name != package::file_name(&manifest) {
            bail!("{name} should be called {}", package::file_name(&manifest));
        }
        plugins.push(Entry {
            manifest,
            file: name,
            sha256: hex::encode(Sha256::digest(&bytes)),
            size: bytes.len() as u64,
        });
    }
    let index = Index { format: 1, plugins };
    let text = serde_json::to_vec_pretty(&index)?;
    let signature = key.sign(&text);
    std::fs::write(dir.join(INDEX), &text)?;
    std::fs::write(dir.join(SIGNATURE), BASE64.encode(signature.to_bytes()))?;
    Ok(index)
}

/// Fetches and verifies a repository's index.
pub async fn fetch_index(url: &str, key: &str) -> anyhow::Result<Index> {
    let key = public_key(key)?;
    let text = fetch(url, INDEX, MAX_INDEX).await?;
    let signature = fetch(url, SIGNATURE, 1024).await?;
    let signature = BASE64
        .decode(String::from_utf8_lossy(&signature).trim())
        .ok()
        .and_then(|bytes| Signature::from_slice(&bytes).ok())
        .ok_or_else(|| anyhow::anyhow!("{url}: {SIGNATURE} is not a signature"))?;
    key.verify(&text, &signature).map_err(|_| {
        anyhow::anyhow!("{url}: the index signature does not match the repository key")
    })?;
    let index: Index =
        serde_json::from_slice(&text).with_context(|| format!("{url}: reading {INDEX}"))?;
    if index.format != 1 {
        bail!(
            "{url}: index format {} is newer than this psh",
            index.format
        );
    }
    Ok(index)
}

/// Fetches a package the verified index lists, and checks its hash.
pub async fn fetch_package(url: &str, entry: &Entry) -> anyhow::Result<Vec<u8>> {
    let bytes = download_package(url, entry, &|_| {}).await?;
    verify_package(entry, &bytes)?;
    Ok(bytes)
}

/// Downloads a package the verified index lists, reporting the bytes
/// received so far. Check it with [`verify_package`] before use.
pub async fn download_package(
    url: &str,
    entry: &Entry,
    received: &(dyn Fn(u64) + Send + Sync),
) -> anyhow::Result<Vec<u8>> {
    if entry.file.contains('/') || entry.file.contains('\\') || entry.file.starts_with('.') {
        bail!("{url}: bad package name {:?}", entry.file);
    }
    fetch_with(url, &entry.file, package::MAX_SIZE, received).await
}

/// Checks a downloaded package against the index's size and SHA-256.
pub fn verify_package(entry: &Entry, bytes: &[u8]) -> anyhow::Result<()> {
    if bytes.len() as u64 != entry.size || hex::encode(Sha256::digest(bytes)) != entry.sha256 {
        bail!(
            "{}: the package does not match the index's SHA-256",
            entry.file
        );
    }
    Ok(())
}

/// `url` ending in a slash. A local folder may be given as a path or a
/// `file://` URL.
pub fn normalize(url: &str) -> anyhow::Result<String> {
    let url = url.trim();
    if url.starts_with("https://") || url.starts_with("http://") || url.starts_with("file://") {
        Ok(if url.ends_with('/') {
            url.to_owned()
        } else {
            format!("{url}/")
        })
    } else if Path::new(url).is_absolute() {
        Ok(format!("file://{}/", url.trim_end_matches('/')))
    } else {
        bail!("a repository is an https:// URL or an absolute path")
    }
}

async fn fetch(base: &str, name: &str, limit: u64) -> anyhow::Result<Vec<u8>> {
    fetch_with(base, name, limit, &|_| {}).await
}

async fn fetch_with(
    base: &str,
    name: &str,
    limit: u64,
    received: &(dyn Fn(u64) + Send + Sync),
) -> anyhow::Result<Vec<u8>> {
    if let Some(path) = base.strip_prefix("file://") {
        let path = Path::new(path).join(name);
        let bytes = tokio::fs::read(&path)
            .await
            .with_context(|| format!("reading {}", path.display()))?;
        if bytes.len() as u64 > limit {
            bail!("{} is too large", path.display());
        }
        received(bytes.len() as u64);
        return Ok(bytes);
    }
    let url = format!("{base}{name}");
    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(120))
        .user_agent(concat!("psh/", env!("CARGO_PKG_VERSION")))
        .build()?;
    let mut response = client
        .get(&url)
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .with_context(|| format!("fetching {url}"))?;
    if response
        .content_length()
        .is_some_and(|length| length > limit)
    {
        bail!("{url} is too large");
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .with_context(|| format!("fetching {url}"))?
    {
        bytes.extend_from_slice(&chunk);
        if bytes.len() as u64 > limit {
            bail!("{url} is too large");
        }
        received(bytes.len() as u64);
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn signed_index_verifies_and_tampering_does_not() {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("repo");
        std::fs::create_dir(&repo).unwrap();
        for version in ["0.9.0", "0.10.0"] {
            let source = temp.path().join(version);
            package::tests::source(&source, "demo", version);
            let (manifest, bytes) = package::pack(&source).unwrap();
            std::fs::write(repo.join(package::file_name(&manifest)), bytes).unwrap();
        }
        let (secret, public) = generate_key().unwrap();
        sign(&repo, &secret).unwrap();
        let url = normalize(repo.to_str().unwrap()).unwrap();

        let index = fetch_index(&url, &public).await.unwrap();
        let entry = index.find("demo", None).unwrap();
        assert_eq!(entry.manifest.version, "0.10.0");
        fetch_package(&url, entry).await.unwrap();

        let (_, other) = generate_key().unwrap();
        let error = fetch_index(&url, &other).await.unwrap_err().to_string();
        assert!(error.contains("does not match"), "{error}");

        let mut swapped = entry.clone();
        swapped.file = index.find("demo", Some("0.9.0")).unwrap().file.clone();
        let error = fetch_package(&url, &swapped).await.unwrap_err().to_string();
        assert!(error.contains("SHA-256"), "{error}");

        let text = std::fs::read_to_string(repo.join(INDEX)).unwrap();
        std::fs::write(repo.join(INDEX), text.replace("0.10.0", "0.11.0")).unwrap();
        assert!(fetch_index(&url, &public).await.is_err());
    }
}
