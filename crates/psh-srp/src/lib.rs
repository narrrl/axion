//! Server side of Proton's SRP-6a variant.
//!
//! Proton clients (go-srp, the C# SDK, proton-sdk-rs) speak a specific SRP-6a
//! flavour: a 2048-bit group with generator 2, little-endian integers on the
//! wire, and `expandHash` (four SHA-512 blocks over `data || i`) as the hash.
//! The client side lives in `proton-sdk/src/crypto/srp.rs`; this crate is its
//! mirror image.
//!
//! # The modulus
//!
//! Clients accept a modulus that is PGP clear-signed by Proton's hard-coded
//! `proton@srp.modulus` key, and from proton-sdk 0.13 on also one signed by a
//! key the app was configured to trust (`with_trusted_modulus_key`).
//!
//! By default the server serves one of Proton's published, signed moduli
//! verbatim ([`SIGNED_MODULUS`]), which every client accepts. The modulus is
//! a public parameter: reusing it gives Proton no access to anything, the
//! same way every TLS server shares the RFC 7919 groups. Per-user secrecy
//! comes from the verifier, which never leaves this server.
//!
//! An instance can instead generate its own safe prime
//! ([`generate_safe_prime`]) and sign it; [`Moduli`] then hands it out for
//! new verifiers and keeps Proton's for old ones.
//!
//! # Protocol
//!
//! ```text
//! k = H(g || N) mod N                  (fixed per modulus)
//! v = g^x mod N                        (stored per user, from provisioning)
//! B = (k·v + g^b) mod N                (server ephemeral, b random)
//! u = H(A || B)
//! S = (A · v^u)^b mod N
//! M1 = H(A || B || S)                  (client proof, checked here)
//! M2 = H(A || M1 || S)                 (server proof, returned)
//! ```

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use num_bigint::BigUint;
use num_traits::{One, Zero};
use sha2::{Digest, Sha512};
use subtle::ConstantTimeEq;
use zeroize::Zeroizing;

mod modulus;
mod prime;

pub use modulus::{MODULUS_ID, Moduli, Modulus, SIGNED_MODULUS};
pub use prime::generate_safe_prime;

/// Group size in bits.
pub const BIT_LENGTH: usize = 2048;
/// Group size in bytes; every integer on the wire is this wide.
pub const BYTE_LENGTH: usize = BIT_LENGTH / 8;
/// The auth version this server speaks (bcrypt + `expandHash`).
pub const AUTH_VERSION: u8 = 4;
/// Length of the per-user SRP salt in bytes.
pub const SALT_LENGTH: usize = 10;

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum SrpError {
    #[error("value is not valid base64")]
    Encoding,
    #[error("value has the wrong length")]
    Length,
    #[error("client ephemeral is out of range")]
    ClientEphemeral,
    #[error("client proof does not match")]
    Proof,
    #[error("random number generator failed")]
    Rng,
    #[error("unusable modulus: {0}")]
    Modulus(&'static str),
}

/// The group parameters, decoded once.
#[derive(Debug, Clone)]
pub struct Group {
    n: BigUint,
    n_minus_1: BigUint,
    g: BigUint,
    k: BigUint,
    n_bytes: Vec<u8>,
}

impl Group {
    /// The group behind [`SIGNED_MODULUS`].
    pub fn proton() -> Self {
        let n_bytes = BASE64
            .decode(modulus::MODULUS_B64)
            .expect("embedded modulus is valid base64");
        Self::from_le_modulus(n_bytes)
    }

    fn from_le_modulus(n_bytes: Vec<u8>) -> Self {
        let n = BigUint::from_bytes_le(&n_bytes);
        let n_minus_1 = &n - 1u32;
        let g = BigUint::from(2u32);
        let mut k_input = to_le(&g);
        k_input.extend_from_slice(&n_bytes);
        let k = BigUint::from_bytes_le(&expand_hash(&k_input)) % &n;
        Self {
            n,
            n_minus_1,
            g,
            k,
            n_bytes,
        }
    }

    /// Little-endian bytes of `N`.
    pub fn modulus_bytes(&self) -> &[u8] {
        &self.n_bytes
    }

    /// Start a handshake for a user whose verifier is `verifier` (little
    /// endian, [`BYTE_LENGTH`] bytes).
    ///
    /// The returned [`Challenge`] holds the secret `b`; persist it until the
    /// client's proof arrives and never send it anywhere.
    pub fn challenge(&self, verifier: &[u8]) -> Result<Challenge, SrpError> {
        if verifier.len() != BYTE_LENGTH {
            return Err(SrpError::Length);
        }
        let v = BigUint::from_bytes_le(verifier);
        let lower_bound = BigUint::from((BIT_LENGTH * 2) as u64);
        loop {
            let mut buf = Zeroizing::new(vec![0u8; BYTE_LENGTH]);
            getrandom::fill(&mut buf).map_err(|_| SrpError::Rng)?;
            let b = BigUint::from_bytes_le(&buf) % &self.n_minus_1;
            if b <= lower_bound {
                continue;
            }
            let big_b = (&self.k * &v + self.g.modpow(&b, &self.n)) % &self.n;
            if big_b <= BigUint::one() || big_b >= self.n_minus_1 {
                continue;
            }
            return Ok(Challenge {
                secret: Zeroizing::new(to_le(&b)),
                server_ephemeral: to_le(&big_b),
            });
        }
    }

    /// A challenge for a user that does not exist, indistinguishable on the
    /// wire from a real one. The handshake can never complete.
    pub fn decoy_challenge(&self) -> Result<Challenge, SrpError> {
        let mut fake_verifier = vec![0u8; BYTE_LENGTH];
        getrandom::fill(&mut fake_verifier).map_err(|_| SrpError::Rng)?;
        let v = BigUint::from_bytes_le(&fake_verifier) % &self.n;
        self.challenge(&to_le(&v))
    }

    /// Check the client's proof and return the server proof `M2`.
    pub fn verify(
        &self,
        verifier: &[u8],
        challenge: &Challenge,
        client_ephemeral: &[u8],
        client_proof: &[u8],
    ) -> Result<Vec<u8>, SrpError> {
        if verifier.len() != BYTE_LENGTH
            || client_ephemeral.len() != BYTE_LENGTH
            || client_proof.len() != 256
        {
            return Err(SrpError::Length);
        }
        let a = BigUint::from_bytes_le(client_ephemeral);
        // A ≡ 0 (mod N) would force S = 0 and let anyone in.
        if (&a % &self.n).is_zero() || a <= BigUint::one() || a >= self.n_minus_1 {
            return Err(SrpError::ClientEphemeral);
        }

        let mut u_input = client_ephemeral.to_vec();
        u_input.extend_from_slice(&challenge.server_ephemeral);
        let u = BigUint::from_bytes_le(&expand_hash(&u_input));
        if u.is_zero() {
            return Err(SrpError::ClientEphemeral);
        }

        let v = BigUint::from_bytes_le(verifier);
        let b = BigUint::from_bytes_le(&challenge.secret);
        let base = (&a * v.modpow(&u, &self.n)) % &self.n;
        let shared = Zeroizing::new(to_le(&base.modpow(&b, &self.n)));

        let mut m1_input = client_ephemeral.to_vec();
        m1_input.extend_from_slice(&challenge.server_ephemeral);
        m1_input.extend_from_slice(&shared);
        let expected = expand_hash(&m1_input);
        if !bool::from(expected.ct_eq(client_proof)) {
            return Err(SrpError::Proof);
        }

        let mut m2_input = client_ephemeral.to_vec();
        m2_input.extend_from_slice(client_proof);
        m2_input.extend_from_slice(&shared);
        Ok(expand_hash(&m2_input))
    }
}

/// The server half of an open handshake.
#[derive(Clone)]
pub struct Challenge {
    secret: Zeroizing<Vec<u8>>,
    /// `B`, little endian; sent to the client.
    pub server_ephemeral: Vec<u8>,
}

impl Challenge {
    /// Rebuild a challenge from storage.
    pub fn from_parts(secret: Vec<u8>, server_ephemeral: Vec<u8>) -> Result<Self, SrpError> {
        if secret.len() != BYTE_LENGTH || server_ephemeral.len() != BYTE_LENGTH {
            return Err(SrpError::Length);
        }
        Ok(Self {
            secret: Zeroizing::new(secret),
            server_ephemeral,
        })
    }

    /// The secret `b`, for persisting the open handshake.
    pub fn secret(&self) -> &[u8] {
        &self.secret
    }
}

impl std::fmt::Debug for Challenge {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Challenge").finish_non_exhaustive()
    }
}

/// `expandHash`: SHA-512 of `data || i` for `i` in `0..4`, concatenated.
fn expand_hash(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(256);
    for i in 0u8..4 {
        let mut hasher = Sha512::new();
        hasher.update(data);
        hasher.update([i]);
        out.extend_from_slice(&hasher.finalize());
    }
    out
}

fn to_le(n: &BigUint) -> Vec<u8> {
    let mut bytes = n.to_bytes_le();
    bytes.resize(BYTE_LENGTH, 0);
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;
    use proton_sdk::crypto;

    const PASSWORD: &[u8] = b"correct horse battery staple";

    /// Provision a verifier with the client SDK, the way `psh user create`
    /// does, and return `(salt, verifier)` decoded.
    fn provision(password: &[u8]) -> (Vec<u8>, Vec<u8>) {
        let generated =
            crypto::generate_verifier(password, SIGNED_MODULUS, crypto::DEFAULT_BIT_LENGTH)
                .expect("sdk accepts the embedded signed modulus");
        (
            BASE64.decode(generated.salt).unwrap(),
            BASE64.decode(generated.verifier).unwrap(),
        )
    }

    #[test]
    fn signed_modulus_carries_the_embedded_group() {
        let text = SIGNED_MODULUS
            .lines()
            .skip_while(|line| !line.is_empty())
            .nth(1)
            .unwrap();
        assert_eq!(text, modulus::MODULUS_B64);
        assert_eq!(Group::proton().n.bits() as usize, BIT_LENGTH);
    }

    #[test]
    fn sdk_client_completes_handshake() {
        let group = Group::proton();
        let (salt, verifier) = provision(PASSWORD);
        let challenge = group.challenge(&verifier).unwrap();

        let proofs = crypto::generate_proofs(
            AUTH_VERSION.into(),
            PASSWORD,
            &salt,
            SIGNED_MODULUS,
            &challenge.server_ephemeral,
            crypto::DEFAULT_BIT_LENGTH,
        )
        .expect("sdk accepts our server ephemeral");

        let server_proof = group
            .verify(
                &verifier,
                &challenge,
                &proofs.client_ephemeral,
                &proofs.client_proof,
            )
            .expect("server accepts the sdk's proof");
        assert_eq!(server_proof, proofs.expected_server_proof);
    }

    #[test]
    fn wrong_password_is_rejected() {
        let group = Group::proton();
        let (salt, verifier) = provision(PASSWORD);
        let challenge = group.challenge(&verifier).unwrap();
        let proofs = crypto::generate_proofs(
            AUTH_VERSION.into(),
            b"wrong",
            &salt,
            SIGNED_MODULUS,
            &challenge.server_ephemeral,
            crypto::DEFAULT_BIT_LENGTH,
        )
        .unwrap();
        assert_eq!(
            group.verify(
                &verifier,
                &challenge,
                &proofs.client_ephemeral,
                &proofs.client_proof
            ),
            Err(SrpError::Proof)
        );
    }

    #[test]
    fn degenerate_client_ephemeral_is_rejected() {
        let group = Group::proton();
        let (_, verifier) = provision(PASSWORD);
        let challenge = group.challenge(&verifier).unwrap();
        let zero = vec![0u8; BYTE_LENGTH];
        let n = group.modulus_bytes().to_vec();
        for a in [zero, n] {
            assert_eq!(
                group.verify(&verifier, &challenge, &a, &[0u8; 256]),
                Err(SrpError::ClientEphemeral)
            );
        }
    }

    #[test]
    fn decoy_challenge_looks_like_a_real_one() {
        let group = Group::proton();
        let decoy = group.decoy_challenge().unwrap();
        assert_eq!(decoy.server_ephemeral.len(), BYTE_LENGTH);
        // The client SDK must accept it, or a probe could tell users apart.
        crypto::generate_proofs(
            AUTH_VERSION.into(),
            PASSWORD,
            &[7u8; SALT_LENGTH],
            SIGNED_MODULUS,
            &decoy.server_ephemeral,
            crypto::DEFAULT_BIT_LENGTH,
        )
        .expect("sdk accepts a decoy ephemeral");
    }
}
