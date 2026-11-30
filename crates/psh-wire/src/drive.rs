//! `drive/*`: volumes, shares, links, folders and volume events.
//!
//! Shapes follow `crates/proton-drive-rs/src/dtos.rs` in proton-sdk-rs (what
//! the SDK reads and sends) and the upstream OpenAPI schema in
//! `sdk/client/js/src/internal/apiService/driveTypes.ts` (what Proton's
//! server sends). Where they differ the upstream schema wins for responses
//! and requests accept both spellings.

use serde::{Deserialize, Serialize};

// ---- Volumes --------------------------------------------------------------

/// `POST volumes` (upstream `CreateVolumeRequestDto`).
#[derive(Debug, Deserialize)]
pub struct CreateVolumeRequest {
    #[serde(rename = "AddressID")]
    pub address_id: String,
    #[serde(rename = "AddressKeyID", default)]
    pub address_key_id: Option<String>,
    #[serde(rename = "ShareKey")]
    pub share_key: String,
    #[serde(rename = "SharePassphrase")]
    pub share_passphrase: String,
    #[serde(rename = "SharePassphraseSignature")]
    pub share_passphrase_signature: String,
    #[serde(rename = "FolderName")]
    pub folder_name: String,
    #[serde(rename = "FolderKey")]
    pub folder_key: String,
    #[serde(rename = "FolderPassphrase")]
    pub folder_passphrase: String,
    #[serde(rename = "FolderPassphraseSignature")]
    pub folder_passphrase_signature: String,
    #[serde(rename = "FolderHashKey")]
    pub folder_hash_key: String,
}

/// `POST volumes`, `GET volumes/{id}` (upstream `GetVolumeResponseDto`).
#[derive(Debug, Serialize)]
pub struct VolumeResponse {
    #[serde(rename = "Volume")]
    pub volume: Volume,
}

/// `GET volumes` (upstream `ListVolumesResponseDto`).
#[derive(Debug, Serialize)]
pub struct VolumesResponse {
    #[serde(rename = "Volumes")]
    pub volumes: Vec<Volume>,
}

/// Upstream `VolumeResponseDto`.
#[derive(Debug, Serialize)]
pub struct Volume {
    #[serde(rename = "ID")]
    pub id: String,
    #[serde(rename = "VolumeID")]
    pub volume_id: String,
    #[serde(rename = "CreationTime")]
    pub creation_time: i64,
    #[serde(rename = "CreateTime")]
    pub create_time: i64,
    #[serde(rename = "ModifyTime")]
    pub modify_time: i64,
    #[serde(rename = "MaxSpace")]
    pub max_space: Option<i64>,
    #[serde(rename = "UsedSpace")]
    pub used_space: i64,
    #[serde(rename = "DownloadedBytes")]
    pub downloaded_bytes: i64,
    #[serde(rename = "UploadedBytes")]
    pub uploaded_bytes: i64,
    /// `1` active, `3` locked.
    #[serde(rename = "State")]
    pub state: u8,
    /// `1` regular, `2` photos.
    #[serde(rename = "Type")]
    pub kind: u8,
    #[serde(rename = "Share")]
    pub share: ShareReference,
}

/// Upstream `ShareReferenceResponseDto`.
#[derive(Debug, Serialize)]
pub struct ShareReference {
    #[serde(rename = "ShareID")]
    pub share_id: String,
    #[serde(rename = "ID")]
    pub id: String,
    #[serde(rename = "LinkID")]
    pub link_id: String,
}

// ---- Shares ---------------------------------------------------------------

/// `GET v2/shares/my-files` (upstream `PrimaryRootShareResponseDto`).
#[derive(Debug, Serialize)]
pub struct MyFilesResponse {
    #[serde(rename = "Volume")]
    pub volume: VolumeSummary,
    #[serde(rename = "Share")]
    pub share: ShareSummary,
    #[serde(rename = "Link")]
    pub link: LinkDetails,
}

/// Upstream `VolumeDto`.
#[derive(Debug, Serialize)]
pub struct VolumeSummary {
    #[serde(rename = "VolumeID")]
    pub volume_id: String,
    #[serde(rename = "UsedSpace")]
    pub used_space: i64,
}

/// Upstream `ShareDto`.
#[derive(Debug, Serialize)]
pub struct ShareSummary {
    #[serde(rename = "ShareID")]
    pub share_id: String,
    #[serde(rename = "CreatorEmail")]
    pub creator_email: String,
    #[serde(rename = "Key")]
    pub key: String,
    #[serde(rename = "Passphrase")]
    pub passphrase: String,
    #[serde(rename = "PassphraseSignature")]
    pub passphrase_signature: String,
    #[serde(rename = "AddressID")]
    pub address_id: String,
}

/// `GET shares/{id}` (upstream `BootstrapShareResponseDto`).
#[derive(Debug, Serialize)]
pub struct ShareResponse {
    #[serde(rename = "ShareID")]
    pub share_id: String,
    #[serde(rename = "VolumeID")]
    pub volume_id: String,
    /// `1` main, `2` standard, `3` device, `4` photos.
    #[serde(rename = "Type")]
    pub kind: u8,
    /// `1` active.
    #[serde(rename = "State")]
    pub state: u8,
    #[serde(rename = "VolumeType")]
    pub volume_type: u8,
    #[serde(rename = "Creator")]
    pub creator: String,
    #[serde(rename = "Locked")]
    pub locked: Option<bool>,
    #[serde(rename = "CreateTime")]
    pub create_time: i64,
    #[serde(rename = "ModifyTime")]
    pub modify_time: i64,
    #[serde(rename = "CreationTime")]
    pub creation_time: i64,
    #[serde(rename = "LinkID")]
    pub link_id: String,
    #[serde(rename = "LinkType")]
    pub link_type: u8,
    #[serde(rename = "PermissionsMask")]
    pub permissions_mask: u32,
    #[serde(rename = "Flags")]
    pub flags: u32,
    #[serde(rename = "BlockSize")]
    pub block_size: u32,
    #[serde(rename = "VolumeSoftDeleted")]
    pub volume_soft_deleted: bool,
    #[serde(rename = "Key")]
    pub key: String,
    #[serde(rename = "Passphrase")]
    pub passphrase: String,
    #[serde(rename = "PassphraseSignature")]
    pub passphrase_signature: String,
    #[serde(rename = "AddressID")]
    pub address_id: String,
    #[serde(rename = "AddressKeyID")]
    pub address_key_id: String,
    /// Members other than the owner; filled in with sharing.
    #[serde(rename = "Memberships")]
    pub memberships: Vec<serde_json::Value>,
    #[serde(rename = "PossibleKeyPackets")]
    pub possible_key_packets: Vec<serde_json::Value>,
    #[serde(rename = "RootLinkRecoveryPassphrase")]
    pub root_link_recovery_passphrase: Option<String>,
    #[serde(rename = "EditorsCanShare")]
    pub editors_can_share: bool,
}

/// `GET volumes/{id}/links/{id}/context` (upstream
/// `GetHighestContextForDocumentResponse`).
#[derive(Debug, Serialize)]
pub struct ContextShareResponse {
    #[serde(rename = "ContextShareID")]
    pub context_share_id: String,
}

// ---- Links ----------------------------------------------------------------

/// `POST v2/volumes/{id}/links` (upstream `LinkIDsRequestDto`).
#[derive(Debug, Deserialize)]
pub struct LinkIdsRequest {
    #[serde(rename = "LinkIDs")]
    pub link_ids: Vec<String>,
}

/// Upstream `LoadLinkDetailsResponseDto`.
#[derive(Debug, Serialize)]
pub struct LinksResponse {
    #[serde(rename = "Links")]
    pub links: Vec<LinkDetails>,
}

/// Upstream `FolderDetailsDto` / `FileDetailsDto`: the link plus the block
/// for its type. The blocks that do not apply are `null`.
#[derive(Debug, Serialize)]
pub struct LinkDetails {
    #[serde(rename = "Link")]
    pub link: Link,
    #[serde(rename = "Folder")]
    pub folder: Option<Folder>,
    #[serde(rename = "File")]
    pub file: Option<crate::files::File>,
    /// Set for files with photo properties, alongside `File`: the photos
    /// links endpoint sends only `Photo` upstream, and the SDK reads `File`
    /// first, so sending both serves either endpoint.
    #[serde(rename = "Photo", skip_serializing_if = "Option::is_none")]
    pub photo: Option<crate::photos::PhotoFile>,
    #[serde(rename = "Album")]
    pub album: Option<crate::photos::Album>,
    #[serde(rename = "Sharing")]
    pub sharing: Option<crate::sharing::LinkSharing>,
    #[serde(rename = "Membership")]
    pub membership: Option<crate::sharing::LinkMembership>,
}

/// Upstream `LinkDto`.
#[derive(Debug, Serialize)]
pub struct Link {
    #[serde(rename = "LinkID")]
    pub link_id: String,
    /// `1` folder, `2` file.
    #[serde(rename = "Type")]
    pub kind: u8,
    #[serde(rename = "ParentLinkID")]
    pub parent_link_id: Option<String>,
    /// `0` draft, `1` active, `2` trashed.
    #[serde(rename = "State")]
    pub state: u8,
    #[serde(rename = "CreateTime")]
    pub create_time: i64,
    #[serde(rename = "ModifyTime")]
    pub modify_time: i64,
    #[serde(rename = "TrashTime")]
    pub trash_time: Option<i64>,
    #[serde(rename = "Name")]
    pub name: String,
    #[serde(rename = "NameHash")]
    pub name_hash: Option<String>,
    #[serde(rename = "NodeKey")]
    pub node_key: String,
    #[serde(rename = "NodePassphrase")]
    pub node_passphrase: String,
    #[serde(rename = "NodePassphraseSignature")]
    pub node_passphrase_signature: String,
    #[serde(rename = "SignatureEmail")]
    pub signature_email: Option<String>,
    #[serde(rename = "NameSignatureEmail")]
    pub name_signature_email: Option<String>,
    #[serde(rename = "OwnedBy")]
    pub owned_by: OwnedBy,
    #[serde(rename = "DirectPermissions")]
    pub direct_permissions: Option<u32>,
}

/// Upstream `OwnedByDto`.
#[derive(Debug, Serialize)]
pub struct OwnedBy {
    #[serde(rename = "Email")]
    pub email: Option<String>,
    #[serde(rename = "Organization")]
    pub organization: Option<String>,
}

/// Upstream `FolderDto`.
#[derive(Debug, Serialize)]
pub struct Folder {
    #[serde(rename = "NodeHashKey")]
    pub node_hash_key: String,
    #[serde(rename = "XAttr")]
    pub xattr: Option<String>,
}

/// `GET v2/volumes/{id}/folders/{id}/children` (upstream
/// `ListChildrenResponseDto`).
#[derive(Debug, Serialize)]
pub struct ChildrenResponse {
    #[serde(rename = "LinkIDs")]
    pub link_ids: Vec<String>,
    #[serde(rename = "AnchorID")]
    pub anchor_id: Option<String>,
    #[serde(rename = "More")]
    pub more: bool,
}

/// `POST v2/volumes/{id}/links/{id}/checkAvailableHashes` (upstream
/// `CheckAvailableHashesRequestDto`).
#[derive(Debug, Deserialize)]
pub struct CheckHashesRequest {
    #[serde(rename = "Hashes")]
    pub hashes: Vec<String>,
    #[serde(rename = "ClientUID", default)]
    pub client_uid: Option<Vec<String>>,
}

/// Upstream `AvailableHashesResponseDto`.
#[derive(Debug, Serialize)]
pub struct CheckHashesResponse {
    #[serde(rename = "AvailableHashes")]
    pub available_hashes: Vec<String>,
    #[serde(rename = "PendingHashes")]
    pub pending_hashes: Vec<PendingHash>,
}

/// Upstream `PendingHashResponseDto`: a name held by a draft.
#[derive(Debug, Serialize)]
pub struct PendingHash {
    #[serde(rename = "Hash")]
    pub hash: String,
    #[serde(rename = "RevisionID")]
    pub revision_id: Option<String>,
    #[serde(rename = "LinkID")]
    pub link_id: String,
    #[serde(rename = "ClientUID")]
    pub client_uid: Option<String>,
}

/// `Details` of a `2500` name conflict (upstream `ConflictErrorDetailsDto`).
#[derive(Debug, Serialize)]
pub struct ConflictDetails {
    #[serde(rename = "ConflictLinkID")]
    pub conflict_link_id: String,
    #[serde(rename = "ConflictRevisionID")]
    pub conflict_revision_id: Option<String>,
    #[serde(rename = "ConflictDraftRevisionID")]
    pub conflict_draft_revision_id: Option<String>,
    #[serde(rename = "ConflictDraftClientUID")]
    pub conflict_draft_client_uid: Option<String>,
}

// ---- Folders --------------------------------------------------------------

/// `POST v2/volumes/{id}/folders` (upstream `CreateFolderRequestDto`; the
/// SDK spells the signer `SignatureEmail`, upstream `SignatureAddress`).
#[derive(Debug, Deserialize)]
pub struct CreateFolderRequest {
    #[serde(rename = "ParentLinkID")]
    pub parent_link_id: String,
    #[serde(rename = "Name")]
    pub name: String,
    #[serde(rename = "Hash")]
    pub hash: String,
    #[serde(rename = "NodeKey")]
    pub node_key: String,
    #[serde(rename = "NodePassphrase")]
    pub node_passphrase: String,
    #[serde(rename = "NodePassphraseSignature")]
    pub node_passphrase_signature: String,
    #[serde(rename = "NodeHashKey")]
    pub node_hash_key: String,
    /// `null` from a public link's anonymous visitor.
    #[serde(rename = "SignatureEmail", alias = "SignatureAddress", default)]
    pub signature_email: Option<String>,
    #[serde(rename = "XAttr", default)]
    pub xattr: Option<String>,
}

/// Upstream `CreateFolderResponseDto`.
#[derive(Debug, Serialize)]
pub struct CreateFolderResponse {
    #[serde(rename = "Folder")]
    pub folder: CreatedId,
}

#[derive(Debug, Serialize)]
pub struct CreatedId {
    #[serde(rename = "ID")]
    pub id: String,
}

/// `PUT v2/volumes/{id}/links/{id}/rename` (upstream `RenameLinkRequestDto`).
#[derive(Debug, Deserialize)]
pub struct RenameRequest {
    #[serde(rename = "Name")]
    pub name: String,
    #[serde(rename = "Hash")]
    pub hash: String,
    #[serde(rename = "NameSignatureEmail", alias = "SignatureAddress", default)]
    pub name_signature_email: Option<String>,
    #[serde(rename = "OriginalHash", default)]
    pub original_hash: Option<String>,
    #[serde(rename = "MIMEType", default)]
    pub media_type: Option<String>,
}

/// `PUT v2/volumes/{id}/links/{id}/move` (upstream `MoveLinkRequestDto2`).
#[derive(Debug, Deserialize)]
pub struct MoveRequest {
    #[serde(rename = "ParentLinkID")]
    pub parent_link_id: String,
    #[serde(rename = "Name")]
    pub name: String,
    #[serde(rename = "Hash")]
    pub hash: String,
    #[serde(rename = "OriginalHash", default)]
    pub original_hash: Option<String>,
    #[serde(rename = "NodePassphrase")]
    pub node_passphrase: String,
    #[serde(rename = "NodePassphraseSignature", default)]
    pub node_passphrase_signature: Option<String>,
    #[serde(rename = "SignatureEmail", default)]
    pub signature_email: Option<String>,
    #[serde(rename = "NameSignatureEmail", alias = "SignatureAddress", default)]
    pub name_signature_email: Option<String>,
    /// Moving between shares; not supported yet.
    #[serde(rename = "NewShareID", default)]
    pub new_share_id: Option<String>,
}

/// `PUT volumes/{id}/links/move-multiple` (upstream `MoveLinkBatchRequestDto`).
#[derive(Debug, Deserialize)]
pub struct MoveMultipleRequest {
    #[serde(rename = "ParentLinkID")]
    pub parent_link_id: String,
    #[serde(rename = "Links")]
    pub links: Vec<MoveMultipleItem>,
    #[serde(rename = "NameSignatureEmail", default)]
    pub name_signature_email: Option<String>,
    #[serde(rename = "SignatureEmail", default)]
    pub signature_email: Option<String>,
}

/// Upstream `MoveLinkInBatchRequestDto`.
#[derive(Debug, Deserialize)]
pub struct MoveMultipleItem {
    #[serde(rename = "LinkID")]
    pub link_id: String,
    #[serde(rename = "Name")]
    pub name: String,
    #[serde(rename = "Hash")]
    pub hash: String,
    #[serde(rename = "OriginalHash", default)]
    pub original_hash: Option<String>,
    #[serde(rename = "NodePassphrase")]
    pub node_passphrase: String,
    #[serde(rename = "NodePassphraseSignature", default)]
    pub node_passphrase_signature: Option<String>,
}

/// The body of a `1001` response: one result per link (upstream
/// `MultiResponsesPerLinkFactory`).
#[derive(Debug, Serialize)]
pub struct LinkResponses {
    #[serde(rename = "Responses")]
    pub responses: Vec<LinkResponse>,
}

#[derive(Debug, Serialize)]
pub struct LinkResponse {
    #[serde(rename = "LinkID")]
    pub link_id: String,
    #[serde(rename = "Response")]
    pub response: serde_json::Value,
}

// ---- Events ---------------------------------------------------------------

/// `GET volumes/{id}/events/latest` (upstream `LatestEventIDResponseDto`).
#[derive(Debug, Serialize)]
pub struct LatestEventResponse {
    #[serde(rename = "EventID")]
    pub event_id: String,
}

/// `GET v2/volumes/{id}/events/{cursor}` (upstream `ListEventsV2ResponseDto`).
#[derive(Debug, Serialize)]
pub struct EventsResponse {
    #[serde(rename = "Events")]
    pub events: Vec<Event>,
    #[serde(rename = "ConvertibleExternalInvitations")]
    pub convertible_external_invitations: Vec<serde_json::Value>,
    #[serde(rename = "EventID")]
    pub event_id: String,
    #[serde(rename = "More")]
    pub more: bool,
    #[serde(rename = "Refresh")]
    pub refresh: bool,
    #[serde(rename = "DisableSdkQuotaChecks")]
    pub disable_sdk_quota_checks: bool,
}

/// Upstream `EventV2ResponseDto`.
#[derive(Debug, Serialize)]
pub struct Event {
    #[serde(rename = "EventID")]
    pub event_id: String,
    /// `0` delete, `1` create, `2` update, `3` metadata update.
    #[serde(rename = "EventType")]
    pub event_type: u8,
    #[serde(rename = "Link")]
    pub link: EventLink,
}

/// Upstream `EventLinkDataDto`.
#[derive(Debug, Serialize)]
pub struct EventLink {
    #[serde(rename = "LinkID")]
    pub link_id: String,
    #[serde(rename = "ParentLinkID")]
    pub parent_link_id: Option<String>,
    #[serde(rename = "IsShared")]
    pub is_shared: bool,
    #[serde(rename = "IsTrashed")]
    pub is_trashed: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folder_requests_accept_both_signer_spellings() {
        let body = |field: &str| {
            serde_json::json!({
                "ParentLinkID": "p", "Name": "n", "Hash": "h", "NodeKey": "k",
                "NodePassphrase": "pp", "NodePassphraseSignature": "s",
                "NodeHashKey": "hk", field: "a@b.c"
            })
        };
        for field in ["SignatureEmail", "SignatureAddress"] {
            let request: CreateFolderRequest = serde_json::from_value(body(field)).unwrap();
            assert_eq!(request.signature_email.as_deref(), Some("a@b.c"));
            assert!(request.xattr.is_none());
        }
    }

    #[test]
    fn link_details_spell_out_the_absent_blocks() {
        let json = serde_json::to_value(LinkDetails {
            link: Link {
                link_id: "l".into(),
                kind: 1,
                parent_link_id: None,
                state: 1,
                create_time: 1,
                modify_time: 1,
                trash_time: None,
                name: "n".into(),
                name_hash: None,
                node_key: "k".into(),
                node_passphrase: "p".into(),
                node_passphrase_signature: "s".into(),
                signature_email: None,
                name_signature_email: None,
                owned_by: OwnedBy {
                    email: None,
                    organization: None,
                },
                direct_permissions: None,
            },
            folder: Some(Folder {
                node_hash_key: "hk".into(),
                xattr: None,
            }),
            file: None,
            photo: None,
            album: None,
            sharing: None,
            membership: None,
        })
        .unwrap();
        assert_eq!(json["File"], serde_json::Value::Null);
        assert_eq!(json["Folder"]["NodeHashKey"], "hk");
        assert_eq!(json["Link"]["ParentLinkID"], serde_json::Value::Null);
    }
}

/// `POST recently-accessed-items` and its `photos/` twin (upstream
/// `ReportRecentlyAccessedItemsRequest`; SDK `ReportRecentlyAccessedRequest`).
#[derive(Debug, Deserialize)]
pub struct RecentlyAccessedRequest {
    #[serde(rename = "RecentlyAccessedItems")]
    pub items: Vec<RecentlyAccessedItem>,
}

#[derive(Debug, Deserialize)]
pub struct RecentlyAccessedItem {
    #[serde(rename = "VolumeID")]
    pub volume_id: String,
    #[serde(rename = "LinkID")]
    pub link_id: String,
    /// Epoch seconds.
    #[serde(rename = "AccessTime")]
    pub access_time: i64,
}
