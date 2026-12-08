//! Identifiers.
//!
//! Entity IDs look like Proton's: 64 random bytes, URL-safe base64 with
//! padding (88 characters). They are opaque to clients and carry no ordering
//! or count information.

use std::fmt;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE;

/// `len` random bytes from the OS.
pub fn random_bytes(len: usize) -> Vec<u8> {
    let mut buf = vec![0u8; len];
    getrandom::fill(&mut buf).expect("the OS random number generator failed");
    buf
}

macro_rules! entity_id {
    ($(#[$meta:meta])* $name:ident) => {
        $(#[$meta])*
        #[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub struct $name(String);

        impl $name {
            /// A fresh random ID.
            pub fn generate() -> Self {
                Self(URL_SAFE.encode(random_bytes(64)))
            }

            /// Wrap an ID read from storage or a request.
            pub fn new(value: impl Into<String>) -> Self {
                Self(value.into())
            }

            pub fn as_str(&self) -> &str {
                &self.0
            }

            pub fn into_string(self) -> String {
                self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }
    };
}

entity_id!(UserId);
entity_id!(UserKeyId);
entity_id!(AddressId);
entity_id!(AddressKeyId);
entity_id!(
    /// An open SRP handshake (`SRPSession` on the wire).
    HandshakeId
);
entity_id!(VolumeId);
entity_id!(ShareId);
entity_id!(
    /// A node: folder or file (`LinkID` on the wire).
    LinkId
);
entity_id!(
    /// One revision of a file's content (`RevisionID` on the wire).
    RevisionId
);
entity_id!(
    /// An encrypted content or thumbnail block. Also the blob store key.
    BlockId
);
entity_id!(
    /// A position in a volume's event stream (`EventID` on the wire).
    EventId
);
entity_id!(
    /// A computer registered for backups (`DeviceID` on the wire).
    DeviceId
);
entity_id!(
    /// A user's membership of a standard share (`MemberID`, `MembershipID`).
    MemberId
);
entity_id!(
    /// An invitation to join a share (`InvitationID`).
    InvitationId
);
entity_id!(
    /// An invitation for someone without an account (`ExternalInvitationID`).
    ExternalInvitationId
);

entity_id!(
    /// A public link on a standard share (`ShareURLID`).
    ShareUrlId
);

entity_id!(
    /// A one-time sign-up link an operator handed out.
    InviteId
);

entity_id!(
    /// A received mail message (`axion/v1/mail`).
    MailId
);

/// Characters of a public link's token.
const URL_TOKEN_ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
/// Proton's tokens are ten characters; this one is longer so that tokens
/// stay unguessable (about 98 bits) on their own.
const URL_TOKEN_LEN: usize = 19;

/// A fresh public link token: the `{token}` of `/urls/{token}`.
pub fn url_token() -> String {
    let mut token = String::with_capacity(URL_TOKEN_LEN);
    while token.len() < URL_TOKEN_LEN {
        for byte in random_bytes(URL_TOKEN_LEN) {
            // 252 is the largest multiple of 36 below 256: no modulo bias.
            if byte < 252 && token.len() < URL_TOKEN_LEN {
                token.push(char::from(URL_TOKEN_ALPHABET[usize::from(byte % 36)]));
            }
        }
    }
    token
}

/// A session's `UID`: 32 lowercase hex characters, as Proton's.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SessionUid(String);

impl SessionUid {
    pub fn generate() -> Self {
        Self(hex::encode(random_bytes(16)))
    }

    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for SessionUid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entity_ids_have_proton_shape() {
        let id = UserId::generate();
        assert_eq!(id.as_str().len(), 88);
        assert!(id.as_str().ends_with("=="));
        assert_ne!(id, UserId::generate());
    }

    #[test]
    fn url_tokens_are_upper_alphanumeric() {
        let token = url_token();
        assert_eq!(token.len(), 19);
        assert!(
            token
                .bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
        );
        assert_ne!(token, url_token());
    }

    #[test]
    fn session_uids_are_hex() {
        let uid = SessionUid::generate();
        assert_eq!(uid.as_str().len(), 32);
        assert!(uid.as_str().bytes().all(|b| b.is_ascii_hexdigit()));
    }
}
