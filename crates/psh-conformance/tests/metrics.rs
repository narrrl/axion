//! Prometheus metrics: SDK traffic shows up on the metrics listener by route
//! template, without names or IDs.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};

use psh_conformance::Instance;
use psh_server::server;

const PASSWORD: &str = "correct horse battery staple";

/// `GET /metrics` over plain HTTP/1.1.
async fn scrape(addr: SocketAddr) -> String {
    tokio::task::spawn_blocking(move || {
        let mut stream = TcpStream::connect(addr).unwrap();
        stream
            .write_all(b"GET /metrics HTTP/1.1\r\nHost: metrics\r\nConnection: close\r\n\r\n")
            .unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
        response
    })
    .await
    .unwrap()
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
