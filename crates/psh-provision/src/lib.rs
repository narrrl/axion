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
//! 4. a photos volume: its share and root folder keys, locked to the address
//!    key. The SDK reads photos volumes but cannot create one, and the
//!    server never holds an unlocked key, so this is the only place one can
//!    be made. [`build_photos_volume`] does the same later for an existing
//!    account, given its password.
//!
//! Only the verifier, salts and locked keys are kept; the password and the
//! passphrases are zeroised when this returns. The account is a
//! single-password account (`PasswordMode = 1`).

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use pgp::composed::{
    CleartextSignedMessage, Deserializable, EncryptionCaps, KeyType, SecretKeyParamsBuilder,
    SignedSecretKey, SubkeyParamsBuilder,
};
use pgp::types::{KeyDetails, KeyVersion, Password, Timestamp};
use proton_sdk::crypto::{self, PrivateKey};
use psh_domain::ids::{AddressId, AddressKeyId, UserId, UserKeyId, random_bytes};
use psh_domain::model::{Address, AddressKey, NewAccount, SrpCredential, User, UserKey};
use psh_domain::services::drive::VolumeRequest;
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
    /// The modulus to make the verifier over: the instance's current one.
    pub modulus: psh_srp::Modulus,
}

/// A new account and the photos volume to give it once it exists.
#[derive(Debug, Clone)]
pub struct Provisioned {
    pub account: NewAccount,
    pub photos_volume: VolumeRequest,
}

#[derive(Debug, thiserror::Error)]
pub enum ProvisionError {
    #[error("crypto: {0}")]
    Crypto(#[from] crypto::CryptoError),
    #[error("key generation: {0}")]
    Pgp(String),
    #[error("{0}")]
    Invalid(&'static str),
    #[error("the password does not unlock the account's keys")]
    WrongPassword,
}

/// Build everything a new account needs. Slow on purpose (bcrypt, key
/// generation): a few hundred milliseconds.
pub fn build_account(spec: &AccountSpec, now: UnixTime) -> Result<Provisioned, ProvisionError> {
    let username = spec.username.trim().to_lowercase();
    let email = spec.email.trim().to_lowercase();
    if spec.password.is_empty() {
        return Err(ProvisionError::Invalid("password must not be empty"));
    }
    let password = spec.password.as_bytes();

    // The SDK checks the modulus signature the way apps will, so a modulus
    // its key does not verify fails here instead of at every sign-in.
    let trusted: Vec<String> = spec
        .modulus
        .signer()
        .map(str::to_owned)
        .into_iter()
        .collect();
    let verifier = crypto::generate_verifier_trusting(
        password,
        spec.modulus.signed(),
        psh_srp::BIT_LENGTH,
        &trusted,
    )?;
    let srp = SrpCredential {
        version: psh_srp::AUTH_VERSION,
        salt: decode(&verifier.salt)?,
        verifier: decode(&verifier.verifier)?,
        modulus_id: spec.modulus.id().to_owned(),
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
    let address_key_id = AddressKeyId::generate();
    let address_key = PrivateKey::from_armored(&address_armored, &address_passphrase)?;
    let photos_volume = photos_volume(&address_id, &address_key_id, &address_key)?;
    let account = NewAccount {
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
                id: address_key_id,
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
    };
    Ok(Provisioned {
        account,
        photos_volume,
    })
}

/// A photos volume for an existing account: unlock the primary key of its
/// first address with `password` the way clients do, then build the keys as
/// [`build_account`] does. Slow on purpose, like signing in.
pub fn build_photos_volume(
    user_keys: &[UserKey],
    addresses: &[Address],
    password: &[u8],
) -> Result<VolumeRequest, ProvisionError> {
    let user_key =
        user_keys
            .iter()
            .find(|k| k.primary && k.active)
            .ok_or(ProvisionError::Invalid(
                "the account has no active user key",
            ))?;
    let address = addresses
        .iter()
        .filter(|a| a.enabled)
        .min_by_key(|a| a.order)
        .ok_or(ProvisionError::Invalid(
            "the account has no enabled address",
        ))?;
    let address_key =
        address
            .keys
            .iter()
            .find(|k| k.primary && k.active)
            .ok_or(ProvisionError::Invalid(
                "the address has no active primary key",
            ))?;

    let passphrase = crypto::derive_key_passphrase(password, &user_key.key_salt)?;
    let user_key = PrivateKey::from_armored(&user_key.armored_private_key, &passphrase)
        .map_err(|_| ProvisionError::WrongPassword)?;
    let token = address_key
        .token
        .as_deref()
        .ok_or(ProvisionError::Invalid("the address key has no token"))?;
    let address_passphrase = Zeroizing::new(
        crypto::decrypt_armored_with_keys(token, std::slice::from_ref(&user_key))
            .map_err(|_| ProvisionError::WrongPassword)?,
    );
    let unlocked = PrivateKey::from_armored(&address_key.armored_private_key, &address_passphrase)
        .map_err(|_| ProvisionError::WrongPassword)?;
    photos_volume(&address.id, &address_key.id, &unlocked)
}

/// The keys of a photos volume locked to `key`, made by the same SDK
/// function that makes My Files volumes (`POST volumes`).
fn photos_volume(
    address: &AddressId,
    key_id: &AddressKeyId,
    key: &PrivateKey,
) -> Result<VolumeRequest, ProvisionError> {
    let material = crypto::build_volume_creation_material(key, "root")?;
    Ok(VolumeRequest {
        address_id: address.clone(),
        address_key_id: Some(key_id.clone()),
        share_key: material.share_key_armored,
        share_passphrase: material.share_passphrase,
        share_passphrase_signature: material.share_passphrase_signature,
        folder_name: material.folder_name,
        folder_key: material.folder_key_armored,
        folder_passphrase: material.folder_passphrase,
        folder_passphrase_signature: material.folder_passphrase_signature,
        folder_hash_key: material.folder_hash_key,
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

/// Re-lock an armored private key, locked with `old`, under `new`: what a
/// client does to each user key when the password changes.
pub fn relock_key(armored: &str, old: &[u8], new: &[u8]) -> Result<String, ProvisionError> {
    let pgp_error = |e: &dyn std::fmt::Display| ProvisionError::Pgp(e.to_string());
    let (mut key, _) = SignedSecretKey::from_string(armored).map_err(|e| pgp_error(&e))?;
    let old = Password::from(old);
    let new = Password::from(new);
    key.primary_key
        .remove_password(&old)
        .map_err(|e| pgp_error(&e))?;
    key.primary_key
        .set_password(rand::thread_rng(), &new)
        .map_err(|e| pgp_error(&e))?;
    for subkey in &mut key.secret_subkeys {
        subkey
            .key
            .remove_password(&old)
            .map_err(|e| pgp_error(&e))?;
        subkey
            .key
            .set_password(rand::thread_rng(), &new)
            .map_err(|e| pgp_error(&e))?;
    }
    key.to_armored_string(None.into())
        .map_err(|e| pgp_error(&e))
}

/// An instance's own SRP modulus and the key apps trust it by.
#[derive(Debug, Clone)]
pub struct OwnModulus {
    /// The clear-signed modulus the server serves.
    pub signed: String,
    /// The armored public key to give apps (`with_trusted_modulus_key`).
    pub public_key: String,
}

/// Generate a 2048-bit safe prime and sign it with a fresh Ed25519 key, the
/// way Proton signs theirs. The secret key is dropped once the modulus is
/// signed, so nobody, the operator included, can sign another modulus that
/// apps trusting this key would accept.
///
/// Slow: a few seconds to a few minutes on every core.
pub fn generate_modulus() -> Result<OwnModulus, ProvisionError> {
    let pgp_error = |e: &dyn std::fmt::Display| ProvisionError::Pgp(e.to_string());
    let n = psh_srp::generate_safe_prime(psh_srp::BIT_LENGTH)
        .map_err(|e| ProvisionError::Pgp(e.to_string()))?;
    let mut n_bytes = n.to_bytes_le();
    n_bytes.resize(psh_srp::BYTE_LENGTH, 0);

    let params = SecretKeyParamsBuilder::default()
        .version(KeyVersion::V4)
        .created_at(Timestamp::now())
        .key_type(KeyType::Ed25519)
        .can_certify(true)
        .can_sign(true)
        .primary_user_id("SRP modulus <srp-modulus@proton-drive-selfhosted>".into())
        .build()
        .map_err(|e| pgp_error(&e))?;
    let key = params
        .generate(rand::thread_rng())
        .map_err(|e| pgp_error(&e))?;
    let message = CleartextSignedMessage::sign(
        rand::thread_rng(),
        &BASE64.encode(&n_bytes),
        &key.primary_key,
        &Password::empty(),
    )
    .map_err(|e| pgp_error(&e))?;
    Ok(OwnModulus {
        signed: message
            .to_armored_string(None.into())
            .map_err(|e| pgp_error(&e))?,
        public_key: key
            .to_public_key()
            .to_armored_string(None.into())
            .map_err(|e| pgp_error(&e))?,
    })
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
            modulus: psh_srp::Modulus::proton(),
        }
    }

    /// Unlock the key chain the way `proton_sdk::account::AccountClient`
    /// does: derive the user key passphrase from the password and salt,
    /// then open the address key with the decrypted token.
    #[test]
    fn sdk_unlocks_the_generated_key_chain() {
        let account = build_account(&spec("hunter2"), UnixTime(1))
            .unwrap()
            .account;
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
        let account = build_account(&spec("hunter2"), UnixTime(1))
            .unwrap()
            .account;
        let user_key = &account.keys[0];
        let passphrase = crypto::derive_key_passphrase(b"hunter3", &user_key.key_salt).unwrap();
        assert!(PrivateKey::from_armored(&user_key.armored_private_key, &passphrase).is_err());
    }

    #[test]
    fn photos_volumes_are_locked_to_the_address_key() {
        let provisioned = build_account(&spec("hunter2"), UnixTime(1)).unwrap();
        let account = &provisioned.account;
        let volume = &provisioned.photos_volume;
        assert_eq!(volume.address_id, account.addresses[0].id);
        assert_eq!(
            volume.address_key_id.as_ref(),
            Some(&account.addresses[0].keys[0].id)
        );
        assert!(
            volume
                .share_key
                .starts_with("-----BEGIN PGP PRIVATE KEY BLOCK-----")
        );

        let later = build_photos_volume(&account.keys, &account.addresses, b"hunter2").unwrap();
        assert_eq!(later.address_id, account.addresses[0].id);
        assert!(matches!(
            build_photos_volume(&account.keys, &account.addresses, b"hunter3"),
            Err(ProvisionError::WrongPassword)
        ));
    }

    #[test]
    fn empty_password_is_refused() {
        assert!(build_account(&spec(""), UnixTime(1)).is_err());
    }

    /// Slow (a 2048-bit safe prime), so ignored; `psh modulus generate`
    /// runs the same code.
    #[test]
    #[ignore = "searches for a 2048-bit safe prime"]
    fn the_sdk_trusts_a_generated_modulus_by_its_key() {
        let own = generate_modulus().unwrap();
        let modulus = psh_srp::Modulus::from_signed(&own.signed, &own.public_key).unwrap();
        let account = build_account(
            &AccountSpec {
                modulus: modulus.clone(),
                ..spec("hunter2")
            },
            UnixTime(1),
        )
        .unwrap();
        assert_eq!(account.account.user.srp.modulus_id, modulus.id());
        // Without the key, the SDK refuses the modulus.
        assert!(crypto::generate_verifier(b"pw", &own.signed, psh_srp::BIT_LENGTH).is_err());
    }
}
