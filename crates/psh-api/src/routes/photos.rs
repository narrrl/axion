//! `drive/*` for photos: the photos volume, the timeline and duplicates.

use axum::extract::rejection::QueryRejection;
use axum::extract::{Path, Query, State};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use psh_domain::ids::{AddressId, AddressKeyId, LinkId, VolumeId};
use psh_domain::model::drive as model;
use psh_domain::services::drive::VolumeRequest;
use psh_domain::services::photos::AlbumPage;
use psh_domain::time::UnixTime;
use psh_wire::drive::{LinkResponses, MyFilesResponse, VolumeResponse};
use psh_wire::envelope::Empty;
use psh_wire::files::File;
use psh_wire::photos::{
    AddToAlbumRequest, Album, AlbumListQuery, AlbumPhoto, AlbumPhotosResponse, AlbumSummary,
    AlbumsResponse, CaptureTimeRequest, CreateAlbumRequest, CreateAlbumResponse,
    CreatePhotoVolumeRequest, CreatedAlbum, DeleteAlbumQuery, Duplicate, DuplicatesRequest,
    DuplicatesResponse, FavoriteRequest, FavoriteResponse, LinkIdOnly, PhotoAlbum, PhotoAttributes,
    PhotoFile, RelatedPhoto, RemoveFromAlbumRequest, TagsRequest, TimelinePhoto, TimelineQuery,
    TimelineResponse, TransferPhotosRequest, UpdateAlbumRequest,
};

use super::drive::{Reply, link_ids, links, per_link, reply, root_share_wire, volume_wire};
use crate::error::{ApiError, ApiResult};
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
        .route(
            "/drive/photos/volumes/{volume}/links/{link}/tags",
            post(add_tags).delete(remove_tags),
        )
        .route(
            "/drive/photos/volumes/{volume}/links/{link}/favorite",
            post(favorite),
        )
        .route(
            "/drive/photos/volumes/{volume}/links/{link}/capture-time",
            put(set_capture_time),
        )
        .route(
            "/drive/photos/volumes/{volume}/links/transfer-multiple",
            put(transfer),
        )
        .route(
            "/drive/photos/volumes/{volume}/albums",
            get(albums).post(create_album),
        )
        .route(
            "/drive/photos/volumes/{volume}/albums/{album}",
            put(update_album).delete(delete_album),
        )
        .route(
            "/drive/photos/volumes/{volume}/albums/{album}/children",
            get(album_photos),
        )
        .route(
            "/drive/photos/volumes/{volume}/albums/{album}/add-multiple",
            post(add_to_album),
        )
        .route(
            "/drive/photos/volumes/{volume}/albums/{album}/remove-multiple",
            post(remove_from_album),
        )
        .route(
            "/drive/photos/recently-accessed-items",
            post(super::drive::recently_accessed),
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
        albums: photo
            .albums
            .into_iter()
            .map(|membership| PhotoAlbum {
                album_link_id: membership.album_id.into_string(),
                hash: membership.name_hash,
                content_hash: membership.content_hash,
                added_time: membership.added_at.0,
            })
            .collect(),
        tags: photo.tags.into_iter().map(model::PhotoTag::get).collect(),
    }
}

pub(super) fn album_wire(folder: model::FolderProperties, album: model::AlbumProperties) -> Album {
    Album {
        hidden: album.hidden,
        locked: album.locked,
        cover_link_id: album.cover_link_id.map(LinkId::into_string),
        last_activity_time: album.last_activity_at.0,
        photo_count: album.photo_count,
        node_hash_key: folder.node_hash_key,
        xattr: folder.xattr,
    }
}

fn tags(raw: Vec<i64>) -> ApiResult<Vec<model::PhotoTag>> {
    raw.into_iter()
        .map(|tag| {
            model::PhotoTag::new(tag)
                .ok_or_else(|| ApiError::BadRequest(format!("unknown photo tag {tag}")))
        })
        .collect()
}

fn anchor(id: Option<String>) -> Option<LinkId> {
    id.filter(|id| !id.is_empty()).map(LinkId::new)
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
                related_photos: photo.related.into_iter().map(related_wire).collect(),
            })
            .collect(),
    })
}

/// `PUT photos/volumes/{id}/links/{id}/capture-time`
async fn set_capture_time(
    State(state): State<AppState>,
    Authed(ctx): Authed,
    Path((volume, link)): Path<(String, String)>,
    WireJson(body): WireJson<CaptureTimeRequest>,
) -> Reply<Empty> {
    state
        .photos
        .set_capture_time(
            &ctx,
            &VolumeId::new(volume),
            &LinkId::new(link),
            body.capture_time,
        )
        .await?;
    reply(Empty {})
}

async fn add_tags(
    State(state): State<AppState>,
    Authed(ctx): Authed,
    Path((volume, link)): Path<(String, String)>,
    WireJson(body): WireJson<TagsRequest>,
) -> Reply<Empty> {
    state
        .photos
        .add_tags(
            &ctx,
            &VolumeId::new(volume),
            &LinkId::new(link),
            &tags(body.tags)?,
        )
        .await?;
    reply(Empty {})
}

async fn remove_tags(
    State(state): State<AppState>,
    Authed(ctx): Authed,
    Path((volume, link)): Path<(String, String)>,
    WireJson(body): WireJson<TagsRequest>,
) -> Reply<Empty> {
    state
        .photos
        .remove_tags(
            &ctx,
            &VolumeId::new(volume),
            &LinkId::new(link),
            &tags(body.tags)?,
        )
        .await?;
    reply(Empty {})
}

async fn favorite(
    State(state): State<AppState>,
    Authed(ctx): Authed,
    Path((volume, link)): Path<(String, String)>,
    WireJson(body): WireJson<FavoriteRequest>,
) -> Reply<FavoriteResponse> {
    if body.photo_data.is_some() {
        return Err(ApiError::Domain(psh_domain::Error::IncompatibleState(
            "favoriting a photo from another user's volume needs sharing, which this server \
             does not support yet"
                .into(),
        )));
    }
    let volume = VolumeId::new(volume);
    let link = LinkId::new(link);
    let related = state.photos.favorite(&ctx, &volume, &link).await?;
    reply(FavoriteResponse {
        link_id: link.into_string(),
        volume_id: volume.into_string(),
        related_photos: related
            .into_iter()
            .map(|id| LinkIdOnly {
                link_id: id.into_string(),
            })
            .collect(),
    })
}

async fn create_album(
    State(state): State<AppState>,
    Authed(ctx): Authed,
    Path(volume): Path<String>,
    WireJson(body): WireJson<CreateAlbumRequest>,
) -> Reply<CreateAlbumResponse> {
    let link = body.link;
    let id = state
        .photos
        .create_album(
            &ctx,
            &VolumeId::new(volume),
            model::NewAlbum {
                name: link.name,
                name_hash: link.hash,
                node_key: link.node_key,
                node_passphrase: link.node_passphrase,
                node_passphrase_signature: link.node_passphrase_signature,
                signature_email: link.signature_email,
                node_hash_key: link.node_hash_key,
                xattr: link.xattr,
                locked: body.locked,
            },
        )
        .await?;
    reply(CreateAlbumResponse {
        album: CreatedAlbum {
            link: LinkIdOnly {
                link_id: id.into_string(),
            },
        },
    })
}

async fn albums(
    State(state): State<AppState>,
    Authed(ctx): Authed,
    Path(volume): Path<String>,
    query: Result<Query<AlbumListQuery>, QueryRejection>,
) -> Reply<AlbumsResponse> {
    let Query(query) = query.map_err(|r| ApiError::BadRequest(r.body_text()))?;
    let volume = VolumeId::new(volume);
    let page = state
        .photos
        .albums(&ctx, &volume, anchor(query.anchor_id).as_ref())
        .await?;
    reply(albums_response(&volume, page))
}

/// The album listing's body, for the Proton listing and Axion's hidden one.
pub(super) fn albums_response(volume: &VolumeId, page: AlbumPage) -> AlbumsResponse {
    AlbumsResponse {
        albums: page
            .albums
            .into_iter()
            .map(|album| AlbumSummary {
                locked: album.properties.locked,
                last_activity_time: album.properties.last_activity_at.0,
                photo_count: album.properties.photo_count,
                link_id: album.link_id.into_string(),
                volume_id: volume.to_string(),
                share_id: None,
                cover_link_id: album.properties.cover_link_id.map(LinkId::into_string),
            })
            .collect(),
        anchor_id: page.anchor.map(LinkId::into_string),
        more: page.more,
    }
}

async fn update_album(
    State(state): State<AppState>,
    Authed(ctx): Authed,
    Path((volume, album)): Path<(String, String)>,
    WireJson(body): WireJson<UpdateAlbumRequest>,
) -> Reply<Empty> {
    let mut update = model::AlbumUpdate {
        cover_link_id: anchor(body.cover_link_id),
        ..model::AlbumUpdate::default()
    };
    if let Some(link) = body.link {
        update.xattr = link.xattr;
        update.rename = match (link.name, link.hash, link.name_signature_email) {
            (None, None, None) => None,
            (Some(name), Some(name_hash), Some(name_signature_email)) => Some(model::AlbumRename {
                name,
                name_hash,
                original_hash: link.original_hash.filter(|h| !h.is_empty()),
                name_signature_email,
            }),
            _ => {
                return Err(ApiError::BadRequest(
                    "a rename needs Name, Hash and NameSignatureEmail".into(),
                ));
            }
        };
    }
    state
        .photos
        .update_album(&ctx, &VolumeId::new(volume), &LinkId::new(album), update)
        .await?;
    reply(Empty {})
}

async fn delete_album(
    State(state): State<AppState>,
    Authed(ctx): Authed,
    Path((volume, album)): Path<(String, String)>,
    query: Result<Query<DeleteAlbumQuery>, QueryRejection>,
) -> Reply<Empty> {
    let Query(query) = query.map_err(|r| ApiError::BadRequest(r.body_text()))?;
    let delete_photos = match query.delete_album_photos.as_deref() {
        None | Some("" | "0" | "false") => false,
        Some("1" | "true") => true,
        Some(other) => {
            return Err(ApiError::BadRequest(format!(
                "DeleteAlbumPhotos must be 0 or 1, not {other}"
            )));
        }
    };
    state
        .photos
        .delete_album(
            &ctx,
            &VolumeId::new(volume),
            &LinkId::new(album),
            delete_photos,
        )
        .await?;
    reply(Empty {})
}

async fn album_photos(
    State(state): State<AppState>,
    Authed(ctx): Authed,
    Path((volume, album)): Path<(String, String)>,
    query: Result<Query<AlbumListQuery>, QueryRejection>,
) -> Reply<AlbumPhotosResponse> {
    let Query(query) = query.map_err(|r| ApiError::BadRequest(r.body_text()))?;
    let sort = if query.by_added_time().map_err(ApiError::BadRequest)? {
        model::AlbumSort::Added
    } else {
        model::AlbumSort::Captured
    };
    let tag = query.tag.map(|t| tags(vec![t])).transpose()?.map(|t| t[0]);
    let page = state
        .photos
        .album_photos(
            &ctx,
            &VolumeId::new(volume),
            &LinkId::new(album),
            model::AlbumQuery {
                sort,
                descending: query.descending(),
                limit: 0,
                after: anchor(query.anchor_id),
                tag,
            },
        )
        .await?;
    reply(AlbumPhotosResponse {
        photos: page
            .photos
            .into_iter()
            .map(|photo| AlbumPhoto {
                link_id: photo.link_id.into_string(),
                capture_time: photo.capture_time.0,
                hash: photo.name_hash,
                content_hash: photo.content_hash,
                related_photos: photo.related.into_iter().map(related_wire).collect(),
                added_time: photo.added_at.0,
                is_child_of_album: photo.child_of_album,
                tags: photo.tags.into_iter().map(model::PhotoTag::get).collect(),
            })
            .collect(),
        anchor_id: page.anchor.map(LinkId::into_string),
        more: page.more,
    })
}

async fn add_to_album(
    State(state): State<AppState>,
    Authed(ctx): Authed,
    Path((volume, album)): Path<(String, String)>,
    WireJson(body): WireJson<AddToAlbumRequest>,
) -> ApiResult<Json<psh_wire::Ok<LinkResponses>>> {
    let entries = body
        .album_data
        .into_iter()
        .map(|data| model::AlbumEntry {
            link_id: LinkId::new(data.link_id),
            name: data.name,
            name_hash: data.hash,
            name_signature_email: data.name_signature_email,
            node_passphrase: data.node_passphrase,
            node_passphrase_signature: data.node_passphrase_signature,
            signature_email: data.signature_email,
            content_hash: data.content_hash,
        })
        .collect();
    let outcomes = state
        .photos
        .add_to_album(&ctx, &VolumeId::new(volume), &LinkId::new(album), entries)
        .await?;
    Result::Ok(Json(per_link(outcomes)))
}

async fn transfer(
    State(state): State<AppState>,
    Authed(ctx): Authed,
    Path(volume): Path<String>,
    WireJson(body): WireJson<TransferPhotosRequest>,
) -> ApiResult<Json<psh_wire::Ok<LinkResponses>>> {
    let photos = body
        .links
        .into_iter()
        .map(|link| {
            Result::Ok(model::PhotoTransfer {
                link_id: LinkId::new(link.link_id),
                name: link.name,
                name_hash: link.hash,
                original_hash: link.original_hash,
                node_passphrase: link.node_passphrase,
                node_passphrase_signature: link.node_passphrase_signature,
                content_hash: link.content_hash.ok_or_else(|| {
                    ApiError::BadRequest("ContentHash is required for photos".into())
                })?,
            })
        })
        .collect::<ApiResult<Vec<_>>>()?;
    let outcomes = state
        .photos
        .transfer(
            &ctx,
            &VolumeId::new(volume),
            &LinkId::new(body.parent_link_id),
            photos,
            &body.name_signature_email,
            body.signature_email.as_deref(),
        )
        .await?;
    Result::Ok(Json(per_link(outcomes)))
}

async fn remove_from_album(
    State(state): State<AppState>,
    Authed(ctx): Authed,
    Path((volume, album)): Path<(String, String)>,
    WireJson(body): WireJson<RemoveFromAlbumRequest>,
) -> ApiResult<Json<psh_wire::Ok<LinkResponses>>> {
    let outcomes = state
        .photos
        .remove_from_album(
            &ctx,
            &VolumeId::new(volume),
            &LinkId::new(album),
            &link_ids(body.link_ids),
        )
        .await?;
    Result::Ok(Json(per_link(outcomes)))
}

fn related_wire(related: model::RelatedPhoto) -> RelatedPhoto {
    RelatedPhoto {
        link_id: related.link_id.into_string(),
        capture_time: related.capture_time.0,
        hash: related.name_hash,
        content_hash: related.content_hash,
    }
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
