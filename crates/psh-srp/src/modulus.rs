//! The SRP moduli a server knows: Proton's published one, and optionally the
//! instance's own.
//!
//! Proton's is the modulus from ProtonMail/go-srp's test vectors, clear-signed by
//! the production `proton@srp.modulus` key that every Proton client pins. It
//! is the same 2048-bit safe-prime group Proton's own servers hand out.

use std::sync::Arc;

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use num_bigint::BigUint;
use sha2::{Digest, Sha256};

use crate::{BIT_LENGTH, Group, SrpError};

/// Stable identifier for [`SIGNED_MODULUS`] (`ModulusID` on the wire).
pub const MODULUS_ID: &str = "psh-modulus-1";

/// Base64 of the little-endian modulus `N`.
pub(crate) const MODULUS_B64: &str = "W2z5HBi8RvsfYzZTS7qBaUxxPhsfHJFZpu3Kd6s1JafNrCCH9rfvPLrfuqocxWPgWDH2R8neK7PkNvjxto9TStuY5z7jAzWRvFWN9cQhAKkdWgy0JY6ywVn22+HFpF4cYesHrqFIKUPDMSSIlWjBVmEJZ/MusD44ZT29xcPrOqeZvwtCffKtGAIjLYPZIEbZKnDM1Dm3q2K/xS5h+xdhjnndhsrkwm9U9oyA2wxzSXFL+pdfj2fOdRwuR5nW0J2NFrq3kJjkRmpO/Genq1UW+TEknIWAb6VzJJJA244K/H8cnSx2+nSNZO3bbo6Ys228ruV9A8m6DhxmS+bihN3ttQ==";

/// The PGP clear-signed modulus, served as `Modulus` in `auth/v4/info` and
/// `auth/v4/modulus`.
pub const SIGNED_MODULUS: &str = "-----BEGIN PGP SIGNED MESSAGE-----
Hash: SHA256

W2z5HBi8RvsfYzZTS7qBaUxxPhsfHJFZpu3Kd6s1JafNrCCH9rfvPLrfuqocxWPgWDH2R8neK7PkNvjxto9TStuY5z7jAzWRvFWN9cQhAKkdWgy0JY6ywVn22+HFpF4cYesHrqFIKUPDMSSIlWjBVmEJZ/MusD44ZT29xcPrOqeZvwtCffKtGAIjLYPZIEbZKnDM1Dm3q2K/xS5h+xdhjnndhsrkwm9U9oyA2wxzSXFL+pdfj2fOdRwuR5nW0J2NFrq3kJjkRmpO/Genq1UW+TEknIWAb6VzJJJA244K/H8cnSx2+nSNZO3bbo6Ys228ruV9A8m6DhxmS+bihN3ttQ==
-----BEGIN PGP SIGNATURE-----
Version: ProtonMail
Comment: https://protonmail.com

wl4EARYIABAFAlwB1j0JEDUFhcTpUY8mAAD8CgEAnsFnF4cF0uSHKkXa1GIa
GO86yMV4zDZEZcDSJo0fgr8A/AlupGN9EdHlsrZLmTA1vhIx+rOgxdEff28N
kvNM7qIK
=q6vu
-----END PGP SIGNATURE-----";

/// A group together with the clear-signed text clients verify it by.
#[derive(Debug, Clone)]
pub struct Modulus {
    id: String,
    signed: String,
    signer: Option<String>,
    group: Group,
}

impl Modulus {
    /// Proton's modulus, [`SIGNED_MODULUS`].
    pub fn proton() -> Self {
        Self {
            id: MODULUS_ID.to_owned(),
            signed: SIGNED_MODULUS.to_owned(),
            signer: None,
            group: Group::proton(),
        }
    }

    /// An instance's own modulus from its clear-signed text and the armored
    /// public key that signed it.
    ///
    /// The signature is not checked here, as this crate has no OpenPGP; the
    /// provisioning code checks it whenever it makes a verifier, the way
    /// clients do with the key they were given.
    /// The group is checked the way clients check it, so a modulus they
    /// would refuse fails at startup instead of at every sign-in. The ID is
    /// derived from `N`, so the same modulus always has the same ID.
    pub fn from_signed(signed: &str, signer: &str) -> Result<Self, SrpError> {
        let body = signed_body(signed).ok_or(SrpError::Modulus(
            "not a PGP clear-signed message with a base64 body",
        ))?;
        let n_bytes = BASE64
            .decode(body)
            .map_err(|_| SrpError::Modulus("the signed text is not base64"))?;
        let n = BigUint::from_bytes_le(&n_bytes);
        if n.bits() as usize != BIT_LENGTH || n_bytes.len() != crate::BYTE_LENGTH {
            return Err(SrpError::Modulus("the modulus is not 2048 bits"));
        }
        if &n % 8u32 != BigUint::from(3u32) {
            return Err(SrpError::Modulus("the modulus is not 3 mod 8"));
        }
        let n_minus_1 = &n - 1u32;
        if BigUint::from(2u32).modpow(&(&n_minus_1 >> 1), &n) != n_minus_1 {
            return Err(SrpError::Modulus("the modulus is not a safe prime"));
        }
        let digest = Sha256::digest(&n_bytes);
        let id = digest[..12]
            .iter()
            .fold(String::from("psh-"), |id, b| format!("{id}{b:02x}"));
        Ok(Self {
            id,
            signed: signed.to_owned(),
            signer: Some(signer.to_owned()),
            group: Group::from_le_modulus(n_bytes),
        })
    }

    /// `ModulusID` on the wire.
    pub fn id(&self) -> &str {
        &self.id
    }

    /// The clear-signed text, served as `Modulus`.
    pub fn signed(&self) -> &str {
        &self.signed
    }

    /// The armored public key apps must trust; `None` for Proton's, which
    /// every client trusts already.
    pub fn signer(&self) -> Option<&str> {
        self.signer.as_deref()
    }

    pub fn group(&self) -> &Group {
        &self.group
    }
}

/// The text of a clear-signed message, between the armour headers and the
/// signature. A base64 body never starts with a dash, so there is no
/// dash-escaping to undo.
fn signed_body(signed: &str) -> Option<String> {
    let mut lines = signed.lines().map(str::trim_end);
    lines.find(|line| *line == "-----BEGIN PGP SIGNED MESSAGE-----")?;
    // Armour headers (`Hash: …`) run until the first blank line.
    lines.find(|line| line.is_empty())?;
    let body: String = lines
        .take_while(|line| *line != "-----BEGIN PGP SIGNATURE-----")
        .collect();
    (!body.is_empty()).then_some(body)
}

/// The moduli a server accepts verifiers over.
///
/// New verifiers (accounts, public link passwords) use the current one.
/// Proton's is always known, so accounts and links made before an instance
/// switched to its own modulus keep working.
#[derive(Debug, Clone)]
pub struct Moduli {
    current: Arc<Modulus>,
    proton: Arc<Modulus>,
}

impl Moduli {
    /// Proton's modulus only.
    pub fn proton() -> Self {
        let proton = Arc::new(Modulus::proton());
        Self {
            current: proton.clone(),
            proton,
        }
    }

    /// The instance's own modulus for new verifiers, Proton's for old ones.
    pub fn own(modulus: Modulus) -> Self {
        Self {
            current: Arc::new(modulus),
            proton: Arc::new(Modulus::proton()),
        }
    }

    pub fn current(&self) -> &Modulus {
        &self.current
    }

    pub fn get(&self, id: &str) -> Option<&Modulus> {
        [&self.current, &self.proton]
            .into_iter()
            .find(|m| m.id == id)
            .map(|m| &**m)
    }
}

impl Default for Moduli {
    fn default() -> Self {
        Self::proton()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proton_signed_modulus_parses_to_its_own_group() {
        let parsed = Modulus::from_signed(SIGNED_MODULUS, "key").unwrap();
        assert_eq!(
            parsed.group().modulus_bytes(),
            Group::proton().modulus_bytes()
        );
        assert!(parsed.id().starts_with("psh-"));
        // Proton's keeps its historical ID.
        assert_eq!(Modulus::proton().id(), MODULUS_ID);
    }

    #[test]
    fn broken_moduli_are_refused() {
        for text in [
            "",
            "W2z5",
            "-----BEGIN PGP SIGNED MESSAGE-----\nHash: SHA256\n\n-----BEGIN PGP SIGNATURE-----\n",
            "-----BEGIN PGP SIGNED MESSAGE-----\nHash: SHA256\n\nAAAA\n-----BEGIN PGP SIGNATURE-----\n",
        ] {
            assert!(Modulus::from_signed(text, "key").is_err(), "{text:?}");
        }
        // N - 2 is even: the right size, but no prime.
        let mut n = BASE64.decode(MODULUS_B64).unwrap();
        n[0] -= 2;
        let forged = SIGNED_MODULUS.replace(MODULUS_B64, &BASE64.encode(&n));
        assert!(Modulus::from_signed(&forged, "key").is_err());
    }

    #[test]
    fn moduli_find_both_groups_by_id() {
        let own = Modulus::from_signed(SIGNED_MODULUS, "key").unwrap();
        let own_id = own.id().to_owned();
        let moduli = Moduli::own(own);
        assert_eq!(moduli.current().id(), own_id);
        assert!(moduli.get(&own_id).is_some());
        assert!(moduli.get(MODULUS_ID).is_some());
        assert!(moduli.get("psh-unknown").is_none());
        assert_eq!(Moduli::proton().current().id(), MODULUS_ID);
    }
}
