//! File and block DTO fields follow psh-wire::files and proton-drive-rs src/dtos.rs.
//!
//! Transfers run one block per worker command. The worker script drives
//! them, so other commands run between blocks and the page stays usable
//! during long uploads and downloads.

use base64::{Engine, engine::general_purpose::STANDARD as BASE64};
use hmac::{Hmac, KeyInit, Mac};
use pgp::composed::{Deserializable, DetachedSignature, SignedPublicKey};
use serde_json::{Value, json};
use sha1::Sha1;
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

use crate::api::{self, DATA, Error, NETWORK, Result, Session, array, component, field, value};
use crate::crypto::{self, ContentKey, PrivateKey};

use super::account::{Account, decode};
use super::drive::{Drive, Folder, Link, encrypted_name, name_error};

const BLOCK_SIZE: usize = 4 * 1024 * 1024;
const FILE_INTEGRITY: Error = Error::Message("This file failed its integrity check.");

/// Who writes. A signed-in account signs with its primary address key; a
/// visitor of an editable public link has no address, so, as upstream
/// `getNodeSigningKeys` in an anonymous context, names and passphrases are
/// signed with the parent folder's key, content with the file's own key,
/// and every signature email is null.
pub(super) struct Writer<'a> {
    pub session: &'a mut Session,
    pub address: Option<&'a super::account::Address>,
}

impl Writer<'_> {
    fn blocks_path(&self) -> &'static str {
        if self.address.is_some() {
            "/drive/blocks"
        } else {
            "/drive/unauth/blocks"
        }
    }

    pub(super) fn address_id(&self) -> Value {
        self.address
            .map_or(Value::Null, |address| address.id.clone().into())
    }

    pub(super) fn email(&self) -> Value {
        self.address
            .map_or(Value::Null, |address| address.email.clone().into())
    }

    /// The key that signs, `fallback` for a visitor.
    pub(super) fn signing_key<'k>(&'k self, fallback: &'k PrivateKey) -> &'k PrivateKey {
        self.address.map_or(fallback, |address| &address.key)
    }
}

/// What the page asked to upload.
pub(super) struct UploadSpec {
    pub name: String,
    pub size: u64,
    pub mime: String,
    /// Milliseconds since the epoch, from the file.
    pub modified: Option<i64>,
    /// The folder to upload into; the current folder when unset.
    pub folder: Option<String>,
    /// An existing file in the current folder to give a new revision.
    pub replace: Option<String>,
    /// A JPEG of at most 512 pixels a side, made by the worker script.
    pub thumbnail: Option<Vec<u8>>,
}

/// A draft revision being filled block by block.
pub(super) struct Upload {
    volume: String,
    volume_path: String,
    link: String,
    revision: String,
    /// A new file is deleted on abort; a new revision of an existing file
    /// only loses the revision.
    new_file: bool,
    key: PrivateKey,
    content_key: ContentKey,
    code: Vec<u8>,
    manifest: Vec<u8>,
    sizes: Vec<usize>,
    sha1: Sha1,
    size: u64,
    written: u64,
    modified: Option<String>,
    /// For a photo: the parent's hash key and the capture time, sealed
    /// into the revision's `Photo` block (SDK `PhotosAttributesDto`).
    photo: Option<(Zeroizing<Vec<u8>>, i64)>,
}

impl Drive {
    pub async fn upload_start(&self, writer: &mut Writer<'_>, spec: UploadSpec) -> Result<Upload> {
        let (link, revision, key, content_key, new_file) = match spec.replace.as_deref() {
            Some(id) => {
                let (entry, link) = self.entry(id)?;
                if link.kind != 2 {
                    return Err(DATA);
                }
                let key = link.unlock(self.parent_key(&link)?)?;
                let packet = decode(field(&entry["File"], "ContentKeyPacket")?)?;
                let content_key = key.decrypt_content_key(&packet)?;
                let current = field(&entry["File"]["ActiveRevision"], "RevisionID")?;
                // SDK `RevisionCreationRequest`.
                let created = writer
                    .session
                    .call(
                        "POST",
                        &format!("{}/files/{}/revisions", self.path(), component(id)),
                        Some(&json!({
                            "CurrentRevisionID": current, "ClientUID": writer.session.uid,
                            "IntendedUploadSize": spec.size,
                        })),
                    )
                    .await?;
                let revision = field(&created["Revision"], "ID")?.to_owned();
                (id.to_owned(), revision, key, content_key, false)
            }
            None => {
                let parent = match spec.folder.as_deref() {
                    Some(id) => self.known_folder(id)?,
                    None => self.folder(),
                };
                let signer = writer.signing_key(&parent.key);
                let (name, hash) = encrypted_name(parent, signer, &spec.name)?;
                let node = crypto::generate_node_key()?;
                let content_key = ContentKey::generate();
                let packet = content_key.to_packet(&node.key)?;
                let mime = if spec.mime.is_empty() {
                    "application/octet-stream"
                } else {
                    &spec.mime
                };
                let body = json!({
                    "Name": name, "Hash": hash, "ParentLinkID": parent.id,
                    "NodeKey": node.locked_armored, "NodePassphrase": parent.key.encrypt(&node.passphrase)?,
                    "NodePassphraseSignature": signer.sign_detached(&node.passphrase)?,
                    "MIMEType": mime,
                    "ContentKeyPacket": BASE64.encode(&packet),
                    "ContentKeyPacketSignature": node.key.sign_detached(&content_key.export()?)?,
                    "SignatureAddress": writer.email(), "ClientUID": writer.session.uid,
                    "IntendedUploadSize": spec.size,
                });
                let created = writer
                    .session
                    .call("POST", &format!("{}/files", self.path()), Some(&body))
                    .await
                    .map_err(name_error)?;
                let link = field(&created["File"], "ID")?.to_owned();
                let revision = field(&created["File"], "RevisionID")?.to_owned();
                (link, revision, node.key, content_key, true)
            }
        };
        let photo = if self.is_photos() && spec.replace.is_none() {
            let parent = match spec.folder.as_deref() {
                Some(id) => self.known_folder(id)?,
                None => self.folder(),
            };
            let captured = spec.modified.map_or_else(
                || (js_sys::Date::now() / 1000.0) as i64,
                |millis| millis / 1000,
            );
            Some((parent.hash_key.clone(), captured))
        } else {
            None
        };
        let mut upload = Upload {
            photo,
            volume: self.volume.clone(),
            volume_path: self.path(),
            link,
            revision,
            new_file,
            key,
            content_key,
            code: Vec::new(),
            manifest: Vec::new(),
            sizes: Vec::new(),
            sha1: Sha1::new(),
            size: spec.size,
            written: 0,
            modified: spec
                .modified
                .and_then(chrono::DateTime::from_timestamp_millis)
                .map(|time| time.to_rfc3339()),
        };
        if let Err(error) = upload.prepare(writer, spec.thumbnail.as_deref()).await {
            upload.abort(writer).await;
            return Err(error);
        }
        Ok(upload)
    }

    /// The listed file's revisions, newest first (SDK `RevisionListResponse`).
    pub async fn revisions(&self, session: &mut Session, id: &str) -> Result<Value> {
        let (entry, link) = self.entry(id)?;
        if link.kind != 2 {
            return Err(DATA);
        }
        let active = entry["File"]["ActiveRevision"]["RevisionID"].as_str();
        let path = format!("{}/files/{}/revisions", self.path(), component(id));
        let list = session.call("GET", &path, None).await?;
        let mut rows: Vec<Value> = array(&list, "Revisions")?
            .iter()
            .filter(|revision| revision["State"].as_u64() != Some(0))
            .map(|revision| {
                json!({
                    "id": revision["ID"], "created": revision["CreateTime"], "size": revision["Size"],
                    "author": revision["SignatureEmail"],
                    "active": revision["ID"].as_str() == active,
                })
            })
            .collect();
        rows.sort_by_key(|row| std::cmp::Reverse(row["created"].as_i64().unwrap_or(0)));
        Ok(json!({"name": link.name(self.parent_key(&link)?)?, "revisions": rows}))
    }

    /// Restores or deletes an earlier revision of the listed file `id`.
    pub async fn change_revision(
        &self,
        session: &mut Session,
        action: &str,
        id: &str,
        revision: &str,
    ) -> Result<()> {
        self.entry(id)?;
        let path = revision_path(&self.path(), id, revision);
        match action {
            "revisionRestore" => {
                session
                    .call("POST", &format!("{path}/restore"), None)
                    .await?
            }
            "revisionDelete" => session.call("DELETE", &path, None).await?,
            _ => return Err(DATA),
        };
        Ok(())
    }

    /// Decrypted thumbnails of the listed files `ids` that have one, as
    /// `[id, bytes]` pairs. Each is checked against the hash its revision
    /// pins before it is opened.
    pub async fn thumbnails(&self, session: &mut Session, ids: &[String]) -> Result<js_sys::Array> {
        let mut wanted = Vec::new();
        for id in ids.iter().take(60) {
            let Ok((entry, link)) = self.entry(id) else {
                continue;
            };
            let Some(thumbnail) = entry["File"]["ActiveRevision"]["Thumbnails"]
                .as_array()
                .and_then(|list| list.iter().find(|item| item["Type"].as_u64() == Some(1)))
            else {
                continue;
            };
            wanted.push((entry, link, thumbnail));
        }
        let found = js_sys::Array::new();
        if wanted.is_empty() {
            return Ok(found);
        }
        let ids: Vec<_> = wanted
            .iter()
            .map(|(_, _, thumb)| &thumb["ThumbnailID"])
            .collect();
        let path = format!("/drive/volumes/{}/thumbnails", component(&self.volume));
        let grants = session
            .call("POST", &path, Some(&json!({"ThumbnailIDs": ids})))
            .await?;
        let grants = array(&grants, "Thumbnails")?;
        for (entry, link, thumbnail) in wanted {
            let Some(grant) = grants
                .iter()
                .find(|grant| grant["ThumbnailID"] == thumbnail["ThumbnailID"])
            else {
                continue;
            };
            // One unreadable thumbnail leaves its tile with an icon.
            let Ok(parent) = self.parent_key(&link) else {
                continue;
            };
            if let Ok(plain) = open_thumbnail(grant, thumbnail, entry, &link, parent).await {
                let pair = js_sys::Array::of2(
                    &link.id.as_str().into(),
                    &js_sys::Uint8Array::from(&plain[..]),
                );
                found.push(&pair);
            }
        }
        Ok(found)
    }

    pub async fn prepare_download(
        &self,
        session: &mut Session,
        id: &str,
        revision: Option<&str>,
    ) -> Result<Download> {
        let (entry, link) = self.entry(id)?;
        let parent = self.parent_key(&link)?;
        prepare(session, &self.path(), entry, &link, parent, revision).await
    }

    /// Every item below the listed `ids`, for an archive: folders first
    /// (paths ending in `/`), each file with what `prepare` needs to open
    /// it later.
    pub async fn walk(&self, session: &mut Session, ids: &[String]) -> Result<Vec<TreeEntry>> {
        let mut pending: Vec<(String, Value, Link, PrivateKey)> = Vec::new();
        for id in ids {
            let (entry, link) = self.entry(id)?;
            let parent = self.parent_key(&link)?.clone();
            pending.push((String::new(), entry.clone(), link, parent));
        }
        let mut found = Vec::new();
        while let Some((prefix, entry, link, parent)) = pending.pop() {
            api::check_cancelled()?;
            let name = link.name(&parent)?;
            if name.contains(['/', '\\']) || matches!(name.as_str(), "." | "..") {
                continue;
            }
            let path = format!("{prefix}{name}");
            if link.kind == 1 {
                let folder = Folder::open(&entry, &parent, name)?;
                let children = self.children(session, &folder.id).await?;
                for child in self.details(session, &children).await?.into_values() {
                    let child_link: Link = value(&child["Link"])?;
                    if child_link.state == Some(1) {
                        pending.push((format!("{path}/"), child, child_link, folder.key.clone()));
                    }
                }
                found.push(TreeEntry {
                    path: format!("{path}/"),
                    modified: link.modify_time,
                    file: None,
                });
            } else {
                found.push(TreeEntry {
                    path,
                    modified: link.modify_time,
                    file: Some((entry, link, parent)),
                });
            }
        }
        Ok(found)
    }

    pub fn volume_path(&self) -> String {
        self.path()
    }
}

/// An item found by [`Drive::walk`].
pub(super) struct TreeEntry {
    pub path: String,
    pub modified: i64,
    pub file: Option<(Value, Link, PrivateKey)>,
}

async fn open_thumbnail(
    grant: &Value,
    thumbnail: &Value,
    entry: &Value,
    link: &Link,
    parent: &PrivateKey,
) -> Result<bytes::Bytes> {
    let response = api::storage("GET", grant, None).await?;
    let bytes = read_bytes(response.array_buffer().map_err(|_| NETWORK)?).await?;
    if Sha256::digest(&bytes).as_slice() != decode(field(thumbnail, "Hash")?)? {
        return Err(FILE_INTEGRITY);
    }
    let key = link.unlock(parent)?;
    let packet = decode(field(&entry["File"], "ContentKeyPacket")?)?;
    Ok(key.decrypt_content_key(&packet)?.decrypt_block(&bytes)?)
}

impl Upload {
    /// Fetches the verification code and uploads the thumbnail, whose hash
    /// leads the manifest as `prepare` expects.
    async fn prepare(&mut self, writer: &mut Writer<'_>, thumbnail: Option<&[u8]>) -> Result<()> {
        let path = format!(
            "{}/links/{}/revisions/{}/verification",
            self.volume_path,
            component(&self.link),
            component(&self.revision)
        );
        let verification = writer.session.call("GET", &path, None).await?;
        self.code = decode(field(&verification, "VerificationCode")?)?;
        if self.code.len() != 32 {
            return Err(DATA);
        }
        if let Some(thumbnail) = thumbnail {
            let ciphertext = self.content_key.encrypt_block(thumbnail)?;
            let digest = Sha256::digest(&ciphertext);
            self.manifest.extend_from_slice(&digest);
            let body = json!({
                "AddressID": writer.address_id(), "VolumeID": self.volume, "LinkID": self.link,
                "RevisionID": self.revision, "BlockList": [],
                "ThumbnailList": [{"Size": ciphertext.len(), "Type": 1, "Hash": BASE64.encode(digest)}],
            });
            let path = writer.blocks_path();
            let grants = writer.session.call("POST", path, Some(&body)).await?;
            let grant = array(&grants, "ThumbnailLinks")?.first().ok_or(DATA)?;
            api::storage("POST", grant, Some(&ciphertext)).await?;
        }
        Ok(())
    }

    /// Encrypts and stores the next block of at most 4 MiB. Returns the
    /// share of the file written so far.
    pub async fn block(&mut self, writer: &mut Writer<'_>, bytes: &[u8]) -> Result<f64> {
        if bytes.len() > BLOCK_SIZE || self.written + bytes.len() as u64 > self.size {
            return Err(DATA);
        }
        self.sha1.update(bytes);
        self.sizes.push(bytes.len());
        let ciphertext = self.content_key.encrypt_block(bytes)?;
        let digest = Sha256::digest(&ciphertext);
        self.manifest.extend_from_slice(&digest);
        let signature = self.key.encrypt(
            writer
                .signing_key(&self.key)
                .sign_detached(bytes)?
                .as_bytes(),
        )?;
        let token: Vec<_> = self
            .code
            .iter()
            .enumerate()
            .map(|(index, byte)| byte ^ ciphertext.get(index).copied().unwrap_or(0))
            .collect();
        let body = json!({
            "AddressID": writer.address_id(), "VolumeID": self.volume, "LinkID": self.link, "RevisionID": self.revision,
            "BlockList": [{"Index": self.sizes.len(), "Size": ciphertext.len(), "Hash": BASE64.encode(digest),
                "EncSignature": signature, "Verifier": {"Token": BASE64.encode(token)}}],
        });
        let path = writer.blocks_path();
        let grants = writer.session.call("POST", path, Some(&body)).await?;
        let grant = array(&grants, "UploadLinks")?.first().ok_or(DATA)?;
        api::storage("POST", grant, Some(&ciphertext)).await?;
        self.written += bytes.len() as u64;
        Ok(self.written as f64 / self.size.max(1) as f64)
    }

    /// Seals the revision. A lost response can mean the seal succeeded, so
    /// the draft is left alone once the commit has been attempted.
    pub async fn finish(self, writer: &mut Writer<'_>) -> Result<()> {
        if self.written != self.size {
            return Err(DATA);
        }
        let signer = writer.signing_key(&self.key);
        let attrs = json!({"Common": {
            "Size": self.size, "BlockSizes": self.sizes, "ModificationTime": self.modified,
            "Digests": {"SHA1": hex::encode(self.sha1.clone().finalize())},
        }});
        let xattr = self
            .key
            .encrypt_and_sign(signer, attrs.to_string().as_bytes(), false, true)?;
        let sha1 = hex::encode(self.sha1.clone().finalize());
        let mut seal = json!({
            "ManifestSignature": signer.sign_detached(&self.manifest)?,
            "SignatureAddress": writer.email(), "XAttr": xattr,
        });
        if let Some((hash_key, captured)) = &self.photo {
            let mut mac = Hmac::<Sha256>::new_from_slice(hash_key).map_err(|_| DATA)?;
            mac.update(sha1.as_bytes());
            seal["Photo"] = json!({
                "CaptureTime": captured, "Tags": [],
                "ContentHash": hex::encode(mac.finalize().into_bytes()),
            });
        }
        let path = revision_path(&self.volume_path, &self.link, &self.revision);
        writer.session.call("PUT", &path, Some(&seal)).await?;
        Ok(())
    }

    /// Removes the draft after a failure or a cancel.
    pub async fn abort(self, writer: &mut Writer<'_>) {
        let _ = if self.new_file {
            writer
                .session
                .call(
                    "POST",
                    &format!("{}/delete_multiple", self.volume_path),
                    Some(&json!({"LinkIDs": [self.link]})),
                )
                .await
        } else {
            let path = revision_path(&self.volume_path, &self.link, &self.revision);
            writer.session.call("DELETE", &path, None).await
        };
    }
}

fn revision_path(volume_path: &str, id: &str, rev: &str) -> String {
    format!(
        "{volume_path}/files/{}/revisions/{}",
        component(id),
        component(rev)
    )
}

/// Revision metadata pinned before any plaintext reaches a sink.
pub(super) struct Download {
    pub name: String,
    key: PrivateKey,
    revision: Value,
    manifest: Vec<u8>,
    blocks: Vec<Value>,
    path: String,
    content_key: ContentKey,
}

impl Download {
    /// Check the manifest signature with the signer's address keys: the
    /// account's own, or another user's from `core/v4/keys/all`.
    pub async fn verify(&self, account: &mut Account) -> Result<()> {
        verify_manifest(account, &self.key, &self.revision, &self.manifest).await
    }

    /// Check what a visitor can. A public link visitor cannot look up the
    /// owner's address keys, so only a manifest signed by the node key
    /// (an anonymous upload) is checked; the SDK's public link client skips
    /// this check the same way. Payload hashes are checked per block.
    pub fn verify_anonymous(&self, progressive: bool) -> Result<()> {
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
        } else if progressive {
            return Err(Error::Message(
                "Full download required for this public signer.",
            ));
        }
        Ok(())
    }

    pub fn size(&self) -> u64 {
        self.revision["Size"].as_u64().unwrap_or(0)
    }

    /// The plaintext size the uploader recorded in the revision's
    /// extended attributes, if any. A claim, not a checked fact: readers
    /// compare it with the decrypted blocks. `size` is the stored,
    /// encrypted size.
    pub fn plain_size(&self) -> Option<u64> {
        let xattr = self.revision["XAttr"].as_str()?;
        let attributes: Value =
            serde_json::from_slice(&self.key.decrypt_armored_message(xattr).ok()?).ok()?;
        attributes["Common"]["Size"].as_u64()
    }

    pub fn blocks(&self) -> usize {
        self.blocks.len()
    }

    /// Fetches block `position` (from 0), checks it against its pinned hash
    /// and decrypts it.
    pub async fn block(&self, session: &mut Session, position: usize) -> Result<bytes::Bytes> {
        let block = self.blocks.get(position).ok_or(DATA)?;
        let index = block["Index"].as_u64().ok_or(DATA)?;
        let response = match api::storage("GET", block, None).await {
            Err(error) if error.status(404) => {
                // The grant expired; ask for a fresh one for the same block.
                let url = format!("{}?FromBlockIndex={index}&PageSize=1", self.path);
                let fresh = session.call("GET", &url, None).await?;
                let grant = array(&fresh["Revision"], "Blocks")?.first().ok_or(DATA)?;
                if grant["Hash"] != block["Hash"] || grant["Index"] != block["Index"] {
                    return Err(FILE_INTEGRITY);
                }
                api::storage("GET", grant, None).await?
            }
            result => result?,
        };
        let bytes = read_bytes(response.array_buffer().map_err(|_| NETWORK)?).await?;
        if Sha256::digest(&bytes).as_slice() != decode(field(block, "Hash")?)? {
            return Err(FILE_INTEGRITY);
        }
        Ok(self.content_key.decrypt_block(&bytes)?)
    }
}

pub(super) async fn prepare(
    session: &mut Session,
    volume_path: &str,
    entry: &Value,
    link: &Link,
    parent: &PrivateKey,
    revision: Option<&str>,
) -> Result<Download> {
    let id = &link.id;
    let file = &entry["File"];
    let revision = match revision {
        Some(revision) => revision,
        None => field(&file["ActiveRevision"], "RevisionID")?,
    };
    let key = link.unlock(parent)?;
    let name = link.name(parent)?;
    let packet = decode(field(file, "ContentKeyPacket")?)?;
    let content_key = key.decrypt_content_key(&packet)?;
    let path = revision_path(volume_path, id, revision);
    let mut index = 1u64;
    let mut manifest = Vec::new();
    let mut grants = Vec::new();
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
                "Size": revision["Size"], "XAttr": revision["XAttr"],
            });
            revision["Size"].as_u64().ok_or(DATA)?;
        }

        let blocks = array(revision, "Blocks")?;
        for block in blocks {
            if block["Index"].as_u64() != Some(index) {
                return Err(FILE_INTEGRITY);
            }
            let hash = decode(field(block, "Hash")?)?;
            if hash.len() != 32 {
                return Err(FILE_INTEGRITY);
            }
            manifest.extend_from_slice(&hash);
            grants.push(block.clone());
            index += 1;
        }
        if blocks.len() < PAGE {
            break;
        }
    }
    Ok(Download {
        name,
        key,
        revision: revision_metadata,
        manifest,
        blocks: grants,
        path,
        content_key,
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

async fn read_bytes(buffer: js_sys::Promise) -> Result<Vec<u8>> {
    let buffer = wasm_bindgen_futures::JsFuture::from(buffer)
        .await
        .map_err(|_| NETWORK)?;
    Ok(js_sys::Uint8Array::new(&buffer).to_vec())
}
