//! `drive/devices`. Shapes follow proton-drive-rs (`DeviceCreationRequest`,
//! `DeviceListResponse` and friends in `dtos.rs`), which mirror the C# SDK.

use serde::{Deserialize, Serialize};

/// `POST devices`; SDK `DeviceCreationRequest`.
#[derive(Debug, Deserialize)]
pub struct CreateDeviceRequest {
    #[serde(rename = "Device")]
    pub device: NewDeviceData,
    #[serde(rename = "Share")]
    pub share: NewDeviceShare,
    #[serde(rename = "Link")]
    pub link: NewDeviceLink,
}

/// SDK `DeviceCreationDeviceDto`.
#[derive(Debug, Deserialize)]
pub struct NewDeviceData {
    #[serde(rename = "Type")]
    pub device_type: u8,
    #[serde(rename = "SyncState", default)]
    pub sync_state: i64,
}

/// SDK `DeviceCreationShareDto`.
#[derive(Debug, Deserialize)]
pub struct NewDeviceShare {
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

/// SDK `DeviceCreationLinkDto`.
#[derive(Debug, Deserialize)]
pub struct NewDeviceLink {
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

/// SDK `DeviceCreationResponse`.
#[derive(Debug, Serialize)]
pub struct CreateDeviceResponse {
    #[serde(rename = "Device")]
    pub device: CreatedDevice,
}

/// SDK `DeviceCreationResultDto`.
#[derive(Debug, Serialize)]
pub struct CreatedDevice {
    #[serde(rename = "DeviceID")]
    pub device_id: String,
    #[serde(rename = "ShareID")]
    pub share_id: String,
    #[serde(rename = "LinkID")]
    pub link_id: String,
}

/// `PUT devices/{id}`. The SDK only sends `Share.Name` (to clear a
/// deprecated name); desktop clients also report sync progress.
#[derive(Debug, Default, Deserialize)]
pub struct UpdateDeviceRequest {
    #[serde(rename = "Device", default)]
    pub device: Option<DeviceSync>,
    #[serde(rename = "Share", default)]
    pub share: Option<DeviceShareName>,
}

#[derive(Debug, Default, Deserialize)]
pub struct DeviceSync {
    #[serde(rename = "SyncState", default)]
    pub sync_state: Option<i64>,
    #[serde(rename = "LastSyncTime", default)]
    pub last_sync_time: Option<i64>,
}

#[derive(Debug, Default, Deserialize)]
pub struct DeviceShareName {
    #[serde(rename = "Name", default)]
    pub name: Option<String>,
}

/// `GET devices`; SDK `DeviceListResponse`.
#[derive(Debug, Serialize)]
pub struct DevicesResponse {
    #[serde(rename = "Devices")]
    pub devices: Vec<DeviceItem>,
}

/// SDK `DeviceListItemDto`.
#[derive(Debug, Serialize)]
pub struct DeviceItem {
    #[serde(rename = "Device")]
    pub device: DeviceData,
    #[serde(rename = "Share")]
    pub share: DeviceShare,
}

/// SDK `DeviceDataDto`.
#[derive(Debug, Serialize)]
pub struct DeviceData {
    #[serde(rename = "DeviceID")]
    pub device_id: String,
    #[serde(rename = "VolumeID")]
    pub volume_id: String,
    #[serde(rename = "Type")]
    pub device_type: u8,
    #[serde(rename = "SyncState")]
    pub sync_state: i64,
    #[serde(rename = "CreateTime")]
    pub create_time: i64,
    #[serde(rename = "ModifyTime")]
    pub modify_time: i64,
    #[serde(rename = "LastSyncTime")]
    pub last_sync_time: Option<i64>,
}

/// SDK `DeviceShareDataDto`. `Name` is the deprecated share-held device
/// name; this server never stores one.
#[derive(Debug, Serialize)]
pub struct DeviceShare {
    #[serde(rename = "ShareID")]
    pub share_id: String,
    #[serde(rename = "LinkID")]
    pub link_id: String,
    #[serde(rename = "Name")]
    pub name: Option<String>,
}
