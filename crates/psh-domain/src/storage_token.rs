//! Storage tokens: short-lived capabilities for one block transfer.
//!
//! Clients upload and download block payloads through a separate URL
//! (`BareURL`) with a `pm-storage-token` header instead of their session.
//! A token here is an HMAC over what it permits, so the storage router can
//! check it without a database lookup:
//!
//! ```text
//! <expires>.<base64url(HMAC-SHA256(key, op | block ID | expires))>
//! ```
//!
//! It binds one operation on one block until an expiry. Expired tokens are
//! rejected, and the SDK fetches fresh URLs when that happens.

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;
use subtle::ConstantTimeEq;

use crate::ids::BlockId;
use crate::time::UnixTime;

/// What a token lets its bearer do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StorageOp {
    Upload,
    Download,
}

impl StorageOp {
    fn tag(self) -> &'static [u8] {
        match self {
            Self::Upload => b"upload",
            Self::Download => b"download",
        }
    }
}

/// Why a token was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenRejection {
    Malformed,
    Expired,
    /// Signed for another block or operation, or forged.
    Invalid,
}

/// Issues and checks storage tokens with one instance key.
#[derive(Clone)]
pub struct StorageTokens {
    key: [u8; 32],
}

impl std::fmt::Debug for StorageTokens {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("StorageTokens")
    }
}

impl StorageTokens {
    pub fn new(key: [u8; 32]) -> Self {
        Self { key }
    }

    pub fn issue(&self, op: StorageOp, block: &BlockId, expires: UnixTime) -> String {
        let mac = URL_SAFE_NO_PAD.encode(self.mac(op, block, expires));
        format!("{}.{mac}", expires.0)
    }

    pub fn check(
        &self,
        token: &str,
        op: StorageOp,
        block: &BlockId,
        now: UnixTime,
    ) -> Result<(), TokenRejection> {
        let (expires, mac) = token.split_once('.').ok_or(TokenRejection::Malformed)?;
        let expires = UnixTime(expires.parse().map_err(|_| TokenRejection::Malformed)?);
        let mac = URL_SAFE_NO_PAD
            .decode(mac)
            .map_err(|_| TokenRejection::Malformed)?;
        let expected = self.mac(op, block, expires);
        if !bool::from(mac.as_slice().ct_eq(&expected)) {
            return Err(TokenRejection::Invalid);
        }
        if now >= expires {
            return Err(TokenRejection::Expired);
        }
        Ok(())
    }

    fn mac(&self, op: StorageOp, block: &BlockId, expires: UnixTime) -> [u8; 32] {
        let mut mac = Hmac::<Sha256>::new_from_slice(&self.key).expect("any key length");
        for part in [op.tag(), block.as_str().as_bytes()] {
            mac.update(&(part.len() as u64).to_be_bytes());
            mac.update(part);
        }
        mac.update(&expires.0.to_be_bytes());
        mac.finalize().into_bytes().into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: UnixTime = UnixTime(1_000);

    #[test]
    fn a_token_permits_one_operation_on_one_block_until_it_expires() {
        let tokens = StorageTokens::new([7; 32]);
        let block = BlockId::generate();
        let token = tokens.issue(StorageOp::Upload, &block, UnixTime(1_060));

        assert_eq!(tokens.check(&token, StorageOp::Upload, &block, NOW), Ok(()));
        assert_eq!(
            tokens.check(&token, StorageOp::Download, &block, NOW),
            Err(TokenRejection::Invalid)
        );
        assert_eq!(
            tokens.check(&token, StorageOp::Upload, &BlockId::generate(), NOW),
            Err(TokenRejection::Invalid)
        );
        assert_eq!(
            tokens.check(&token, StorageOp::Upload, &block, UnixTime(1_060)),
            Err(TokenRejection::Expired)
        );
    }

    #[test]
    fn tampering_is_detected() {
        let tokens = StorageTokens::new([7; 32]);
        let block = BlockId::generate();
        let token = tokens.issue(StorageOp::Download, &block, UnixTime(1_060));
        let (_, mac) = token.split_once('.').unwrap();

        let extended = format!("9999.{mac}");
        assert_eq!(
            tokens.check(&extended, StorageOp::Download, &block, NOW),
            Err(TokenRejection::Invalid)
        );
        let other_key = StorageTokens::new([8; 32]);
        assert_eq!(
            other_key.check(&token, StorageOp::Download, &block, NOW),
            Err(TokenRejection::Invalid)
        );
        assert_eq!(
            tokens.check("garbage", StorageOp::Download, &block, NOW),
            Err(TokenRejection::Malformed)
        );
    }
}
