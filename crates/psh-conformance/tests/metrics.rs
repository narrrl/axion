//! Prometheus metrics: SDK traffic shows up on the metrics listener by route
//! template, without names or IDs.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};

use proton_sdk::account::AccountClient;
use proton_sdk::api::ResponseCode;
use proton_sdk::error::ProtonError;
use psh_conformance::Instance;
use psh_server::config::Config;
use psh_server::server;
use serde_json::Value;

const PASSWORD: &str = "correct horse battery staple";

async fn fetch(addr: SocketAddr, host: &str, path: &str) -> String {
    let request = format!("GET {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n");
    tokio::task::spawn_blocking(move || {
        let mut stream = TcpStream::connect(addr).unwrap();
        stream.write_all(request.as_bytes()).unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
        response
    })
    .await
    .unwrap()
}

/// One request to the dashboard, as its page sends it: same origin, with
/// the operator token when given.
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

async fn scrape(addr: SocketAddr) -> String {
    fetch(addr, "metrics", "/metrics").await
}

#[tokio::test]
async fn sdk_traffic_is_counted_by_route() {
    let instance = Instance::start().await;
    instance.create_user("alice", PASSWORD).await;
    let metrics = server::spawn_metrics(&instance.services, "127.0.0.1:0".parse().unwrap())
        .await
        .unwrap();

    let drive = instance.drive("alice", PASSWORD).await;
    let root = drive.get_my_files_folder().await.unwrap();
    drive
        .create_folder(&root.uid, "Quarterly reports", None)
        .await
        .unwrap();

    let response = scrape(metrics.addr).await;
    assert!(response.starts_with("HTTP/1.1 200"), "{response}");
    assert!(response.contains("text/plain; version=0.0.4"));
    assert!(response.contains("psh_build_info{version=\""));
    assert!(response.contains(
        "psh_http_requests_total{method=\"POST\",route=\"/auth/v4\",status=\"200\",code=\"1000\"} 1"
    ));
    assert!(response.contains("route=\"/core/v4/users\""));
    assert!(
        response
            .contains("psh_http_request_duration_seconds_bucket{route=\"/auth/v4\",le=\"+Inf\"} 1")
    );
    assert!(response.contains("psh_instance_scrape_ok 1"));
    assert!(response.contains("psh_instance_objects{counter=\"users\"} 1"));

    // Labels are route templates: no account, folder or ID leaks.
    assert!(!response.contains("alice"));
    assert!(!response.contains("Quarterly"));
    assert!(!response.contains(&root.uid.to_string()));

    metrics.stop().await.unwrap();
}

#[tokio::test]
async fn the_api_port_does_not_serve_metrics() {
    let instance = Instance::start().await;
    let response = scrape(instance.running.addr).await;
    assert!(!response.starts_with("HTTP/1.1 200"), "{response}");
    assert!(!response.contains("psh_http_requests_total"));
}

#[tokio::test]
async fn dashboard_is_opt_in_and_counts_sdk_traffic_on_loopback() {
    let disabled = Instance::start().await;
    let metrics = server::spawn_metrics(&disabled.services, "127.0.0.1:0".parse().unwrap())
        .await
        .unwrap();
    assert!(
        fetch(metrics.addr, "localhost", "/admin/")
            .await
            .starts_with("HTTP/1.1 404")
    );
    metrics.stop().await.unwrap();

    let mut config = Config::default();
    config.metrics.dashboard = true;
    config.metrics.listen = Some("127.0.0.1:0".parse().unwrap());
    let instance = Instance::start_with(config).await;
    instance.create_user("test-operator-alice", PASSWORD).await;
    let drive = instance.drive("test-operator-alice", PASSWORD).await;
    let root = drive.get_my_files_folder().await.unwrap();
    let bind = server::spawn_metrics(&instance.services, "0.0.0.0:0".parse().unwrap()).await;
    assert_eq!(bind.unwrap_err().kind(), std::io::ErrorKind::InvalidInput);
    let metrics = server::spawn_metrics(&instance.services, "127.0.0.1:0".parse().unwrap())
        .await
        .unwrap();

    let page = fetch(metrics.addr, "127.0.0.1:9464", "/admin/").await;
    assert!(page.starts_with("HTTP/1.1 200"));
    assert!(page.contains("Drive administration"));
    assert!(
        fetch(metrics.addr, "example.test", "/admin/traffic")
            .await
            .starts_with("HTTP/1.1 403")
    );
    assert!(
        !fetch(instance.running.addr, "localhost", "/admin/")
            .await
            .starts_with("HTTP/1.1 200")
    );

    for path in ["/admin/traffic", "/admin/diagnostics"] {
        let response = fetch(metrics.addr, "localhost", path).await;
        assert!(response.starts_with("HTTP/1.1 200"));
        assert!(response.contains("cache-control: no-store"));
        assert!(!response.contains("test-operator-alice"));
        assert!(!response.contains(&root.uid.to_string()));
        let body: Value = serde_json::from_str(response.split_once("\r\n\r\n").unwrap().1).unwrap();
        if path.ends_with("traffic") {
            assert!(
                body["routes"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|route| { route["route"] == "/auth/v4" && route["requests"] == 1 })
            );
        } else {
            assert_eq!(body["counters"]["users"], 1);
            assert_eq!(body["counters"]["quota.limit_bytes"], 5i64 << 30);
        }
    }
    metrics.stop().await.unwrap();
}

#[tokio::test]
async fn changing_quota_updates_sdk_reads_and_upload_enforcement() {
    let instance = Instance::start().await;
    instance.create_user("alice", PASSWORD).await;
    let unlocked = instance.sign_in("alice", PASSWORD).await;
    let account = AccountClient::with_key_passphrases(&unlocked.session, unlocked.key_passphrases);
    let drive = instance.drive("alice", PASSWORD).await;
    let root = drive.get_my_files_folder().await.unwrap();
    let existing = drive
        .upload_file(&root.uid, "existing.txt", "text/plain", b"existing")
        .await
        .unwrap();
    let before = account.quota().await.unwrap();
    assert!(before.used_space > 0);

    instance.services.admin.set_quota("alice", 0).await.unwrap();
    let quota = account.quota().await.unwrap();
    assert_eq!(quota.max_space, 0);
    assert_eq!(quota.used_space, before.used_space);
    assert_eq!(drive.download_file(&existing).await.unwrap(), b"existing");
    let error = drive
        .upload_file(&root.uid, "new.txt", "text/plain", b"more")
        .await
        .unwrap_err();
    assert!(
        matches!(error, ProtonError::Api(error) if error.code == ResponseCode::InsufficientQuota)
    );

    instance
        .services
        .admin
        .set_quota("alice", 1 << 20)
        .await
        .unwrap();
    drive
        .upload_file(&root.uid, "new.txt", "text/plain", b"more")
        .await
        .unwrap();
}

#[tokio::test]
async fn dashboard_account_actions_need_the_operator_token() {
    let mut config = Config::default();
    config.metrics.dashboard = true;
    let instance = Instance::start_with(config).await;
    instance.create_user("alice", PASSWORD).await;
    let metrics = server::spawn_metrics(&instance.services, "127.0.0.1:0".parse().unwrap())
        .await
        .unwrap();
    let addr = metrics.addr;

    // Off until a token is issued.
    let (status, _) = send(addr, "GET", "/admin/accounts", Some("guess"), None).await;
    assert_eq!(status, 403);
    let token = instance.services.issue_admin_token().unwrap();
    assert_eq!(
        send(addr, "GET", "/admin/accounts", None, None).await.0,
        401
    );
    assert_eq!(
        send(addr, "GET", "/admin/accounts", Some("guess"), None)
            .await
            .0,
        401
    );
    // Another site's page cannot drive it, token or not.
    let foreign = format!(
        "POST /admin/accounts/alice/sign-out HTTP/1.1\r\nHost: localhost\r\nSec-Fetch-Site: cross-site\r\nAuthorization: Bearer {token}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
    );
    let response = tokio::task::spawn_blocking(move || {
        let mut stream = TcpStream::connect(addr).unwrap();
        stream.write_all(foreign.as_bytes()).unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
        response
    })
    .await
    .unwrap();
    assert!(response.starts_with("HTTP/1.1 403"), "{response}");

    let (status, body) = send(addr, "GET", "/admin/accounts", Some(&token), None).await;
    assert_eq!(status, 200);
    let rows: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(rows[0]["username"], "alice");
    assert_eq!(rows[0]["maxBytes"], 5i64 << 30);
    assert_eq!(rows[0]["disabled"], false);

    // Quota: the SDK reads the new limit.
    let unlocked = instance.sign_in("alice", PASSWORD).await;
    let account = AccountClient::with_key_passphrases(&unlocked.session, unlocked.key_passphrases);
    let (status, _) = send(
        addr,
        "PUT",
        "/admin/accounts/alice/quota",
        Some(&token),
        Some(r#"{"maxBytes":1048576}"#),
    )
    .await;
    assert_eq!(status, 204);
    assert_eq!(account.quota().await.unwrap().max_space, 1 << 20);
    let (status, _) = send(
        addr,
        "PUT",
        "/admin/accounts/alice/quota",
        Some(&token),
        Some(r#"{"maxBytes":-1}"#),
    )
    .await;
    assert_eq!(status, 400);
    let (status, _) = send(
        addr,
        "PUT",
        "/admin/accounts/nobody/quota",
        Some(&token),
        Some(r#"{"maxBytes":1}"#),
    )
    .await;
    assert_eq!(status, 404);

    // Sign-out ends the SDK session.
    let (status, body) = send(
        addr,
        "POST",
        "/admin/accounts/alice/sign-out",
        Some(&token),
        None,
    )
    .await;
    assert_eq!(status, 200);
    assert!(serde_json::from_str::<Value>(&body).unwrap()["sessions"].as_u64() >= Some(1));
    assert!(account.quota().await.is_err());

    // Disabled accounts cannot sign in until enabled again.
    let disable = |disabled: bool| {
        send(
            addr,
            "PUT",
            "/admin/accounts/alice/disabled",
            Some(&token),
            Some(if disabled {
                r#"{"disabled":true}"#
            } else {
                r#"{"disabled":false}"#
            }),
        )
    };
    assert_eq!(disable(true).await.0, 204);
    assert!(
        proton_sdk::login::begin(instance.client_config(), "alice", PASSWORD, None)
            .await
            .is_err()
    );
    assert_eq!(disable(false).await.0, 204);
    instance.sign_in("alice", PASSWORD).await;

    // A new token replaces the old one.
    let replaced = instance.services.issue_admin_token().unwrap();
    assert_eq!(
        send(addr, "GET", "/admin/accounts", Some(&token), None)
            .await
            .0,
        401
    );
    assert_eq!(
        send(addr, "GET", "/admin/accounts", Some(&replaced), None)
            .await
            .0,
        200
    );
    metrics.stop().await.unwrap();
}
