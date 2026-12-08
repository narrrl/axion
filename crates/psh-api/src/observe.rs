//! Request IDs and the request log.
//!
//! Each request gets an `x-request-id` (kept if the client sent a sane one)
//! and one log line on completion with method, route template, status,
//! Proton code, latency, session UID and app version. Matched paths are
//! logged as route templates (`/core/v4/addresses/{id}`), unmatched ones with
//! ID-like segments redacted, so IDs, tokens and bodies stay out of logs.
//!
//! hyper drops a request's future when its client disconnects, so a request
//! the client gave up on never reaches the end of [`log_requests`]. A guard
//! logs and counts it anyway, with status 499 ("client closed request").
//!
//! With trace export on ([`export_traces`]), the request span also becomes
//! an OpenTelemetry server span named `METHOD /route/{template}`, continuing
//! a W3C `traceparent` from the client or a proxy, with HTTP semantic
//! convention attributes. The same rule holds there: route templates and
//! session UIDs, never IDs, names or tokens.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Instant;

use axum::extract::{MatchedPath, Request, State};
use axum::http::HeaderValue;
use axum::http::header::CONTENT_LENGTH;
use axum::middleware::Next;
use axum::response::Response;
use psh_wire::Code;
use tracing::Instrument;
use tracing::field::Empty;
use tracing_opentelemetry::OpenTelemetrySpanExt;

use crate::extract::{APP_VERSION_HEADER, header};
use crate::faults::Injected;
use crate::metrics::{Metrics, Observation, UNMATCHED};

pub const REQUEST_ID_HEADER: &str = "x-request-id";

/// Status recorded for a request whose client went away before the answer.
pub const CLIENT_CLOSED: u16 = 499;

static EXPORT_TRACES: AtomicBool = AtomicBool::new(false);

/// Turn the OpenTelemetry attributes of request spans on. The server calls
/// it once it has installed a trace exporter; without one, the extra work
/// would be thrown away.
pub fn export_traces(on: bool) {
    EXPORT_TRACES.store(on, Ordering::Relaxed);
}

fn exporting() -> bool {
    EXPORT_TRACES.load(Ordering::Relaxed)
}

/// Reads `traceparent` and `tracestate` for the global propagator.
struct Headers<'a>(&'a axum::http::HeaderMap);

impl opentelemetry::propagation::Extractor for Headers<'_> {
    fn get(&self, key: &str) -> Option<&str> {
        self.0.get(key)?.to_str().ok()
    }

    fn keys(&self) -> Vec<&str> {
        self.0.keys().map(|k| k.as_str()).collect()
    }
}

/// Final attributes of a request's server span.
fn finish_span(span: &tracing::Span, status: u16, code: i64, session: &str, fault: &str) {
    if !exporting() {
        return;
    }
    span.set_attribute("http.response.status_code", i64::from(status));
    if code != 0 {
        span.set_attribute("proton.code", code);
    }
    if session != "-" {
        span.set_attribute("proton.session", session.to_owned());
    }
    if fault != "-" {
        span.set_attribute("psh.fault", fault.to_owned());
    }
    // Server spans are errors on 5xx only; 4xx is the client's doing.
    if status >= 500 {
        span.set_status(opentelemetry::trace::Status::error(format!(
            "HTTP {status}"
        )));
    }
}

/// Logs and counts a request dropped before it finished.
struct Unfinished<'a> {
    metrics: &'a Metrics,
    method: &'a str,
    route: Option<&'a str>,
    started: Instant,
    request_bytes: Option<u64>,
    span: tracing::Span,
    done: bool,
}

impl Drop for Unfinished<'_> {
    fn drop(&mut self) {
        if self.done {
            return;
        }
        let elapsed = self.started.elapsed();
        let route = self.route.unwrap_or(UNMATCHED);
        self.metrics.record(&Observation {
            method: self.method,
            route,
            status: CLIENT_CLOSED,
            code: 0,
            elapsed,
            request_bytes: self.request_bytes,
            response_bytes: None,
            fault: None,
        });
        let latency_ms = (elapsed.as_secs_f64() * 1000.0 * 100.0).round() / 100.0;
        let method = self.method;
        finish_span(&self.span, CLIENT_CLOSED, 0, "-", "-");
        self.span.in_scope(|| {
            tracing::info!(%method, %route, status = CLIENT_CLOSED, latency_ms, "client closed the request")
        });
    }
}

/// Filled in by the session extractor so the log line can name the session.
#[derive(Debug, Clone, Default)]
pub struct SessionSlot(pub Arc<OnceLock<String>>);

pub async fn log_requests(
    State(metrics): State<Metrics>,
    mut request: Request,
    next: Next,
) -> Response {
    let started = Instant::now();
    let method = request.method().clone();
    let route = request
        .extensions()
        .get::<MatchedPath>()
        .map(|p| p.as_str().to_owned());
    let path = redact(request.uri().path());
    let request_id = header(request.headers(), REQUEST_ID_HEADER)
        .filter(|v| v.len() <= 64 && v.bytes().all(|b| b.is_ascii_graphic()))
        .map(str::to_owned)
        .unwrap_or_else(|| hex::encode(psh_domain::ids::random_bytes(8)));
    let app = header(request.headers(), APP_VERSION_HEADER)
        .unwrap_or("-")
        .to_owned();
    let request_bytes = content_length(request.headers());
    let slot = SessionSlot::default();
    request.extensions_mut().insert(slot.clone());

    let span = tracing::info_span!(
        "request",
        id = %request_id,
        otel.name = Empty,
        otel.kind = Empty
    );
    if exporting() {
        // Recorded only when exporting, so plain logs keep their shape.
        let name = format!("{method} {}", route.as_deref().unwrap_or(UNMATCHED));
        span.record("otel.name", name.as_str());
        span.record("otel.kind", "server");
        let parent = opentelemetry::global::get_text_map_propagator(|propagator| {
            propagator.extract(&Headers(request.headers()))
        });
        // Without a usable `traceparent` this is an empty context, and the
        // span starts a trace of its own.
        let _ = span.set_parent(parent);
        span.set_attribute("http.request.method", method.as_str().to_owned());
        if let Some(route) = &route {
            span.set_attribute("http.route", route.clone());
        }
        if app != "-" {
            span.set_attribute("proton.app_version", app.clone());
        }
    }
    let mut unfinished = Unfinished {
        metrics: &metrics,
        method: method.as_str(),
        route: route.as_deref(),
        started,
        request_bytes,
        span: span.clone(),
        done: false,
    };
    let mut response = next.run(request).instrument(span.clone()).await;
    unfinished.done = true;
    drop(unfinished);

    let status = response.status().as_u16();
    // Error responses tag their Proton code; a success without one is 1000.
    let code = match response.extensions().get::<Code>() {
        Some(code) => code.0,
        None if response.status().is_success() => Code::SUCCESS.0,
        None => 0,
    };
    let fault = response
        .extensions()
        .get::<Injected>()
        .map(|i| i.0.as_str());
    let elapsed = started.elapsed();
    metrics.record(&Observation {
        method: method.as_str(),
        route: route.as_deref().unwrap_or(UNMATCHED),
        status,
        code,
        elapsed,
        request_bytes,
        response_bytes: content_length(response.headers()),
        fault,
    });
    let fault = fault.unwrap_or("-");
    let session = slot.0.get().map_or("-", String::as_str);
    let latency_ms = (elapsed.as_secs_f64() * 1000.0 * 100.0).round() / 100.0;
    finish_span(&span, status, code.into(), session, fault);
    span.in_scope(|| match &route {
        Some(route) => tracing::info!(
            %method, %route, status, code, latency_ms, %session, %app, %fault, "handled"
        ),
        // A miss under a Proton API prefix is a client calling something
        // this server lacks; anything else is noise, mostly scanners.
        None if api_shaped(&path) => tracing::warn!(
            %method, %path, status, latency_ms, %app, "unimplemented endpoint"
        ),
        None => tracing::debug!(%method, status, latency_ms, "no such path"),
    });

    if let Ok(value) = HeaderValue::from_str(&request_id) {
        response.headers_mut().insert(REQUEST_ID_HEADER, value);
    }
    response
}

fn content_length(headers: &axum::http::HeaderMap) -> Option<u64> {
    headers.get(CONTENT_LENGTH)?.to_str().ok()?.parse().ok()
}

/// Whether `path` starts with a prefix the Proton apps call.
fn api_shaped(path: &str) -> bool {
    const PREFIXES: &[&str] = &[
        "auth",
        "core",
        "drive",
        "photos",
        "mail",
        "contacts",
        "calendar",
        "payments",
        "account",
        "data",
        "feature",
        "keys",
        "settings",
        "addresses",
        "storage",
        "tests",
        "x",
        "axion",
    ];
    let first = path.trim_start_matches('/').split('/').next().unwrap_or("");
    PREFIXES.contains(&first)
}

/// Replace path segments that look like IDs or tokens with `{id}`.
fn redact(path: &str) -> String {
    path.split('/')
        .map(|segment| {
            let id_like = segment.len() > 20
                || segment.contains('=')
                || (segment.len() >= 8 && segment.bytes().any(|b| b.is_ascii_digit()));
            if id_like { "{id}" } else { segment }
        })
        .collect::<Vec<_>>()
        .join("/")
}

#[cfg(test)]
mod tests {
    use super::{api_shaped, redact};

    #[test]
    fn only_api_prefixes_count_as_unimplemented() {
        assert!(api_shaped("/drive/v2/volumes/{id}/nope"));
        assert!(api_shaped("/core/v4/whatever"));
        assert!(api_shaped("/x/v1/nope"));
        assert!(api_shaped("/axion/v1/nope"));
        assert!(!api_shaped("/.env"));
        assert!(!api_shaped("/wp/wp-login.php"));
        assert!(!api_shaped("/"));
    }

    #[test]
    fn redacts_ids_but_keeps_route_words() {
        assert_eq!(
            redact("/drive/v2/volumes/AbC-dEf_123456789012345678==/links"),
            "/drive/v2/volumes/{id}/links"
        );
        assert_eq!(
            redact("/drive/urls/a1b2c3d4e5/info"),
            "/drive/urls/{id}/info"
        );
        assert_eq!(redact("/core/v4/users"), "/core/v4/users");
    }
}
