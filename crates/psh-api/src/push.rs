//! Push notifications for volume events: `GET axion/v1/events/stream`.
//!
//! The stream carries no event content, only "volume V's latest event is
//! now E"; clients read the events through the Proton endpoints they
//! already use, with the same access checks. A stream checks its volumes'
//! latest event IDs when a write request on this process succeeds (woken
//! through [`EventPush`], coalesced), and at least every
//! [`POLL_INTERVAL`] for writes made by another process on the same
//! database. It re-authenticates its session on every check and ends when
//! the session does, or after [`MAX_STREAM`]; clients reconnect.

use std::sync::Arc;
use std::time::Duration;

use axum::extract::{Request, State};
use axum::http::Method;
use axum::middleware::Next;
use axum::response::Response;
use tokio::sync::watch;

/// Longest wait between two checks of a stream's volumes.
pub const POLL_INTERVAL: Duration = Duration::from_secs(15);
/// Writes within this window after a wake-up are answered with one check.
pub const COALESCE: Duration = Duration::from_millis(200);
/// A stream ends after this long; the client opens a new one.
pub const MAX_STREAM: Duration = Duration::from_secs(3600);
/// Most volumes one stream watches.
pub const MAX_VOLUMES: usize = 32;

/// Wakes event streams after writes. Cheap to clone.
///
/// A generation counter in a `watch` channel rather than a bare `Notify`,
/// so a write that lands while a stream is busy checking is not lost: the
/// stream sees the counter moved when it next waits.
#[derive(Debug, Clone)]
pub struct EventPush(Arc<watch::Sender<u64>>);

impl Default for EventPush {
    fn default() -> Self {
        Self(Arc::new(watch::Sender::new(0)))
    }
}

impl EventPush {
    /// Wake every stream.
    pub fn wake(&self) {
        self.0
            .send_modify(|generation| *generation = generation.wrapping_add(1));
    }

    /// A handle that waits for wake-ups after this call.
    pub fn subscribe(&self) -> Waker {
        Waker(self.0.subscribe())
    }
}

/// One stream's view of [`EventPush`].
#[derive(Debug)]
pub struct Waker(watch::Receiver<u64>);

impl Waker {
    /// Wait for a wake-up since the last wait, or `timeout`.
    pub async fn wait(&mut self, timeout: Duration) {
        let _ = tokio::time::timeout(timeout, self.0.changed()).await;
        self.0.mark_unchanged();
    }
}

/// Middleware: after a write request that succeeded, wake event streams.
pub async fn wake_after_writes(
    State(push): State<EventPush>,
    request: Request,
    next: Next,
) -> Response {
    let write = !matches!(
        *request.method(),
        Method::GET | Method::HEAD | Method::OPTIONS
    );
    let response = next.run(request).await;
    if write && response.status().is_success() {
        push.wake();
    }
    response
}
