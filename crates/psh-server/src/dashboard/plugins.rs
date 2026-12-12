//! The plugin store: browse repositories, install with progress, turn
//! plugins on and off, remove them, and manage repositories. Every route
//! needs the operator token; every change lands in the audit log as the
//! `dashboard` actor.

use axum::Json;
use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use psh_domain::time::{Clock, SystemClock};
use serde::{Deserialize, Serialize};

use super::{Dashboard, body};
use crate::plugins::StartError;
use crate::plugins::catalog::Catalog;
use crate::plugins::jobs::{Job, Phase};

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct StoreResponse {
    #[serde(flatten)]
    catalog: Catalog,
    /// Installs still running, so a reloaded page picks them up again.
    jobs: Vec<Job>,
}

pub(super) async fn catalog(State(state): State<Dashboard>) -> Response {
    match state.plugins.catalog().await {
        Ok(catalog) => Json(StoreResponse {
            catalog,
            jobs: state.plugins.jobs().running(),
        })
        .into_response(),
        Err(error) => internal(&error),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct InstallRequest {
    id: String,
    #[serde(default)]
    version: Option<String>,
    /// The permissions the operator was shown and accepted.
    #[serde(default)]
    permissions: Vec<String>,
}

pub(super) async fn install(
    State(state): State<Dashboard>,
    request: Result<Json<InstallRequest>, JsonRejection>,
) -> Response {
    let request = match body(request) {
        Ok(request) => request,
        Err(rejected) => return rejected.into_response(),
    };
    let admin = state.admin.clone();
    let started = state
        .plugins
        .start_install(
            &request.id,
            request.version.as_deref(),
            &request.permissions,
            SystemClock.now(),
            move |job: Job| async move {
                let action = if job.update {
                    "plugin.update"
                } else {
                    "plugin.install"
                };
                let outcome = match &job.phase {
                    Phase::Done { .. } => "ok",
                    _ => "failed",
                };
                let target = format!("{} {}", job.plugin, job.version);
                admin.record(action, Some(&target), outcome).await;
                tracing::info!(plugin = %job.plugin, version = %job.version, outcome, "dashboard plugin install finished");
            },
        )
        .await;
    match started {
        Ok(job) => (StatusCode::ACCEPTED, Json(job)).into_response(),
        Err(StartError::Busy) => (
            StatusCode::CONFLICT,
            "This plugin is already being installed.",
        )
            .into_response(),
        Err(StartError::Permissions(asked)) => (
            StatusCode::BAD_REQUEST,
            if asked.is_empty() {
                "This plugin asks for no permissions; accept none.".to_owned()
            } else {
                format!(
                    "Accept the permissions this plugin asks for: {}.",
                    asked.join(", ")
                )
            },
        )
            .into_response(),
        Err(StartError::Other(error)) => {
            (StatusCode::BAD_GATEWAY, format!("{error:#}")).into_response()
        }
    }
}

pub(super) async fn job(State(state): State<Dashboard>, Path(id): Path<String>) -> Response {
    match state.plugins.jobs().get(&id) {
        Some(job) => Json(job).into_response(),
        None => (StatusCode::NOT_FOUND, "No such install.").into_response(),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct EnabledRequest {
    enabled: bool,
}

pub(super) async fn set_enabled(
    State(state): State<Dashboard>,
    Path(id): Path<String>,
    request: Result<Json<EnabledRequest>, JsonRejection>,
) -> Response {
    let request = match body(request) {
        Ok(request) => request,
        Err(rejected) => return rejected.into_response(),
    };
    if let Some(missing) = not_installed(&state, &id).await {
        return missing;
    }
    let result = state.plugins.set_enabled(&id, request.enabled).await;
    let action = if request.enabled {
        "plugin.enable"
    } else {
        "plugin.disable"
    };
    audit(&state, action, &id, &result).await;
    match result {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(error) => internal(&error),
    }
}

pub(super) async fn set_config(
    State(state): State<Dashboard>,
    Path(id): Path<String>,
    request: Result<Json<serde_json::Map<String, serde_json::Value>>, JsonRejection>,
) -> Response {
    let config = match body(request) {
        Ok(config) => config,
        Err(rejected) => return rejected.into_response(),
    };
    if let Some(missing) = not_installed(&state, &id).await {
        return missing;
    }
    let result = state.plugins.set_config(&id, config).await;
    audit(&state, "plugin.config", &id, &result).await;
    match result {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(error) => (StatusCode::BAD_REQUEST, format!("{error:#}")).into_response(),
    }
}

pub(super) async fn remove(State(state): State<Dashboard>, Path(id): Path<String>) -> Response {
    if let Some(missing) = not_installed(&state, &id).await {
        return missing;
    }
    let result = state.plugins.remove(&id).await;
    audit(&state, "plugin.remove", &id, &result).await;
    match result {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(error) => internal(&error),
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct RepositoryRow {
    url: String,
    official: bool,
}

pub(super) async fn repositories(State(state): State<Dashboard>) -> Response {
    match state.plugins.repositories().await {
        Ok(sources) => Json(
            sources
                .into_iter()
                .map(|source| RepositoryRow {
                    url: source.url,
                    official: source.official,
                })
                .collect::<Vec<_>>(),
        )
        .into_response(),
        Err(error) => internal(&error),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RepositoryRequest {
    url: String,
    key: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct RepositoryAdded {
    url: String,
    plugins: usize,
}

pub(super) async fn add_repository(
    State(state): State<Dashboard>,
    request: Result<Json<RepositoryRequest>, JsonRejection>,
) -> Response {
    let request = match body(request) {
        Ok(request) => request,
        Err(rejected) => return rejected.into_response(),
    };
    let url = crate::plugins::repository::normalize(&request.url).unwrap_or(request.url.clone());
    let result = state
        .plugins
        .add_repository(&request.url, &request.key, SystemClock.now())
        .await;
    audit(&state, "plugin.repository.add", &url, &result).await;
    match result {
        Ok(index) => (
            StatusCode::CREATED,
            Json(RepositoryAdded {
                url,
                plugins: index.latest().len(),
            }),
        )
            .into_response(),
        // A wrong key, a bad URL or an unreachable index: the operator
        // fixes the input.
        Err(error) => (StatusCode::BAD_REQUEST, format!("{error:#}")).into_response(),
    }
}

#[derive(Deserialize)]
pub(super) struct RepositoryQuery {
    url: String,
}

pub(super) async fn remove_repository(
    State(state): State<Dashboard>,
    Query(query): Query<RepositoryQuery>,
) -> Response {
    let result = state.plugins.remove_repository(&query.url).await;
    audit(&state, "plugin.repository.remove", &query.url, &result).await;
    match result {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(error) => (StatusCode::BAD_REQUEST, format!("{error:#}")).into_response(),
    }
}

async fn not_installed(state: &Dashboard, id: &str) -> Option<Response> {
    match state.plugins.get(id).await {
        Ok(Some(_)) => None,
        Ok(None) => Some((StatusCode::NOT_FOUND, "No such plugin is installed.").into_response()),
        Err(error) => Some(internal(&error)),
    }
}

async fn audit<T>(state: &Dashboard, action: &str, target: &str, result: &anyhow::Result<T>) {
    let outcome = if result.is_ok() { "ok" } else { "failed" };
    state.admin.record(action, Some(target), outcome).await;
}

fn internal(error: &anyhow::Error) -> Response {
    tracing::error!(error = %format!("{error:#}"), "dashboard plugin action failed");
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        "The action failed; see the server log.",
    )
        .into_response()
}
