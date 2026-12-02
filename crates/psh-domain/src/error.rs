//! Domain errors. `psh-api` maps each variant to an HTTP status and a Proton
//! response code; nothing else should need to.

use crate::model::drive::Conflict;

pub type Result<T, E = Error> = std::result::Result<T, E>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// Wrong username, password or second-factor code. Deliberately vague.
    #[error("incorrect login credentials")]
    InvalidCredentials,
    /// No valid access token for the session.
    #[error("invalid access token")]
    Unauthorized,
    /// The session is valid but lacks a scope the operation needs.
    #[error("access token lacks the {0} scope")]
    InsufficientScope(&'static str),
    #[error("invalid refresh token")]
    InvalidRefreshToken,
    #[error("account is disabled")]
    AccountDisabled,
    #[error("{0} does not exist")]
    NotFound(&'static str),
    #[error("{0} already exists")]
    AlreadyExists(String),
    /// A sibling already holds the name. Carries the sibling (and its
    /// revisions, for files) so clients can resolve the conflict.
    #[error("a node with this name already exists")]
    NameConflict(Box<Conflict>),
    /// The file already has a draft revision open.
    #[error("a draft revision already exists")]
    DraftExists(Box<Conflict>),
    /// The caller may not do this, e.g. a storage token for another block.
    #[error("{0}")]
    PermissionDenied(String),
    /// The account's storage quota does not fit the upload.
    #[error("not enough storage space")]
    QuotaExceeded,
    /// The client acted on state that changed under it (e.g. a stale
    /// `OriginalHash`); it should refetch and retry.
    #[error("{0}")]
    StaleState(String),
    /// A main photo was sent without related photos that must go with it
    /// (into an album, say). Carries the missing ones.
    #[error("related photos must be sent with their main photo")]
    MissingRelatedPhotos(Vec<crate::ids::LinkId>),
    /// An album holds photos that live only in it, which deleting it would
    /// lose. Carries them, so the client can save them first.
    #[error("the album holds photos that are not in the timeline")]
    AlbumHoldsOwnPhotos(Vec<crate::ids::LinkId>),
    /// The request is well formed but not possible in the current state, such
    /// as moving a folder into itself.
    #[error("{0}")]
    IncompatibleState(String),
    /// A share still has members, invitations or public links, and the
    /// caller did not ask to delete them with it.
    #[error("{0}")]
    ShareNotEmpty(String),
    #[error("{0}")]
    InvalidValue(String),
    /// Too many failed proofs or handshakes; try again after `retry_after`.
    #[error("too many attempts")]
    TooManyAttempts { retry_after: std::time::Duration },
    /// An adapter failed. The message is for logs, never for clients.
    #[error("internal error: {0}")]
    Internal(#[source] Box<dyn std::error::Error + Send + Sync>),
}

impl Error {
    pub fn internal(error: impl Into<Box<dyn std::error::Error + Send + Sync>>) -> Self {
        Self::Internal(error.into())
    }

    pub fn invalid(message: impl Into<String>) -> Self {
        Self::InvalidValue(message.into())
    }
}
