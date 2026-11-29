//! Drive entities: volumes, shares, links (nodes) and volume events.
//!
//! The tree is end-to-end encrypted. Names, keys, passphrases, extended
//! attributes and signatures are armored OpenPGP produced by clients; the
//! server stores them verbatim. What it does see in the clear is structure:
//! which link is in which folder, link types and states, timestamps, and each
//! name's HMAC (`name_hash`), which is what makes sibling names unique
//! without revealing them.

use crate::ids::{
    AddressId, AddressKeyId, BlockId, DeviceId, EventId, LinkId, RevisionId, ShareId, UserId,
    VolumeId,
};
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
    /// File-only properties; `Some` exactly when `kind` is `File`.
    pub file: Option<FileProperties>,
}

#[derive(Debug, Clone)]
pub struct FolderProperties {
    /// The key children's name hashes are computed with, encrypted to the
    /// folder's own node key.
    pub node_hash_key: String,
    /// Encrypted extended attributes (modification time).
    pub xattr: Option<String>,
}

#[derive(Debug, Clone)]
pub struct FileProperties {
    pub media_type: String,
    /// Base64 PKESK of the content key, addressed to the node key.
    pub content_key_packet: String,
    /// The node key's detached signature over the content key.
    pub content_key_packet_signature: String,
    /// `None` while the file is a draft.
    pub active_revision: Option<Revision>,
    /// Encrypted bytes of all sealed revisions.
    pub total_encrypted_size: i64,
    /// Set for a file on a photos volume once a revision was sealed with
    /// photo attributes.
    pub photo: Option<PhotoProperties>,
}

/// Proton's `TagType`. Clients send tags as their numbers; the server only
/// stores and filters on them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PhotoTag(u8);

impl PhotoTag {
    pub const FAVORITE: Self = Self(0);
    /// Highest tag Proton defines (`9`, RAW).
    const MAX: u8 = 9;

    pub fn new(raw: i64) -> Option<Self> {
        u8::try_from(raw)
            .ok()
            .filter(|tag| *tag <= Self::MAX)
            .map(Self)
    }

    pub fn get(self) -> u8 {
        self.0
    }
}

/// What a client records about a photo when it seals a revision of it
/// (upstream `PhotosAttributesDto`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PhotoAttributes {
    pub capture_time: UnixTime,
    /// Lowercase hex HMAC-SHA256 of the plaintext SHA-1 under the photos
    /// root's hash key.
    pub content_hash: String,
    /// The main photo, when this one is a related photo.
    pub main_photo_link_id: Option<LinkId>,
    pub tags: Vec<PhotoTag>,
}

/// A photo's properties as clients read them (upstream `PhotoFileDto`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PhotoProperties {
    pub capture_time: UnixTime,
    pub content_hash: String,
    pub main_photo_link_id: Option<LinkId>,
    /// Active photos whose main photo this is.
    pub related_photo_link_ids: Vec<LinkId>,
    pub tags: Vec<PhotoTag>,
}

/// A page request of the photos timeline.
#[derive(Debug, Clone)]
pub struct TimelineQuery {
    /// Newest first when `true`.
    pub descending: bool,
    pub limit: usize,
    /// Continue after this photo, the last of the previous page.
    pub after: Option<LinkId>,
    pub min_capture_time: Option<UnixTime>,
    pub tag: Option<PhotoTag>,
}

/// One entry of the photos timeline (upstream `PhotoListingItemResponse`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimelinePhoto {
    pub link_id: LinkId,
    pub capture_time: UnixTime,
    pub name_hash: String,
    pub content_hash: String,
    pub tags: Vec<PhotoTag>,
    pub related: Vec<RelatedPhoto>,
}

/// A related photo listed with its main photo (upstream
/// `PhotoListingRelatedItemResponse`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelatedPhoto {
    pub link_id: LinkId,
    pub capture_time: UnixTime,
    pub name_hash: String,
    pub content_hash: String,
}

/// A file on a photos volume whose name hash was asked about (upstream
/// `FoundDuplicate`). `content_hash` is `None` until the photo is sealed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PhotoDuplicate {
    pub link_id: LinkId,
    pub name_hash: String,
    pub content_hash: Option<String>,
    pub state: LinkState,
    /// The draft's or else the active revision.
    pub revision_id: Option<RevisionId>,
    /// The session that opened the draft, for a draft.
    pub client_uid: Option<String>,
}

/// Proton's `RevisionState`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RevisionState {
    /// Being uploaded; blocks can be added.
    Draft = 0,
    Active = 1,
    /// Superseded by a later revision; can be restored.
    Obsolete = 2,
}

/// One version of a file's content.
#[derive(Debug, Clone)]
pub struct Revision {
    pub id: RevisionId,
    pub link_id: LinkId,
    pub state: RevisionState,
    pub created_at: UnixTime,
    /// Encrypted bytes of the blocks and thumbnails; 0 until sealed.
    pub size: i64,
    /// The client session that opened the draft.
    pub client_uid: Option<String>,
    /// Signature over the manifest (thumbnail then block digests).
    pub manifest_signature: Option<String>,
    pub signature_email: Option<String>,
    /// Encrypted extended attributes: size, block sizes, SHA-1, mtime.
    pub xattr: Option<String>,
    pub thumbnails: Vec<Thumbnail>,
}

/// An encrypted content block of a revision.
#[derive(Debug, Clone)]
pub struct Block {
    pub id: BlockId,
    /// Where the payload is in the blob store. Copies share blobs.
    pub blob_id: BlockId,
    /// 1-based position in the file.
    pub index: u32,
    pub size: i64,
    /// Base64 SHA-256 of the encrypted payload.
    pub hash: String,
    /// The block's signature, encrypted to the node key.
    pub enc_signature: Option<String>,
    pub stored: bool,
}

/// An encrypted thumbnail of a revision.
#[derive(Debug, Clone)]
pub struct Thumbnail {
    pub id: BlockId,
    /// Where the payload is in the blob store. Copies share blobs.
    pub blob_id: BlockId,
    /// Proton's `ThumbnailType`: 1 preview, 2 HD preview, 3 photo.
    pub kind: u8,
    pub size: i64,
    /// Base64 SHA-256 of the encrypted payload.
    pub hash: String,
    pub stored: bool,
}

/// A file to create, as a draft with an empty draft revision.
#[derive(Debug, Clone)]
pub struct NewFile {
    pub parent_id: LinkId,
    pub name: String,
    pub name_hash: String,
    pub node_key: String,
    pub node_passphrase: String,
    pub node_passphrase_signature: String,
    pub signature_email: String,
    pub media_type: String,
    pub content_key_packet: String,
    pub content_key_packet_signature: String,
    pub client_uid: Option<String>,
    pub intended_size: Option<i64>,
}

/// A draft revision to open on an active file.
#[derive(Debug, Clone)]
pub struct NewRevision {
    pub id: RevisionId,
    /// The revision the client believes is active.
    pub current: RevisionId,
    pub client_uid: Option<String>,
    pub intended_size: Option<i64>,
}

/// A content block a client is about to upload.
#[derive(Debug, Clone)]
pub struct NewBlock {
    pub id: BlockId,
    pub index: u32,
    pub size: i64,
    pub hash: String,
    pub enc_signature: String,
    /// `verification code XOR ciphertext prefix`, checked on upload.
    pub verifier_token: Vec<u8>,
}

/// A thumbnail a client is about to upload.
#[derive(Debug, Clone)]
pub struct NewThumbnail {
    pub id: BlockId,
    pub kind: u8,
    pub size: i64,
    pub hash: String,
}

/// What the storage endpoint needs to accept a payload.
#[derive(Debug, Clone)]
pub struct BlockUpload {
    /// Where to store the payload.
    pub blob_id: BlockId,
    pub size: i64,
    pub hash: String,
    /// `Some` for content blocks.
    pub verifier_token: Option<Vec<u8>>,
    /// The file's content key packet, from which the verification code is
    /// derived.
    pub content_key_packet: String,
    /// Payloads are accepted only while the revision is a draft.
    pub revision_state: RevisionState,
}

/// What sealing a revision records.
#[derive(Debug, Clone)]
pub struct Seal {
    pub manifest_signature: String,
    pub signature_email: String,
    pub xattr: Option<String>,
    /// Recorded only for files on a photos volume.
    pub photo: Option<PhotoAttributes>,
}

/// A whole revision's content at once, payloads already stored: the
/// small-upload path, where one request creates and seals.
#[derive(Debug, Clone)]
pub struct SealedContent {
    pub blocks: Vec<NewBlock>,
    pub thumbnails: Vec<NewThumbnail>,
    pub seal: Seal,
}

/// Whose name or draft is in the way of a create. Sent back to clients so
/// they can resolve it, e.g. delete their own abandoned draft.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Conflict {
    pub link_id: LinkId,
    pub active_revision: Option<RevisionId>,
    pub draft_revision: Option<RevisionId>,
    pub draft_client_uid: Option<String>,
}

impl Conflict {
    pub fn link(link_id: LinkId) -> Self {
        Self {
            link_id,
            active_revision: None,
            draft_revision: None,
            draft_client_uid: None,
        }
    }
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

/// A copy of a link, with its content or subtree, under a new parent. As
/// for a move, the passphrase is rewrapped and the name re-encrypted to the
/// new parent; the node keys stay the same.
#[derive(Debug, Clone)]
pub struct Copy {
    pub link_id: LinkId,
    pub target_parent_id: LinkId,
    pub name: String,
    pub name_hash: String,
    pub node_passphrase: String,
    /// Only for links signed anonymously, which the copier signs afresh.
    pub node_passphrase_signature: Option<String>,
    pub signature_email: Option<String>,
    pub name_signature_email: String,
}

/// A name hash held by a draft in a folder.
#[derive(Debug, Clone)]
pub struct PendingHash {
    pub name_hash: String,
    pub link_id: LinkId,
    pub revision_id: Option<RevisionId>,
    pub client_uid: Option<String>,
}

/// The result of asking which names are free in a folder.
#[derive(Debug, Clone, Default)]
pub struct HashAvailability {
    pub available: Vec<String>,
    pub pending: Vec<PendingHash>,
}

/// A link in the trash, with the share it belongs to (the share whose root
/// folder it is under).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrashedLink {
    pub link_id: LinkId,
    pub parent_id: Option<LinkId>,
    pub share_id: ShareId,
}

/// A computer registered for backups. Its top folder is the root of its own
/// share in the user's regular volume.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Device {
    pub id: DeviceId,
    pub volume_id: VolumeId,
    pub share_id: ShareId,
    pub root_link_id: LinkId,
    /// Proton's `DeviceType`: 1 Windows, 2 macOS, 3 Linux.
    pub kind: u8,
    pub sync_state: i64,
    pub created_at: UnixTime,
    pub last_sync_time: Option<UnixTime>,
}

/// A device with its share and top folder, all made by the client.
#[derive(Debug, Clone)]
pub struct NewDevice {
    pub device: Device,
    pub share: Share,
    pub root: Link,
}

/// Changes to a device's sync bookkeeping.
#[derive(Debug, Clone, Default)]
pub struct DeviceUpdate {
    pub sync_state: Option<i64>,
    pub last_sync_time: Option<UnixTime>,
}
