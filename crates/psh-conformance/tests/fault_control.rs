//! Switching faults while the server runs, through `/faults` on the metrics
//! listener, with an SDK client signed in across the changes.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};

use psh_conformance::Instance;
use psh_server::config::Config;
use psh_server::server;

const PASSWORD: &str = "correct horse battery staple";

/// One HTTP/1.1 request; answers the status code and the body.
async fn call(addr: SocketAddr, method: &str, path: &str, body: &str) -> (u16, String) {
    let request = format!(
        "{method} {path} HTTP/1.1\r\nHost: ops\r\nConnection: close\r\n\
         Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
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
        .map(|(_, b)| b.to_owned())
        .unwrap_or_default();
    (status, body)
}

#[tokio::test]
async fn faults_switch_on_and_off_while_an_app_is_signed_in() {
    let mut config = Config::default();
    config.metrics.fault_control = true;
    let instance = Instance::start_with(config).await;
    instance.create_user("alice", PASSWORD).await;
    let ops = server::spawn_metrics(&instance.services, "127.0.0.1:0".parse().unwrap())
        .await
        .unwrap();
    let drive = instance.drive("alice", PASSWORD).await;
    let root = drive.get_my_files_folder().await.unwrap();

    let (status, body) = call(ops.addr, "GET", "/faults", "").await;
    assert_eq!(status, 200, "{body}");
    assert!(body.contains("\"latency\":\"off\""), "{body}");

    // Keys left out take their defaults.
    let (status, body) = call(
        ops.addr,
        "PUT",
        "/faults",
        r#"{"unavailable": {"rate": 1.0}, "retry_after": "2s"}"#,
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert!(
        body.contains("\"unavailable\":{\"rate\":1.0,\"every\":0}"),
        "{body}"
    );
    assert!(body.contains("\"retry_after\":\"2s\""), "{body}");
    let error = drive
        .create_folder(&root.uid, "During", None)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("503"), "{error}");

    // A bad profile is refused and leaves the current one in force.
    let (status, body) = call(ops.addr, "PUT", "/faults", r#"{"throttle": {"rate": 2.0}}"#).await;
    assert_eq!(status, 400);
    assert!(body.contains("faults.throttle"), "{body}");
    let (status, body) = call(ops.addr, "PUT", "/faults", r#"{"stal": {}}"#).await;
    assert_eq!(status, 400, "{body}");
    assert!(instance.services.faults.is_active());

    let (status, _) = call(ops.addr, "DELETE", "/faults", "").await;
    assert_eq!(status, 200);
    assert!(!instance.services.faults.is_active());
    drive.create_folder(&root.uid, "After", None).await.unwrap();

    ops.stop().await.unwrap();
}

#[tokio::test]
async fn fault_control_is_off_unless_configured() {
    let instance = Instance::start().await;
    let ops = server::spawn_metrics(&instance.services, "127.0.0.1:0".parse().unwrap())
        .await
        .unwrap();
    let (status, _) = call(ops.addr, "PUT", "/faults", r#"{"throttle": {"every": 1}}"#).await;
    assert_eq!(status, 404);
    assert!(!instance.services.faults.is_active());
    // Never on the API port either.
    let (status, _) = call(instance.running.addr, "GET", "/faults", "").await;
    assert_ne!(status, 200);
    ops.stop().await.unwrap();
}
