//! Instance events for server plugins (docs/PLUGINS.md, "Server half").
//!
//! Services emit one after the write it describes has committed. An event
//! carries kinds, IDs, counts and account names, never file names or
//! contents, which the server does not know anyway. Emitting never blocks
//! and never fails a request: the sink queues or drops.

use std::sync::Arc;

use serde::Serialize;

use crate::time::UnixTime;

/// Something that happened on the instance.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind")]
pub enum InstanceEvent {
    /// A sign-in completed its password step.
    #[serde(rename = "user.signed-in")]
    SignedIn {
        user: String,
        username: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        address: Option<String>,
    },
    /// A sign-in was refused: wrong password, second factor or unknown
    /// account. `username` is what was typed, normalized.
    #[serde(rename = "user.sign-in-failed")]
    SignInFailed {
        username: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        address: Option<String>,
    },
    /// An account was created, by invite sign-up or by the operator.
    #[serde(rename = "user.created")]
    UserCreated { user: String, username: String },
    /// A user invited someone to a share.
    #[serde(rename = "share.invited")]
    ShareInvited { user: String, invitee: String },
    /// A user made a public link.
    #[serde(rename = "public-link.created")]
    PublicLinkCreated { user: String },
    /// A user's storage use crossed `percent` of their quota.
    #[serde(rename = "quota.threshold")]
    QuotaThreshold {
        user: String,
        username: String,
        percent: u8,
    },
    /// A message was delivered to a mailbox.
    #[serde(rename = "mail.received")]
    MailReceived { user: String },
    /// A scheduled or manual backup finished.
    #[serde(rename = "backup.finished")]
    BackupFinished { bytes: u64 },
    /// A backup failed.
    #[serde(rename = "backup.failed")]
    BackupFailed { reason: String },
}

impl InstanceEvent {
    /// The kind as plugins see it, e.g. `user.signed-in`.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::SignedIn { .. } => "user.signed-in",
            Self::SignInFailed { .. } => "user.sign-in-failed",
            Self::UserCreated { .. } => "user.created",
            Self::ShareInvited { .. } => "share.invited",
            Self::PublicLinkCreated { .. } => "public-link.created",
            Self::QuotaThreshold { .. } => "quota.threshold",
            Self::MailReceived { .. } => "mail.received",
            Self::BackupFinished { .. } => "backup.finished",
            Self::BackupFailed { .. } => "backup.failed",
        }
    }

    /// Every kind, for documentation and manifests.
    pub const KINDS: &'static [&'static str] = &[
        "user.signed-in",
        "user.sign-in-failed",
        "user.created",
        "share.invited",
        "public-link.created",
        "quota.threshold",
        "mail.received",
        "backup.finished",
        "backup.failed",
    ];
}

/// An event with the time it happened.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Stamped {
    pub time: i64,
    #[serde(flatten)]
    pub event: InstanceEvent,
}

/// Where events go. `emit` must return at once.
pub trait EventSink: Send + Sync {
    fn emit(&self, event: Stamped);
}

/// A cheap handle services keep; it does nothing until a sink is set.
#[derive(Clone, Default)]
pub struct Events(Option<Arc<dyn EventSink>>);

impl Events {
    pub fn new(sink: Arc<dyn EventSink>) -> Self {
        Self(Some(sink))
    }

    /// Whether a sink listens; skip work done only for events otherwise.
    pub fn is_on(&self) -> bool {
        self.0.is_some()
    }

    pub fn emit(&self, now: UnixTime, event: InstanceEvent) {
        if let Some(sink) = &self.0 {
            sink.emit(Stamped { time: now.0, event });
        }
    }
}

impl std::fmt::Debug for Events {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(if self.0.is_some() {
            "Events(sink)"
        } else {
            "Events(none)"
        })
    }
}

/// Collects events, for tests.
#[derive(Debug, Default)]
pub struct Recorder(std::sync::Mutex<Vec<Stamped>>);

impl Recorder {
    pub fn take(&self) -> Vec<InstanceEvent> {
        std::mem::take(&mut *self.0.lock().expect("recorder"))
            .into_iter()
            .map(|s| s.event)
            .collect()
    }
}

impl EventSink for Recorder {
    fn emit(&self, event: Stamped) {
        self.0.lock().expect("recorder").push(event);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_serialize_with_their_kind() {
        let event = Stamped {
            time: 5,
            event: InstanceEvent::SignInFailed {
                username: "alice".into(),
                address: None,
            },
        };
        assert_eq!(
            serde_json::to_value(&event).unwrap(),
            serde_json::json!({"time": 5, "kind": "user.sign-in-failed", "username": "alice"})
        );
        assert_eq!(event.event.kind(), "user.sign-in-failed");
        assert!(InstanceEvent::KINDS.contains(&event.event.kind()));
    }
}
