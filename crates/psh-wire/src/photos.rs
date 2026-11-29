//! `drive/*` for photos: the photos volume, photo properties of links, the
//! timeline and duplicate detection.
//!
//! Requests follow what proton-drive-rs sends (`crates/proton-drive-rs/src/
//! dtos.rs` in proton-sdk-rs); responses follow the upstream schema
//! (`sdk/client/js/src/internal/apiService/driveTypes.ts`).

use serde::{Deserialize, Serialize};

use crate::files::File;

// ---- Volume ---------------------------------------------------------------

/// `POST photos/volumes` (upstream `CreatePhotoShareRequestDto`). The SDK
/// cannot send it yet; `psh user create` makes the same keys instead.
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
    /// Album memberships; filled in with albums.
    #[serde(rename = "Albums")]
    pub albums: Vec<serde_json::Value>,
    #[serde(rename = "Tags")]
    pub tags: Vec<u8>,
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
