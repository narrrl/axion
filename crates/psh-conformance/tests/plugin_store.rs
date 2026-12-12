//! The dashboard's plugin store: the operator adds a signed repository,
//! browses it, installs a plugin in the background while watching its
//! progress, and turns it off and removes it again. The web app's
//! `/web/plugins.json` follows every step, and the audit log records them.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::Path;
use std::time::Duration;

use psh_conformance::Instance;
use psh_server::config::Config;
use psh_server::plugins::{package, repository};
use psh_server::server;
use serde_json::{Value, json};

async fn send(
    addr: SocketAddr,
    method: &str,
    path: &str,
    token: Option<&str>,
    body: Option<&str>,
) -> (u16, String) {
    let mut request = format!(
        "{method} {path} HTTP/1.1\r\nHost: localhost\r\nSec-Fetch-Site: same-origin\r\nConnection: close\r\n"
    );
    if let Some(token) = token {
        request.push_str(&format!("Authorization: Bearer {token}\r\n"));
    }
    let body = body.unwrap_or_default();
    if !body.is_empty() {
        request.push_str("Content-Type: application/json\r\n");
    }
    request.push_str(&format!("Content-Length: {}\r\n\r\n{body}", body.len()));
    let response = tokio::task::spawn_blocking(move || {
        let mut stream = TcpStream::connect(addr).unwrap();
        stream.write_all(request.as_bytes()).unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
        response
    })
    .await
    .unwrap();
    let status = response[9..12].parse().unwrap();
    let body = response
        .split_once("\r\n\r\n")
        .map(|(_, body)| body.to_owned())
        .unwrap_or_default();
    (status, body)
}

/// A plugin source folder: a Markdown previewer with one user option.
fn plugin_source(dir: &Path, id: &str, version: &str) {
    std::fs::create_dir_all(dir.join("web")).unwrap();
    std::fs::write(
        dir.join("axion-plugin.toml"),
        format!(
            "id = \"{id}\"\nversion = \"{version}\"\napi = 1\nname = \"Store test\"\n\
             description = \"Shows notes\"\nlicense = \"MIT\"\n\
             [web]\nentry = \"web/index.html\"\n[[web.previewers]]\nextensions = [\"md\"]\n\
             [[web.options]]\nkey = \"wrap\"\nlabel = \"Wrap lines\"\ndefault = true\n"
        ),
    )
    .unwrap();
    std::fs::write(dir.join("web/index.html"), "<!doctype html><p>hi</p>").unwrap();
}

/// Packs `versions` of plugin `id` into a signed repository folder.
fn publish(root: &Path, repo: &Path, id: &str, versions: &[&str], secret: &str) {
    std::fs::create_dir_all(repo).unwrap();
    for version in versions {
        let source = root.join(format!("src-{id}-{version}"));
        plugin_source(&source, id, version);
        let (manifest, bytes) = package::pack(&source).unwrap();
        std::fs::write(repo.join(package::file_name(&manifest)), bytes).unwrap();
    }
    repository::sign(repo, secret).unwrap();
}

/// Polls an install job until it is done or failed.
async fn wait(addr: SocketAddr, token: &str, job: &str) -> Value {
    for _ in 0..200 {
        let (status, body) = send(
            addr,
            "GET",
            &format!("/admin/plugins/jobs/{job}"),
            Some(token),
            None,
        )
        .await;
        assert_eq!(status, 200, "{body}");
        let job: Value = serde_json::from_str(&body).unwrap();
        if job["phase"] == "done" || job["phase"] == "failed" {
            return job;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("install {job} did not finish");
}

async fn web_plugins(addr: SocketAddr) -> Vec<String> {
    let (status, body) = send(addr, "GET", "/web/plugins.json", None, None).await;
    assert_eq!(status, 200, "{body}");
    let value: Value = serde_json::from_str(&body).unwrap();
    value
        .as_array()
        .or_else(|| value["plugins"].as_array())
        .expect("a list of plugins")
        .iter()
        .map(|plugin| plugin["id"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn the_dashboard_store_installs_with_progress() {
    let mut config = Config::default();
    config.metrics.dashboard = true;
    // No network in tests: only the repository added below.
    config.plugins.official = false;
    let instance = Instance::start_with(config).await;
    let metrics = server::spawn_metrics(&instance.services, "127.0.0.1:0".parse().unwrap())
        .await
        .unwrap();
    let token = instance.services.issue_admin_token().unwrap();
    let token = token.as_str();
    let admin = metrics.addr;
    let api = instance.running.addr;

    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("repo");
    let (secret, public) = repository::generate_key().unwrap();
    publish(temp.path(), &repo, "notes", &["1.0.0"], &secret);
    let url = repository::normalize(repo.to_str().unwrap()).unwrap();

    // Every store route needs the operator token.
    assert_eq!(
        send(admin, "GET", "/admin/plugins", None, None).await.0,
        401
    );

    // A repository whose index does not verify with the key is refused.
    let (_, wrong) = repository::generate_key().unwrap();
    let body = json!({ "url": url, "key": wrong }).to_string();
    let (status, text) = send(
        admin,
        "POST",
        "/admin/plugins/repositories",
        Some(token),
        Some(&body),
    )
    .await;
    assert_eq!(status, 400, "{text}");
    assert!(text.contains("does not match"), "{text}");

    let body = json!({ "url": url, "key": public }).to_string();
    let (status, text) = send(
        admin,
        "POST",
        "/admin/plugins/repositories",
        Some(token),
        Some(&body),
    )
    .await;
    assert_eq!(status, 201, "{text}");
    let added: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(added["plugins"], 1);

    // The catalogue offers it, not yet installed.
    let (status, text) = send(admin, "GET", "/admin/plugins", Some(token), None).await;
    assert_eq!(status, 200, "{text}");
    let store: Value = serde_json::from_str(&text).unwrap();
    let notes = &store["plugins"][0];
    assert_eq!(notes["id"], "notes");
    assert_eq!(notes["available"], "1.0.0");
    assert!(notes["installed"].is_null());
    assert_eq!(notes["previews"], json!([".md"]));
    assert_eq!(store["repositories"][0]["url"], url.as_str());
    assert!(store["repositories"][0]["error"].is_null());

    // Consent must match what the package asks for.
    let (status, text) = send(
        admin,
        "POST",
        "/admin/plugins/install",
        Some(token),
        Some(r#"{"id":"notes","permissions":["kv"]}"#),
    )
    .await;
    assert_eq!(status, 400, "{text}");
    let (status, text) = send(
        admin,
        "POST",
        "/admin/plugins/install",
        Some(token),
        Some(r#"{"id":"missing","permissions":[]}"#),
    )
    .await;
    assert_eq!(status, 502, "{text}");
    assert!(text.contains("no repository offers missing"), "{text}");

    let (status, text) = send(
        admin,
        "POST",
        "/admin/plugins/install",
        Some(token),
        Some(r#"{"id":"notes","permissions":[]}"#),
    )
    .await;
    assert_eq!(status, 202, "{text}");
    let job: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(job["plugin"], "notes");
    assert_eq!(job["version"], "1.0.0");
    assert_eq!(job["update"], false);
    let job = wait(admin, token, job["id"].as_str().unwrap()).await;
    assert_eq!(job["phase"], "done", "{job}");
    assert_eq!(web_plugins(api).await, ["notes"]);
    let (_, body) = send(api, "GET", "/web/plugins.json", None, None).await;
    let listed: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(
        listed["plugins"][0]["options"],
        json!([{ "key": "wrap", "label": "Wrap lines", "default": true }])
    );

    // A newer version shows as an update; a tampered package fails at the
    // hash check and leaves the installed version alone.
    publish(temp.path(), &repo, "notes", &["1.0.0", "1.1.0"], &secret);
    let package = repo.join("notes-1.1.0.tar.gz");
    let mut bytes = std::fs::read(&package).unwrap();
    let last = bytes.len() - 1;
    bytes[last] ^= 0xff;
    std::fs::write(&package, bytes).unwrap();
    let (_, text) = send(admin, "GET", "/admin/plugins", Some(token), None).await;
    let store: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(store["plugins"][0]["installed"], "1.0.0");
    assert_eq!(store["plugins"][0]["updateAvailable"], true);
    let (status, text) = send(
        admin,
        "POST",
        "/admin/plugins/install",
        Some(token),
        Some(r#"{"id":"notes","permissions":[]}"#),
    )
    .await;
    assert_eq!(status, 202, "{text}");
    let job: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(job["update"], true);
    let job = wait(admin, token, job["id"].as_str().unwrap()).await;
    assert_eq!(job["phase"], "failed", "{job}");
    assert!(
        job["message"].as_str().unwrap().contains("SHA-256"),
        "{job}"
    );

    // A good package updates it.
    publish(temp.path(), &repo, "notes", &["1.0.0", "1.1.0"], &secret);
    let (_, text) = send(
        admin,
        "POST",
        "/admin/plugins/install",
        Some(token),
        Some(r#"{"id":"notes","permissions":[]}"#),
    )
    .await;
    let job: Value = serde_json::from_str(&text).unwrap();
    let job = wait(admin, token, job["id"].as_str().unwrap()).await;
    assert_eq!(job["phase"], "done", "{job}");
    assert_eq!(job["version"], "1.1.0");
    let (_, text) = send(admin, "GET", "/admin/plugins", Some(token), None).await;
    let store: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(store["plugins"][0]["installed"], "1.1.0");
    assert_eq!(store["plugins"][0]["updateAvailable"], false);

    // Off, the web app no longer offers it; removed, it is gone.
    let (status, text) = send(
        admin,
        "PUT",
        "/admin/plugins/notes/enabled",
        Some(token),
        Some(r#"{"enabled":false}"#),
    )
    .await;
    assert_eq!(status, 204, "{text}");
    assert!(web_plugins(api).await.is_empty());
    assert_eq!(
        send(admin, "DELETE", "/admin/plugins/notes", Some(token), None)
            .await
            .0,
        204
    );
    assert_eq!(
        send(admin, "DELETE", "/admin/plugins/notes", Some(token), None)
            .await
            .0,
        404
    );

    let path = format!(
        "/admin/plugins/repositories?url={}",
        url.replace('/', "%2F").replace(':', "%3A")
    );
    let (status, text) = send(admin, "DELETE", &path, Some(token), None).await;
    assert_eq!(status, 204, "{text}");
    let (_, text) = send(
        admin,
        "GET",
        "/admin/plugins/repositories",
        Some(token),
        None,
    )
    .await;
    assert_eq!(text, "[]");

    // Each change is in the audit log as the dashboard's.
    let (_, text) = send(admin, "GET", "/admin/audit?limit=50", Some(token), None).await;
    let audit: Value = serde_json::from_str(&text).unwrap();
    let actions: Vec<(&str, &str)> = audit["entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|entry| entry["actor"] == "dashboard")
        .map(|entry| {
            (
                entry["action"].as_str().unwrap(),
                entry["outcome"].as_str().unwrap(),
            )
        })
        .collect();
    for wanted in [
        ("plugin.repository.add", "failed"),
        ("plugin.repository.add", "ok"),
        ("plugin.install", "ok"),
        ("plugin.update", "failed"),
        ("plugin.update", "ok"),
        ("plugin.disable", "ok"),
        ("plugin.remove", "ok"),
        ("plugin.repository.remove", "ok"),
    ] {
        assert!(actions.contains(&wanted), "{wanted:?} in {actions:?}");
    }
}
