//! Opening someone's public link without an account. The handshake follows
//! proton-drive-rs `public_link.rs` and psh-wire::public_links: SRP with the
//! link password on `drive/urls/{token}`, then the share key unlocked with
//! the same password, then the ordinary listing and download routes under
//! `drive/unauth/`.

use base64::{Engine, engine::general_purpose::STANDARD as BASE64};
use js_sys::Function;
use serde_json::{Value, json};
use subtle::ConstantTimeEq;
use zeroize::Zeroizing;

use crate::api::{DATA, Error, Result, Session, component, field, json_request, value};
use crate::crypto::{self, PrivateKey};

use super::account::decode;
use super::drive::{Drive, Folder, Link, listed};
use super::transfer::prepare;

const NOT_FOUND: Error =
    Error::Message("This link does not exist, has expired, or its password is wrong.");

pub struct Visitor {
    session: Session,
    root: Root,
}

enum Root {
    Folder(Drive),
    File(Box<SharedFile>),
}

struct SharedFile {
    volume: String,
    key: PrivateKey,
    entry: Value,
}

impl Visitor {
    pub async fn open(token: &str, password: &str, modulus_key: Option<&str>) -> Result<Self> {
        let password = Zeroizing::new(password.to_owned());
        let base = format!("/drive/urls/{}", component(token));
        let info = json_request("GET", &format!("{base}/info"), None, None, None)
            .await
            .map_err(not_found)?;
        if info["Flags"].as_i64().unwrap_or(0) & 2 == 0 {
            return Err(Error::Message(
                "This is a legacy link, which this client cannot open.",
            ));
        }
        if info["Flags"].as_i64().unwrap_or(0) & 1 != 0 {
            return Err(Error::Message(
                "This link needs an extra password, which this page cannot ask for yet. Open it in a desktop client.",
            ));
        }
        let trusted: Vec<String> = modulus_key
            .filter(|key| !key.is_empty())
            .map(str::to_owned)
            .into_iter()
            .collect();
        let proofs = crypto::generate_proofs_trusting(
            info["Version"]
                .as_i64()
                .ok_or(DATA)?
                .try_into()
                .map_err(|_| DATA)?,
            password.as_bytes(),
            &decode(field(&info, "UrlPasswordSalt")?)?,
            field(&info, "Modulus")?,
            &decode(field(&info, "ServerEphemeral")?)?,
            crypto::DEFAULT_BIT_LENGTH,
            &trusted,
        )
        .map_err(|_| Error::Message("Could not verify this instance’s sign-in parameters."))?;
        let auth = json_request(
            "POST",
            &format!("{base}/auth"),
            Some(&json!({
                "ClientProof": BASE64.encode(proofs.client_proof),
                "ClientEphemeral": BASE64.encode(proofs.client_ephemeral),
                "SRPSession": field(&info, "SRPSession")?,
            })),
            None,
            None,
        )
        .await
        .map_err(not_found)?;
        let proof = decode(field(&auth, "ServerProof")?)?;
        if !bool::from(proof.ct_eq(&proofs.expected_server_proof)) {
            return Err(Error::Message("The instance could not prove its identity."));
        }
        let mut session = Session::anonymous(&auth)?;

        let share = &auth["Share"];
        let key_password = crypto::derive_key_passphrase(
            password.as_bytes(),
            &decode(field(share, "SharePasswordSalt")?)?,
        )?;
        let passphrase = Zeroizing::new(crypto::decrypt_armored_with_password(
            field(share, "SharePassphrase")?,
            &key_password,
        )?);
        let share_key = PrivateKey::from_armored(field(share, "ShareKey")?, &passphrase)?;
        let volume = field(share, "VolumeID")?.to_owned();
        let root_id = field(share, "LinkID")?;

        let path = format!("/drive/unauth/v2/volumes/{}/links", component(&volume));
        let mut details = session
            .call("POST", &path, Some(&json!({"LinkIDs": [root_id]})))
            .await?;
        let entry = details["Links"]
            .as_array_mut()
            .and_then(|links| links.pop())
            .ok_or(NOT_FOUND)?;
        let link: Link = value(&entry["Link"])?;
        let name = link.name(&share_key)?;
        let root = if link.kind == 1 {
            Root::Folder(Drive::public(
                volume,
                Folder::open(&entry, &share_key, name)?,
            ))
        } else {
            Root::File(Box::new(SharedFile {
                volume,
                key: share_key,
                entry,
            }))
        };
        Ok(Self { session, root })
    }

    pub async fn browse(&mut self, target: Option<&str>) -> Result<Value> {
        match &mut self.root {
            Root::Folder(drive) => drive.browse(&mut self.session, target).await,
            Root::File(file) => {
                let SharedFile { key, entry, .. } = &**file;
                let item = listed(entry, key).ok_or(DATA)?;
                Ok(json!({"title": item["name"], "items": [item], "crumbs": []}))
            }
        }
    }

    pub async fn download(
        &mut self,
        id: &str,
        write: &Function,
        progressive: bool,
    ) -> Result<String> {
        let fetched = match &self.root {
            Root::Folder(drive) => drive.prepare_download(&mut self.session, id).await?,
            Root::File(file) => {
                let SharedFile { volume, key, entry } = &**file;
                let link: Link = value(&entry["Link"])?;
                if link.id != id {
                    return Err(DATA);
                }
                let path = format!("/drive/unauth/v2/volumes/{}", component(volume));
                prepare(&mut self.session, &path, entry, &link, key).await?
            }
        };
        fetched.verify_anonymous(progressive)?;
        fetched.deliver(&mut self.session, write).await
    }
}

/// The server answers an unknown token, an expired link and a wrong
/// password alike, so the visitor learns no more than that.
fn not_found(error: Error) -> Error {
    match error {
        Error::Api {
            status: 401 | 404 | 422,
            ..
        } => NOT_FOUND,
        error => error,
    }
}
