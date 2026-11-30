//! OpenTelemetry trace export: an app signs in and lists its files while a
//! stand-in collector receives the spans over OTLP/HTTP.
//!
//! The trace layer is global, so this binary holds one test.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::extract::State;
use axum::routing::post;
use bytes::Bytes;
use opentelemetry_proto::tonic::collector::trace::v1::ExportTraceServiceRequest;
use opentelemetry_proto::tonic::common::v1::any_value::Value;
use opentelemetry_proto::tonic::trace::v1::{Span, span::SpanKind};
use prost::Message;
use psh_conformance::Instance;
use psh_server::config::TelemetryConfig;
use psh_server::telemetry::Telemetry;
use tracing_subscriber::prelude::*;

const PASSWORD: &str = "correct horse battery staple";
const TRACE_ID: &str = "4bf92f3577b34da6a3ce929d0e0e4736";
const PARENT_ID: &str = "00f067aa0ba902b7";

type Received = Arc<Mutex<Vec<Span>>>;

async fn collect(State(received): State<Received>, body: Bytes) -> &'static str {
    let request = ExportTraceServiceRequest::decode(body).expect("OTLP protobuf");
    for resource in request.resource_spans {
        for scope in resource.scope_spans {
            received.lock().unwrap().extend(scope.spans);
        }
    }
    ""
}

fn attribute(span: &Span, key: &str) -> Option<String> {
    let value = span.attributes.iter().find(|kv| kv.key == key)?;
    Some(match value.value.as_ref()?.value.as_ref()? {
        Value::StringValue(s) => s.clone(),
        Value::IntValue(i) => i.to_string(),
        other => format!("{other:?}"),
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn requests_become_server_spans_that_continue_the_callers_trace() {
    let received = Received::default();
    let collector = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let collector_addr = collector.local_addr().unwrap();
    let app = Router::new()
        .route("/v1/traces", post(collect))
        .with_state(received.clone());
    tokio::spawn(async move { axum::serve(collector, app).await.unwrap() });

    let telemetry = Telemetry::new(&TelemetryConfig {
        otlp_endpoint: Some(format!("http://{collector_addr}")),
        ..TelemetryConfig::default()
    })
    .unwrap()
    .expect("an endpoint builds an exporter");
    tracing_subscriber::registry()
        .with(telemetry.layer())
        .init();

    let instance = Instance::start().await;
    instance.create_user("alice", PASSWORD).await;
    let drive = instance.drive("alice", PASSWORD).await;
    let root = drive.get_my_files_folder().await.unwrap();
    drive
        .create_folder(&root.uid, "Secret plans", None)
        .await
        .unwrap();

    // A proxy in front of the server started a trace; the request joins it.
    let addr = instance.running.addr;
    tokio::task::spawn_blocking(move || {
        let mut stream = TcpStream::connect(addr).unwrap();
        write!(
            stream,
            "GET /core/v4/users HTTP/1.1\r\nHost: psh\r\nConnection: close\r\n\
             traceparent: 00-{TRACE_ID}-{PARENT_ID}-01\r\n\r\n"
        )
        .unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
    })
    .await
    .unwrap();

    tokio::task::spawn_blocking(move || telemetry.shutdown())
        .await
        .unwrap();

    let spans = received.lock().unwrap().clone();
    let names: Vec<&str> = spans.iter().map(|s| s.name.as_str()).collect();
    for expected in [
        "POST /auth/v4/info",
        "POST /auth/v4",
        "GET /core/v4/users",
        "POST /drive/v2/volumes/{volume}/folders",
    ] {
        assert!(names.contains(&expected), "no {expected} in {names:?}");
    }
    let sign_in = spans
        .iter()
        .find(|s| s.name == "POST /auth/v4/info")
        .unwrap();
    assert_eq!(sign_in.kind, SpanKind::Server as i32);
    assert_eq!(
        attribute(sign_in, "http.request.method").as_deref(),
        Some("POST")
    );
    assert_eq!(
        attribute(sign_in, "http.route").as_deref(),
        Some("/auth/v4/info")
    );
    assert_eq!(
        attribute(sign_in, "http.response.status_code").as_deref(),
        Some("200")
    );
    // The request ID ties a span to its log line.
    assert!(attribute(sign_in, "id").is_some());
    assert!(attribute(sign_in, "thread.name").is_none());

    // The proxied request continues the caller's trace. It names no app
    // version, so it is refused: a client error, not a server one.
    let proxied = spans
        .iter()
        .find(|s| hex(&s.trace_id) == TRACE_ID)
        .expect("a span in the caller's trace");
    assert_eq!(hex(&proxied.parent_span_id), PARENT_ID);
    assert_eq!(proxied.name, "GET /core/v4/users");
    assert_eq!(
        attribute(proxied, "http.response.status_code").as_deref(),
        Some("400")
    );
    assert_ne!(proxied.status.as_ref().map(|s| s.code), Some(2));

    // Nothing a user typed reaches the collector.
    let everything = format!("{spans:?}");
    for secret in ["alice", "Secret plans", PASSWORD] {
        assert!(!everything.contains(secret), "{secret} was exported");
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
