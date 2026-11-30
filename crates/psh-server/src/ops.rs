//! Fault control on the metrics listener: read and replace the fault profile
//! while the server runs, so an app can be driven through a bad network
//! without restarting the server under it.
//!
//! - `GET /faults` answers the profile in force, in the `[faults]` shape.
//! - `PUT /faults` replaces it. The body is a `[faults]` table as JSON; keys
//!   left out take their defaults, so `{"throttle": {"every": 3}}` turns on
//!   throttling and everything else off. A bad profile is a `400` and
//!   changes nothing.
//! - `DELETE /faults` turns every fault off.
//!
//! The routes exist only with `faults.runtime_control = true`. They have no
//! authentication of their own: the metrics listener must stay on a private
//! address.

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use psh_api::Faults;
use psh_api::faults::FaultProfile;

use crate::config::FaultsConfig;

pub fn fault_routes(faults: Faults) -> Router {
    Router::new()
        .route("/faults", get(current).put(replace).delete(clear))
        .with_state(faults)
}

async fn current(State(faults): State<Faults>) -> Json<FaultsConfig> {
    Json(FaultsConfig::from_profile(&faults.profile()))
}

async fn replace(
    State(faults): State<Faults>,
    body: Result<Json<FaultsConfig>, axum::extract::rejection::JsonRejection>,
) -> Response {
    let config = match body {
        Ok(Json(config)) => config,
        Err(rejection) => return (StatusCode::BAD_REQUEST, rejection.body_text()).into_response(),
    };
    match config.profile() {
        Ok(profile) => {
            apply(&faults, profile);
            Json(FaultsConfig::from_profile(&faults.profile())).into_response()
        }
        Err(error) => (StatusCode::BAD_REQUEST, format!("{error:#}")).into_response(),
    }
}

async fn clear(State(faults): State<Faults>) -> Json<FaultsConfig> {
    apply(&faults, FaultProfile::default());
    Json(FaultsConfig::from_profile(&faults.profile()))
}

fn apply(faults: &Faults, profile: FaultProfile) {
    if profile.is_active() {
        tracing::warn!(?profile, "fault profile replaced; fault injection is on");
    } else {
        tracing::info!("fault injection turned off");
    }
    faults.set(profile);
}
