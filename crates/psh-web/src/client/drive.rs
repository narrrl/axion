use std::collections::{HashMap, HashSet};

use hmac::{Hmac, KeyInit, Mac};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::Sha256;
use zeroize::Zeroizing;

use crate::api::{DATA, Error, Result, Session, array, component, field, value};
use crate::crypto::{self, PrivateKey};

use super::account::Account;
use super::transfer::Writer;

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
    #[serde(default)]
    pub create_time: Option<i64>,
    /// `1` active, `2` trashed; upstream `LinkState`.
    pub state: Option<u8>,
}

#[derive(Clone)]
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
            "created": self.create_time,
        })
    }
}

/// What a listing row shows besides the name: size, media type, whether a
/// thumbnail exists and whether the item has a public link. Sizes are the
/// encrypted totals (upstream `FileDto.TotalEncryptedSize`), which the
/// server knows without opening the file.
pub(super) fn annotate(item: &mut Value, entry: &Value) {
    let file = &entry["File"];
    if file.is_object() {
        item["size"] = file["TotalEncryptedSize"].clone();
        item["mime"] = file["MediaType"].clone();
        item["thumbnail"] = file["ActiveRevision"]["Thumbnails"]
            .as_array()
            .is_some_and(|thumbnails| !thumbnails.is_empty())
            .into();
    }
    item["link"] = entry["Sharing"]["ShareURLID"].is_string().into();
    item["shared"] = entry["Sharing"]["ShareID"].is_string().into();
}

/// A listing row.
pub(super) fn listed(entry: &Value, key: &PrivateKey) -> Option<Value> {
    let link: Link = value(&entry["Link"]).ok()?;
    let mut item = link.item(link.name(key).ok());
    annotate(&mut item, entry);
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
    /// Folders opened outside the current chain, such as those a folder
    /// upload creates, by link ID.
    opened: HashMap<String, Folder>,
    /// For folders the user has left, the chain of folder IDs below the
    /// root that led to them, so Back can return there.
    chains: HashMap<String, Vec<String>>,
    /// Set when the drive is one shared file: the root lists only it.
    single: Option<String>,
    /// The Photos library.
    photos: bool,
}

impl Drive {
    pub async fn open(account: &mut Account) -> Result<Self> {
        Self::open_root(account, "/drive/v2/shares/my-files", "My files").await
    }

    /// The Photos library, making its volume first if the account has none.
    pub async fn open_photos(account: &mut Account) -> Result<Self> {
        const ROOT: &str = "/drive/v2/shares/photos";
        if let Err(error) = account.session.call("GET", ROOT, None).await {
            if !error.code(2501) && !error.status(404) && !error.status(422) {
                return Err(error);
            }
            super::signup::create_photos_volume(account).await?;
        }
        let mut drive = Self::open_root(account, ROOT, "Photos").await?;
        drive.photos = true;
        Ok(drive)
    }

    /// A volume's root share (`my-files` or `photos`), unlocked with the
    /// address key it is encrypted to.
    async fn open_root(account: &mut Account, root: &str, title: &str) -> Result<Self> {
        let photos = root.ends_with("/photos");
        let data = match account.session.call("GET", root, None).await {
            Err(error) if error.code(2501) && !photos => {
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
                match account.session.call("GET", root, None).await {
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
            .ok_or(Error::Message("The library's key could not be unlocked."))?;
        let root = Folder::open(&data["Link"], &share_key, title.into())?;
        Ok(Self {
            prefix: "/drive",
            volume: field(&data["Volume"], "VolumeID")?.into(),
            share: field(share, "ShareID")?.into(),
            address: share_address.into(),
            folders: vec![root],
            entries: HashMap::new(),
            opened: HashMap::new(),
            chains: HashMap::new(),
            single: None,
            photos: false,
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
            opened: HashMap::new(),
            chains: HashMap::new(),
            single: None,
            photos: false,
        }
    }

    /// A drive rooted at a standard share: its folder, or a pseudo folder
    /// holding just its file. Members read and write through the owner's
    /// volume with their own address, as `drive/shares/{id}` names it.
    pub(super) fn shared(
        volume: String,
        share: String,
        address: String,
        root: Folder,
        file: Option<(String, Value)>,
    ) -> Self {
        let mut entries = HashMap::new();
        let single = file.map(|(id, entry)| {
            entries.insert(id.clone(), entry);
            id
        });
        Self {
            prefix: "/drive",
            volume,
            share,
            address,
            folders: vec![root],
            entries,
            opened: HashMap::new(),
            chains: HashMap::new(),
            single,
            photos: false,
        }
    }

    /// Whether `id` is the item this share-rooted drive opens at.
    pub(super) fn is_share_root(&self, id: &str) -> bool {
        self.single.as_deref() == Some(id) || (self.single.is_none() && self.root().id == id)
    }

    /// The share this drive is rooted at.
    pub(super) fn share_id(&self) -> &str {
        &self.share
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
        // A folder this drive has not listed yet, such as the address of a
        // page reloaded inside a folder: walk up to the root, then open the
        // chain down to it.
        if let Some(id) = target
            && self.single.is_none()
            && !self.entries.contains_key(id)
            && !self.chains.contains_key(id)
            && !self.folders.iter().any(|folder| folder.id == id)
        {
            let chain = self.ancestry(session, id).await?;
            return self.reveal(session, &chain).await;
        }
        self.list(session, target).await
    }

    /// Lists `target`, a folder in the current chain or listed in it.
    async fn list(&mut self, session: &mut Session, target: Option<&str>) -> Result<Value> {
        let mut next = None;
        let mut depth = self.folders.len();
        if let Some(id) = target {
            if let Some(index) = self.folders.iter().position(|folder| folder.id == id) {
                depth = index + 1;
            } else if let Some(resumed) = self.resume(id) {
                depth = resumed;
            } else {
                let (entry, link) = self.entry(id)?;
                let parent = self.folder();
                if link.kind != 1 || link.parent.as_deref() != Some(&parent.id) {
                    return Err(DATA);
                }
                next = Some(Folder::open(entry, &parent.key, link.name(&parent.key)?)?);
            }
        }
        if let Some(id) = self.single.as_ref().filter(|_| next.is_none()) {
            let root = self.root();
            let fresh = self.details(session, std::slice::from_ref(id)).await?;
            let items: Vec<_> = fresh
                .values()
                .filter_map(|entry| listed(entry, &root.key))
                .collect();
            let listing = json!({"id": root.id, "title": root.name, "items": items,
                "crumbs": [{"id": root.id, "name": root.name}]});
            self.entries.extend(fresh);
            return Ok(listing);
        }
        let folder = next.as_ref().unwrap_or(&self.folders[depth - 1]);
        let ids = self.children(session, &folder.id).await?;
        let entries = self.details(session, &ids).await?;
        let items: Vec<_> = entries
            .values()
            .filter_map(|entry| listed(entry, &folder.key))
            .collect();

        self.remember(entries);
        self.leave(depth);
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
    /// The folders from below the root down to `id`, read upwards.
    async fn ancestry(&self, session: &mut Session, id: &str) -> Result<Vec<String>> {
        let root = &self.root().id;
        let mut chain = vec![id.to_owned()];
        loop {
            if chain.len() > 128 {
                return Err(STALE);
            }
            let current = chain.last().ok_or(DATA)?.clone();
            let entries = self
                .details(session, std::slice::from_ref(&current))
                .await?;
            let link: Link = value(&entries.get(&current).ok_or(STALE)?["Link"])?;
            match link.parent {
                Some(parent) if &parent == root => break,
                Some(parent) => chain.push(parent),
                None => return Err(STALE),
            }
        }
        chain.reverse();
        Ok(chain)
    }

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
        self.leave(1);
        self.folders.extend(chain);
        self.list(session, None).await
    }

    /// Every photo of this Photos drive, newest first, with its capture
    /// time and whether it is a favourite (tag 0), from
    /// `volumes/{id}/photos` (upstream `ListPhotosParameters`).
    pub async fn timeline(&mut self, session: &mut Session) -> Result<Value> {
        const PAGE: usize = 500;
        let base = format!(
            "/drive/volumes/{}/photos?PageSize={PAGE}",
            component(&self.volume)
        );
        let mut photos: Vec<Value> = Vec::new();
        let mut path = base.clone();
        loop {
            let mut page = session.call("GET", &path, None).await?;
            let batch = page["Photos"]
                .as_array_mut()
                .map(std::mem::take)
                .ok_or(DATA)?;
            let last = batch
                .last()
                .and_then(|photo| photo["LinkID"].as_str())
                .map(str::to_owned);
            let full = batch.len() == PAGE;
            photos.extend(batch);
            match last {
                Some(last) if full => {
                    path = format!("{base}&PreviousPageLastLinkID={}", component(&last));
                }
                _ => break,
            }
        }
        let items = self.photo_items(session, &photos).await?;
        let root = self.root();
        Ok(json!({"id": root.id, "title": root.name, "items": items,
            "crumbs": [{"id": root.id, "name": root.name}]}))
    }

    /// Marks a photo as a favourite, or removes the mark.
    /// Move photo `id` to another place in the timeline.
    pub async fn set_capture_time(
        &self,
        session: &mut Session,
        id: &str,
        capture_time: i64,
    ) -> Result<()> {
        self.entry(id)?;
        let path = format!(
            "/drive/photos/volumes/{}/links/{}/capture-time",
            component(&self.volume),
            component(id)
        );
        session
            .call("PUT", &path, Some(&json!({"CaptureTime": capture_time})))
            .await?;
        Ok(())
    }

    pub async fn set_favorite(
        &self,
        session: &mut Session,
        id: &str,
        favorite: bool,
    ) -> Result<()> {
        self.entry(id)?;
        let base = format!(
            "/drive/photos/volumes/{}/links/{}",
            component(&self.volume),
            component(id)
        );
        if favorite {
            session
                .call("POST", &format!("{base}/favorite"), Some(&json!({})))
                .await?;
        } else {
            session
                .call(
                    "DELETE",
                    &format!("{base}/tags"),
                    Some(&json!({"Tags": [0]})),
                )
                .await?;
        }
        Ok(())
    }

    /// Photo rows for `ids`, in order, with capture time and favourite
    /// flag from the listing rows `photos`.
    async fn photo_items(&mut self, session: &mut Session, photos: &[Value]) -> Result<Vec<Value>> {
        let ids: Vec<String> = photos
            .iter()
            .filter_map(|photo| photo["LinkID"].as_str().map(str::to_owned))
            .collect();
        let entries = self.details(session, &ids).await?;
        let root = self.root().clone();
        let mut items = Vec::with_capacity(photos.len());
        for photo in photos {
            let Some(entry) = photo["LinkID"].as_str().and_then(|id| entries.get(id)) else {
                continue;
            };
            // A photo that lives in an album (a hidden one, or a copy from a
            // shared album) opens with the album's key.
            let key = entry["Link"]["ParentLinkID"]
                .as_str()
                .and_then(|parent| self.known_folder(parent).ok())
                .map_or(&root.key, |folder| &folder.key);
            let Some(mut item) = listed(entry, key) else {
                continue;
            };
            annotate(&mut item, entry);
            item["captured"] = photo["CaptureTime"].clone();
            item["favorite"] = photo["Tags"]
                .as_array()
                .is_some_and(|tags| tags.iter().any(|tag| tag.as_u64() == Some(0)))
                .into();
            items.push(item);
        }
        self.remember(entries);
        Ok(items)
    }

    fn albums_path(&self) -> String {
        format!("/drive/photos/volumes/{}/albums", component(&self.volume))
    }

    /// The library's albums, named with the photos root key: the hidden
    /// ones (Axion's `hidden-albums`) when `hidden`, the others otherwise.
    pub async fn albums(&mut self, session: &mut Session, hidden: bool) -> Result<Value> {
        let base = if hidden {
            format!(
                "/axion/v1/photos/volumes/{}/albums/hidden",
                component(&self.volume)
            )
        } else {
            self.albums_path()
        };
        let mut albums: Vec<Value> = Vec::new();
        let mut path = base.clone();
        loop {
            let mut page = session.call("GET", &path, None).await?;
            albums.extend(
                page["Albums"]
                    .as_array_mut()
                    .map(std::mem::take)
                    .ok_or(DATA)?,
            );
            match page["AnchorID"].as_str() {
                Some(anchor) if page["More"].as_bool() == Some(true) => {
                    path = format!("{base}?AnchorID={}", component(anchor));
                }
                _ => break,
            }
        }
        let ids: Vec<String> = albums
            .iter()
            .filter_map(|album| album["LinkID"].as_str().map(str::to_owned))
            .collect();
        let entries = self.details(session, &ids).await?;
        let root = self.root().clone();
        let mut items = Vec::with_capacity(albums.len());
        for album in &albums {
            let Some(entry) = album["LinkID"].as_str().and_then(|id| entries.get(id)) else {
                continue;
            };
            let Ok(link) = value::<Link>(&entry["Link"]) else {
                continue;
            };
            items.push(json!({
                "id": link.id, "name": link.name(&root.key).ok(),
                "count": album["PhotoCount"], "cover": album["CoverLinkID"],
                "modified": album["LastActivityTime"], "hidden": hidden,
            }));
        }
        self.remember(entries);
        Ok(json!({"items": items}))
    }

    /// Creates an album as upstream `AlbumsCryptoService.createAlbum`: a
    /// folder-like node under the photos root.
    pub async fn create_album(&self, account: &mut Account, name: &str) -> Result<String> {
        let root = self.root();
        let signer = account.primary();
        let (encrypted, hash) = encrypted_name(root, &signer.key, name)?;
        let node = crypto::generate_node_key()?;
        let body = json!({"Locked": false, "Link": {
            "Name": encrypted, "Hash": hash,
            "NodeKey": node.locked_armored, "NodeHashKey": crypto::generate_node_hash_key(&node.key)?,
            "NodePassphrase": root.key.encrypt(&node.passphrase)?,
            "NodePassphraseSignature": signer.key.sign_detached(&node.passphrase)?,
            "SignatureEmail": signer.email,
        }});
        let created = account
            .session
            .call("POST", &self.albums_path(), Some(&body))
            .await
            .map_err(name_error)?;
        Ok(field(&created["Album"]["Link"], "LinkID")?.to_owned())
    }

    /// Opens album `id` with the photos root key.
    async fn open_album(&self, session: &mut Session, id: &str) -> Result<Folder> {
        let entries = self.details(session, &[id.to_owned()]).await?;
        let entry = entries.get(id).ok_or(STALE)?;
        let link: Link = value(&entry["Link"])?;
        let root = self.root();
        let name = link.name(&root.key)?;
        let key = link.unlock(&root.key)?;
        let hash_key =
            Zeroizing::new(key.decrypt_armored_message(field(&entry["Album"], "NodeHashKey")?)?);
        Ok(Folder {
            id: link.id,
            name,
            key,
            hash_key,
        })
    }

    /// The photos of album `id`, newest first.
    pub async fn album(&mut self, session: &mut Session, id: &str) -> Result<Value> {
        let album = self.open_album(session, id).await?;
        // Photos that live in the album open with its key, also later for
        // thumbnails and downloads.
        self.opened.insert(album.id.clone(), album.clone());
        let base = format!("{}/{}/children", self.albums_path(), component(id));
        let mut photos: Vec<Value> = Vec::new();
        let mut path = base.clone();
        loop {
            let mut page = session.call("GET", &path, None).await?;
            photos.extend(
                page["Photos"]
                    .as_array_mut()
                    .map(std::mem::take)
                    .ok_or(DATA)?,
            );
            match page["AnchorID"].as_str() {
                Some(anchor) if page["More"].as_bool() == Some(true) => {
                    path = format!("{base}?AnchorID={}", component(anchor));
                }
                _ => break,
            }
        }
        let items = self.photo_items(session, &photos).await?;
        Ok(json!({"id": album.id, "title": album.name, "items": items}))
    }

    /// Adds listed photos to album `id`, re-encrypting each one's name and
    /// passphrase to the album and hashing its name and content digest with
    /// the album's hash key, as upstream `preparePhotoPayload`.
    pub async fn add_to_album(
        &self,
        account: &mut Account,
        id: &str,
        ids: &[String],
    ) -> Result<Vec<Value>> {
        let album = self.open_album(&mut account.session, id).await?;
        let signer = account.primary();
        let mut data = Vec::with_capacity(ids.len());
        for photo in ids {
            let (entry, link) = self.entry(photo)?;
            data.push(self.placement(entry, &link, &album, signer)?);
        }
        let path = format!("{}/{}/add-multiple", self.albums_path(), component(id));
        let mut failed = Vec::new();
        for batch in data.chunks(100) {
            let reply = account
                .session
                .call("POST", &path, Some(&json!({"AlbumData": batch})))
                .await?;
            failed.extend(failures(
                &reply,
                batch.iter().filter_map(|row| row["LinkID"].as_str()),
            )?);
        }
        Ok(failed)
    }

    /// Takes photos out of album `id`; they stay in the timeline.
    pub async fn remove_from_album(
        &self,
        session: &mut Session,
        id: &str,
        ids: &[String],
    ) -> Result<Vec<Value>> {
        let path = format!("{}/{}/remove-multiple", self.albums_path(), component(id));
        let mut failed = Vec::new();
        for batch in ids.chunks(100) {
            let reply = session
                .call("POST", &path, Some(&json!({"LinkIDs": batch})))
                .await?;
            failed.extend(failures(&reply, batch.iter().map(String::as_str))?);
        }
        Ok(failed)
    }

    /// Hides album `id` or shows it again (Axion's `hidden-albums`). The
    /// server moves its photos out of the timeline or back.
    pub async fn set_album_hidden(
        &self,
        session: &mut Session,
        id: &str,
        hidden: bool,
    ) -> Result<Value> {
        let path = format!(
            "/axion/v1/photos/volumes/{}/albums/{}/hidden",
            component(&self.volume),
            component(id)
        );
        // Photos that cannot be hidden stay in the timeline rather than
        // keeping the whole album visible; the reply counts them.
        let reply = session
            .call(
                "PUT",
                &path,
                Some(&json!({"Hidden": hidden, "SkipBlocked": true})),
            )
            .await?;
        let skipped = reply["Skipped"].as_array().map_or(&[][..], Vec::as_slice);
        let shared = skipped
            .iter()
            .filter(|s| s["Reason"].as_str() == Some("shared"))
            .count();
        Ok(json!({"skipped": skipped.len(), "shared": shared}))
    }

    /// The key that opens `link`'s name and passphrase: its parent's. A
    /// photo that lives in an album (a hidden one, or a copy from a shared
    /// album) has the album as parent; others the photos root.
    fn photo_parent_key(&self, link: &Link) -> &PrivateKey {
        link.parent
            .as_deref()
            .and_then(|parent| self.known_folder(parent).ok())
            .map_or(&self.root().key, |folder| &folder.key)
    }

    /// A photo's name, passphrase and hashes for `target` (an album or the
    /// photos root), re-encrypted from its current parent, as upstream
    /// `preparePhotoPayload`: the shape of `add-multiple`'s `AlbumData`
    /// and, with `OriginalHash`, of `transfer-multiple`'s `Links`.
    fn placement(
        &self,
        entry: &Value,
        link: &Link,
        target: &Folder,
        signer: &super::account::Address,
    ) -> Result<Value> {
        let parent = self.photo_parent_key(link);
        let name = link.name(parent)?;
        let key = link.unlock(parent)?;
        let mac = |text: &[u8]| -> Result<String> {
            let mut mac = Hmac::<Sha256>::new_from_slice(&target.hash_key).map_err(|_| DATA)?;
            mac.update(text);
            Ok(hex::encode(mac.finalize().into_bytes()))
        };
        let xattr = field(&entry["File"]["ActiveRevision"], "XAttr")?;
        let attributes: Value = serde_json::from_slice(&key.decrypt_armored_message(xattr)?)?;
        let sha1 = attributes["Common"]["Digests"]["SHA1"]
            .as_str()
            .ok_or(Error::Message(
                "This photo has no content digest, so it cannot be moved or added to an album.",
            ))?
            .to_ascii_lowercase();
        Ok(json!({
            "LinkID": link.id, "Hash": mac(name.as_bytes())?,
            "Name": target.key.encrypt_and_sign(&signer.key, name.as_bytes(), true, false)?,
            "NameSignatureEmail": signer.email,
            "NodePassphrase": parent.rewrap_message_to(&link.node_passphrase, &target.key)?,
            "ContentHash": mac(sha1.as_bytes())?,
        }))
    }

    /// Deletes album `id`; its photos stay in the library. Photos that
    /// live only in the album (copies from a shared album) move to the
    /// timeline first, as upstream `deleteAlbum` with `saveToTimeline`. A
    /// hidden album's photos the server puts back itself.
    pub async fn delete_album(&mut self, account: &mut Account, id: &str) -> Result<()> {
        let path = format!("{}/{}", self.albums_path(), component(id));
        match account.session.call("DELETE", &path, None).await {
            Ok(_) => return Ok(()),
            // `200302`: the album holds photos of its own.
            Err(error) if error.code(200302) => {}
            Err(error) => return Err(error),
        }
        self.save_to_timeline(account, id).await?;
        account.session.call("DELETE", &path, None).await?;
        Ok(())
    }

    /// Moves the photos that live in album `id` to the timeline, each with
    /// its related photos, through `transfer-multiple`.
    async fn save_to_timeline(&mut self, account: &mut Account, id: &str) -> Result<()> {
        let album = self.open_album(&mut account.session, id).await?;
        self.opened.insert(album.id.clone(), album.clone());
        let base = format!("{}/{}/children", self.albums_path(), component(id));
        let mut mains: Vec<String> = Vec::new();
        let mut path = base.clone();
        loop {
            let page = account.session.call("GET", &path, None).await?;
            mains.extend(
                array(&page, "Photos")?
                    .iter()
                    .filter_map(|photo| photo["LinkID"].as_str().map(str::to_owned)),
            );
            match page["AnchorID"].as_str() {
                Some(anchor) if page["More"].as_bool() == Some(true) => {
                    path = format!("{base}?AnchorID={}", component(anchor));
                }
                _ => break,
            }
        }
        let mut entries = self.details(&mut account.session, &mains).await?;
        let lives_here = |entry: &Value| entry["Link"]["ParentLinkID"].as_str() == Some(&album.id);
        mains.retain(|main| entries.get(main).is_some_and(lives_here));
        let related: Vec<String> = mains
            .iter()
            .filter_map(|main| entries[main]["Photo"]["RelatedPhotosLinkIDs"].as_array())
            .flatten()
            .filter_map(|id| id.as_str().map(str::to_owned))
            .filter(|id| !entries.contains_key(id))
            .collect();
        entries.extend(self.details(&mut account.session, &related).await?);

        let root = self.root().clone();
        let signer = account.primary();
        let mut failed = 0;
        // A main photo and its related photos go in one request; the
        // requests are built first, as signing borrows the account.
        let mut requests = Vec::new();
        for batch in mains.chunks(50) {
            let mut links = Vec::new();
            let mut sent = Vec::new();
            for main in batch {
                let mut group = vec![main.clone()];
                group.extend(
                    entries[main]["Photo"]["RelatedPhotosLinkIDs"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|id| id.as_str().map(str::to_owned)),
                );
                for photo in group {
                    let Some(entry) = entries.get(&photo).filter(|entry| lives_here(entry)) else {
                        continue;
                    };
                    let link: Link = value(&entry["Link"])?;
                    let Some(original) = link.name_hash.clone() else {
                        failed += 1;
                        continue;
                    };
                    let mut item = self.placement(entry, &link, &root, signer)?;
                    item["OriginalHash"] = original.into();
                    item.as_object_mut()
                        .ok_or(DATA)?
                        .remove("NameSignatureEmail");
                    links.push(item);
                }
                sent.push(main.clone());
            }
            if !links.is_empty() {
                let body = json!({"ParentLinkID": root.id, "Links": links,
                    "NameSignatureEmail": signer.email, "SignatureEmail": null});
                requests.push((body, sent));
            }
        }
        let transfer = format!(
            "/drive/photos/volumes/{}/links/transfer-multiple",
            component(&self.volume)
        );
        for (body, sent) in requests {
            let reply = account.session.call("PUT", &transfer, Some(&body)).await?;
            failed += failures(&reply, sent.iter().map(String::as_str))?.len();
        }
        if failed > 0 {
            return Err(Error::Message(
                "Some photos that are only in this album could not be moved to the timeline, so the album was kept.",
            ));
        }
        Ok(())
    }

    /// Renames album `id`.
    pub async fn rename_album(&self, account: &mut Account, id: &str, name: &str) -> Result<()> {
        let entries = self.details(&mut account.session, &[id.to_owned()]).await?;
        let link: Link = value(&entries.get(id).ok_or(STALE)?["Link"])?;
        let root = self.root();
        let original = match &link.name_hash {
            Some(hash) => hash.clone(),
            None => name_hash(root, &link.name(&root.key)?)?,
        };
        let signer = account.primary();
        let (encrypted, hash) = encrypted_name(root, &signer.key, name)?;
        let body = json!({"Link": {"Name": encrypted, "Hash": hash, "OriginalHash": original,
            "NameSignatureEmail": signer.email}});
        let path = format!("{}/{}", self.albums_path(), component(id));
        account
            .session
            .call("PUT", &path, Some(&body))
            .await
            .map_err(name_error)?;
        Ok(())
    }

    /// Keeps listed entries for later commands, such as an upload queued
    /// in one folder that starts after the user moved on.
    fn remember(&mut self, entries: HashMap<String, Value>) {
        if self.entries.len() + entries.len() > 50_000 {
            self.entries.clear();
        }
        self.entries.extend(entries);
    }

    /// Shortens the current chain to `depth`, keeping the folders it drops
    /// open for queued work.
    fn leave(&mut self, depth: usize) {
        let chain: Vec<String> = self.folders[1..]
            .iter()
            .map(|folder| folder.id.clone())
            .collect();
        for (index, folder) in self.folders.drain(depth..).enumerate() {
            self.chains
                .insert(folder.id.clone(), chain[..depth - 1 + index + 1].to_vec());
            self.opened.insert(folder.id.clone(), folder);
        }
    }

    /// Makes the remembered chain to `id` current again.
    fn resume(&mut self, id: &str) -> Option<usize> {
        let chain = self.chains.get(id)?;
        let folders: Option<Vec<Folder>> = chain
            .iter()
            .map(|id| {
                self.folders
                    .iter()
                    .find(|folder| &folder.id == id)
                    .or_else(|| self.opened.get(id))
                    .cloned()
            })
            .collect();
        let folders = folders?;
        self.leave(1);
        self.folders.extend(folders);
        Some(self.folders.len())
    }

    /// The key of the folder `link` is in, when this session opened it.
    pub(super) fn parent_key(&self, link: &Link) -> Result<&PrivateKey> {
        // A shared file's key opens with the share key; members see no parent.
        if self.single.as_deref() == Some(&link.id) {
            return Ok(&self.root().key);
        }
        Ok(&self.known_folder(link.parent.as_deref().ok_or(DATA)?)?.key)
    }

    /// Whether this is the Photos library, whose uploads carry photo
    /// attributes.
    pub(super) fn is_photos(&self) -> bool {
        self.photos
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

    pub async fn mkdir(&self, writer: &mut Writer<'_>, name: &str) -> Result<()> {
        mkdir_in(&self.path(), self.folder(), writer, name).await?;
        Ok(())
    }

    /// A folder this drive knows: one in the current chain or one opened
    /// since. Uploads into nested folders use it.
    pub(super) fn known_folder(&self, id: &str) -> Result<&Folder> {
        self.folders
            .iter()
            .rev()
            .find(|folder| folder.id == id)
            .or_else(|| self.opened.get(id))
            .ok_or(STALE)
    }

    /// The child folder `name` of `parent`, created when missing. Folder
    /// uploads call it once per directory, parents first.
    pub async fn ensure_folder(
        &mut self,
        writer: &mut Writer<'_>,
        parent: Option<&str>,
        name: &str,
    ) -> Result<String> {
        let parent = match parent {
            Some(id) => self.known_folder(id)?,
            None => self.folder(),
        };
        let id = match mkdir_in(&self.path(), parent, writer, name).await {
            Ok(id) => id,
            Err(error) if matches!(error, Error::Message(EXISTS)) => {
                let ids = self.children(writer.session, &parent.id).await?;
                let entries = self.details(writer.session, &ids).await?;
                entries
                    .values()
                    .filter_map(|entry| value::<Link>(&entry["Link"]).ok())
                    .find(|link| {
                        link.kind == 1
                            && link.state == Some(1)
                            && link.name(&parent.key).ok().as_deref() == Some(name)
                    })
                    .map(|link| link.id)
                    .ok_or(error)?
            }
            Err(error) => return Err(error),
        };
        let parent_key = parent.key.clone();
        let entries = self
            .details(writer.session, std::slice::from_ref(&id))
            .await?;
        let folder = Folder::open(entries.get(&id).ok_or(DATA)?, &parent_key, name.into())?;
        self.opened.insert(id.clone(), folder);
        Ok(id)
    }

    pub async fn rename(&self, writer: &mut Writer<'_>, id: &str, name: &str) -> Result<()> {
        let (_, link) = self.entry(id)?;
        if self.single.is_none() && link.parent.is_none() {
            return Err(Error::Message(
                "The shared item itself cannot be renamed here.",
            ));
        }
        let parent = self.known_folder(link.parent.as_deref().ok_or(DATA)?)?;
        let hash = name_hash(parent, name)?;
        let name = parent
            .key
            .recover_message_session_key(&link.name)?
            .encrypt_and_sign_text_to(
                &parent.key,
                writer.signing_key(&parent.key),
                name.as_bytes(),
            )?;
        let body = json!({
            "Name": name, "Hash": hash, "OriginalHash": link.name_hash, "NameSignatureEmail": writer.email(),
        });
        let path = format!("{}/links/{}/rename", self.path(), component(id));
        writer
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
        let base = format!("/drive/volumes/{}/trash", component(&self.volume));
        self.trash_at(account, &base).await
    }

    /// The trashed photos of hidden albums (Axion's `hidden-albums`), which
    /// the trash leaves out, in the trash's shape.
    pub async fn hidden_trash(&mut self, account: &mut Account) -> Result<Value> {
        let base = format!("/axion/v1/volumes/{}/trash/hidden", component(&self.volume));
        self.trash_at(account, &base).await
    }

    async fn trash_at(&mut self, account: &mut Account, base: &str) -> Result<Value> {
        const PAGE: usize = 100;
        let mut ids = Vec::new();
        let mut page = 0;
        loop {
            let path = format!("{base}?PageSize={PAGE}&Page={page}");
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
            let mut item = link.item(name);
            annotate(&mut item, entry);
            // The Deleted column shows when it went to the trash.
            if let Some(trashed) = entry["Link"]["TrashTime"].as_i64() {
                item["modified"] = trashed.into();
            }
            items.push(item);
        }
        self.remember(entries);
        Ok(json!({"title":"Trash", "items":items, "crumbs":[]}))
    }

    /// Moves to trash, restores or deletes `ids` in one request. Returns
    /// the IDs that failed with their messages; the rest succeeded.
    pub async fn change_trash(
        &self,
        account: &mut Account,
        action: &str,
        ids: &[String],
    ) -> Result<Vec<Value>> {
        for id in ids {
            self.entry(id)?;
        }
        let (method, tail) = match action {
            "remove" => ("POST", "trash_multiple"),
            "restore" => ("PUT", "trash/restore_multiple"),
            "delete" => ("POST", "trash/delete_multiple"),
            _ => return Err(DATA),
        };
        let path = format!("{}/{tail}", self.path());
        let mut failed = Vec::new();
        for batch in ids.chunks(100) {
            let reply = account
                .session
                .call(method, &path, Some(&json!({"LinkIDs": batch})))
                .await?;
            let rows = array(&reply, "Responses")?;
            for id in batch {
                let row = rows
                    .iter()
                    .find(|row| row["LinkID"].as_str() == Some(id))
                    .ok_or(DATA)?;
                let code = row["Response"]["Code"].as_u64().ok_or(DATA)?;
                if code != 1000 {
                    let error = name_error(Error::Api { status: 200, code });
                    failed.push(json!({"id": id, "error": error.to_string()}));
                }
            }
        }
        Ok(failed)
    }

    /// Empties the trash of every volume item, as upstream `emptyTrash`.
    pub async fn empty_trash(&self, account: &mut Account) -> Result<()> {
        let path = format!("/drive/volumes/{}/trash", component(&self.volume));
        account.session.call("DELETE", &path, None).await?;
        Ok(())
    }
}

/// The rows of a batch reply (`Responses`) that did not succeed.
fn failures<'a>(reply: &Value, ids: impl Iterator<Item = &'a str>) -> Result<Vec<Value>> {
    let rows = array(reply, "Responses")?;
    let mut failed = Vec::new();
    for id in ids {
        let row = rows
            .iter()
            .find(|row| row["LinkID"].as_str() == Some(id))
            .ok_or(DATA)?;
        let code = row["Response"]["Code"].as_u64().ok_or(DATA)?;
        if code != 1000 {
            let error = name_error(Error::Api { status: 200, code });
            failed.push(json!({"id": id, "error": error.to_string()}));
        }
    }
    Ok(failed)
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

const EXISTS: &str = "An item with that name already exists.";

/// Creates the folder `name` in `parent` and returns its link ID.
async fn mkdir_in(
    volume_path: &str,
    parent: &Folder,
    writer: &mut Writer<'_>,
    name: &str,
) -> Result<String> {
    let signer = writer.signing_key(&parent.key);
    let (name, hash) = encrypted_name(parent, signer, name)?;
    let node = crypto::generate_node_key()?;
    let body = json!({
        "Name": name, "Hash": hash, "ParentLinkID": parent.id,
        "NodeKey": node.locked_armored, "NodeHashKey": crypto::generate_node_hash_key(&node.key)?,
        "NodePassphrase": parent.key.encrypt(&node.passphrase)?,
        "NodePassphraseSignature": signer.sign_detached(&node.passphrase)?,
        "SignatureEmail": writer.email(),
    });
    let created = writer
        .session
        .call("POST", &format!("{volume_path}/folders"), Some(&body))
        .await
        .map_err(name_error)?;
    Ok(field(&created["Folder"], "ID")?.to_owned())
}

pub(super) fn name_error(error: Error) -> Error {
    if error.code(2500) {
        Error::Message(EXISTS)
    } else {
        error
    }
}
