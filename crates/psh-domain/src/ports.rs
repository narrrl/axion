//! Ports: what the services need from the outside world.
//!
//! Adapters implement these traits (`psh-store` for SQLite). Every method is
//! a single atomic operation; services never assume two calls are in one
//! transaction.

use async_trait::async_trait;

use crate::Result;
use crate::ids::{EventId, HandshakeId, LinkId, SessionUid, ShareId, UserId, VolumeId};
use crate::model::drive::{
    Event, HashAvailability, Link, Move, NewFolder, NewVolume, Rename, Share, Volume,
};
use crate::model::{Address, AddressKey, Handshake, NewAccount, Session, User, UserKey};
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

    async fn set_disabled(&self, id: &UserId, disabled: bool) -> Result<()>;

    async fn set_totp_secret(&self, id: &UserId, secret: Option<&[u8]>) -> Result<()>;

    /// Record that TOTP time step `step` was used. `false` if it, or a later
    /// one, was already used: the code is a replay.
    async fn consume_totp_step(&self, id: &UserId, step: i64) -> Result<bool>;

    async fn user_keys(&self, id: &UserId) -> Result<Vec<UserKey>>;

    async fn addresses(&self, id: &UserId) -> Result<Vec<Address>>;

    /// Keys of the address `email` on this instance, if it exists.
    async fn address_keys_by_email(&self, email: &str) -> Result<Option<Vec<AddressKey>>>;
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
}

/// The account and session ports, as one object.
pub trait Store: AccountStore + SessionStore {}

impl<T: AccountStore + SessionStore> Store for T {}

impl std::fmt::Debug for dyn DriveStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("DriveStore")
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
