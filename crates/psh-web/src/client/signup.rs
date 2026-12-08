//! Sign-up with a one-time invite (`axion/v1/signup`, psh-wire::extensions).
//!
//! Everything secret is made here: the user key locked with the passphrase
//! derived from the password, the address key with its token and
//! signature, and the SRP verifier. The server receives locked keys and the
//! verifier only, as with `psh user create`.

use base64::{Engine, engine::general_purpose::STANDARD as BASE64};
use serde_json::{Value, json};
use zeroize::Zeroizing;

use crate::api::{DATA, Error, Result, field, json_request};
use crate::crypto;

use super::account::Account;

/// What an invite offers: `{domain, maxSpace, expires}`.
pub async fn check(token: &str) -> Result<Value> {
    let offer = json_request(
        "POST",
        "/axion/v1/signup/check",
        Some(&json!({"Token": token})),
        None,
        None,
    )
    .await
    .map_err(invite_error)?;
    Ok(json!({
        "domain": field(&offer, "Domain")?,
        "maxSpace": offer["MaxSpace"].as_i64().ok_or(DATA)?,
        "expires": offer["ExpireTime"].as_i64().ok_or(DATA)?,
    }))
}

/// Creates the account. Returns its address.
pub async fn sign_up(
    token: &str,
    username: &str,
    display_name: &str,
    password: &str,
    modulus_key: Option<&str>,
) -> Result<String> {
    let username = username.trim().to_lowercase();
    let valid = (1..=40).contains(&username.len())
        && username
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"._-".contains(&b))
        && username.as_bytes()[0].is_ascii_alphanumeric();
    if !valid {
        return Err(Error::Message(
            "Use 1 to 40 characters a-z, 0-9, '.', '_' or '-', starting with a letter or digit.",
        ));
    }
    if display_name.trim().chars().count() > 80 || display_name.chars().any(char::is_control) {
        return Err(Error::Message(
            "Use a display name of up to 80 characters without control characters.",
        ));
    }
    if password.chars().count() < 8 || password.len() > 1024 {
        return Err(Error::Message(
            "Choose a password of at least 8 characters.",
        ));
    }
    let offer = json_request(
        "POST",
        "/axion/v1/signup/check",
        Some(&json!({"Token": token})),
        None,
        None,
    )
    .await
    .map_err(invite_error)?;
    let email = format!("{username}@{}", field(&offer, "Domain")?);
    let trusted: Vec<String> = modulus_key
        .filter(|key| !key.is_empty())
        .map(str::to_owned)
        .into_iter()
        .collect();
    let modulus = json_request("GET", "/auth/v4/modulus", None, None, None).await?;
    let verifier = crypto::generate_verifier_trusting(
        password.as_bytes(),
        field(&modulus, "Modulus")?,
        crypto::DEFAULT_BIT_LENGTH,
        &trusted,
    )
    .map_err(|_| Error::Message("Could not verify this instance’s sign-in parameters."))?;

    let mut key_salt = [0u8; 16];
    getrandom::fill(&mut key_salt).map_err(|_| DATA)?;
    let passphrase = Zeroizing::new(crypto::derive_key_passphrase(
        password.as_bytes(),
        &key_salt,
    )?);
    let user_key =
        crypto::generate_account_key(&format!("{username} <{email}>"), Some(&passphrase))?;
    let name = if display_name.trim().is_empty() {
        username.as_str()
    } else {
        display_name.trim()
    };
    let address_key = crypto::generate_account_key(&format!("{name} <{email}>"), None)?;
    let address_passphrase = &address_key.generated.passphrase;
    let signer = &user_key.generated.key;
    let body = json!({
        "Token": token,
        "Username": username,
        "DisplayName": display_name.trim(),
        "UserKey": {
            "PrivateKey": user_key.generated.locked_armored,
            "Fingerprint": user_key.fingerprint,
            "KeySalt": BASE64.encode(key_salt),
        },
        "AddressKey": {
            "PrivateKey": address_key.generated.locked_armored,
            "PublicKey": address_key.public_armored,
            "Fingerprint": address_key.fingerprint,
            "Token": signer.encrypt(address_passphrase)?,
            "Signature": signer.sign_detached(address_passphrase)?,
        },
        "Auth": {
            "Version": 4, "ModulusID": field(&modulus, "ModulusID")?,
            "Salt": verifier.salt, "Verifier": verifier.verifier,
        },
    });
    let created = json_request("POST", "/axion/v1/signup", Some(&body), None, None)
        .await
        .map_err(|error| {
            if error.code(2500) {
                Error::Message("That username is taken. Choose another one.")
            } else {
                invite_error(error)
            }
        })?;
    Ok(field(&created, "Email")?.to_owned())
}

fn invite_error(error: Error) -> Error {
    if error.code(2501) {
        Error::Message("This invite link is not valid. It may be used up or expired.")
    } else if error.status(429) {
        Error::Message("Too many attempts. Wait a few minutes and try again.")
    } else {
        error
    }
}

/// Gives a new account its photos volume, which the SDK and the photo apps
/// read but cannot create. Signed with the primary address key, as
/// `psh user create` does it.
pub async fn create_photos_volume(account: &mut Account) -> Result<()> {
    let address = account.primary();
    let material = crypto::build_volume_creation_material(&address.key, "root")?;
    let body = json!({
        "Share": {
            "AddressID": address.id, "AddressKeyID": address.key_id,
            "Key": material.share_key_armored, "Passphrase": material.share_passphrase,
            "PassphraseSignature": material.share_passphrase_signature,
        },
        "Link": {
            "Name": material.folder_name, "NodeKey": material.folder_key_armored,
            "NodePassphrase": material.folder_passphrase,
            "NodePassphraseSignature": material.folder_passphrase_signature,
            "NodeHashKey": material.folder_hash_key,
        },
    });
    match account
        .session
        .call("POST", "/drive/photos/volumes", Some(&body))
        .await
    {
        // Already made by another client.
        Err(error) if error.code(2500) => Ok(()),
        result => result.map(drop),
    }
}
