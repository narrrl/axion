//! `x/v1/*` extensions and the health probe.

use axum::extract::rejection::QueryRejection;
use axum::extract::{DefaultBodyLimit, Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, put};
use axum::{Json, Router};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use bytes::Bytes;
use psh_domain::model::extensions::SearchIndex;
use psh_domain::services::search_indexes::{MAX_SEARCH_INDEX_SIZE, MAX_SEARCH_INDEXES};
use psh_wire::Ok;
use psh_wire::envelope::Empty;
use psh_wire::extensions::{
    AccountProfile, CapabilitiesResponse, DeleteSearchIndexQuery, PutSearchIndexRequest,
    PutSearchIndexResponse, SearchIndexInfo, SearchIndexResponse, SearchIndexesResponse,
};
use serde::Serialize;

use super::drive::{Reply, reply};
use crate::error::ApiError;
use crate::extract::{Authed, WireJson};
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
    "drive.photos",
    "drive.albums",
    "drive.sharing",
    "drive.public-links",
    "x.search-indexes",
    "x.account-profile",
];

/// Room for the largest index in base64 plus the JSON around it.
const SEARCH_INDEX_BODY_LIMIT: usize = MAX_SEARCH_INDEX_SIZE / 3 * 4 + 64 * 1024;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/x/v1/capabilities", get(capabilities))
        .route(
            "/x/v1/account/profile",
            put(update_profile).layer(DefaultBodyLimit::max(4096)),
        )
        .route("/x/v1/search-indexes", get(search_indexes))
        .route(
            "/x/v1/search-indexes/{name}",
            get(search_index)
                .put(put_search_index)
                .delete(delete_search_index)
                .layer(DefaultBodyLimit::max(SEARCH_INDEX_BODY_LIMIT)),
        )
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

async fn update_profile(
    State(state): State<AppState>,
    Authed(ctx): Authed,
    WireJson(body): WireJson<AccountProfile>,
) -> Reply<AccountProfile> {
    let display_name = state
        .accounts
        .set_display_name(&ctx, &body.display_name)
        .await?;
    reply(AccountProfile { display_name })
}

fn index_info(index: SearchIndex) -> SearchIndexInfo {
    SearchIndexInfo {
        name: index.name,
        revision: index.revision,
        size: index.size,
        modify_time: index.modify_time.0,
    }
}

async fn search_indexes(
    State(state): State<AppState>,
    Authed(ctx): Authed,
) -> Reply<SearchIndexesResponse> {
    let indexes = state.search_indexes.list(&ctx).await?;
    reply(SearchIndexesResponse {
        indexes: indexes.into_iter().map(index_info).collect(),
        max_size: MAX_SEARCH_INDEX_SIZE,
        max_count: MAX_SEARCH_INDEXES,
    })
}

async fn search_index(
    State(state): State<AppState>,
    Authed(ctx): Authed,
    Path(name): Path<String>,
) -> Reply<SearchIndexResponse> {
    let (index, data) = state.search_indexes.get(&ctx, &name).await?;
    reply(SearchIndexResponse {
        index: index_info(index),
        data: BASE64.encode(&data),
    })
}

async fn put_search_index(
    State(state): State<AppState>,
    Authed(ctx): Authed,
    Path(name): Path<String>,
    WireJson(body): WireJson<PutSearchIndexRequest>,
) -> Reply<PutSearchIndexResponse> {
    let data = BASE64
        .decode(body.data.as_bytes())
        .map_err(|_| ApiError::BadRequest("Data must be base64".into()))?;
    let index = state
        .search_indexes
        .put(&ctx, &name, body.revision, Bytes::from(data))
        .await?;
    reply(PutSearchIndexResponse {
        index: index_info(index),
    })
}

async fn delete_search_index(
    State(state): State<AppState>,
    Authed(ctx): Authed,
    Path(name): Path<String>,
    query: Result<Query<DeleteSearchIndexQuery>, QueryRejection>,
) -> Reply<Empty> {
    let Query(query) = query.map_err(|r| ApiError::BadRequest(r.body_text()))?;
    state
        .search_indexes
        .delete(&ctx, &name, query.revision)
        .await?;
    reply(Empty {})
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
