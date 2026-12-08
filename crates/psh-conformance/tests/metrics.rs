//! Prometheus metrics: SDK traffic shows up on the metrics listener by route
//! template, without names or IDs.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};

use proton_sdk::account::AccountClient;
use proton_sdk::api::ResponseCode;
use proton_sdk::error::ProtonError;
use proton_sdk::http::post_unauthenticated;
use psh_conformance::Instance;
use psh_server::config::Config;
use psh_server::server;
use serde_json::{Value, json};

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

/// Scanners probe for `/.env` and the like without Proton headers; they get
/// a plain 404, not the 400 a real route gives a request without an app
/// version.
#[tokio::test]
async fn unknown_paths_answer_404_without_an_app_version() {
    let instance = Instance::start().await;
    let host = instance.running.addr.to_string();
    let probe = fetch(instance.running.addr, &host, "/.env").await;
    assert!(probe.starts_with("HTTP/1.1 404"), "{probe}");
    let route = fetch(instance.running.addr, &host, "/core/v4/users").await;
    assert!(route.starts_with("HTTP/1.1 400"), "{route}");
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
    assert!(page.contains("Axion administration"));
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
    // The root sends people to the page, which asks for the token; an
    // unknown path is not mistaken for a gated one.
    let root = fetch(addr, "127.0.0.1:9464", "/").await;
    assert!(root.starts_with("HTTP/1.1 303"), "{root}");
    assert!(root.contains("location: /admin/"), "{root}");
    assert_eq!(send(addr, "GET", "/nowhere", None, None).await.0, 404);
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

async fn dashboard_instance() -> (Instance, server::Running, String) {
    let mut config = Config::default();
    config.metrics.dashboard = true;
    let instance = Instance::start_with(config).await;
    let metrics = server::spawn_metrics(&instance.services, "127.0.0.1:0".parse().unwrap())
        .await
        .unwrap();
    let token = instance.services.issue_admin_token().unwrap();
    (instance, metrics, token)
}

async fn audit_actions(addr: SocketAddr, token: &str) -> Vec<(String, String, String)> {
    let (status, body) = send(addr, "GET", "/admin/audit?limit=50", Some(token), None).await;
    assert_eq!(status, 200);
    let page: Value = serde_json::from_str(&body).unwrap();
    page["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| {
            (
                entry["actor"].as_str().unwrap().to_owned(),
                entry["action"].as_str().unwrap().to_owned(),
                entry["outcome"].as_str().unwrap().to_owned(),
            )
        })
        .collect()
}

#[tokio::test]
async fn dashboard_ends_one_sdk_session_and_deletes_accounts_with_confirmation() {
    let (instance, metrics, token) = dashboard_instance().await;
    let addr = metrics.addr;
    instance.create_user("alice", PASSWORD).await;
    let unlocked = instance.sign_in("alice", PASSWORD).await;
    let account = AccountClient::with_key_passphrases(&unlocked.session, unlocked.key_passphrases);
    account.quota().await.unwrap();

    // The SDK's session is listed with its app version, and can be ended
    // on its own.
    let (status, body) = send(addr, "GET", "/admin/accounts/alice", Some(&token), None).await;
    assert_eq!(status, 200, "{body}");
    let detail: Value = serde_json::from_str(&body).unwrap();
    assert!(detail["email"].as_str().unwrap().starts_with("alice@"));
    let sessions = detail["sessions"].as_array().unwrap();
    assert_eq!(sessions.len(), 1);
    let uid = sessions[0]["uid"].as_str().unwrap().to_owned();
    assert!(!sessions[0]["appVersion"].as_str().unwrap().is_empty());
    assert_eq!(
        send(
            addr,
            "DELETE",
            "/admin/accounts/alice/sessions/nope",
            Some(&token),
            None
        )
        .await
        .0,
        404
    );
    let path = format!("/admin/accounts/alice/sessions/{uid}");
    assert_eq!(send(addr, "DELETE", &path, Some(&token), None).await.0, 204);
    assert!(account.quota().await.is_err());

    // Deleting needs the username typed again.
    let (status, _) = send(
        addr,
        "DELETE",
        "/admin/accounts/alice",
        Some(&token),
        Some(r#"{"confirm":"bob"}"#),
    )
    .await;
    assert_eq!(status, 400);
    let (status, _) = send(
        addr,
        "DELETE",
        "/admin/accounts/alice",
        Some(&token),
        Some(r#"{"confirm":"alice"}"#),
    )
    .await;
    assert_eq!(status, 204);
    assert!(
        proton_sdk::login::begin(instance.client_config(), "alice", PASSWORD, None)
            .await
            .is_err()
    );
    assert_eq!(
        send(addr, "GET", "/admin/accounts/alice", Some(&token), None)
            .await
            .0,
        404
    );

    // Both changes are in the audit log, newest first, next to the CLI's.
    let actions = audit_actions(addr, &token).await;
    let dashboard = |action: &str, outcome: &str| {
        (
            "dashboard".to_owned(),
            action.to_owned(),
            outcome.to_owned(),
        )
    };
    assert_eq!(actions[0], dashboard("account.delete", "ok"));
    assert_eq!(actions[1], dashboard("account.session.revoke", "ok"));
    assert_eq!(actions[2], dashboard("account.session.revoke", "not found"));
    let (status, csv) = send(addr, "GET", "/admin/audit.csv", Some(&token), None).await;
    assert_eq!(status, 200);
    assert!(
        csv.starts_with("id,time,actor,action,target,outcome\n"),
        "{csv}"
    );
    assert!(
        csv.contains(r#""dashboard","account.delete","alice","ok""#),
        "{csv}"
    );
    metrics.stop().await.unwrap();
}

#[tokio::test]
async fn dashboard_invites_open_sign_up_until_revoked() {
    let (instance, metrics, token) = dashboard_instance().await;
    let addr = metrics.addr;
    let (status, body) = send(
        addr,
        "POST",
        "/admin/invites",
        Some(&token),
        Some(r#"{"maxBytes":1073741824,"expiresInSeconds":3600}"#),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    let created: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(created["emailed"], false);
    let url = created["url"].as_str().unwrap();
    let (_, link_token) = url.split_once("/signup#").unwrap();

    // The link's token opens sign-up through the API.
    let config = instance.client_config();
    let offer: Value = post_unauthenticated(
        &config,
        "axion/v1/signup/check",
        &json!({"Token": link_token}),
    )
    .await
    .unwrap();
    assert_eq!(offer["MaxSpace"], 1_i64 << 30);

    let (_, body) = send(addr, "GET", "/admin/invites", Some(&token), None).await;
    let invites: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(invites[0]["state"], "open");
    // The listing never repeats the link.
    assert!(!body.contains(link_token));

    // Email needs [smtp]; long invites are refused.
    let (status, _) = send(
        addr,
        "POST",
        "/admin/invites",
        Some(&token),
        Some(r#"{"expiresInSeconds":3600,"email":"bob@example.test"}"#),
    )
    .await;
    assert_eq!(status, 400);
    let (status, _) = send(
        addr,
        "POST",
        "/admin/invites",
        Some(&token),
        Some(r#"{"expiresInSeconds":99999999}"#),
    )
    .await;
    assert_eq!(status, 400);

    let id = created["id"].as_str().unwrap();
    let path = format!(
        "/admin/invites/{}",
        id.replace('/', "%2F")
            .replace('+', "%2B")
            .replace('=', "%3D")
    );
    assert_eq!(send(addr, "DELETE", &path, Some(&token), None).await.0, 204);
    assert!(
        post_unauthenticated::<_, Value>(
            &config,
            "axion/v1/signup/check",
            &json!({"Token": link_token})
        )
        .await
        .is_err()
    );
    let actions = audit_actions(addr, &token).await;
    assert_eq!(actions[0].1, "invite.revoke");
    assert_eq!(actions[1].1, "invite.create");
    metrics.stop().await.unwrap();
}

#[tokio::test]
async fn dashboard_health_reports_the_store_and_jobs() {
    let (_instance, metrics, token) = dashboard_instance().await;
    // The purge and sweep jobs run once at startup; wait for the sweep.
    let mut health = Value::Null;
    for _ in 0..50 {
        let (status, body) = send(metrics.addr, "GET", "/admin/health", Some(&token), None).await;
        assert_eq!(status, 200, "{body}");
        health = serde_json::from_str(&body).unwrap();
        if health["jobs"]["block_sweep"].is_object() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert_eq!(health["mount"], "local");
    assert_eq!(health["database"]["ok"], true);
    assert!(health["smtp"].is_null());
    assert!(
        health["jobs"]["block_sweep"]["runs"].as_u64() >= Some(1),
        "{health}"
    );
    let (status, config) = send(metrics.addr, "GET", "/admin/config", Some(&token), None).await;
    assert_eq!(status, 200);
    assert!(config.contains("MetricsConfig"), "{config}");
    // Monitoring stays open on loopback; configuration does not.
    assert_eq!(
        send(metrics.addr, "GET", "/admin/config", None, None)
            .await
            .0,
        401
    );
    metrics.stop().await.unwrap();
}

#[tokio::test]
async fn the_public_dashboard_needs_the_token_for_everything() {
    let mut config = Config::default();
    config.metrics.dashboard_public = true;
    let instance = Instance::start_with(config).await;
    let addr = instance.running.addr;
    let token = instance.services.issue_admin_token().unwrap();
    let page = fetch(addr, "drive.example.test", "/admin/").await;
    assert!(page.starts_with("HTTP/1.1 200"), "{page}");
    for path in [
        "/admin/traffic",
        "/admin/diagnostics",
        "/admin/accounts",
        "/admin/health",
    ] {
        assert_eq!(send(addr, "GET", path, None, None).await.0, 401, "{path}");
        assert_eq!(
            send(addr, "GET", path, Some(&token), None).await.0,
            200,
            "{path}"
        );
    }
    let (_, body) = send(addr, "GET", "/admin/health", Some(&token), None).await;
    assert_eq!(
        serde_json::from_str::<Value>(&body).unwrap()["mount"],
        "public"
    );
    // Not served when the option is off.
    let other = Instance::start().await;
    assert!(
        !fetch(other.running.addr, "localhost", "/admin/")
            .await
            .starts_with("HTTP/1.1 200")
    );
}
