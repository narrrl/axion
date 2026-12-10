use js_sys::{JSON, Uint8Array};
use serde::Deserialize;
use serde_json::{Value, json};
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;
use web_sys::{
    Blob, DedicatedWorkerGlobalScope, FormData, Request, RequestCredentials, RequestInit,
    RequestRedirect, Response, Url,
};
use zeroize::Zeroizing;

use crate::crypto;

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}")]
    Message(&'static str),
    #[error("{0}")]
    Owned(String),
    #[error("The server rejected the request ({code}).")]
    Api { status: u16, code: u64 },
    #[error("The server returned an unexpected response.")]
    Decode(#[from] serde_json::Error),
    #[error("Encrypted data could not be opened or verified.")]
    Crypto(#[from] crypto::CryptoError),
}

impl Error {
    pub fn status(&self, status: u16) -> bool {
        matches!(self, Self::Api { status: actual, .. } if *actual == status)
    }

    pub fn code(&self, code: u64) -> bool {
        matches!(self, Self::Api { code: actual, .. } if *actual == code)
    }
}

pub const NETWORK: Error =
    Error::Message("Could not reach this instance. Check your connection and try again.");
pub const DATA: Error = Error::Message("The server returned incomplete or unexpected data.");

pub fn worker() -> DedicatedWorkerGlobalScope {
    js_sys::global().unchecked_into()
}

pub fn js_json(value: &Value) -> Result<JsValue> {
    JSON::parse(&value.to_string()).map_err(|_| DATA)
}

pub fn value<'de, T: Deserialize<'de>>(json: &'de Value) -> Result<T> {
    Ok(T::deserialize(json)?)
}

pub fn field<'a>(json: &'a Value, key: &str) -> Result<&'a str> {
    json[key].as_str().ok_or(DATA)
}

pub fn array<'a>(json: &'a Value, key: &str) -> Result<&'a [Value]> {
    json[key].as_array().map(Vec::as_slice).ok_or(DATA)
}

pub fn component(id: &str) -> String {
    js_sys::encode_uri_component(id)
        .as_string()
        .unwrap_or_default()
}

pub struct Session {
    pub uid: String,
    access: Zeroizing<String>,
    refresh: Zeroizing<String>,
    /// Counts token refreshes, so the worker knows when the saved copy of
    /// the refresh token is stale.
    pub generation: u32,
}

impl Session {
    pub fn from_json(json: &Value) -> Result<Self> {
        Ok(Self {
            uid: field(json, "UID")?.to_owned(),
            access: Zeroizing::new(field(json, "AccessToken")?.to_owned()),
            refresh: Zeroizing::new(field(json, "RefreshToken")?.to_owned()),
            generation: 0,
        })
    }

    /// A saved session to bring back with [`refresh`](Self::refresh).
    pub fn resumed(uid: String, refresh: Zeroizing<String>) -> Self {
        Self {
            uid,
            access: Zeroizing::default(),
            refresh,
            generation: 0,
        }
    }

    pub fn refresh_token(&self) -> &str {
        &self.refresh
    }

    pub fn access_token(&self) -> &str {
        &self.access
    }

    /// Trades the refresh token for new tokens.
    pub async fn refresh(&mut self) -> Result<()> {
        let refreshed = json_request(
            "POST",
            "/auth/v4/refresh",
            Some(&json!({"GrantType": "refresh_token", "RefreshToken": self.refresh.as_str()})),
            Some(&self.uid),
            None,
        )
        .await
        .map_err(|error| {
            if error.status(401) || error.status(422) {
                Error::Message("Your session expired. Sign out and sign in again.")
            } else {
                error
            }
        })?;
        let generation = self.generation + 1;
        *self = Self::from_json(&refreshed)?;
        self.generation = generation;
        Ok(())
    }

    /// A new session forked from the saved session `uid` with its refresh
    /// token, which stays valid (`axion/v1/sessions/fork`).
    pub async fn fork(uid: &str, refresh: &str) -> Result<Self> {
        let forked = json_request(
            "POST",
            "/axion/v1/sessions/fork",
            Some(&json!({"RefreshToken": refresh})),
            Some(uid),
            None,
        )
        .await
        .map_err(|error| {
            if error.status(401) || error.status(422) {
                Error::Message("This browser is no longer signed in. Sign in again.")
            } else {
                error
            }
        })?;
        Self::from_json(&forked)
    }

    /// A public link visitor's session. It has no refresh token; the
    /// visitor opens the link again instead.
    pub fn anonymous(json: &Value) -> Result<Self> {
        Ok(Self {
            uid: field(json, "UID")?.to_owned(),
            access: Zeroizing::new(field(json, "AccessToken")?.to_owned()),
            refresh: Zeroizing::default(),
            generation: 0,
        })
    }

    pub async fn call(&mut self, method: &str, path: &str, body: Option<&Value>) -> Result<Value> {
        let response = json_request(method, path, body, Some(&self.uid), Some(&self.access)).await;
        if response.as_ref().is_err_and(|error| error.status(401)) {
            if self.refresh.is_empty() {
                return Err(Error::Message(
                    "This link’s session ended. Reload the page to open it again.",
                ));
            }
            self.refresh().await?;
            return json_request(method, path, body, Some(&self.uid), Some(&self.access)).await;
        }
        response
    }

    pub async fn locked(&self, method: &str, path: &str, body: Option<&Value>) -> Result<Value> {
        json_request(method, path, body, Some(&self.uid), Some(&self.access)).await
    }
}

pub async fn json_request(
    method: &str,
    path: &str,
    body: Option<&Value>,
    uid: Option<&str>,
    access: Option<&str>,
) -> Result<Value> {
    let body = body.map(|value| JsValue::from_str(&value.to_string()));
    let mut headers = vec![("x-pm-appversion", "web-psh@0.1.0")];
    if body.is_some() {
        headers.push(("content-type", "application/json"));
    }
    if let Some(uid) = uid {
        headers.push(("x-pm-uid", uid));
    }
    let bearer = access.map(|token| Zeroizing::new(format!("Bearer {token}")));
    if let Some(bearer) = &bearer {
        headers.push(("authorization", bearer));
    }
    let response = fetch(method, path, body.as_ref(), &headers).await?;
    if let Ok(Some(date)) = response.headers().get("Date") {
        crypto::note_server_date(&date);
    }
    let status = response.status();
    let success = response.ok();
    let body = JsFuture::from(response.text().map_err(|_| NETWORK)?)
        .await
        .map_err(|_| NETWORK)?
        .as_string()
        .ok_or(DATA)?;
    let json: Value = match serde_json::from_str(&body) {
        Ok(value) => value,
        Err(_) if !success => return Err(Error::Api { status, code: 0 }),
        Err(error) => return Err(error.into()),
    };
    let code = json["Code"].as_u64().unwrap_or(0);
    if success && matches!(code, 1000 | 1001) {
        Ok(json)
    } else {
        Err(match (status, code) {
            (_, 200_001) => Error::Message("This account is out of storage space."),
            (429, _) => Error::Message("Too many requests. Wait a moment and try again."),
            _ => Error::Api { status, code },
        })
    }
}

/// Storage for this server is mounted on the API origin, even when the
/// advertised public URL differs from the browser's LAN/reverse-proxy URL.
pub async fn storage(method: &str, grant: &Value, bytes: Option<&[u8]>) -> Result<Response> {
    let url = Url::new(field(grant, "BareURL")?).map_err(|_| DATA)?;
    let path = url.pathname();
    if path
        .strip_prefix("/storage/blocks/")
        .is_none_or(|id| id.is_empty() || id.contains('/'))
    {
        return Err(DATA);
    }
    let body = if let Some(bytes) = bytes {
        let form = FormData::new().map_err(|_| NETWORK)?;
        form.append_with_blob_and_filename("Block", &blob(bytes)?, "block")
            .map_err(|_| NETWORK)?;
        Some(JsValue::from(form))
    } else {
        None
    };
    let response = fetch(
        method,
        &path,
        body.as_ref(),
        &[("pm-storage-token", field(grant, "Token")?)],
    )
    .await?;
    if response.ok() {
        Ok(response)
    } else {
        Err(Error::Api {
            status: response.status(),
            code: 0,
        })
    }
}

pub fn blob(bytes: &[u8]) -> Result<Blob> {
    let parts = js_sys::Array::of1(&Uint8Array::from(bytes));
    Blob::new_with_u8_array_sequence(&parts).map_err(|_| DATA)
}

thread_local! {
    static TRANSFER_SIGNAL: std::cell::RefCell<Option<web_sys::AbortSignal>> = const { std::cell::RefCell::new(None) };
}

/// Only one worker command owns the client at a time. Clear its signal on
/// every return path so later commands can use the session normally.
pub struct TransferSignal;

impl TransferSignal {
    pub fn from_payload(payload: &JsValue) -> Self {
        let signal = js_sys::Reflect::get(payload, &"signal".into())
            .ok()
            .and_then(|value| value.dyn_into().ok());
        TRANSFER_SIGNAL.set(signal);
        Self
    }
}

impl Drop for TransferSignal {
    fn drop(&mut self) {
        TRANSFER_SIGNAL.set(None);
    }
}

/// Fails once the page cancelled the running transfer. Long loops check it
/// between blocks; requests in flight are aborted through the same signal.
pub fn check_cancelled() -> Result<()> {
    let aborted = TRANSFER_SIGNAL
        .with_borrow(|signal| signal.as_ref().is_some_and(|signal| signal.aborted()));
    if aborted {
        Err(Error::Message("Cancelled."))
    } else {
        Ok(())
    }
}

async fn fetch(
    method: &str,
    path: &str,
    body: Option<&JsValue>,
    headers: &[(&str, &str)],
) -> Result<Response> {
    let options = RequestInit::new();
    options.set_method(method);
    if method == "GET" {
        TRANSFER_SIGNAL.with_borrow(|signal| options.set_signal(signal.as_ref()));
    }
    options.set_credentials(RequestCredentials::Omit);
    options.set_redirect(RequestRedirect::Error);
    if let Some(body) = body {
        options.set_body(body);
    }
    let request = Request::new_with_str_and_init(path, &options).map_err(|_| NETWORK)?;
    for (name, value) in headers {
        request.headers().set(name, value).map_err(|_| NETWORK)?;
    }
    JsFuture::from(worker().fetch_with_request(&request))
        .await
        .map_err(|_| NETWORK)?
        .dyn_into()
        .map_err(|_| NETWORK)
}
