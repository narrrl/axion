//! Sharing with other users: invitation key packets and their signatures.
//! Ported from the SDK's `encrypt_invitation` and `accept_invitation`
//! (`proton-sdk/src/crypto/encrypt.rs`), which mirror the web client's
//! `encryptInvitation` and `acceptInvitation`.

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use pgp::composed::{Deserializable, SignedPublicKey};

use super::content::ContentKey;
use super::encrypt::sign_detached_binary_with_context;
use super::errors::CryptoError;
use super::keys::PrivateKey;

/// Signature context of the inviter's signature over the key packet.
const SHARING_INVITER_CONTEXT: &str = "drive.share-member.inviter";
/// Signature context of a new member's signature over the session key.
const SHARING_MEMBER_CONTEXT: &str = "drive.share-member.member";

/// Someone else's public key, from `core/v4/keys/all`.
pub struct PublicKey {
    key: SignedPublicKey,
}

impl PublicKey {
    pub fn from_armored(armored: &str) -> Result<Self, CryptoError> {
        let (key, _headers) = SignedPublicKey::from_string(armored)
            .map_err(|e| CryptoError::Parse(format!("public key: {e}")))?;
        Ok(Self { key })
    }

    pub(super) fn signed(&self) -> &SignedPublicKey {
        &self.key
    }
}

/// An invitation's `KeyPacket` (the share session key encrypted to the
/// invitee) and `KeyPacketSignature` (the inviter's signature over it),
/// both base64.
pub fn encrypt_invitation(
    share_session_key: &ContentKey,
    inviter_key: &PrivateKey,
    invitee: &PublicKey,
) -> Result<(String, String), CryptoError> {
    let key_packet = share_session_key.to_packet_for_public(invitee)?;
    let signature =
        sign_detached_binary_with_context(inviter_key, &key_packet, SHARING_INVITER_CONTEXT)?;
    Ok((BASE64.encode(&key_packet), BASE64.encode(&signature)))
}

/// The `SessionKeySignature` that accepts an invitation: the invitee's
/// signature over the session key in the invitation's `KeyPacket`.
pub fn accept_invitation(
    base64_key_packet: &str,
    invitee_keys: &[&PrivateKey],
    signing_key: &PrivateKey,
) -> Result<String, CryptoError> {
    let key_packet = BASE64
        .decode(base64_key_packet)
        .map_err(|e| CryptoError::Parse(format!("invitation key packet base64: {e}")))?;
    let session_key = invitee_keys
        .iter()
        .find_map(|key| key.decrypt_content_key(&key_packet).ok())
        .ok_or_else(|| {
            CryptoError::Decrypt("no address key could decrypt the invitation".into())
        })?;
    let signature = sign_detached_binary_with_context(
        signing_key,
        &session_key.export()?,
        SHARING_MEMBER_CONTEXT,
    )?;
    Ok(BASE64.encode(&signature))
}
