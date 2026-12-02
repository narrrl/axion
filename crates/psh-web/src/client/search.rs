//! Name search across the whole drive.
//!
//! The server cannot search names it never sees, so the worker builds the
//! index itself: it walks the tree once, decrypting every name, and keeps the
//! result in memory. It stores the index on the server as a search-index
//! blob (`x/v1/search-indexes`), encrypted to and signed by the account's
//! primary address key, so later sessions and other browsers start from it.
//! Each search first pulls the volume events since the index's cursor and
//! re-reads only the links they name.

use std::collections::{HashMap, HashSet};

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::api::{DATA, Result, Session, component, field, value};
use crate::crypto::PrivateKey;

use super::account::Account;
use super::drive::{Drive, Link};

/// Bump when the stored layout changes; an index of another version is
/// rebuilt.
const VERSION: u8 = 1;
/// Results returned for one query.
const LIMIT: usize = 200;
/// Stale-revision refusal from `PUT x/v1/search-indexes/{name}`.
const STALE_REVISION: u64 = 2000;

/// One indexed link: parent, name, folder flag, modify time, media type.
#[derive(Clone, Serialize, Deserialize)]
struct Item(String, String, bool, i64, String);

#[derive(Serialize, Deserialize)]
struct Index {
    version: u8,
    /// The volume event the index is current up to.
    cursor: String,
    items: HashMap<String, Item>,
}

pub struct Search {
    name: String,
    /// The stored blob's revision, 0 before the first write.
    revision: i64,
    index: Index,
    /// Folder keys unlocked this session, by link ID; the root is always in.
    keys: HashMap<String, PrivateKey>,
}

impl Search {
    /// Loads the stored index, or builds a new one when there is none or it
    /// cannot be read.
    pub async fn open(drive: &Drive, account: &mut Account) -> Result<Self> {
        let root = drive.root();
        let name = format!(
            "web-names-v{VERSION}-{}",
            drive
                .volume
                .chars()
                .filter(|c| c.is_ascii_alphanumeric())
                .take(48)
                .collect::<String>()
        );
        let mut search = Self {
            name,
            revision: 0,
            index: Index {
                version: VERSION,
                cursor: String::new(),
                items: HashMap::new(),
            },
            keys: HashMap::from([(root.id.clone(), root.key.clone())]),
        };
        let path = search.blob_path();
        match account.session.call("GET", &path, None).await {
            Ok(stored) => {
                search.revision = stored["Index"]["Revision"].as_i64().ok_or(DATA)?;
                if let Some(index) = decode(account, &stored) {
                    search.index = index;
                    return Ok(search);
                }
            }
            Err(error) if error.status(404) || error.status(422) => {}
            Err(error) => return Err(error),
        }
        search.rebuild(drive, &mut account.session).await?;
        search.save(account).await;
        Ok(search)
    }

    fn blob_path(&self) -> String {
        format!("/x/v1/search-indexes/{}", component(&self.name))
    }

    /// Brings the index up to date, then matches `query` against names.
    pub async fn query(
        &mut self,
        drive: &Drive,
        account: &mut Account,
        query: &str,
    ) -> Result<Value> {
        if self.update(drive, &mut account.session).await? {
            self.save(account).await;
        }
        let terms: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
        if terms.is_empty() {
            return Ok(json!({"items": [], "total": 0}));
        }
        let root = &drive.root().id;
        let mut found = Vec::new();
        for (id, item) in &self.index.items {
            let name = item.1.to_lowercase();
            if !terms.iter().all(|term| name.contains(term.as_str())) {
                continue;
            }
            // Items under a trashed or missing folder have no path to the
            // root and stay hidden.
            let Some(chain) = self.chain(root, &item.0) else {
                continue;
            };
            let prefix = name.starts_with(terms[0].as_str());
            found.push((prefix, item, id, chain));
        }
        let total = found.len();
        found.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.3.cmp(&a.1.3)));
        let items: Vec<Value> = found
            .into_iter()
            .take(LIMIT)
            .map(|(_, item, id, chain)| {
                let path: Vec<&str> = chain
                    .iter()
                    .filter_map(|id| self.index.items.get(id).map(|item| item.1.as_str()))
                    .collect();
                json!({
                    "id": id, "name": item.1, "folder": item.2, "modified": item.3,
                    "mime": item.4, "path": path, "parents": chain,
                })
            })
            .collect();
        Ok(json!({"items": items, "total": total}))
    }

    /// The folder IDs from below the root down to `parent`, or `None` when
    /// `parent` is not reachable from the root through the index.
    fn chain(&self, root: &str, parent: &str) -> Option<Vec<String>> {
        let mut chain = Vec::new();
        let mut current = parent;
        while current != root {
            let item = self.index.items.get(current)?;
            if !item.2 || chain.len() > self.index.items.len() {
                return None;
            }
            chain.push(current.to_owned());
            current = &item.0;
        }
        chain.reverse();
        Some(chain)
    }

    /// The folder chain to show for a result: its own for a folder, its
    /// parent's for a file.
    pub fn location(&self, root: &str, id: &str) -> Result<Vec<String>> {
        let item = self.index.items.get(id).ok_or(DATA)?;
        let mut chain = self.chain(root, &item.0).ok_or(DATA)?;
        if item.2 {
            chain.push(id.to_owned());
        }
        Ok(chain)
    }

    /// Walks the whole tree from the root. The cursor is read first, so
    /// changes made during the walk are pulled again by the next update.
    async fn rebuild(&mut self, drive: &Drive, session: &mut Session) -> Result<()> {
        let latest = format!("/drive/volumes/{}/events/latest", component(&drive.volume));
        let cursor = field(&session.call("GET", &latest, None).await?, "EventID")?.to_owned();
        let root = drive.root();
        let mut items = HashMap::new();
        let mut queue = vec![root.id.clone()];
        let mut seen = HashSet::from([root.id.clone()]);
        while let Some(folder) = queue.pop() {
            let ids = drive.children(session, &folder).await?;
            let entries = drive.details(session, &ids).await?;
            let key = self.keys.get(&folder).ok_or(DATA)?.clone();
            for entry in entries.values() {
                let Some((id, item, folder_key)) = indexed(entry, &key) else {
                    continue;
                };
                if let Some(folder_key) = folder_key
                    && seen.insert(id.clone())
                {
                    self.keys.insert(id.clone(), folder_key);
                    queue.push(id.clone());
                }
                items.insert(id, item);
            }
        }
        self.index = Index {
            version: VERSION,
            cursor,
            items,
        };
        Ok(())
    }

    /// Applies the volume events since the cursor. Returns whether the
    /// index changed.
    async fn update(&mut self, drive: &Drive, session: &mut Session) -> Result<bool> {
        let mut changed = HashSet::new();
        let mut removed = HashSet::new();
        let mut cursor = self.index.cursor.clone();
        loop {
            let path = format!("{}/events/{}", drive.path(), component(&cursor));
            let page = match session.call("GET", &path, None).await {
                Ok(page) => page,
                // The cursor fell out of the server's event retention.
                Err(error) if error.status(404) || error.status(422) => {
                    self.rebuild(drive, session).await?;
                    return Ok(true);
                }
                Err(error) => return Err(error),
            };
            if page["Refresh"].as_bool() == Some(true) {
                self.rebuild(drive, session).await?;
                return Ok(true);
            }
            for event in page["Events"].as_array().ok_or(DATA)? {
                let id = field(&event["Link"], "LinkID")?.to_owned();
                if event["EventType"].as_u64() == Some(0) {
                    changed.remove(&id);
                    removed.insert(id);
                } else {
                    removed.remove(&id);
                    changed.insert(id);
                }
            }
            cursor = field(&page, "EventID")?.to_owned();
            if page["More"].as_bool() != Some(true) {
                break;
            }
        }
        let mut dirty = cursor != self.index.cursor;
        for id in &removed {
            dirty |= self.index.items.remove(id).is_some();
            self.keys.remove(id);
        }
        changed.remove(&drive.root().id);
        let ids: Vec<String> = changed.into_iter().collect();
        let entries = drive.details(session, &ids).await?;
        for id in &ids {
            let found = match entries.get(id) {
                Some(entry) => self.reindex(drive, session, entry).await?,
                None => None,
            };
            match found {
                Some((item, folder_key)) => {
                    if let Some(folder_key) = folder_key {
                        self.keys.insert(id.clone(), folder_key);
                    }
                    self.index.items.insert(id.clone(), item);
                }
                None => {
                    self.index.items.remove(id);
                    self.keys.remove(id);
                }
            }
            dirty = true;
        }
        self.index.cursor = cursor;
        Ok(dirty)
    }

    /// Re-reads one changed link, unlocking its parent's key through the
    /// ancestors when this session has not seen the parent yet.
    async fn reindex(
        &mut self,
        drive: &Drive,
        session: &mut Session,
        entry: &Value,
    ) -> Result<Option<(Item, Option<PrivateKey>)>> {
        let link: Link = value(&entry["Link"])?;
        let Some(parent) = link.parent.as_deref() else {
            return Ok(None);
        };
        let Some(key) = self.folder_key(drive, session, parent).await? else {
            return Ok(None);
        };
        Ok(indexed(entry, &key).map(|(_, item, folder_key)| (item, folder_key)))
    }

    async fn folder_key(
        &mut self,
        drive: &Drive,
        session: &mut Session,
        id: &str,
    ) -> Result<Option<PrivateKey>> {
        let mut path = Vec::new();
        let mut current = id.to_owned();
        while !self.keys.contains_key(&current) {
            if path.len() > self.index.items.len() + 1 {
                return Ok(None);
            }
            let mut entries = drive
                .details(session, std::slice::from_ref(&current))
                .await?;
            let Some(entry) = entries.remove(&current) else {
                return Ok(None);
            };
            let link: Link = value(&entry["Link"])?;
            let Some(parent) = link.parent.clone() else {
                // A different root: not under My files.
                return Ok(None);
            };
            path.push(link);
            current = parent;
        }
        for link in path.into_iter().rev() {
            let parent = self
                .keys
                .get(link.parent.as_deref().ok_or(DATA)?)
                .ok_or(DATA)?;
            let Ok(key) = link.unlock(parent) else {
                return Ok(None);
            };
            self.keys.insert(link.id, key);
        }
        Ok(self.keys.get(id).cloned())
    }

    /// Stores the index. A failure only costs the next session a rebuild,
    /// so it is not reported. A stale revision means another browser wrote
    /// first; this index is as current, so it replaces that one once.
    async fn save(&mut self, account: &mut Account) {
        let Ok(plain) = serde_json::to_vec(&self.index) else {
            return;
        };
        let key = &account.primary().key;
        let (Ok(message), Ok(signature)) = (
            key.encrypt_and_sign(key, &plain, false, true),
            key.sign_detached(&plain),
        ) else {
            return;
        };
        let envelope = json!({"Message": message, "Signature": signature});
        let data = BASE64.encode(envelope.to_string());
        let path = self.blob_path();
        for _ in 0..2 {
            let body = json!({"Revision": self.revision, "Data": data});
            match account.session.call("PUT", &path, Some(&body)).await {
                Ok(stored) => {
                    if let Some(revision) = stored["Index"]["Revision"].as_i64() {
                        self.revision = revision;
                    }
                    return;
                }
                Err(error) if error.code(STALE_REVISION) => {
                    let Ok(current) = account.session.call("GET", &path, None).await else {
                        return;
                    };
                    let Some(revision) = current["Index"]["Revision"].as_i64() else {
                        return;
                    };
                    self.revision = revision;
                }
                Err(_) => return,
            }
        }
    }
}

/// The index row for a listed link, and its unlocked key when it is a
/// folder. Drafts, trashed links and undecryptable names are skipped.
fn indexed(entry: &Value, parent_key: &PrivateKey) -> Option<(String, Item, Option<PrivateKey>)> {
    let link: Link = value(&entry["Link"]).ok()?;
    if link.state != Some(1) {
        return None;
    }
    let name = link.name(parent_key).ok()?;
    let folder = link.kind == 1;
    let key = if folder {
        Some(link.unlock(parent_key).ok()?)
    } else {
        None
    };
    let mime = entry["File"]["MediaType"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    let item = Item(link.parent.clone()?, name, folder, link.modify_time, mime);
    Some((link.id, item, key))
}

/// Reads a stored index. The server could replace the blob with one
/// encrypted to the public key, so the detached signature must verify too.
fn decode(account: &Account, stored: &Value) -> Option<Index> {
    let data = BASE64.decode(stored["Data"].as_str()?).ok()?;
    let envelope: Value = serde_json::from_slice(&data).ok()?;
    let key = &account.primary().key;
    let plain = key
        .decrypt_armored_message(envelope["Message"].as_str()?)
        .ok()?;
    key.verify_detached_signature(envelope["Signature"].as_str()?, &plain)
        .ok()?;
    let index: Index = serde_json::from_slice(&plain).ok()?;
    (index.version == VERSION && !index.cursor.is_empty()).then_some(index)
}
