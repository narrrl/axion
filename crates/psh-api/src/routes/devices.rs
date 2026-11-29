//! `drive/devices`.

use axum::Router;
use axum::extract::{Path, State};
use axum::routing::{get, put};
use psh_domain::ids::{AddressId, AddressKeyId, DeviceId};
use psh_domain::model::drive::DeviceUpdate;
use psh_domain::services::devices::DeviceRequest;
use psh_domain::time::UnixTime;
use psh_wire::devices::{
    CreateDeviceRequest, CreateDeviceResponse, CreatedDevice, DeviceData, DeviceItem, DeviceShare,
    DevicesResponse, UpdateDeviceRequest,
};
use psh_wire::envelope::Empty;

use super::drive::{Reply, reply};
use crate::extract::{Authed, WireJson};
use crate::state::AppState;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/drive/devices", get(devices).post(create))
        .route("/drive/devices/{device}", put(update).delete(delete))
}

async fn devices(State(state): State<AppState>, Authed(ctx): Authed) -> Reply<DevicesResponse> {
    let devices = state.devices.devices(&ctx).await?;
    reply(DevicesResponse {
        devices: devices
            .into_iter()
            .map(|device| DeviceItem {
                device: DeviceData {
                    device_id: device.id.into_string(),
                    volume_id: device.volume_id.into_string(),
                    device_type: device.kind,
                    sync_state: device.sync_state,
                    create_time: device.created_at.0,
                    modify_time: device.last_sync_time.unwrap_or(device.created_at).0,
                    last_sync_time: device.last_sync_time.map(|t| t.0),
                },
                share: DeviceShare {
                    share_id: device.share_id.into_string(),
                    link_id: device.root_link_id.into_string(),
                    name: None,
                },
            })
            .collect(),
    })
}

async fn create(
    State(state): State<AppState>,
    Authed(ctx): Authed,
    WireJson(body): WireJson<CreateDeviceRequest>,
) -> Reply<CreateDeviceResponse> {
    let request = DeviceRequest {
        kind: body.device.device_type,
        sync_state: body.device.sync_state,
        address_id: AddressId::new(body.share.address_id),
        address_key_id: body.share.address_key_id.map(AddressKeyId::new),
        share_key: body.share.key,
        share_passphrase: body.share.passphrase,
        share_passphrase_signature: body.share.passphrase_signature,
        name: body.link.name,
        node_key: body.link.node_key,
        node_passphrase: body.link.node_passphrase,
        node_passphrase_signature: body.link.node_passphrase_signature,
        node_hash_key: body.link.node_hash_key,
    };
    let device = state.devices.create(&ctx, request).await?;
    reply(CreateDeviceResponse {
        device: CreatedDevice {
            device_id: device.id.into_string(),
            share_id: device.share_id.into_string(),
            link_id: device.root_link_id.into_string(),
        },
    })
}

async fn update(
    State(state): State<AppState>,
    Authed(ctx): Authed,
    Path(device): Path<String>,
    WireJson(body): WireJson<UpdateDeviceRequest>,
) -> Reply<Empty> {
    // A share-held name is never stored, so clearing one is a no-op.
    let sync = body.device.unwrap_or_default();
    let update = DeviceUpdate {
        sync_state: sync.sync_state,
        last_sync_time: sync.last_sync_time.map(UnixTime),
    };
    state
        .devices
        .update(&ctx, &DeviceId::new(device), update)
        .await?;
    reply(Empty {})
}

async fn delete(
    State(state): State<AppState>,
    Authed(ctx): Authed,
    Path(device): Path<String>,
) -> Reply<Empty> {
    state.devices.delete(&ctx, &DeviceId::new(device)).await?;
    reply(Empty {})
}
