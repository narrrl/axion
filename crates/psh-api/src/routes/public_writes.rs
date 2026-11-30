//! `drive/unauth/*` writes: what a visitor of an editable public link may
//! change. Paths mirror the owner's (upstream `driveTypes.ts`,
//! `/drive/unauth/v2/volumes/{volumeID}/...`); the bodies are the same,
//! with the signer fields left null because visitors sign with node keys.

use axum::extract::{Path, State};
use axum::http::HeaderMap;
use axum::routing::{get, post, put};
use axum::{Json, Router};
use psh_domain::ids::{LinkId, RevisionId, VolumeId};
use psh_wire::Ok;
use psh_wire::drive::{
    CreateFolderRequest, CreateFolderResponse, LinkIdsRequest, LinkResponses, RenameRequest,
};
use psh_wire::envelope::Empty;
use psh_wire::files::{
    CommitRevisionRequest, CreateFileRequest, CreateFileResponse, CreateRevisionRequest,
    CreateRevisionResponse, RequestUploadRequest, RequestUploadResponse, VerificationResponse,
};

use super::drive::{Reply, created_folder, link_ids, new_folder, per_link, rename_model, reply};
use super::files::{
    created_file, created_revision, new_file, seal_model, upload_request, upload_response,
    verification_response,
};
use crate::error::ApiResult;
use crate::extract::{Visitor, WireJson};
use crate::state::AppState;

/// Routes other than `PUT`/`DELETE` on a revision, which share their path
/// with the visitor's revision read in [`super::public_links`].
pub fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/drive/unauth/v2/volumes/{volume}/folders",
            post(create_folder),
        )
        .route(
            "/drive/unauth/v2/volumes/{volume}/links/{link}/rename",
            put(rename),
        )
        .route("/drive/unauth/v2/volumes/{volume}/files", post(create_file))
        .route(
            "/drive/unauth/v2/volumes/{volume}/files/{link}/revisions",
            post(create_revision),
        )
        .route(
            "/drive/unauth/v2/volumes/{volume}/links/{link}/revisions/{revision}/verification",
            get(verification),
        )
        .route("/drive/unauth/blocks", post(request_upload))
        .route(
            "/drive/unauth/v2/volumes/{volume}/delete_multiple",
            post(delete_drafts),
        )
        .route(
            "/drive/unauth/v2/volumes/{volume}/remove-mine",
            post(remove_mine),
        )
}

async fn create_folder(
    State(state): State<AppState>,
    Visitor(visitor): Visitor,
    Path(volume): Path<String>,
    WireJson(body): WireJson<CreateFolderRequest>,
) -> Reply<CreateFolderResponse> {
    let id = state
        .public_links
        .create_folder(&visitor, &VolumeId::new(volume), new_folder(body))
        .await?;
    reply(created_folder(id))
}

async fn rename(
    State(state): State<AppState>,
    Visitor(visitor): Visitor,
    Path((volume, link)): Path<(String, String)>,
    WireJson(body): WireJson<RenameRequest>,
) -> Reply<Empty> {
    state
        .public_links
        .rename(
            &visitor,
            &VolumeId::new(volume),
            &LinkId::new(link),
            rename_model(body),
        )
        .await?;
    reply(Empty {})
}

async fn create_file(
    State(state): State<AppState>,
    Visitor(visitor): Visitor,
    Path(volume): Path<String>,
    WireJson(body): WireJson<CreateFileRequest>,
) -> Reply<CreateFileResponse> {
    let (link, revision) = state
        .public_links
        .create_file(&visitor, &VolumeId::new(volume), new_file(body))
        .await?;
    reply(created_file(link, revision))
}

async fn create_revision(
    State(state): State<AppState>,
    Visitor(visitor): Visitor,
    Path((volume, link)): Path<(String, String)>,
    WireJson(body): WireJson<CreateRevisionRequest>,
) -> Reply<CreateRevisionResponse> {
    let revision = state
        .public_links
        .create_revision(
            &visitor,
            &VolumeId::new(volume),
            &LinkId::new(link),
            &RevisionId::new(body.current_revision_id),
            body.client_uid.as_deref(),
            body.intended_upload_size,
        )
        .await?;
    reply(created_revision(revision))
}

async fn verification(
    State(state): State<AppState>,
    Visitor(visitor): Visitor,
    Path((volume, link, revision)): Path<(String, String, String)>,
) -> Reply<VerificationResponse> {
    let verification = state
        .public_links
        .verification(
            &visitor,
            &VolumeId::new(volume),
            &LinkId::new(link),
            &RevisionId::new(revision),
        )
        .await?;
    reply(verification_response(verification))
}

async fn request_upload(
    State(state): State<AppState>,
    Visitor(visitor): Visitor,
    headers: HeaderMap,
    WireJson(body): WireJson<RequestUploadRequest>,
) -> Reply<RequestUploadResponse> {
    let targets = state
        .public_links
        .prepare_blocks(&visitor, upload_request(body))
        .await?;
    reply(upload_response(&state, &headers, targets))
}

pub(super) async fn seal(
    State(state): State<AppState>,
    Visitor(visitor): Visitor,
    Path((volume, link, revision)): Path<(String, String, String)>,
    WireJson(body): WireJson<CommitRevisionRequest>,
) -> Reply<Empty> {
    state
        .public_links
        .seal(
            &visitor,
            &VolumeId::new(volume),
            &LinkId::new(link),
            &RevisionId::new(revision),
            seal_model(body)?,
        )
        .await?;
    reply(Empty {})
}

pub(super) async fn delete_revision(
    State(state): State<AppState>,
    Visitor(visitor): Visitor,
    Path((volume, link, revision)): Path<(String, String, String)>,
) -> Reply<Empty> {
    state
        .public_links
        .delete_revision(
            &visitor,
            &VolumeId::new(volume),
            &LinkId::new(link),
            &RevisionId::new(revision),
        )
        .await?;
    reply(Empty {})
}

async fn delete_drafts(
    State(state): State<AppState>,
    Visitor(visitor): Visitor,
    Path(volume): Path<String>,
    WireJson(body): WireJson<LinkIdsRequest>,
) -> ApiResult<Json<Ok<LinkResponses>>> {
    let outcomes = state
        .public_links
        .delete_drafts(&visitor, &VolumeId::new(volume), link_ids(body.link_ids))
        .await?;
    Result::Ok(Json(per_link(outcomes)))
}

async fn remove_mine(
    State(state): State<AppState>,
    Visitor(visitor): Visitor,
    Path(volume): Path<String>,
    WireJson(body): WireJson<LinkIdsRequest>,
) -> ApiResult<Json<Ok<LinkResponses>>> {
    let outcomes = state
        .public_links
        .remove_mine(&visitor, &VolumeId::new(volume), link_ids(body.link_ids))
        .await?;
    Result::Ok(Json(per_link(outcomes)))
}
