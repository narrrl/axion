//! `x/v1/*` extensions and the health probe.

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use psh_wire::Ok;
use psh_wire::extensions::CapabilitiesResponse;
use serde::Serialize;

use crate::state::AppState;

/// Feature names a client can rely on, one per milestone of the API
/// surface (see docs/API_COVERAGE.md).
const FEATURES: &[&str] = &[
    "auth",
    "auth.totp",
    "core.keys",
    "drive.tree",
    "drive.events",
    "drive.files",
    "drive.trash",
    "drive.devices",
];

pub fn routes() -> Router<AppState> {
    Router::new().route("/x/v1/capabilities", get(capabilities))
}

/// Outside the app-version check: probes are not Proton clients.
pub fn health_routes() -> Router<AppState> {
    Router::new().route("/healthz", get(health))
}

async fn capabilities(State(state): State<AppState>) -> Json<Ok<CapabilitiesResponse>> {
    Json(Ok::new(CapabilitiesResponse {
        server: state.info.name,
        version: state.info.version,
        features: FEATURES.to_vec(),
    }))
}

#[derive(Serialize)]
struct HealthBody {
    #[serde(rename = "Status")]
    status: &'static str,
}

async fn health(State(state): State<AppState>) -> Response {
    let healthy = match &state.health {
        Some(health) => health.check().await,
        None => true,
    };
    let (status, body) = if healthy {
        (StatusCode::OK, "ok")
    } else {
        (StatusCode::SERVICE_UNAVAILABLE, "unavailable")
    };
    (status, Json(Ok::new(HealthBody { status: body }))).into_response()
}
