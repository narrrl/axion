//! Embeds the browser assets under `web/app` and `web/admin` as static
//! tables, so adding a file needs no route change.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

fn main() {
    let root = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("set by cargo"));
    let mut out = String::new();
    for (table, dir) in [("APP_ASSETS", "web/app"), ("ADMIN_ASSETS", "web/admin")] {
        let base = root.join(dir);
        println!("cargo:rerun-if-changed={}", base.display());
        let mut files = Vec::new();
        collect(&base, &mut files);
        files.sort();
        writeln!(out, "pub(crate) static {table}: &[(&str, &[u8])] = &[").unwrap();
        for file in files {
            println!("cargo:rerun-if-changed={}", file.display());
            let relative = file
                .strip_prefix(&base)
                .expect("collected below base")
                .to_str()
                .expect("asset paths are UTF-8")
                .replace('\\', "/");
            writeln!(
                out,
                "    ({relative:?}, include_bytes!({:?})),",
                file.to_str().expect("asset paths are UTF-8")
            )
            .unwrap();
        }
        writeln!(out, "];").unwrap();
    }
    let target =
        PathBuf::from(std::env::var_os("OUT_DIR").expect("set by cargo")).join("assets.rs");
    std::fs::write(target, out).expect("write asset table");
}

fn collect(dir: &Path, files: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            println!("cargo:rerun-if-changed={}", path.display());
            collect(&path, files);
        } else if !path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.starts_with('.'))
        {
            files.push(path);
        }
    }
}
