mod account;
mod drive;
mod public;
mod search;
mod sharing;
mod signup;
mod transfer;

use std::cell::RefCell;

use js_sys::{JSON, Reflect};
use serde_json::{Value, json};
use wasm_bindgen::{JsCast, JsValue, prelude::wasm_bindgen};
use web_sys::File;

use crate::api::{DATA, Error, Result, field, js_json};

use self::account::{Account, Pending};
use self::drive::Drive;
use self::public::Visitor;
use self::search::Search;

#[derive(Default)]
struct Client {
    pending: Option<Pending>,
    account: Option<Account>,
    drive: Option<Drive>,
    /// Set instead of an account on a public link page.
    visitor: Option<Visitor>,
    /// Built or loaded on the first search.
    search: Option<Search>,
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

impl Client {
    async fn execute(&mut self, command: &str, payload: JsValue) -> Result<JsValue> {
        if command == "upload" {
            let file: File = payload.dyn_into().map_err(|_| DATA)?;
            let (drive, account) = self.drive_and_account().await?;
            drive.upload(account, &file).await?;
            return Ok(JsValue::NULL);
        }
        if matches!(command, "download" | "stream") {
            let _signal = crate::api::TransferSignal::from_payload(&payload);
            // The payload carries the sink function, which JSON would drop.
            let id = Reflect::get(&payload, &"id".into())
                .ok()
                .and_then(|id| id.as_string())
                .ok_or(DATA)?;
            let write: js_sys::Function = Reflect::get(&payload, &"write".into())
                .map_err(|_| DATA)?
                .dyn_into()
                .map_err(|_| DATA)?;
            if let Some(visitor) = self.visitor.as_mut() {
                return Ok(visitor
                    .download(&id, &write, command == "stream")
                    .await?
                    .into());
            }
            let (drive, account) = self.drive_and_account().await?;
            let fetched = drive.prepare_download(&mut account.session, &id).await?;
            fetched.verify(account).await?;
            return Ok(fetched.deliver(&mut account.session, &write).await?.into());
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
                    data["modulusKey"].as_str(),
                )
                .await?;
                let listing = visitor.browse(None).await?;
                self.visitor = Some(visitor);
                js_json(&listing)
            }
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
                self.drive = None;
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
                Ok(JsValue::NULL)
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
            command => {
                let (drive, account) = self.drive_and_account().await?;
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
                    "linkDelete" => {
                        drive
                            .delete_public_link(account, field(&data, "id")?)
                            .await?;
                        Ok(JsValue::NULL)
                    }
                    "trash" => js_json(&drive.trash(account).await?),
                    "move" | "copy" => {
                        drive.relocate(account, command, &data).await?;
                        Ok(JsValue::NULL)
                    }
                    "mkdir" => {
                        drive.mkdir(account, field(&data, "name")?).await?;
                        Ok(JsValue::NULL)
                    }
                    "rename" => {
                        drive
                            .rename(account, field(&data, "id")?, field(&data, "name")?)
                            .await?;
                        Ok(JsValue::NULL)
                    }
                    "remove" | "restore" | "delete" => {
                        drive
                            .change_trash(account, command, field(&data, "id")?)
                            .await?;
                        Ok(JsValue::NULL)
                    }
                    _ => Err(DATA),
                }
            }
        }
    }

    async fn drive_and_account(&mut self) -> Result<(&mut Drive, &mut Account)> {
        let account = self
            .account
            .as_mut()
            .ok_or(Error::Message("Sign in to continue."))?;
        Ok((open_drive(&mut self.drive, account).await?, account))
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
