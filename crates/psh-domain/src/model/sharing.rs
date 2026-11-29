//! Sharing a node with other users of the instance.
//!
//! A standard share is a share rooted at a node below a volume's root. Its
//! owner invites users; an accepted invitation makes a member. Every
//! secret involved is a key packet or signature made by clients: the server
//! stores them and splices key packets into messages (see [`crate::pgp`]).

use crate::ids::{
    AddressId, AddressKeyId, ExternalInvitationId, InvitationId, LinkId, MemberId, ShareId,
    ShareUrlId, UserId, VolumeId,
};
use crate::model::drive::LinkType;
use crate::time::UnixTime;

/// A member's or invitee's role, as Proton's permission mask: read 4,
/// write 2, admin 16.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Role {
    Viewer,
    Editor,
    Admin,
}

impl Role {
    pub fn from_permissions(mask: i64) -> Option<Self> {
        match mask {
            4 => Some(Self::Viewer),
            6 => Some(Self::Editor),
            22 => Some(Self::Admin),
            _ => None,
        }
    }

    pub fn permissions(self) -> u8 {
        match self {
            Self::Viewer => 4,
            Self::Editor => 6,
            Self::Admin => 22,
        }
    }

    pub fn can_write(self) -> bool {
        self >= Self::Editor
    }
}

/// A standard share to create on a node (upstream `CreateShareRequestDto`).
#[derive(Debug, Clone)]
pub struct NewShare {
    pub id: ShareId,
    pub volume_id: VolumeId,
    pub root_link_id: LinkId,
    pub address_id: AddressId,
    pub address_key_id: AddressKeyId,
    pub creator_email: String,
    pub armored_key: String,
    /// Encrypted to the root node's key and the owner's address key.
    pub passphrase: String,
    pub passphrase_signature: String,
    pub key_packets: ShareKeyPackets,
}

/// The shared node's passphrase and name session keys encrypted to the
/// share key (base64 PKESKs).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShareKeyPackets {
    pub passphrase: String,
    pub name: String,
}

/// A user's membership of a standard share.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Member {
    pub id: MemberId,
    pub share_id: ShareId,
    pub volume_id: VolumeId,
    /// The shared node.
    pub root_link_id: LinkId,
    pub root_link_type: LinkType,
    pub user_id: UserId,
    pub address_id: AddressId,
    pub email: String,
    pub inviter_email: String,
    pub role: Role,
    pub key_packet: String,
    pub key_packet_signature: String,
    pub session_key_signature: String,
    pub invited_at: UnixTime,
    pub created_at: UnixTime,
}

/// A pending invitation of a user of the instance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Invitation {
    pub id: InvitationId,
    pub share_id: ShareId,
    pub volume_id: VolumeId,
    pub root_link_id: LinkId,
    pub root_link_type: LinkType,
    pub inviter_email: String,
    pub invitee_email: String,
    pub invitee_user_id: UserId,
    pub invitee_address_id: AddressId,
    pub role: Role,
    /// The share passphrase's session key encrypted to the invitee's
    /// address key, and the inviter's signature over it.
    pub key_packet: String,
    pub key_packet_signature: String,
    pub created_at: UnixTime,
}

/// A pending invitation of someone without an account here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExternalInvitation {
    pub id: ExternalInvitationId,
    pub share_id: ShareId,
    pub inviter_address_id: AddressId,
    pub inviter_email: String,
    pub invitee_email: String,
    pub role: Role,
    pub signature: String,
    pub created_at: UnixTime,
}

/// A standard share as its owner lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnShare {
    pub share_id: ShareId,
    pub root_link_id: LinkId,
    /// The share's public link, if it has one.
    pub url_id: Option<ShareUrlId>,
}
