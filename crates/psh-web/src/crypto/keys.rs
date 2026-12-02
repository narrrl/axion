//! PGP secret-key parsing and the layered Proton decryption chain.
//!
//! rPGP decrypts with a `(key, password)` pair rather than a distinct pre-unlock
//! step, so a [`PrivateKey`] pairs a parsed [`SignedSecretKey`] with the
//! passphrase that unlocks it. The secret material is decrypted once at parse
//! time (see [`PrivateKey::from_armored`]) so that each later operation does not
//! re-run the key's S2K derivation.

use pgp::composed::{Deserializable, DetachedSignature, SignedSecretKey};
use pgp::types::Password;
use zeroize::Zeroizing;

use super::errors::CryptoError;
use super::messages;

/// A Proton private key: a parsed secret key plus the passphrase that unlocks it.
///
/// `Password` is not `Clone`, so we retain the raw passphrase bytes and build a
/// `Password` on demand for each operation. The passphrase is still needed after
/// construction only for key material that could not be decrypted up front (see
/// [`PrivateKey::from_armored`]); decrypted material ignores the password.
#[derive(Clone)]
pub struct PrivateKey {
    key: SignedSecretKey,
    passphrase: Zeroizing<Vec<u8>>,
}

impl PrivateKey {
    pub(super) fn from_generated(key: SignedSecretKey) -> Self {
        Self {
            key,
            passphrase: Zeroizing::new(Vec::new()),
        }
    }

    /// Parse an armored secret key and validate that `passphrase` unlocks it.
    ///
    /// The secret material is decrypted in place and kept that way. rPGP derives
    /// the key's S2K on *every* operation that takes a locked key plus a
    /// password, and Proton's S2K is deliberately expensive — so leaving the key
    /// locked here costs one full derivation per decrypt/sign, which dominates
    /// any walk over many nodes (each node key is unlocked to read its children).
    /// Decrypting once turns that into a one-off cost per key.
    ///
    /// This keeps the plaintext secret material resident for the key's lifetime,
    /// which is no weaker than the alternative: we hold `passphrase` alongside
    /// the locked key regardless, so the material is recoverable from memory
    /// either way. Only the in-memory form changes — the armored key uploaded to
    /// the server is built separately and stays locked.
    pub fn from_armored(armored: &str, passphrase: &[u8]) -> Result<Self, CryptoError> {
        let (mut key, _headers) = SignedSecretKey::from_string(armored)
            .map_err(|e| CryptoError::Parse(format!("secret key: {e}")))?;

        // Decrypting the primary key doubles as the passphrase check the C#
        // `Unlock` does: a wrong passphrase cannot decrypt the secret params.
        // (A key whose material is already plain is left alone and accepted, as
        // an `unlock` check would have been.)
        let password = password_from_bytes(passphrase);
        key.primary_key
            .remove_password(&password)
            .map_err(|e| CryptoError::Unlock(e.to_string()))?;

        // Subkeys are locked with the same passphrase, so this normally succeeds
        // for all of them. A subkey that resists is left locked rather than
        // failing the whole key: it still works via `password()` (just at full
        // S2K cost per use), and the primary may be all the caller needs.
        for subkey in &mut key.secret_subkeys {
            let _ = subkey.key.remove_password(&password);
        }

        Ok(Self {
            key,
            passphrase: Zeroizing::new(passphrase.to_vec()),
        })
    }

    /// This key, armored and locked under `passphrase`: what is uploaded
    /// when the account password changes. A subkey still locked under the
    /// old passphrase is unlocked with it first.
    pub fn armored_locked(&self, passphrase: &[u8]) -> Result<String, CryptoError> {
        let lock = |e: pgp::errors::Error| CryptoError::Unlock(e.to_string());
        let mut key = self.key.clone();
        let old = self.password();
        let new = password_from_bytes(passphrase);
        key.primary_key.remove_password(&old).map_err(lock)?;
        key.primary_key
            .set_password(rand_08::thread_rng(), &new)
            .map_err(lock)?;
        for subkey in &mut key.secret_subkeys {
            subkey.key.remove_password(&old).map_err(lock)?;
            subkey
                .key
                .set_password(rand_08::thread_rng(), &new)
                .map_err(lock)?;
        }
        key.to_armored_string(None.into())
            .map_err(|e| CryptoError::Parse(format!("secret key: {e}")))
    }

    /// Decrypt an armored PGP message addressed to this key.
    pub fn decrypt_armored_message(&self, armored: &str) -> Result<Vec<u8>, CryptoError> {
        messages::decrypt_armored(armored, &self.key, &self.password())
    }

    /// Verify an armored detached signature over `data` against this key's
    /// public key. Returns `Ok(())` only on a good signature.
    pub fn verify_detached_signature(
        &self,
        armored_sig: &str,
        data: &[u8],
    ) -> Result<(), CryptoError> {
        let (sig, _headers) = DetachedSignature::from_string(armored_sig)
            .map_err(|e| CryptoError::Parse(format!("detached signature: {e}")))?;
        sig.verify(&self.key.to_public_key(), data)
            .map_err(|e| CryptoError::Verification(e.to_string()))
    }

    /// Encrypt `data` to this key and inline-sign it with `signer`, returning
    /// the armored PGP message. Used for node names and extended attributes.
    pub fn encrypt_and_sign(
        &self,
        signer: &PrivateKey,
        data: &[u8],
        text: bool,
        compress: bool,
    ) -> Result<String, CryptoError> {
        super::encrypt::encrypt_and_sign(&self.key, Some(signer), data, text, compress)
    }

    /// Encrypt `data` to this key without signing, returning the armored PGP
    /// message. Used for node passphrases and encrypted block signatures.
    pub fn encrypt(&self, data: &[u8]) -> Result<String, CryptoError> {
        super::encrypt::encrypt_and_sign(&self.key, None, data, false, false)
    }

    /// Produce an armored detached signature over `data` with this key's
    /// primary (signing) key.
    pub fn sign_detached(&self, data: &[u8]) -> Result<String, CryptoError> {
        super::encrypt::sign_detached(self, data)
    }

    pub(crate) fn key(&self) -> &SignedSecretKey {
        &self.key
    }

    pub(crate) fn password(&self) -> Password {
        password_from_bytes(&self.passphrase)
    }
}

pub(crate) fn password_from_bytes(bytes: &[u8]) -> Password {
    Password::from(bytes)
}
