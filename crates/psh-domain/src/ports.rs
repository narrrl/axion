//! Ports: what the services need from the outside world.
//!
//! Adapters implement these traits (`psh-store` for SQLite). Every method is
//! a single atomic operation; services never assume two calls are in one
//! transaction.

use async_trait::async_trait;

use crate::Result;
use bytes::Bytes;

use crate::ids::{
    BlockId, DeviceId, EventId, ExternalInvitationId, HandshakeId, InvitationId, InviteId, LinkId,
    MailId, MemberId, RevisionId, SessionUid, ShareId, ShareUrlId, UserId, VolumeId,
};
use crate::model::diagnostics::InstanceStats;
use crate::model::drive::{
    AlbumEntry, AlbumPhoto, AlbumQuery, AlbumSummary, AlbumUpdate, Block, BlockUpload, Copy,
    Device, DeviceUpdate, Event, HashAvailability, Link, LinkType, Move, NewAlbum, NewBlock,
    NewDevice, NewFile, NewFolder, NewRevision, NewThumbnail, NewVolume, PhotoDuplicate, PhotoTag,
    PhotoTransfer, Rename, Revision, Seal, SealedContent, Share, SkippedPhoto, Thumbnail,
    TimelinePhoto, TimelineQuery, TrashedLink, Volume,
};
use crate::model::extensions::{SearchIndex, SearchIndexWrite};
use crate::model::mail::{MailMessage, MailUpdate, Mailbox, MailboxCount, SealedMail};
use crate::model::plugins::{InstalledPlugin, PluginRepository};
use crate::model::public_links::{
    Bookmark, PublicHandshake, PublicSession, ShareUrl, ShareUrlSettings,
};
use crate::model::sharing::{
    ExternalInvitation, Invitation, Member, NewShare, OwnShare, Role, ShareKeyPackets,
};
use crate::model::{
    Address, AddressKey, AuditEntry, Handshake, Invite, NewAccount, PasswordChange, Session, User,
    UserKey,
};
use crate::secret::TokenHash;
use crate::time::UnixTime;

#[async_trait]
pub trait AccountStore: Send + Sync {
    /// Insert a user with its keys and addresses. `AlreadyExists` when the
    /// username or an address is taken.
    async fn create_account(&self, account: &NewAccount) -> Result<()>;

    /// Look a user up by login: the username or any of its addresses,
    /// compared lowercase.
    async fn user_by_login(&self, login: &str) -> Result<Option<User>>;

    async fn user(&self, id: &UserId) -> Result<Option<User>>;

    async fn users(&self) -> Result<Vec<User>>;

    /// Delete a user and everything it owns. `false` if there was none.
    async fn delete_user(&self, id: &UserId) -> Result<bool>;

    /// Update the signed-in user's profile, returning false if unavailable.
    async fn set_display_name(&self, id: &UserId, name: &str) -> Result<bool>;

    /// Change the quota while preserving all usage counters.
    async fn set_quota(&self, id: &UserId, bytes: i64) -> Result<bool>;

    async fn set_disabled(&self, id: &UserId, disabled: bool) -> Result<()>;

    /// Set or clear the authenticator secret. The recovery codes are
    /// replaced by `recovery` in the same transaction, and the last used
    /// time step is forgotten.
    async fn set_totp_secret(
        &self,
        id: &UserId,
        secret: Option<&[u8]>,
        recovery: &[TokenHash],
    ) -> Result<()>;

    /// Use up a recovery code. `false` if the user has no such code left.
    async fn consume_recovery_code(&self, id: &UserId, code: &TokenHash) -> Result<bool>;

    /// How many recovery codes the user has left.
    async fn recovery_codes_left(&self, id: &UserId) -> Result<u32>;

    /// Record that TOTP time step `step` was used. `false` if it, or a later
    /// one, was already used: the code is a replay.
    async fn consume_totp_step(&self, id: &UserId, step: i64) -> Result<bool>;

    async fn user_keys(&self, id: &UserId) -> Result<Vec<UserKey>>;

    async fn create_invite(&self, invite: &Invite) -> Result<()>;

    /// All invites, newest first.
    async fn invites(&self) -> Result<Vec<Invite>>;

    async fn invite(&self, token: &TokenHash) -> Result<Option<Invite>>;

    /// `false` when no invite has this ID.
    async fn delete_invite(&self, id: &InviteId) -> Result<bool>;

    /// Create `account` with the invite whose token hashes to `token`, in
    /// one transaction that marks the invite used. `false`, with nothing
    /// written, unless the invite is open at `now`. `AlreadyExists` when
    /// the username or address is taken, and the invite stays open.
    async fn redeem_invite(
        &self,
        token: &TokenHash,
        now: UnixTime,
        account: &NewAccount,
    ) -> Result<bool>;

    /// Store a new password in one transaction: the SRP credential, every
    /// user key and its salt, and the end of the user's other sessions.
    /// `false`, with nothing written, unless `change.keys` names exactly the
    /// user's keys.
    async fn change_password(&self, change: &PasswordChange) -> Result<bool>;

    async fn addresses(&self, id: &UserId) -> Result<Vec<Address>>;

    /// Keys of the address `email` on this instance, if it exists.
    async fn address_keys_by_email(&self, email: &str) -> Result<Option<Vec<AddressKey>>>;

    /// The address `email` (compared lowercase) with its keys, if it
    /// exists.
    async fn address_by_email(&self, email: &str) -> Result<Option<Address>>;
}

#[async_trait]
pub trait SessionStore: Send + Sync {
    async fn put_handshake(&self, handshake: &Handshake) -> Result<()>;

    /// Remove and return a handshake: each one is usable once.
    async fn take_handshake(&self, id: &HandshakeId) -> Result<Option<Handshake>>;

    async fn insert_session(&self, session: &Session) -> Result<()>;

    async fn session(&self, uid: &SessionUid) -> Result<Option<Session>>;

    /// Overwrite a session's mutable fields.
    async fn update_session(&self, session: &Session) -> Result<()>;

    /// Replace a session if its refresh token is still `expected`. `false`
    /// when another refresh won the race.
    async fn replace_refreshed(&self, session: &Session, expected: &TokenHash) -> Result<bool>;

    async fn delete_session(&self, uid: &SessionUid) -> Result<()>;

    async fn delete_user_sessions(&self, user: &UserId) -> Result<u64>;

    /// End one of the user's sessions. `false` if the user has no session
    /// with that UID.
    async fn delete_user_session(&self, user: &UserId, uid: &SessionUid) -> Result<bool>;

    /// End every session of the user except `keep`.
    async fn delete_other_sessions(&self, user: &UserId, keep: &SessionUid) -> Result<u64>;

    /// The user's sessions whose refresh token is still valid at `now`,
    /// most recently seen first.
    async fn user_sessions(&self, user: &UserId, now: UnixTime) -> Result<Vec<Session>>;

    /// Drop expired sessions and handshakes. Returns how many rows went.
    async fn purge_expired(&self, now: UnixTime) -> Result<u64>;
}

/// The drive tree of every user.
///
/// Each mutating method is one transaction that also appends the matching
/// volume event, so the event stream never misses or invents a change.
/// Invariants that need that transaction are enforced here and reported as
/// domain errors: sibling name uniqueness ([`Error::NameConflict`]), the
/// parent being an active folder of the same volume, and the tree staying
/// acyclic. Services check everything else before calling.
///
/// [`Error::NameConflict`]: crate::Error::NameConflict
#[async_trait]
pub trait DriveStore: Send + Sync {
    /// Insert a volume, its root share and its root folder. `AlreadyExists`
    /// when the user already has an active volume of that type.
    async fn create_volume(&self, new: &NewVolume) -> Result<()>;

    async fn volume(&self, id: &VolumeId) -> Result<Option<Volume>>;

    async fn volumes(&self, user: &UserId) -> Result<Vec<Volume>>;

    async fn share(&self, id: &ShareId) -> Result<Option<Share>>;

    /// The share whose root folder `link` is under: the volume's root share
    /// or a device's share.
    async fn share_of(&self, volume: &VolumeId, link: &LinkId) -> Result<Option<ShareId>>;

    /// The links of `ids` that exist in `volume`, in request order.
    async fn links(&self, volume: &VolumeId, ids: &[LinkId]) -> Result<Vec<Link>>;

    /// Active children of `parent`, in a stable order, starting after
    /// `anchor`. Returns at most `limit` IDs and whether more follow.
    async fn children(
        &self,
        volume: &VolumeId,
        parent: &LinkId,
        anchor: Option<&LinkId>,
        limit: usize,
    ) -> Result<(Vec<LinkId>, bool)>;

    /// Which of `hashes` no link holds in `parent`, and which drafts hold.
    async fn hash_availability(
        &self,
        volume: &VolumeId,
        parent: &LinkId,
        hashes: &[String],
    ) -> Result<HashAvailability>;

    /// Create a folder under an active folder.
    async fn create_folder(
        &self,
        volume: &VolumeId,
        id: &LinkId,
        folder: &NewFolder,
        now: UnixTime,
    ) -> Result<()>;

    /// Rename a link that has a parent.
    async fn rename(
        &self,
        volume: &VolumeId,
        link: &LinkId,
        rename: &Rename,
        now: UnixTime,
    ) -> Result<()>;

    /// Move a link under another active folder of the same volume.
    async fn move_link(&self, volume: &VolumeId, change: &Move, now: UnixTime) -> Result<()>;

    /// The newest event of a volume.
    async fn latest_event(&self, volume: &VolumeId) -> Result<Option<EventId>>;

    /// Up to `limit` events after `cursor`. `None` when the cursor is not an
    /// event of this volume.
    async fn events_after(
        &self,
        volume: &VolumeId,
        cursor: &EventId,
        limit: usize,
    ) -> Result<Option<(Vec<Event>, bool)>>;

    /// Delete up to `limit` events created before `before`, oldest first,
    /// except each volume's newest, so its latest cursor stays valid.
    /// Clients holding a deleted cursor are told to refresh. The number
    /// deleted.
    async fn prune_events(&self, before: UnixTime, limit: usize) -> Result<u64>;
}

/// Files, revisions and block metadata.
///
/// Like [`DriveStore`], every mutation that clients can observe appends its
/// volume event in the same transaction. Rules that need that transaction
/// live here: a file has at most one draft and one active revision, blocks
/// are only added to drafts, a revision is sealed only once all its blocks
/// are stored, and used space moves with sealed content.
#[async_trait]
pub trait FileStore: Send + Sync {
    /// Create a draft file with an empty draft revision under an active
    /// folder. [`Error::NameConflict`] names the link in the way.
    ///
    /// [`Error::NameConflict`]: crate::Error::NameConflict
    async fn create_file(
        &self,
        volume: &VolumeId,
        link: &LinkId,
        revision: &RevisionId,
        file: &NewFile,
        now: UnixTime,
    ) -> Result<()>;

    /// Open a draft revision on an active file. `revision.current` must be
    /// the active revision ([`Error::StaleState`] otherwise); an open draft is
    /// [`Error::DraftExists`].
    ///
    /// [`Error::StaleState`]: crate::Error::StaleState
    /// [`Error::DraftExists`]: crate::Error::DraftExists
    async fn create_revision(
        &self,
        volume: &VolumeId,
        link: &LinkId,
        revision: &NewRevision,
        now: UnixTime,
    ) -> Result<()>;

    /// Create a file and seal its first revision with `content`, whose
    /// payloads are already stored.
    async fn create_sealed_file(
        &self,
        volume: &VolumeId,
        link: &LinkId,
        revision: &RevisionId,
        file: &NewFile,
        content: &SealedContent,
        now: UnixTime,
    ) -> Result<()>;

    /// Add a revision to an active file and seal it with `content`, as
    /// [`create_revision`](Self::create_revision) then
    /// [`seal_revision`](Self::seal_revision) in one step.
    async fn create_sealed_revision(
        &self,
        volume: &VolumeId,
        link: &LinkId,
        revision: &RevisionId,
        current: &RevisionId,
        content: &SealedContent,
        now: UnixTime,
    ) -> Result<()>;

    /// A revision of a file, with its thumbnails.
    async fn revision(
        &self,
        volume: &VolumeId,
        link: &LinkId,
        revision: &RevisionId,
    ) -> Result<Option<Revision>>;

    /// All revisions of a file, newest first.
    async fn revisions(&self, volume: &VolumeId, link: &LinkId) -> Result<Vec<Revision>>;

    /// Content blocks of a revision from `from_index` on, in index order.
    async fn blocks(
        &self,
        revision: &RevisionId,
        from_index: u32,
        limit: usize,
    ) -> Result<Vec<Block>>;

    /// Record blocks and thumbnails a client is about to upload to a draft
    /// revision of `link`. A block index or thumbnail type given again
    /// replaces the earlier entry and keeps its ID, so the IDs returned (in
    /// request order) may differ from those passed in. Fails with
    /// [`Error::QuotaExceeded`] when the user's sealed content plus all their
    /// draft blocks would exceed their quota.
    ///
    /// [`Error::QuotaExceeded`]: crate::Error::QuotaExceeded
    async fn prepare_blocks(
        &self,
        volume: &VolumeId,
        link: &LinkId,
        revision: &RevisionId,
        blocks: &[NewBlock],
        thumbnails: &[NewThumbnail],
    ) -> Result<(Vec<BlockId>, Vec<BlockId>)>;

    /// What is needed to accept the payload of block `id`.
    async fn block_upload(&self, id: &BlockId) -> Result<Option<BlockUpload>>;

    /// Mark a block's payload as stored. `false` when the block no longer
    /// exists, in which case the caller deletes the payload it just wrote.
    async fn mark_stored(&self, id: &BlockId) -> Result<bool>;

    /// Seal a draft revision: it becomes the active one, the previous active
    /// revision becomes obsolete, and a draft file becomes active. Photo
    /// attributes in the seal replace the file's capture time, content hash
    /// and main photo, and add their tags; a main photo must be another
    /// file of the volume that is not itself a related photo.
    async fn seal_revision(
        &self,
        volume: &VolumeId,
        link: &LinkId,
        revision: &RevisionId,
        seal: &Seal,
        now: UnixTime,
    ) -> Result<()>;

    /// Delete a draft or obsolete revision. The active one cannot be deleted.
    async fn delete_revision(
        &self,
        volume: &VolumeId,
        link: &LinkId,
        revision: &RevisionId,
    ) -> Result<()>;

    /// Delete up to `limit` obsolete revisions, of any user: those beyond
    /// the `keep` newest obsolete revisions of their file, and those
    /// created before `before`. Active revisions and drafts stay. Returns
    /// how many went; their blocks go to the orphan sweep.
    async fn prune_revisions(
        &self,
        keep: Option<u32>,
        before: Option<UnixTime>,
        limit: u32,
    ) -> Result<u64>;

    /// Make an obsolete revision the active one again.
    async fn restore_revision(
        &self,
        volume: &VolumeId,
        link: &LinkId,
        revision: &RevisionId,
        now: UnixTime,
    ) -> Result<()>;

    /// Copy an active link from `source` into `target` (both volumes of the
    /// same user) as `new_id`. A file's copy gets its active revision,
    /// sharing the block payloads; a folder's copy gets its active subtree.
    /// The target parent must be an active folder, outside the copied
    /// subtree, with the name free. Used space grows by the copied content.
    async fn copy_link(
        &self,
        source: &VolumeId,
        target: &VolumeId,
        change: &Copy,
        new_id: &LinkId,
        now: UnixTime,
    ) -> Result<()>;

    /// Delete a draft file and everything in it.
    async fn delete_draft(&self, volume: &VolumeId, link: &LinkId) -> Result<()>;

    /// Thumbnails of sealed revisions in `volume` among `ids`, in request
    /// order. Unknown IDs and draft thumbnails are left out.
    async fn thumbnails(&self, volume: &VolumeId, ids: &[BlockId]) -> Result<Vec<Thumbnail>>;

    /// Which of `revisions` are sealed revisions in `volume`: each with its
    /// file and its thumbnail of `kind`, if it has one. Others are left out.
    async fn revision_thumbnails(
        &self,
        volume: &VolumeId,
        revisions: &[RevisionId],
        kind: u8,
    ) -> Result<Vec<(RevisionId, LinkId, Option<Thumbnail>)>>;

    /// Encrypted size of the active revisions of all files below `folder`,
    /// and how many active links are below it.
    async fn descendants_size(&self, volume: &VolumeId, folder: &LinkId) -> Result<(i64, i64)>;

    /// Up to `limit` payloads whose metadata is gone.
    async fn orphan_blobs(&self, limit: usize) -> Result<Vec<BlockId>>;

    /// Forget orphans whose payloads have been deleted.
    async fn forget_orphans(&self, ids: &[BlockId]) -> Result<()>;
}

impl std::fmt::Debug for dyn FileStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("dyn FileStore")
    }
}

/// Encrypted block payloads, keyed by block ID.
///
/// The bytes are opaque: clients encrypt and sign every block, so the store
/// never interprets them. Metadata (which revision a block belongs to, its
/// hash and size) lives in the drive store; this port only holds payloads.
/// `put` must be atomic: a reader sees the whole payload or none of it.
#[async_trait]
pub trait BlobStore: Send + Sync {
    /// Store `data` under `id`, replacing any earlier payload.
    async fn put(&self, id: &BlockId, data: Bytes) -> Result<()>;

    async fn get(&self, id: &BlockId) -> Result<Option<Bytes>>;

    /// Remove a payload. Returns whether one existed.
    async fn delete(&self, id: &BlockId) -> Result<bool>;
}

impl std::fmt::Debug for dyn BlobStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("dyn BlobStore")
    }
}

/// The operator audit log. Entries are only appended and pruned by age.
#[async_trait]
pub trait AuditStore: Send + Sync {
    async fn append_audit(&self, entry: &AuditEntry) -> Result<()>;

    /// Up to `limit` entries with an ID below `before` (all when `None`),
    /// newest first.
    async fn audit(&self, before: Option<i64>, limit: u32) -> Result<Vec<AuditEntry>>;

    /// Delete entries older than `cutoff`. Returns how many went.
    async fn prune_audit(&self, cutoff: UnixTime) -> Result<u64>;
}

/// Operator-editable product settings, as text keyed by name.
#[async_trait]
pub trait SettingsStore: Send + Sync {
    async fn settings(&self) -> Result<Vec<(String, String)>>;

    /// Set (`Some`) or clear (`None`) each key, all in one transaction.
    async fn put_settings(&self, changes: &[(String, Option<String>)]) -> Result<()>;
}

/// Installed plugins and the repositories the operator trusts.
#[async_trait]
pub trait PluginStore: Send + Sync {
    async fn plugin_repositories(&self) -> Result<Vec<PluginRepository>>;

    /// Add or replace (same URL) a repository.
    async fn put_plugin_repository(&self, repository: &PluginRepository) -> Result<()>;

    /// `NotFound` when no repository has this URL.
    async fn delete_plugin_repository(&self, url: &str) -> Result<()>;

    async fn plugins(&self) -> Result<Vec<InstalledPlugin>>;

    /// Insert or replace (same ID) a plugin.
    async fn put_plugin(&self, plugin: &InstalledPlugin) -> Result<()>;

    /// `NotFound` when no plugin has this ID. Its key-value store goes too.
    async fn delete_plugin(&self, id: &str) -> Result<()>;

    /// A value of plugin `plugin`'s own store.
    async fn plugin_kv_get(&self, plugin: &str, key: &str) -> Result<Option<String>>;

    /// Set a value, or remove it with `None`. A new key beyond `max_keys`
    /// keys is refused with `QuotaExceeded`.
    async fn plugin_kv_put(
        &self,
        plugin: &str,
        key: &str,
        value: Option<&str>,
        max_keys: u32,
    ) -> Result<()>;
}

/// The account, session, audit and settings ports, as one object.
pub trait Store: AccountStore + SessionStore + AuditStore + SettingsStore {}

impl<T: AccountStore + SessionStore + AuditStore + SettingsStore> Store for T {}

impl std::fmt::Debug for dyn DriveStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("DriveStore")
    }
}

impl std::fmt::Debug for dyn PluginStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PluginStore")
    }
}

impl std::fmt::Debug for dyn SettingsStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SettingsStore")
    }
}

impl std::fmt::Debug for dyn AccountStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("AccountStore")
    }
}

impl std::fmt::Debug for dyn Store {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Store")
    }
}

/// The trash. A trashed link takes its subtree with it; its descendants
/// keep their own state, so restoring the link brings them back as they
/// were.
#[async_trait]
pub trait TrashStore: Send + Sync {
    /// Trash an active link that is not a share's root. Frees its name.
    async fn trash_link(&self, volume: &VolumeId, link: &LinkId, now: UnixTime) -> Result<()>;

    /// Bring a trashed link back to its parent, which must be an active
    /// folder where the name is free ([`Error::NameConflict`] otherwise).
    ///
    /// [`Error::NameConflict`]: crate::Error::NameConflict
    async fn restore_link(&self, volume: &VolumeId, link: &LinkId, now: UnixTime) -> Result<()>;

    /// Delete a trashed link and its subtree for good. Used space shrinks
    /// by their sealed content, and payloads nothing else refers to are
    /// queued for deletion.
    async fn delete_trashed(&self, volume: &VolumeId, link: &LinkId, now: UnixTime) -> Result<()>;

    /// One page (0-based) of the volume's trashed links, newest first: the
    /// hidden ones (in a hidden album) when `hidden`, the others otherwise.
    async fn trashed(
        &self,
        volume: &VolumeId,
        page: usize,
        page_size: usize,
        hidden: bool,
    ) -> Result<Vec<TrashedLink>>;

    /// Up to `limit` links of any volume trashed before `before`, oldest
    /// first, for the retention job.
    async fn expired_trash(
        &self,
        before: UnixTime,
        limit: usize,
    ) -> Result<Vec<(VolumeId, LinkId)>>;

    /// Delete every trashed link of the volume but the hidden ones. Returns
    /// how many there were.
    async fn empty_trash(&self, volume: &VolumeId, now: UnixTime) -> Result<usize>;

    /// Delete, skipping the trash, links a public link visitor made, each on
    /// its own: it must have been made by `session` at or after `since`; a
    /// folder must be empty, and every revision of a file must be the
    /// session's. `PermissionDenied` or `IncompatibleState` otherwise. One
    /// outcome per link, in order.
    async fn remove_visitor_links(
        &self,
        volume: &VolumeId,
        links: &[LinkId],
        session: &SessionUid,
        since: UnixTime,
        now: UnixTime,
    ) -> Result<Vec<(LinkId, Result<()>)>>;
}

/// Devices registered for backups.
#[async_trait]
pub trait DeviceStore: Send + Sync {
    /// Insert a device with its share and top folder.
    async fn create_device(&self, new: &NewDevice) -> Result<()>;

    /// The devices in the user's volumes, oldest first.
    async fn devices(&self, user: &UserId) -> Result<Vec<Device>>;

    async fn device(&self, id: &DeviceId) -> Result<Option<Device>>;

    async fn update_device(&self, id: &DeviceId, update: &DeviceUpdate) -> Result<()>;

    /// Delete a device, its share and everything under its top folder.
    async fn delete_device(&self, id: &DeviceId, now: UnixTime) -> Result<()>;
}

/// Instance-wide numbers for `psh diagnose`.
#[async_trait]
pub trait DiagnosticsStore: Send + Sync {
    /// Counts taken from one consistent snapshot. `now` decides which
    /// sessions are still live.
    async fn instance_stats(&self, now: UnixTime) -> Result<InstanceStats>;
}

impl std::fmt::Debug for dyn DiagnosticsStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("dyn DiagnosticsStore")
    }
}

/// Search indexes clients sync through `axion/v1/search-indexes`.
#[async_trait]
pub trait SearchIndexStore: Send + Sync {
    /// The user's indexes, by name.
    async fn search_indexes(&self, user: &UserId) -> Result<Vec<SearchIndex>>;

    async fn search_index(&self, user: &UserId, name: &str) -> Result<Option<SearchIndex>>;

    /// Record a new revision of an index, creating it at revision 1. Fails
    /// with [`Error::StaleState`](crate::Error::StaleState) when the index is
    /// not at `expected_revision` (0: absent), and with
    /// [`Error::IncompatibleState`](crate::Error::IncompatibleState) when a
    /// new index would pass `max_count`. The blob a write replaces is queued
    /// for the orphan sweep.
    async fn put_search_index(
        &self,
        user: &UserId,
        write: &SearchIndexWrite,
        now: UnixTime,
    ) -> Result<SearchIndex>;

    /// Delete an index, queueing its blob for the orphan sweep. With
    /// `expected_revision`, fails with `StaleState` when the index moved on.
    async fn delete_search_index(
        &self,
        user: &UserId,
        name: &str,
        expected_revision: Option<i64>,
    ) -> Result<()>;
}

/// Received mail, `axion/v1/mail`.
#[async_trait]
pub trait MailStore: Send + Sync {
    /// Store a message of `user`, its body already in the blob store, and
    /// charge its size to the user's quota. Fails with
    /// [`Error::QuotaExceeded`](crate::Error::QuotaExceeded), with nothing
    /// written, when it does not fit.
    async fn insert_mail(&self, user: &UserId, message: &MailMessage) -> Result<()>;

    /// One page of a mailbox, newest first.
    async fn mail_messages(
        &self,
        user: &UserId,
        mailbox: Mailbox,
        page: u32,
        page_size: u32,
    ) -> Result<Vec<MailMessage>>;

    async fn mail_message(&self, user: &UserId, id: &MailId) -> Result<Option<MailMessage>>;

    /// Apply `update`; the message as it is afterwards, `None` if there is
    /// no such message.
    async fn update_mail(
        &self,
        user: &UserId,
        id: &MailId,
        update: &MailUpdate,
    ) -> Result<Option<MailMessage>>;

    /// Delete a message for good, give its size back to the quota and queue
    /// its body for the orphan sweep. `false` if there was none.
    async fn delete_mail(&self, user: &UserId, id: &MailId) -> Result<bool>;

    /// Totals and unread counts of every mailbox, empty ones included.
    async fn mail_counts(&self, user: &UserId) -> Result<Vec<MailboxCount>>;
}

impl std::fmt::Debug for dyn MailStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("dyn MailStore")
    }
}

/// Encrypts received mail to its recipient. Adapters run the work off the
/// async threads: it covers a whole message.
#[async_trait]
pub trait MailSealer: Send + Sync {
    /// Encrypt `raw`, an RFC 5322 message, to `public_key` (armored) and
    /// summarize its headers.
    async fn seal(&self, public_key: &str, raw: Bytes) -> Result<SealedMail>;
}

impl std::fmt::Debug for dyn MailSealer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("dyn MailSealer")
    }
}

impl std::fmt::Debug for dyn SearchIndexStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("dyn SearchIndexStore")
    }
}

impl std::fmt::Debug for dyn TrashStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("dyn TrashStore")
    }
}

impl std::fmt::Debug for dyn DeviceStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("dyn DeviceStore")
    }
}

/// What the server knows about photos: capture times, content hashes and
/// tags, recorded when a photo's revision is sealed (see
/// [`FileStore::seal_revision`]).
#[async_trait]
pub trait PhotoStore: Send + Sync {
    /// One page of a photos volume's timeline: active main photos (not
    /// related ones) in the volume's root folder, ordered by capture time,
    /// then by upload order.
    async fn timeline(
        &self,
        volume: &VolumeId,
        query: &TimelineQuery,
    ) -> Result<Vec<TimelinePhoto>>;

    /// Files of `volume` holding any of `name_hashes`, whether drafts,
    /// active or trashed.
    async fn duplicates(
        &self,
        volume: &VolumeId,
        name_hashes: &[String],
    ) -> Result<Vec<PhotoDuplicate>>;

    /// Add `tags` to an active photo. `AlreadyExists` if it has one of them.
    async fn add_tags(
        &self,
        volume: &VolumeId,
        photo: &LinkId,
        tags: &[PhotoTag],
        now: UnixTime,
    ) -> Result<()>;

    /// Remove `tags` from an active photo; ones it lacks are ignored.
    async fn remove_tags(
        &self,
        volume: &VolumeId,
        photo: &LinkId,
        tags: &[PhotoTag],
        now: UnixTime,
    ) -> Result<()>;

    /// Set an active photo's capture time, its place in the timeline.
    /// Appends a metadata event.
    async fn set_capture_time(
        &self,
        volume: &VolumeId,
        photo: &LinkId,
        capture_time: UnixTime,
        now: UnixTime,
    ) -> Result<()>;

    /// Favorite an active main photo and its active related photos.
    /// Returns the related photos.
    async fn favorite(
        &self,
        volume: &VolumeId,
        photo: &LinkId,
        now: UnixTime,
    ) -> Result<Vec<LinkId>>;

    /// Move active photos of the volume under the folder `parent`, one
    /// outcome per photo in request order. A photo whose name hash is no
    /// longer `original_hash` is `StaleState`; a main photo whose active
    /// related photos are not all in the request fails with
    /// [`Error::MissingRelatedPhotos`], and its related photos with it.
    /// Appends an update event for each photo moved.
    ///
    /// [`Error::MissingRelatedPhotos`]: crate::Error::MissingRelatedPhotos
    async fn transfer_photos(
        &self,
        volume: &VolumeId,
        parent: &LinkId,
        photos: &[PhotoTransfer],
        name_signature_email: &str,
        signature_email: Option<&str>,
        now: UnixTime,
    ) -> Result<Vec<(LinkId, Result<()>)>>;
}

/// Albums on a photos volume and the photos added to them. Each change
/// appends an event for the album in the same transaction.
#[async_trait]
pub trait AlbumStore: Send + Sync {
    /// Create an album in the volume's root folder.
    async fn create_album(
        &self,
        volume: &VolumeId,
        id: &LinkId,
        album: &NewAlbum,
        now: UnixTime,
    ) -> Result<()>;

    /// Active albums of the volume in creation order, after `anchor`: the
    /// hidden ones when `hidden`, the others otherwise. At most `limit`,
    /// and whether more follow.
    async fn albums(
        &self,
        volume: &VolumeId,
        anchor: Option<&LinkId>,
        limit: usize,
        hidden: bool,
    ) -> Result<(Vec<AlbumSummary>, bool)>;

    /// Hide or show an album and settle its photos, in one transaction.
    ///
    /// Hiding moves each photo of the album out of the timeline into it,
    /// using the name and passphrase the album entry holds for it. The
    /// photo's timeline entry is kept for unhiding. It also takes the photo
    /// out of every album that is not hidden. Showing it again puts each
    /// photo back into the timeline, unless it is still in another hidden
    /// album. A photo with no timeline entry was never in the timeline and
    /// stays in the album. Every link whose visibility changed gets an
    /// event. An album, or a photo of it, that has a share refuses to be
    /// hidden. Setting the value it already has changes nothing.
    ///
    /// With `skip_blocked`, hiding does not refuse because of a photo: a
    /// shared photo, or one that cannot move into the album, is taken out
    /// of the album and stays in the timeline, and comes back in the
    /// result. A shared album, or a shared photo that lives in the album
    /// itself, still refuses. Without it the result is always empty.
    async fn set_album_hidden(
        &self,
        volume: &VolumeId,
        album: &LinkId,
        hidden: bool,
        skip_blocked: bool,
        now: UnixTime,
    ) -> Result<Vec<SkippedPhoto>>;

    /// Rename an album, change its cover or its extended attributes. A
    /// cover must be a photo in the album.
    async fn update_album(
        &self,
        volume: &VolumeId,
        album: &LinkId,
        update: &AlbumUpdate,
        now: UnixTime,
    ) -> Result<()>;

    /// Delete an album for good. Photos in the timeline stay there; photos
    /// that live in the album itself refuse the delete with
    /// [`Error::AlbumHoldsOwnPhotos`], naming them, unless `delete_photos`
    /// deletes them too.
    ///
    /// [`Error::AlbumHoldsOwnPhotos`]: crate::Error::AlbumHoldsOwnPhotos
    async fn delete_album(
        &self,
        volume: &VolumeId,
        album: &LinkId,
        delete_photos: bool,
        now: UnixTime,
    ) -> Result<()>;

    /// Add photos of the volume to an unlocked album, one outcome per entry
    /// in request order. A main photo whose active related photos are
    /// neither in the request nor in the album fails with
    /// [`Error::MissingRelatedPhotos`], and so do its related photos in the
    /// request; one already in the album is `AlreadyExists`.
    ///
    /// A photo added to a hidden album moves into it, as in
    /// [`set_album_hidden`](Self::set_album_hidden). A hidden photo cannot
    /// join an album that is not hidden, and a shared photo cannot join a
    /// hidden one.
    ///
    /// [`Error::MissingRelatedPhotos`]: crate::Error::MissingRelatedPhotos
    async fn add_to_album(
        &self,
        volume: &VolumeId,
        album: &LinkId,
        entries: &[AlbumEntry],
        now: UnixTime,
    ) -> Result<Vec<(LinkId, Result<()>)>>;

    /// Take photos out of an album, one outcome per photo in request order.
    /// A photo not in the album is `NotFound`. A photo taken out of the
    /// hidden album it lives in goes back to the timeline, or into another
    /// hidden album it is in.
    async fn remove_from_album(
        &self,
        volume: &VolumeId,
        album: &LinkId,
        photos: &[LinkId],
        now: UnixTime,
    ) -> Result<Vec<(LinkId, Result<()>)>>;

    /// One page of an album's active photos, related photos listed with
    /// their main photo when both are in the album. Whether more follow.
    async fn album_photos(
        &self,
        volume: &VolumeId,
        album: &LinkId,
        query: &AlbumQuery,
    ) -> Result<(Vec<AlbumPhoto>, bool)>;
}

impl std::fmt::Debug for dyn AlbumStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("dyn AlbumStore")
    }
}

impl std::fmt::Debug for dyn PhotoStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("dyn PhotoStore")
    }
}

/// Standard shares, their members and invitations.
#[async_trait]
pub trait SharingStore: Send + Sync {
    /// Create a standard share on an active node below the volume's root.
    /// `AlreadyExists` when the node has one. Appends an update event for
    /// the node.
    async fn create_share(&self, share: &NewShare, now: UnixTime) -> Result<()>;

    /// The key packets of a standard share.
    async fn key_packets(&self, share: &ShareId) -> Result<Option<ShareKeyPackets>>;

    /// Delete a standard share. Unless `force`, `ShareNotEmpty` while it
    /// has members, invitations, external invitations or public links;
    /// with `force` they go with it. Appends an update event for the node.
    async fn delete_share(&self, share: &ShareId, force: bool, now: UnixTime) -> Result<()>;

    /// Whether editors of a standard share may share it on. `false` for
    /// other shares.
    async fn editors_can_share(&self, share: &ShareId) -> Result<bool>;

    async fn set_editors_can_share(&self, share: &ShareId, value: bool) -> Result<()>;

    /// The standard shares rooted at any of `links`.
    async fn shares_on(&self, volume: &VolumeId, links: &[LinkId]) -> Result<Vec<OwnShare>>;

    /// `link` and its ancestors, nearest first. Empty if it does not exist.
    async fn ancestors(&self, volume: &VolumeId, link: &LinkId) -> Result<Vec<LinkId>>;

    /// The active albums of `volume` that hold `photo`, in the order it was
    /// added to them, each with the photo's entry: its name and passphrase
    /// as that album's key opens them. A shared album reaches its photos
    /// through these, since they live in the timeline, not below it.
    async fn album_inclusions(
        &self,
        volume: &VolumeId,
        photo: &LinkId,
    ) -> Result<Vec<(LinkId, AlbumEntry)>>;

    /// The user's memberships of shares on `volume`.
    async fn memberships(&self, user: &UserId, volume: &VolumeId) -> Result<Vec<Member>>;

    /// Members of a share, in the order they joined.
    async fn members(&self, share: &ShareId) -> Result<Vec<Member>>;

    async fn update_member(&self, share: &ShareId, id: &MemberId, role: Role) -> Result<()>;

    async fn delete_member(&self, share: &ShareId, id: &MemberId) -> Result<()>;

    /// `AlreadyExists` when the invitee is invited to or a member of the
    /// share already.
    async fn create_invitation(&self, invitation: &Invitation) -> Result<()>;

    /// Pending invitations of a share, oldest first.
    async fn invitations(&self, share: &ShareId) -> Result<Vec<Invitation>>;

    async fn invitation(&self, id: &InvitationId) -> Result<Option<Invitation>>;

    async fn update_invitation(&self, share: &ShareId, id: &InvitationId, role: Role)
    -> Result<()>;

    async fn delete_invitation(&self, share: &ShareId, id: &InvitationId) -> Result<()>;

    /// Pending invitations addressed to the user, oldest first.
    async fn incoming_invitations(&self, user: &UserId) -> Result<Vec<Invitation>>;

    /// Turn an invitation into a membership, atomically.
    async fn accept_invitation(
        &self,
        id: &InvitationId,
        member: &MemberId,
        session_key_signature: &str,
        now: UnixTime,
    ) -> Result<Member>;

    /// The user's memberships of shares whose node is active, oldest
    /// first, after `anchor`; only those on a node of `kind` when given.
    /// At most `limit`, and whether more follow.
    async fn shared_with_me(
        &self,
        user: &UserId,
        kind: Option<LinkType>,
        anchor: Option<&MemberId>,
        limit: usize,
    ) -> Result<(Vec<Member>, bool)>;

    /// Standard shares on `volume` with a member or a pending invitation,
    /// oldest first, after `anchor`.
    async fn shared_by_me(
        &self,
        volume: &VolumeId,
        anchor: Option<&ShareId>,
        limit: usize,
    ) -> Result<(Vec<OwnShare>, bool)>;

    /// `AlreadyExists` when the email is invited to the share already.
    async fn create_external_invitation(&self, invitation: &ExternalInvitation) -> Result<()>;

    async fn external_invitations(&self, share: &ShareId) -> Result<Vec<ExternalInvitation>>;

    async fn delete_external_invitation(
        &self,
        share: &ShareId,
        id: &ExternalInvitationId,
    ) -> Result<()>;
}

impl std::fmt::Debug for dyn SharingStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("dyn SharingStore")
    }
}

/// Public links on standard shares, visitor handshakes and sessions, and
/// bookmarks.
#[async_trait]
pub trait PublicLinkStore: Send + Sync {
    /// Create a public link. `AlreadyExists` when the share has one.
    /// Appends an update event for the shared node.
    async fn create_share_url(&self, url: &ShareUrl) -> Result<()>;

    async fn share_urls(&self, share: &ShareId) -> Result<Vec<ShareUrl>>;

    async fn share_url(&self, id: &ShareUrlId) -> Result<Option<ShareUrl>>;

    async fn share_url_by_token(&self, token: &str) -> Result<Option<ShareUrl>>;

    /// Replace a link's settings. Visitor sessions end, since the password
    /// may have changed.
    async fn update_share_url(
        &self,
        share: &ShareId,
        id: &ShareUrlId,
        settings: &ShareUrlSettings,
    ) -> Result<()>;

    /// Delete a link with its sessions and bookmarks. Appends an update
    /// event for the shared node.
    async fn delete_share_url(&self, share: &ShareId, id: &ShareUrlId, now: UnixTime)
    -> Result<()>;

    async fn put_public_handshake(&self, handshake: &PublicHandshake) -> Result<()>;

    /// Remove and return a handshake: each is used at most once.
    async fn take_public_handshake(&self, id: &HandshakeId) -> Result<Option<PublicHandshake>>;

    /// Store a visitor session and count the visit.
    async fn insert_public_session(&self, session: &PublicSession) -> Result<()>;

    async fn public_session(&self, uid: &SessionUid) -> Result<Option<PublicSession>>;

    /// Remove expired visitor sessions and handshakes.
    async fn purge_public(&self, now: UnixTime) -> Result<u64>;

    /// Save or replace a bookmark.
    async fn put_bookmark(&self, bookmark: &Bookmark) -> Result<()>;

    /// The user's bookmarks with their links, oldest first. A bookmark
    /// goes with its link.
    async fn bookmarks(&self, user: &UserId) -> Result<Vec<(Bookmark, ShareUrl)>>;

    async fn delete_bookmark(&self, user: &UserId, url: &ShareUrlId) -> Result<()>;
}

impl std::fmt::Debug for dyn PublicLinkStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("dyn PublicLinkStore")
    }
}
