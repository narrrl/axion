//! `drive/*` for files: drafts, revisions, block upload preparation,
//! thumbnails and folder sizes. Payloads go through `storage`.

use axum::extract::rejection::QueryRejection;
use axum::extract::{Multipart, Path, Query, State};
use axum::http::HeaderMap;
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use bytes::Bytes;
use psh_domain::ids::{AddressId, BlockId, LinkId, RevisionId, VolumeId};
use psh_domain::model::drive as model;
use psh_domain::services::files::{
    BlockPage, BlockRequest, MAX_BLOCK_PAGE_SIZE, RevisionView, SmallBlock, SmallUpload,
    StorageGrant, ThumbnailRequest, UploadRequest, UploadTargets, Verification,
};
use psh_wire::Ok;
use psh_wire::drive::{LinkIdsRequest, LinkResponses};
use psh_wire::envelope::Empty;
use psh_wire::files::{
    ActiveRevision, Block, CommitRevisionRequest, CopyRequest, CopyResponse, CreateFileRequest,
    CreateFileResponse, CreateRevisionRequest, CreateRevisionResponse, CreatedFile,
    CreatedRevision, File, FolderSizeResponse, RequestUploadRequest, RequestUploadResponse,
    Revision, RevisionQuery, RevisionResponse, RevisionThumbnail, RevisionThumbnailError,
    RevisionThumbnailsRequest, RevisionThumbnailsResponse, RevisionsResponse, SmallContentMetadata,
    SmallFileMetadata, SmallRevisionMetadata, SmallUploadResponse, Thumbnail, ThumbnailBlock,
    ThumbnailError, ThumbnailsRequest, ThumbnailsResponse, UploadLink, VerificationResponse,
};

use super::drive::{Reply, link_ids, per_link, reply};
use super::storage::block_url;
use crate::error::{ApiError, ApiResult};
use crate::extract::{Authed, WireJson};
use crate::state::AppState;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/drive/v2/volumes/{volume}/files", post(create_file))
        .route("/drive/v2/volumes/{volume}/files/small", post(small_file))
        .route(
            "/drive/v2/volumes/{volume}/files/{link}/revisions/small",
            post(small_revision),
        )
        .route(
            "/drive/v2/volumes/{volume}/files/{link}/revisions",
            get(revisions).post(create_revision),
        )
        .route(
            "/drive/v2/volumes/{volume}/files/{link}/revisions/{revision}",
            get(revision).put(commit_revision).delete(delete_revision),
        )
        .route(
            "/drive/v2/volumes/{volume}/files/{link}/revisions/{revision}/restore",
            post(restore_revision),
        )
        .route(
            "/drive/v2/volumes/{volume}/links/{link}/revisions/{revision}/verification",
            get(verification),
        )
        .route("/drive/blocks", post(request_upload))
        .route(
            "/drive/v2/volumes/{volume}/delete_multiple",
            post(delete_drafts),
        )
        .route("/drive/volumes/{volume}/links/{link}/copy", post(copy))
        .route("/drive/volumes/{volume}/thumbnails", post(thumbnails))
        .route(
            "/drive/volumes/{volume}/revisions/thumbnails",
            post(revision_thumbnails),
        )
        .route(
            "/drive/volumes/{volume}/folders/{link}/calculate-descendents-size",
            get(folder_size),
        )
}

// ---- Small uploads --------------------------------------------------------

/// The parts of a small upload: JSON metadata and payloads.
struct SmallParts<M> {
    metadata: M,
    block: Option<Bytes>,
    thumbnails: Vec<(u8, Bytes)>,
}

async fn small_parts<M: serde::de::DeserializeOwned>(
    mut multipart: Multipart,
) -> ApiResult<SmallParts<M>> {
    let bad = |e: axum::extract::multipart::MultipartError| ApiError::BadRequest(e.body_text());
    let mut metadata = None;
    let mut block = None;
    let mut thumbnails = Vec::new();
    while let Some(field) = multipart.next_field().await.map_err(bad)? {
        let name = field.name().unwrap_or_default().to_owned();
        let data = field.bytes().await.map_err(bad)?;
        if name == "Metadata" {
            metadata = Some(
                serde_json::from_slice(&data)
                    .map_err(|e| ApiError::BadRequest(format!("Metadata: {e}")))?,
            );
        } else if name == "ContentBlock" {
            block = Some(data);
        } else if let Some(kind) = name.strip_prefix("ThumbnailBlockType_") {
            let kind = kind
                .parse()
                .map_err(|_| ApiError::BadRequest(format!("unknown part {name}")))?;
            thumbnails.push((kind, data));
        } else {
            return Err(ApiError::BadRequest(format!("unknown part {name}")));
        }
    }
    let metadata = metadata.ok_or_else(|| ApiError::BadRequest("missing Metadata part".into()))?;
    Result::Ok(SmallParts {
        metadata,
        block,
        thumbnails,
    })
}

fn small_upload(
    content: SmallContentMetadata,
    block: Option<Bytes>,
    thumbnails: Vec<(u8, Bytes)>,
) -> ApiResult<SmallUpload> {
    let block = match block {
        None => None,
        Some(data) => Some(SmallBlock {
            data,
            enc_signature: content.content_block_enc_signature.ok_or_else(|| {
                ApiError::BadRequest("ContentBlockEncSignature is required with a block".into())
            })?,
            verifier_token: content.content_block_verification_token.ok_or_else(|| {
                ApiError::BadRequest(
                    "ContentBlockVerificationToken is required with a block".into(),
                )
            })?,
        }),
    };
    Result::Ok(SmallUpload {
        manifest_signature: content.manifest_signature,
        signature_email: content.signature_email,
        xattr: content.xattr,
        block,
        thumbnails,
        photo: super::photos::photo_attributes(content.photo)?,
    })
}

async fn small_file(
    State(state): State<AppState>,
    Authed(ctx): Authed,
    Path(volume): Path<String>,
    multipart: Multipart,
) -> Reply<SmallUploadResponse> {
    let parts: SmallParts<SmallFileMetadata> = small_parts(multipart).await?;
    let meta = parts.metadata;
    let file = model::NewFile {
        visitor_session: None,
        parent_id: LinkId::new(meta.parent_link_id),
        name: meta.name,
        name_hash: meta.name_hash,
        node_key: meta.node_key,
        node_passphrase: meta.node_passphrase,
        node_passphrase_signature: meta.node_passphrase_signature,
        signature_email: meta.content.signature_email.clone(),
        media_type: meta.mime_type,
        content_key_packet: meta.content_key_packet,
        content_key_packet_signature: meta.content_key_packet_signature,
        client_uid: None,
        intended_size: None,
    };
    let upload = small_upload(meta.content, parts.block, parts.thumbnails)?;
    let (link, revision) = state
        .files
        .small_file(&ctx, &VolumeId::new(volume), file, upload)
        .await?;
    reply(SmallUploadResponse {
        link_id: link.into_string(),
        revision_id: revision.into_string(),
    })
}

async fn small_revision(
    State(state): State<AppState>,
    Authed(ctx): Authed,
    Path((volume, link)): Path<(String, String)>,
    multipart: Multipart,
) -> Reply<SmallUploadResponse> {
    let parts: SmallParts<SmallRevisionMetadata> = small_parts(multipart).await?;
    let current = RevisionId::new(parts.metadata.current_revision_id);
    let upload = small_upload(parts.metadata.content, parts.block, parts.thumbnails)?;
    let link = LinkId::new(link);
    let revision = state
        .files
        .small_revision(&ctx, &VolumeId::new(volume), &link, &current, upload)
        .await?;
    reply(SmallUploadResponse {
        link_id: link.into_string(),
        revision_id: revision.into_string(),
    })
}

// ---- Mapping --------------------------------------------------------------

fn thumbnail_wire(thumbnail: model::Thumbnail) -> Thumbnail {
    Thumbnail {
        thumbnail_id: thumbnail.id.into_string(),
        kind: thumbnail.kind,
        hash: thumbnail.hash,
        size: thumbnail.size,
    }
}

pub(super) fn file_wire(file: model::FileProperties) -> File {
    File {
        media_type: file.media_type,
        total_encrypted_size: file.total_encrypted_size,
        content_key_packet: file.content_key_packet,
        content_key_packet_signature: file.content_key_packet_signature,
        active_revision: file.active_revision.map(|revision| ActiveRevision {
            revision_id: revision.id.into_string(),
            create_time: revision.created_at.0,
            state: revision.state as u8,
            encrypted_size: revision.size,
            checksum_verified: false,
            manifest_signature: revision.manifest_signature,
            signature_email: revision.signature_email,
            xattr: revision.xattr,
            thumbnails: revision
                .thumbnails
                .into_iter()
                .map(thumbnail_wire)
                .collect(),
        }),
    }
}

fn revision_wire(revision: model::Revision, blocks: Vec<Block>) -> Revision {
    Revision {
        id: revision.id.into_string(),
        state: revision.state as u8,
        create_time: revision.created_at.0,
        size: revision.size,
        manifest_signature: revision.manifest_signature,
        signature_email: revision.signature_email,
        xattr: revision.xattr,
        thumbnails: revision
            .thumbnails
            .into_iter()
            .filter(|t| t.stored)
            .map(thumbnail_wire)
            .collect(),
        blocks,
    }
}

// ---- Drafts ---------------------------------------------------------------

async fn create_file(
    State(state): State<AppState>,
    Authed(ctx): Authed,
    Path(volume): Path<String>,
    WireJson(body): WireJson<CreateFileRequest>,
) -> Reply<CreateFileResponse> {
    let (link, revision) = state
        .files
        .create_file(&ctx, &VolumeId::new(volume), new_file(body))
        .await?;
    reply(created_file(link, revision))
}

pub(super) fn new_file(body: CreateFileRequest) -> model::NewFile {
    model::NewFile {
        parent_id: LinkId::new(body.parent_link_id),
        name: body.name,
        name_hash: body.hash,
        node_key: body.node_key,
        node_passphrase: body.node_passphrase,
        node_passphrase_signature: body.node_passphrase_signature,
        signature_email: body.signature_address.unwrap_or_default(),
        media_type: body.mime_type,
        content_key_packet: body.content_key_packet,
        content_key_packet_signature: body.content_key_packet_signature,
        client_uid: body.client_uid,
        intended_size: body.intended_upload_size,
        visitor_session: None,
    }
}

pub(super) fn created_file(link: LinkId, revision: RevisionId) -> CreateFileResponse {
    CreateFileResponse {
        file: CreatedFile {
            id: link.into_string(),
            revision_id: revision.into_string(),
        },
    }
}

pub(super) fn created_revision(revision: RevisionId) -> CreateRevisionResponse {
    CreateRevisionResponse {
        revision: CreatedRevision {
            id: revision.into_string(),
        },
    }
}

pub(super) fn verification_response(verification: Verification) -> VerificationResponse {
    VerificationResponse {
        verification_code: BASE64.encode(verification.code),
        content_key_packet: verification.content_key_packet,
    }
}

async fn create_revision(
    State(state): State<AppState>,
    Authed(ctx): Authed,
    Path((volume, link)): Path<(String, String)>,
    WireJson(body): WireJson<CreateRevisionRequest>,
) -> Reply<CreateRevisionResponse> {
    let revision = state
        .files
        .create_revision(
            &ctx,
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
    Authed(ctx): Authed,
    Path((volume, link, revision)): Path<(String, String, String)>,
) -> Reply<VerificationResponse> {
    let verification = state
        .files
        .verification(
            &ctx,
            &VolumeId::new(volume),
            &LinkId::new(link),
            &RevisionId::new(revision),
        )
        .await?;
    reply(verification_response(verification))
}

async fn delete_drafts(
    State(state): State<AppState>,
    Authed(ctx): Authed,
    Path(volume): Path<String>,
    WireJson(body): WireJson<LinkIdsRequest>,
) -> ApiResult<Json<Ok<LinkResponses>>> {
    let outcomes = state
        .files
        .delete_drafts(&ctx, &VolumeId::new(volume), link_ids(body.link_ids))
        .await?;
    Result::Ok(Json(per_link(outcomes)))
}

// ---- Blocks ---------------------------------------------------------------

async fn request_upload(
    State(state): State<AppState>,
    Authed(ctx): Authed,
    headers: HeaderMap,
    WireJson(body): WireJson<RequestUploadRequest>,
) -> Reply<RequestUploadResponse> {
    let targets = state
        .files
        .prepare_blocks(&ctx, upload_request(body))
        .await?;
    reply(upload_response(&state, &headers, targets))
}

pub(super) fn upload_request(body: RequestUploadRequest) -> UploadRequest {
    UploadRequest {
        address_id: body.address_id.map(AddressId::new),
        volume_id: VolumeId::new(body.volume_id),
        link_id: LinkId::new(body.link_id),
        revision_id: RevisionId::new(body.revision_id),
        blocks: body
            .block_list
            .into_iter()
            .map(|block| BlockRequest {
                index: block.index,
                size: block.size,
                hash: block.hash,
                enc_signature: block.enc_signature,
                verifier_token: block.verifier.token,
            })
            .collect(),
        thumbnails: body
            .thumbnail_list
            .into_iter()
            .map(|thumbnail| ThumbnailRequest {
                kind: thumbnail.kind,
                size: thumbnail.size,
                hash: thumbnail.hash,
            })
            .collect(),
    }
}

pub(super) fn upload_response(
    state: &AppState,
    headers: &HeaderMap,
    targets: UploadTargets,
) -> RequestUploadResponse {
    let link = |grant: StorageGrant, index, thumbnail_type| UploadLink {
        bare_url: block_url(state, headers, &grant.block),
        token: grant.token,
        index,
        thumbnail_type,
    };
    RequestUploadResponse {
        upload_links: targets
            .blocks
            .into_iter()
            .map(|(index, grant)| link(grant, Some(index), None))
            .collect(),
        thumbnail_links: targets
            .thumbnails
            .into_iter()
            .map(|(kind, grant)| link(grant, None, Some(kind)))
            .collect(),
    }
}

// ---- Revisions ------------------------------------------------------------

async fn revision(
    State(state): State<AppState>,
    Authed(ctx): Authed,
    headers: HeaderMap,
    Path((volume, link, revision)): Path<(String, String, String)>,
    query: Result<Query<RevisionQuery>, QueryRejection>,
) -> Reply<RevisionResponse> {
    let Query(query) = query.map_err(|e| ApiError::BadRequest(e.body_text()))?;
    let view = state
        .files
        .revision(
            &ctx,
            &VolumeId::new(volume),
            &LinkId::new(link),
            &RevisionId::new(revision),
            BlockPage {
                from_index: query.from_block_index.unwrap_or(1),
                size: query.page_size.unwrap_or(MAX_BLOCK_PAGE_SIZE),
                with_grants: query.wants_urls(),
            },
        )
        .await?;
    reply(revision_response(&state, &headers, view))
}

/// A revision with download URLs for its blocks.
pub(super) fn revision_response(
    state: &AppState,
    headers: &HeaderMap,
    view: RevisionView,
) -> RevisionResponse {
    let blocks = view
        .blocks
        .into_iter()
        .map(|(block, grant)| Block {
            index: block.index,
            hash: block.hash,
            size: block.size,
            enc_signature: block.enc_signature,
            bare_url: grant.as_ref().map(|g| block_url(state, headers, &g.block)),
            token: grant.map(|g| g.token),
        })
        .collect();
    RevisionResponse {
        revision: revision_wire(view.revision, blocks),
    }
}

async fn revisions(
    State(state): State<AppState>,
    Authed(ctx): Authed,
    Path((volume, link)): Path<(String, String)>,
) -> Reply<RevisionsResponse> {
    let revisions = state
        .files
        .revisions(&ctx, &VolumeId::new(volume), &LinkId::new(link))
        .await?;
    reply(RevisionsResponse {
        revisions: revisions
            .into_iter()
            .map(|revision| revision_wire(revision, Vec::new()))
            .collect(),
    })
}

async fn commit_revision(
    State(state): State<AppState>,
    Authed(ctx): Authed,
    Path((volume, link, revision)): Path<(String, String, String)>,
    WireJson(body): WireJson<CommitRevisionRequest>,
) -> Reply<Empty> {
    state
        .files
        .seal(
            &ctx,
            &VolumeId::new(volume),
            &LinkId::new(link),
            &RevisionId::new(revision),
            seal_model(body)?,
        )
        .await?;
    reply(Empty {})
}

pub(super) fn seal_model(body: CommitRevisionRequest) -> ApiResult<model::Seal> {
    Result::Ok(model::Seal {
        manifest_signature: body.manifest_signature,
        signature_email: body.signature_address.unwrap_or_default(),
        xattr: body.xattr,
        photo: super::photos::photo_attributes(body.photo)?,
    })
}

async fn delete_revision(
    State(state): State<AppState>,
    Authed(ctx): Authed,
    Path((volume, link, revision)): Path<(String, String, String)>,
) -> Reply<Empty> {
    state
        .files
        .delete_revision(
            &ctx,
            &VolumeId::new(volume),
            &LinkId::new(link),
            &RevisionId::new(revision),
        )
        .await?;
    reply(Empty {})
}

async fn restore_revision(
    State(state): State<AppState>,
    Authed(ctx): Authed,
    Path((volume, link, revision)): Path<(String, String, String)>,
) -> Reply<Empty> {
    // Proton restores asynchronously and answers 202; this server restores
    // at once and answers 1000, which the SDK accepts as well.
    state
        .files
        .restore_revision(
            &ctx,
            &VolumeId::new(volume),
            &LinkId::new(link),
            &RevisionId::new(revision),
        )
        .await?;
    reply(Empty {})
}

// ---- Copies ---------------------------------------------------------------

async fn copy(
    State(state): State<AppState>,
    Authed(ctx): Authed,
    Path((volume, link)): Path<(String, String)>,
    WireJson(body): WireJson<CopyRequest>,
) -> Reply<CopyResponse> {
    let change = model::Copy {
        link_id: LinkId::new(link),
        target_parent_id: LinkId::new(body.target_parent_link_id),
        name: body.name,
        name_hash: body.hash,
        node_passphrase: body.node_passphrase,
        node_passphrase_signature: body.node_passphrase_signature,
        signature_email: body.signature_email,
        name_signature_email: body.name_signature_email,
        photo: body.photos.map(|photos| model::PhotoCopy {
            content_hash: photos.content_hash,
            related: photos
                .related_photos
                .into_iter()
                .map(|related| model::RelatedPhotoCopy {
                    link_id: LinkId::new(related.link_id),
                    name: related.name,
                    name_hash: related.hash,
                    node_passphrase: related.node_passphrase,
                    content_hash: related.content_hash,
                })
                .collect(),
        }),
    };
    let id = state
        .files
        .copy(
            &ctx,
            &VolumeId::new(volume),
            &VolumeId::new(body.target_volume_id),
            change,
        )
        .await?;
    reply(CopyResponse {
        link_id: id.into_string(),
    })
}

// ---- Thumbnails and sizes -------------------------------------------------

async fn thumbnails(
    State(state): State<AppState>,
    Authed(ctx): Authed,
    headers: HeaderMap,
    Path(volume): Path<String>,
    WireJson(body): WireJson<ThumbnailsRequest>,
) -> Reply<ThumbnailsResponse> {
    let ids: Vec<BlockId> = body.thumbnail_ids.into_iter().map(BlockId::new).collect();
    let (grants, missing) = state
        .files
        .thumbnails(&ctx, &VolumeId::new(volume), &ids)
        .await?;
    reply(thumbnails_response(&state, &headers, grants, missing))
}

async fn revision_thumbnails(
    State(state): State<AppState>,
    Authed(ctx): Authed,
    headers: HeaderMap,
    Path(volume): Path<String>,
    WireJson(body): WireJson<RevisionThumbnailsRequest>,
) -> Reply<RevisionThumbnailsResponse> {
    let ids: Vec<RevisionId> = body.revision_ids.into_iter().map(RevisionId::new).collect();
    let (grants, missing) = state
        .files
        .revision_thumbnails(&ctx, &VolumeId::new(volume), &ids, body.kind)
        .await?;
    reply(RevisionThumbnailsResponse {
        thumbnails: grants
            .into_iter()
            .map(|(id, grant)| RevisionThumbnail {
                bare_url: block_url(&state, &headers, &grant.block),
                revision_id: id.into_string(),
                token: grant.token,
            })
            .collect(),
        errors: missing
            .into_iter()
            .map(|id| RevisionThumbnailError {
                revision_id: id.into_string(),
                error: "The revision does not exist".into(),
                code: psh_wire::Code::DOES_NOT_EXIST,
            })
            .collect(),
    })
}

/// Download URLs for thumbnails, and errors for those not found.
pub(super) fn thumbnails_response(
    state: &AppState,
    headers: &HeaderMap,
    grants: Vec<(BlockId, StorageGrant)>,
    missing: Vec<BlockId>,
) -> ThumbnailsResponse {
    ThumbnailsResponse {
        thumbnails: grants
            .into_iter()
            .map(|(id, grant)| ThumbnailBlock {
                bare_url: block_url(state, headers, &grant.block),
                thumbnail_id: id.into_string(),
                token: grant.token,
            })
            .collect(),
        errors: missing
            .into_iter()
            .map(|id| ThumbnailError {
                thumbnail_id: id.into_string(),
                error: "The thumbnail does not exist".into(),
                code: psh_wire::Code::DOES_NOT_EXIST,
            })
            .collect(),
    }
}

async fn folder_size(
    State(state): State<AppState>,
    Authed(ctx): Authed,
    Path((volume, link)): Path<(String, String)>,
) -> Reply<FolderSizeResponse> {
    let (size, count) = state
        .files
        .folder_size(&ctx, &VolumeId::new(volume), &LinkId::new(link))
        .await?;
    reply(FolderSizeResponse {
        descendents_size: size,
        descendents_count: count,
    })
}
