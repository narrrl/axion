//! Public links: the owner's `shares/{id}/urls`, the visitor's handshake on
//! `urls/{token}`, and bookmarks.
//!
//! Shapes follow the SDK DTOs in
//! `proton-sdk-rs/crates/proton-drive-rs/src/dtos.rs`
//! (`CreatePublicLinkRequest`, `PublicLinkSettingsDto`, `ShareUrlDto`,
//! `PublicLinkInfoResponse`, `PublicLinkAuthResponse`, `BookmarkDto`) and
//! the upstream schema `driveTypes.ts`.

use serde::{Deserialize, Serialize};

// ---- Owner ----------------------------------------------------------------

/// `POST shares/{id}/urls` (SDK `CreatePublicLinkRequest`) and
/// `PUT shares/{id}/urls/{id}` (SDK `UpdatePublicLinkRequest`, which has no
/// `CreatorEmail` and sends `ExpirationTime: null` to clear an expiry).
#[derive(Debug, Deserialize)]
pub struct ShareUrlRequest {
    #[serde(rename = "CreatorEmail", default)]
    pub creator_email: Option<String>,
    #[serde(rename = "ExpirationTime", default)]
    pub expiration_time: Option<i64>,
    #[serde(rename = "Permissions")]
    pub permissions: i64,
    #[serde(rename = "Flags")]
    pub flags: i64,
    #[serde(rename = "SharePasswordSalt")]
    pub share_password_salt: String,
    #[serde(rename = "SharePassphraseKeyPacket")]
    pub share_passphrase_key_packet: String,
    #[serde(rename = "Password")]
    pub password: String,
    #[serde(rename = "UrlPasswordSalt")]
    pub url_password_salt: String,
    #[serde(rename = "SRPVerifier")]
    pub srp_verifier: String,
    #[serde(rename = "SRPModulusID")]
    pub srp_modulus_id: String,
    #[serde(rename = "MaxAccesses", default)]
    pub max_accesses: i64,
}

/// SDK `CreatePublicLinkResponse`.
#[derive(Debug, Serialize)]
pub struct CreateShareUrlResponse {
    #[serde(rename = "ShareURL")]
    pub share_url: ShareUrlItem,
}

/// SDK `ShareUrlsResponse`.
#[derive(Debug, Serialize)]
pub struct ShareUrlsResponse {
    #[serde(rename = "ShareURLs")]
    pub share_urls: Vec<ShareUrlItem>,
}

/// SDK `ShareUrlDto`; upstream `ShareURLResponseDto`.
#[derive(Debug, Serialize)]
pub struct ShareUrlItem {
    #[serde(rename = "ShareURLID")]
    pub share_url_id: String,
    #[serde(rename = "ShareID")]
    pub share_id: String,
    #[serde(rename = "Token")]
    pub token: String,
    /// `https://<host>/urls/{token}`; clients append `#` and the password.
    #[serde(rename = "PublicUrl")]
    pub public_url: String,
    #[serde(rename = "CreatorEmail")]
    pub creator_email: String,
    #[serde(rename = "Password")]
    pub password: String,
    #[serde(rename = "SharePasswordSalt")]
    pub share_password_salt: String,
    #[serde(rename = "SharePassphraseKeyPacket")]
    pub share_passphrase_key_packet: String,
    #[serde(rename = "CreateTime")]
    pub create_time: i64,
    #[serde(rename = "ExpirationTime")]
    pub expiration_time: Option<i64>,
    #[serde(rename = "Permissions")]
    pub permissions: u8,
    #[serde(rename = "Flags")]
    pub flags: i64,
    #[serde(rename = "MaxAccesses")]
    pub max_accesses: i64,
    #[serde(rename = "NumAccesses")]
    pub num_accesses: i64,
    #[serde(rename = "UrlPasswordSalt")]
    pub url_password_salt: String,
    #[serde(rename = "SRPVerifier")]
    pub srp_verifier: String,
    #[serde(rename = "SRPModulusID")]
    pub srp_modulus_id: String,
}

// ---- Visitor --------------------------------------------------------------

/// `GET urls/{token}/info` (SDK `PublicLinkInfoResponse`).
#[derive(Debug, Serialize)]
pub struct LinkInfoResponse {
    #[serde(rename = "Version")]
    pub version: u8,
    #[serde(rename = "Modulus")]
    pub modulus: String,
    #[serde(rename = "ServerEphemeral")]
    pub server_ephemeral: String,
    #[serde(rename = "UrlPasswordSalt")]
    pub url_password_salt: String,
    #[serde(rename = "SRPSession")]
    pub srp_session: String,
    #[serde(rename = "Flags")]
    pub flags: i64,
    /// `0`: a Drive link, not one of another app's.
    #[serde(rename = "VendorType")]
    pub vendor_type: i32,
}

/// `POST urls/{token}/auth` (SDK `PublicLinkAuthRequest`).
#[derive(Debug, Deserialize)]
pub struct LinkAuthRequest {
    #[serde(rename = "ClientProof")]
    pub client_proof: String,
    #[serde(rename = "ClientEphemeral")]
    pub client_ephemeral: String,
    #[serde(rename = "SRPSession")]
    pub srp_session: String,
}

/// SDK `PublicLinkAuthResponse`.
#[derive(Debug, Serialize)]
pub struct LinkAuthResponse {
    #[serde(rename = "ServerProof")]
    pub server_proof: String,
    #[serde(rename = "UID")]
    pub uid: String,
    #[serde(rename = "AccessToken")]
    pub access_token: String,
    #[serde(rename = "ExpiresIn")]
    pub expires_in: u64,
    #[serde(rename = "Share")]
    pub share: LinkAuthShare,
}

/// SDK `PublicLinkShareDto`.
#[derive(Debug, Serialize)]
pub struct LinkAuthShare {
    #[serde(rename = "VolumeID")]
    pub volume_id: String,
    #[serde(rename = "LinkID")]
    pub link_id: String,
    #[serde(rename = "SharePasswordSalt")]
    pub share_password_salt: String,
    #[serde(rename = "ShareKey")]
    pub share_key: String,
    #[serde(rename = "SharePassphrase")]
    pub share_passphrase: String,
    #[serde(rename = "PublicPermissions")]
    pub public_permissions: u8,
}

// ---- Bookmarks ------------------------------------------------------------

/// `POST v2/urls/{token}/bookmark` (SDK `CreateBookmarkRequest`).
#[derive(Debug, Deserialize)]
pub struct CreateBookmarkRequest {
    #[serde(rename = "BookmarkShareURL")]
    pub bookmark_share_url: BookmarkShareUrl,
}

/// SDK `BookmarkShareUrlDto`.
#[derive(Debug, Deserialize)]
pub struct BookmarkShareUrl {
    #[serde(rename = "EncryptedUrlPassword")]
    pub encrypted_url_password: String,
    #[serde(rename = "AddressID")]
    pub address_id: String,
    #[serde(rename = "AddressKeyID")]
    pub address_key_id: String,
}

/// `GET v2/shared-bookmarks` (SDK `BookmarksResponse`).
#[derive(Debug, Serialize)]
pub struct BookmarksResponse {
    #[serde(rename = "Bookmarks")]
    pub bookmarks: Vec<BookmarkItem>,
}

/// SDK `BookmarkDto`.
#[derive(Debug, Serialize)]
pub struct BookmarkItem {
    #[serde(rename = "EncryptedUrlPassword")]
    pub encrypted_url_password: String,
    #[serde(rename = "CreateTime")]
    pub create_time: i64,
    #[serde(rename = "Token")]
    pub token: BookmarkToken,
}

/// SDK `BookmarkTokenDto`: what opening and naming the link takes.
#[derive(Debug, Serialize)]
pub struct BookmarkToken {
    #[serde(rename = "Token")]
    pub token: String,
    #[serde(rename = "LinkType")]
    pub link_type: u8,
    #[serde(rename = "LinkID")]
    pub link_id: String,
    #[serde(rename = "VolumeID")]
    pub volume_id: String,
    #[serde(rename = "Flags")]
    pub flags: i64,
    #[serde(rename = "Permissions")]
    pub permissions: u8,
    #[serde(rename = "SharePasswordSalt")]
    pub share_password_salt: String,
    #[serde(rename = "ShareKey")]
    pub share_key: String,
    #[serde(rename = "SharePassphrase")]
    pub share_passphrase: String,
    #[serde(rename = "Name")]
    pub name: String,
    #[serde(rename = "NodeKey")]
    pub node_key: String,
    #[serde(rename = "NodePassphrase")]
    pub node_passphrase: String,
    #[serde(rename = "MIMEType")]
    pub media_type: Option<String>,
    #[serde(rename = "ContentKeyPacket")]
    pub content_key_packet: Option<String>,
}
