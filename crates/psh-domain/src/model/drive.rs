//! Drive entities: volumes, shares, links (nodes) and volume events.
//!
//! The tree is end-to-end encrypted. Names, keys, passphrases, extended
//! attributes and signatures are armored OpenPGP produced by clients; the
//! server stores them verbatim. What it does see in the clear is structure:
//! which link is in which folder, link types and states, timestamps, and each
//! name's HMAC (`name_hash`), which is what makes sibling names unique
//! without revealing them.

use crate::ids::{AddressId, AddressKeyId, EventId, LinkId, ShareId, UserId, VolumeId};
use crate::time::UnixTime;

/// Proton's `VolumeType`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VolumeType {
    /// My Files.
    Regular = 1,
    Photos = 2,
}

/// Proton's `VolumeState`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VolumeState {
    Active = 1,
    /// Its share key was encrypted to account keys that no longer exist.
    Locked = 3,
}

#[derive(Debug, Clone)]
pub struct Volume {
    pub id: VolumeId,
    pub user_id: UserId,
    pub kind: VolumeType,
    pub state: VolumeState,
    pub created_at: UnixTime,
    pub modified_at: UnixTime,
    /// Bytes of block storage the volume holds.
    pub used_space: i64,
    /// The volume's root share.
    pub share_id: ShareId,
    pub root_link_id: LinkId,
}

/// Proton's `ShareType`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShareType {
    /// The root share of a volume.
    Main = 1,
    Standard = 2,
    Device = 3,
    Photos = 4,
}

/// A share: an entry point into a volume with its own key. The share key is
/// locked with a passphrase encrypted to an address key of the owner.
#[derive(Debug, Clone)]
pub struct Share {
    pub id: ShareId,
    pub volume_id: VolumeId,
    pub kind: ShareType,
    pub root_link_id: LinkId,
    pub creator_email: String,
    pub address_id: AddressId,
    pub address_key_id: AddressKeyId,
    pub armored_key: String,
    pub passphrase: String,
    pub passphrase_signature: String,
    pub created_at: UnixTime,
    pub modified_at: UnixTime,
}

/// Proton's `NodeType`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkType {
    Folder = 1,
    File = 2,
}

/// Proton's `LinkState`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkState {
    /// A file whose first revision is not committed yet.
    Draft = 0,
    Active = 1,
    Trashed = 2,
}

impl LinkState {
    /// Whether a link in this state holds its name in its folder.
    pub fn holds_name(self) -> bool {
        matches!(self, LinkState::Draft | LinkState::Active)
    }
}

/// A node of the tree.
#[derive(Debug, Clone)]
pub struct Link {
    pub id: LinkId,
    pub volume_id: VolumeId,
    /// `None` for the root folder of a share.
    pub parent_id: Option<LinkId>,
    pub kind: LinkType,
    pub state: LinkState,
    pub created_at: UnixTime,
    pub modified_at: UnixTime,
    pub trashed_at: Option<UnixTime>,
    /// Encrypted to the parent's node key (the share key for a root).
    pub name: String,
    /// Lowercase hex HMAC-SHA256 of the name under the parent's hash key.
    /// `None` for a root.
    pub name_hash: Option<String>,
    pub node_key: String,
    pub node_passphrase: String,
    pub node_passphrase_signature: String,
    pub signature_email: Option<String>,
    pub name_signature_email: Option<String>,
    /// Folder-only properties; `Some` exactly when `kind` is `Folder`.
    pub folder: Option<FolderProperties>,
}

#[derive(Debug, Clone)]
pub struct FolderProperties {
    /// The key children's name hashes are computed with, encrypted to the
    /// folder's own node key.
    pub node_hash_key: String,
    /// Encrypted extended attributes (modification time).
    pub xattr: Option<String>,
}

/// A volume with its root share and root folder, created together.
#[derive(Debug, Clone)]
pub struct NewVolume {
    pub volume: Volume,
    pub share: Share,
    pub root: Link,
}

/// Proton's `EventType` for volume events.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EventType {
    Delete = 0,
    Create = 1,
    /// Moved, trashed, restored, or new content.
    Update = 2,
    /// Renamed or otherwise re-described.
    UpdateMetadata = 3,
}

/// One entry of a volume's event stream. Records which link changed, not
/// how: clients refetch the link.
#[derive(Debug, Clone)]
pub struct Event {
    pub id: EventId,
    pub kind: EventType,
    pub link_id: LinkId,
    pub parent_id: Option<LinkId>,
    pub is_trashed: bool,
    pub is_shared: bool,
    pub created_at: UnixTime,
}

/// A page of events after a cursor.
#[derive(Debug, Clone)]
pub struct EventPage {
    pub events: Vec<Event>,
    /// Where the next page starts: the last event returned, or the cursor
    /// itself when there was nothing new.
    pub cursor: EventId,
    pub more: bool,
    /// The cursor is unknown (never issued, or older than retention). The
    /// client must resync; `cursor` is the latest event.
    pub refresh: bool,
}

/// A folder to create.
#[derive(Debug, Clone)]
pub struct NewFolder {
    pub parent_id: LinkId,
    pub name: String,
    pub name_hash: String,
    pub node_key: String,
    pub node_passphrase: String,
    pub node_passphrase_signature: String,
    pub signature_email: String,
    pub node_hash_key: String,
    pub xattr: Option<String>,
}

/// A new name for a link, in the same folder.
#[derive(Debug, Clone)]
pub struct Rename {
    pub name: String,
    pub name_hash: String,
    pub name_signature_email: Option<String>,
    /// The hash the client believes the link has now. A mismatch means the
    /// client raced another change and must refetch.
    pub original_hash: Option<String>,
}

/// A link's new place: a new parent, with the name and passphrase
/// re-encrypted to it.
#[derive(Debug, Clone)]
pub struct Move {
    pub link_id: LinkId,
    pub new_parent_id: LinkId,
    pub name: String,
    pub name_hash: String,
    pub original_hash: Option<String>,
    pub node_passphrase: String,
    /// Only for links signed anonymously, which the mover signs afresh.
    pub node_passphrase_signature: Option<String>,
    pub signature_email: Option<String>,
    pub name_signature_email: Option<String>,
}

/// A name hash held by a draft in a folder.
#[derive(Debug, Clone)]
pub struct PendingHash {
    pub name_hash: String,
    pub link_id: LinkId,
}

/// The result of asking which names are free in a folder.
#[derive(Debug, Clone, Default)]
pub struct HashAvailability {
    pub available: Vec<String>,
    pub pending: Vec<PendingHash>,
}
