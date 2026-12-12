//! A plugin package: a gzip-compressed tar of `axion-plugin.toml` and the
//! files it names. Unpacking refuses anything but plain files and folders
//! inside the package root.

use std::collections::BTreeSet;
use std::io::Read;
use std::path::{Component, Path};

use anyhow::{Context, bail};

use super::manifest::Manifest;

pub const MANIFEST: &str = "axion-plugin.toml";
/// Largest package, compressed or not.
pub const MAX_SIZE: u64 = 32 * 1024 * 1024;
const MAX_ENTRIES: usize = 2000;

/// The file name a package goes by in a repository.
pub fn file_name(manifest: &Manifest) -> String {
    format!("{}-{}.tar.gz", manifest.id, manifest.version)
}

/// Packs the plugin source folder `dir` (its manifest at the top) into a
/// package. The archive is reproducible: sorted, with fixed times and
/// owners. Names starting with a dot are left out.
pub fn pack(dir: &Path) -> anyhow::Result<(Manifest, Vec<u8>)> {
    let text = std::fs::read_to_string(dir.join(MANIFEST))
        .with_context(|| format!("reading {}", dir.join(MANIFEST).display()))?;
    let manifest = Manifest::parse(&text)?;
    let mut files = Vec::new();
    collect(dir, Path::new(""), &mut files)?;
    let names: BTreeSet<_> = files
        .iter()
        .map(|path| path.to_string_lossy().replace('\\', "/"))
        .collect();
    for file in manifest.referenced_files() {
        if !names.contains(file) {
            bail!("{file} is named in {MANIFEST} but missing");
        }
    }
    let mut builder = tar::Builder::new(flate2::write::GzEncoder::new(
        Vec::new(),
        flate2::Compression::best(),
    ));
    for relative in files {
        let bytes = std::fs::read(dir.join(&relative))?;
        let mut header = tar::Header::new_gnu();
        header.set_size(bytes.len() as u64);
        header.set_mode(0o644);
        header.set_mtime(0);
        header.set_entry_type(tar::EntryType::Regular);
        builder.append_data(&mut header, &relative, bytes.as_slice())?;
    }
    let bytes = builder.into_inner()?.finish()?;
    if bytes.len() as u64 > MAX_SIZE {
        bail!("the package is larger than {} MiB", MAX_SIZE >> 20);
    }
    // The same checks an install makes, so authors see problems now.
    open(&bytes, None)?;
    Ok((manifest, bytes))
}

fn collect(
    root: &Path,
    relative: &Path,
    files: &mut Vec<std::path::PathBuf>,
) -> anyhow::Result<()> {
    let mut entries = std::fs::read_dir(root.join(relative))?.collect::<Result<Vec<_>, _>>()?;
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let name = entry.file_name();
        if name.to_string_lossy().starts_with('.') {
            continue;
        }
        let path = relative.join(&name);
        let kind = entry.file_type()?;
        if kind.is_dir() {
            collect(root, &path, files)?;
        } else if kind.is_file() {
            files.push(path);
        } else {
            bail!("{} is neither a file nor a folder", path.display());
        }
    }
    Ok(())
}

/// Reads a package's manifest and checks every entry. With `into`, the
/// files are also written there (a folder that must not exist yet).
pub fn open(bytes: &[u8], into: Option<&Path>) -> anyhow::Result<Manifest> {
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(bytes));
    let mut manifest = None;
    let mut names = BTreeSet::new();
    let mut styles = std::collections::BTreeMap::new();
    let mut total = 0u64;
    if let Some(into) = into {
        std::fs::create_dir(into).with_context(|| format!("creating {}", into.display()))?;
    }
    for entry in archive.entries().context("reading the package")? {
        let mut entry = entry.context("reading the package")?;
        if names.len() >= MAX_ENTRIES {
            bail!("the package has more than {MAX_ENTRIES} entries");
        }
        let path = entry.path()?.into_owned();
        if path.as_os_str().is_empty()
            || !path
                .components()
                .all(|part| matches!(part, Component::Normal(_)))
        {
            bail!(
                "the package holds a path outside itself: {}",
                path.display()
            );
        }
        let name = path.to_string_lossy().replace('\\', "/");
        match entry.header().entry_type() {
            tar::EntryType::Directory => continue,
            tar::EntryType::Regular => {}
            other => bail!("{name} is a {other:?}; packages hold only files and folders"),
        }
        total += entry.size();
        if total > MAX_SIZE {
            bail!("the package unpacks to more than {} MiB", MAX_SIZE >> 20);
        }
        let mut data = Vec::with_capacity(entry.size().min(MAX_SIZE) as usize);
        entry.by_ref().take(MAX_SIZE).read_to_end(&mut data)?;
        if name.ends_with(".css") || name.ends_with(".wasm") {
            styles.insert(name.clone(), data.clone());
        }
        if name == MANIFEST {
            manifest = Some(Manifest::parse(
                std::str::from_utf8(&data).context("the manifest is not UTF-8")?,
            )?);
        }
        if let Some(into) = into {
            let target = into.join(&path);
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(&target, &data)?;
        }
        if !names.insert(name.clone()) {
            bail!("{name} appears twice in the package");
        }
    }
    let manifest = manifest.ok_or_else(|| anyhow::anyhow!("the package has no {MANIFEST}"))?;
    for file in manifest.referenced_files() {
        if !names.contains(file) {
            bail!("{file} is named in {MANIFEST} but missing from the package");
        }
    }
    for theme in manifest.web.iter().flat_map(|web| &web.themes) {
        check_theme(&theme.css, &styles[&theme.css])?;
    }
    if let Some(server) = &manifest.server {
        let compiled = super::runtime::compile(&styles[&server.wasm])
            .with_context(|| format!("{} in {}", server.wasm, manifest.id))?;
        if server.every.is_some() && !compiled.ticks() {
            bail!("[server] every is set, but the server half does not export axion_on_tick");
        }
    }
    Ok(manifest)
}

/// Themes run in the app's own page, so they may only set custom
/// properties: nothing that loads or imports anything.
fn check_theme(name: &str, css: &[u8]) -> anyhow::Result<()> {
    let css = std::str::from_utf8(css)
        .with_context(|| format!("{name} is not UTF-8"))?
        .to_ascii_lowercase();
    for forbidden in [
        "url(",
        "@import",
        "@font-face",
        "image-set(",
        "expression(",
        "\\",
    ] {
        if css.contains(forbidden) {
            bail!("theme {name} uses {forbidden}; themes may only set colours and sizes");
        }
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A plugin source folder with a previewer page.
    pub(crate) fn source(dir: &Path, id: &str, version: &str) {
        std::fs::create_dir_all(dir.join("web")).unwrap();
        std::fs::write(
            dir.join(MANIFEST),
            format!(
                "id = \"{id}\"\nversion = \"{version}\"\napi = 1\nname = \"Test\"\n\
                 [web]\nentry = \"web/index.html\"\n[[web.previewers]]\nextensions = [\"md\"]\n"
            ),
        )
        .unwrap();
        std::fs::write(dir.join("web/index.html"), "<!doctype html><p>hi</p>").unwrap();
        std::fs::write(dir.join(".hidden"), "left out").unwrap();
    }

    #[test]
    fn packs_reproducibly_and_unpacks() {
        let temp = tempfile::tempdir().unwrap();
        source(&temp.path().join("src"), "demo", "1.0.0");
        let (manifest, bytes) = pack(&temp.path().join("src")).unwrap();
        assert_eq!(pack(&temp.path().join("src")).unwrap().1, bytes);
        assert_eq!(file_name(&manifest), "demo-1.0.0.tar.gz");
        let out = temp.path().join("out");
        assert_eq!(open(&bytes, Some(&out)).unwrap(), manifest);
        assert!(out.join("web/index.html").is_file());
        assert!(!out.join(".hidden").exists());
    }

    fn archive(entries: &[(&str, tar::EntryType, &[u8])]) -> Vec<u8> {
        let mut builder = tar::Builder::new(flate2::write::GzEncoder::new(
            Vec::new(),
            flate2::Compression::fast(),
        ));
        for (name, kind, data) in entries {
            let mut header = tar::Header::new_gnu();
            // `append_data` refuses `..`; write the name raw, as an attacker would.
            header.as_gnu_mut().unwrap().name[..name.len()].copy_from_slice(name.as_bytes());
            header.set_size(data.len() as u64);
            header.set_entry_type(*kind);
            if *kind == tar::EntryType::Symlink {
                header.set_link_name("/etc/passwd").unwrap();
            }
            header.set_cksum();
            builder.append(&header, *data).unwrap();
        }
        builder.into_inner().unwrap().finish().unwrap()
    }

    #[test]
    fn hostile_packages_are_refused() {
        let manifest = b"id = \"x\"\nversion = \"1.0.0\"\napi = 1\nname = \"X\"\n[web]\nentry = \"web/a.html\"\n";
        let regular = tar::EntryType::Regular;
        for (entries, error) in [
            (vec![("../evil", regular, &b"x"[..])], "outside"),
            (vec![("/etc/evil", regular, &b"x"[..])], "outside"),
            (
                vec![("web/link", tar::EntryType::Symlink, &b""[..])],
                "only files",
            ),
            (
                vec![(MANIFEST, regular, &manifest[..])],
                "missing from the package",
            ),
            (
                vec![("web/a.html", regular, &b""[..])],
                "no axion-plugin.toml",
            ),
        ] {
            let temp = tempfile::tempdir().unwrap();
            let message = open(&archive(&entries), Some(&temp.path().join("out")))
                .unwrap_err()
                .to_string();
            assert!(message.contains(error), "{message}");
            assert!(!temp.path().join("evil").exists());
        }
    }
}
