//! Plugins (docs/PLUGINS.md): installing signed packages from repositories,
//! serving their web halves and running their server halves.

pub mod catalog;
pub mod host;
pub mod jobs;
pub mod manifest;
pub mod package;
pub mod repository;
pub mod runtime;
mod web;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, bail};
use psh_domain::model::plugins::{InstalledPlugin, PluginRepository};
use psh_domain::ports::PluginStore;
use psh_domain::time::UnixTime;

pub use self::catalog::Catalog;
use self::jobs::{InstallJobs, Job, Phase};
pub use self::manifest::Manifest;
use self::repository::{Entry, Index};
pub use self::web::routes;
use crate::config::PluginsConfig;

/// The official repository's signing key; its secret stays with the
/// project's maintainers.
pub const OFFICIAL_KEY: &str = "0YkjjP9sSUy2VjlfAa2uIYiMPOzKXjYuanGTKitpYQ4=";

/// A repository plugins can come from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Source {
    pub url: String,
    pub key: String,
    pub official: bool,
}

#[derive(Debug, Clone)]
pub struct PluginService {
    store: Arc<dyn PluginStore>,
    dir: PathBuf,
    official: Option<String>,
    jobs: InstallJobs,
    health: host::HostHealth,
}

/// Why a background install did not start.
#[derive(Debug)]
pub enum StartError {
    /// Another install of the same plugin is still running.
    Busy,
    /// The operator did not accept exactly these permissions.
    Permissions(Vec<String>),
    Other(anyhow::Error),
}

impl PluginService {
    pub fn new(store: Arc<dyn PluginStore>, data_dir: &Path, config: &PluginsConfig) -> Self {
        Self {
            store,
            dir: data_dir.join("plugins"),
            official: config
                .official
                .then(|| repository::normalize(&config.official_url).ok())
                .flatten(),
            jobs: InstallJobs::default(),
            health: host::HostHealth::default(),
        }
    }

    /// Server halves the host disabled, and dropped events.
    pub fn health(&self) -> &host::HostHealth {
        &self.health
    }

    /// Background installs, for the dashboard.
    pub fn jobs(&self) -> &InstallJobs {
        &self.jobs
    }

    /// The official repository (unless turned off), then the added ones.
    pub async fn repositories(&self) -> anyhow::Result<Vec<Source>> {
        let mut sources: Vec<Source> = self
            .official
            .iter()
            .map(|url| Source {
                url: url.clone(),
                key: OFFICIAL_KEY.into(),
                official: true,
            })
            .collect();
        for repository in self.store.plugin_repositories().await? {
            sources.push(Source {
                url: repository.url,
                key: repository.public_key,
                official: false,
            });
        }
        Ok(sources)
    }

    /// Adds a repository after checking that its index verifies with `key`.
    pub async fn add_repository(
        &self,
        url: &str,
        key: &str,
        now: UnixTime,
    ) -> anyhow::Result<Index> {
        let url = repository::normalize(url)?;
        repository::public_key(key)?;
        if self.official.as_deref() == Some(url.as_str()) {
            bail!("{url} is the official repository, which is always there");
        }
        let index = repository::fetch_index(&url, key).await?;
        self.store
            .put_plugin_repository(&PluginRepository {
                url,
                public_key: key.trim().into(),
                added_at: now,
            })
            .await?;
        Ok(index)
    }

    pub async fn remove_repository(&self, url: &str) -> anyhow::Result<()> {
        let url = repository::normalize(url)?;
        if self.official.as_deref() == Some(url.as_str()) {
            bail!("the official repository cannot be removed; set plugins.official = false");
        }
        Ok(self.store.delete_plugin_repository(&url).await?)
    }

    /// Every repository's verified index, or why it could not be read.
    pub async fn indexes(&self) -> anyhow::Result<Vec<(Source, anyhow::Result<Index>)>> {
        let mut indexes = Vec::new();
        for source in self.repositories().await? {
            let index = repository::fetch_index(&source.url, &source.key).await;
            indexes.push((source, index));
        }
        Ok(indexes)
    }

    /// Where plugin `id` (at `version`, or newest) is offered. The first
    /// repository that has it wins, the official one first.
    pub async fn find(&self, id: &str, version: Option<&str>) -> anyhow::Result<(Source, Entry)> {
        let mut errors = Vec::new();
        for (source, index) in self.indexes().await? {
            match index {
                Ok(index) => {
                    if let Some(entry) = index.find(id, version) {
                        return Ok((source, entry.clone()));
                    }
                }
                Err(error) => errors.push(format!("{error:#}")),
            }
        }
        let wanted = version.map_or_else(|| id.to_owned(), |version| format!("{id} {version}"));
        if errors.is_empty() {
            bail!("no repository offers {wanted}")
        }
        bail!("no repository offers {wanted} ({})", errors.join("; "))
    }

    /// Downloads, checks and unpacks a package, then records it. An
    /// update keeps the plugin's enabled state and settings.
    pub async fn install(
        &self,
        source: &Source,
        entry: &Entry,
        now: UnixTime,
    ) -> anyhow::Result<InstalledPlugin> {
        self.install_reporting(source, entry, now, &|_| {}).await
    }

    /// [`Self::install`], telling `report` how far it got.
    pub async fn install_reporting(
        &self,
        source: &Source,
        entry: &Entry,
        now: UnixTime,
        report: &(dyn Fn(Phase) + Send + Sync),
    ) -> anyhow::Result<InstalledPlugin> {
        let total = entry.size;
        let bytes = repository::download_package(&source.url, entry, &|done| {
            report(Phase::Downloading { done, total });
        })
        .await?;
        report(Phase::Verifying);
        repository::verify_package(entry, &bytes)?;
        report(Phase::Unpacking);
        let plugin = self.unpack(&bytes, &source.url, now).await?;
        if plugin.version != entry.manifest.version || plugin.id != entry.manifest.id {
            self.remove_files(&plugin.id, &plugin.version);
            bail!(
                "the package is not the {} {} the index lists",
                entry.manifest.id,
                entry.manifest.version
            );
        }
        self.record(plugin).await
    }

    /// Looks up plugin `id` and installs it in the background; the job
    /// reports its progress through [`Self::jobs`]. `accepted` must be the
    /// permissions the package asks for, as the operator saw them.
    /// `finished` runs once the job is done or failed.
    pub async fn start_install<F, Fut>(
        &self,
        id: &str,
        version: Option<&str>,
        accepted: &[String],
        now: UnixTime,
        finished: F,
    ) -> Result<Job, StartError>
    where
        F: FnOnce(Job) -> Fut + Send + 'static,
        Fut: std::future::Future<Output = ()> + Send,
    {
        if self.jobs.running().iter().any(|job| job.plugin == id) {
            return Err(StartError::Busy);
        }
        let (source, entry) = self.find(id, version).await.map_err(StartError::Other)?;
        let mut asked = entry.manifest.permissions.clone();
        let mut given = accepted.to_vec();
        asked.sort();
        given.sort();
        if asked != given {
            return Err(StartError::Permissions(entry.manifest.permissions.clone()));
        }
        let update = self.get(id).await.map_err(StartError::Other)?.is_some();
        let job = self
            .jobs
            .begin(id, &entry.manifest.version, update, entry.size)
            .ok_or(StartError::Busy)?;
        let service = self.clone();
        let job_id = job.id.clone();
        tokio::spawn(async move {
            let jobs = service.jobs.clone();
            let report = |phase: Phase| jobs.report(&job_id, phase);
            let phase = match service
                .install_reporting(&source, &entry, now, &report)
                .await
            {
                Ok(plugin) => Phase::Done {
                    version: plugin.version,
                },
                Err(error) => Phase::Failed {
                    message: format!("{error:#}"),
                },
            };
            jobs.report(&job_id, phase);
            if let Some(job) = jobs.get(&job_id) {
                finished(job).await;
            }
        });
        Ok(job)
    }

    /// What every repository offers, beside what is installed.
    pub async fn catalog(&self) -> anyhow::Result<Catalog> {
        let mut catalog = Catalog::build(self.indexes().await?, self.list().await?);
        let faults = self.health.status().faults;
        for plugin in &mut catalog.plugins {
            plugin.fault = faults.get(&plugin.id).cloned();
        }
        Ok(catalog)
    }

    /// Installs a package file without a repository: for plugin authors.
    /// Nothing vouches for it, so the CLI says so before calling this.
    pub async fn install_file(
        &self,
        path: &Path,
        now: UnixTime,
    ) -> anyhow::Result<InstalledPlugin> {
        let bytes = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
        let plugin = self.unpack(&bytes, "local file", now).await?;
        self.record(plugin).await
    }

    async fn unpack(
        &self,
        bytes: &[u8],
        repository: &str,
        now: UnixTime,
    ) -> anyhow::Result<InstalledPlugin> {
        std::fs::create_dir_all(&self.dir)?;
        let staging = self.dir.join(format!(".staging-{}", hex::encode(nonce())));
        let manifest = match package::open(bytes, Some(&staging)) {
            Ok(manifest) => manifest,
            Err(error) => {
                let _ = std::fs::remove_dir_all(&staging);
                return Err(error);
            }
        };
        let target = self.files(&manifest.id, &manifest.version);
        let _ = std::fs::remove_dir_all(&target);
        std::fs::create_dir_all(target.parent().expect("versions sit in a plugin folder"))?;
        std::fs::rename(&staging, &target)?;
        Ok(InstalledPlugin {
            id: manifest.id.clone(),
            version: manifest.version.clone(),
            repository: repository.into(),
            enabled: true,
            manifest: serde_json::to_string(&manifest)?,
            permissions: serde_json::to_string(&manifest.permissions)?,
            config: "{}".into(),
            installed_at: now,
        })
    }

    async fn record(&self, mut plugin: InstalledPlugin) -> anyhow::Result<InstalledPlugin> {
        let previous = self.get(&plugin.id).await?;
        if let Some(previous) = &previous {
            plugin.enabled = previous.enabled;
            plugin.config = previous.config.clone();
        }
        self.store.put_plugin(&plugin).await?;
        if let Some(previous) = previous
            && previous.version != plugin.version
        {
            self.remove_files(&previous.id, &previous.version);
        }
        Ok(plugin)
    }

    pub async fn remove(&self, id: &str) -> anyhow::Result<()> {
        self.store.delete_plugin(id).await?;
        if manifest::valid_id(id) {
            let _ = std::fs::remove_dir_all(self.dir.join(id));
        }
        Ok(())
    }

    pub async fn set_enabled(&self, id: &str, enabled: bool) -> anyhow::Result<()> {
        let mut plugin = self
            .get(id)
            .await?
            .ok_or_else(|| anyhow::anyhow!("{id} is not installed"))?;
        plugin.enabled = enabled;
        self.store.put_plugin(&plugin).await?;
        if enabled {
            self.health.clear(id);
        }
        Ok(())
    }

    /// Replace plugin `id`'s settings with `config`, a JSON object checked
    /// against the manifest's `[config]` schema: known keys only, each of
    /// its declared `type`, and every `required` key present. The host
    /// picks the new settings up with the next call.
    pub async fn set_config(
        &self,
        id: &str,
        config: serde_json::Map<String, serde_json::Value>,
    ) -> anyhow::Result<()> {
        let mut plugin = self
            .get(id)
            .await?
            .ok_or_else(|| anyhow::anyhow!("{id} is not installed"))?;
        let manifest: Manifest = serde_json::from_str(&plugin.manifest)?;
        check_config(manifest.config.as_ref(), &config)?;
        plugin.config = serde_json::Value::Object(config).to_string();
        Ok(self.store.put_plugin(&plugin).await?)
    }

    pub async fn list(&self) -> anyhow::Result<Vec<InstalledPlugin>> {
        Ok(self.store.plugins().await?)
    }

    pub async fn get(&self, id: &str) -> anyhow::Result<Option<InstalledPlugin>> {
        Ok(self
            .list()
            .await?
            .into_iter()
            .find(|plugin| plugin.id == id))
    }

    /// Enabled plugins with their manifests.
    pub async fn enabled(&self) -> anyhow::Result<Vec<(InstalledPlugin, Manifest)>> {
        let mut enabled = Vec::new();
        for plugin in self.list().await? {
            if plugin.enabled {
                let manifest = serde_json::from_str(&plugin.manifest)?;
                enabled.push((plugin, manifest));
            }
        }
        Ok(enabled)
    }

    fn files(&self, id: &str, version: &str) -> PathBuf {
        self.dir.join(id).join(version)
    }

    fn remove_files(&self, id: &str, version: &str) {
        let _ = std::fs::remove_dir_all(self.files(id, version));
    }
}

/// Check settings against the small JSON Schema subset manifests use: an
/// object with `properties` (each with a `type` of string, integer, number
/// or boolean) and `required`.
pub fn check_config(
    schema: Option<&serde_json::Value>,
    config: &serde_json::Map<String, serde_json::Value>,
) -> anyhow::Result<()> {
    let Some(schema) = schema else {
        if let Some(key) = config.keys().next() {
            bail!("this plugin has no settings, so {key:?} is unknown");
        }
        return Ok(());
    };
    let properties = schema
        .get("properties")
        .and_then(serde_json::Value::as_object);
    for (key, value) in config {
        let Some(property) = properties.and_then(|p| p.get(key)) else {
            bail!("{key:?} is not a setting of this plugin");
        };
        let fits = match property.get("type").and_then(serde_json::Value::as_str) {
            Some("string") => value.is_string(),
            Some("integer") => value.is_i64() || value.is_u64(),
            Some("number") => value.is_number(),
            Some("boolean") => value.is_boolean(),
            _ => true,
        };
        if !fits {
            bail!(
                "{key:?} must be a {}",
                property["type"].as_str().unwrap_or("value")
            );
        }
    }
    for key in schema
        .get("required")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(serde_json::Value::as_str)
    {
        if !config.contains_key(key) {
            bail!("{key:?} is required");
        }
    }
    Ok(())
}

/// A `key=value` setting from the command line, typed by the schema.
pub fn parse_setting(
    schema: Option<&serde_json::Value>,
    setting: &str,
) -> anyhow::Result<(String, serde_json::Value)> {
    let (key, value) = setting
        .split_once('=')
        .ok_or_else(|| anyhow::anyhow!("{setting:?} must look like key=value"))?;
    let kind = schema
        .and_then(|s| s.get("properties"))
        .and_then(|p| p.get(key))
        .and_then(|p| p.get("type"))
        .and_then(serde_json::Value::as_str);
    let value = match kind {
        Some("integer" | "number" | "boolean") => serde_json::from_str(value)
            .map_err(|_| anyhow::anyhow!("{key} must be a {}", kind.unwrap_or("value")))?,
        _ => serde_json::Value::String(value.to_owned()),
    };
    Ok((key.to_owned(), value))
}

fn nonce() -> [u8; 8] {
    let mut bytes = [0u8; 8];
    getrandom::fill(&mut bytes).expect("the OS random number generator failed");
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn service(data: &Path) -> PluginService {
        let store = Arc::new(psh_store::testing::store().await);
        let config = PluginsConfig {
            official: false,
            ..PluginsConfig::default()
        };
        PluginService::new(store, data, &config)
    }

    fn publish(repo: &Path, temp: &Path, version: &str, secret: &str) {
        let source = temp.join(format!("src-{version}"));
        package::tests::source(&source, "demo", version);
        let (manifest, bytes) = package::pack(&source).unwrap();
        std::fs::write(repo.join(package::file_name(&manifest)), bytes).unwrap();
        repository::sign(repo, secret).unwrap();
    }

    #[tokio::test]
    async fn install_update_and_remove() {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("repo");
        std::fs::create_dir(&repo).unwrap();
        let (secret, public) = repository::generate_key().unwrap();
        publish(&repo, temp.path(), "1.0.0", &secret);
        let plugins = service(&temp.path().join("data")).await;

        let error = plugins.find("demo", None).await.unwrap_err().to_string();
        assert!(error.contains("no repository offers demo"), "{error}");
        plugins
            .add_repository(repo.to_str().unwrap(), &public, UnixTime(1))
            .await
            .unwrap();
        let (source, entry) = plugins.find("demo", None).await.unwrap();
        plugins.install(&source, &entry, UnixTime(2)).await.unwrap();
        let first = temp.path().join("data/plugins/demo/1.0.0/web/index.html");
        assert!(first.is_file());

        plugins.set_enabled("demo", false).await.unwrap();
        publish(&repo, temp.path(), "1.1.0", &secret);
        let (source, entry) = plugins.find("demo", None).await.unwrap();
        let updated = plugins.install(&source, &entry, UnixTime(3)).await.unwrap();
        assert_eq!(updated.version, "1.1.0");
        assert!(!updated.enabled, "an update keeps the plugin disabled");
        assert!(!first.exists(), "the old version's files are gone");
        assert!(plugins.enabled().await.unwrap().is_empty());

        plugins.remove("demo").await.unwrap();
        assert!(plugins.list().await.unwrap().is_empty());
        assert!(!temp.path().join("data/plugins/demo").exists());
    }

    #[test]
    fn themes_cannot_load_anything() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("src");
        std::fs::create_dir_all(source.join("web")).unwrap();
        std::fs::write(
            source.join(package::MANIFEST),
            "id = \"theme\"\nversion = \"1.0.0\"\napi = 1\nname = \"T\"\n\
             [[web.themes]]\nname = \"Dusk\"\ncss = \"web/dusk.css\"\n",
        )
        .unwrap();
        std::fs::write(
            source.join("web/dusk.css"),
            ":root { --bg: url(https://evil.example/x); }",
        )
        .unwrap();
        let error = package::pack(&source).unwrap_err().to_string();
        assert!(error.contains("url("), "{error}");
    }
}
