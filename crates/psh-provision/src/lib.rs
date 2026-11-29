//! Key material for new accounts.
//!
//! Proton has no sign-up endpoint in the client SDKs, and a server must never
//! see a user's password-derived secrets in normal operation. Accounts are
//! therefore provisioned by the operator (`psh user create`), which runs this
//! code locally, once, with the password:
//!
//! 1. an SRP verifier and salt for signing in;
//! 2. a user key, locked with `bcrypt(password, key_salt)` exactly as clients
//!    derive it (`proton_sdk::crypto::derive_key_passphrase`);
//! 3. an address key, locked with a random passphrase that is encrypted to
//!    and signed by the user key (`Token`, `Signature`).
//!
//! Only the verifier, salts and locked keys are kept; the password and the
//! passphrases are zeroised when this returns. The account is a
//! single-password account (`PasswordMode = 1`).

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use pgp::composed::{
    EncryptionCaps, KeyType, SecretKeyParamsBuilder, SignedSecretKey, SubkeyParamsBuilder,
};
use pgp::types::{KeyDetails, KeyVersion, Timestamp};
use proton_sdk::crypto::{self, PrivateKey};
use psh_domain::ids::{AddressId, AddressKeyId, UserId, UserKeyId, random_bytes};
use psh_domain::model::{Address, AddressKey, NewAccount, SrpCredential, User, UserKey};
use psh_domain::time::UnixTime;
use zeroize::Zeroizing;

/// What the operator chooses for a new account.
#[derive(Debug, Clone)]
pub struct AccountSpec {
    pub username: String,
    pub email: String,
    pub display_name: String,
    pub password: Zeroizing<String>,
    /// Quota in bytes.
    pub max_space: i64,
}

#[derive(Debug, thiserror::Error)]
pub enum ProvisionError {
    #[error("crypto: {0}")]
    Crypto(#[from] crypto::CryptoError),
    #[error("key generation: {0}")]
    Pgp(String),
    #[error("{0}")]
    Invalid(&'static str),
}

/// Build everything a new account needs. Slow on purpose (bcrypt, key
/// generation): a few hundred milliseconds.
pub fn build_account(spec: &AccountSpec, now: UnixTime) -> Result<NewAccount, ProvisionError> {
    let username = spec.username.trim().to_lowercase();
    let email = spec.email.trim().to_lowercase();
    if spec.password.is_empty() {
        return Err(ProvisionError::Invalid("password must not be empty"));
    }
    let password = spec.password.as_bytes();

    let verifier =
        crypto::generate_verifier(password, psh_srp::SIGNED_MODULUS, psh_srp::BIT_LENGTH)?;
    let srp = SrpCredential {
        version: psh_srp::AUTH_VERSION,
        salt: decode(&verifier.salt)?,
        verifier: decode(&verifier.verifier)?,
    };

    let user_id = UserId::generate();
    let key_salt = random_bytes(16);
    let user_passphrase = crypto::derive_key_passphrase(password, &key_salt)?;
    let user_uid = format!("{username} <{email}>");
    let (user_secret, user_armored) = generate_key(&user_uid, &user_passphrase)?;
    let user_key = PrivateKey::from_armored(&user_armored, &user_passphrase)?;

    // The address key passphrase: 32 random bytes, base64, like every other
    // generated Proton passphrase.
    let address_passphrase = Zeroizing::new(BASE64.encode(random_bytes(32)).into_bytes());
    let address_uid = format!("{} <{email}>", spec.display_name);
    let (address_secret, address_armored) = generate_key(&address_uid, &address_passphrase)?;
    let token = user_key.encrypt(&address_passphrase)?;
    let signature = user_key.sign_detached(&address_passphrase)?;
    let address_public = address_secret
        .to_public_key()
        .to_armored_string(None.into())
        .map_err(|e| ProvisionError::Pgp(e.to_string()))?;

    let address_id = AddressId::generate();
    Ok(NewAccount {
        user: User {
            id: user_id.clone(),
            username,
            display_name: spec.display_name.clone(),
            email: email.clone(),
            created_at: now,
            max_space: spec.max_space,
            used_space: 0,
            srp,
            totp_secret: None,
            disabled: false,
        },
        keys: vec![UserKey {
            id: UserKeyId::generate(),
            user_id: user_id.clone(),
            armored_private_key: user_armored,
            fingerprint: fingerprint(&user_secret),
            key_salt,
            primary: true,
            active: true,
        }],
        addresses: vec![Address {
            id: address_id.clone(),
            user_id,
            email,
            display_name: spec.display_name.clone(),
            order: 1,
            enabled: true,
            keys: vec![AddressKey {
                id: AddressKeyId::generate(),
                address_id,
                armored_private_key: address_armored,
                armored_public_key: address_public,
                fingerprint: fingerprint(&address_secret),
                token: Some(token),
                signature: Some(signature),
                primary: true,
                active: true,
            }],
        }],
    })
}

/// An Ed25519 signing key with an X25519 encryption subkey, locked with
/// `passphrase`: the same profile proton-sdk generates node keys with.
fn generate_key(
    user_id: &str,
    passphrase: &[u8],
) -> Result<(SignedSecretKey, String), ProvisionError> {
    let pgp_error = |e: &dyn std::fmt::Display| ProvisionError::Pgp(e.to_string());
    let passphrase = String::from_utf8(passphrase.to_vec())
        .map_err(|_| ProvisionError::Invalid("passphrase is not UTF-8"))?;
    let passphrase = Zeroizing::new(passphrase);
    let created = Timestamp::now();

    let subkey = SubkeyParamsBuilder::default()
        .version(KeyVersion::V4)
        .created_at(created)
        .key_type(KeyType::X25519)
        .can_encrypt(EncryptionCaps::All)
        .passphrase(Some(passphrase.to_string()))
        .build()
        .map_err(|e| pgp_error(&e))?;
    let params = SecretKeyParamsBuilder::default()
        .version(KeyVersion::V4)
        .created_at(created)
        .key_type(KeyType::Ed25519)
        .can_certify(true)
        .can_sign(true)
        .primary_user_id(user_id.into())
        .passphrase(Some(passphrase.to_string()))
        .subkey(subkey)
        .build()
        .map_err(|e| pgp_error(&e))?;

    let key = params
        .generate(rand::thread_rng())
        .map_err(|e| pgp_error(&e))?;
    let armored = key
        .to_armored_string(None.into())
        .map_err(|e| pgp_error(&e))?;
    Ok((key, armored))
}

fn fingerprint(key: &SignedSecretKey) -> String {
    format!("{:x}", key.primary_key.fingerprint())
}

fn decode(value: &str) -> Result<Vec<u8>, ProvisionError> {
    BASE64
        .decode(value)
        .map_err(|_| ProvisionError::Invalid("SDK returned malformed base64"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(password: &str) -> AccountSpec {
        AccountSpec {
            username: "Alice".into(),
            email: "Alice@Example.test".into(),
            display_name: "Alice".into(),
            password: Zeroizing::new(password.into()),
            max_space: 1 << 30,
        }
    }

    /// Unlock the key chain the way `proton_sdk::account::AccountClient`
    /// does: derive the user key passphrase from the password and salt,
    /// then open the address key with the decrypted token.
    #[test]
    fn sdk_unlocks_the_generated_key_chain() {
        let account = build_account(&spec("hunter2"), UnixTime(1)).unwrap();
        assert_eq!(account.user.username, "alice");
        assert_eq!(account.addresses[0].email, "alice@example.test");

        let user_key = &account.keys[0];
        let passphrase = crypto::derive_key_passphrase(b"hunter2", &user_key.key_salt).unwrap();
        let unlocked = PrivateKey::from_armored(&user_key.armored_private_key, &passphrase)
            .expect("user key opens with the derived passphrase");

        let address_key = &account.addresses[0].keys[0];
        let token = address_key.token.as_deref().unwrap();
        let address_passphrase =
            crypto::decrypt_armored_with_keys(token, std::slice::from_ref(&unlocked)).unwrap();
        unlocked
            .verify_detached_signature(
                address_key.signature.as_deref().unwrap(),
                &address_passphrase,
            )
            .expect("token signature verifies");
        PrivateKey::from_armored(&address_key.armored_private_key, &address_passphrase)
            .expect("address key opens with its token");

        crypto::PublicKey::from_armored(&address_key.armored_public_key)
            .expect("public key parses");
    }

    #[test]
    fn wrong_password_does_not_open_the_user_key() {
        let account = build_account(&spec("hunter2"), UnixTime(1)).unwrap();
        let user_key = &account.keys[0];
        let passphrase = crypto::derive_key_passphrase(b"hunter3", &user_key.key_salt).unwrap();
        assert!(PrivateKey::from_armored(&user_key.armored_private_key, &passphrase).is_err());
    }

    #[test]
    fn empty_password_is_refused() {
        assert!(build_account(&spec(""), UnixTime(1)).is_err());
    }
}
