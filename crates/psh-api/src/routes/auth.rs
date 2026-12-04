//! `auth/v4/*`, and the two `core/v4` routes that change the password.

use axum::Router;
use axum::extract::Path;
use axum::routing::{delete, get, post, put};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use psh_domain::ids::{HandshakeId, SessionUid, UserKeyId};
use psh_domain::model::SrpCredential;
use psh_domain::services::auth::{AuthAttempt, NewPassword};
use psh_wire::auth::{
    AuthRequest, AuthResponse, InfoRequest, InfoResponse, ModulusResponse, RefreshRequest,
    RefreshResponse, ScopesResponse, SecondFactorRequest, SessionInfo, SessionsResponse,
    TwoFactorInfo,
};
use psh_wire::core::{UnlockPasswordRequest, UnlockPasswordResponse, UpdatePrivateKeysRequest};
use psh_wire::envelope::Empty;
use psh_wire::{Ok, flag};

use crate::error::{ApiError, ApiResult};
use crate::extract::{Authed, Client, ClientAddress, SessionUidHeader, WireJson, base64_field};
use crate::state::AppState;
use axum::Json;
use axum::extract::State;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/auth/v4/info", post(info))
        .route("/auth/v4", post(authenticate).delete(logout))
        .route("/auth/v4/2fa", post(second_factor))
        .route("/auth/v4/scopes", get(scopes))
        .route("/auth/v4/refresh", post(refresh))
        .route("/auth/v4/modulus", get(modulus))
        .route(
            "/auth/v4/sessions",
            get(sessions).delete(revoke_other_sessions),
        )
        .route("/auth/v4/sessions/{uid}", delete(revoke_session))
        .route("/core/v4/users/password", put(unlock_password))
        .route("/core/v4/keys/private", put(update_private_keys))
}

type Reply<T> = ApiResult<Json<Ok<T>>>;

fn reply<T>(body: T) -> Reply<T> {
    Result::Ok(Json(Ok::new(body)))
}

async fn info(
    State(state): State<AppState>,
    Client(client): Client,
    WireJson(request): WireJson<InfoRequest>,
) -> Reply<InfoResponse> {
    let outcome = state.auth.info(&request.username, client.address).await?;
    reply(InfoResponse {
        version: outcome.version,
        modulus: outcome.modulus,
        server_ephemeral: BASE64.encode(&outcome.server_ephemeral),
        salt: BASE64.encode(&outcome.salt),
        srp_session: outcome.handshake.into_string(),
    })
}

async fn authenticate(
    State(state): State<AppState>,
    Client(client): Client,
    WireJson(request): WireJson<AuthRequest>,
) -> Reply<AuthResponse> {
    let attempt = AuthAttempt {
        client_ephemeral: base64_field("ClientEphemeral", &request.client_ephemeral)?,
        client_proof: base64_field("ClientProof", &request.client_proof)?,
        handshake: HandshakeId::new(request.srp_session),
        username: request.username,
    };
    let login = state.auth.authenticate(attempt, client).await?;
    reply(AuthResponse {
        uid: login.uid.to_string(),
        user_id: login.user_id.into_string(),
        server_proof: BASE64.encode(&login.server_proof),
        access_token: login.tokens.access_token.to_string(),
        refresh_token: login.tokens.refresh_token.to_string(),
        token_type: "Bearer",
        expires_in: login.tokens.expires_in.as_secs(),
        scope: login.scopes.join(" "),
        scopes: login.scopes,
        password_mode: 1,
        two_factor: TwoFactorInfo {
            enabled: flag(login.totp_enabled),
            totp: flag(login.totp_enabled),
        },
    })
}

async fn second_factor(
    State(state): State<AppState>,
    Authed(ctx): Authed,
    ClientAddress(address): ClientAddress,
    WireJson(request): WireJson<SecondFactorRequest>,
) -> Reply<ScopesResponse> {
    let scopes = state
        .auth
        .second_factor(&ctx, &request.two_factor_code, address)
        .await?;
    reply(ScopesResponse { scopes })
}

async fn scopes(Authed(ctx): Authed) -> Reply<ScopesResponse> {
    reply(ScopesResponse {
        scopes: ctx.scope_names(),
    })
}

async fn logout(State(state): State<AppState>, Authed(ctx): Authed) -> Reply<Empty> {
    state.auth.logout(&ctx).await?;
    reply(Empty {})
}

async fn refresh(
    State(state): State<AppState>,
    SessionUidHeader(uid): SessionUidHeader,
    WireJson(request): WireJson<RefreshRequest>,
) -> Reply<RefreshResponse> {
    if request
        .grant_type
        .as_deref()
        .is_some_and(|grant| grant != "refresh_token")
    {
        return Err(ApiError::BadRequest("unsupported GrantType".into()));
    }
    let outcome = state
        .auth
        .refresh(&SessionUid::new(uid), &request.refresh_token)
        .await?;
    reply(RefreshResponse {
        uid: outcome.uid.to_string(),
        access_token: outcome.tokens.access_token.to_string(),
        refresh_token: outcome.tokens.refresh_token.to_string(),
        token_type: "Bearer",
        expires_in: outcome.tokens.expires_in.as_secs(),
        scope: outcome.scopes.join(" "),
        scopes: outcome.scopes,
    })
}

async fn modulus(State(state): State<AppState>) -> Reply<ModulusResponse> {
    let modulus = state.auth.current_modulus();
    reply(ModulusResponse {
        modulus: modulus.signed().to_owned(),
        modulus_id: modulus.id().to_owned(),
    })
}

/// `PUT core/v4/users/password`
async fn unlock_password(
    State(state): State<AppState>,
    Authed(ctx): Authed,
    ClientAddress(address): ClientAddress,
    WireJson(request): WireJson<UnlockPasswordRequest>,
) -> Reply<UnlockPasswordResponse> {
    let proof = AuthAttempt {
        username: String::new(),
        client_ephemeral: base64_field("ClientEphemeral", &request.client_ephemeral)?,
        client_proof: base64_field("ClientProof", &request.client_proof)?,
        handshake: HandshakeId::new(request.srp_session),
    };
    let (server_proof, scopes) = state
        .auth
        .unlock_password(&ctx, proof, request.two_factor_code.as_deref(), address)
        .await?;
    reply(UnlockPasswordResponse {
        server_proof: BASE64.encode(server_proof),
        scopes,
    })
}

/// `PUT core/v4/keys/private`
async fn update_private_keys(
    State(state): State<AppState>,
    Authed(ctx): Authed,
    WireJson(request): WireJson<UpdatePrivateKeysRequest>,
) -> Reply<Empty> {
    let new = NewPassword {
        key_salt: base64_field("KeySalt", &request.key_salt)?,
        keys: request
            .user_keys
            .into_iter()
            .map(|key| (UserKeyId::new(key.id), key.private_key))
            .collect(),
        srp: SrpCredential {
            version: request.auth.version,
            salt: base64_field("Auth.Salt", &request.auth.salt)?,
            verifier: base64_field("Auth.Verifier", &request.auth.verifier)?,
            modulus_id: request.auth.modulus_id,
        },
    };
    state.auth.change_password(&ctx, new).await?;
    reply(Empty {})
}

/// `GET auth/v4/sessions`
async fn sessions(State(state): State<AppState>, Authed(ctx): Authed) -> Reply<SessionsResponse> {
    let sessions = state.auth.sessions(&ctx).await?;
    reply(SessionsResponse {
        sessions: sessions
            .into_iter()
            .map(|session| {
                let current = &session.uid == ctx.uid();
                let client_id = session
                    .app_version
                    .split('@')
                    .next()
                    .unwrap_or_default()
                    .to_owned();
                SessionInfo {
                    uid: session.uid.to_string(),
                    localized_client_name: client_name(&client_id),
                    client_id,
                    create_time: session.created_at.0,
                    revocable: flag(!current),
                    last_activity_time: session.last_seen_at.0,
                    app_version: session.app_version,
                    user_agent: session.user_agent,
                    current: flag(current),
                }
            })
            .collect(),
    })
}

/// A readable name for the app in `x-pm-appversion`, such as `web-psh` or
/// `windows-drive`.
fn client_name(client_id: &str) -> String {
    let known = match client_id {
        "web-psh" => Some("Web app"),
        "web-drive" => Some("Proton Drive for web"),
        "windows-drive" => Some("Proton Drive for Windows"),
        "macos-drive" => Some("Proton Drive for macOS"),
        "android-drive" => Some("Proton Drive for Android"),
        "ios-drive" => Some("Proton Drive for iOS"),
        _ => None,
    };
    match known {
        Some(name) => name.to_owned(),
        None if client_id.starts_with("external-drive") => "Drive client".to_owned(),
        None if client_id.is_empty() => "Unknown client".to_owned(),
        None => client_id.to_owned(),
    }
}

/// `DELETE auth/v4/sessions/{uid}`
async fn revoke_session(
    State(state): State<AppState>,
    Authed(ctx): Authed,
    Path(uid): Path<String>,
) -> Reply<Empty> {
    state
        .auth
        .revoke_session(&ctx, &SessionUid::new(uid))
        .await?;
    reply(Empty {})
}

/// `DELETE auth/v4/sessions`: every session but this one.
async fn revoke_other_sessions(State(state): State<AppState>, Authed(ctx): Authed) -> Reply<Empty> {
    state.auth.revoke_other_sessions(&ctx).await?;
    reply(Empty {})
}
