//! The plugin store's view: what each repository offers, merged with what
//! is installed, one row per plugin.

use psh_domain::model::plugins::InstalledPlugin;
use serde::Serialize;

use super::Source;
use super::manifest::{Manifest, parse_version};
use super::repository::{Entry, Index};

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Catalog {
    pub plugins: Vec<CatalogPlugin>,
    pub repositories: Vec<RepositoryStatus>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogPlugin {
    pub id: String,
    pub name: String,
    pub description: String,
    pub license: String,
    /// The newest version a repository offers, if any does.
    pub available: Option<String>,
    /// Package size of `available`, in bytes.
    pub size: Option<u64>,
    pub installed: Option<String>,
    pub enabled: bool,
    pub update_available: bool,
    /// Where `available` comes from, or where the installed version came from.
    pub repository: String,
    pub official: bool,
    /// What the offered (else the installed) version asks for.
    pub permissions: Vec<String>,
    /// File extensions and MIME types it previews.
    pub previews: Vec<String>,
    pub edits: bool,
    pub themes: Vec<String>,
    /// It has a server half.
    pub server: bool,
    /// The JSON Schema of its settings, if it has any.
    pub settings: Option<serde_json::Value>,
    /// The operator's settings, when installed.
    pub config: Option<serde_json::Value>,
    /// Why the host disabled its server half, if it did.
    pub fault: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RepositoryStatus {
    pub url: String,
    pub official: bool,
    /// How many plugins it offers, when its index could be read.
    pub plugins: Option<usize>,
    /// Why its index could not be read.
    pub error: Option<String>,
}

impl Catalog {
    /// `indexes` in repository order (official first): the first one that
    /// offers a plugin wins, as [`super::PluginService::find`] decides.
    pub fn build(
        indexes: Vec<(Source, anyhow::Result<Index>)>,
        installed: Vec<InstalledPlugin>,
    ) -> Self {
        let mut plugins: Vec<CatalogPlugin> = Vec::new();
        let mut repositories = Vec::new();
        for (source, index) in indexes {
            match index {
                Ok(index) => {
                    let latest = index.latest();
                    repositories.push(RepositoryStatus {
                        url: source.url.clone(),
                        official: source.official,
                        plugins: Some(latest.len()),
                        error: None,
                    });
                    for entry in latest {
                        if !plugins.iter().any(|known| known.id == entry.manifest.id) {
                            plugins.push(offered(&source, entry));
                        }
                    }
                }
                Err(error) => repositories.push(RepositoryStatus {
                    url: source.url,
                    official: source.official,
                    plugins: None,
                    error: Some(format!("{error:#}")),
                }),
            }
        }
        for plugin in installed {
            match plugins.iter_mut().find(|known| known.id == plugin.id) {
                Some(known) => {
                    known.update_available =
                        parse_version(known.available.as_deref().unwrap_or(""))
                            > parse_version(&plugin.version);
                    known.installed = Some(plugin.version);
                    known.enabled = plugin.enabled;
                    known.config = serde_json::from_str(&plugin.config).ok();
                }
                None => {
                    // Installed from a file, or its repository is gone.
                    let Ok(manifest) = serde_json::from_str::<Manifest>(&plugin.manifest) else {
                        continue;
                    };
                    let mut row = describe(&manifest);
                    row.installed = Some(plugin.version);
                    row.enabled = plugin.enabled;
                    row.config = serde_json::from_str(&plugin.config).ok();
                    row.repository = plugin.repository;
                    plugins.push(row);
                }
            }
        }
        plugins.sort_by_key(|plugin| plugin.name.to_lowercase());
        Self {
            plugins,
            repositories,
        }
    }
}

fn offered(source: &Source, entry: &Entry) -> CatalogPlugin {
    let mut row = describe(&entry.manifest);
    row.available = Some(entry.manifest.version.clone());
    row.size = Some(entry.size);
    row.repository = source.url.clone();
    row.official = source.official;
    row
}

fn describe(manifest: &Manifest) -> CatalogPlugin {
    let web = manifest.web.as_ref();
    let previewers = web.map(|web| web.previewers.as_slice()).unwrap_or_default();
    let mut previews: Vec<String> = previewers
        .iter()
        .flat_map(|previewer| {
            previewer
                .extensions
                .iter()
                .map(|extension| format!(".{}", extension.trim_start_matches('.')))
                .chain(previewer.mime.iter().cloned())
        })
        .collect();
    previews.dedup();
    CatalogPlugin {
        id: manifest.id.clone(),
        name: manifest.name.clone(),
        description: manifest.description.clone(),
        license: manifest.license.clone(),
        available: None,
        size: None,
        installed: None,
        enabled: false,
        update_available: false,
        repository: String::new(),
        official: false,
        permissions: manifest.permissions.clone(),
        previews,
        edits: previewers.iter().any(|previewer| previewer.edits),
        themes: web
            .map(|web| web.themes.iter().map(|theme| theme.name.clone()).collect())
            .unwrap_or_default(),
        server: manifest.server.is_some(),
        settings: manifest.config.clone(),
        config: None,
        fault: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use psh_domain::time::UnixTime;

    fn manifest(id: &str, version: &str) -> Manifest {
        Manifest {
            id: id.into(),
            version: version.into(),
            api: super::super::manifest::API,
            name: id.to_uppercase(),
            description: String::new(),
            license: "MIT".into(),
            permissions: Vec::new(),
            server: None,
            web: None,
            config: None,
        }
    }

    fn entry(id: &str, version: &str) -> Entry {
        Entry {
            manifest: manifest(id, version),
            file: format!("{id}-{version}.tar.gz"),
            sha256: String::new(),
            size: 100,
        }
    }

    fn source(url: &str, official: bool) -> Source {
        Source {
            url: url.into(),
            key: String::new(),
            official,
        }
    }

    fn installed(id: &str, version: &str) -> InstalledPlugin {
        InstalledPlugin {
            id: id.into(),
            version: version.into(),
            repository: "local file".into(),
            enabled: true,
            manifest: serde_json::to_string(&manifest(id, version)).unwrap(),
            permissions: "[]".into(),
            config: "{}".into(),
            installed_at: UnixTime(0),
        }
    }

    #[test]
    fn merges_offers_with_installed_plugins() {
        let official = Index {
            format: 1,
            plugins: vec![
                entry("csv", "1.0.0"),
                entry("csv", "1.2.0"),
                entry("md", "1.0.0"),
            ],
        };
        let other = Index {
            format: 1,
            plugins: vec![entry("csv", "9.0.0"), entry("json", "0.1.0")],
        };
        let catalog = Catalog::build(
            vec![
                (source("https://a/", true), Ok(official)),
                (source("https://b/", false), Ok(other)),
                (
                    source("https://c/", false),
                    Err(anyhow::anyhow!("unreachable")),
                ),
            ],
            vec![installed("csv", "1.0.0"), installed("own", "0.1.0")],
        );
        let ids: Vec<&str> = catalog.plugins.iter().map(|p| p.id.as_str()).collect();
        assert_eq!(ids, ["csv", "json", "md", "own"]);
        let csv = &catalog.plugins[0];
        // The official repository wins, as `find` decides.
        assert_eq!(csv.available.as_deref(), Some("1.2.0"));
        assert_eq!(csv.installed.as_deref(), Some("1.0.0"));
        assert!(csv.update_available);
        assert!(csv.official);
        let own = &catalog.plugins[3];
        assert_eq!(own.available, None);
        assert!(!own.update_available);
        assert_eq!(own.repository, "local file");
        assert_eq!(
            catalog.repositories[2].error.as_deref(),
            Some("unreachable")
        );
        assert_eq!(catalog.repositories[0].plugins, Some(2));
    }
}
