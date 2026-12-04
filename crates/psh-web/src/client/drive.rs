use std::collections::{HashMap, HashSet};

use hmac::{Hmac, Mac};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::Sha256;
use zeroize::Zeroizing;

use crate::api::{DATA, Error, Result, Session, array, component, field, value};
use crate::crypto::{self, PrivateKey};

use super::account::Account;

// The personal volume and link shapes follow psh-wire::drive and upstream
// PrimaryRootShareResponseDto / LoadLinkDetailsResponseDto.
#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
pub(super) struct Link {
    #[serde(rename = "LinkID")]
    pub id: String,
    #[serde(rename = "ParentLinkID")]
    pub parent: Option<String>,
    #[serde(rename = "Type")]
    pub kind: u8,
    pub name: String,
    name_hash: Option<String>,
    node_key: String,
    pub node_passphrase: String,
    pub modify_time: i64,
    /// `1` active, `2` trashed; upstream `LinkState`.
    pub state: Option<u8>,
}

pub(super) struct Folder {
    pub id: String,
    pub name: String,
    pub key: PrivateKey,
    pub hash_key: Zeroizing<Vec<u8>>,
}

impl Folder {
    pub fn open(details: &Value, parent: &PrivateKey, name: String) -> Result<Self> {
        let link: Link = value(&details["Link"])?;
        let key = link.unlock(parent)?;
        let hash_key =
            Zeroizing::new(key.decrypt_armored_message(field(&details["Folder"], "NodeHashKey")?)?);
        Ok(Self {
            id: link.id,
            name,
            key,
            hash_key,
        })
    }
}

impl Link {
    pub fn unlock(&self, parent: &PrivateKey) -> Result<PrivateKey> {
        let passphrase = Zeroizing::new(parent.decrypt_armored_message(&self.node_passphrase)?);
        Ok(PrivateKey::from_armored(&self.node_key, &passphrase)?)
    }

    pub fn name(&self, parent: &PrivateKey) -> Result<String> {
        String::from_utf8(parent.decrypt_armored_message(&self.name)?)
            .map_err(|_| Error::Message("A file name could not be decoded."))
    }

    pub fn item(&self, name: Option<String>) -> Value {
        json!({
            "id": self.id, "name": name, "folder": self.kind == 1, "modified": self.modify_time,
        })
    }
}

/// A listing row, marked when the item has a public link.
pub(super) fn listed(entry: &Value, key: &PrivateKey) -> Option<Value> {
    let link: Link = value(&entry["Link"]).ok()?;
    let mut item = link.item(link.name(key).ok());
    item["link"] = entry["Sharing"]["ShareURLID"].is_string().into();
    Some(item)
}

const STALE: Error = Error::Message("This item has moved or was removed. Search again.");

pub struct Drive {
    /// `/drive` for an account, `/drive/unauth` for a public link visitor.
    prefix: &'static str,
    pub volume: String,
    share: String,
    /// The address the My Files share belongs to; it signs shares made here.
    pub address: String,
    folders: Vec<Folder>,
    entries: HashMap<String, Value>,
}

impl Drive {
    pub async fn open(account: &mut Account) -> Result<Self> {
        const ROOT: &str = "/drive/v2/shares/my-files";
        let data = match account.session.call("GET", ROOT, None).await {
            Err(error) if error.code(2501) => {
                let address = account.primary();
                let material = crypto::build_volume_creation_material(&address.key, "root")?;
                let body = json!({
                    "AddressID": address.id, "AddressKeyID": address.key_id,
                    "ShareKey": material.share_key_armored, "SharePassphrase": material.share_passphrase,
                    "SharePassphraseSignature": material.share_passphrase_signature,
                    "FolderName": material.folder_name, "FolderKey": material.folder_key_armored,
                    "FolderPassphrase": material.folder_passphrase, "FolderHashKey": material.folder_hash_key,
                    "FolderPassphraseSignature": material.folder_passphrase_signature,
                });
                let creation = account
                    .session
                    .call("POST", "/drive/volumes", Some(&body))
                    .await;
                // Another tab or native client may have created the root.
                match account.session.call("GET", ROOT, None).await {
                    Ok(root) => root,
                    Err(error) => return Err(creation.err().unwrap_or(error)),
                }
            }
            result => result?,
        };
        let share = &data["Share"];
        let share_address = field(share, "AddressID")?;
        let passphrase_ciphertext = field(share, "Passphrase")?;
        let signature = field(share, "PassphraseSignature")?;
        let share_key = account
            .addresses
            .iter()
            .filter(|address| address.id == share_address)
            .find_map(|address| {
                let passphrase = Zeroizing::new(
                    address
                        .key
                        .decrypt_armored_message(passphrase_ciphertext)
                        .ok()?,
                );
                address
                    .key
                    .verify_detached_signature(signature, &passphrase)
                    .ok()?;
                PrivateKey::from_armored(share["Key"].as_str()?, &passphrase).ok()
            })
            .ok_or(Error::Message(
                "The personal Drive key could not be unlocked.",
            ))?;
        let root = Folder::open(&data["Link"], &share_key, "My files".into())?;
        Ok(Self {
            prefix: "/drive",
            volume: field(&data["Volume"], "VolumeID")?.into(),
            share: field(share, "ShareID")?.into(),
            address: share_address.into(),
            folders: vec![root],
            entries: HashMap::new(),
        })
    }

    /// A public link's shared folder, read through the visitor routes.
    pub(super) fn public(volume: String, root: Folder) -> Self {
        Self {
            prefix: "/drive/unauth",
            volume,
            share: String::new(),
            address: String::new(),
            folders: vec![root],
            entries: HashMap::new(),
        }
    }

    pub(super) fn path(&self) -> String {
        format!("{}/v2/volumes/{}", self.prefix, component(&self.volume))
    }

    pub(super) fn folder(&self) -> &Folder {
        self.folders.last().expect("Drive always has a root folder")
    }

    pub(super) fn entry(&self, id: &str) -> Result<(&Value, Link)> {
        let entry = self.entries.get(id).ok_or(Error::Message(
            "This item is no longer in the list. Refresh and try again.",
        ))?;
        Ok((entry, value(&entry["Link"])?))
    }

    pub async fn browse(&mut self, session: &mut Session, target: Option<&str>) -> Result<Value> {
        let mut next = None;
        let mut depth = self.folders.len();
        if let Some(id) = target {
            if let Some(index) = self.folders.iter().position(|folder| folder.id == id) {
                depth = index + 1;
            } else {
                let (entry, link) = self.entry(id)?;
                let parent = self.folder();
                if link.kind != 1 || link.parent.as_deref() != Some(&parent.id) {
                    return Err(DATA);
                }
                next = Some(Folder::open(entry, &parent.key, link.name(&parent.key)?)?);
            }
        }
        let folder = next.as_ref().unwrap_or(&self.folders[depth - 1]);
        let ids = self.children(session, &folder.id).await?;
        let entries = self.details(session, &ids).await?;
        let items: Vec<_> = entries
            .values()
            .filter_map(|entry| listed(entry, &folder.key))
            .collect();

        self.entries = entries;
        self.folders.truncate(depth);
        self.folders.extend(next);
        let crumbs = self
            .folders
            .iter()
            .map(|folder| json!({"id":folder.id, "name": folder.name}))
            .collect::<Vec<_>>();
        let current = self.folder();
        Ok(json!({"id": current.id, "title": current.name, "items": items, "crumbs": crumbs}))
    }

    /// Opens the folder chain `ids`, which starts below the root, and lists
    /// its last folder. Search results use it to show where an item is.
    pub async fn reveal(&mut self, session: &mut Session, ids: &[String]) -> Result<Value> {
        let entries = self.details(session, ids).await?;
        let mut chain: Vec<Folder> = Vec::with_capacity(ids.len());
        for id in ids {
            let parent = chain.last().unwrap_or(&self.folders[0]);
            let entry = entries.get(id).ok_or(STALE)?;
            let link: Link = value(&entry["Link"])?;
            if link.kind != 1 || link.state != Some(1) || link.parent.as_deref() != Some(&parent.id)
            {
                return Err(STALE);
            }
            let name = link.name(&parent.key)?;
            chain.push(Folder::open(entry, &parent.key, name)?);
        }
        self.folders.truncate(1);
        self.folders.extend(chain);
        self.browse(session, None).await
    }

    pub(super) fn root(&self) -> &Folder {
        &self.folders[0]
    }

    /// Every child link ID of `folder`, across pages.
    pub(super) async fn children(
        &self,
        session: &mut Session,
        folder: &str,
    ) -> Result<Vec<String>> {
        let base = format!("{}/folders/{}/children", self.path(), component(folder));
        let mut path = base.clone();
        let mut ids = Vec::new();
        let mut anchors = HashSet::new();
        loop {
            let page = session.call("GET", &path, None).await?;
            ids.extend(value::<Vec<String>>(&page["LinkIDs"])?);
            if page["More"].as_bool() != Some(true) {
                return Ok(ids);
            }
            let anchor = field(&page, "AnchorID")?;
            if !anchors.insert(anchor.to_owned()) {
                return Err(DATA);
            }
            path = format!("{base}?AnchorID={}", component(anchor));
        }
    }

    pub(super) async fn details(
        &self,
        session: &mut Session,
        ids: &[String],
    ) -> Result<HashMap<String, Value>> {
        let mut entries = HashMap::new();
        let path = format!("{}/links", self.path());
        for batch in ids.chunks(50) {
            let mut list = session
                .call("POST", &path, Some(&json!({"LinkIDs": batch})))
                .await?;
            for entry in list["Links"].take().as_array_mut().ok_or(DATA)?.drain(..) {
                entries.insert(field(&entry["Link"], "LinkID")?.to_owned(), entry);
            }
        }
        Ok(entries)
    }

    pub async fn mkdir(&self, account: &mut Account, name: &str) -> Result<()> {
        let parent = self.folder();
        let signer = account.primary();
        let (name, hash) = encrypted_name(parent, &signer.key, name)?;
        let node = crypto::generate_node_key()?;
        let body = json!({
            "Name": name, "Hash": hash, "ParentLinkID": parent.id,
            "NodeKey": node.locked_armored, "NodeHashKey": crypto::generate_node_hash_key(&node.key)?,
            "NodePassphrase": parent.key.encrypt(&node.passphrase)?,
            "NodePassphraseSignature": signer.key.sign_detached(&node.passphrase)?,
            "SignatureEmail": signer.email,
        });
        account
            .session
            .call("POST", &format!("{}/folders", self.path()), Some(&body))
            .await
            .map_err(name_error)?;
        Ok(())
    }

    pub async fn rename(&self, account: &mut Account, id: &str, name: &str) -> Result<()> {
        let (_, link) = self.entry(id)?;
        let parent = self.folder();
        if link.parent.as_deref() != Some(&parent.id) {
            return Err(DATA);
        }
        let signer = account.primary();
        let hash = name_hash(parent, name)?;
        let name = parent
            .key
            .recover_message_session_key(&link.name)?
            .encrypt_and_sign_text_to(&parent.key, &signer.key, name.as_bytes())?;
        let body = json!({
            "Name": name, "Hash": hash, "OriginalHash": link.name_hash, "NameSignatureEmail": signer.email,
        });
        let path = format!("{}/links/{}/rename", self.path(), component(id));
        account
            .session
            .call("PUT", &path, Some(&body))
            .await
            .map_err(name_error)?;
        Ok(())
    }

    /// Same-volume move and copy follow proton-drive-rs client::build_move_parts.
    pub async fn relocate(&self, account: &mut Account, action: &str, data: &Value) -> Result<()> {
        let id = field(data, "id")?;
        let chain: Vec<String> = value(&data["parents"])?;
        if chain.first() != Some(&self.root().id) {
            return Err(STALE);
        }
        if self.folders.iter().any(|folder| folder.id == id) {
            return Err(Error::Message("Choose a destination outside this folder."));
        }
        let mut ids = chain[1..].to_vec();
        ids.push(id.into());
        let entries = self.details(&mut account.session, &ids).await?;
        let mut source = None;
        for folder_id in &chain[1..] {
            let parent = source.as_ref().unwrap_or(self.root());
            let entry = entries.get(folder_id).ok_or(STALE)?;
            let link: Link = value(&entry["Link"])?;
            if link.parent.as_ref() != Some(&parent.id) || link.state != Some(1) {
                return Err(STALE);
            }
            source = Some(Folder::open(entry, &parent.key, String::new())?);
        }
        let parent = source.as_ref().unwrap_or(self.root());
        let raw = &entries.get(id).ok_or(STALE)?["Link"];
        let link: Link = value(raw)?;
        if link.parent.as_ref() != Some(&parent.id) || link.state != Some(1) {
            return Err(STALE);
        }
        let current_name = link.name(&parent.key)?;
        if current_name != field(data, "originalName")? {
            return Err(STALE);
        }
        let destination = self.folder();
        let name = field(data, "name")?;
        let hash = name_hash(destination, name)?;
        let signer = account.primary();
        let encrypted = parent
            .key
            .recover_message_session_key(&link.name)?
            .encrypt_and_sign_text_to(&destination.key, &signer.key, name.as_bytes())?;
        let mut body = json!({"Name": encrypted, "Hash":hash, "NameSignatureEmail":signer.email,
            "NodePassphrase":parent.key.rewrap_message_to(&link.node_passphrase,&destination.key)?});
        if raw["SignatureEmail"]
            .as_str()
            .unwrap_or_default()
            .is_empty()
        {
            let plain = Zeroizing::new(parent.key.decrypt_armored_message(&link.node_passphrase)?);
            body["NodePassphraseSignature"] = signer.key.sign_detached(&plain)?.into();
            body["SignatureEmail"] = signer.email.clone().into();
        }
        let (method, path) = if action == "move" {
            body["ParentLinkID"] = destination.id.clone().into();
            body["OriginalHash"] = match link.name_hash {
                Some(hash) => hash,
                None => name_hash(parent, &current_name)?,
            }
            .into();
            (
                "PUT",
                format!("{}/links/{}/move", self.path(), component(id)),
            )
        } else {
            body["TargetVolumeID"] = self.volume.clone().into();
            body["TargetParentLinkID"] = destination.id.clone().into();
            (
                "POST",
                format!(
                    "/drive/volumes/{}/links/{}/copy",
                    component(&self.volume),
                    component(id)
                ),
            )
        };
        account
            .session
            .call(method, &path, Some(&body))
            .await
            .map_err(name_error)?;
        Ok(())
    }

    pub async fn trash(&mut self, account: &mut Account) -> Result<Value> {
        const PAGE: usize = 100;
        let mut ids = Vec::new();
        let mut page = 0;
        loop {
            let path = format!(
                "/drive/volumes/{}/trash?PageSize={PAGE}&Page={page}",
                component(&self.volume)
            );
            let list = account.session.call("GET", &path, None).await?;
            let mut total = 0;
            for group in array(&list, "Trash")? {
                let links: Vec<String> = value(&group["LinkIDs"])?;
                total += links.len();
                if group["ShareID"].as_str() == Some(&self.share) {
                    ids.extend(links);
                }
            }
            if total < PAGE {
                break;
            }
            page += 1;
        }
        let entries = self.details(&mut account.session, &ids).await?;

        // Trash is flat, but a name is encrypted to its immediate parent.
        // Resolve just the ancestors needed by this listing, in batched levels.
        let mut ancestors = HashMap::new();
        let mut next = parents(&entries);
        let root = &self.folders[0];
        let mut seen = HashSet::from([root.id.clone()]);
        while !next.is_empty() {
            next.retain(|id| seen.insert(id.clone()));
            let round = self.details(&mut account.session, &next).await?;
            next = parents(&round);
            ancestors.extend(round);
        }
        let mut keys = HashMap::from([(root.id.clone(), root.key.clone())]);
        let mut items = Vec::with_capacity(entries.len());
        for entry in entries.values() {
            let link: Link = value(&entry["Link"])?;
            let name = link
                .parent
                .as_deref()
                .and_then(|id| ancestor_key(id, &ancestors, &mut keys))
                .and_then(|key| link.name(key).ok());
            items.push(link.item(name));
        }
        self.entries = entries;
        Ok(json!({"title":"Trash", "items":items, "crumbs":[]}))
    }

    pub async fn change_trash(&self, account: &mut Account, action: &str, id: &str) -> Result<()> {
        let (_, link) = self.entry(id)?;
        let (method, tail) = match action {
            "remove" if link.parent.as_deref() == Some(&self.folder().id) => {
                ("POST", "trash_multiple")
            }
            "restore" => ("PUT", "trash/restore_multiple"),
            "delete" => ("POST", "trash/delete_multiple"),
            _ => return Err(DATA),
        };
        let path = format!("{}/{tail}", self.path());
        let reply = account
            .session
            .call(method, &path, Some(&json!({"LinkIDs": [id]})))
            .await?;
        let row = array(&reply, "Responses")?
            .iter()
            .find(|row| row["LinkID"].as_str() == Some(id))
            .ok_or(DATA)?;
        let code = row["Response"]["Code"].as_u64().ok_or(DATA)?;
        if code != 1000 {
            return Err(name_error(Error::Api { status: 200, code }));
        }
        Ok(())
    }
}

fn parents(entries: &HashMap<String, Value>) -> Vec<String> {
    entries
        .values()
        .filter_map(|entry| entry["Link"]["ParentLinkID"].as_str().map(str::to_owned))
        .collect()
}

fn ancestor_key<'a>(
    id: &str,
    ancestors: &HashMap<String, Value>,
    keys: &'a mut HashMap<String, PrivateKey>,
) -> Option<&'a PrivateKey> {
    let mut path = Vec::new();
    let mut seen = HashSet::new();
    let mut current = id.to_owned();
    while !keys.contains_key(&current) {
        if !seen.insert(current.clone()) {
            return None;
        }
        let link: Link = value(&ancestors.get(&current)?["Link"]).ok()?;
        current = link.parent.clone()?;
        path.push(link);
    }
    for link in path.into_iter().rev() {
        let key = link.unlock(keys.get(link.parent.as_deref()?)?).ok()?;
        keys.insert(link.id, key);
    }
    keys.get(id)
}

pub(super) fn encrypted_name(
    parent: &Folder,
    signer: &PrivateKey,
    name: &str,
) -> Result<(String, String)> {
    let hash = name_hash(parent, name)?;
    Ok((
        parent
            .key
            .encrypt_and_sign(signer, name.as_bytes(), true, false)?,
        hash,
    ))
}

fn name_hash(parent: &Folder, name: &str) -> Result<String> {
    if name.trim().is_empty()
        || name.len() > 255
        || matches!(name, "." | "..")
        || name.contains(['/', '\\'])
        || name.chars().any(char::is_control)
    {
        return Err(Error::Message(
            "Choose a name up to 255 bytes without slashes or control characters.",
        ));
    }
    let mut mac = Hmac::<Sha256>::new_from_slice(&parent.hash_key).map_err(|_| DATA)?;
    mac.update(name.as_bytes());
    Ok(hex::encode(mac.finalize().into_bytes()))
}

pub(super) fn name_error(error: Error) -> Error {
    if error.code(2500) {
        Error::Message("An item with that name already exists.")
    } else {
        error
    }
}
