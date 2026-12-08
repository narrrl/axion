//! Sharing with other users: standard shares, invitations and members.
//!
//! Shapes follow the SDK DTOs in
//! `proton-sdk-rs/crates/proton-drive-rs/src/dtos.rs` and the upstream
//! schema `driveTypes.ts` (`CreateShareRequestDto`, `InviteProtonUserRequestDto`,
//! `PendingInvitationResponseDto`, `SharedWithMeResponseDto2` and the
//! like).

use serde::{Deserialize, Serialize};

// ---- Link details ---------------------------------------------------------

/// The `Sharing` block of a shared node (upstream `SharingDto`; SDK
/// `LinkSharingDto`).
#[derive(Debug, Serialize)]
pub struct LinkSharing {
    #[serde(rename = "ShareID")]
    pub share_id: String,
    /// Set once the node has a public link.
    #[serde(rename = "ShareURLID")]
    pub share_url_id: Option<String>,
}

/// The `Membership` block of a shared node the caller is a member of
/// (upstream `MembershipDto`; SDK `ShareMembershipSummaryDto`).
#[derive(Debug, Serialize)]
pub struct LinkMembership {
    #[serde(rename = "ShareID")]
    pub share_id: String,
    #[serde(rename = "MembershipID")]
    pub membership_id: String,
    #[serde(rename = "Permissions")]
    pub permissions: u8,
    #[serde(rename = "InviteTime")]
    pub invite_time: i64,
    #[serde(rename = "InviterEmail")]
    pub inviter_email: String,
    #[serde(rename = "MemberSharePassphraseKeyPacket")]
    pub member_share_passphrase_key_packet: String,
    #[serde(rename = "InviterSharePassphraseKeyPacketSignature")]
    pub inviter_share_passphrase_key_packet_signature: String,
    #[serde(rename = "InviteeSharePassphraseSessionKeySignature")]
    pub invitee_share_passphrase_session_key_signature: String,
}

// ---- Shares ---------------------------------------------------------------

/// `POST volumes/{id}/shares` (upstream `CreateShareRequestDto`; SDK
/// `CreateShareRequest`).
#[derive(Debug, Deserialize)]
pub struct CreateShareRequest {
    #[serde(rename = "RootLinkID")]
    pub root_link_id: String,
    #[serde(rename = "AddressID")]
    pub address_id: String,
    /// Deprecated upstream; the SDK sends "New Share".
    #[serde(rename = "Name", default)]
    pub name: Option<String>,
    #[serde(rename = "ShareKey")]
    pub share_key: String,
    #[serde(rename = "SharePassphrase")]
    pub share_passphrase: String,
    #[serde(rename = "SharePassphraseSignature")]
    pub share_passphrase_signature: String,
    #[serde(rename = "PassphraseKeyPacket")]
    pub passphrase_key_packet: String,
    #[serde(rename = "NameKeyPacket")]
    pub name_key_packet: String,
}

/// Upstream `CreateShareResponseDto`; SDK `CreateShareResponse`.
#[derive(Debug, Serialize)]
pub struct CreateShareResponse {
    #[serde(rename = "Share")]
    pub share: CreatedShare,
}

#[derive(Debug, Serialize)]
pub struct CreatedShare {
    #[serde(rename = "ID")]
    pub id: String,
    #[serde(rename = "EditorsCanShare")]
    pub editors_can_share: bool,
}

// ---- Invitations ----------------------------------------------------------

/// `POST v2/shares/{id}/invitations` (SDK `InviteProtonUserRequest`).
#[derive(Debug, Deserialize)]
pub struct InviteRequest {
    #[serde(rename = "Invitation")]
    pub invitation: NewInvitation,
    #[serde(rename = "EmailDetails", default)]
    pub email_details: Option<EmailDetails>,
}

/// SDK `InviteProtonUserInvitationDto`.
#[derive(Debug, Deserialize)]
pub struct NewInvitation {
    #[serde(rename = "InviterEmail")]
    pub inviter_email: String,
    #[serde(rename = "InviteeEmail")]
    pub invitee_email: String,
    #[serde(rename = "Permissions")]
    pub permissions: i64,
    #[serde(rename = "KeyPacket")]
    pub key_packet: String,
    #[serde(rename = "KeyPacketSignature")]
    pub key_packet_signature: String,
    #[serde(rename = "ExternalInvitationID", default)]
    pub external_invitation_id: Option<String>,
}

/// An invitation email's extras. This server sends no email.
#[derive(Debug, Default, Deserialize)]
pub struct EmailDetails {
    #[serde(rename = "Message", default)]
    pub message: Option<String>,
    #[serde(rename = "ItemName", default)]
    pub item_name: Option<String>,
}

/// SDK `InviteProtonUserResponse`.
#[derive(Debug, Serialize)]
pub struct InvitationResponse {
    #[serde(rename = "Invitation")]
    pub invitation: ShareInvitation,
}

/// SDK `ShareInvitationsResponse`.
#[derive(Debug, Serialize)]
pub struct InvitationsResponse {
    #[serde(rename = "Invitations")]
    pub invitations: Vec<ShareInvitation>,
}

/// Upstream `InvitationResponseDto`; SDK `ShareInvitationDto`.
#[derive(Debug, Serialize)]
pub struct ShareInvitation {
    #[serde(rename = "InvitationID")]
    pub invitation_id: String,
    #[serde(rename = "InviterEmail")]
    pub inviter_email: String,
    #[serde(rename = "InviteeEmail")]
    pub invitee_email: String,
    #[serde(rename = "Permissions")]
    pub permissions: u8,
    #[serde(rename = "KeyPacket")]
    pub key_packet: String,
    #[serde(rename = "KeyPacketSignature")]
    pub key_packet_signature: String,
    #[serde(rename = "CreateTime")]
    pub create_time: i64,
}

/// `PUT v2/shares/{id}/invitations/{id}` and `…/members/{id}` (SDK
/// `UpdatePermissionsRequest`).
#[derive(Debug, Deserialize)]
pub struct PermissionsRequest {
    #[serde(rename = "Permissions")]
    pub permissions: i64,
}

/// `DELETE shares/{id}` query (upstream `delete_drive-shares-{shareID}`).
#[derive(Debug, Default, Deserialize)]
pub struct DeleteShareQuery {
    /// `1` deletes members, invitations and URLs with the share.
    #[serde(rename = "Force", default)]
    pub force: u8,
}

/// `PUT shares/{id}/editors-can-share` (upstream
/// `UpdateShareEditorsCanShareRequestDto`).
#[derive(Debug, Deserialize)]
pub struct EditorsCanShareRequest {
    #[serde(rename = "Value")]
    pub value: bool,
}

// ---- Members --------------------------------------------------------------

/// SDK `ShareMembersResponse`.
#[derive(Debug, Serialize)]
pub struct MembersResponse {
    #[serde(rename = "Members")]
    pub members: Vec<ShareMember>,
}

/// Upstream `MemberResponseDto2`; SDK `ShareMemberDto`.
#[derive(Debug, Serialize)]
pub struct ShareMember {
    #[serde(rename = "MemberID")]
    pub member_id: String,
    #[serde(rename = "InviterEmail")]
    pub inviter_email: String,
    #[serde(rename = "Email")]
    pub email: String,
    #[serde(rename = "Permissions")]
    pub permissions: u8,
    #[serde(rename = "KeyPacket")]
    pub key_packet: String,
    #[serde(rename = "KeyPacketSignature")]
    pub key_packet_signature: String,
    #[serde(rename = "SessionKeySignature")]
    pub session_key_signature: String,
    #[serde(rename = "CreateTime")]
    pub create_time: i64,
}

// ---- External invitations -------------------------------------------------

/// `POST v2/shares/{id}/external-invitations` (SDK
/// `InviteExternalUserRequest`).
#[derive(Debug, Deserialize)]
pub struct ExternalInviteRequest {
    #[serde(rename = "ExternalInvitation")]
    pub external_invitation: NewExternalInvitation,
    #[serde(rename = "EmailDetails", default)]
    pub email_details: Option<EmailDetails>,
}

/// SDK `ExternalInvitationDto`.
#[derive(Debug, Deserialize)]
pub struct NewExternalInvitation {
    #[serde(rename = "InviterAddressID")]
    pub inviter_address_id: String,
    #[serde(rename = "InviteeEmail")]
    pub invitee_email: String,
    #[serde(rename = "Permissions")]
    pub permissions: i64,
    #[serde(rename = "ExternalInvitationSignature")]
    pub external_invitation_signature: String,
}

/// SDK `InviteExternalUserResponse`.
#[derive(Debug, Serialize)]
pub struct ExternalInvitationResponse {
    #[serde(rename = "ExternalInvitation")]
    pub external_invitation: ExternalInvitation,
}

/// SDK `ExternalInvitationsResponse`.
#[derive(Debug, Serialize)]
pub struct ExternalInvitationsResponse {
    #[serde(rename = "ExternalInvitations")]
    pub external_invitations: Vec<ExternalInvitation>,
}

/// Upstream `ExternalInvitationResponseDto`.
#[derive(Debug, Serialize)]
pub struct ExternalInvitation {
    #[serde(rename = "ExternalInvitationID")]
    pub external_invitation_id: String,
    #[serde(rename = "InviterEmail")]
    pub inviter_email: String,
    #[serde(rename = "InviteeEmail")]
    pub invitee_email: String,
    #[serde(rename = "Permissions")]
    pub permissions: u8,
    #[serde(rename = "ExternalInvitationSignature")]
    pub external_invitation_signature: String,
    #[serde(rename = "CreateTime")]
    pub create_time: i64,
    /// `1` pending.
    #[serde(rename = "State")]
    pub state: u8,
}

// ---- Invitee side ---------------------------------------------------------

/// `GET v2/shares/invitations` (SDK `InvitationsListResponse`).
#[derive(Debug, Serialize)]
pub struct IncomingInvitationsResponse {
    #[serde(rename = "Invitations")]
    pub invitations: Vec<IncomingInvitationItem>,
    #[serde(rename = "More")]
    pub more: bool,
    #[serde(rename = "AnchorID")]
    pub anchor_id: Option<String>,
}

/// SDK `InvitationListItemDto`.
#[derive(Debug, Serialize)]
pub struct IncomingInvitationItem {
    #[serde(rename = "InvitationID")]
    pub invitation_id: String,
    #[serde(rename = "VolumeID")]
    pub volume_id: String,
    #[serde(rename = "ShareID")]
    pub share_id: String,
    /// `1` folder, `2` file, `3` album.
    #[serde(rename = "ShareTargetType")]
    pub share_target_type: u8,
}

/// `GET v2/user-link-access` (upstream `LinkAccessesResponseDto`; SDK
/// `UserLinkAccessResponse`): the caller's pending invitations that grant
/// access to a link, directly or through an ancestor. `ContextShare` is the
/// share the caller already reaches the link through; this server leaves it
/// null, which the schema allows.
#[derive(Debug, Serialize)]
pub struct LinkAccessResponse {
    #[serde(rename = "ContextShare")]
    pub context_share: Option<()>,
    #[serde(rename = "Invitations")]
    pub invitations: Vec<IncomingInvitationItem>,
}

/// Query of `GET v2/user-link-access` (upstream
/// `get_drive-v2-user-link-access`). `ShareID` is accepted and ignored.
#[derive(Debug, Default, Deserialize)]
pub struct LinkAccessQuery {
    #[serde(rename = "VolumeID", default)]
    pub volume_id: Option<String>,
    #[serde(rename = "LinkID", default)]
    pub link_id: Option<String>,
}

/// `GET v2/shares/invitations/{id}` (upstream
/// `PendingInvitationResponseDto`; SDK `InvitationDetailsResponse`).
#[derive(Debug, Serialize)]
pub struct InvitationDetailsResponse {
    #[serde(rename = "Invitation")]
    pub invitation: IncomingInvitation,
    #[serde(rename = "Share")]
    pub share: InvitationShare,
    #[serde(rename = "Link")]
    pub link: InvitationLink,
}

#[derive(Debug, Serialize)]
pub struct IncomingInvitation {
    #[serde(rename = "InvitationID")]
    pub invitation_id: String,
    #[serde(rename = "InviterEmail")]
    pub inviter_email: String,
    #[serde(rename = "InviteeEmail")]
    pub invitee_email: String,
    #[serde(rename = "Permissions")]
    pub permissions: u8,
    #[serde(rename = "KeyPacket")]
    pub key_packet: String,
    #[serde(rename = "KeyPacketSignature")]
    pub key_packet_signature: String,
    #[serde(rename = "CreateTime")]
    pub create_time: i64,
}

#[derive(Debug, Serialize)]
pub struct InvitationShare {
    #[serde(rename = "ShareID")]
    pub share_id: String,
    #[serde(rename = "VolumeID")]
    pub volume_id: String,
    #[serde(rename = "ShareKey")]
    pub share_key: String,
    /// Readable with the invitation's key packet.
    #[serde(rename = "Passphrase")]
    pub passphrase: String,
    #[serde(rename = "CreatorEmail")]
    pub creator_email: String,
    #[serde(rename = "ShareTargetType")]
    pub share_target_type: u8,
}

#[derive(Debug, Serialize)]
pub struct InvitationLink {
    #[serde(rename = "LinkID")]
    pub link_id: String,
    #[serde(rename = "Type")]
    pub kind: u8,
    #[serde(rename = "MIMEType")]
    pub mime_type: Option<String>,
    /// Readable with the share key.
    #[serde(rename = "Name")]
    pub name: String,
}

/// `POST v2/shares/invitations/{id}/accept` (SDK `AcceptInvitationRequest`).
#[derive(Debug, Deserialize)]
pub struct AcceptRequest {
    #[serde(rename = "SessionKeySignature")]
    pub session_key_signature: String,
}

// ---- Listings -------------------------------------------------------------

/// `AnchorID` paging of the listings.
#[derive(Debug, Default, Deserialize)]
pub struct AnchorQuery {
    #[serde(rename = "AnchorID", default)]
    pub anchor_id: Option<String>,
}

/// `GET v2/sharedwithme` (upstream `SharedWithMeResponseDto2`; SDK
/// `SharedWithMeResponse`).
#[derive(Debug, Serialize)]
pub struct SharedWithMeResponse {
    #[serde(rename = "Links")]
    pub links: Vec<SharedWithMeLink>,
    #[serde(rename = "AnchorID")]
    pub anchor_id: Option<String>,
    #[serde(rename = "More")]
    pub more: bool,
}

#[derive(Debug, Serialize)]
pub struct SharedWithMeLink {
    #[serde(rename = "VolumeID")]
    pub volume_id: String,
    #[serde(rename = "ShareID")]
    pub share_id: String,
    #[serde(rename = "LinkID")]
    pub link_id: String,
    #[serde(rename = "ShareTargetType")]
    pub share_target_type: u8,
}

/// `GET v2/volumes/{id}/shares` (SDK `SharedByMeResponse`).
#[derive(Debug, Serialize)]
pub struct SharedByMeResponse {
    #[serde(rename = "Links")]
    pub links: Vec<SharedByMeLink>,
    #[serde(rename = "AnchorID")]
    pub anchor_id: Option<String>,
    #[serde(rename = "More")]
    pub more: bool,
}

#[derive(Debug, Serialize)]
pub struct SharedByMeLink {
    #[serde(rename = "ShareID")]
    pub share_id: String,
    #[serde(rename = "LinkID")]
    pub link_id: String,
    #[serde(rename = "ContextShareID")]
    pub context_share_id: Option<String>,
}

/// `GET photos/albums/shared-with-me` (upstream `SharedWithMeResponseDto`;
/// SDK `SharedAlbumsResponse`, which pages on `AnchorID` and reads each
/// album's own volume).
#[derive(Debug, Serialize)]
pub struct SharedAlbumsResponse {
    #[serde(rename = "Albums")]
    pub albums: Vec<SharedAlbum>,
    #[serde(rename = "AnchorID")]
    pub anchor_id: Option<String>,
    #[serde(rename = "More")]
    pub more: bool,
}

/// SDK `SharedAlbumDto`.
#[derive(Debug, Serialize)]
pub struct SharedAlbum {
    #[serde(rename = "VolumeID")]
    pub volume_id: String,
    #[serde(rename = "ShareID")]
    pub share_id: String,
    #[serde(rename = "LinkID")]
    pub link_id: String,
}
