//! File and block DTO fields follow psh-wire::files and proton-drive-rs src/dtos.rs.

use base64::{Engine, engine::general_purpose::STANDARD as BASE64};
use js_sys::{Function, Object, Promise, Uint8Array};
use pgp::composed::{Deserializable, DetachedSignature, SignedPublicKey};
use serde_json::{Value, json};
use sha1::Sha1;
use sha2::{Digest, Sha256};
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;
use web_sys::File;
use zeroize::Zeroizing;

use crate::api::{self, DATA, Error, NETWORK, Result, Session, array, component, field};
use crate::crypto::{self, ContentKey, PrivateKey};

use super::account::{Account, decode};
use super::drive::{Drive, Link, encrypted_name, name_error};

const BLOCK_SIZE: u64 = 4 * 1024 * 1024;
const FILE_INTEGRITY: Error = Error::Message("This file failed its integrity check.");

struct Draft<'a> {
    id: &'a str,
    revision: &'a str,
    key: PrivateKey,
    content_key: ContentKey,
}

impl Drive {
    pub async fn upload(&self, account: &mut Account, file: &File) -> Result<()> {
        let parent = self.folder();
        let signer = account.primary();
        let (name, hash) = encrypted_name(parent, &signer.key, &file.name())?;
        let node = crypto::generate_node_key()?;
        let content_key = ContentKey::generate();
        let packet = content_key.to_packet(&node.key)?;
        let mime = file.type_();
        let body = json!({
            "Name": name, "Hash": hash, "ParentLinkID": parent.id,
            "NodeKey": node.locked_armored, "NodePassphrase": parent.key.encrypt(&node.passphrase)?,
            "NodePassphraseSignature": signer.key.sign_detached(&node.passphrase)?,
            "MIMEType": if mime.is_empty() { "application/octet-stream" } else { &mime },
            "ContentKeyPacket": BASE64.encode(&packet),
            "ContentKeyPacketSignature": node.key.sign_detached(&content_key.export()?)?,
            "SignatureAddress": signer.email, "ClientUID": account.session.uid,
            "IntendedUploadSize": file.size() as u64,
        });
        let created = account
            .session
            .call("POST", &format!("{}/files", self.path()), Some(&body))
            .await
            .map_err(name_error)?;
        let draft = Draft {
            id: field(&created["File"], "ID")?,
            revision: field(&created["File"], "RevisionID")?,
            key: node.key,
            content_key,
        };
        let seal = match self.write_blocks(account, file, &draft).await {
            Ok(seal) => seal,
            Err(error) => {
                let _ = account
                    .session
                    .call(
                        "POST",
                        &format!("{}/delete_multiple", self.path()),
                        Some(&json!({"LinkIDs": [draft.id]})),
                    )
                    .await;
                return Err(error);
            }
        };
        // A lost response can mean the seal succeeded. Leave the draft alone
        // once the commit has been attempted.
        let path = self.revision_path(draft.id, draft.revision);
        account.session.call("PUT", &path, Some(&seal)).await?;
        Ok(())
    }

    async fn write_blocks(
        &self,
        account: &mut Account,
        file: &File,
        draft: &Draft<'_>,
    ) -> Result<Value> {
        let path = format!(
            "{}/links/{}/revisions/{}/verification",
            self.path(),
            component(draft.id),
            component(draft.revision)
        );
        let verification = account.session.call("GET", &path, None).await?;
        let code = decode(field(&verification, "VerificationCode")?)?;
        if code.len() != 32 {
            return Err(DATA);
        }

        let signer = account.primary();
        let email = signer.email.clone();
        let address = signer.id.clone();
        let signing_key = signer.key.clone();
        let mut manifest = Vec::new();
        let mut sizes = Vec::new();
        let mut sha1 = Sha1::new();
        let size = file.size() as u64;
        for start in (0..size).step_by(BLOCK_SIZE as usize) {
            let end = (start + BLOCK_SIZE).min(size);
            let block = file
                .slice_with_f64_and_f64(start as f64, end as f64)
                .map_err(|_| DATA)?;
            let bytes = Zeroizing::new(read_bytes(block.array_buffer()).await?);
            sha1.update(&bytes);
            sizes.push(bytes.len());
            let ciphertext = draft.content_key.encrypt_block(&bytes)?;
            let digest = Sha256::digest(&ciphertext);
            manifest.extend_from_slice(&digest);
            let signature = draft
                .key
                .encrypt(signing_key.sign_detached(&bytes)?.as_bytes())?;
            let token: Vec<_> = code
                .iter()
                .enumerate()
                .map(|(index, byte)| byte ^ ciphertext.get(index).copied().unwrap_or(0))
                .collect();
            let index = sizes.len();
            let body = json!({
                "AddressID": address, "VolumeID": self.volume, "LinkID": draft.id, "RevisionID": draft.revision,
                "BlockList": [{"Index": index, "Size": ciphertext.len(), "Hash": BASE64.encode(digest),
                    "EncSignature": signature, "Verifier": {"Token": BASE64.encode(token)}}],
            });
            let grants = account
                .session
                .call("POST", "/drive/blocks", Some(&body))
                .await?;
            let grant = array(&grants, "UploadLinks")?.first().ok_or(DATA)?;
            api::storage("POST", grant, Some(&ciphertext)).await?;
            progress(end, size)?;
        }
        let modified = chrono::DateTime::from_timestamp_millis(file.last_modified() as i64)
            .map(|time| time.to_rfc3339());
        let attrs = json!({"Common": {
            "Size": size, "BlockSizes": sizes, "ModificationTime": modified,
            "Digests": {"SHA1": hex::encode(sha1.finalize())},
        }});
        let xattr =
            draft
                .key
                .encrypt_and_sign(&signing_key, attrs.to_string().as_bytes(), false, true)?;
        Ok(json!({
            "ManifestSignature": signing_key.sign_detached(&manifest)?, "SignatureAddress": email, "XAttr": xattr,
        }))
    }

    /// Download the active revision of `id` from the current listing; see
    /// [`fetch`]. The caller checks the manifest signature.
    pub async fn download(
        &self,
        session: &mut Session,
        id: &str,
        write: &Function,
    ) -> Result<Fetched> {
        let (entry, link) = self.entry(id)?;
        fetch(
            session,
            &self.path(),
            entry,
            &link,
            &self.folder().key,
            write,
        )
        .await
    }

    fn revision_path(&self, id: &str, rev: &str) -> String {
        revision_path(&self.path(), id, rev)
    }
}

fn revision_path(volume_path: &str, id: &str, rev: &str) -> String {
    format!(
        "{volume_path}/files/{}/revisions/{}",
        component(id),
        component(rev)
    )
}

/// A downloaded file whose blocks all matched their hashes, before its
/// manifest signature is checked.
pub(super) struct Fetched {
    pub name: String,
    key: PrivateKey,
    revision: Value,
    manifest: Vec<u8>,
}

impl Fetched {
    /// Check the manifest signature with the signer's address keys: the
    /// account's own, or another user's from `core/v4/keys/all`.
    pub async fn verify(self, account: &mut Account) -> Result<String> {
        verify_manifest(account, &self.key, &self.revision, &self.manifest).await?;
        Ok(self.name)
    }

    /// Check what a visitor can. A public link visitor cannot look up the
    /// owner's address keys, so only a manifest signed by the node key
    /// (an anonymous upload) is checked; the SDK's public link client skips
    /// this check the same way. Block hashes were checked either way.
    pub fn verify_anonymous(self) -> Result<String> {
        if self.revision["SignatureEmail"]
            .as_str()
            .unwrap_or_default()
            .is_empty()
        {
            self.key
                .verify_detached_signature(
                    field(&self.revision, "ManifestSignature")?,
                    &self.manifest,
                )
                .map_err(|_| FILE_INTEGRITY)?;
        }
        Ok(self.name)
    }
}

/// Download the active revision of a file, handing each verified,
/// decrypted block to `write` (a JS function taking a `Uint8Array`,
/// optionally returning a promise). The manifest signature is checked only
/// afterwards, so on any error the caller must discard what `write` got.
pub(super) async fn fetch(
    session: &mut Session,
    volume_path: &str,
    entry: &Value,
    link: &Link,
    parent: &PrivateKey,
    write: &Function,
) -> Result<Fetched> {
    let id = &link.id;
    let file = &entry["File"];
    let revision = field(&file["ActiveRevision"], "RevisionID")?;
    let key = link.unlock(parent)?;
    let name = link.name(parent)?;
    let packet = decode(field(file, "ContentKeyPacket")?)?;
    let content_key = key.decrypt_content_key(&packet)?;
    let path = revision_path(volume_path, id, revision);
    let mut index = 1u64;
    let mut manifest = Vec::new();
    let mut total = 0u64;
    let mut revision_metadata = Value::Null;
    const PAGE: usize = 50;
    loop {
        let url = format!("{path}?FromBlockIndex={index}&PageSize={PAGE}");
        let response = session.call("GET", &url, None).await?;
        let revision = &response["Revision"];
        if index == 1 {
            let mut thumbs = array(revision, "Thumbnails")?.iter().collect::<Vec<_>>();
            thumbs.sort_by_key(|thumb| thumb["Type"].as_u64().unwrap_or(0));
            for thumbnail in thumbs {
                let hash = decode(field(thumbnail, "Hash")?)?;
                if hash.len() != 32 {
                    return Err(FILE_INTEGRITY);
                }
                manifest.extend_from_slice(&hash);
            }
            revision_metadata = json!({
                "ManifestSignature": revision["ManifestSignature"], "SignatureEmail": revision["SignatureEmail"],
                "Size": revision["Size"],
            });
            revision["Size"].as_u64().ok_or(DATA)?;
        }

        let blocks = array(revision, "Blocks")?;
        for block in blocks {
            if block["Index"].as_u64() != Some(index) {
                return Err(FILE_INTEGRITY);
            }
            let response = match api::storage("GET", block, None).await {
                Err(error) if error.status(404) => {
                    let url = format!("{path}?FromBlockIndex={index}&PageSize=1");
                    let fresh = session.call("GET", &url, None).await?;
                    let grant = array(&fresh["Revision"], "Blocks")?.first().ok_or(DATA)?;
                    api::storage("GET", grant, None).await?
                }
                result => result?,
            };
            let bytes = read_bytes(response.array_buffer().map_err(|_| NETWORK)?).await?;
            let digest = Sha256::digest(&bytes);
            if digest.as_slice() != decode(field(block, "Hash")?)? {
                return Err(FILE_INTEGRITY);
            }
            let plaintext = content_key.decrypt_block(&bytes)?;
            total += plaintext.len() as u64;
            deliver(write, &plaintext).await?;
            manifest.extend_from_slice(&digest);
            progress(total, revision_metadata["Size"].as_u64().unwrap_or(total))?;
            index += 1;
        }
        if blocks.len() < PAGE {
            break;
        }
    }
    Ok(Fetched {
        name,
        key,
        revision: revision_metadata,
        manifest,
    })
}

async fn verify_manifest(
    account: &mut Account,
    node: &PrivateKey,
    revision: &Value,
    manifest: &[u8],
) -> Result<()> {
    let signature = field(revision, "ManifestSignature")?;
    let email = revision["SignatureEmail"].as_str().unwrap_or_default();
    if email.is_empty() {
        return node
            .verify_detached_signature(signature, manifest)
            .map_err(|_| FILE_INTEGRITY);
    }
    if account.addresses.iter().any(|address| {
        address.email.eq_ignore_ascii_case(email)
            && address
                .key
                .verify_detached_signature(signature, manifest)
                .is_ok()
    }) {
        return Ok(());
    }
    let path = format!("/core/v4/keys/all?Email={}", component(email));
    let lookup = account.session.call("GET", &path, None).await?;
    let (signature, _) = DetachedSignature::from_string(signature).map_err(|_| FILE_INTEGRITY)?;
    for item in array(&lookup["Address"], "Keys")? {
        if let Ok((key, _)) = SignedPublicKey::from_string(field(item, "PublicKey")?)
            && signature.verify(&key, manifest).is_ok()
        {
            return Ok(());
        }
    }
    Err(FILE_INTEGRITY)
}

const SAVE_FAILED: Error =
    Error::Message("The download could not be saved. Check free disk space and try again.");

/// Hand one block to the page's sink and wait until it took it, so at most
/// one block is buffered at a time.
async fn deliver(write: &Function, plaintext: &[u8]) -> Result<()> {
    let chunk = Uint8Array::from(plaintext);
    let returned = write
        .call1(&JsValue::NULL, &chunk)
        .map_err(|_| SAVE_FAILED)?;
    if let Ok(promise) = returned.dyn_into::<Promise>() {
        JsFuture::from(promise).await.map_err(|_| SAVE_FAILED)?;
    }
    Ok(())
}

async fn read_bytes(buffer: js_sys::Promise) -> Result<Vec<u8>> {
    let buffer = JsFuture::from(buffer).await.map_err(|_| NETWORK)?;
    Ok(Uint8Array::new(&buffer).to_vec())
}

fn progress(bytes: u64, total: u64) -> Result<()> {
    let progress = Object::new();
    let fraction = (bytes as f64 / total.max(1) as f64).min(1.0);
    js_sys::Reflect::set(&progress, &"progress".into(), &JsValue::from_f64(fraction))
        .map_err(|_| DATA)?;
    api::worker().post_message(&progress).map_err(|_| DATA)
}
