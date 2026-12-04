//! Browser build of the Proton SDK crypto routines, pending upstream Wasm support.

mod content;
mod derive;
mod encrypt;
mod errors;
mod keys;
mod messages;
mod sharing;
mod srp;
mod time;

pub(crate) use content::ContentKey;
pub(crate) use derive::derive_key_passphrase;
pub(crate) use encrypt::{
    build_standard_share_material, build_volume_creation_material, generate_account_key,
    generate_node_hash_key, generate_node_key,
};
pub(crate) use errors::CryptoError;
pub(crate) use keys::PrivateKey;
pub(crate) use messages::decrypt_armored_with_password;
pub(crate) use sharing::{PublicKey, accept_invitation, encrypt_invitation};
pub(crate) use srp::{DEFAULT_BIT_LENGTH, generate_proofs_trusting, generate_verifier_trusting};
pub(crate) use time::note_server_date;
