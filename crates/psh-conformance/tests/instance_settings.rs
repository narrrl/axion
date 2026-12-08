//! Runtime instance settings: the operator changes the name, announcement,
//! default quota and trash retention from the dashboard; `axion/v1/instance`
//! shows them to the web app, invites use the quota, and the retention job
//! empties old trash that the SDK then no longer lists.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::Duration;

use psh_conformance::Instance;
use psh_server::config::Config;
use psh_server::server;
use serde_json::Value;

const PASSWORD: &str = "correct horse battery staple";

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

#[tokio::test]
async fn dashboard_settings_reach_the_web_app_and_invites() {
    let mut config = Config::default();
    config.metrics.dashboard = true;
    config.instance.name = "Configured".into();
    let instance = Instance::start_with(config).await;
    let metrics = server::spawn_metrics(&instance.services, "127.0.0.1:0".parse().unwrap())
        .await
        .unwrap();
    let token = instance.services.issue_admin_token().unwrap();
    let api = instance.running.addr;

    // Without overrides, the configuration file decides.
    let (status, body) = send(api, "GET", "/axion/v1/instance", None, None).await;
    assert_eq!(status, 200, "{body}");
    let info: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(info["Name"], "Configured");
    assert!(info["Announcement"].is_null());
    assert!(info["TrashRetentionDays"].is_null());

    assert_eq!(
        send(metrics.addr, "PUT", "/admin/settings", None, Some("{}"))
            .await
            .0,
        401
    );
    let (status, body) = send(
        metrics.addr,
        "PUT",
        "/admin/settings",
        Some(&token),
        Some(r#"{"name":"x\ny"}"#),
    )
    .await;
    assert_eq!(status, 400, "{body}");
    let (status, body) = send(
        metrics.addr,
        "PUT",
        "/admin/settings",
        Some(&token),
        Some(
            r#"{"name":"Family drive","announcement":"Backups run tonight.","defaultQuota":2048,"trashRetentionDays":30}"#,
        ),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    let settings: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(settings["effective"]["name"], "Family drive");
    assert_eq!(settings["defaults"]["name"], "Configured");
    assert_eq!(settings["defaults"]["trashRetentionDays"], 0);

    let (_, body) = send(api, "GET", "/axion/v1/instance", None, None).await;
    let info: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(info["Name"], "Family drive");
    assert_eq!(info["Announcement"], "Backups run tonight.");
    assert_eq!(info["TrashRetentionDays"], 30);

    // An invite without a quota gets the new default.
    let (status, body) = send(
        metrics.addr,
        "POST",
        "/admin/invites",
        Some(&token),
        Some(r#"{"expiresInSeconds":3600}"#),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    let created: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(created["maxBytes"], 2048);

    let (_, body) = send(
        metrics.addr,
        "GET",
        "/admin/audit?limit=10",
        Some(&token),
        None,
    )
    .await;
    assert!(body.contains("settings.update"), "{body}");
    metrics.stop().await.unwrap();
}

#[tokio::test]
async fn trash_past_its_retention_is_deleted_for_good() {
    let instance = Instance::start().await;
    instance.create_user("alice", PASSWORD).await;
    let drive = instance.drive("alice", PASSWORD).await;
    let root = drive.get_my_files_folder().await.unwrap();
    let old = drive
        .upload_file(&root.uid, "old.txt", "text/plain", b"old")
        .await
        .unwrap();
    drive.trash_nodes(std::slice::from_ref(&old)).await.unwrap();
    let fresh = drive
        .upload_file(&root.uid, "fresh.txt", "text/plain", b"fresh")
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_secs(3)).await;
    // Trash times are whole seconds: a retention a second longer than the
    // fresh item has been trashed spares it but not the one from 3 s ago.
    let started = std::time::Instant::now();
    drive
        .trash_nodes(std::slice::from_ref(&fresh))
        .await
        .unwrap();
    let retention = Duration::from_secs(started.elapsed().as_secs() + 2);
    let purged = instance
        .services
        .trash
        .purge_older_than(retention, 100)
        .await
        .unwrap();
    assert_eq!(purged, 1);
    let left = drive.enumerate_trash_node_uids().await.unwrap();
    assert_eq!(left, vec![fresh]);
}
