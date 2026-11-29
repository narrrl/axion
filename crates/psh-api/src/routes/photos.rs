//! `drive/*` for photos: the photos volume, the timeline and duplicates.

use axum::Router;
use axum::extract::rejection::QueryRejection;
use axum::extract::{Path, Query, State};
use axum::routing::{get, post};
use psh_domain::ids::{AddressId, AddressKeyId, LinkId, VolumeId};
use psh_domain::model::drive as model;
use psh_domain::services::drive::VolumeRequest;
use psh_domain::time::UnixTime;
use psh_wire::drive::{MyFilesResponse, VolumeResponse};
use psh_wire::files::File;
use psh_wire::photos::{
    CreatePhotoVolumeRequest, Duplicate, DuplicatesRequest, DuplicatesResponse, PhotoAttributes,
    PhotoFile, RelatedPhoto, TimelinePhoto, TimelineQuery, TimelineResponse,
};

use super::drive::{Reply, links, reply, root_share_wire, volume_wire};
use crate::error::ApiError;
use crate::extract::{Authed, WireJson};
use crate::state::AppState;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/drive/photos/volumes", post(create_volume))
        .route("/drive/v2/shares/photos", get(photos_share))
        .route("/drive/photos/volumes/{volume}/links", post(links))
        .route("/drive/volumes/{volume}/photos", get(timeline))
        .route(
            "/drive/volumes/{volume}/photos/duplicates",
            post(duplicates),
        )
}

// ---- Mapping --------------------------------------------------------------

pub(super) fn photo_wire(file: File, photo: model::PhotoProperties) -> PhotoFile {
    PhotoFile {
        file,
        capture_time: photo.capture_time.0,
        content_hash: photo.content_hash,
        main_photo_link_id: photo.main_photo_link_id.map(LinkId::into_string),
        related_photos_link_ids: photo
            .related_photo_link_ids
            .into_iter()
            .map(LinkId::into_string)
            .collect(),
        albums: Vec::new(),
        tags: photo.tags.into_iter().map(model::PhotoTag::get).collect(),
    }
}

/// A seal's `Photo` block. Unknown tags are refused rather than dropped, so
/// a client learns the server cannot store them.
pub(super) fn photo_attributes(
    photo: Option<PhotoAttributes>,
) -> Result<Option<model::PhotoAttributes>, ApiError> {
    let Some(photo) = photo else {
        return Ok(None);
    };
    let tags = photo
        .tags
        .into_iter()
        .map(|tag| {
            model::PhotoTag::new(tag)
                .ok_or_else(|| ApiError::BadRequest(format!("unknown photo tag {tag}")))
        })
        .collect::<Result<_, _>>()?;
    Ok(Some(model::PhotoAttributes {
        capture_time: UnixTime(photo.capture_time),
        content_hash: photo.content_hash,
        main_photo_link_id: photo
            .main_photo_link_id
            .filter(|id| !id.is_empty())
            .map(LinkId::new),
        tags,
    }))
}

// ---- Handlers -------------------------------------------------------------

async fn create_volume(
    State(state): State<AppState>,
    Authed(ctx): Authed,
    WireJson(body): WireJson<CreatePhotoVolumeRequest>,
) -> Reply<VolumeResponse> {
    let CreatePhotoVolumeRequest { share, link } = body;
    let volume = state
        .drive
        .create_photos_volume(
            &ctx,
            VolumeRequest {
                address_id: AddressId::new(share.address_id),
                address_key_id: share.address_key_id.map(AddressKeyId::new),
                share_key: share.key,
                share_passphrase: share.passphrase,
                share_passphrase_signature: share.passphrase_signature,
                folder_name: link.name,
                folder_key: link.node_key,
                folder_passphrase: link.node_passphrase,
                folder_passphrase_signature: link.node_passphrase_signature,
                folder_hash_key: link.node_hash_key,
            },
        )
        .await?;
    reply(VolumeResponse {
        volume: volume_wire(volume),
    })
}

async fn photos_share(
    State(state): State<AppState>,
    Authed(ctx): Authed,
) -> Reply<MyFilesResponse> {
    reply(root_share_wire(state.drive.photos(&ctx).await?))
}

async fn timeline(
    State(state): State<AppState>,
    Authed(ctx): Authed,
    Path(volume): Path<String>,
    query: Result<Query<TimelineQuery>, QueryRejection>,
) -> Reply<TimelineResponse> {
    let Query(query) = query.map_err(|r| ApiError::BadRequest(r.body_text()))?;
    let tag = query
        .tag
        .map(|tag| {
            model::PhotoTag::new(tag)
                .ok_or_else(|| ApiError::BadRequest(format!("unknown photo tag {tag}")))
        })
        .transpose()?;
    let photos = state
        .photos
        .timeline(
            &ctx,
            &VolumeId::new(volume),
            model::TimelineQuery {
                descending: query.descending(),
                limit: query.page_size.unwrap_or(0),
                after: query
                    .previous_page_last_link_id
                    .filter(|id| !id.is_empty())
                    .map(LinkId::new),
                min_capture_time: query.minimum_capture_time.map(UnixTime),
                tag,
            },
        )
        .await?;
    reply(TimelineResponse {
        photos: photos
            .into_iter()
            .map(|photo| TimelinePhoto {
                link_id: photo.link_id.into_string(),
                capture_time: photo.capture_time.0,
                hash: photo.name_hash,
                content_hash: photo.content_hash,
                tags: photo.tags.into_iter().map(model::PhotoTag::get).collect(),
                related_photos: photo
                    .related
                    .into_iter()
                    .map(|related| RelatedPhoto {
                        link_id: related.link_id.into_string(),
                        capture_time: related.capture_time.0,
                        hash: related.name_hash,
                        content_hash: related.content_hash,
                    })
                    .collect(),
            })
            .collect(),
    })
}

async fn duplicates(
    State(state): State<AppState>,
    Authed(ctx): Authed,
    Path(volume): Path<String>,
    WireJson(body): WireJson<DuplicatesRequest>,
) -> Reply<DuplicatesResponse> {
    let found = state
        .photos
        .duplicates(&ctx, &VolumeId::new(volume), &body.name_hashes)
        .await?;
    reply(DuplicatesResponse {
        duplicate_hashes: found
            .into_iter()
            .map(|duplicate| Duplicate {
                hash: Some(duplicate.name_hash),
                content_hash: duplicate.content_hash,
                link_state: duplicate.state as u8,
                client_uid: duplicate.client_uid,
                link_id: Some(duplicate.link_id.into_string()),
                revision_id: duplicate.revision_id.map(|id| id.into_string()),
            })
            .collect(),
    })
}
