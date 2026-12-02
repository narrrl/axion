//! The clock that new keys are stamped with.
//!
//! Proton's servers ignore a key's self-signatures when they are dated after
//! the server's own clock. A device whose clock runs a few seconds fast
//! therefore makes node keys the server considers to have no usable encryption
//! subkey yet, and creating a file fails with 422 "Could not verify the nodeKey
//! was used for encrypting contentKeyPacket". Like the official clients, keys
//! are stamped with the server's time, taken from the `Date` header of its
//! latest response. Mirrors C# `CryptographyTimeProvisionHandler`.

use std::sync::atomic::{AtomicU32, Ordering};

use pgp::types::Timestamp;

/// The latest server time seen, in seconds since the Unix epoch; 0 before the
/// first response.
static SERVER_TIME: AtomicU32 = AtomicU32::new(0);

/// Record the server time from a response's `Date` header. The clock only moves
/// forward, so a response that was delayed in transit cannot set it back.
pub fn note_server_date(date: &str) {
    let Ok(time) = chrono::DateTime::parse_from_rfc2822(date) else {
        return;
    };
    if let Ok(seconds) = u32::try_from(time.timestamp()) {
        SERVER_TIME.fetch_max(seconds, Ordering::Relaxed);
    }
}

/// The time to stamp new keys and their self-signatures with: the latest server
/// time, or the device clock before any response arrived.
pub(crate) fn key_time() -> Timestamp {
    match SERVER_TIME.load(Ordering::Relaxed) {
        0 => Timestamp::from_secs((js_sys::Date::now() / 1000.0) as u32),
        seconds => Timestamp::from_secs(seconds),
    }
}
