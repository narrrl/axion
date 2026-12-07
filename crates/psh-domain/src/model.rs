//! Domain entities.
//!
//! Everything cryptographic is opaque here: armored keys, tokens and
//! signatures are produced and consumed by clients. The server stores them
//! and hands them back; it never holds a passphrase.

pub mod diagnostics;
pub mod drive;
pub mod extensions;
pub mod mail;
pub mod plugins;
pub mod public_links;
pub mod sharing;

use crate::ids::{AddressId, AddressKeyId, HandshakeId, InviteId, SessionUid, UserId, UserKeyId};
use crate::secret::TokenHash;
use crate::time::UnixTime;

/// What the server knows about a password: an SRP verifier, never the
/// password itself.
#[derive(Clone)]
pub struct SrpCredential {
    pub version: u8,
    /// 10 raw bytes.
    pub salt: Vec<u8>,
    /// Little-endian `v = g^x mod N`, 256 bytes.
    pub verifier: Vec<u8>,
    /// The modulus `N` the verifier is over (`ModulusID`).
    pub modulus_id: String,
}

impl std::fmt::Debug for SrpCredential {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SrpCredential")
            .field("version", &self.version)
            .field("modulus_id", &self.modulus_id)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone)]
pub struct User {
    pub id: UserId,
    /// Lowercase login name, unique.
    pub username: String,
    pub display_name: String,
    /// Primary address.
    pub email: String,
    pub created_at: UnixTime,
    /// Quota in bytes.
    pub max_space: i64,
    pub used_space: i64,
    pub srp: SrpCredential,
    /// TOTP secret when the second factor is on.
    pub totp_secret: Option<Vec<u8>>,
    pub disabled: bool,
}

impl User {
    pub fn has_totp(&self) -> bool {
        self.totp_secret.is_some()
    }
}

/// A user (account) key, locked with a passphrase derived from the password
/// and [`UserKey::key_salt`].
#[derive(Debug, Clone)]
pub struct UserKey {
    pub id: UserKeyId,
    pub user_id: UserId,
    pub armored_private_key: String,
    pub fingerprint: String,
    /// 16 raw bytes.
    pub key_salt: Vec<u8>,
    pub primary: bool,
    pub active: bool,
}

#[derive(Debug, Clone)]
pub struct Address {
    pub id: AddressId,
    pub user_id: UserId,
    /// Lowercase.
    pub email: String,
    pub display_name: String,
    pub order: u32,
    pub enabled: bool,
    pub keys: Vec<AddressKey>,
}

/// An address key, locked with a random passphrase that is itself encrypted
/// to the user key ([`AddressKey::token`]).
#[derive(Debug, Clone)]
pub struct AddressKey {
    pub id: AddressKeyId,
    pub address_id: AddressId,
    pub armored_private_key: String,
    pub armored_public_key: String,
    pub fingerprint: String,
    pub token: Option<String>,
    pub signature: Option<String>,
    pub primary: bool,
    pub active: bool,
}

/// A password change: the new SRP credential and every user key locked with
/// the passphrase derived from the new password and `key_salt`.
#[derive(Debug, Clone)]
pub struct PasswordChange {
    pub user_id: UserId,
    pub srp: SrpCredential,
    /// 16 raw bytes.
    pub key_salt: Vec<u8>,
    pub keys: Vec<(UserKeyId, String)>,
    /// The session that made the change; the user's others end.
    pub keep_session: SessionUid,
}

/// A one-time sign-up link. Only the token's hash is kept.
#[derive(Debug, Clone)]
pub struct Invite {
    pub id: InviteId,
    pub token_hash: TokenHash,
    /// Quota in bytes for the account it creates.
    pub max_space: i64,
    pub created_at: UnixTime,
    pub expires_at: UnixTime,
    pub used_at: Option<UnixTime>,
    pub used_by: Option<UserId>,
}

impl Invite {
    /// Whether it can still create an account at `now`.
    pub fn open(&self, now: UnixTime) -> bool {
        self.used_at.is_none() && now < self.expires_at
    }
}

/// One operator action in the audit log.
///
/// Entries name accounts by username and invites by ID. They never hold
/// tokens, passwords, keys, or file and folder names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditEntry {
    /// Assigned by the store; ignored when appending.
    pub id: i64,
    pub at: UnixTime,
    /// Who acted: `cli`, `dashboard`, or another operator surface.
    pub actor: String,
    /// What was done, e.g. `account.delete` or `invite.create`.
    pub action: String,
    /// The account or invite acted on, when there is one.
    pub target: Option<String>,
    /// `ok`, or the kind of failure: `not found`, `invalid` or `failed`.
    pub outcome: String,
}

/// Everything created when an account is provisioned, written atomically.
#[derive(Debug, Clone)]
pub struct NewAccount {
    pub user: User,
    pub keys: Vec<UserKey>,
    pub addresses: Vec<Address>,
}

/// An SRP handshake between `auth/v4/info` and `auth/v4`.
#[derive(Clone)]
pub struct Handshake {
    pub id: HandshakeId,
    pub username: String,
    /// `None` for a decoy handshake of an unknown user.
    pub user_id: Option<UserId>,
    pub secret: Vec<u8>,
    pub server_ephemeral: Vec<u8>,
    pub expires_at: UnixTime,
}

impl std::fmt::Debug for Handshake {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Handshake")
            .field("id", &self.id)
            .field("username", &self.username)
            .field("expires_at", &self.expires_at)
            .finish_non_exhaustive()
    }
}

/// A signed-in client.
#[derive(Debug, Clone)]
pub struct Session {
    pub uid: SessionUid,
    pub user_id: UserId,
    pub access_hash: TokenHash,
    pub refresh_hash: TokenHash,
    pub access_expires_at: UnixTime,
    pub refresh_expires_at: UnixTime,
    /// Password-authenticated scopes (`locked`, `password`) last until then.
    /// Refreshing the session ends them, as on Proton.
    pub password_scope_until: UnixTime,
    pub awaiting_second_factor: bool,
    pub created_at: UnixTime,
    pub last_seen_at: UnixTime,
    /// `x-pm-appversion` the session signed in with.
    pub app_version: String,
    pub user_agent: Option<String>,
}

/// Session scopes. Names follow Proton's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    /// Everything a signed-in client may do.
    Full,
    /// Reading key salts: only right after a password sign-in.
    Locked,
    /// Changing the password: right after a password sign-in, or after
    /// `core/v4/users/password` proves it again.
    Password,
    /// Only `auth/v4/2fa`, `auth/v4/scopes` and logout.
    TwoFactor,
}

impl Scope {
    pub fn name(self) -> &'static str {
        match self {
            Scope::Full => "full",
            Scope::Locked => "locked",
            Scope::Password => "password",
            Scope::TwoFactor => "twofactor",
        }
    }
}

impl Session {
    /// The scopes the session holds at `now`, as sent to clients.
    pub fn scope_names(&self, now: UnixTime) -> Vec<String> {
        if self.awaiting_second_factor {
            return vec![Scope::TwoFactor.name().to_owned()];
        }
        let mut scopes: Vec<String> = ["full", "self", "user", "drive"]
            .into_iter()
            .map(str::to_owned)
            .collect();
        if now < self.password_scope_until {
            scopes.push("locked".into());
            scopes.push("password".into());
        }
        scopes
    }

    pub fn has(&self, scope: Scope, now: UnixTime) -> bool {
        match scope {
            Scope::TwoFactor => true,
            Scope::Full => !self.awaiting_second_factor,
            Scope::Locked | Scope::Password => {
                !self.awaiting_second_factor && now < self.password_scope_until
            }
        }
    }
}
