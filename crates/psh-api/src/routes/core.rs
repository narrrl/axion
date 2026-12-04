//! `core/v4/*`

use axum::extract::rejection::QueryRejection;
use axum::extract::{Path, Query, State};
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use psh_domain::ids::AddressId;
use psh_domain::model;
use psh_wire::core::{
    Address, AddressKey, AddressResponse, AddressesResponse, KeySalt, KeySaltsResponse,
    PasswordSettings, PublicKeyAddress, PublicKeyEntry, PublicKeysResponse, SettingValue,
    SetupTotpRequest, SetupTotpResponse, TwoFactorSettings, User, UserKey, UserResponse,
    UserSettings, UserSettingsResponse,
};
use psh_wire::{Ok, flag};
use serde::Deserialize;

use crate::error::{ApiError, ApiResult};
use crate::extract::{Authed, WireJson};
use crate::state::AppState;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/core/v4/users", get(user))
        .route("/core/v4/addresses", get(addresses))
        .route("/core/v4/addresses/{id}", get(address))
        .route("/core/v4/keys/salts", get(key_salts))
        .route("/core/v4/keys/all", get(public_keys))
        .route("/core/v4/settings", get(settings))
        .route(
            "/core/v4/settings/2fa/totp",
            post(setup_totp).put(disable_totp),
        )
}

type Reply<T> = ApiResult<Json<Ok<T>>>;

fn reply<T>(body: T) -> Reply<T> {
    Result::Ok(Json(Ok::new(body)))
}

/// Key flags: not compromised (bit 0) and not obsolete (bit 1).
const KEY_FLAGS_ACTIVE: u8 = 0b11;

async fn user(State(state): State<AppState>, Authed(ctx): Authed) -> Reply<UserResponse> {
    let (user, keys) = state.accounts.user(&ctx).await?;
    reply(UserResponse {
        user: User {
            id: user.id.into_string(),
            name: user.username,
            display_name: user.display_name,
            email: user.email,
            max_space: user.max_space,
            used_space: user.used_space,
            max_drive_space: user.max_space,
            used_drive_space: user.used_space,
            create_time: user.created_at.0,
            private: 1,
            subscribed: 0,
            // Drive (bit 4 in Proton's service mask).
            services: 1 << 4,
            delinquent: 0,
            keys: keys
                .into_iter()
                .map(|key| UserKey {
                    id: key.id.into_string(),
                    version: 3,
                    private_key: key.armored_private_key,
                    fingerprint: key.fingerprint,
                    primary: flag(key.primary),
                    active: flag(key.active),
                })
                .collect(),
        },
    })
}

fn address_wire(address: model::Address) -> Address {
    Address {
        id: address.id.into_string(),
        email: address.email,
        display_name: address.display_name,
        status: flag(address.enabled),
        kind: 1,
        order: address.order,
        receive: flag(address.enabled),
        send: flag(address.enabled),
        keys: address
            .keys
            .into_iter()
            .map(|key| AddressKey {
                id: key.id.into_string(),
                version: 3,
                private_key: key.armored_private_key,
                token: key.token,
                signature: key.signature,
                fingerprint: key.fingerprint,
                flags: KEY_FLAGS_ACTIVE,
                primary: flag(key.primary),
                active: flag(key.active),
            })
            .collect(),
    }
}

async fn addresses(State(state): State<AppState>, Authed(ctx): Authed) -> Reply<AddressesResponse> {
    let addresses: Vec<Address> = state
        .accounts
        .addresses(&ctx)
        .await?
        .into_iter()
        .map(address_wire)
        .collect();
    reply(AddressesResponse {
        total: addresses.len(),
        addresses,
    })
}

async fn address(
    State(state): State<AppState>,
    Authed(ctx): Authed,
    Path(id): Path<String>,
) -> Reply<AddressResponse> {
    let address = state.accounts.address(&ctx, &AddressId::new(id)).await?;
    reply(AddressResponse {
        address: address_wire(address),
    })
}

async fn key_salts(State(state): State<AppState>, Authed(ctx): Authed) -> Reply<KeySaltsResponse> {
    let salts = state.accounts.key_salts(&ctx).await?;
    reply(KeySaltsResponse {
        key_salts: salts
            .into_iter()
            .map(|(id, salt)| KeySalt {
                id: id.into_string(),
                key_salt: Some(BASE64.encode(salt)),
            })
            .collect(),
    })
}

#[derive(Debug, Deserialize)]
struct PublicKeysQuery {
    #[serde(rename = "Email")]
    email: String,
}

async fn public_keys(
    State(state): State<AppState>,
    Authed(ctx): Authed,
    query: Result<Query<PublicKeysQuery>, QueryRejection>,
) -> Reply<PublicKeysResponse> {
    let Query(query) = query.map_err(|e| ApiError::BadRequest(e.body_text()))?;
    let keys = state.accounts.public_keys(&ctx, &query.email).await?;
    reply(PublicKeysResponse {
        address: PublicKeyAddress {
            keys: keys
                .into_iter()
                .filter(|key| key.active)
                .map(|key| PublicKeyEntry {
                    flags: KEY_FLAGS_ACTIVE,
                    public_key: key.armored_public_key,
                    primary: flag(key.primary),
                })
                .collect(),
        },
    })
}

async fn user_settings(
    state: &AppState,
    ctx: &psh_domain::services::auth::AuthContext,
) -> ApiResult<UserSettings> {
    let (user, _) = state.accounts.user(ctx).await?;
    let (totp, left) = state.auth.two_factor(ctx).await?;
    Result::Ok(UserSettings {
        email: SettingValue { value: user.email },
        password: PasswordSettings { mode: 1 },
        two_factor: TwoFactorSettings {
            enabled: flag(totp),
            // Authenticator apps only; no security keys.
            allowed: 1,
            recovery_codes_left: left,
        },
    })
}

/// `GET core/v4/settings`
async fn settings(
    State(state): State<AppState>,
    Authed(ctx): Authed,
) -> Reply<UserSettingsResponse> {
    reply(UserSettingsResponse {
        user_settings: user_settings(&state, &ctx).await?,
    })
}

/// `POST core/v4/settings/2fa/totp`
async fn setup_totp(
    State(state): State<AppState>,
    Authed(ctx): Authed,
    WireJson(request): WireJson<SetupTotpRequest>,
) -> Reply<SetupTotpResponse> {
    let recovery_codes = state
        .auth
        .enable_totp(&ctx, &request.shared_secret, &request.confirmation)
        .await?;
    reply(SetupTotpResponse {
        recovery_codes,
        user_settings: user_settings(&state, &ctx).await?,
    })
}

/// `PUT core/v4/settings/2fa/totp`: turn the authenticator app off.
async fn disable_totp(
    State(state): State<AppState>,
    Authed(ctx): Authed,
) -> Reply<UserSettingsResponse> {
    state.auth.disable_totp(&ctx).await?;
    reply(UserSettingsResponse {
        user_settings: user_settings(&state, &ctx).await?,
    })
}
