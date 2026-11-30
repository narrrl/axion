//! Public links: a standard share opened to anyone who holds its URL.
//!
//! The URL's fragment is a password the server never sees. Clients seal
//! the share's session key with it (`SharePassphraseKeyPacket`, a SKESK)
//! and hand the server an SRP verifier for it, so the server can let
//! visitors in without learning it. A visitor gets a session limited to
//! the shared node and what is below it, for reading.

use crate::ids::{
    AddressId, AddressKeyId, HandshakeId, LinkId, SessionUid, ShareId, ShareUrlId, UserId, VolumeId,
};
use crate::model::sharing::Role;
use crate::secret::TokenHash;
use crate::time::UnixTime;

/// `Flags`: the URL holds a generated password.
pub const FLAG_GENERATED_PASSWORD: i64 = 2;
/// `Flags`: a custom password follows the generated one.
pub const FLAG_CUSTOM_PASSWORD: i64 = 1;

/// What the owner sets on a public link, at creation and on each update
/// (SDK `PublicLinkSettingsDto`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShareUrlSettings {
    /// Viewer or editor; a public link never grants admin.
    pub role: Role,
    /// `2` generated password only, `3` with a custom password.
    pub flags: i64,
    /// Base64 bcrypt salt the key password is derived with.
    pub share_password_salt: String,
    /// Base64 SKESK: the share passphrase's session key, sealed with the
    /// link password.
    pub share_passphrase_key_packet: String,
    /// Armored link password, encrypted to the creator's address key.
    pub password: String,
    pub srp_salt: Vec<u8>,
    pub srp_verifier: Vec<u8>,
    /// The modulus the verifier is over (`SRPModulusID`).
    pub srp_modulus_id: String,
    pub expires_at: Option<UnixTime>,
    /// `0` for no limit; clients always send `0`.
    pub max_accesses: i64,
}

/// A public link as stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShareUrl {
    pub id: ShareUrlId,
    pub token: String,
    pub share_id: ShareId,
    pub volume_id: VolumeId,
    pub root_link_id: LinkId,
    pub creator_email: String,
    pub settings: ShareUrlSettings,
    pub num_accesses: i64,
    pub created_at: UnixTime,
}

impl ShareUrl {
    pub fn is_expired(&self, now: UnixTime) -> bool {
        self.settings.expires_at.is_some_and(|at| at <= now)
    }

    /// Whether the link takes no more visitors because of its access limit.
    pub fn is_exhausted(&self) -> bool {
        self.settings.max_accesses > 0 && self.num_accesses >= self.settings.max_accesses
    }
}

/// The first half of a visitor's SRP handshake, kept until `auth`.
#[derive(Debug, Clone)]
pub struct PublicHandshake {
    pub id: HandshakeId,
    pub url_id: ShareUrlId,
    pub secret: Vec<u8>,
    pub server_ephemeral: Vec<u8>,
    pub expires_at: UnixTime,
}

/// A visitor's session on one public link. It has no refresh token:
/// visitors run the handshake again when it expires.
#[derive(Debug, Clone)]
pub struct PublicSession {
    pub uid: SessionUid,
    pub url_id: ShareUrlId,
    pub access_hash: TokenHash,
    pub expires_at: UnixTime,
    pub created_at: UnixTime,
}

/// A public link a user saved to their account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bookmark {
    pub user_id: UserId,
    pub url_id: ShareUrlId,
    /// Armored link password, encrypted and signed to the user's key.
    pub encrypted_url_password: String,
    pub address_id: AddressId,
    pub address_key_id: AddressKeyId,
    pub created_at: UnixTime,
}
