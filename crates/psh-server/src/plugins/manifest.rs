//! `axion-plugin.toml`: what a package is and what it asks for.

use serde::{Deserialize, Serialize};

/// The plugin API this server implements. A package built against
/// another one is refused, so it never runs against changed host calls.
pub const API: u32 = 1;

/// Longest plugin ID.
const MAX_ID: usize = 40;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Manifest {
    pub id: String,
    pub version: String,
    pub api: u32,
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub license: String,
    #[serde(default)]
    pub permissions: Vec<String>,
    /// The server half. Not supported yet: such packages are refused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub web: Option<Web>,
    /// JSON Schema of the operator's settings.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config: Option<serde_json::Value>,
}

/// The web half: files under `web/`, run by the app in a sandboxed frame.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Web {
    /// The page the app frames to preview a file, e.g. `web/index.html`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entry: Option<String>,
    #[serde(default)]
    pub previewers: Vec<Previewer>,
    #[serde(default)]
    pub themes: Vec<Theme>,
}

/// Files the entry page can show, by MIME type or extension.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Previewer {
    #[serde(default)]
    pub mime: Vec<String>,
    #[serde(default)]
    pub extensions: Vec<String>,
    /// The page can change these files and ask the app to save them as a
    /// new version. The app asks the user and does the encryption.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub edits: bool,
}

/// A colour theme: a stylesheet that sets the app's CSS custom properties.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Theme {
    pub name: String,
    pub css: String,
}

impl Manifest {
    pub fn parse(text: &str) -> anyhow::Result<Self> {
        let manifest: Self = toml::from_str(text)
            .map_err(|error| anyhow::anyhow!("axion-plugin.toml: {}", error.message()))?;
        manifest.validate()?;
        Ok(manifest)
    }

    /// Checks everything that does not need the package's other files.
    pub fn validate(&self) -> anyhow::Result<()> {
        if !valid_id(&self.id) {
            anyhow::bail!(
                "plugin ID {:?} must be 1 to {MAX_ID} of a-z, 0-9 and -, starting with a letter or digit",
                self.id
            );
        }
        if parse_version(&self.version).is_none() {
            anyhow::bail!("version {:?} must look like 1.2.3", self.version);
        }
        if self.api != API {
            anyhow::bail!(
                "{} is built for plugin API {}; this psh supports API {API}",
                self.id,
                self.api
            );
        }
        if self.name.trim().is_empty() || self.name.chars().count() > 60 {
            anyhow::bail!("name must be 1 to 60 characters");
        }
        if self.description.chars().count() > 300 {
            anyhow::bail!("description must be at most 300 characters");
        }
        if self.server.is_some() {
            anyhow::bail!(
                "{} has a server half; this psh runs web plugins only",
                self.id
            );
        }
        if let Some(permission) = self.permissions.first() {
            // Every permission is for the server half, which is not supported.
            anyhow::bail!("unknown permission {permission:?}");
        }
        let web = self
            .web
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("{} has neither a server nor a web half", self.id))?;
        if web.entry.is_none() && web.themes.is_empty() {
            anyhow::bail!("[web] needs an entry page or a theme");
        }
        if !web.previewers.is_empty() && web.entry.is_none() {
            anyhow::bail!("previewers need [web] entry");
        }
        for path in web
            .entry
            .iter()
            .chain(web.themes.iter().map(|theme| &theme.css))
        {
            if !web_path(path) {
                anyhow::bail!("{path:?} must be a relative path under web/");
            }
        }
        for previewer in &web.previewers {
            if previewer.mime.is_empty() && previewer.extensions.is_empty() {
                anyhow::bail!("a previewer needs a MIME type or an extension");
            }
            let valid_mime = |mime: &String| {
                mime.split_once('/').is_some_and(|(kind, sub)| {
                    !kind.is_empty()
                        && !sub.is_empty()
                        && mime.chars().all(|c| c.is_ascii_graphic())
                })
            };
            let valid_extension = |extension: &String| {
                !extension.is_empty()
                    && extension.len() <= 16
                    && extension
                        .chars()
                        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
            };
            if !previewer.mime.iter().all(valid_mime) {
                anyhow::bail!("previewer MIME types look like text/markdown");
            }
            if !previewer.extensions.iter().all(valid_extension) {
                anyhow::bail!(
                    "previewer extensions are lowercase letters and digits, without the dot"
                );
            }
        }
        for theme in &web.themes {
            if theme.name.trim().is_empty() || theme.name.chars().count() > 40 {
                anyhow::bail!("theme names must be 1 to 40 characters");
            }
        }
        Ok(())
    }

    /// Every file the manifest names, relative to the package root.
    pub fn referenced_files(&self) -> Vec<&str> {
        self.web
            .iter()
            .flat_map(|web| {
                web.entry
                    .iter()
                    .chain(web.themes.iter().map(|theme| &theme.css))
            })
            .map(String::as_str)
            .collect()
    }
}

pub fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_ID
        && !id.starts_with('-')
        && id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

/// `1.2.3` as numbers, for ordering versions.
pub fn parse_version(version: &str) -> Option<(u64, u64, u64)> {
    let mut parts = version.split('.');
    let mut next = || -> Option<u64> {
        let part = parts.next()?;
        if part.is_empty() || part.len() > 9 || !part.chars().all(|c| c.is_ascii_digit()) {
            return None;
        }
        part.parse().ok()
    };
    let version = (next()?, next()?, next()?);
    parts.next().is_none().then_some(version)
}

/// A plain relative path inside `web/`: no `..`, no empty parts.
pub fn web_path(path: &str) -> bool {
    path.starts_with("web/")
        && path.len() <= 200
        && path
            .split('/')
            .all(|part| !part.is_empty() && part != "." && part != ".." && !part.contains('\\'))
}

#[cfg(test)]
mod tests {
    use super::*;

    const MARKDOWN: &str = r#"
id = "markdown-viewer"
version = "0.1.0"
api = 1
name = "Markdown viewer"
[web]
entry = "web/index.html"
[[web.previewers]]
mime = ["text/markdown"]
extensions = ["md"]
edits = true
"#;

    #[test]
    fn a_web_plugin_parses() {
        let manifest = Manifest::parse(MARKDOWN).unwrap();
        assert_eq!(manifest.referenced_files(), ["web/index.html"]);
        assert!(manifest.web.unwrap().previewers[0].edits);
    }

    #[test]
    fn bad_manifests_are_refused() {
        for (from, to, error) in [
            ("markdown-viewer", "Markdown", "plugin ID"),
            ("0.1.0", "1.0", "version"),
            ("api = 1", "api = 2", "plugin API 2"),
            ("web/index.html", "../index.html", "relative path"),
            ("web/index.html", "web/../../etc", "relative path"),
            ("[\"md\"]", "[\".md\"]", "extensions"),
            ("api = 1", "api = 1\npermissions = [\"kv\"]", "permission"),
            (
                "[web]",
                "[server]\nwasm = \"plugin.wasm\"\n[web]",
                "server half",
            ),
        ] {
            let text = MARKDOWN.replacen(from, to, 1);
            let message = Manifest::parse(&text).unwrap_err().to_string();
            assert!(message.contains(error), "{to}: {message}");
        }
    }

    #[test]
    fn versions_order_numerically() {
        assert!(parse_version("0.10.0") > parse_version("0.9.9"));
        assert_eq!(parse_version("1.2"), None);
        assert_eq!(parse_version("1.2.3.4"), None);
        assert_eq!(parse_version("1.2.x"), None);
    }
}
