//! Public links, owner side. Request shapes follow psh-wire::{sharing,
//! public_links}; the flow follows proton-drive-rs `create_public_link`,
//! `get_public_link` and `remove_public_link`.

use base64::{Engine, engine::general_purpose::STANDARD as BASE64};
use serde_json::{Value, json};
use zeroize::Zeroizing;

use crate::api::{DATA, Error, Result, array, component, field};
use crate::crypto::{self, ContentKey, PrivateKey};

use super::account::{Account, Address};
use super::drive::Drive;

/// Length of the generated password in the URL fragment (web client
/// `PUBLIC_LINK_GENERATED_PASSWORD_LENGTH`).
const PASSWORD_LENGTH: usize = 12;
const PASSWORD_CHARSET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
/// `Flags` for a link protected by the generated password only.
const GENERATED_PASSWORD: u8 = 2;
/// `Flags` for a generated password followed by a custom one.
const CUSTOM_PASSWORD: u8 = 3;
const VIEWER: u8 = 4;
const EDITOR: u8 = 6;
/// Upstream `MAX_SHARED_URL_PASSWORD_LENGTH`.
const MAX_CUSTOM_PASSWORD: usize = 50;

impl Drive {
    /// The item's public link, or `null` when it has none.
    pub async fn public_link(&self, account: &mut Account, id: &str) -> Result<Value> {
        let Some(share) = self.node_share(account, id).await? else {
            return Ok(Value::Null);
        };
        match share_url(account, &share).await? {
            Some(url) => describe(account, &url),
            None => Ok(Value::Null),
        }
    }

    /// Give the item a view-only public link protected by a generated
    /// password, sharing the item first when needed. An existing link is
    /// returned as it is.
    pub async fn create_public_link(&self, account: &mut Account, id: &str) -> Result<Value> {
        let (share, session_key) = self.ensure_share(account, id).await?;
        if let Some(url) = share_url(account, &share).await? {
            return describe(account, &url);
        }
        let generated = Zeroizing::new(generate_password()?);
        let owner = self.signing_address(account)?.key.clone();
        let mut body = sealed(account, &owner, &session_key, &generated).await?;
        body["CreatorEmail"] = self.signing_address(account)?.email.clone().into();
        body["ExpirationTime"] = Value::Null;
        body["Permissions"] = VIEWER.into();
        body["Flags"] = GENERATED_PASSWORD.into();
        body["MaxAccesses"] = 0.into();
        let created = account
            .session
            .call(
                "POST",
                &format!("/drive/shares/{}/urls", component(&share)),
                Some(&body),
            )
            .await?;
        describe(account, &created["ShareURL"])
    }

    /// Changes a link's extra password, expiry and permission. The whole
    /// link is sealed again, as upstream `UpdatePublicLinkRequest` requires:
    /// the password is the generated part from the URL followed by the
    /// custom one (upstream `getSharedLinkPassword`). Fields absent from
    /// `data` keep their value; `password: null` or `""` drops the custom
    /// password, `expires: null` the expiry.
    pub async fn update_public_link(
        &self,
        account: &mut Account,
        id: &str,
        data: &Value,
    ) -> Result<Value> {
        let (share, session_key) = self.ensure_share(account, id).await?;
        let url = share_url(account, &share)
            .await?
            .ok_or(Error::Message("This item has no link any more."))?;
        let stored = Zeroizing::new(decrypt_password(account, field(&url, "Password")?)?);
        let generated: String = stored.chars().take(PASSWORD_LENGTH).collect();
        let custom: Zeroizing<String> = match data.get("password") {
            None => Zeroizing::new(stored.chars().skip(PASSWORD_LENGTH).collect()),
            Some(Value::String(custom)) => Zeroizing::new(custom.clone()),
            Some(_) => Zeroizing::new(String::new()),
        };
        if custom.chars().count() > MAX_CUSTOM_PASSWORD {
            return Err(Error::Message("Use a password of at most 50 characters."));
        }
        let expires = match data.get("expires") {
            None => url["ExpirationTime"].clone(),
            Some(value) => value.clone(),
        };
        let permissions = match data["editor"].as_bool() {
            Some(true) => EDITOR,
            Some(false) => VIEWER,
            None => url["Permissions"].as_u64().map_or(VIEWER, |p| p as u8),
        };
        let password = Zeroizing::new(format!("{generated}{}", *custom));
        let flags = if custom.is_empty() {
            GENERATED_PASSWORD
        } else {
            CUSTOM_PASSWORD
        };
        let owner = self.signing_address(account)?.key.clone();
        let mut body = sealed(account, &owner, &session_key, &password).await?;
        body["ExpirationTime"] = expires;
        body["Permissions"] = permissions.into();
        body["Flags"] = flags.into();
        body["MaxAccesses"] = url["MaxAccesses"].as_i64().unwrap_or(0).into();
        let path = format!(
            "/drive/shares/{}/urls/{}",
            component(&share),
            component(field(&url, "ShareURLID")?)
        );
        let updated = account.session.call("PUT", &path, Some(&body)).await?;
        match updated.get("ShareURL") {
            Some(url) if url.is_object() => describe(account, url),
            _ => match share_url(account, &share).await? {
                Some(url) => describe(account, &url),
                None => Ok(Value::Null),
            },
        }
    }

    /// Remove the item's public link. The share made for it goes too,
    /// unless members or invitations from another client still use it.
    pub async fn delete_public_link(&self, account: &mut Account, id: &str) -> Result<()> {
        let Some(share) = self.node_share(account, id).await? else {
            return Ok(());
        };
        if let Some(url) = share_url(account, &share).await? {
            let path = format!(
                "/drive/shares/{}/urls/{}",
                component(&share),
                component(field(&url, "ShareURLID")?)
            );
            account.session.call("DELETE", &path, None).await?;
        }
        // Without Force the server keeps a share that is still in use.
        let path = format!("/drive/shares/{}", component(&share));
        match account.session.call("DELETE", &path, None).await {
            Err(error) if error.code(2005) => Ok(()),
            result => result.map(drop),
        }
    }

    /// The ID of the standard share on an item in the current folder.
    pub(super) async fn node_share(
        &self,
        account: &mut Account,
        id: &str,
    ) -> Result<Option<String>> {
        self.entry(id)?;
        let fresh = self.details(&mut account.session, &[id.to_owned()]).await?;
        let entry = fresh.get(id).ok_or(Error::Message(
            "This item is no longer in the list. Refresh and try again.",
        ))?;
        Ok(entry["Sharing"]["ShareID"].as_str().map(str::to_owned))
    }

    /// The share on an item and its passphrase session key, creating the
    /// share when the item has none.
    /// The item's share and its passphrase session key, creating the share
    /// when needed. A known share (`hint`, or this drive's own) is read
    /// with the address keys: the owner's opens the passphrase directly,
    /// a member's through the key packet the server splices in.
    pub(super) async fn share_for(
        &self,
        account: &mut Account,
        id: &str,
        hint: Option<&str>,
    ) -> Result<(String, ContentKey)> {
        let known = hint.map(str::to_owned).or_else(|| {
            (!self.share_id().is_empty() && self.is_share_root(id))
                .then(|| self.share_id().to_owned())
        });
        if let Some(share) = known {
            let response = account
                .session
                .call("GET", &format!("/drive/shares/{}", component(&share)), None)
                .await?;
            let passphrase = field(&response, "Passphrase")?;
            let session_key = account
                .addresses
                .iter()
                .find_map(|address| address.key.recover_any_session_key(passphrase).ok())
                .ok_or(Error::Message("This share’s key could not be unlocked."))?;
            return Ok((share, session_key));
        }
        self.ensure_share(account, id).await
    }

    async fn ensure_share(&self, account: &mut Account, id: &str) -> Result<(String, ContentKey)> {
        let (_, link) = self.entry(id)?;
        let parent = self.known_folder(link.parent.as_deref().ok_or(DATA)?)?;
        let node_key = link.unlock(&parent.key)?;
        if let Some(share) = self.node_share(account, id).await? {
            let response = account
                .session
                .call("GET", &format!("/drive/shares/{}", component(&share)), None)
                .await?;
            let session_key =
                node_key.recover_message_session_key(field(&response, "Passphrase")?)?;
            return Ok((share, session_key));
        }
        let address = self.signing_address(account)?;
        let material = crypto::build_standard_share_material(
            &node_key,
            &parent
                .key
                .recover_message_session_key(&link.node_passphrase)?,
            &parent.key.recover_message_session_key(&link.name)?,
            &address.key,
        )?;
        let body = json!({
            "RootLinkID": id, "AddressID": address.id, "Name": "New Share",
            "ShareKey": material.share_key_armored, "SharePassphrase": material.share_passphrase,
            "SharePassphraseSignature": material.share_passphrase_signature,
            "PassphraseKeyPacket": material.passphrase_key_packet,
            "NameKeyPacket": material.name_key_packet,
        });
        let created = account
            .session
            .call(
                "POST",
                &format!("/drive/volumes/{}/shares", component(&self.volume)),
                Some(&body),
            )
            .await?;
        Ok((
            field(&created["Share"], "ID")?.to_owned(),
            material.share_session_key,
        ))
    }

    pub(super) fn signing_address<'a>(&self, account: &'a Account) -> Result<&'a Address> {
        account
            .addresses
            .iter()
            .find(|address| address.id == self.address)
            .ok_or(Error::Message(
                "The address that owns this Drive could not be unlocked.",
            ))
    }
}

/// The password-derived part of a link body: the share passphrase's session
/// key sealed under the password, the SRP verifier, and the password
/// itself encrypted to the owner's address key.
async fn sealed(
    account: &mut Account,
    owner: &PrivateKey,
    session_key: &ContentKey,
    password: &str,
) -> Result<Value> {
    let modulus = account
        .session
        .call("GET", "/auth/v4/modulus", None)
        .await?;
    let mut salt = [0u8; 16];
    getrandom::fill(&mut salt).map_err(|_| DATA)?;
    let key_password = crypto::derive_key_passphrase(password.as_bytes(), &salt)?;
    let key_packet = session_key.encrypt_with_password(&key_password)?;
    let verifier = crypto::generate_verifier_trusting(
        password.as_bytes(),
        field(&modulus, "Modulus")?,
        crypto::DEFAULT_BIT_LENGTH,
        &account.trusted_modulus,
    )
    .map_err(|_| Error::Message("Could not verify this instance’s sign-in parameters."))?;
    Ok(json!({
        "SharePasswordSalt": BASE64.encode(salt),
        "SharePassphraseKeyPacket": BASE64.encode(key_packet),
        "Password": owner.encrypt(password.as_bytes())?,
        "UrlPasswordSalt": verifier.salt, "SRPVerifier": verifier.verifier,
        "SRPModulusID": field(&modulus, "ModulusID")?,
    }))
}

fn decrypt_password(account: &Account, stored: &str) -> Result<String> {
    let password = account
        .addresses
        .iter()
        .find_map(|address| address.key.decrypt_armored_message(stored).ok())
        .map(Zeroizing::new)
        .ok_or(Error::Message(
            "This link’s password could not be decrypted.",
        ))?;
    std::str::from_utf8(&password)
        .map(str::to_owned)
        .map_err(|_| DATA)
}

async fn share_url(account: &mut Account, share: &str) -> Result<Option<Value>> {
    let mut list = account
        .session
        .call(
            "GET",
            &format!("/drive/shares/{}/urls", component(share)),
            None,
        )
        .await?;
    array(&list, "ShareURLs")?;
    Ok(list["ShareURLs"]
        .as_array_mut()
        .and_then(|urls| (!urls.is_empty()).then(|| urls.swap_remove(0))))
}

/// The link as the page shows it. The URL fragment is the generated part of
/// the stored password, which only the owner's address keys can read; a
/// custom password set by another client stays out of the URL.
fn describe(account: &Account, url: &Value) -> Result<Value> {
    let password = Zeroizing::new(decrypt_password(account, field(url, "Password")?)?);
    let generated: String = password.chars().take(PASSWORD_LENGTH).collect();
    Ok(json!({
        "url": format!("{}#{generated}", field(url, "PublicUrl")?),
        "created": url["CreateTime"], "expires": url["ExpirationTime"],
        "customPassword": url["Flags"].as_u64() == Some(u64::from(CUSTOM_PASSWORD)),
        "editor": url["Permissions"].as_u64() == Some(u64::from(EDITOR)),
        "views": url["NumAccesses"],
    }))
}

fn generate_password() -> Result<String> {
    let mut raw = [0u8; PASSWORD_LENGTH];
    getrandom::fill(&mut raw).map_err(|_| DATA)?;
    // 256 is not a multiple of 62; reject the top bytes to keep it uniform.
    let mut password = String::with_capacity(PASSWORD_LENGTH);
    let limit = 256 - 256 % PASSWORD_CHARSET.len();
    let mut pool = raw.to_vec();
    while password.len() < PASSWORD_LENGTH {
        if pool.is_empty() {
            pool = vec![0u8; PASSWORD_LENGTH];
            getrandom::fill(&mut pool).map_err(|_| DATA)?;
        }
        let byte = pool.pop().unwrap_or_default() as usize;
        if byte < limit {
            password.push(PASSWORD_CHARSET[byte % PASSWORD_CHARSET.len()] as char);
        }
    }
    Ok(password)
}
