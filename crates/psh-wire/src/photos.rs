//! `drive/*` for photos: the photos volume, photo properties of links, the
//! timeline and duplicate detection.
//!
//! Requests follow what proton-drive-rs sends (`crates/proton-drive-rs/src/
//! dtos.rs` in proton-sdk-rs); responses follow the upstream schema
//! (`sdk/client/js/src/internal/apiService/driveTypes.ts`).

use serde::{Deserialize, Serialize};

use crate::files::File;

// ---- Volume ---------------------------------------------------------------

/// `POST photos/volumes` (upstream `CreatePhotoShareRequestDto`, C#
/// `PhotosVolumeCreationRequest`). proton-drive-rs sends it from 0.13 on;
/// `psh user create` makes the same keys up front.
#[derive(Debug, Deserialize)]
pub struct CreatePhotoVolumeRequest {
    #[serde(rename = "Share")]
    pub share: PhotoShareData,
    #[serde(rename = "Link")]
    pub link: PhotoLinkData,
}

/// Upstream `ShareDataDto`.
#[derive(Debug, Deserialize)]
pub struct PhotoShareData {
    #[serde(rename = "AddressID")]
    pub address_id: String,
    #[serde(rename = "AddressKeyID", default)]
    pub address_key_id: Option<String>,
    #[serde(rename = "Key")]
    pub key: String,
    #[serde(rename = "Passphrase")]
    pub passphrase: String,
    #[serde(rename = "PassphraseSignature")]
    pub passphrase_signature: String,
}

/// Upstream `LinkDataDto`.
#[derive(Debug, Deserialize)]
pub struct PhotoLinkData {
    #[serde(rename = "Name")]
    pub name: String,
    #[serde(rename = "NodeKey")]
    pub node_key: String,
    #[serde(rename = "NodePassphrase")]
    pub node_passphrase: String,
    #[serde(rename = "NodePassphraseSignature")]
    pub node_passphrase_signature: String,
    #[serde(rename = "NodeHashKey")]
    pub node_hash_key: String,
}

// ---- Link details ---------------------------------------------------------

/// The `Photo` block of a link (upstream `PhotoFileDto`; SDK `PhotoDto`,
/// which flattens `FileDto` into it).
#[derive(Debug, Serialize)]
pub struct PhotoFile {
    #[serde(flatten)]
    pub file: File,
    #[serde(rename = "CaptureTime")]
    pub capture_time: i64,
    #[serde(rename = "ContentHash")]
    pub content_hash: String,
    #[serde(rename = "MainPhotoLinkID")]
    pub main_photo_link_id: Option<String>,
    #[serde(rename = "RelatedPhotosLinkIDs")]
    pub related_photos_link_ids: Vec<String>,
    #[serde(rename = "Albums")]
    pub albums: Vec<PhotoAlbum>,
    #[serde(rename = "Tags")]
    pub tags: Vec<u8>,
}

/// Upstream `PhotoAlbumDto`; SDK `PhotoAlbumInclusionDto`.
#[derive(Debug, Serialize)]
pub struct PhotoAlbum {
    #[serde(rename = "AlbumLinkID")]
    pub album_link_id: String,
    #[serde(rename = "Hash")]
    pub hash: String,
    #[serde(rename = "ContentHash")]
    pub content_hash: String,
    #[serde(rename = "AddedTime")]
    pub added_time: i64,
}

/// The `Album` block of a link (upstream `AlbumDto`; SDK `AlbumDto`).
#[derive(Debug, Serialize)]
pub struct Album {
    #[serde(rename = "Hidden")]
    pub hidden: bool,
    #[serde(rename = "Locked")]
    pub locked: bool,
    #[serde(rename = "CoverLinkID")]
    pub cover_link_id: Option<String>,
    #[serde(rename = "LastActivityTime")]
    pub last_activity_time: i64,
    #[serde(rename = "PhotoCount")]
    pub photo_count: i64,
    #[serde(rename = "NodeHashKey")]
    pub node_hash_key: String,
    #[serde(rename = "XAttr")]
    pub xattr: Option<String>,
}

/// The `Photo` part of a seal (SDK `PhotosAttributesDto`) and of a small
/// upload's metadata.
#[derive(Debug, Deserialize)]
pub struct PhotoAttributes {
    #[serde(rename = "CaptureTime")]
    pub capture_time: i64,
    #[serde(rename = "ContentHash")]
    pub content_hash: String,
    #[serde(rename = "MainPhotoLinkID", default)]
    pub main_photo_link_id: Option<String>,
    #[serde(rename = "Tags", default)]
    pub tags: Vec<i64>,
}

// ---- Timeline -------------------------------------------------------------

/// `GET volumes/{id}/photos` query (upstream `ListPhotosParameters`).
#[derive(Debug, Default, Deserialize)]
pub struct TimelineQuery {
    /// `1`/`0` or `true`/`false`; newest first unless false.
    #[serde(rename = "Desc", default)]
    pub desc: Option<String>,
    #[serde(rename = "PageSize", default)]
    pub page_size: Option<usize>,
    #[serde(rename = "PreviousPageLastLinkID", default)]
    pub previous_page_last_link_id: Option<String>,
    #[serde(rename = "MinimumCaptureTime", default)]
    pub minimum_capture_time: Option<i64>,
    #[serde(rename = "Tag", default)]
    pub tag: Option<i64>,
}

impl TimelineQuery {
    pub fn descending(&self) -> bool {
        !matches!(self.desc.as_deref(), Some("0" | "false"))
    }
}

/// Upstream `PhotoListingResponse`; SDK `TimelinePhotoListResponse`.
#[derive(Debug, Serialize)]
pub struct TimelineResponse {
    #[serde(rename = "Photos")]
    pub photos: Vec<TimelinePhoto>,
}

/// Upstream `PhotoListingItemResponse`; SDK `TimelinePhotoDto`.
#[derive(Debug, Serialize)]
pub struct TimelinePhoto {
    #[serde(rename = "LinkID")]
    pub link_id: String,
    #[serde(rename = "CaptureTime")]
    pub capture_time: i64,
    #[serde(rename = "Hash")]
    pub hash: String,
    #[serde(rename = "ContentHash")]
    pub content_hash: String,
    #[serde(rename = "Tags")]
    pub tags: Vec<u8>,
    #[serde(rename = "RelatedPhotos")]
    pub related_photos: Vec<RelatedPhoto>,
}

/// Upstream `PhotoListingRelatedItemResponse`.
#[derive(Debug, Serialize)]
pub struct RelatedPhoto {
    #[serde(rename = "LinkID")]
    pub link_id: String,
    #[serde(rename = "CaptureTime")]
    pub capture_time: i64,
    #[serde(rename = "Hash")]
    pub hash: String,
    #[serde(rename = "ContentHash")]
    pub content_hash: String,
}

// ---- Capture time ---------------------------------------------------------

/// `PUT photos/volumes/{id}/links/{id}/capture-time` (upstream
/// `UpdatePhotoCaptureTimeRequestDto`, `sdk/client/js/src/internal/
/// apiService/driveTypes.ts`).
#[derive(Debug, Deserialize)]
pub struct CaptureTimeRequest {
    #[serde(rename = "CaptureTime")]
    pub capture_time: i64,
}

// ---- Tags -----------------------------------------------------------------

/// `POST` and `DELETE photos/volumes/{id}/links/{id}/tags` (upstream
/// `AddTagsRequestDto`, `RemoveTagsRequestDto`; SDK `PhotoTagsRequest`).
#[derive(Debug, Deserialize)]
pub struct TagsRequest {
    #[serde(rename = "Tags")]
    pub tags: Vec<i64>,
}

/// `POST photos/volumes/{id}/links/{id}/favorite` (upstream
/// `FavoritePhotoRequestDto`). `PhotoData` is for photos on someone else's
/// volume, which needs sharing.
#[derive(Debug, Default, Deserialize)]
pub struct FavoriteRequest {
    #[serde(rename = "PhotoData", default)]
    pub photo_data: Option<serde_json::Value>,
}

/// Upstream `FavoritePhotoResponseDto`.
#[derive(Debug, Serialize)]
pub struct FavoriteResponse {
    #[serde(rename = "LinkID")]
    pub link_id: String,
    #[serde(rename = "VolumeID")]
    pub volume_id: String,
    #[serde(rename = "RelatedPhotos")]
    pub related_photos: Vec<LinkIdOnly>,
}

#[derive(Debug, Serialize)]
pub struct LinkIdOnly {
    #[serde(rename = "LinkID")]
    pub link_id: String,
}

// ---- Albums ---------------------------------------------------------------

/// `POST photos/volumes/{id}/albums` (upstream `CreateAlbumRequestDto`; SDK
/// `AlbumCreationRequest`).
#[derive(Debug, Deserialize)]
pub struct CreateAlbumRequest {
    #[serde(rename = "Locked", default)]
    pub locked: bool,
    #[serde(rename = "Link")]
    pub link: AlbumLink,
}

/// Upstream `AlbumLinkDto`.
#[derive(Debug, Deserialize)]
pub struct AlbumLink {
    #[serde(rename = "Name")]
    pub name: String,
    #[serde(rename = "Hash")]
    pub hash: String,
    #[serde(rename = "NodePassphrase")]
    pub node_passphrase: String,
    #[serde(rename = "NodePassphraseSignature")]
    pub node_passphrase_signature: String,
    #[serde(rename = "SignatureEmail")]
    pub signature_email: String,
    #[serde(rename = "NodeKey")]
    pub node_key: String,
    #[serde(rename = "NodeHashKey")]
    pub node_hash_key: String,
    #[serde(rename = "XAttr", default)]
    pub xattr: Option<String>,
}

/// Upstream `CreateAlbumResponseDto`; SDK `AlbumCreationResponse`.
#[derive(Debug, Serialize)]
pub struct CreateAlbumResponse {
    #[serde(rename = "Album")]
    pub album: CreatedAlbum,
}

#[derive(Debug, Serialize)]
pub struct CreatedAlbum {
    #[serde(rename = "Link")]
    pub link: LinkIdOnly,
}

/// `GET photos/volumes/{id}/albums` and `…/albums/{id}/children` query
/// (upstream `ListPhotosAlbumQueryParameters`).
#[derive(Debug, Default, Deserialize)]
pub struct AlbumListQuery {
    #[serde(rename = "AnchorID", default)]
    pub anchor_id: Option<String>,
    /// `Captured` (default) or `Added`.
    #[serde(rename = "Sort", default)]
    pub sort: Option<String>,
    #[serde(rename = "Desc", default)]
    pub desc: Option<String>,
    #[serde(rename = "Tag", default)]
    pub tag: Option<i64>,
}

impl AlbumListQuery {
    pub fn descending(&self) -> bool {
        !matches!(self.desc.as_deref(), Some("0" | "false"))
    }

    pub fn by_added_time(&self) -> Result<bool, String> {
        match self.sort.as_deref() {
            None | Some("Captured") => Ok(false),
            Some("Added") => Ok(true),
            Some(other) => Err(format!("unknown Sort {other}")),
        }
    }
}

/// Upstream `ListAlbumsResponseDto`; SDK `AlbumListResponse`.
#[derive(Debug, Serialize)]
pub struct AlbumsResponse {
    #[serde(rename = "Albums")]
    pub albums: Vec<AlbumSummary>,
    #[serde(rename = "AnchorID")]
    pub anchor_id: Option<String>,
    #[serde(rename = "More")]
    pub more: bool,
}

/// Upstream `AlbumResponseDto`.
#[derive(Debug, Serialize)]
pub struct AlbumSummary {
    #[serde(rename = "Locked")]
    pub locked: bool,
    #[serde(rename = "LastActivityTime")]
    pub last_activity_time: i64,
    #[serde(rename = "PhotoCount")]
    pub photo_count: i64,
    #[serde(rename = "LinkID")]
    pub link_id: String,
    #[serde(rename = "VolumeID")]
    pub volume_id: String,
    /// Set once albums can be shared.
    #[serde(rename = "ShareID")]
    pub share_id: Option<String>,
    #[serde(rename = "CoverLinkID")]
    pub cover_link_id: Option<String>,
}

/// `PUT photos/volumes/{id}/albums/{id}` (upstream `UpdateAlbumRequestDto`;
/// SDK `AlbumUpdateRequest`).
#[derive(Debug, Deserialize)]
pub struct UpdateAlbumRequest {
    #[serde(rename = "CoverLinkID", default)]
    pub cover_link_id: Option<String>,
    #[serde(rename = "Link", default)]
    pub link: Option<AlbumLinkUpdate>,
}

/// Upstream `AlbumLinkUpdateDto`. A rename sends `Name`, `Hash` and
/// `NameSignatureEmail` together.
#[derive(Debug, Deserialize)]
pub struct AlbumLinkUpdate {
    #[serde(rename = "Name", default)]
    pub name: Option<String>,
    #[serde(rename = "Hash", default)]
    pub hash: Option<String>,
    #[serde(rename = "NameSignatureEmail", default)]
    pub name_signature_email: Option<String>,
    #[serde(rename = "OriginalHash", default)]
    pub original_hash: Option<String>,
    #[serde(rename = "XAttr", default)]
    pub xattr: Option<String>,
}

/// `DELETE photos/volumes/{id}/albums/{id}` query.
#[derive(Debug, Default, Deserialize)]
pub struct DeleteAlbumQuery {
    #[serde(rename = "DeleteAlbumPhotos", default)]
    pub delete_album_photos: Option<String>,
}

/// `PUT photos/volumes/{id}/links/transfer-multiple` (upstream
/// `TransferPhotoLinksRequestDto`; SDK `TransferPhotosRequest`).
#[derive(Debug, Deserialize)]
pub struct TransferPhotosRequest {
    #[serde(rename = "ParentLinkID")]
    pub parent_link_id: String,
    #[serde(rename = "Links")]
    pub links: Vec<TransferPhotoLink>,
    #[serde(rename = "NameSignatureEmail")]
    pub name_signature_email: String,
    #[serde(rename = "SignatureEmail", default)]
    pub signature_email: Option<String>,
}

/// Upstream `TransferPhotoLinkInBatchRequestDto`; SDK `TransferPhotoLinkItem`.
#[derive(Debug, Deserialize)]
pub struct TransferPhotoLink {
    #[serde(rename = "LinkID")]
    pub link_id: String,
    #[serde(rename = "Name")]
    pub name: String,
    #[serde(rename = "NodePassphrase")]
    pub node_passphrase: String,
    #[serde(rename = "Hash")]
    pub hash: String,
    #[serde(rename = "OriginalHash")]
    pub original_hash: String,
    /// Upstream allows null for albums; photos always carry one.
    #[serde(rename = "ContentHash", default)]
    pub content_hash: Option<String>,
    #[serde(rename = "NodePassphraseSignature", default)]
    pub node_passphrase_signature: Option<String>,
}

/// `POST …/albums/{id}/add-multiple` (upstream `AddPhotosToAlbumRequestDto`;
/// SDK `AddPhotosToAlbumRequest`).
#[derive(Debug, Deserialize)]
pub struct AddToAlbumRequest {
    #[serde(rename = "AlbumData")]
    pub album_data: Vec<AlbumPhotoData>,
}

/// Upstream `AlbumPhotoLinkDataDto`.
#[derive(Debug, Deserialize)]
pub struct AlbumPhotoData {
    #[serde(rename = "LinkID")]
    pub link_id: String,
    #[serde(rename = "Hash")]
    pub hash: String,
    #[serde(rename = "Name")]
    pub name: String,
    #[serde(rename = "NameSignatureEmail")]
    pub name_signature_email: String,
    #[serde(rename = "NodePassphrase")]
    pub node_passphrase: String,
    #[serde(rename = "ContentHash")]
    pub content_hash: String,
    #[serde(rename = "NodePassphraseSignature", default)]
    pub node_passphrase_signature: Option<String>,
    #[serde(rename = "SignatureEmail", default)]
    pub signature_email: Option<String>,
}

/// `POST …/albums/{id}/remove-multiple` (upstream
/// `RemovePhotosFromAlbumRequestDto`).
#[derive(Debug, Deserialize)]
pub struct RemoveFromAlbumRequest {
    #[serde(rename = "LinkIDs")]
    pub link_ids: Vec<String>,
}

/// Upstream `ListPhotosAlbumResponseDto`; SDK `AlbumItemListResponse`.
#[derive(Debug, Serialize)]
pub struct AlbumPhotosResponse {
    #[serde(rename = "Photos")]
    pub photos: Vec<AlbumPhoto>,
    #[serde(rename = "AnchorID")]
    pub anchor_id: Option<String>,
    #[serde(rename = "More")]
    pub more: bool,
}

/// Upstream `ListPhotosAlbumItemResponseDto`.
#[derive(Debug, Serialize)]
pub struct AlbumPhoto {
    #[serde(rename = "LinkID")]
    pub link_id: String,
    #[serde(rename = "CaptureTime")]
    pub capture_time: i64,
    #[serde(rename = "Hash")]
    pub hash: String,
    #[serde(rename = "ContentHash")]
    pub content_hash: String,
    #[serde(rename = "RelatedPhotos")]
    pub related_photos: Vec<RelatedPhoto>,
    #[serde(rename = "AddedTime")]
    pub added_time: i64,
    /// Whether the photo lives in the album rather than the timeline; never
    /// here, where every photo is in the timeline.
    #[serde(rename = "IsChildOfAlbum")]
    pub is_child_of_album: bool,
    #[serde(rename = "Tags")]
    pub tags: Vec<u8>,
}

// ---- Duplicates -----------------------------------------------------------

/// `POST volumes/{id}/photos/duplicates` (upstream `FindDuplicatesInput`;
/// SDK `FindPhotoDuplicatesRequest`).
#[derive(Debug, Deserialize)]
pub struct DuplicatesRequest {
    #[serde(rename = "NameHashes")]
    pub name_hashes: Vec<String>,
}

/// Upstream `FindDuplicatesOutputCollection`; SDK
/// `FindPhotoDuplicatesResponse`.
#[derive(Debug, Serialize)]
pub struct DuplicatesResponse {
    #[serde(rename = "DuplicateHashes")]
    pub duplicate_hashes: Vec<Duplicate>,
}

/// Upstream `FoundDuplicate`; SDK `FoundPhotoDuplicateDto`.
#[derive(Debug, Serialize)]
pub struct Duplicate {
    #[serde(rename = "Hash")]
    pub hash: Option<String>,
    #[serde(rename = "ContentHash")]
    pub content_hash: Option<String>,
    /// `0` draft, `1` active.
    #[serde(rename = "LinkState")]
    pub link_state: u8,
    #[serde(rename = "ClientUID")]
    pub client_uid: Option<String>,
    #[serde(rename = "LinkID")]
    pub link_id: Option<String>,
    #[serde(rename = "RevisionID")]
    pub revision_id: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_photo_block_carries_the_file_fields_flat() {
        let photo = PhotoFile {
            file: File {
                media_type: "image/jpeg".into(),
                total_encrypted_size: 10,
                content_key_packet: "cGFja2V0".into(),
                content_key_packet_signature: "sig".into(),
                active_revision: None,
            },
            capture_time: 5,
            content_hash: "ab".into(),
            main_photo_link_id: None,
            related_photos_link_ids: vec![],
            albums: vec![],
            tags: vec![0],
        };
        let json = serde_json::to_value(&photo).unwrap();
        assert_eq!(json["MediaType"], "image/jpeg");
        assert_eq!(json["CaptureTime"], 5);
        assert_eq!(json["Tags"], serde_json::json!([0]));
    }

    #[test]
    fn the_timeline_is_newest_first_unless_asked() {
        assert!(TimelineQuery::default().descending());
        let ascending = TimelineQuery {
            desc: Some("0".into()),
            ..TimelineQuery::default()
        };
        assert!(!ascending.descending());
    }
}
