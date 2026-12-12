mod account;
mod drive;
mod members;
mod public;
mod search;
mod sharing;
mod signup;
mod transfer;

use std::cell::RefCell;

use js_sys::{JSON, Reflect};
use serde_json::{Value, json};
use wasm_bindgen::{JsCast, JsValue, prelude::wasm_bindgen};

use crate::api::{DATA, Error, Result, field, js_json};

use self::account::{Account, Pending};
use self::drive::Drive;
use self::public::Visitor;
use self::search::Search;
use self::transfer::{Download, Upload, UploadSpec, Writer, prepare};
use crate::crypto;
use std::collections::HashMap;

#[derive(Default)]
struct Client {
    pending: Option<Pending>,
    account: Option<Account>,
    drive: Option<Drive>,
    /// A share opened from Shared with me or Shared by me; commands with
    /// `space: "shared"` act on it.
    shared: Option<Drive>,
    /// The Photos library; commands with `space: "photos"` act on it.
    photos: Option<Drive>,
    /// Set instead of an account on a public link page.
    visitor: Option<Visitor>,
    /// Built or loaded on the first search.
    search: Option<Search>,
    jobs: Jobs,
    /// The session generation last handed out by [`session_to_save`].
    saved_generation: Option<u32>,
}

thread_local! {
    static CLIENT: RefCell<Option<Client>> = RefCell::new(Some(Client::default()));
}

/// The worker serializes commands. Only view data and decrypted download
/// blocks go back to the page side. Tokens and unlocked keys stay in the worker.
#[wasm_bindgen]
pub async fn execute(command: String, payload: JsValue) -> std::result::Result<JsValue, JsValue> {
    let mut client = CLIENT
        .with_borrow_mut(Option::take)
        .ok_or_else(|| JsValue::from_str("Wait for the current operation to finish."))?;
    let result = client.execute(&command, payload).await;
    CLIENT.with_borrow_mut(|current| *current = Some(client));
    result.map_err(|error| JsValue::from_str(&error.to_string()))
}

/// The signed-in session to save for a reload, when it changed since the
/// last call: after sign-in and after every token refresh. `None` while a
/// command runs, or when nothing changed.
#[wasm_bindgen]
pub fn session_to_save() -> Option<String> {
    CLIENT.with_borrow_mut(|client| {
        let client = client.as_mut()?;
        let account = client.account.as_ref()?;
        if client.saved_generation == Some(account.session.generation) {
            return None;
        }
        client.saved_generation = Some(account.session.generation);
        Some(account.saved().to_string())
    })
}

/// The `saved` field of a payload: a session the worker script unsealed.
fn saved_payload(data: &mut Value) -> Result<Value> {
    let saved = match data["saved"].take() {
        Value::String(saved) => zeroize::Zeroizing::new(saved),
        _ => return Err(DATA),
    };
    Ok(serde_json::from_str(&saved)?)
}

/// Who writes uploads: the visitor of a public link, else the account.
/// Takes the two fields alone so the client's jobs stay reachable.
fn writer<'a>(
    visitor: &'a mut Option<Visitor>,
    account: &'a mut Option<Account>,
) -> Result<Writer<'a>> {
    if let Some(visitor) = visitor.as_mut() {
        return Ok(Writer {
            session: &mut visitor.session,
            address: None,
        });
    }
    Ok(account
        .as_mut()
        .ok_or(Error::Message("Sign in to continue."))?
        .writer())
}

impl Client {
    async fn execute(&mut self, command: &str, payload: JsValue) -> Result<JsValue> {
        if let Some(value) = self.transfer(command, &payload).await? {
            return Ok(value);
        }
        let payload = JSON::stringify(&payload)
            .map_err(|_| DATA)?
            .as_string()
            .ok_or(DATA)?;
        let payload = zeroize::Zeroizing::new(payload);
        let mut data: Value = serde_json::from_str(&payload)?;
        if let Some(visitor) = self.visitor.as_mut() {
            return match command {
                "browse" => js_json(&visitor.browse(data["id"].as_str()).await?),
                "mkdir" => {
                    visitor.mkdir(field(&data, "name")?).await?;
                    Ok(JsValue::NULL)
                }
                "rename" => {
                    visitor
                        .rename(field(&data, "id")?, field(&data, "name")?)
                        .await?;
                    Ok(JsValue::NULL)
                }
                "ensureFolder" => js_json(&json!({"id": visitor
                    .ensure_folder(data["parent"].as_str(), field(&data, "name")?)
                    .await?})),
                _ => Err(DATA),
            };
        }
        match command {
            "publicOpen" => {
                if self.pending.is_some() || self.account.is_some() {
                    return Err(DATA);
                }
                let password = match data["password"].take() {
                    Value::String(password) => zeroize::Zeroizing::new(password),
                    _ => return Err(DATA),
                };
                let mut visitor = Visitor::open(
                    field(&data, "token")?,
                    &password,
                    data["custom"].as_str(),
                    data["modulusKey"].as_str(),
                )
                .await?;
                let listing = visitor.browse(None).await?;
                self.visitor = Some(visitor);
                js_json(&listing)
            }
            "publicInfo" => js_json(&json!({
                "customPassword": public::needs_password(field(&data, "token")?).await?,
            })),
            "signupCheck" => js_json(&signup::check(field(&data, "token")?).await?),
            "signup" => {
                if self.pending.is_some() || self.account.is_some() {
                    return Err(Error::Message("Sign out before creating another account."));
                }
                let password = match data["password"].take() {
                    Value::String(password) => zeroize::Zeroizing::new(password),
                    _ => return Err(DATA),
                };
                let email = signup::sign_up(
                    field(&data, "token")?,
                    field(&data, "username")?,
                    data["displayName"].as_str().unwrap_or_default(),
                    &password,
                    data["modulusKey"].as_str(),
                )
                .await?;
                js_json(&json!({"email": email}))
            }
            "photosVolume" => {
                let account = self
                    .account
                    .as_mut()
                    .ok_or(Error::Message("Sign in to continue."))?;
                signup::create_photos_volume(account).await?;
                Ok(JsValue::NULL)
            }
            "login" => {
                if self.pending.is_some() || self.account.is_some() {
                    return Err(Error::Message("Sign out before starting another sign-in."));
                }
                let password = match data["password"].take() {
                    Value::String(password) => zeroize::Zeroizing::new(password),
                    _ => return Err(DATA),
                };
                let pending = Pending::begin(
                    field(&data, "username")?,
                    password,
                    data["modulusKey"].as_str(),
                )
                .await?;
                if pending.totp {
                    self.pending = Some(pending);
                    return js_json(&json!({"totp": true}));
                }
                self.account = Some(pending.unlock().await?);
                js_json(&self.account.as_ref().ok_or(DATA)?.profile())
            }
            "streamTarget" => {
                // What the worker script needs to open `axion/v1/events/stream`
                // for the drives open now. `fresh` first proves the tokens
                // with a request, refreshing them when they expired.
                let account = self
                    .account
                    .as_mut()
                    .ok_or(Error::Message("Sign in to continue."))?;
                if data["fresh"].as_bool() == Some(true) {
                    account.session.call("GET", "/core/v4/users", None).await?;
                }
                let mut volumes: Vec<&str> = [&self.drive, &self.photos, &self.shared]
                    .into_iter()
                    .flatten()
                    .map(|drive| drive.volume.as_str())
                    .collect();
                volumes.sort_unstable();
                volumes.dedup();
                js_json(&json!({
                    "uid": account.session.uid, "access": account.session.access_token(),
                    "volumes": volumes,
                }))
            }
            "resume" | "resumeKept" => {
                if self.pending.is_some() || self.account.is_some() {
                    return Err(DATA);
                }
                let saved = saved_payload(&mut data)?;
                self.saved_generation = None;
                self.account = Some(Account::resume(&saved, command == "resumeKept").await?);
                js_json(&self.account.as_ref().ok_or(DATA)?.profile())
            }
            "keep" => {
                // Only the worker script asks; it seals the answer before
                // the page sees it.
                let account = self
                    .account
                    .as_ref()
                    .ok_or(Error::Message("Sign in to continue."))?;
                Ok(JsValue::from_str(&account.keep().await?))
            }
            "forget" => {
                Account::forget(&saved_payload(&mut data)?).await?;
                Ok(JsValue::NULL)
            }
            "totp" => {
                let pending = self
                    .pending
                    .take()
                    .ok_or(Error::Message("Start sign-in again."))?;
                let pending = pending.second_factor(field(&data, "code")?).await?;
                self.account = Some(pending.unlock().await?);
                js_json(&self.account.as_ref().ok_or(DATA)?.profile())
            }
            "logout" => {
                self.saved_generation = None;
                self.jobs = Jobs::default();
                self.drive = None;
                self.shared = None;
                self.photos = None;
                self.search = None;
                if let Some(mut account) = self.account.take() {
                    account.session.call("DELETE", "/auth/v4", None).await?;
                }
                if let Some(pending) = self.pending.take() {
                    pending.cancel().await;
                }
                Ok(JsValue::NULL)
            }
            "profile" => {
                let account = self
                    .account
                    .as_mut()
                    .ok_or(Error::Message("Sign in to continue."))?;
                account.set_display_name(field(&data, "name")?).await?;
                js_json(&account.profile())
            }
            "password" => {
                let account = self
                    .account
                    .as_mut()
                    .ok_or(Error::Message("Sign in to continue."))?;
                let current = match data["current"].take() {
                    Value::String(value) => zeroize::Zeroizing::new(value),
                    _ => return Err(DATA),
                };
                let new = match data["new"].take() {
                    Value::String(value) => zeroize::Zeroizing::new(value),
                    _ => return Err(DATA),
                };
                account
                    .change_password(&current, &new, data["code"].as_str())
                    .await?;
                // The saved session holds the old key passphrases.
                self.saved_generation = None;
                Ok(JsValue::NULL)
            }
            "security"
            | "totpBegin"
            | "totpEnable"
            | "totpDisable"
            | "sessions"
            | "sessionRevoke"
            | "sessionRevokeOthers" => {
                if command.starts_with("totp") {
                    self.saved_generation = None;
                }
                let account = self
                    .account
                    .as_mut()
                    .ok_or(Error::Message("Sign in to continue."))?;
                let password = || match &data["password"] {
                    Value::String(password) => Ok(zeroize::Zeroizing::new(password.clone())),
                    _ => Err(DATA),
                };
                match command {
                    "security" => js_json(&account.security().await?),
                    "totpBegin" => js_json(
                        &account
                            .begin_totp(&password()?, data["issuer"].as_str().unwrap_or("Axion"))
                            .await?,
                    ),
                    "totpEnable" => js_json(
                        &account
                            .enable_totp(field(&data, "secret")?, field(&data, "code")?)
                            .await?,
                    ),
                    "totpDisable" => {
                        account
                            .disable_totp(&password()?, field(&data, "code")?)
                            .await?;
                        Ok(JsValue::NULL)
                    }
                    "sessions" => js_json(
                        &account
                            .session
                            .call("GET", "/auth/v4/sessions", None)
                            .await?["Sessions"],
                    ),
                    "sessionRevoke" => {
                        let uid = field(&data, "uid")?;
                        if !uid.bytes().all(|b| b.is_ascii_alphanumeric()) {
                            return Err(DATA);
                        }
                        account
                            .session
                            .call("DELETE", &format!("/auth/v4/sessions/{uid}"), None)
                            .await?;
                        Ok(JsValue::NULL)
                    }
                    _ => {
                        account
                            .session
                            .call("DELETE", "/auth/v4/sessions", None)
                            .await?;
                        Ok(JsValue::NULL)
                    }
                }
            }
            "account" => {
                let account = self
                    .account
                    .as_mut()
                    .ok_or(Error::Message("Sign in to continue."))?;
                account.quota().await?;
                js_json(&account.profile())
            }
            "search" => {
                let query = field(&data, "query")?;
                let account = self
                    .account
                    .as_mut()
                    .ok_or(Error::Message("Sign in to continue."))?;
                let drive = open_drive(&mut self.drive, account).await?;
                let search = match self.search.as_mut() {
                    Some(search) => search,
                    None => self.search.insert(Search::open(drive, account).await?),
                };
                js_json(&search.query(drive, account, query).await?)
            }
            "recent" | "searchRefresh" => {
                let account = self
                    .account
                    .as_mut()
                    .ok_or(Error::Message("Sign in to continue."))?;
                let drive = open_drive(&mut self.drive, account).await?;
                let search = match self.search.as_mut() {
                    Some(search) => search,
                    None => self.search.insert(Search::open(drive, account).await?),
                };
                if command == "recent" {
                    js_json(&search.recent(drive, account).await?)
                } else {
                    search.refresh(drive, account).await?;
                    Ok(JsValue::NULL)
                }
            }
            "reveal" => {
                let id = field(&data, "id")?;
                let search = self.search.as_ref().ok_or(DATA)?;
                let account = self
                    .account
                    .as_mut()
                    .ok_or(Error::Message("Sign in to continue."))?;
                let drive = open_drive(&mut self.drive, account).await?;
                let chain = search.location(&drive.root().id, id)?;
                js_json(&drive.reveal(&mut account.session, &chain).await?)
            }
            "sharedWithMe" | "invitations" | "invitationAccept" | "invitationReject"
            | "leaveShare" | "openShare" | "sharedByMe" | "devices" => {
                let account = self
                    .account
                    .as_mut()
                    .ok_or(Error::Message("Sign in to continue."))?;
                match command {
                    "sharedWithMe" => js_json(&members::shared_with_me(account).await?),
                    "devices" => js_json(&members::devices(account).await?),
                    "sharedByMe" => {
                        let drive = open_drive(&mut self.drive, account).await?;
                        js_json(&members::shared_by_me(account, drive).await?)
                    }
                    "invitations" => js_json(&members::invitations(account).await?),
                    "invitationAccept" => {
                        members::accept(account, field(&data, "id")?).await?;
                        Ok(JsValue::NULL)
                    }
                    "invitationReject" => {
                        members::reject(account, field(&data, "id")?).await?;
                        Ok(JsValue::NULL)
                    }
                    "leaveShare" => {
                        members::leave(
                            account,
                            field(&data, "share")?,
                            field(&data, "membership")?,
                        )
                        .await?;
                        Ok(JsValue::NULL)
                    }
                    _ => {
                        let mut drive =
                            members::open_share(account, field(&data, "share")?).await?;
                        let listing = drive.browse(&mut account.session, None).await?;
                        self.shared = Some(drive);
                        js_json(&listing)
                    }
                }
            }
            command => {
                let space = data["space"].as_str().map(str::to_owned);
                let (drive, account) = self.drive_and_account(space.as_deref()).await?;
                match command {
                    "browse" => js_json(
                        &drive
                            .browse(&mut account.session, data["id"].as_str())
                            .await?,
                    ),
                    "link" => js_json(&drive.public_link(account, field(&data, "id")?).await?),
                    "linkCreate" => js_json(
                        &drive
                            .create_public_link(account, field(&data, "id")?)
                            .await?,
                    ),
                    "linkUpdate" => js_json(
                        &drive
                            .update_public_link(account, field(&data, "id")?, &data)
                            .await?,
                    ),
                    "members" => js_json(&drive.members(account, &data).await?),
                    "invite" => js_json(&drive.invite(account, &data).await?),
                    "memberChange" => {
                        drive.change_member(account, &data).await?;
                        Ok(JsValue::NULL)
                    }
                    "editorsCanShare" => {
                        drive.set_editors_can_share(account, &data).await?;
                        Ok(JsValue::NULL)
                    }
                    "unshare" => {
                        drive.unshare(account, &data).await?;
                        Ok(JsValue::NULL)
                    }
                    "linkDelete" => {
                        drive
                            .delete_public_link(account, field(&data, "id")?)
                            .await?;
                        Ok(JsValue::NULL)
                    }
                    "trash" => js_json(&drive.trash(account).await?),
                    "hiddenTrash" => js_json(&drive.hidden_trash(account).await?),
                    "timeline" => js_json(&drive.timeline(&mut account.session).await?),
                    "captureTime" => {
                        drive
                            .set_capture_time(
                                &mut account.session,
                                field(&data, "id")?,
                                data["captured"]
                                    .as_i64()
                                    .ok_or(Error::Message("captured is missing"))?,
                            )
                            .await?;
                        Ok(JsValue::NULL)
                    }
                    "favorite" => {
                        drive
                            .set_favorite(
                                &mut account.session,
                                field(&data, "id")?,
                                data["favorite"].as_bool().unwrap_or(true),
                            )
                            .await?;
                        Ok(JsValue::NULL)
                    }
                    "move" | "copy" => {
                        drive.relocate(account, command, &data).await?;
                        Ok(JsValue::NULL)
                    }
                    "mkdir" => {
                        drive
                            .mkdir(&mut account.writer(), field(&data, "name")?)
                            .await?;
                        Ok(JsValue::NULL)
                    }
                    "rename" => {
                        drive
                            .rename(
                                &mut account.writer(),
                                field(&data, "id")?,
                                field(&data, "name")?,
                            )
                            .await?;
                        Ok(JsValue::NULL)
                    }
                    "remove" | "restore" | "delete" => {
                        let ids: Vec<String> = match data["ids"].take() {
                            Value::Null => vec![field(&data, "id")?.to_owned()],
                            ids => serde_json::from_value(ids)?,
                        };
                        js_json(
                            &json!({"failed": drive.change_trash(account, command, &ids).await?}),
                        )
                    }
                    "emptyTrash" => {
                        drive.empty_trash(account).await?;
                        Ok(JsValue::NULL)
                    }
                    "ensureFolder" => js_json(&json!({"id": drive
                        .ensure_folder(&mut account.writer(), data["parent"].as_str(), field(&data, "name")?)
                        .await?})),
                    "revisions" => js_json(
                        &drive
                            .revisions(&mut account.session, field(&data, "id")?)
                            .await?,
                    ),
                    "revisionRestore" | "revisionDelete" => {
                        drive
                            .change_revision(
                                &mut account.session,
                                command,
                                field(&data, "id")?,
                                field(&data, "revision")?,
                            )
                            .await?;
                        Ok(JsValue::NULL)
                    }
                    "albums" => js_json(
                        &drive
                            .albums(
                                &mut account.session,
                                data["hidden"].as_bool().unwrap_or(false),
                            )
                            .await?,
                    ),
                    "albumHide" => js_json(
                        &drive
                            .set_album_hidden(
                                &mut account.session,
                                field(&data, "id")?,
                                data["hidden"].as_bool().unwrap_or(true),
                            )
                            .await?,
                    ),
                    "album" => js_json(
                        &drive
                            .album(&mut account.session, field(&data, "id")?)
                            .await?,
                    ),
                    "albumCreate" => js_json(
                        &json!({"id": drive.create_album(account, field(&data, "name")?).await?}),
                    ),
                    "albumRename" => {
                        drive
                            .rename_album(account, field(&data, "id")?, field(&data, "name")?)
                            .await?;
                        Ok(JsValue::NULL)
                    }
                    "albumDelete" => {
                        drive.delete_album(account, field(&data, "id")?).await?;
                        Ok(JsValue::NULL)
                    }
                    "albumAdd" | "albumRemove" => {
                        let album = field(&data, "id")?.to_owned();
                        let ids: Vec<String> = serde_json::from_value(data["photos"].take())?;
                        let failed = if command == "albumAdd" {
                            drive.add_to_album(account, &album, &ids).await?
                        } else {
                            drive
                                .remove_from_album(&mut account.session, &album, &ids)
                                .await?
                        };
                        js_json(&json!({"failed": failed}))
                    }
                    "thumbnails" => {
                        let ids: Vec<String> = serde_json::from_value(data["ids"].take())?;
                        Ok(drive.thumbnails(&mut account.session, &ids).await?.into())
                    }
                    _ => Err(DATA),
                }
            }
        }
    }

    /// Block-by-block transfers. Returns `None` for other commands.
    async fn transfer(&mut self, command: &str, payload: &JsValue) -> Result<Option<JsValue>> {
        let handle = || {
            Reflect::get(payload, &"handle".into())
                .ok()
                .and_then(|value| value.as_f64())
                .map(|value| value as u32)
                .ok_or(DATA)
        };
        let value = match command {
            "uploadStart" => {
                let spec = UploadSpec {
                    name: text(payload, "name").ok_or(DATA)?,
                    size: number(payload, "size").ok_or(DATA)? as u64,
                    mime: text(payload, "mime").unwrap_or_default(),
                    modified: number(payload, "modified").map(|value| value as i64),
                    folder: text(payload, "folder"),
                    replace: text(payload, "replace"),
                    thumbnail: Reflect::get(payload, &"thumbnail".into())
                        .ok()
                        .and_then(|value| value.dyn_into::<js_sys::Uint8Array>().ok())
                        .map(|bytes| bytes.to_vec()),
                };
                let upload = if let Some(visitor) = self.visitor.as_mut() {
                    visitor.upload_start(spec).await?
                } else {
                    let (drive, account) = self
                        .drive_and_account(text(payload, "space").as_deref())
                        .await?;
                    drive.upload_start(&mut account.writer(), spec).await?
                };
                let id = self.jobs.add(Job::Upload(Box::new(upload)));
                JsValue::from_f64(f64::from(id))
            }
            "uploadBlock" => {
                let id = handle()?;
                let bytes: js_sys::Uint8Array = Reflect::get(payload, &"bytes".into())
                    .map_err(|_| DATA)?
                    .dyn_into()
                    .map_err(|_| DATA)?;
                let bytes = zeroize::Zeroizing::new(bytes.to_vec());
                let mut writer = writer(&mut self.visitor, &mut self.account)?;
                let Some(Job::Upload(upload)) = self.jobs.get_mut(id) else {
                    return Err(DATA);
                };
                match upload.block(&mut writer, &bytes).await {
                    Ok(progress) => JsValue::from_f64(progress),
                    Err(error) => {
                        if let Some(Job::Upload(upload)) = self.jobs.take(id) {
                            upload.abort(&mut writer).await;
                        }
                        return Err(error);
                    }
                }
            }
            "uploadFinish" | "uploadAbort" => {
                let mut writer = writer(&mut self.visitor, &mut self.account)?;
                let Some(Job::Upload(upload)) = self.jobs.take(handle()?) else {
                    return Err(DATA);
                };
                if command == "uploadFinish" {
                    upload.finish(&mut writer).await?;
                } else {
                    upload.abort(&mut writer).await;
                }
                JsValue::NULL
            }
            "treeStart" => {
                let _signal = crate::api::TransferSignal::from_payload(payload);
                let ids: Vec<String> = Reflect::get(payload, &"ids".into())
                    .map(|ids| {
                        js_sys::Array::from(&ids)
                            .iter()
                            .filter_map(|id| id.as_string())
                            .collect()
                    })
                    .map_err(|_| DATA)?;
                let (volume_path, entries) = if let Some(visitor) = self.visitor.as_mut() {
                    let (drive, session) = visitor.folder()?;
                    (drive.volume_path(), drive.walk(session, &ids).await?)
                } else {
                    let (drive, account) = self
                        .drive_and_account(text(payload, "space").as_deref())
                        .await?;
                    (
                        drive.volume_path(),
                        drive.walk(&mut account.session, &ids).await?,
                    )
                };
                let mut rows = Vec::with_capacity(entries.len());
                for entry in entries {
                    let token = entry.file.map(|(entry, link, parent)| {
                        self.jobs.add(Job::Pending(Box::new((
                            volume_path.clone(),
                            entry,
                            link,
                            parent,
                        ))))
                    });
                    rows.push(
                        json!({"path": entry.path, "modified": entry.modified, "token": token}),
                    );
                }
                js_json(&Value::Array(rows))?
            }
            "downloadStart" => {
                let progressive = Reflect::get(payload, &"progressive".into())
                    .ok()
                    .and_then(|value| value.as_bool())
                    .unwrap_or(false);
                let token = number(payload, "token");
                let download = if let (Some(visitor), Some(token)) = (self.visitor.as_mut(), token)
                {
                    // A file of a visitor's folder archive.
                    let Some(Job::Pending(pending)) = self.jobs.take(token as u32) else {
                        return Err(DATA);
                    };
                    let (volume_path, entry, link, parent) = *pending;
                    let fetched = prepare(
                        &mut visitor.session,
                        &volume_path,
                        &entry,
                        &link,
                        &parent,
                        None,
                    )
                    .await?;
                    fetched.verify_anonymous(false)?;
                    fetched
                } else if let Some(visitor) = self.visitor.as_mut() {
                    visitor
                        .prepare(&text(payload, "id").ok_or(DATA)?, progressive)
                        .await?
                } else if let Some(token) = token {
                    let Some(Job::Pending(pending)) = self.jobs.take(token as u32) else {
                        return Err(DATA);
                    };
                    let (volume_path, entry, link, parent) = *pending;
                    let account = self
                        .account
                        .as_mut()
                        .ok_or(Error::Message("Sign in to continue."))?;
                    let fetched = prepare(
                        &mut account.session,
                        &volume_path,
                        &entry,
                        &link,
                        &parent,
                        None,
                    )
                    .await?;
                    fetched.verify(account).await?;
                    fetched
                } else {
                    let id = text(payload, "id").ok_or(DATA)?;
                    let revision = text(payload, "revision");
                    let (drive, account) = self
                        .drive_and_account(text(payload, "space").as_deref())
                        .await?;
                    let fetched = drive
                        .prepare_download(&mut account.session, &id, revision.as_deref())
                        .await?;
                    fetched.verify(account).await?;
                    fetched
                };
                let summary = json!({
                    "name": download.name, "size": download.size(), "blocks": download.blocks(),
                    "plainSize": download.plain_size(),
                });
                let id = self.jobs.add(Job::Download(Box::new(download)));
                let mut summary = summary;
                summary["handle"] = id.into();
                js_json(&summary)?
            }
            "downloadBlock" => {
                let id = handle()?;
                let position = number(payload, "index").ok_or(DATA)? as usize;
                let session = match (self.visitor.as_mut(), self.account.as_mut()) {
                    (Some(visitor), _) => &mut visitor.session,
                    (None, Some(account)) => &mut account.session,
                    (None, None) => return Err(Error::Message("Sign in to continue.")),
                };
                let Some(Job::Download(download)) = self.jobs.get_mut(id) else {
                    return Err(DATA);
                };
                let plain = download.block(session, position).await?;
                js_sys::Uint8Array::from(&plain[..]).into()
            }
            "downloadEnd" => {
                self.jobs.take(handle()?);
                JsValue::NULL
            }
            _ => return Ok(None),
        };
        Ok(Some(value))
    }

    async fn drive_and_account(
        &mut self,
        space: Option<&str>,
    ) -> Result<(&mut Drive, &mut Account)> {
        let account = self
            .account
            .as_mut()
            .ok_or(Error::Message("Sign in to continue."))?;
        if space == Some("photos") {
            if self.photos.is_none() {
                self.photos = Some(Drive::open_photos(account).await?);
            }
            return Ok((self.photos.as_mut().ok_or(DATA)?, account));
        }
        if space == Some("shared") {
            let drive = self
                .shared
                .as_mut()
                .ok_or(Error::Message("Open the shared item again."))?;
            return Ok((drive, account));
        }
        Ok((open_drive(&mut self.drive, account).await?, account))
    }
}

fn text(payload: &JsValue, key: &str) -> Option<String> {
    Reflect::get(payload, &key.into())
        .ok()
        .and_then(|value| value.as_string())
        .filter(|value| !value.is_empty())
}

fn number(payload: &JsValue, key: &str) -> Option<f64> {
    Reflect::get(payload, &key.into())
        .ok()
        .and_then(|value| value.as_f64())
}

/// Transfers in progress, by handle.
#[derive(Default)]
struct Jobs {
    next: u32,
    running: HashMap<u32, Job>,
}

enum Job {
    Upload(Box<Upload>),
    Download(Box<Download>),
    /// A file found by `treeStart`, not yet opened.
    Pending(Box<(String, Value, drive::Link, crypto::PrivateKey)>),
}

impl Jobs {
    fn add(&mut self, job: Job) -> u32 {
        self.next = self.next.wrapping_add(1);
        self.running.insert(self.next, job);
        self.next
    }

    fn get_mut(&mut self, id: u32) -> Option<&mut Job> {
        self.running.get_mut(&id)
    }

    fn take(&mut self, id: u32) -> Option<Job> {
        self.running.remove(&id)
    }
}

async fn open_drive<'a>(
    drive: &'a mut Option<Drive>,
    account: &mut Account,
) -> Result<&'a mut Drive> {
    if drive.is_none() {
        *drive = Some(Drive::open(account).await?);
    }
    drive.as_mut().ok_or(DATA)
}
