//! Client for proton-drive-selfhosted's `x/v1` extensions.
//!
//! Apps keep talking to the Proton API through `proton-sdk`; this crate adds
//! what only a self-hosted instance offers, over the same session:
//!
//! - [`SelfHosted::probe`] asks `x/v1/capabilities`. Proton answers it with
//!   an error, so `None` means "not self-hosted, keep extensions off".
//! - [`SelfHosted::event_stream`] opens `x/v1/events/stream` and yields a
//!   [`VolumeEventNotice`] whenever a watched volume has new events, so apps
//!   pull `v2/volumes/{id}/events/{cursor}` when told instead of polling. It
//!   reconnects on its own and refreshes the session's tokens when needed.
//! - The search-index calls sync an app's encrypted index blobs.
//!
//! ```no_run
//! # async fn demo(session: &proton_sdk::ProtonApiSession) -> Result<(), psh_client::Error> {
//! use futures_util::StreamExt;
//! if let Some(server) = psh_client::SelfHosted::probe(session.http()).await? {
//!     if server.supports(psh_client::features::EVENTS_STREAM) {
//!         let mut notices = server.event_stream(vec!["volume-id".into()]);
//!         while let Some(notice) = notices.next().await {
//!             let notice = notice?;
//!             // Pull v2/volumes/{notice.volume_id}/events/{cursor} now.
//!         }
//!     }
//! }
//! # Ok(()) }
//! ```

use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use futures_util::{Stream, StreamExt};
use proton_sdk::ProtonError;
use proton_sdk::http::ApiHttpClient;
use serde::Deserialize;
use tokio::sync::mpsc;

use psh_wire::extensions::{
    PutSearchIndexRequest, PutSearchIndexResponse, SearchIndexResponse, SearchIndexesResponse,
};
pub use psh_wire::extensions::{SearchIndexInfo, VolumeEventNotice};

/// Feature names from `x/v1/capabilities` this crate has calls for.
pub mod features {
    pub const SEARCH_INDEXES: &str = "x.search-indexes";
    pub const ACCOUNT_PROFILE: &str = "x.account-profile";
    pub const EVENTS_STREAM: &str = "x.events-stream";
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The API call failed; see the SDK error.
    #[error(transparent)]
    Proton(#[from] ProtonError),
    /// Opening the event stream failed at the transport level.
    #[error("event stream: {0}")]
    Transport(#[from] reqwest::Error),
    /// The server refused the event stream (bad volume, no access).
    #[error("event stream refused with HTTP {0}")]
    Refused(u16),
    /// The server sent data this client does not understand.
    #[error("invalid response: {0}")]
    Invalid(String),
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

/// `x/v1/capabilities` as the server describes itself.
#[derive(Debug, Clone, Deserialize)]
pub struct Capabilities {
    #[serde(rename = "Server")]
    pub server: String,
    #[serde(rename = "Version")]
    pub version: String,
    #[serde(rename = "Features")]
    pub features: Vec<String>,
}

/// A session on a self-hosted instance, with its extensions.
#[derive(Clone)]
pub struct SelfHosted {
    http: ApiHttpClient,
    capabilities: Capabilities,
}

impl std::fmt::Debug for SelfHosted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SelfHosted")
            .field("capabilities", &self.capabilities)
            .finish_non_exhaustive()
    }
}

impl SelfHosted {
    /// Ask the server for its extensions. `None` when it has none, as
    /// Proton itself.
    pub async fn probe(http: &ApiHttpClient) -> Result<Option<Self>> {
        match http.get::<Capabilities>("x/v1/capabilities").await {
            Ok(capabilities) => Ok(Some(Self {
                http: http.clone(),
                capabilities,
            })),
            Err(ProtonError::Api(_)) => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    pub fn capabilities(&self) -> &Capabilities {
        &self.capabilities
    }

    /// Whether the server names `feature` (see [`features`]).
    pub fn supports(&self, feature: &str) -> bool {
        self.capabilities.features.iter().any(|f| f == feature)
    }

    // ---- Search indexes -----------------------------------------------------

    /// The user's indexes, without content, and the limits.
    pub async fn search_indexes(&self) -> Result<SearchIndexesResponse> {
        Ok(self.http.get("x/v1/search-indexes").await?)
    }

    /// One index and its content, or `None` when it does not exist.
    pub async fn search_index(&self, name: &str) -> Result<Option<(SearchIndexInfo, Vec<u8>)>> {
        match self
            .http
            .get::<SearchIndexResponse>(&format!("x/v1/search-indexes/{name}"))
            .await
        {
            Ok(response) => {
                let data = BASE64
                    .decode(response.data)
                    .map_err(|e| Error::Invalid(e.to_string()))?;
                Ok(Some((response.index, data)))
            }
            Err(ProtonError::Api(error))
                if error.http_status == 404 || error.http_status == 422 =>
            {
                Ok(None)
            }
            Err(error) => Err(error.into()),
        }
    }

    /// Write an index. `revision` is the one last read, 0 to create it; a
    /// stale revision fails with code `2000`, and the caller re-reads and
    /// merges.
    pub async fn put_search_index(
        &self,
        name: &str,
        revision: i64,
        data: &[u8],
    ) -> Result<SearchIndexInfo> {
        let response: PutSearchIndexResponse = self
            .http
            .put(
                &format!("x/v1/search-indexes/{name}"),
                &PutSearchIndexRequest {
                    revision,
                    data: BASE64.encode(data),
                },
            )
            .await?;
        Ok(response.index)
    }

    /// Delete an index, only if still at `revision` when given.
    pub async fn delete_search_index(&self, name: &str, revision: Option<i64>) -> Result<()> {
        let path = match revision {
            Some(revision) => format!("x/v1/search-indexes/{name}?Revision={revision}"),
            None => format!("x/v1/search-indexes/{name}"),
        };
        let _: serde_json::Value = self.http.delete(&path).await?;
        Ok(())
    }

    // ---- Event push ---------------------------------------------------------

    /// Notices for `volumes` (at most 32), until the stream is dropped.
    ///
    /// The first notice per volume after each (re)connect names its current
    /// latest event, so a notice can repeat an ID the app already has; treat
    /// each as "pull if your cursor differs". Transport failures reconnect
    /// with backoff; an expired access token is refreshed through the SDK.
    /// A refusal (unknown volume, lost access) ends the stream with
    /// [`Error::Refused`].
    pub fn event_stream(&self, volumes: Vec<String>) -> EventStream {
        let (sender, receiver) = mpsc::channel(64);
        let task = tokio::spawn(run_stream(self.http.clone(), volumes, sender));
        EventStream { receiver, task }
    }
}

/// Notices from [`SelfHosted::event_stream`]. Dropping it closes the
/// connection.
#[derive(Debug)]
pub struct EventStream {
    receiver: mpsc::Receiver<Result<VolumeEventNotice>>,
    task: tokio::task::JoinHandle<()>,
}

impl Stream for EventStream {
    type Item = Result<VolumeEventNotice>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.receiver.poll_recv(cx)
    }
}

impl Drop for EventStream {
    fn drop(&mut self) {
        self.task.abort();
    }
}

const MIN_BACKOFF: Duration = Duration::from_secs(1);
const MAX_BACKOFF: Duration = Duration::from_secs(60);

async fn run_stream(
    http: ApiHttpClient,
    volumes: Vec<String>,
    sender: mpsc::Sender<Result<VolumeEventNotice>>,
) {
    let client = match reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .build()
    {
        Ok(client) => client,
        Err(error) => {
            let _ = sender.send(Err(error.into())).await;
            return;
        }
    };
    let config = http.config();
    let url = format!(
        "{}/x/v1/events/stream?Volumes={}",
        config.base_url.trim_end_matches('/'),
        volumes.join(",")
    );
    let mut backoff = MIN_BACKOFF;
    let mut refreshed = false;
    loop {
        let token = http.current_tokens().await.access_token;
        let response = client
            .get(&url)
            .header("x-pm-appversion", &config.app_version)
            .header("x-pm-uid", http.session_id().as_str())
            .header("Authorization", format!("Bearer {token}"))
            .header("Accept", "text/event-stream")
            .send()
            .await;
        match response {
            Ok(response) if response.status().is_success() => {
                backoff = MIN_BACKOFF;
                refreshed = false;
                if !forward(response, &sender).await {
                    return;
                }
                // The server ended the stream (after an hour, or because the
                // session ended); reconnect.
                continue;
            }
            Ok(response) if response.status() == 401 && !refreshed => {
                // Any authenticated SDK call refreshes the tokens on a 401.
                refreshed = true;
                let _ = http.get::<serde_json::Value>("x/v1/capabilities").await;
                continue;
            }
            Ok(response) if response.status() == 429 || response.status().is_server_error() => {
                tracing::debug!(status = %response.status(), "event stream unavailable");
            }
            Ok(response) => {
                let _ = sender
                    .send(Err(Error::Refused(response.status().as_u16())))
                    .await;
                return;
            }
            Err(error) => tracing::debug!(%error, "event stream transport error"),
        }
        if sender.is_closed() {
            return;
        }
        tokio::time::sleep(backoff).await;
        backoff = (backoff * 2).min(MAX_BACKOFF);
    }
}

/// Forward a response's `volume` frames. `false` once nobody listens.
async fn forward(
    response: reqwest::Response,
    sender: &mpsc::Sender<Result<VolumeEventNotice>>,
) -> bool {
    let mut body = response.bytes_stream();
    let mut buffer = String::new();
    while let Some(chunk) = body.next().await {
        let Ok(chunk) = chunk else {
            return !sender.is_closed();
        };
        buffer.push_str(&String::from_utf8_lossy(&chunk).replace('\r', ""));
        while let Some(end) = buffer.find("\n\n") {
            let frame: String = buffer.drain(..end + 2).collect();
            if let Some(notice) = parse_frame(&frame)
                && sender.send(Ok(notice)).await.is_err()
            {
                return false;
            }
        }
    }
    !sender.is_closed()
}

/// A `volume` frame's notice; `None` for comments and other events.
fn parse_frame(frame: &str) -> Option<VolumeEventNotice> {
    let mut event = None;
    let mut data = String::new();
    for line in frame.lines() {
        if let Some(value) = line.strip_prefix("event:") {
            event = Some(value.trim());
        } else if let Some(value) = line.strip_prefix("data:") {
            data.push_str(value.strip_prefix(' ').unwrap_or(value));
        }
    }
    (event == Some("volume"))
        .then(|| serde_json::from_str(&data).ok())
        .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_parse_and_comments_are_skipped() {
        let notice = parse_frame("event: volume\ndata: {\"VolumeID\":\"v\",\"EventID\":\"e\"}\n\n");
        assert_eq!(
            notice,
            Some(VolumeEventNotice {
                volume_id: "v".into(),
                event_id: "e".into()
            })
        );
        assert_eq!(parse_frame(":\n\n"), None);
        assert_eq!(parse_frame("event: other\ndata: {}\n\n"), None);
    }
}
