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
    /// The server half, a WebAssembly module (see `runtime`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server: Option<Server>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub web: Option<Web>,
    /// JSON Schema of the operator's settings.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config: Option<serde_json::Value>,
}

/// The server half: a WebAssembly module the server runs on events and,
/// with `every`, on a schedule.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Server {
    /// The module, e.g. `plugin.wasm`.
    pub wasm: String,
    /// How often to call `axion_on_tick`, e.g. `15m`; at least a minute.
    /// Needs the `schedule` permission.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub every: Option<String>,
}

impl Server {
    /// `every` as a duration.
    pub fn interval(&self) -> Option<std::time::Duration> {
        self.every
            .as_deref()
            .and_then(|every| humantime::parse_duration(every).ok())
    }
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
    /// Files the user can create from the app's New menu.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub templates: Vec<Template>,
    /// Choices each user makes in Settings, handed to the entry page.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<UserOption>,
}

/// A setting the user picks in the app's Settings, under the plugin. The
/// app keeps the choice in the browser and hands every value to the entry
/// page with the file. Without `choices` it is an on/off switch.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UserOption {
    /// The name the page reads the value under, e.g. `fontSize`.
    pub key: String,
    /// What Settings says, e.g. `Text size`.
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub help: Option<String>,
    /// The values to pick from; none for an on/off switch.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub choices: Vec<String>,
    /// The value before the user picks one: `true` or `false` for a
    /// switch, one of `choices` otherwise. Unset means off, or the first
    /// choice.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<OptionValue>,
}

/// A user option's value.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum OptionValue {
    Switch(bool),
    Choice(String),
}

/// A new-file template: the app copies `file` into the folder on screen
/// under a name the user picks, ending in `extension`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Template {
    /// What the New menu says, e.g. `Markdown note`.
    pub name: String,
    /// The file to copy, under `web/`.
    pub file: String,
    /// The new file's extension, without the dot.
    pub extension: String,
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
        for permission in &self.permissions {
            if !valid_permission(permission) {
                anyhow::bail!("unknown permission {permission:?}");
            }
        }
        if let Some(server) = &self.server {
            if !plain_path(&server.wasm) || !server.wasm.ends_with(".wasm") {
                anyhow::bail!("[server] wasm must be a relative path to a .wasm file");
            }
            let schedule = self.permissions.iter().any(|p| p == "schedule");
            match (&server.every, server.interval()) {
                (Some(every), None) => anyhow::bail!("[server] every {every:?} is not a duration"),
                (Some(_), Some(interval)) if interval < std::time::Duration::from_secs(60) => {
                    anyhow::bail!("[server] every must be at least a minute")
                }
                (Some(_), Some(_)) if !schedule => {
                    anyhow::bail!("[server] every needs the schedule permission")
                }
                (None, _) if schedule => {
                    anyhow::bail!("the schedule permission needs [server] every")
                }
                _ => {}
            }
        } else if let Some(permission) = self.permissions.first() {
            anyhow::bail!("permission {permission:?} needs a [server] half");
        }
        let Some(web) = self.web.as_ref() else {
            if self.server.is_none() {
                anyhow::bail!("{} has neither a server nor a web half", self.id);
            }
            return Ok(());
        };
        if web.entry.is_none() && web.themes.is_empty() && web.templates.is_empty() {
            anyhow::bail!("[web] needs an entry page, a theme or a template");
        }
        if !web.previewers.is_empty() && web.entry.is_none() {
            anyhow::bail!("previewers need [web] entry");
        }
        for path in web
            .entry
            .iter()
            .chain(web.themes.iter().map(|theme| &theme.css))
            .chain(web.templates.iter().map(|template| &template.file))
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
        for template in &web.templates {
            if template.name.trim().is_empty() || template.name.chars().count() > 40 {
                anyhow::bail!("template names must be 1 to 40 characters");
            }
            let extension = &template.extension;
            if extension.is_empty()
                || extension.len() > 16
                || !extension
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
            {
                anyhow::bail!(
                    "template extensions are lowercase letters and digits, without the dot"
                );
            }
        }
        check_options(web)?;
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
                    .chain(web.templates.iter().map(|template| &template.file))
            })
            .chain(self.server.iter().map(|server| &server.wasm))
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

/// The permissions a server half may ask for: `events`, `kv`, `schedule`
/// and `http:<host>` for one host name (no port, no wildcard).
pub fn valid_permission(permission: &str) -> bool {
    match permission {
        "events" | "kv" | "schedule" => true,
        other => other.strip_prefix("http:").is_some_and(|host| {
            !host.is_empty()
                && host.len() <= 253
                && !host.starts_with(['.', '-'])
                && host
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '.' || c == '-')
        }),
    }
}

/// A plain relative path: no `..`, no empty parts.
fn plain_path(path: &str) -> bool {
    path.len() <= 200
        && path
            .split('/')
            .all(|part| !part.is_empty() && part != "." && part != ".." && !part.contains('\\'))
}

/// A plain relative path inside `web/`: no `..`, no empty parts.
/// The most options one plugin may show, and choices one option may offer.
const MAX_OPTIONS: usize = 16;
const MAX_CHOICES: usize = 12;

fn check_options(web: &Web) -> anyhow::Result<()> {
    if web.options.is_empty() {
        return Ok(());
    }
    if web.entry.is_none() {
        anyhow::bail!("options need [web] entry, the page they are handed to");
    }
    if web.options.len() > MAX_OPTIONS {
        anyhow::bail!("a plugin may have at most {MAX_OPTIONS} options");
    }
    let label = |text: &str| !text.trim().is_empty() && text.chars().count() <= 40;
    for (index, option) in web.options.iter().enumerate() {
        let key = &option.key;
        if key.is_empty()
            || key.len() > 32
            || !key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        {
            anyhow::bail!("option keys are 1 to 32 letters, digits or underscores");
        }
        if web.options[..index].iter().any(|other| &other.key == key) {
            anyhow::bail!("option {key} is listed twice");
        }
        if !label(&option.label) {
            anyhow::bail!("option labels must be 1 to 40 characters");
        }
        if option
            .help
            .as_ref()
            .is_some_and(|help| help.chars().count() > 200)
        {
            anyhow::bail!("option help must be at most 200 characters");
        }
        if option.choices.len() > MAX_CHOICES {
            anyhow::bail!("an option may offer at most {MAX_CHOICES} choices");
        }
        for (at, choice) in option.choices.iter().enumerate() {
            if !label(choice) {
                anyhow::bail!("option choices must be 1 to 40 characters");
            }
            if option.choices[..at].contains(choice) {
                anyhow::bail!("option {key} offers {choice:?} twice");
            }
        }
        match (&option.default, option.choices.is_empty()) {
            (None, _) | (Some(OptionValue::Switch(_)), true) => {}
            (Some(OptionValue::Choice(choice)), false) if option.choices.contains(choice) => {}
            _ => anyhow::bail!(
                "option {key}'s default must be true or false for a switch, or one of its choices"
            ),
        }
    }
    Ok(())
}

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
            (
                "api = 1",
                "api = 1\npermissions = [\"kv\"]",
                "needs a [server]",
            ),
            (
                "api = 1",
                "api = 1\npermissions = [\"mail\"]",
                "unknown permission",
            ),
            (
                "api = 1",
                "api = 1\npermissions = [\"http:*.sh\"]",
                "unknown permission",
            ),
            (
                "[web]",
                "[server]\nwasm = \"../plugin.wasm\"\n[web]",
                "relative path",
            ),
            (
                "[web]",
                "[server]\nwasm = \"plugin.wasm\"\nevery = \"10s\"\n[web]",
                "at least a minute",
            ),
            (
                "[web]",
                "[server]\nwasm = \"plugin.wasm\"\nevery = \"1h\"\n[web]",
                "schedule permission",
            ),
        ] {
            let text = MARKDOWN.replacen(from, to, 1);
            let message = Manifest::parse(&text).unwrap_err().to_string();
            assert!(message.contains(error), "{to}: {message}");
        }
    }

    #[test]
    fn a_server_plugin_parses() {
        let manifest = Manifest::parse(
            "id = \"notify\"\nversion = \"1.0.0\"\napi = 1\nname = \"N\"\n\
             permissions = [\"events\", \"kv\", \"schedule\", \"http:ntfy.sh\"]\n\
             [server]\nwasm = \"plugin.wasm\"\nevery = \"15m\"\n",
        )
        .unwrap();
        let server = manifest.server.as_ref().unwrap();
        assert_eq!(server.interval(), Some(std::time::Duration::from_secs(900)));
        assert_eq!(manifest.referenced_files(), ["plugin.wasm"]);
    }

    #[test]
    fn templates_parse_and_are_checked() {
        let base = "id = \"notes\"\nversion = \"1.0.0\"\napi = 1\nname = \"N\"\n";
        let manifest = Manifest::parse(&format!(
            "{base}[[web.templates]]\nname = \"Note\"\nfile = \"web/note.md\"\nextension = \"md\"\n"
        ))
        .unwrap();
        assert_eq!(manifest.referenced_files(), ["web/note.md"]);
        for bad in [
            "name = \"Note\"\nfile = \"../note.md\"\nextension = \"md\"",
            "name = \"Note\"\nfile = \"web/note.md\"\nextension = \".md\"",
            "name = \"\"\nfile = \"web/note.md\"\nextension = \"md\"",
        ] {
            assert!(
                Manifest::parse(&format!("{base}[[web.templates]]\n{bad}\n")).is_err(),
                "{bad}"
            );
        }
    }

    #[test]
    fn options_parse_and_are_checked() {
        let base = "id = \"notes\"\nversion = \"1.0.0\"\napi = 1\nname = \"N\"\n\
                    [web]\nentry = \"web/index.html\"\n";
        let manifest = Manifest::parse(&format!(
            "{base}[[web.options]]\nkey = \"wrap\"\nlabel = \"Wrap lines\"\ndefault = true\n\
             [[web.options]]\nkey = \"fontSize\"\nlabel = \"Text size\"\n\
             choices = [\"Small\", \"Large\"]\ndefault = \"Large\"\n"
        ))
        .unwrap();
        let options = &manifest.web.unwrap().options;
        assert_eq!(options[0].default, Some(OptionValue::Switch(true)));
        assert_eq!(
            options[1].default,
            Some(OptionValue::Choice("Large".into()))
        );
        for bad in [
            "key = \"a b\"\nlabel = \"A\"",
            "key = \"a\"\nlabel = \"\"",
            "key = \"a\"\nlabel = \"A\"\ndefault = \"on\"",
            "key = \"a\"\nlabel = \"A\"\nchoices = [\"X\"]\ndefault = true",
            "key = \"a\"\nlabel = \"A\"\nchoices = [\"X\"]\ndefault = \"Y\"",
            "key = \"a\"\nlabel = \"A\"\nchoices = [\"X\", \"X\"]",
        ] {
            assert!(
                Manifest::parse(&format!("{base}[[web.options]]\n{bad}\n")).is_err(),
                "{bad}"
            );
        }
        let twice = "[[web.options]]\nkey = \"a\"\nlabel = \"A\"\n";
        assert!(Manifest::parse(&format!("{base}{twice}{twice}")).is_err());
        let no_entry = "id = \"n\"\nversion = \"1.0.0\"\napi = 1\nname = \"N\"\n\
                        [[web.themes]]\nname = \"T\"\ncss = \"web/t.css\"\n{twice}";
        assert!(Manifest::parse(&no_entry.replace("{twice}", twice)).is_err());
    }

    #[test]
    fn versions_order_numerically() {
        assert!(parse_version("0.10.0") > parse_version("0.9.9"));
        assert_eq!(parse_version("1.2"), None);
        assert_eq!(parse_version("1.2.3.4"), None);
        assert_eq!(parse_version("1.2.x"), None);
    }
}
