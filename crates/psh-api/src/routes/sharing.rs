//! `drive/*` sharing: standard shares, invitations, members and the
//! shared-with-me and shared-by-me listings.

use axum::Router;
use axum::extract::rejection::QueryRejection;
use axum::extract::{Path, Query, RawQuery, State};
use axum::routing::{get, post, put};
use psh_domain::ids::{
    AddressId, ExternalInvitationId, InvitationId, LinkId, MemberId, ShareId, VolumeId,
};
use psh_domain::model::drive::LinkType;
use psh_domain::model::sharing::{self as model, Role};
use psh_domain::services::sharing::{ExternalInviteRequest, InviteRequest, ShareRequest};
use psh_wire::envelope::Empty;
use psh_wire::sharing::{
    AcceptRequest, AnchorQuery, CreateShareRequest, CreateShareResponse, CreatedShare,
    DeleteShareQuery, EditorsCanShareRequest, ExternalInvitation, ExternalInvitationResponse,
    ExternalInvitationsResponse, IncomingInvitation, IncomingInvitationItem,
    IncomingInvitationsResponse, InvitationDetailsResponse, InvitationLink, InvitationResponse,
    InvitationShare, InvitationsResponse, LinkAccessQuery, LinkAccessResponse, LinkMembership,
    MembersResponse, PermissionsRequest, ShareInvitation, ShareMember, SharedAlbum,
    SharedAlbumsResponse, SharedByMeLink, SharedByMeResponse, SharedWithMeLink,
    SharedWithMeResponse,
};

use super::drive::{Reply, reply};
use crate::error::{ApiError, ApiResult};
use crate::extract::{Authed, WireJson};
use crate::state::AppState;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/drive/volumes/{volume}/shares", post(create_share))
        .route("/drive/shares/{share}", axum::routing::delete(delete_share))
        .route(
            "/drive/shares/{share}/editors-can-share",
            put(set_editors_can_share),
        )
        .route("/drive/v2/volumes/{volume}/shares", get(shared_by_me))
        .route("/drive/v2/sharedwithme", get(shared_with_me))
        .route("/drive/photos/albums/shared-with-me", get(shared_albums))
        .route(
            "/drive/v2/shares/{share}/invitations",
            get(invitations).post(invite),
        )
        .route(
            "/drive/v2/shares/{share}/invitations/{invitation}",
            put(update_invitation).delete(delete_invitation),
        )
        .route("/drive/v2/shares/{share}/members", get(members))
        .route(
            "/drive/v2/shares/{share}/members/{member}",
            put(update_member).delete(delete_member),
        )
        .route(
            "/drive/v2/shares/{share}/external-invitations",
            get(external_invitations).post(invite_external),
        )
        .route(
            "/drive/v2/shares/{share}/external-invitations/{invitation}",
            axum::routing::delete(delete_external_invitation),
        )
        .route("/drive/v2/shares/invitations", get(incoming))
        .route("/drive/v2/user-link-access", get(link_access))
        .route("/drive/v2/shares/invitations/{invitation}", get(invitation))
        .route(
            "/drive/v2/shares/invitations/{invitation}/accept",
            post(accept),
        )
        .route(
            "/drive/v2/shares/invitations/{invitation}/reject",
            post(reject),
        )
}

// ---- Mapping --------------------------------------------------------------

fn role(permissions: i64) -> ApiResult<Role> {
    Role::from_permissions(permissions).ok_or_else(|| {
        ApiError::BadRequest(format!(
            "Permissions must be 4 (viewer), 6 (editor) or 22 (admin), not {permissions}"
        ))
    })
}

/// Upstream `ShareTargetType`: `1` folder, `2` file, `3` album.
fn target_type(kind: LinkType) -> u8 {
    match kind {
        LinkType::Folder => 1,
        LinkType::File => 2,
        LinkType::Album => 3,
    }
}

fn anchor_query(query: Result<Query<AnchorQuery>, QueryRejection>) -> ApiResult<Option<String>> {
    let Query(query) = query.map_err(|r| ApiError::BadRequest(r.body_text()))?;
    Ok(query.anchor_id.filter(|a| !a.is_empty()))
}

pub(super) fn membership_wire(member: model::Member) -> LinkMembership {
    LinkMembership {
        share_id: member.share_id.into_string(),
        membership_id: member.id.into_string(),
        permissions: member.role.permissions(),
        invite_time: member.invited_at.0,
        inviter_email: member.inviter_email,
        member_share_passphrase_key_packet: member.key_packet,
        inviter_share_passphrase_key_packet_signature: member.key_packet_signature,
        invitee_share_passphrase_session_key_signature: member.session_key_signature,
    }
}

fn invitation_wire(invitation: model::Invitation) -> ShareInvitation {
    ShareInvitation {
        invitation_id: invitation.id.into_string(),
        inviter_email: invitation.inviter_email,
        invitee_email: invitation.invitee_email,
        permissions: invitation.role.permissions(),
        key_packet: invitation.key_packet,
        key_packet_signature: invitation.key_packet_signature,
        create_time: invitation.created_at.0,
    }
}

fn member_wire(member: model::Member) -> ShareMember {
    ShareMember {
        member_id: member.id.into_string(),
        inviter_email: member.inviter_email,
        email: member.email,
        permissions: member.role.permissions(),
        key_packet: member.key_packet,
        key_packet_signature: member.key_packet_signature,
        session_key_signature: member.session_key_signature,
        create_time: member.created_at.0,
    }
}

fn external_wire(invitation: model::ExternalInvitation) -> ExternalInvitation {
    ExternalInvitation {
        external_invitation_id: invitation.id.into_string(),
        inviter_email: invitation.inviter_email,
        invitee_email: invitation.invitee_email,
        permissions: invitation.role.permissions(),
        external_invitation_signature: invitation.signature,
        create_time: invitation.created_at.0,
        state: 1,
    }
}

// ---- Shares ---------------------------------------------------------------

async fn create_share(
    State(state): State<AppState>,
    Authed(ctx): Authed,
    Path(volume): Path<String>,
    WireJson(body): WireJson<CreateShareRequest>,
) -> Reply<CreateShareResponse> {
    let id = state
        .sharing
        .create_share(
            &ctx,
            &VolumeId::new(volume),
            ShareRequest {
                root_link_id: LinkId::new(body.root_link_id),
                address_id: AddressId::new(body.address_id),
                share_key: body.share_key,
                share_passphrase: body.share_passphrase,
                share_passphrase_signature: body.share_passphrase_signature,
                passphrase_key_packet: body.passphrase_key_packet,
                name_key_packet: body.name_key_packet,
            },
        )
        .await?;
    reply(CreateShareResponse {
        share: CreatedShare {
            id: id.into_string(),
            editors_can_share: false,
        },
    })
}

async fn delete_share(
    State(state): State<AppState>,
    Authed(ctx): Authed,
    Path(share): Path<String>,
    query: Result<Query<DeleteShareQuery>, QueryRejection>,
) -> Reply<Empty> {
    let Query(query) = query.map_err(|r| ApiError::BadRequest(r.body_text()))?;
    state
        .sharing
        .delete_share(&ctx, &ShareId::new(share), query.force == 1)
        .await?;
    reply(Empty {})
}

async fn set_editors_can_share(
    State(state): State<AppState>,
    Authed(ctx): Authed,
    Path(share): Path<String>,
    WireJson(body): WireJson<EditorsCanShareRequest>,
) -> Reply<Empty> {
    state
        .sharing
        .set_editors_can_share(&ctx, &ShareId::new(share), body.value)
        .await?;
    reply(Empty {})
}

async fn shared_by_me(
    State(state): State<AppState>,
    Authed(ctx): Authed,
    Path(volume): Path<String>,
    query: Result<Query<AnchorQuery>, QueryRejection>,
) -> Reply<SharedByMeResponse> {
    let anchor = anchor_query(query)?.map(ShareId::new);
    let page = state
        .sharing
        .shared_by_me(&ctx, &VolumeId::new(volume), anchor.as_ref())
        .await?;
    reply(SharedByMeResponse {
        links: page
            .shares
            .into_iter()
            .map(|share| SharedByMeLink {
                share_id: share.share_id.into_string(),
                link_id: share.root_link_id.into_string(),
                context_share_id: None,
            })
            .collect(),
        anchor_id: page.anchor.map(ShareId::into_string),
        more: page.more,
    })
}

async fn shared_with_me(
    State(state): State<AppState>,
    Authed(ctx): Authed,
    query: Result<Query<AnchorQuery>, QueryRejection>,
) -> Reply<SharedWithMeResponse> {
    let anchor = anchor_query(query)?.map(MemberId::new);
    let page = state
        .sharing
        .shared_with_me(&ctx, None, anchor.as_ref())
        .await?;
    reply(SharedWithMeResponse {
        links: page
            .members
            .into_iter()
            .map(|member| SharedWithMeLink {
                volume_id: member.volume_id.into_string(),
                share_id: member.share_id.into_string(),
                link_id: member.root_link_id.into_string(),
                share_target_type: target_type(member.root_link_type),
            })
            .collect(),
        anchor_id: page.anchor.map(MemberId::into_string),
        more: page.more,
    })
}

async fn shared_albums(
    State(state): State<AppState>,
    Authed(ctx): Authed,
    query: Result<Query<AnchorQuery>, QueryRejection>,
) -> Reply<SharedAlbumsResponse> {
    let anchor = anchor_query(query)?.map(MemberId::new);
    let page = state
        .sharing
        .shared_with_me(&ctx, Some(LinkType::Album), anchor.as_ref())
        .await?;
    reply(SharedAlbumsResponse {
        albums: page
            .members
            .into_iter()
            .map(|member| SharedAlbum {
                volume_id: member.volume_id.into_string(),
                share_id: member.share_id.into_string(),
                link_id: member.root_link_id.into_string(),
            })
            .collect(),
        anchor_id: page.anchor.map(MemberId::into_string),
        more: page.more,
    })
}

// ---- Invitations and members ---------------------------------------------

async fn invitations(
    State(state): State<AppState>,
    Authed(ctx): Authed,
    Path(share): Path<String>,
) -> Reply<InvitationsResponse> {
    let invitations = state
        .sharing
        .invitations(&ctx, &ShareId::new(share))
        .await?;
    reply(InvitationsResponse {
        invitations: invitations.into_iter().map(invitation_wire).collect(),
    })
}

async fn invite(
    State(state): State<AppState>,
    Authed(ctx): Authed,
    Path(share): Path<String>,
    WireJson(body): WireJson<psh_wire::sharing::InviteRequest>,
) -> Reply<InvitationResponse> {
    let invitation = body.invitation;
    if invitation.external_invitation_id.is_some() {
        return Err(ApiError::Domain(psh_domain::Error::IncompatibleState(
            "converting external invitations is not supported".into(),
        )));
    }
    let created = state
        .sharing
        .invite(
            &ctx,
            &ShareId::new(share),
            InviteRequest {
                inviter_email: invitation.inviter_email,
                invitee_email: invitation.invitee_email,
                role: role(invitation.permissions)?,
                key_packet: invitation.key_packet,
                key_packet_signature: invitation.key_packet_signature,
            },
        )
        .await?;
    reply(InvitationResponse {
        invitation: invitation_wire(created),
    })
}

async fn update_invitation(
    State(state): State<AppState>,
    Authed(ctx): Authed,
    Path((share, invitation)): Path<(String, String)>,
    WireJson(body): WireJson<PermissionsRequest>,
) -> Reply<Empty> {
    state
        .sharing
        .update_invitation(
            &ctx,
            &ShareId::new(share),
            &InvitationId::new(invitation),
            role(body.permissions)?,
        )
        .await?;
    reply(Empty {})
}

async fn delete_invitation(
    State(state): State<AppState>,
    Authed(ctx): Authed,
    Path((share, invitation)): Path<(String, String)>,
) -> Reply<Empty> {
    state
        .sharing
        .delete_invitation(&ctx, &ShareId::new(share), &InvitationId::new(invitation))
        .await?;
    reply(Empty {})
}

async fn members(
    State(state): State<AppState>,
    Authed(ctx): Authed,
    Path(share): Path<String>,
) -> Reply<MembersResponse> {
    let members = state.sharing.members(&ctx, &ShareId::new(share)).await?;
    reply(MembersResponse {
        members: members.into_iter().map(member_wire).collect(),
    })
}

async fn update_member(
    State(state): State<AppState>,
    Authed(ctx): Authed,
    Path((share, member)): Path<(String, String)>,
    WireJson(body): WireJson<PermissionsRequest>,
) -> Reply<Empty> {
    state
        .sharing
        .update_member(
            &ctx,
            &ShareId::new(share),
            &MemberId::new(member),
            role(body.permissions)?,
        )
        .await?;
    reply(Empty {})
}

async fn delete_member(
    State(state): State<AppState>,
    Authed(ctx): Authed,
    Path((share, member)): Path<(String, String)>,
) -> Reply<Empty> {
    state
        .sharing
        .delete_member(&ctx, &ShareId::new(share), &MemberId::new(member))
        .await?;
    reply(Empty {})
}

async fn external_invitations(
    State(state): State<AppState>,
    Authed(ctx): Authed,
    Path(share): Path<String>,
) -> Reply<ExternalInvitationsResponse> {
    let invitations = state
        .sharing
        .external_invitations(&ctx, &ShareId::new(share))
        .await?;
    reply(ExternalInvitationsResponse {
        external_invitations: invitations.into_iter().map(external_wire).collect(),
    })
}

async fn invite_external(
    State(state): State<AppState>,
    Authed(ctx): Authed,
    Path(share): Path<String>,
    WireJson(body): WireJson<psh_wire::sharing::ExternalInviteRequest>,
) -> Reply<ExternalInvitationResponse> {
    let invitation = body.external_invitation;
    let created = state
        .sharing
        .invite_external(
            &ctx,
            &ShareId::new(share),
            ExternalInviteRequest {
                inviter_address_id: AddressId::new(invitation.inviter_address_id),
                invitee_email: invitation.invitee_email,
                role: role(invitation.permissions)?,
                signature: invitation.external_invitation_signature,
            },
        )
        .await?;
    reply(ExternalInvitationResponse {
        external_invitation: external_wire(created),
    })
}

async fn delete_external_invitation(
    State(state): State<AppState>,
    Authed(ctx): Authed,
    Path((share, invitation)): Path<(String, String)>,
) -> Reply<Empty> {
    state
        .sharing
        .delete_external_invitation(
            &ctx,
            &ShareId::new(share),
            &ExternalInvitationId::new(invitation),
        )
        .await?;
    reply(Empty {})
}

// ---- Invitee side ---------------------------------------------------------

/// All pending invitations fit one page: a user has few.
async fn incoming(
    State(state): State<AppState>,
    Authed(ctx): Authed,
    query: Result<Query<AnchorQuery>, QueryRejection>,
    RawQuery(raw): RawQuery,
) -> Reply<IncomingInvitationsResponse> {
    if anchor_query(query)?.is_some() {
        return reply(IncomingInvitationsResponse {
            invitations: Vec::new(),
            more: false,
            anchor_id: None,
        });
    }
    let wanted = share_target_types(raw.as_deref())?;
    let invitations = state.sharing.incoming(&ctx).await?;
    reply(IncomingInvitationsResponse {
        invitations: invitations
            .into_iter()
            .map(incoming_item)
            .filter(|item| {
                wanted
                    .as_ref()
                    .is_none_or(|w| w.contains(&item.share_target_type))
            })
            .collect(),
        more: false,
        anchor_id: None,
    })
}

/// `GET v2/user-link-access?VolumeID=…&LinkID=…`
async fn link_access(
    State(state): State<AppState>,
    Authed(ctx): Authed,
    query: Result<Query<LinkAccessQuery>, QueryRejection>,
) -> Reply<LinkAccessResponse> {
    let Query(query) = query.map_err(|r| ApiError::BadRequest(r.body_text()))?;
    let (Some(volume), Some(link)) = (
        query.volume_id.filter(|v| !v.is_empty()),
        query.link_id.filter(|l| !l.is_empty()),
    ) else {
        return Err(ApiError::BadRequest(
            "VolumeID and LinkID are required".into(),
        ));
    };
    let invitations = state
        .sharing
        .link_access(&ctx, &VolumeId::new(volume), &LinkId::new(link))
        .await?;
    reply(LinkAccessResponse {
        context_share: None,
        invitations: invitations.into_iter().map(incoming_item).collect(),
    })
}

fn incoming_item(invitation: model::Invitation) -> IncomingInvitationItem {
    IncomingInvitationItem {
        invitation_id: invitation.id.into_string(),
        volume_id: invitation.volume_id.into_string(),
        share_id: invitation.share_id.into_string(),
        share_target_type: target_type(invitation.root_link_type),
    }
}

/// The `ShareTargetTypes[]` filter of a listing (repeated, so not a serde
/// query field), or `None` when the client sent none: then everything is
/// listed, as before the filter existed.
fn share_target_types(raw: Option<&str>) -> ApiResult<Option<Vec<u8>>> {
    let mut wanted = Vec::new();
    for pair in raw.unwrap_or_default().split('&') {
        let Some((key, value)) = pair.split_once('=') else {
            continue;
        };
        if matches!(
            key,
            "ShareTargetTypes[]" | "ShareTargetTypes%5B%5D" | "ShareTargetTypes"
        ) {
            let kind = value.parse().map_err(|_| {
                ApiError::BadRequest(format!("bad ShareTargetTypes value {value:?}"))
            })?;
            wanted.push(kind);
        }
    }
    Ok((!wanted.is_empty()).then_some(wanted))
}

async fn invitation(
    State(state): State<AppState>,
    Authed(ctx): Authed,
    Path(invitation): Path<String>,
) -> Reply<InvitationDetailsResponse> {
    let details = state
        .sharing
        .invitation(&ctx, &InvitationId::new(invitation))
        .await?;
    let invitation = details.invitation;
    let link = details.link;
    reply(InvitationDetailsResponse {
        share: InvitationShare {
            share_id: details.share.id.into_string(),
            volume_id: details.share.volume_id.into_string(),
            share_key: details.share.armored_key,
            passphrase: details.share.passphrase,
            creator_email: details.share.creator_email,
            share_target_type: target_type(link.kind),
        },
        link: InvitationLink {
            link_id: link.id.into_string(),
            kind: link.kind as u8,
            mime_type: link.file.map(|f| f.media_type),
            name: link.name,
        },
        invitation: IncomingInvitation {
            invitation_id: invitation.id.into_string(),
            inviter_email: invitation.inviter_email,
            invitee_email: invitation.invitee_email,
            permissions: invitation.role.permissions(),
            key_packet: invitation.key_packet,
            key_packet_signature: invitation.key_packet_signature,
            create_time: invitation.created_at.0,
        },
    })
}

async fn accept(
    State(state): State<AppState>,
    Authed(ctx): Authed,
    Path(invitation): Path<String>,
    WireJson(body): WireJson<AcceptRequest>,
) -> Reply<Empty> {
    state
        .sharing
        .accept(
            &ctx,
            &InvitationId::new(invitation),
            &body.session_key_signature,
        )
        .await?;
    reply(Empty {})
}

async fn reject(
    State(state): State<AppState>,
    Authed(ctx): Authed,
    Path(invitation): Path<String>,
) -> Reply<Empty> {
    state
        .sharing
        .reject(&ctx, &InvitationId::new(invitation))
        .await?;
    reply(Empty {})
}
