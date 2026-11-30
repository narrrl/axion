//! `drive/*`: volumes, shares, the folder tree and volume events.

use axum::extract::rejection::QueryRejection;
use axum::extract::{Path, Query, State};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use psh_domain::ids::{AddressId, AddressKeyId, EventId, LinkId, ShareId, ShareUrlId, VolumeId};
use psh_domain::model::drive as model;
use psh_domain::services::drive::{LinkListing, ShareView, VolumeRequest};
use psh_wire::drive::{
    CheckHashesRequest, CheckHashesResponse, ChildrenResponse, ContextShareResponse,
    CreateFolderRequest, CreateFolderResponse, CreateVolumeRequest, CreatedId, Event, EventLink,
    EventsResponse, Folder, LatestEventResponse, Link, LinkDetails, LinkIdsRequest, LinkResponse,
    LinkResponses, LinksResponse, MoveMultipleRequest, MoveRequest, MyFilesResponse, OwnedBy,
    PendingHash, RenameRequest, ShareReference, ShareResponse, ShareSummary, Volume,
    VolumeResponse, VolumeSummary, VolumesResponse,
};
use psh_wire::envelope::Empty;
use psh_wire::sharing::LinkSharing;
use psh_wire::{Code, Ok};
use serde::Deserialize;

use crate::error::{ApiError, ApiResult};
use crate::extract::{Authed, WireJson};
use crate::state::AppState;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/drive/volumes", get(volumes).post(create_volume))
        .route("/drive/volumes/{volume}", get(volume))
        .route("/drive/v2/shares/my-files", get(my_files))
        .route("/drive/shares/{share}", get(share))
        .route("/drive/v2/volumes/{volume}/links", post(links))
        .route("/drive/recently-accessed-items", post(recently_accessed))
        .route(
            "/drive/v2/volumes/{volume}/folders/{link}/children",
            get(children),
        )
        .route(
            "/drive/v2/volumes/{volume}/links/{link}/checkAvailableHashes",
            post(check_hashes),
        )
        .route(
            "/drive/volumes/{volume}/links/{link}/context",
            get(context_share),
        )
        .route("/drive/v2/volumes/{volume}/folders", post(create_folder))
        .route(
            "/drive/v2/volumes/{volume}/links/{link}/rename",
            put(rename),
        )
        .route(
            "/drive/v2/volumes/{volume}/links/{link}/move",
            put(move_link),
        )
        .route(
            "/drive/volumes/{volume}/links/move-multiple",
            put(move_multiple),
        )
        .route("/drive/volumes/{volume}/events/latest", get(latest_event))
        .route("/drive/v2/volumes/{volume}/events/{event}", get(events))
}

pub(super) type Reply<T> = ApiResult<Json<Ok<T>>>;

pub(super) fn reply<T>(body: T) -> Reply<T> {
    Result::Ok(Json(Ok::new(body)))
}

/// Drive's block size; clients split files into blocks of at most this.
const BLOCK_SIZE: u32 = 4 << 20;

// ---- Mapping --------------------------------------------------------------

pub(super) fn volume_wire(volume: model::Volume) -> Volume {
    let id = volume.id.into_string();
    Volume {
        volume_id: id.clone(),
        id,
        creation_time: volume.created_at.0,
        create_time: volume.created_at.0,
        modify_time: volume.modified_at.0,
        max_space: None,
        used_space: volume.used_space,
        downloaded_bytes: 0,
        uploaded_bytes: 0,
        state: volume.state as u8,
        kind: volume.kind as u8,
        share: ShareReference {
            share_id: volume.share_id.to_string(),
            id: volume.share_id.into_string(),
            link_id: volume.root_link_id.into_string(),
        },
    }
}

fn link_wire(mut link: model::Link, owner_email: &str) -> LinkDetails {
    let photo = link.file.as_mut().and_then(|file| file.photo.take());
    let file = link.file.map(super::files::file_wire);
    let photo = photo
        .zip(file.clone())
        .map(|(photo, file)| super::photos::photo_wire(file, photo));
    // An album's hash key travels in its `Album` block, not in `Folder`
    // (upstream `PhotoAlbumDetailsDto`).
    let (folder, album) = match link.folder {
        Some(mut folder) => match folder.album.take() {
            Some(album) => (None, Some(super::photos::album_wire(folder, album))),
            None => (
                Some(Folder {
                    node_hash_key: folder.node_hash_key,
                    xattr: folder.xattr,
                }),
                None,
            ),
        },
        None => (None, None),
    };
    LinkDetails {
        folder,
        link: Link {
            link_id: link.id.into_string(),
            kind: link.kind as u8,
            parent_link_id: link.parent_id.map(LinkId::into_string),
            state: link.state as u8,
            create_time: link.created_at.0,
            modify_time: link.modified_at.0,
            trash_time: link.trashed_at.map(|t| t.0),
            name: link.name,
            name_hash: link.name_hash,
            node_key: link.node_key,
            node_passphrase: link.node_passphrase,
            node_passphrase_signature: link.node_passphrase_signature,
            signature_email: link.signature_email,
            name_signature_email: link.name_signature_email,
            owned_by: OwnedBy {
                email: Some(owner_email.to_owned()),
                organization: None,
            },
            direct_permissions: None,
        },
        file,
        photo,
        album,
        sharing: None,
        membership: None,
    }
}

/// A `1001` envelope with one response per link.
pub(super) fn per_link(outcomes: Vec<(LinkId, psh_domain::Result<()>)>) -> Ok<LinkResponses> {
    let responses = outcomes
        .into_iter()
        .map(|(link, outcome)| LinkResponse {
            link_id: link.into_string(),
            response: match outcome {
                Result::Ok(()) => serde_json::json!({ "Code": Code::SUCCESS }),
                Err(error) => {
                    let (_, body) = ApiError::Domain(error).into_parts();
                    serde_json::to_value(body).unwrap_or_default()
                }
            },
        })
        .collect();
    Ok::with_code(Code::MULTIPLE_RESPONSES, LinkResponses { responses })
}

pub(super) fn link_ids(ids: Vec<String>) -> Vec<LinkId> {
    ids.into_iter().map(LinkId::new).collect()
}

pub(super) async fn recently_accessed(
    State(state): State<AppState>,
    Authed(ctx): Authed,
    WireJson(body): WireJson<psh_wire::drive::RecentlyAccessedRequest>,
) -> Reply<Empty> {
    state
        .drive
        .report_recently_accessed(&ctx, body.items.len())
        .await?;
    reply(Empty {})
}

// ---- Volumes and shares ---------------------------------------------------

async fn create_volume(
    State(state): State<AppState>,
    Authed(ctx): Authed,
    WireJson(body): WireJson<CreateVolumeRequest>,
) -> Reply<VolumeResponse> {
    let volume = state
        .drive
        .create_volume(
            &ctx,
            VolumeRequest {
                address_id: AddressId::new(body.address_id),
                address_key_id: body.address_key_id.map(AddressKeyId::new),
                share_key: body.share_key,
                share_passphrase: body.share_passphrase,
                share_passphrase_signature: body.share_passphrase_signature,
                folder_name: body.folder_name,
                folder_key: body.folder_key,
                folder_passphrase: body.folder_passphrase,
                folder_passphrase_signature: body.folder_passphrase_signature,
                folder_hash_key: body.folder_hash_key,
            },
        )
        .await?;
    reply(VolumeResponse {
        volume: volume_wire(volume),
    })
}

async fn volumes(State(state): State<AppState>, Authed(ctx): Authed) -> Reply<VolumesResponse> {
    let volumes = state.drive.volumes(&ctx).await?;
    reply(VolumesResponse {
        volumes: volumes.into_iter().map(volume_wire).collect(),
    })
}

async fn volume(
    State(state): State<AppState>,
    Authed(ctx): Authed,
    Path(volume): Path<String>,
) -> Reply<VolumeResponse> {
    let volume = state.drive.volume(&ctx, &VolumeId::new(volume)).await?;
    reply(VolumeResponse {
        volume: volume_wire(volume),
    })
}

async fn my_files(State(state): State<AppState>, Authed(ctx): Authed) -> Reply<MyFilesResponse> {
    reply(root_share_wire(state.drive.my_files(&ctx).await?))
}

/// A volume's root share as `v2/shares/my-files` and `v2/shares/photos`
/// answer it.
pub(super) fn root_share_wire(view: ShareView) -> MyFilesResponse {
    let ShareView {
        volume,
        share,
        root,
        ..
    } = view;
    let link = link_wire(root, &share.creator_email);
    MyFilesResponse {
        volume: VolumeSummary {
            volume_id: volume.id.into_string(),
            used_space: volume.used_space,
        },
        share: ShareSummary {
            share_id: share.id.into_string(),
            creator_email: share.creator_email,
            key: share.armored_key,
            passphrase: share.passphrase,
            passphrase_signature: share.passphrase_signature,
            address_id: share.address_id.into_string(),
        },
        link,
    }
}

async fn share(
    State(state): State<AppState>,
    Authed(ctx): Authed,
    Path(share): Path<String>,
) -> Reply<ShareResponse> {
    let ShareView {
        volume,
        share,
        root,
        editors_can_share,
    } = state.drive.share(&ctx, &ShareId::new(share)).await?;
    reply(ShareResponse {
        share_id: share.id.into_string(),
        volume_id: volume.id.into_string(),
        kind: share.kind as u8,
        state: 1,
        volume_type: volume.kind as u8,
        creator: share.creator_email,
        locked: Some(volume.state == model::VolumeState::Locked),
        create_time: share.created_at.0,
        modify_time: share.modified_at.0,
        creation_time: share.created_at.0,
        link_id: share.root_link_id.into_string(),
        link_type: root.kind as u8,
        permissions_mask: 0,
        // Bit 0: the primary share of its volume.
        flags: u32::from(share.kind == model::ShareType::Main),
        block_size: BLOCK_SIZE,
        volume_soft_deleted: false,
        key: share.armored_key,
        passphrase: share.passphrase,
        passphrase_signature: share.passphrase_signature,
        address_id: share.address_id.into_string(),
        address_key_id: share.address_key_id.into_string(),
        memberships: Vec::new(),
        possible_key_packets: Vec::new(),
        root_link_recovery_passphrase: None,
        editors_can_share,
    })
}

async fn context_share(
    State(state): State<AppState>,
    Authed(ctx): Authed,
    Path((volume, link)): Path<(String, String)>,
) -> Reply<ContextShareResponse> {
    let share = state
        .drive
        .context_share(&ctx, &VolumeId::new(volume), &LinkId::new(link))
        .await?;
    reply(ContextShareResponse {
        context_share_id: share.into_string(),
    })
}

// ---- Links and folders ----------------------------------------------------

/// `POST v2/volumes/{id}/links`, and `POST photos/volumes/{id}/links` for
/// photos: the same details, since a photo's carry both `File` and `Photo`.
pub(super) async fn links(
    State(state): State<AppState>,
    Authed(ctx): Authed,
    Path(volume): Path<String>,
    WireJson(body): WireJson<LinkIdsRequest>,
) -> Reply<LinksResponse> {
    let listing = state
        .drive
        .links(&ctx, &VolumeId::new(volume), &link_ids(body.link_ids))
        .await?;
    reply(links_response(listing))
}

/// Link details as one caller sees them.
pub(super) fn links_response(listing: LinkListing) -> LinksResponse {
    let owner = listing.owner_email;
    let mut shares = listing.shares;
    let mut memberships = listing.memberships;
    LinksResponse {
        links: listing
            .links
            .into_iter()
            .map(|link| {
                let id = link.id.clone();
                let mut details = link_wire(link, &owner);
                details.sharing = shares.remove(&id).map(|share| LinkSharing {
                    share_id: share.share_id.into_string(),
                    share_url_id: share.url_id.map(ShareUrlId::into_string),
                });
                if let Some(member) = memberships.remove(&id) {
                    details.link.direct_permissions = Some(u32::from(member.role.permissions()));
                    details.membership = Some(super::sharing::membership_wire(member));
                }
                details
            })
            .collect(),
    }
}

#[derive(Debug, Deserialize)]
pub(super) struct ChildrenQuery {
    #[serde(rename = "AnchorID")]
    pub(super) anchor_id: Option<String>,
}

async fn children(
    State(state): State<AppState>,
    Authed(ctx): Authed,
    Path((volume, link)): Path<(String, String)>,
    query: Result<Query<ChildrenQuery>, QueryRejection>,
) -> Reply<ChildrenResponse> {
    let Query(query) = query.map_err(|r| ApiError::BadRequest(r.body_text()))?;
    let anchor = query.anchor_id.filter(|a| !a.is_empty()).map(LinkId::new);
    let page = state
        .drive
        .children(
            &ctx,
            &VolumeId::new(volume),
            &LinkId::new(link),
            anchor.as_ref(),
        )
        .await?;
    reply(ChildrenResponse {
        link_ids: page.link_ids.into_iter().map(LinkId::into_string).collect(),
        anchor_id: page.anchor.map(LinkId::into_string),
        more: page.more,
    })
}

async fn check_hashes(
    State(state): State<AppState>,
    Authed(ctx): Authed,
    Path((volume, link)): Path<(String, String)>,
    WireJson(body): WireJson<CheckHashesRequest>,
) -> Reply<CheckHashesResponse> {
    let result = state
        .drive
        .hash_availability(
            &ctx,
            &VolumeId::new(volume),
            &LinkId::new(link),
            &body.hashes,
        )
        .await?;
    reply(CheckHashesResponse {
        available_hashes: result.available,
        pending_hashes: result
            .pending
            .into_iter()
            .map(|pending| PendingHash {
                hash: pending.name_hash,
                revision_id: None,
                link_id: pending.link_id.into_string(),
                client_uid: None,
            })
            .collect(),
    })
}

async fn create_folder(
    State(state): State<AppState>,
    Authed(ctx): Authed,
    Path(volume): Path<String>,
    WireJson(body): WireJson<CreateFolderRequest>,
) -> Reply<CreateFolderResponse> {
    let id = state
        .drive
        .create_folder(&ctx, &VolumeId::new(volume), new_folder(body))
        .await?;
    reply(created_folder(id))
}

pub(super) fn new_folder(body: CreateFolderRequest) -> model::NewFolder {
    model::NewFolder {
        parent_id: LinkId::new(body.parent_link_id),
        name: body.name,
        name_hash: body.hash,
        node_key: body.node_key,
        node_passphrase: body.node_passphrase,
        node_passphrase_signature: body.node_passphrase_signature,
        signature_email: body.signature_email.unwrap_or_default(),
        node_hash_key: body.node_hash_key,
        xattr: body.xattr,
        visitor_session: None,
    }
}

pub(super) fn created_folder(id: LinkId) -> CreateFolderResponse {
    CreateFolderResponse {
        folder: CreatedId {
            id: id.into_string(),
        },
    }
}

async fn rename(
    State(state): State<AppState>,
    Authed(ctx): Authed,
    Path((volume, link)): Path<(String, String)>,
    WireJson(body): WireJson<RenameRequest>,
) -> Reply<Empty> {
    state
        .drive
        .rename(
            &ctx,
            &VolumeId::new(volume),
            &LinkId::new(link),
            rename_model(body),
        )
        .await?;
    reply(Empty {})
}

pub(super) fn rename_model(body: RenameRequest) -> model::Rename {
    model::Rename {
        name: body.name,
        name_hash: body.hash,
        name_signature_email: body.name_signature_email,
        original_hash: body.original_hash,
    }
}

async fn move_link(
    State(state): State<AppState>,
    Authed(ctx): Authed,
    Path((volume, link)): Path<(String, String)>,
    WireJson(body): WireJson<MoveRequest>,
) -> Reply<Empty> {
    if body.new_share_id.is_some() {
        return Err(ApiError::Domain(psh_domain::Error::invalid(
            "moving between shares is not supported",
        )));
    }
    state
        .drive
        .move_link(
            &ctx,
            &VolumeId::new(volume),
            model::Move {
                link_id: LinkId::new(link),
                new_parent_id: LinkId::new(body.parent_link_id),
                name: body.name,
                name_hash: body.hash,
                original_hash: body.original_hash,
                node_passphrase: body.node_passphrase,
                node_passphrase_signature: body.node_passphrase_signature,
                signature_email: body.signature_email,
                name_signature_email: body.name_signature_email,
            },
        )
        .await?;
    reply(Empty {})
}

async fn move_multiple(
    State(state): State<AppState>,
    Authed(ctx): Authed,
    Path(volume): Path<String>,
    WireJson(body): WireJson<MoveMultipleRequest>,
) -> ApiResult<Json<Ok<LinkResponses>>> {
    let parent = LinkId::new(body.parent_link_id);
    let changes = body
        .links
        .into_iter()
        .map(|item| model::Move {
            link_id: LinkId::new(item.link_id),
            new_parent_id: parent.clone(),
            name: item.name,
            name_hash: item.hash,
            original_hash: item.original_hash,
            node_passphrase: item.node_passphrase,
            // The batch names one signer for all anonymously signed links.
            signature_email: item
                .node_passphrase_signature
                .as_ref()
                .and(body.signature_email.clone()),
            node_passphrase_signature: item.node_passphrase_signature,
            name_signature_email: body.name_signature_email.clone(),
        })
        .collect();
    let outcomes = state
        .drive
        .move_many(&ctx, &VolumeId::new(volume), changes)
        .await?;
    Result::Ok(Json(per_link(outcomes)))
}

// ---- Events ---------------------------------------------------------------

async fn latest_event(
    State(state): State<AppState>,
    Authed(ctx): Authed,
    Path(volume): Path<String>,
) -> Reply<LatestEventResponse> {
    let id = state
        .drive
        .latest_event(&ctx, &VolumeId::new(volume))
        .await?;
    reply(LatestEventResponse {
        event_id: id.into_string(),
    })
}

async fn events(
    State(state): State<AppState>,
    Authed(ctx): Authed,
    Path((volume, cursor)): Path<(String, String)>,
) -> Reply<EventsResponse> {
    let page = state
        .drive
        .events(&ctx, &VolumeId::new(volume), &EventId::new(cursor))
        .await?;
    reply(EventsResponse {
        events: page
            .events
            .into_iter()
            .map(|event| Event {
                event_id: event.id.into_string(),
                event_type: event.kind as u8,
                link: EventLink {
                    link_id: event.link_id.into_string(),
                    parent_link_id: event.parent_id.map(LinkId::into_string),
                    is_shared: event.is_shared,
                    is_trashed: event.is_trashed,
                },
            })
            .collect(),
        convertible_external_invitations: Vec::new(),
        event_id: page.cursor.into_string(),
        more: page.more,
        refresh: page.refresh,
        disable_sdk_quota_checks: false,
    })
}
