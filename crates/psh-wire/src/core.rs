//! `core/v4/*`: the signed-in user, addresses and keys.
//!
//! Shapes follow `crates/proton-sdk/src/account/dtos.rs` in proton-sdk-rs and
//! `core/{_version}/keys/*` in the upstream OpenAPI schema.

use serde::{Deserialize, Serialize};

/// `GET core/v4/users`
#[derive(Debug, Serialize)]
pub struct UserResponse {
    #[serde(rename = "User")]
    pub user: User,
}

#[derive(Debug, Serialize)]
pub struct User {
    #[serde(rename = "ID")]
    pub id: String,
    #[serde(rename = "Name")]
    pub name: String,
    #[serde(rename = "DisplayName")]
    pub display_name: String,
    #[serde(rename = "Email")]
    pub email: String,
    #[serde(rename = "MaxSpace")]
    pub max_space: i64,
    #[serde(rename = "UsedSpace")]
    pub used_space: i64,
    #[serde(rename = "MaxDriveSpace")]
    pub max_drive_space: i64,
    #[serde(rename = "UsedDriveSpace")]
    pub used_drive_space: i64,
    #[serde(rename = "CreateTime")]
    pub create_time: i64,
    /// `1` for a Proton-hosted ("private") user.
    #[serde(rename = "Private")]
    pub private: u8,
    #[serde(rename = "Subscribed")]
    pub subscribed: u8,
    #[serde(rename = "Services")]
    pub services: u32,
    #[serde(rename = "Delinquent")]
    pub delinquent: u8,
    #[serde(rename = "Keys")]
    pub keys: Vec<UserKey>,
}

#[derive(Debug, Serialize)]
pub struct UserKey {
    #[serde(rename = "ID")]
    pub id: String,
    #[serde(rename = "Version")]
    pub version: u8,
    #[serde(rename = "PrivateKey")]
    pub private_key: String,
    #[serde(rename = "Fingerprint")]
    pub fingerprint: String,
    #[serde(rename = "Primary")]
    pub primary: u8,
    #[serde(rename = "Active")]
    pub active: u8,
}

/// `GET core/v4/addresses`
#[derive(Debug, Serialize)]
pub struct AddressesResponse {
    #[serde(rename = "Addresses")]
    pub addresses: Vec<Address>,
    #[serde(rename = "Total")]
    pub total: usize,
}

/// `GET core/v4/addresses/{id}`
#[derive(Debug, Serialize)]
pub struct AddressResponse {
    #[serde(rename = "Address")]
    pub address: Address,
}

#[derive(Debug, Serialize)]
pub struct Address {
    #[serde(rename = "ID")]
    pub id: String,
    #[serde(rename = "Email")]
    pub email: String,
    #[serde(rename = "DisplayName")]
    pub display_name: String,
    /// `1` enabled.
    #[serde(rename = "Status")]
    pub status: u8,
    /// `1` original Proton address.
    #[serde(rename = "Type")]
    pub kind: u8,
    #[serde(rename = "Order")]
    pub order: u32,
    #[serde(rename = "Receive")]
    pub receive: u8,
    #[serde(rename = "Send")]
    pub send: u8,
    #[serde(rename = "Keys")]
    pub keys: Vec<AddressKey>,
}

#[derive(Debug, Serialize)]
pub struct AddressKey {
    #[serde(rename = "ID")]
    pub id: String,
    #[serde(rename = "Version")]
    pub version: u8,
    #[serde(rename = "PrivateKey")]
    pub private_key: String,
    /// The key's passphrase, encrypted to the user key.
    #[serde(rename = "Token")]
    pub token: Option<String>,
    /// Detached signature of the passphrase by the user key.
    #[serde(rename = "Signature")]
    pub signature: Option<String>,
    #[serde(rename = "Fingerprint")]
    pub fingerprint: String,
    /// Bit 0: not compromised, bit 1: not obsolete.
    #[serde(rename = "Flags")]
    pub flags: u8,
    #[serde(rename = "Primary")]
    pub primary: u8,
    #[serde(rename = "Active")]
    pub active: u8,
}

/// `GET core/v4/keys/salts`
#[derive(Debug, Serialize)]
pub struct KeySaltsResponse {
    #[serde(rename = "KeySalts")]
    pub key_salts: Vec<KeySalt>,
}

#[derive(Debug, Serialize)]
pub struct KeySalt {
    #[serde(rename = "ID")]
    pub id: String,
    /// Base64 of the 16-byte bcrypt salt.
    #[serde(rename = "KeySalt")]
    pub key_salt: Option<String>,
}

/// `GET core/v4/keys/all?Email=…`
#[derive(Debug, Serialize)]
pub struct PublicKeysResponse {
    #[serde(rename = "Address")]
    pub address: PublicKeyAddress,
}

#[derive(Debug, Serialize)]
pub struct PublicKeyAddress {
    #[serde(rename = "Keys")]
    pub keys: Vec<PublicKeyEntry>,
}

#[derive(Debug, Serialize)]
pub struct PublicKeyEntry {
    #[serde(rename = "Flags")]
    pub flags: u8,
    #[serde(rename = "PublicKey")]
    pub public_key: String,
    #[serde(rename = "Primary")]
    pub primary: u8,
}

// ---- Password change ------------------------------------------------------

/// `PUT core/v4/users/password`: prove the current password again to unlock
/// password changes, after a fresh `auth/v4/info`. Proton's web client
/// sends this as `unlockPasswordChanges` (`packages/shared/lib/api/user.ts`
/// in WebClients).
#[derive(Debug, Deserialize)]
pub struct UnlockPasswordRequest {
    #[serde(rename = "ClientEphemeral")]
    pub client_ephemeral: String,
    #[serde(rename = "ClientProof")]
    pub client_proof: String,
    #[serde(rename = "SRPSession")]
    pub srp_session: String,
    /// Required when the account has an authenticator app.
    #[serde(rename = "TwoFactorCode", default)]
    pub two_factor_code: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct UnlockPasswordResponse {
    #[serde(rename = "ServerProof")]
    pub server_proof: String,
    #[serde(rename = "Scopes")]
    pub scopes: Vec<String>,
}

/// `PUT core/v4/keys/private`: the user keys locked with a passphrase
/// derived from the new password and `KeySalt`, and the new password's SRP
/// verifier. Proton's `updatePrivateKeyRoute` (`packages/shared/lib/api/
/// keys.ts` in WebClients); `Keys` and `OrganizationKey` are not used here,
/// since address keys are unlocked through tokens.
#[derive(Debug, Deserialize)]
pub struct UpdatePrivateKeysRequest {
    /// Base64, 16 bytes.
    #[serde(rename = "KeySalt")]
    pub key_salt: String,
    #[serde(rename = "UserKeys")]
    pub user_keys: Vec<PrivateKeyUpdate>,
    #[serde(rename = "Auth")]
    pub auth: PasswordVerifier,
}

#[derive(Debug, Deserialize)]
pub struct PrivateKeyUpdate {
    #[serde(rename = "ID")]
    pub id: String,
    /// Armored, locked with the new passphrase.
    #[serde(rename = "PrivateKey")]
    pub private_key: String,
}

/// The SRP verifier of a new password, over the modulus `ModulusID` from
/// `auth/v4/modulus`.
#[derive(Debug, Deserialize)]
pub struct PasswordVerifier {
    #[serde(rename = "Version")]
    pub version: u8,
    #[serde(rename = "ModulusID")]
    pub modulus_id: String,
    /// Base64, 10 bytes.
    #[serde(rename = "Salt")]
    pub salt: String,
    /// Base64, 256 bytes.
    #[serde(rename = "Verifier")]
    pub verifier: String,
}

/// `POST core/v4/settings/2fa/totp`: turn on an authenticator app. The
/// client makes the secret and proves the app shows the same codes. Proton's
/// `setupTotp` (`packages/shared/lib/api/settings.ts` in WebClients); needs
/// the `password` scope.
#[derive(Debug, Deserialize)]
pub struct SetupTotpRequest {
    /// Base32, as in the `otpauth://` URI the app scanned.
    #[serde(rename = "TOTPSharedSecret")]
    pub shared_secret: String,
    #[serde(rename = "TOTPConfirmation")]
    pub confirmation: String,
}

#[derive(Debug, Serialize)]
pub struct SetupTotpResponse {
    /// One-time codes that stand in for the app. Shown once.
    #[serde(rename = "TwoFactorRecoveryCodes")]
    pub recovery_codes: Vec<String>,
    #[serde(rename = "UserSettings")]
    pub user_settings: UserSettings,
}

/// `GET core/v4/settings`, and the settings after a change to them. Only the
/// parts of Proton's `UserSettings` (`packages/shared/lib/interfaces/
/// UserSettings.ts` in WebClients) this instance has.
#[derive(Debug, Serialize)]
pub struct UserSettingsResponse {
    #[serde(rename = "UserSettings")]
    pub user_settings: UserSettings,
}

#[derive(Debug, Serialize)]
pub struct UserSettings {
    #[serde(rename = "Email")]
    pub email: SettingValue,
    #[serde(rename = "Password")]
    pub password: PasswordSettings,
    #[serde(rename = "2FA")]
    pub two_factor: TwoFactorSettings,
}

#[derive(Debug, Serialize)]
pub struct SettingValue {
    #[serde(rename = "Value")]
    pub value: String,
}

#[derive(Debug, Serialize)]
pub struct PasswordSettings {
    /// `1`: one password unlocks both login and keys.
    #[serde(rename = "Mode")]
    pub mode: u8,
}

#[derive(Debug, Serialize)]
pub struct TwoFactorSettings {
    /// Bit 0: authenticator app, bit 1: security key.
    #[serde(rename = "Enabled")]
    pub enabled: u8,
    /// Methods the account may turn on, as the same bits.
    #[serde(rename = "Allowed")]
    pub allowed: u8,
    /// Instance extension: recovery codes not used yet.
    #[serde(rename = "RecoveryCodesLeft")]
    pub recovery_codes_left: u32,
}
