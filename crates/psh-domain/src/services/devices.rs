//! Devices: computers whose folders a desktop client backs up.
//!
//! A device is a share in the user's regular volume with its own root
//! folder, both made by the client exactly like a volume's root share and
//! folder. The device's name is the root folder's encrypted name.

use std::sync::Arc;

use crate::ids::{AddressId, AddressKeyId, DeviceId, LinkId, ShareId};
use crate::model::Scope;
use crate::model::drive::{
    Device, DeviceUpdate, FolderProperties, Link, LinkState, LinkType, NewDevice, Share, ShareType,
};
use crate::ports::{AccountStore, DeviceStore, DriveStore};
use crate::services::auth::AuthContext;
use crate::services::drive::{address_key, armored, regular_volume};
use crate::time::{Clock, UnixTime};
use crate::{Error, Result};

#[derive(Debug, Clone)]
pub struct DeviceService {
    accounts: Arc<dyn AccountStore>,
    drive: Arc<dyn DriveStore>,
    devices: Arc<dyn DeviceStore>,
    clock: Arc<dyn Clock>,
}

/// `POST devices`
#[derive(Debug, Clone)]
pub struct DeviceRequest {
    pub kind: u8,
    pub sync_state: i64,
    pub address_id: AddressId,
    pub address_key_id: Option<AddressKeyId>,
    pub share_key: String,
    pub share_passphrase: String,
    pub share_passphrase_signature: String,
    pub name: String,
    pub node_key: String,
    pub node_passphrase: String,
    pub node_passphrase_signature: String,
    pub node_hash_key: String,
}

impl DeviceService {
    pub fn new(
        accounts: Arc<dyn AccountStore>,
        drive: Arc<dyn DriveStore>,
        devices: Arc<dyn DeviceStore>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            accounts,
            drive,
            devices,
            clock,
        }
    }

    /// `GET devices`
    pub async fn devices(&self, ctx: &AuthContext) -> Result<Vec<Device>> {
        ctx.require(Scope::Full)?;
        self.devices.devices(ctx.user_id()).await
    }

    /// `POST devices`
    pub async fn create(&self, ctx: &AuthContext, request: DeviceRequest) -> Result<Device> {
        ctx.require(Scope::Full)?;
        if !(1..=3).contains(&request.kind) {
            return Err(Error::invalid(
                "Type must be 1 (Windows), 2 (macOS) or 3 (Linux)",
            ));
        }
        for (field, value) in [
            ("Share.Key", &request.share_key),
            ("Share.Passphrase", &request.share_passphrase),
            (
                "Share.PassphraseSignature",
                &request.share_passphrase_signature,
            ),
            ("Link.Name", &request.name),
            ("Link.NodeKey", &request.node_key),
            ("Link.NodePassphrase", &request.node_passphrase),
            (
                "Link.NodePassphraseSignature",
                &request.node_passphrase_signature,
            ),
            ("Link.NodeHashKey", &request.node_hash_key),
        ] {
            armored(field, value)?;
        }
        let volume = regular_volume(self.drive.as_ref(), ctx).await?;
        let (address, key) = address_key(
            self.accounts.as_ref(),
            ctx.user_id(),
            &request.address_id,
            request.address_key_id.as_ref(),
        )
        .await?;

        let now = self.clock.now();
        let share_id = ShareId::generate();
        let root_id = LinkId::generate();
        let device = Device {
            id: DeviceId::generate(),
            volume_id: volume.id.clone(),
            share_id: share_id.clone(),
            root_link_id: root_id.clone(),
            kind: request.kind,
            sync_state: request.sync_state,
            created_at: now,
            last_sync_time: None,
        };
        let new = NewDevice {
            share: Share {
                id: share_id,
                volume_id: volume.id.clone(),
                kind: ShareType::Device,
                root_link_id: root_id.clone(),
                creator_email: address.email.clone(),
                address_id: address.id.clone(),
                address_key_id: key,
                armored_key: request.share_key,
                passphrase: request.share_passphrase,
                passphrase_signature: request.share_passphrase_signature,
                created_at: now,
                modified_at: now,
            },
            root: Link {
                id: root_id,
                volume_id: volume.id,
                parent_id: None,
                kind: LinkType::Folder,
                state: LinkState::Active,
                created_at: now,
                modified_at: now,
                trashed_at: None,
                name: request.name,
                name_hash: None,
                node_key: request.node_key,
                node_passphrase: request.node_passphrase,
                node_passphrase_signature: request.node_passphrase_signature,
                signature_email: Some(address.email.clone()),
                name_signature_email: Some(address.email),
                folder: Some(FolderProperties {
                    node_hash_key: request.node_hash_key,
                    xattr: None,
                    album: None,
                }),
                file: None,
            },
            device: device.clone(),
        };
        self.devices.create_device(&new).await?;
        Ok(device)
    }

    /// `PUT devices/{id}`
    pub async fn update(
        &self,
        ctx: &AuthContext,
        id: &DeviceId,
        update: DeviceUpdate,
    ) -> Result<()> {
        ctx.require(Scope::Full)?;
        self.own_device(ctx, id).await?;
        if let Some(UnixTime(time)) = update.last_sync_time
            && time < 0
        {
            return Err(Error::invalid("LastSyncTime must not be negative"));
        }
        self.devices.update_device(id, &update).await
    }

    /// `DELETE devices/{id}`: the device, its share and its whole folder
    /// tree, for good.
    pub async fn delete(&self, ctx: &AuthContext, id: &DeviceId) -> Result<()> {
        ctx.require(Scope::Full)?;
        self.own_device(ctx, id).await?;
        self.devices.delete_device(id, self.clock.now()).await
    }

    async fn own_device(&self, ctx: &AuthContext, id: &DeviceId) -> Result<Device> {
        let device = self
            .devices
            .device(id)
            .await?
            .ok_or(Error::NotFound("device"))?;
        let volume = self.drive.volume(&device.volume_id).await?;
        match volume {
            Some(volume) if &volume.user_id == ctx.user_id() => Ok(device),
            _ => Err(Error::NotFound("device")),
        }
    }
}
