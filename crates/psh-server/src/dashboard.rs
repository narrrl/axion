//! Read-only operator data and assets on the loopback metrics listener.

use std::{net::IpAddr, time::Instant};

use axum::extract::{Request, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use psh_api::{Faults, Metrics, metrics::Traffic};
use psh_domain::services::diagnostics::DiagnosticsService;
use psh_domain::time::{Clock, SystemClock};
use serde::Serialize;

#[derive(Clone)]
struct Dashboard {
    metrics: Metrics,
    diagnostics: DiagnosticsService,
    faults: Faults,
    started: Instant,
}

pub(crate) fn routes(
    metrics: Metrics,
    diagnostics: DiagnosticsService,
    faults: Faults,
    started: Instant,
) -> Router {
    Router::new()
        .route(
            "/admin/",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
                    include_str!("../web/admin.html"),
                )
            }),
        )
        .route(
            "/admin/style.css",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/css; charset=utf-8")],
                    include_str!("../web/admin.css"),
                )
            }),
        )
        .route(
            "/admin/app.js",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
                    include_str!("../web/admin.js"),
                )
            }),
        )
        .route(
            "/admin/drive.svg",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "image/svg+xml")],
                    include_str!("../web/drive.svg"),
                )
            }),
        )
        .route("/admin/traffic", get(traffic))
        .route("/admin/diagnostics", get(diagnostics_snapshot))
        .layer(middleware::from_fn(local_dashboard))
        .with_state(Dashboard {
            metrics,
            diagnostics,
            faults,
            started,
        })
}

// Reject DNS rebinding to loopback. The listener also refuses non-loopback binds.
async fn local_dashboard(request: Request, next: Next) -> Response {
    let host = request
        .headers()
        .get(header::HOST)
        .and_then(|host| host.to_str().ok());
    let host = request
        .uri()
        .authority()
        .cloned()
        .or_else(|| host.and_then(|host| host.parse::<axum::http::uri::Authority>().ok()));
    let local = host.is_some_and(|authority| {
        let host = authority.host();
        host.eq_ignore_ascii_case("localhost")
            || host
                .trim_matches(['[', ']'])
                .parse::<IpAddr>()
                .is_ok_and(|ip| ip.is_loopback())
    });
    let other_origin = request
        .headers()
        .get("sec-fetch-site")
        .is_some_and(|site| site != "same-origin" && site != "none");
    if !local || other_origin {
        return StatusCode::FORBIDDEN.into_response();
    }
    let mut response = next.run(request).await;
    response.headers_mut().extend([
        (header::CACHE_CONTROL, HeaderValue::from_static("no-store")),
        (
            header::X_CONTENT_TYPE_OPTIONS,
            HeaderValue::from_static("nosniff"),
        ),
        (
            header::REFERRER_POLICY,
            HeaderValue::from_static("no-referrer"),
        ),
        (
            header::CONTENT_SECURITY_POLICY,
            HeaderValue::from_static(concat!(
                "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self'; ",
                "connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'",
            )),
        ),
    ]);
    response
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct TrafficResponse {
    version: &'static str,
    uptime_seconds: f64,
    faults_active: bool,
    #[serde(flatten)]
    traffic: Traffic,
}

async fn traffic(State(state): State<Dashboard>) -> Json<TrafficResponse> {
    Json(TrafficResponse {
        version: env!("CARGO_PKG_VERSION"),
        uptime_seconds: state.started.elapsed().as_secs_f64(),
        faults_active: state.faults.is_active(),
        traffic: state.metrics.snapshot(),
    })
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct DiagnosticsResponse {
    version: &'static str,
    sampled_at: i64,
    database: String,
    schema_version: i64,
    counters: std::collections::BTreeMap<String, i64>,
}

async fn diagnostics_snapshot(State(state): State<Dashboard>) -> Response {
    match state.diagnostics.instance_stats().await {
        Ok(stats) => Json(DiagnosticsResponse {
            version: env!("CARGO_PKG_VERSION"),
            sampled_at: SystemClock.now().0,
            database: stats.database,
            schema_version: stats.schema_version,
            counters: stats.counters,
        })
        .into_response(),
        Err(_) => (
            StatusCode::SERVICE_UNAVAILABLE,
            "Database counters are unavailable.",
        )
            .into_response(),
    }
}
