//! `drive/*` for files: drafts, revisions, blocks and thumbnails, plus the
//! storage endpoint's error-free shapes.
//!
//! Requests follow what proton-drive-rs sends (`crates/proton-drive-rs/src/
//! dtos.rs` in proton-sdk-rs); responses follow the upstream schema
//! (`sdk/client/js/src/internal/apiService/driveTypes.ts`) where it names
//! more fields than the SDK reads.

use serde::{Deserialize, Serialize};

// ---- Link details ---------------------------------------------------------

/// Upstream `FileDto`; SDK `FileDto`.
#[derive(Debug, Clone, Serialize)]
pub struct File {
    #[serde(rename = "MediaType")]
    pub media_type: String,
    #[serde(rename = "TotalEncryptedSize")]
    pub total_encrypted_size: i64,
    /// Base64.
    #[serde(rename = "ContentKeyPacket")]
    pub content_key_packet: String,
    #[serde(rename = "ContentKeyPacketSignature")]
    pub content_key_packet_signature: String,
    #[serde(rename = "ActiveRevision")]
    pub active_revision: Option<ActiveRevision>,
}

/// Upstream `ActiveRevisionDto`; SDK `ActiveRevisionDto`.
#[derive(Debug, Clone, Serialize)]
pub struct ActiveRevision {
    #[serde(rename = "RevisionID")]
    pub revision_id: String,
    #[serde(rename = "CreateTime")]
    pub create_time: i64,
    #[serde(rename = "State")]
    pub state: u8,
    #[serde(rename = "EncryptedSize")]
    pub encrypted_size: i64,
    #[serde(rename = "ChecksumVerified")]
    pub checksum_verified: bool,
    #[serde(rename = "ManifestSignature")]
    pub manifest_signature: Option<String>,
    #[serde(rename = "SignatureEmail")]
    pub signature_email: Option<String>,
    #[serde(rename = "XAttr")]
    pub xattr: Option<String>,
    #[serde(rename = "Thumbnails")]
    pub thumbnails: Vec<Thumbnail>,
}

/// Upstream `ThumbnailResponseDto`; SDK `ThumbnailDto`.
#[derive(Debug, Clone, Serialize)]
pub struct Thumbnail {
    #[serde(rename = "ThumbnailID")]
    pub thumbnail_id: String,
    #[serde(rename = "Type")]
    pub kind: u8,
    /// Base64 SHA-256 of the encrypted thumbnail.
    #[serde(rename = "Hash")]
    pub hash: String,
    #[serde(rename = "Size")]
    pub size: i64,
}

// ---- Drafts ---------------------------------------------------------------

/// `POST v2/volumes/{id}/files`; SDK `FileCreationRequest`.
#[derive(Debug, Deserialize)]
pub struct CreateFileRequest {
    #[serde(rename = "Name")]
    pub name: String,
    #[serde(rename = "Hash")]
    pub hash: String,
    #[serde(rename = "ParentLinkID")]
    pub parent_link_id: String,
    #[serde(rename = "NodePassphrase")]
    pub node_passphrase: String,
    #[serde(rename = "NodePassphraseSignature")]
    pub node_passphrase_signature: String,
    #[serde(rename = "NodeKey")]
    pub node_key: String,
    #[serde(rename = "MIMEType")]
    pub mime_type: String,
    #[serde(rename = "ContentKeyPacket")]
    pub content_key_packet: String,
    #[serde(rename = "ContentKeyPacketSignature")]
    pub content_key_packet_signature: String,
    /// `null` from a public link's anonymous visitor.
    #[serde(rename = "SignatureAddress", alias = "SignatureEmail", default)]
    pub signature_address: Option<String>,
    #[serde(rename = "ClientUID", default)]
    pub client_uid: Option<String>,
    #[serde(rename = "IntendedUploadSize", default)]
    pub intended_upload_size: Option<i64>,
}

/// SDK `FileCreationResponse`.
#[derive(Debug, Serialize)]
pub struct CreateFileResponse {
    #[serde(rename = "File")]
    pub file: CreatedFile,
}

#[derive(Debug, Serialize)]
pub struct CreatedFile {
    #[serde(rename = "ID")]
    pub id: String,
    #[serde(rename = "RevisionID")]
    pub revision_id: String,
}

/// `POST v2/volumes/{id}/files/{id}/revisions`; SDK
/// `RevisionCreationRequest`.
#[derive(Debug, Deserialize)]
pub struct CreateRevisionRequest {
    #[serde(rename = "CurrentRevisionID")]
    pub current_revision_id: String,
    #[serde(rename = "ClientUID", default)]
    pub client_uid: Option<String>,
    #[serde(rename = "IntendedUploadSize", default)]
    pub intended_upload_size: Option<i64>,
}

/// SDK `RevisionCreationResponse`.
#[derive(Debug, Serialize)]
pub struct CreateRevisionResponse {
    #[serde(rename = "Revision")]
    pub revision: CreatedRevision,
}

#[derive(Debug, Serialize)]
pub struct CreatedRevision {
    #[serde(rename = "ID")]
    pub id: String,
}

/// SDK `BlockVerificationInputResponse`.
#[derive(Debug, Serialize)]
pub struct VerificationResponse {
    /// Base64.
    #[serde(rename = "VerificationCode")]
    pub verification_code: String,
    /// Base64.
    #[serde(rename = "ContentKeyPacket")]
    pub content_key_packet: String,
}

// ---- Small uploads --------------------------------------------------------

/// The `Metadata` part of `POST v2/volumes/{id}/files/small`; SDK
/// `SmallFileUploadMetadataRequest`. The payloads travel as the
/// `ContentBlock` and `ThumbnailBlockType_{type}` parts.
#[derive(Debug, Deserialize)]
pub struct SmallFileMetadata {
    #[serde(rename = "Name")]
    pub name: String,
    #[serde(rename = "NameHash", alias = "Hash")]
    pub name_hash: String,
    #[serde(rename = "ParentLinkID")]
    pub parent_link_id: String,
    #[serde(rename = "NodePassphrase")]
    pub node_passphrase: String,
    #[serde(rename = "NodePassphraseSignature")]
    pub node_passphrase_signature: String,
    #[serde(rename = "NodeKey")]
    pub node_key: String,
    #[serde(rename = "MIMEType")]
    pub mime_type: String,
    #[serde(rename = "ContentKeyPacket")]
    pub content_key_packet: String,
    #[serde(rename = "ContentKeyPacketSignature")]
    pub content_key_packet_signature: String,
    #[serde(flatten)]
    pub content: SmallContentMetadata,
}

/// The `Metadata` part of `POST .../files/{id}/revisions/small`; SDK
/// `SmallRevisionUploadMetadataRequest`.
#[derive(Debug, Deserialize)]
pub struct SmallRevisionMetadata {
    #[serde(rename = "CurrentRevisionID")]
    pub current_revision_id: String,
    #[serde(flatten)]
    pub content: SmallContentMetadata,
}

/// What both small-upload metadata parts carry about the content.
#[derive(Debug, Deserialize)]
pub struct SmallContentMetadata {
    #[serde(rename = "ManifestSignature")]
    pub manifest_signature: String,
    #[serde(rename = "SignatureEmail", alias = "SignatureAddress")]
    pub signature_email: String,
    #[serde(rename = "ChecksumVerified", default)]
    pub checksum_verified: bool,
    #[serde(rename = "XAttr")]
    pub xattr: String,
    #[serde(rename = "ContentBlockEncSignature", default)]
    pub content_block_enc_signature: Option<String>,
    #[serde(rename = "ContentBlockVerificationToken", default)]
    pub content_block_verification_token: Option<String>,
    /// Recorded for files on a photos volume, ignored elsewhere.
    #[serde(rename = "Photo", default)]
    pub photo: Option<crate::photos::PhotoAttributes>,
}

/// SDK `SmallUploadResponse`.
#[derive(Debug, Serialize)]
pub struct SmallUploadResponse {
    #[serde(rename = "LinkID")]
    pub link_id: String,
    #[serde(rename = "RevisionID")]
    pub revision_id: String,
}

// ---- Blocks ---------------------------------------------------------------

/// `POST blocks`; SDK `BlockUploadPreparationRequest`.
#[derive(Debug, Deserialize)]
pub struct RequestUploadRequest {
    /// `null` from a public link's anonymous visitor.
    #[serde(rename = "AddressID", default)]
    pub address_id: Option<String>,
    #[serde(rename = "VolumeID")]
    pub volume_id: String,
    #[serde(rename = "LinkID")]
    pub link_id: String,
    #[serde(rename = "RevisionID")]
    pub revision_id: String,
    #[serde(rename = "BlockList", default)]
    pub block_list: Vec<BlockUploadInfo>,
    #[serde(rename = "ThumbnailList", default)]
    pub thumbnail_list: Vec<ThumbnailUploadInfo>,
}

/// SDK `BlockCreationRequest`.
#[derive(Debug, Deserialize)]
pub struct BlockUploadInfo {
    #[serde(rename = "Index")]
    pub index: u32,
    #[serde(rename = "Size")]
    pub size: i64,
    #[serde(rename = "EncSignature")]
    pub enc_signature: String,
    #[serde(rename = "Hash")]
    pub hash: String,
    #[serde(rename = "Verifier")]
    pub verifier: BlockVerifier,
}

#[derive(Debug, Deserialize)]
pub struct BlockVerifier {
    #[serde(rename = "Token")]
    pub token: String,
}

/// SDK `ThumbnailCreationRequest`.
#[derive(Debug, Deserialize)]
pub struct ThumbnailUploadInfo {
    #[serde(rename = "Size")]
    pub size: i64,
    #[serde(rename = "Type")]
    pub kind: u8,
    #[serde(rename = "Hash")]
    pub hash: String,
}

/// SDK `BlockUploadPreparationResponse`.
#[derive(Debug, Serialize)]
pub struct RequestUploadResponse {
    #[serde(rename = "UploadLinks")]
    pub upload_links: Vec<UploadLink>,
    #[serde(rename = "ThumbnailLinks")]
    pub thumbnail_links: Vec<UploadLink>,
}

/// SDK `BlockUploadTarget`.
#[derive(Debug, Serialize)]
pub struct UploadLink {
    #[serde(rename = "BareURL")]
    pub bare_url: String,
    #[serde(rename = "Token")]
    pub token: String,
    #[serde(rename = "Index", skip_serializing_if = "Option::is_none")]
    pub index: Option<u32>,
    #[serde(rename = "ThumbnailType", skip_serializing_if = "Option::is_none")]
    pub thumbnail_type: Option<u8>,
}

// ---- Revisions ------------------------------------------------------------

/// `PUT v2/volumes/{id}/files/{id}/revisions/{id}`; SDK
/// `RevisionUpdateRequest`.
#[derive(Debug, Deserialize)]
pub struct CommitRevisionRequest {
    #[serde(rename = "ManifestSignature")]
    pub manifest_signature: String,
    /// `null` from a public link's anonymous visitor.
    #[serde(rename = "SignatureAddress", alias = "SignatureEmail", default)]
    pub signature_address: Option<String>,
    #[serde(rename = "ChecksumVerified", default)]
    pub checksum_verified: bool,
    #[serde(rename = "XAttr", default)]
    pub xattr: Option<String>,
    /// Recorded for files on a photos volume, ignored elsewhere.
    #[serde(rename = "Photo", default)]
    pub photo: Option<crate::photos::PhotoAttributes>,
}

/// `GET .../revisions/{id}` query.
#[derive(Debug, Deserialize)]
pub struct RevisionQuery {
    #[serde(rename = "FromBlockIndex", default)]
    pub from_block_index: Option<u32>,
    #[serde(rename = "PageSize", default)]
    pub page_size: Option<usize>,
    /// `0`/`1` or `false`/`true`; the SDK sends both.
    #[serde(rename = "NoBlockUrls", default)]
    pub no_block_urls: Option<String>,
}

impl RevisionQuery {
    pub fn wants_urls(&self) -> bool {
        !matches!(self.no_block_urls.as_deref(), Some("1" | "true"))
    }
}

/// `GET .../revisions/{id}`; SDK `RevisionResponse` and
/// `RevisionMetadataResponse`.
#[derive(Debug, Serialize)]
pub struct RevisionResponse {
    #[serde(rename = "Revision")]
    pub revision: Revision,
}

/// `GET .../revisions`; SDK `RevisionListResponse`.
#[derive(Debug, Serialize)]
pub struct RevisionsResponse {
    #[serde(rename = "Revisions")]
    pub revisions: Vec<Revision>,
}

/// A revision: the SDK's `RevisionDto` and `RevisionListItemDto` in one.
/// `Blocks` is empty in listings.
#[derive(Debug, Serialize)]
pub struct Revision {
    #[serde(rename = "ID")]
    pub id: String,
    #[serde(rename = "State")]
    pub state: u8,
    #[serde(rename = "CreateTime")]
    pub create_time: i64,
    #[serde(rename = "Size")]
    pub size: i64,
    #[serde(rename = "ManifestSignature")]
    pub manifest_signature: Option<String>,
    #[serde(rename = "SignatureEmail")]
    pub signature_email: Option<String>,
    #[serde(rename = "XAttr")]
    pub xattr: Option<String>,
    #[serde(rename = "Thumbnails")]
    pub thumbnails: Vec<Thumbnail>,
    #[serde(rename = "Blocks")]
    pub blocks: Vec<Block>,
}

/// Upstream `BlockResponseDto`; SDK `BlockDto`. `BareURL` and `Token` are
/// null when URLs were not asked for.
#[derive(Debug, Serialize)]
pub struct Block {
    #[serde(rename = "Index")]
    pub index: u32,
    #[serde(rename = "Hash")]
    pub hash: String,
    #[serde(rename = "Size")]
    pub size: i64,
    #[serde(rename = "EncSignature")]
    pub enc_signature: Option<String>,
    #[serde(rename = "BareURL")]
    pub bare_url: Option<String>,
    #[serde(rename = "Token")]
    pub token: Option<String>,
}

// ---- Thumbnails -----------------------------------------------------------

/// `POST volumes/{id}/thumbnails`; SDK `ThumbnailBlockListRequest`.
#[derive(Debug, Deserialize)]
pub struct ThumbnailsRequest {
    #[serde(rename = "ThumbnailIDs")]
    pub thumbnail_ids: Vec<String>,
}

/// SDK `ThumbnailBlockListResponse`.
#[derive(Debug, Serialize)]
pub struct ThumbnailsResponse {
    #[serde(rename = "Thumbnails")]
    pub thumbnails: Vec<ThumbnailBlock>,
    #[serde(rename = "Errors")]
    pub errors: Vec<ThumbnailError>,
}

#[derive(Debug, Serialize)]
pub struct ThumbnailBlock {
    #[serde(rename = "ThumbnailID")]
    pub thumbnail_id: String,
    #[serde(rename = "BareURL")]
    pub bare_url: String,
    #[serde(rename = "Token")]
    pub token: String,
}

#[derive(Debug, Serialize)]
pub struct ThumbnailError {
    #[serde(rename = "ThumbnailID")]
    pub thumbnail_id: String,
    #[serde(rename = "Error")]
    pub error: String,
    #[serde(rename = "Code")]
    pub code: crate::Code,
}

/// `POST volumes/{id}/revisions/thumbnails`; SDK `RevisionThumbnailListRequest`.
#[derive(Debug, Deserialize)]
pub struct RevisionThumbnailsRequest {
    #[serde(rename = "RevisionIDs")]
    pub revision_ids: Vec<String>,
    #[serde(rename = "Type")]
    pub kind: u8,
}

/// SDK `RevisionThumbnailListResponse`. A revision without a thumbnail of the
/// type asked for is in neither list.
#[derive(Debug, Serialize)]
pub struct RevisionThumbnailsResponse {
    #[serde(rename = "Thumbnails")]
    pub thumbnails: Vec<RevisionThumbnail>,
    #[serde(rename = "Errors")]
    pub errors: Vec<RevisionThumbnailError>,
}

#[derive(Debug, Serialize)]
pub struct RevisionThumbnail {
    #[serde(rename = "RevisionID")]
    pub revision_id: String,
    #[serde(rename = "BareURL")]
    pub bare_url: String,
    #[serde(rename = "Token")]
    pub token: String,
}

#[derive(Debug, Serialize)]
pub struct RevisionThumbnailError {
    #[serde(rename = "RevisionID")]
    pub revision_id: String,
    #[serde(rename = "Error")]
    pub error: String,
    #[serde(rename = "Code")]
    pub code: crate::Code,
}

// ---- Copies ---------------------------------------------------------------

/// `POST volumes/{id}/links/{id}/copy`; SDK `CopyLinkRequest`, upstream
/// `PostCopyNodeRequest`.
#[derive(Debug, Deserialize)]
pub struct CopyRequest {
    #[serde(rename = "TargetVolumeID")]
    pub target_volume_id: String,
    #[serde(rename = "TargetParentLinkID")]
    pub target_parent_link_id: String,
    #[serde(rename = "NodePassphrase")]
    pub node_passphrase: String,
    #[serde(rename = "NodePassphraseSignature", default)]
    pub node_passphrase_signature: Option<String>,
    #[serde(rename = "SignatureEmail", default)]
    pub signature_email: Option<String>,
    #[serde(rename = "Name")]
    pub name: String,
    #[serde(rename = "NameSignatureEmail")]
    pub name_signature_email: String,
    #[serde(rename = "Hash")]
    pub hash: String,
    /// Only when copying a photo onto a photos volume (SDK
    /// `CopyPhotoRequest`, upstream `PhotosDto`).
    #[serde(rename = "Photos", default)]
    pub photos: Option<CopyPhotos>,
}

/// Upstream `PhotosDto`; SDK `CopyPhotoContent`.
#[derive(Debug, Deserialize)]
pub struct CopyPhotos {
    #[serde(rename = "ContentHash")]
    pub content_hash: String,
    #[serde(rename = "RelatedPhotos", default)]
    pub related_photos: Vec<CopyRelatedPhoto>,
}

/// Upstream `RelatedPhotoDto`; SDK `CopyPhotoRelatedItem`.
#[derive(Debug, Deserialize)]
pub struct CopyRelatedPhoto {
    #[serde(rename = "LinkID")]
    pub link_id: String,
    #[serde(rename = "Name")]
    pub name: String,
    #[serde(rename = "Hash")]
    pub hash: String,
    #[serde(rename = "NodePassphrase")]
    pub node_passphrase: String,
    #[serde(rename = "ContentHash")]
    pub content_hash: String,
}

/// SDK `CopyLinkResponse`.
#[derive(Debug, Serialize)]
pub struct CopyResponse {
    #[serde(rename = "LinkID")]
    pub link_id: String,
}

// ---- Folders --------------------------------------------------------------

/// `GET volumes/{id}/folders/{id}/calculate-descendents-size`; SDK
/// `FolderSizeResponse`. The API spells it "descendents".
#[derive(Debug, Serialize)]
pub struct FolderSizeResponse {
    #[serde(rename = "DescendentsSize")]
    pub descendents_size: i64,
    #[serde(rename = "DescendentsCount")]
    pub descendents_count: i64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn block_urls_are_left_out_on_request() {
        let query = |value: Option<&str>| RevisionQuery {
            from_block_index: None,
            page_size: None,
            no_block_urls: value.map(str::to_owned),
        };
        assert!(query(None).wants_urls());
        assert!(query(Some("0")).wants_urls());
        assert!(!query(Some("1")).wants_urls());
        assert!(!query(Some("true")).wants_urls());
    }

    #[test]
    fn upload_links_name_their_block_or_thumbnail() {
        let link = UploadLink {
            bare_url: "https://storage.example/blocks/b".into(),
            token: "t".into(),
            index: Some(1),
            thumbnail_type: None,
        };
        let json = serde_json::to_value(&link).unwrap();
        assert_eq!(json["Index"], 1);
        assert!(json.get("ThumbnailType").is_none());
    }
}
