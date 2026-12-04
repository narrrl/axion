//! `auth/v4/*`: SRP login, second factor, refresh, logout.
//!
//! Shapes follow `crates/proton-sdk/src/session.rs` and `http.rs` in
//! proton-sdk-rs, which mirror the upstream C# SDK.

use serde::{Deserialize, Serialize};

/// `POST auth/v4/info`
#[derive(Debug, Deserialize)]
pub struct InfoRequest {
    #[serde(rename = "Username")]
    pub username: String,
}

#[derive(Debug, Serialize)]
pub struct InfoResponse {
    #[serde(rename = "Version")]
    pub version: u8,
    /// PGP cleartext-signed modulus.
    #[serde(rename = "Modulus")]
    pub modulus: String,
    /// Base64, little-endian `B`.
    #[serde(rename = "ServerEphemeral")]
    pub server_ephemeral: String,
    /// Base64 of the 10-byte SRP salt.
    #[serde(rename = "Salt")]
    pub salt: String,
    #[serde(rename = "SRPSession")]
    pub srp_session: String,
}

/// `POST auth/v4`
#[derive(Debug, Deserialize)]
pub struct AuthRequest {
    #[serde(rename = "Username")]
    pub username: String,
    #[serde(rename = "ClientEphemeral")]
    pub client_ephemeral: String,
    #[serde(rename = "ClientProof")]
    pub client_proof: String,
    #[serde(rename = "SRPSession")]
    pub srp_session: String,
}

#[derive(Debug, Serialize)]
pub struct AuthResponse {
    #[serde(rename = "UID")]
    pub uid: String,
    #[serde(rename = "UserID")]
    pub user_id: String,
    #[serde(rename = "ServerProof")]
    pub server_proof: String,
    #[serde(rename = "AccessToken")]
    pub access_token: String,
    #[serde(rename = "RefreshToken")]
    pub refresh_token: String,
    #[serde(rename = "TokenType")]
    pub token_type: &'static str,
    #[serde(rename = "ExpiresIn")]
    pub expires_in: u64,
    #[serde(rename = "Scopes")]
    pub scopes: Vec<String>,
    /// Space-separated form of `Scopes`, as Proton also sends it.
    #[serde(rename = "Scope")]
    pub scope: String,
    /// `1` single password, `2` separate mailbox password.
    #[serde(rename = "PasswordMode")]
    pub password_mode: u8,
    #[serde(rename = "2FA")]
    pub two_factor: TwoFactorInfo,
}

#[derive(Debug, Serialize)]
pub struct TwoFactorInfo {
    /// Bit 0: TOTP, bit 1: FIDO2.
    #[serde(rename = "Enabled")]
    pub enabled: u8,
    #[serde(rename = "TOTP")]
    pub totp: u8,
}

/// `POST auth/v4/2fa`
#[derive(Debug, Deserialize)]
pub struct SecondFactorRequest {
    #[serde(rename = "TwoFactorCode")]
    pub two_factor_code: String,
}

/// `GET auth/v4/scopes`, and the reply to `POST auth/v4/2fa`.
#[derive(Debug, Serialize)]
pub struct ScopesResponse {
    #[serde(rename = "Scopes")]
    pub scopes: Vec<String>,
}

/// `POST auth/v4/refresh`
#[derive(Debug, Deserialize)]
pub struct RefreshRequest {
    #[serde(rename = "ResponseType", default)]
    pub response_type: Option<String>,
    #[serde(rename = "GrantType", default)]
    pub grant_type: Option<String>,
    #[serde(rename = "RefreshToken")]
    pub refresh_token: String,
    #[serde(rename = "RedirectURI", default)]
    pub redirect_uri: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct RefreshResponse {
    #[serde(rename = "UID")]
    pub uid: String,
    #[serde(rename = "AccessToken")]
    pub access_token: String,
    #[serde(rename = "RefreshToken")]
    pub refresh_token: String,
    #[serde(rename = "TokenType")]
    pub token_type: &'static str,
    #[serde(rename = "ExpiresIn")]
    pub expires_in: u64,
    #[serde(rename = "Scopes")]
    pub scopes: Vec<String>,
    #[serde(rename = "Scope")]
    pub scope: String,
}

/// `GET auth/v4/modulus`: a fresh modulus for building SRP verifiers
/// (public-link passwords).
#[derive(Debug, Serialize)]
pub struct ModulusResponse {
    #[serde(rename = "Modulus")]
    pub modulus: String,
    #[serde(rename = "ModulusID")]
    pub modulus_id: String,
}

/// `GET auth/v4/sessions`: the user's signed-in sessions. Proton's
/// `querySessions` (`packages/shared/lib/api/auth.ts`) and its `Session`
/// (`packages/components/containers/sessions/interface.ts` in WebClients).
#[derive(Debug, Serialize)]
pub struct SessionsResponse {
    #[serde(rename = "Sessions")]
    pub sessions: Vec<SessionInfo>,
}

#[derive(Debug, Serialize)]
pub struct SessionInfo {
    #[serde(rename = "UID")]
    pub uid: String,
    /// The app, from `x-pm-appversion` without its version.
    #[serde(rename = "ClientID")]
    pub client_id: String,
    #[serde(rename = "LocalizedClientName")]
    pub localized_client_name: String,
    #[serde(rename = "CreateTime")]
    pub create_time: i64,
    /// `0` for the session asking: it signs out instead.
    #[serde(rename = "Revocable")]
    pub revocable: u8,
    /// Instance extensions: last use, the full app version and the browser
    /// or client the session signed in from.
    #[serde(rename = "LastActivityTime")]
    pub last_activity_time: i64,
    #[serde(rename = "AppVersion")]
    pub app_version: String,
    #[serde(rename = "UserAgent")]
    pub user_agent: Option<String>,
    #[serde(rename = "Current")]
    pub current: u8,
}
