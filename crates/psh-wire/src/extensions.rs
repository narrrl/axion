//! `axion/v1/*`: Axion's own endpoints, which are not part of the Proton
//! API. Also served under the deprecated `x/v1/*` for one release.
//!
//! Proton itself answers these paths with an error. Before sign-in a client
//! asks `GET axion/v1/server` whether it talks to Axion; after, `GET
//! axion/v1/capabilities` says which of Axion's features it may use.

use serde::{Deserialize, Serialize};

/// Self-hosted profile extension. `DisplayName` follows the upstream `User`
/// schema in `sdk/client/js/src/internal/apiService/coreTypes.ts`.
#[derive(Debug, Deserialize, Serialize)]
pub struct AccountProfile {
    #[serde(rename = "DisplayName")]
    pub display_name: String,
}

/// `PUT axion/v1/photos/volumes/{id}/albums/{id}/hidden`: hide an album, or
/// show it again. `Hidden` is the album's flag that upstream's `AlbumDto`
/// already reports read-only (`sdk/client/js/src/internal/apiService/
/// driveTypes.ts`, `AlbumDto.Hidden`).
#[derive(Debug, Deserialize, Serialize)]
///
/// `SkipBlocked` (Axion, optional): hide even when some photos cannot be
/// hidden. Those are taken out of the album, stay in the timeline, and are
/// listed in the reply's `Skipped`. Without it, one such photo refuses the
/// whole request.
pub struct AlbumHidden {
    #[serde(rename = "Hidden")]
    pub hidden: bool,
    #[serde(rename = "SkipBlocked", default)]
    pub skip_blocked: bool,
}

/// Reply to [`AlbumHidden`]: the photos hiding left in the timeline.
#[derive(Debug, Deserialize, Serialize)]
pub struct AlbumHiddenResponse {
    #[serde(rename = "Skipped")]
    pub skipped: Vec<SkippedPhotoDto>,
}

/// One photo hiding skipped. `Reason` is `shared`, `name-conflict` or
/// `no-timeline-name`.
#[derive(Debug, Deserialize, Serialize)]
pub struct SkippedPhotoDto {
    #[serde(rename = "LinkID")]
    pub link_id: String,
    #[serde(rename = "Reason")]
    pub reason: String,
}

/// `GET axion/v1/capabilities`
#[derive(Debug, Serialize)]
pub struct CapabilitiesResponse {
    /// `"axion"`.
    #[serde(rename = "Server")]
    pub server: &'static str,
    /// `"Axion"`.
    #[serde(rename = "Product")]
    pub product: &'static str,
    #[serde(rename = "Version")]
    pub version: &'static str,
    /// Milestones of the Proton Drive API this server implements, e.g.
    /// `"drive.sharing"`.
    #[serde(rename = "Proton")]
    pub proton: Vec<&'static str>,
    /// Axion's own features, e.g. `"events-stream"`.
    #[serde(rename = "Axion")]
    pub axion: Vec<&'static str>,
    /// Both lists in one, Axion's with an `x.` prefix, as servers before
    /// `axion/v1` sent them. Deprecated.
    #[serde(rename = "Features")]
    pub features: Vec<String>,
}

/// `GET axion/v1/server`: who this server is, before anyone signs in.
/// Unauthenticated and outside the app-version check (axion-client
/// `ServerIdentity`).
#[derive(Debug, Serialize, Deserialize)]
pub struct ServerResponse {
    /// `"Axion"`.
    #[serde(rename = "Product")]
    pub product: String,
    /// The API it speaks besides its own: `"proton-drive"`.
    #[serde(rename = "Api")]
    pub api: String,
    #[serde(rename = "Version")]
    pub version: String,
    /// The instance name its operator set; "Axion" by default.
    #[serde(rename = "Name")]
    pub name: String,
    /// The armored key its own SRP modulus is signed with; null when it
    /// uses Proton's modulus. Clients pin it on first use.
    #[serde(rename = "ModulusKey")]
    pub modulus_key: Option<String>,
    /// `scheme://host` where public links (`/urls/{token}`) are served.
    #[serde(rename = "PublicLinkBase")]
    pub public_link_base: String,
}

/// `GET axion/v1/instance`: what the web app shows before and after sign-in.
/// Unauthenticated.
#[derive(Debug, Serialize, Deserialize)]
pub struct InstanceResponse {
    #[serde(rename = "Name")]
    pub name: String,
    /// A notice from the operator for every user, if any.
    #[serde(rename = "Announcement")]
    pub announcement: Option<String>,
    /// Days items stay in the trash; `None` keeps them until deleted.
    #[serde(rename = "TrashRetentionDays")]
    pub trash_retention_days: Option<u64>,
}

// ---- Search indexes ---------------------------------------------------------

/// One synced search index, without its content.
#[derive(Debug, Serialize, Deserialize)]
pub struct SearchIndexInfo {
    #[serde(rename = "Name")]
    pub name: String,
    #[serde(rename = "Revision")]
    pub revision: i64,
    /// Bytes of content.
    #[serde(rename = "Size")]
    pub size: i64,
    #[serde(rename = "ModifyTime")]
    pub modify_time: i64,
}

/// `GET axion/v1/search-indexes`
#[derive(Debug, Serialize, Deserialize)]
pub struct SearchIndexesResponse {
    #[serde(rename = "Indexes")]
    pub indexes: Vec<SearchIndexInfo>,
    /// Largest content one index may hold, in bytes.
    #[serde(rename = "MaxSize")]
    pub max_size: usize,
    /// Most indexes one user may keep.
    #[serde(rename = "MaxCount")]
    pub max_count: usize,
}

/// `GET axion/v1/search-indexes/{name}`
#[derive(Debug, Serialize, Deserialize)]
pub struct SearchIndexResponse {
    #[serde(rename = "Index")]
    pub index: SearchIndexInfo,
    /// The content, base64. Encrypted by the client; opaque here.
    #[serde(rename = "Data")]
    pub data: String,
}

/// `PUT axion/v1/search-indexes/{name}`
#[derive(Debug, Serialize, Deserialize)]
pub struct PutSearchIndexRequest {
    /// The revision the client last read, 0 to create the index. Any other
    /// value than the stored one is refused with `2000`.
    #[serde(rename = "Revision")]
    pub revision: i64,
    /// The content, base64.
    #[serde(rename = "Data")]
    pub data: String,
}

/// `PUT axion/v1/search-indexes/{name}` answer.
#[derive(Debug, Serialize, Deserialize)]
pub struct PutSearchIndexResponse {
    #[serde(rename = "Index")]
    pub index: SearchIndexInfo,
}

/// `DELETE axion/v1/search-indexes/{name}` query.
#[derive(Debug, Default, Deserialize)]
pub struct DeleteSearchIndexQuery {
    /// When given, the delete is refused with `2000` unless the index is
    /// still at this revision.
    #[serde(rename = "Revision", default)]
    pub revision: Option<i64>,
}

// ---- Event push -------------------------------------------------------------

/// `GET axion/v1/events/stream` query: the volumes to watch, comma-separated
/// IDs, as returned by `GET drive/volumes` or a share's `VolumeID`.
#[derive(Debug, Serialize, Deserialize)]
pub struct EventStreamQuery {
    #[serde(rename = "Volumes")]
    pub volumes: String,
}

/// Data of an `event: volume` frame on `axion/v1/events/stream`: the volume's
/// latest event ID changed. Clients then read
/// `v2/volumes/{VolumeID}/events/{cursor}` as they would after polling
/// `volumes/{VolumeID}/events/latest`.
#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct VolumeEventNotice {
    #[serde(rename = "VolumeID")]
    pub volume_id: String,
    #[serde(rename = "EventID")]
    pub event_id: String,
}

// ---- Session forks ------------------------------------------------------------

/// `POST axion/v1/sessions/fork`, with the parent's UID in `x-pm-uid`. The
/// answer is a [`RefreshResponse`](crate::auth::RefreshResponse) for the
/// new session. Axion's own: Proton forks sessions through
/// `auth/v4/sessions/forks` selectors, which hand one session to another
/// app, not a lasting parent to a browser's tabs.
#[derive(Debug, Serialize, Deserialize)]
pub struct ForkSessionRequest {
    #[serde(rename = "RefreshToken")]
    pub refresh_token: String,
}

// ---- Invite sign-up -----------------------------------------------------------

/// `POST axion/v1/signup/check`
#[derive(Debug, Serialize, Deserialize)]
pub struct SignupCheckRequest {
    #[serde(rename = "Token")]
    pub token: String,
}

/// `POST axion/v1/signup/check` answer: what the invite offers.
#[derive(Debug, Serialize, Deserialize)]
pub struct SignupCheckResponse {
    /// The new address is `{Username}@{Domain}`.
    #[serde(rename = "Domain")]
    pub domain: String,
    /// Quota of the new account in bytes.
    #[serde(rename = "MaxSpace")]
    pub max_space: i64,
    #[serde(rename = "ExpireTime")]
    pub expire_time: i64,
}

/// `POST axion/v1/signup`: an account the client prepared. Every key arrives
/// locked; the server never sees the password. The key shapes follow
/// `core/v4/users` and `core/v4/addresses` (psh-wire::core), and `Auth`
/// follows the password verifier of `core/v4/keys/private`.
#[derive(Debug, Serialize, Deserialize)]
pub struct SignupRequest {
    #[serde(rename = "Token")]
    pub token: String,
    #[serde(rename = "Username")]
    pub username: String,
    #[serde(rename = "DisplayName", default)]
    pub display_name: String,
    #[serde(rename = "UserKey")]
    pub user_key: SignupUserKey,
    #[serde(rename = "AddressKey")]
    pub address_key: SignupAddressKey,
    #[serde(rename = "Auth")]
    pub auth: SignupVerifier,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct SignupUserKey {
    /// Armored, locked with `bcrypt(password, KeySalt)` as clients derive it.
    #[serde(rename = "PrivateKey")]
    pub private_key: String,
    #[serde(rename = "Fingerprint")]
    pub fingerprint: String,
    /// Base64, 16 bytes.
    #[serde(rename = "KeySalt")]
    pub key_salt: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct SignupAddressKey {
    #[serde(rename = "PrivateKey")]
    pub private_key: String,
    #[serde(rename = "PublicKey")]
    pub public_key: String,
    #[serde(rename = "Fingerprint")]
    pub fingerprint: String,
    /// The address key's passphrase, encrypted to the user key.
    #[serde(rename = "Token")]
    pub token: String,
    /// The user key's detached signature over that passphrase.
    #[serde(rename = "Signature")]
    pub signature: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct SignupVerifier {
    #[serde(rename = "Version")]
    pub version: u8,
    #[serde(rename = "ModulusID")]
    pub modulus_id: String,
    /// Base64, 10 bytes.
    #[serde(rename = "Salt")]
    pub salt: String,
    /// Base64, 256 bytes.
    #[serde(rename = "Verifier")]
    pub verifier: String,
}

/// `POST axion/v1/signup` answer.
#[derive(Debug, Serialize, Deserialize)]
pub struct SignupResponse {
    #[serde(rename = "UserID")]
    pub user_id: String,
    #[serde(rename = "Username")]
    pub username: String,
    #[serde(rename = "Email")]
    pub email: String,
}

// ---- Mail -------------------------------------------------------------------

/// A received message as `axion/v1/mail` lists it. `Header` is an armored
/// OpenPGP message encrypted to the recipient address's key; it holds a
/// JSON summary: `From`, `To`, `Cc` and `ReplyTo` as lists of
/// `{Name, Address}`, `Subject`, `Date` (Unix time), `MessageID`,
/// `Snippet` and `Attachments` (a count).
#[derive(Debug, Serialize, Deserialize)]
pub struct MailMessageInfo {
    #[serde(rename = "ID")]
    pub id: String,
    #[serde(rename = "AddressID")]
    pub address_id: String,
    /// 0 inbox, 1 archive, 2 spam, 3 trash.
    #[serde(rename = "Mailbox")]
    pub mailbox: u8,
    #[serde(rename = "Seen")]
    pub seen: bool,
    #[serde(rename = "Flagged")]
    pub flagged: bool,
    /// When this server accepted the message.
    #[serde(rename = "ReceiveTime")]
    pub receive_time: i64,
    /// Bytes of the encrypted body.
    #[serde(rename = "Size")]
    pub size: i64,
    #[serde(rename = "Header")]
    pub header: String,
}

/// Message counts of one mailbox.
#[derive(Debug, Serialize, Deserialize)]
pub struct MailboxInfo {
    #[serde(rename = "Mailbox")]
    pub mailbox: u8,
    #[serde(rename = "Total")]
    pub total: i64,
    #[serde(rename = "Unread")]
    pub unread: i64,
}

/// `GET axion/v1/mail/mailboxes`
#[derive(Debug, Serialize, Deserialize)]
pub struct MailboxesResponse {
    #[serde(rename = "Mailboxes")]
    pub mailboxes: Vec<MailboxInfo>,
}

/// `GET axion/v1/mail/messages?Mailbox=&Page=&PageSize=`
#[derive(Debug, Deserialize)]
pub struct MailMessagesQuery {
    #[serde(rename = "Mailbox", default)]
    pub mailbox: i64,
    #[serde(rename = "Page", default)]
    pub page: u32,
    #[serde(rename = "PageSize", default = "default_mail_page_size")]
    pub page_size: u32,
}

fn default_mail_page_size() -> u32 {
    50
}

/// `GET axion/v1/mail/messages`, newest first.
#[derive(Debug, Serialize, Deserialize)]
pub struct MailMessagesResponse {
    #[serde(rename = "Messages")]
    pub messages: Vec<MailMessageInfo>,
}

/// `GET` and `PUT axion/v1/mail/messages/{id}`
#[derive(Debug, Serialize, Deserialize)]
pub struct MailMessageResponse {
    #[serde(rename = "Message")]
    pub message: MailMessageInfo,
}

/// `GET axion/v1/mail/messages/{id}/body`
#[derive(Debug, Serialize, Deserialize)]
pub struct MailBodyResponse {
    /// Base64 of a binary OpenPGP message encrypted to the recipient
    /// address's key. It holds the RFC 5322 message exactly as received.
    #[serde(rename = "Data")]
    pub data: String,
}

/// `PUT axion/v1/mail/messages/{id}`: fields left out stay as they are.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct UpdateMailRequest {
    #[serde(rename = "Mailbox", default, skip_serializing_if = "Option::is_none")]
    pub mailbox: Option<i64>,
    #[serde(rename = "Seen", default, skip_serializing_if = "Option::is_none")]
    pub seen: Option<bool>,
    #[serde(rename = "Flagged", default, skip_serializing_if = "Option::is_none")]
    pub flagged: Option<bool>,
}
