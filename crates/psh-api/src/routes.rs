//! Route table.

mod auth;
mod core;
mod devices;
mod drive;
mod ext;
mod files;
mod mail;
mod photos;
mod public_links;
mod public_writes;
mod sharing;
mod storage;
mod trash;

use axum::Router;
use axum::extract::{MatchedPath, Request};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};

use crate::error::ApiError;
use crate::extract::app_version;
use crate::faults::{FaultLayer, inject};
use crate::observe::log_requests;
use crate::state::AppState;

/// The whole API. Mount at the root of the base URL clients are given.
pub fn router(state: AppState) -> Router {
    let api = Router::new()
        .merge(auth::routes())
        .merge(core::routes())
        .merge(drive::routes())
        .merge(files::routes())
        .merge(photos::routes())
        .merge(sharing::routes())
        .merge(public_links::routes())
        .merge(public_writes::routes())
        .merge(trash::routes())
        .merge(devices::routes())
        .merge(ext::routes())
        .merge(mail::routes())
        .fallback(not_implemented)
        .method_not_allowed_fallback(not_implemented)
        .layer(middleware::from_fn_with_state(
            state.push.clone(),
            crate::push::wake_after_writes,
        ))
        .layer(middleware::from_fn(require_app_version))
        .layer(middleware::from_fn_with_state(
            FaultLayer {
                faults: state.faults.clone(),
                storage: false,
            },
            inject,
        ));
    let storage = storage::routes().layer(middleware::from_fn_with_state(
        FaultLayer {
            faults: state.faults.clone(),
            storage: true,
        },
        inject,
    ));

    Router::new()
        .merge(ext::health_routes())
        .merge(storage)
        .merge(api)
        .layer(middleware::from_fn_with_state(
            state.metrics.clone(),
            log_requests,
        ))
        .with_state(state)
}

async fn not_implemented() -> ApiError {
    ApiError::NotImplemented
}

/// Proton rejects requests without a well-formed `x-pm-appversion`; so do
/// we, so a misconfigured client fails here the way it would in production.
/// A path no route matches answers 404 whatever its headers, so scanners
/// probing for `/.env` and the like get a plain miss.
async fn require_app_version(request: Request, next: Next) -> Response {
    let routed = request.extensions().get::<MatchedPath>().is_some();
    if routed && app_version(request.headers()).is_none() {
        return ApiError::InvalidApp.into_response();
    }
    next.run(request).await
}

#[cfg(test)]
mod tests;
