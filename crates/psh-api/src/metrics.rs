//! Prometheus metrics.
//!
//! The request log middleware records every request here by method, route
//! template, status and Proton code, so labels stay bounded and carry no IDs,
//! names or tokens. Requests that match no route are recorded under the route
//! `unmatched`. Instance-wide gauges come from the same counters as
//! `psh diagnose`, read at scrape time.
//!
//! [`metrics_router`] serves the text exposition format at `/metrics`. It is
//! meant for its own listener (`metrics.listen`), not the public API port:
//! the counters describe the whole instance.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::extract::State;
use axum::http::header::CONTENT_TYPE;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use psh_domain::services::diagnostics::DiagnosticsService;
use serde::Serialize;

use crate::state::ServerInfo;

/// Upper bounds of the latency histogram buckets, in seconds.
const BUCKETS: [f64; 12] = [
    0.001, 0.0025, 0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 10.0,
];

/// The route label for requests that matched no route.
pub const UNMATCHED: &str = "unmatched";

const CONTENT_TYPE_TEXT: &str = "text/plain; version=0.0.4; charset=utf-8";

/// Request metrics, cheap to clone and shared by all requests.
#[derive(Debug, Clone, Default)]
pub struct Metrics(Arc<Mutex<Registry>>);

#[derive(Debug, Default)]
struct Registry {
    requests: BTreeMap<RequestKey, u64>,
    latency: BTreeMap<String, Histogram>,
    request_bytes: BTreeMap<String, u64>,
    response_bytes: BTreeMap<String, u64>,
    faults: BTreeMap<&'static str, u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct RequestKey {
    method: String,
    route: String,
    status: u16,
    code: u32,
}

#[derive(Debug, Default)]
struct Histogram {
    buckets: [u64; BUCKETS.len()],
    count: u64,
    sum: f64,
}

/// Cumulative measurements from the in-process registry.
#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Traffic {
    pub requests: u64,
    pub server_errors: u64,
    pub duration_seconds: f64,
    pub request_bytes: u64,
    pub response_bytes: u64,
    pub routes: Vec<RouteTraffic>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RouteTraffic {
    pub route: String,
    pub requests: u64,
    pub server_errors: u64,
    /// Upper bound of the bucket containing p95, or null above the last bound.
    pub p95_seconds: Option<f64>,
}

/// One finished request, as the request log sees it.
#[derive(Debug)]
pub struct Observation<'a> {
    pub method: &'a str,
    /// The route template, or [`UNMATCHED`].
    pub route: &'a str,
    pub status: u16,
    /// The Proton response code, `0` when the response had none.
    pub code: u32,
    pub elapsed: Duration,
    /// `Content-Length` of the request, when it had one.
    pub request_bytes: Option<u64>,
    /// `Content-Length` of the response, when it had one.
    pub response_bytes: Option<u64>,
    /// The fault injected into this request, if any.
    pub fault: Option<&'static str>,
}

impl Metrics {
    pub fn record(&self, observation: &Observation<'_>) {
        let mut registry = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let key = RequestKey {
            method: observation.method.to_owned(),
            route: observation.route.to_owned(),
            status: observation.status,
            code: observation.code,
        };
        *registry.requests.entry(key).or_default() += 1;

        let seconds = observation.elapsed.as_secs_f64();
        let histogram = registry
            .latency
            .entry(observation.route.to_owned())
            .or_default();
        histogram.count += 1;
        histogram.sum += seconds;
        if let Some(i) = BUCKETS.iter().position(|bound| seconds <= *bound) {
            histogram.buckets[i] += 1;
        }

        if let Some(bytes) = observation.request_bytes.filter(|b| *b > 0) {
            *registry
                .request_bytes
                .entry(observation.route.to_owned())
                .or_default() += bytes;
        }
        if let Some(fault) = observation.fault {
            *registry.faults.entry(fault).or_default() += 1;
        }
        if let Some(bytes) = observation.response_bytes.filter(|b| *b > 0) {
            *registry
                .response_bytes
                .entry(observation.route.to_owned())
                .or_default() += bytes;
        }
    }

    pub fn snapshot(&self) -> Traffic {
        let registry = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let mut errors = BTreeMap::<&str, u64>::new();
        for (key, &count) in &registry.requests {
            if (500..600).contains(&key.status) {
                *errors.entry(&key.route).or_default() += count;
            }
        }
        let mut traffic = Traffic {
            server_errors: errors.values().sum(),
            request_bytes: registry.request_bytes.values().sum(),
            response_bytes: registry.response_bytes.values().sum(),
            ..Traffic::default()
        };
        for (route, histogram) in &registry.latency {
            traffic.requests += histogram.count;
            traffic.duration_seconds += histogram.sum;
            let threshold = histogram.count - histogram.count / 20;
            let mut cumulative = 0;
            let p95_seconds =
                BUCKETS
                    .into_iter()
                    .zip(histogram.buckets)
                    .find_map(|(bound, count)| {
                        cumulative += count;
                        (cumulative >= threshold).then_some(bound)
                    });
            traffic.routes.push(RouteTraffic {
                route: route.clone(),
                requests: histogram.count,
                server_errors: errors.get(route.as_str()).copied().unwrap_or(0),
                p95_seconds,
            });
        }
        traffic
            .routes
            .sort_by_key(|route| std::cmp::Reverse(route.requests));
        traffic
    }

    /// The request metrics in the Prometheus text format.
    pub fn render(&self) -> String {
        let registry = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let mut out = String::new();

        header(
            &mut out,
            "psh_http_requests_total",
            "counter",
            "Requests handled.",
        );
        for (key, count) in &registry.requests {
            let _ = writeln!(
                out,
                "psh_http_requests_total{{method=\"{}\",route=\"{}\",status=\"{}\",code=\"{}\"}} {count}",
                escape(&key.method),
                escape(&key.route),
                key.status,
                key.code,
            );
        }

        header(
            &mut out,
            "psh_http_request_duration_seconds",
            "histogram",
            "Time from receiving a request to returning its response head.",
        );
        for (route, histogram) in &registry.latency {
            let route = escape(route);
            let mut cumulative = 0;
            for (bound, count) in BUCKETS.iter().zip(histogram.buckets) {
                cumulative += count;
                let _ = writeln!(
                    out,
                    "psh_http_request_duration_seconds_bucket{{route=\"{route}\",le=\"{bound}\"}} {cumulative}"
                );
            }
            let _ = writeln!(
                out,
                "psh_http_request_duration_seconds_bucket{{route=\"{route}\",le=\"+Inf\"}} {}",
                histogram.count
            );
            let _ = writeln!(
                out,
                "psh_http_request_duration_seconds_sum{{route=\"{route}\"}} {}",
                histogram.sum
            );
            let _ = writeln!(
                out,
                "psh_http_request_duration_seconds_count{{route=\"{route}\"}} {}",
                histogram.count
            );
        }

        for (name, help, bytes) in [
            (
                "psh_http_request_bytes_total",
                "Request body bytes, from Content-Length.",
                &registry.request_bytes,
            ),
            (
                "psh_http_response_bytes_total",
                "Response body bytes, from Content-Length.",
                &registry.response_bytes,
            ),
        ] {
            header(&mut out, name, "counter", help);
            for (route, total) in bytes {
                let _ = writeln!(out, "{name}{{route=\"{}\"}} {total}", escape(route));
            }
        }
        if !registry.faults.is_empty() {
            header(
                &mut out,
                "psh_faults_injected_total",
                "counter",
                "Faults injected by the configured fault profile.",
            );
            for (fault, count) in &registry.faults {
                let _ = writeln!(
                    out,
                    "psh_faults_injected_total{{fault=\"{fault}\"}} {count}"
                );
            }
        }
        out
    }
}

fn header(out: &mut String, name: &str, kind: &str, help: &str) {
    let _ = writeln!(out, "# HELP {name} {help}");
    let _ = writeln!(out, "# TYPE {name} {kind}");
}

/// Escape a label value for the text format.
fn escape(value: &str) -> String {
    value
        .replace('\\', r"\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
}

#[derive(Debug, Clone)]
struct MetricsState {
    metrics: Metrics,
    diagnostics: Option<DiagnosticsService>,
    info: ServerInfo,
}

/// `/metrics` over `metrics`, plus instance gauges from `diagnostics`.
pub fn metrics_router(
    metrics: Metrics,
    diagnostics: Option<DiagnosticsService>,
    info: ServerInfo,
) -> Router {
    Router::new()
        .route("/metrics", get(scrape))
        .with_state(MetricsState {
            metrics,
            diagnostics,
            info,
        })
}

async fn scrape(State(state): State<MetricsState>) -> Response {
    let mut out = String::new();
    header(
        &mut out,
        "psh_build_info",
        "gauge",
        "The running server version.",
    );
    let _ = writeln!(
        out,
        "psh_build_info{{version=\"{}\"}} 1",
        escape(state.info.version)
    );
    out.push_str(&state.metrics.render());

    if let Some(diagnostics) = &state.diagnostics {
        header(
            &mut out,
            "psh_instance_scrape_ok",
            "gauge",
            "Whether the instance counters below could be read.",
        );
        match diagnostics.instance_stats().await {
            Ok(stats) => {
                let _ = writeln!(out, "psh_instance_scrape_ok 1");
                header(
                    &mut out,
                    "psh_database_schema_version",
                    "gauge",
                    "The newest applied migration.",
                );
                let _ = writeln!(out, "psh_database_schema_version {}", stats.schema_version);
                header(
                    &mut out,
                    "psh_instance_objects",
                    "gauge",
                    "Instance-wide counters, as psh diagnose reports them.",
                );
                for (name, value) in &stats.counters {
                    let _ = writeln!(
                        out,
                        "psh_instance_objects{{counter=\"{}\"}} {value}",
                        escape(name)
                    );
                }
            }
            Err(error) => {
                tracing::warn!(%error, "reading instance counters for /metrics failed");
                let _ = writeln!(out, "psh_instance_scrape_ok 0");
            }
        }
    }
    ([(CONTENT_TYPE, CONTENT_TYPE_TEXT)], out).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn observe(metrics: &Metrics, route: &str, status: u16, millis: u64) {
        metrics.record(&Observation {
            method: "GET",
            route,
            status,
            code: if status == 200 { 1000 } else { 2501 },
            elapsed: Duration::from_millis(millis),
            request_bytes: None,
            response_bytes: Some(10),
            fault: None,
        });
    }

    #[test]
    fn counts_requests_and_builds_cumulative_buckets() {
        let metrics = Metrics::default();
        observe(&metrics, "/core/v4/users", 200, 3);
        observe(&metrics, "/core/v4/users", 200, 30);
        observe(&metrics, "/core/v4/users", 422, 300);
        let text = metrics.render();

        assert!(text.contains(
            "psh_http_requests_total{method=\"GET\",route=\"/core/v4/users\",status=\"200\",code=\"1000\"} 2"
        ));
        assert!(text.contains(
            "psh_http_requests_total{method=\"GET\",route=\"/core/v4/users\",status=\"422\",code=\"2501\"} 1"
        ));
        assert!(text.contains(
            "psh_http_request_duration_seconds_bucket{route=\"/core/v4/users\",le=\"0.005\"} 1"
        ));
        assert!(text.contains(
            "psh_http_request_duration_seconds_bucket{route=\"/core/v4/users\",le=\"0.05\"} 2"
        ));
        assert!(text.contains(
            "psh_http_request_duration_seconds_bucket{route=\"/core/v4/users\",le=\"+Inf\"} 3"
        ));
        assert!(text.contains("psh_http_response_bytes_total{route=\"/core/v4/users\"} 30"));
        assert!(!text.contains("psh_http_request_bytes_total{"));
    }

    #[test]
    fn a_slow_request_lands_only_in_the_infinite_bucket() {
        let metrics = Metrics::default();
        observe(&metrics, UNMATCHED, 404, 20_000);
        let text = metrics.render();
        assert!(
            text.contains(
                "psh_http_request_duration_seconds_bucket{route=\"unmatched\",le=\"10\"} 0"
            )
        );
        assert!(text.contains(
            "psh_http_request_duration_seconds_bucket{route=\"unmatched\",le=\"+Inf\"} 1"
        ));
    }

    #[test]
    fn label_values_are_escaped() {
        assert_eq!(escape("a\"b\\c\nd"), "a\\\"b\\\\c\\nd");
    }
}
