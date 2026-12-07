//! Encryption / signing primitives for the upload (write) path.
//!
//! Mirrors the encrypt-and-sign helpers the C# SDK builds on top of the
//! NativeAOT core (`PgpPrivateKey.Encrypt*`, `EncryptSessionKey`,
//! `SignDetached`). All operations target Proton keys whose primary is a
//! signing key with a separate encryption subkey, so recipient selection must
//! pick the encryption-capable (sub)key.

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use bytes::Bytes;
use pgp::composed::{
    ArmorOptions, DetachedSignature, EncryptionCaps, KeyType, MessageBuilder,
    SecretKeyParamsBuilder, SignedPublicKey, SignedSecretKey, SubkeyParamsBuilder,
};
use pgp::crypto::hash::HashAlgorithm;
use pgp::crypto::sym::SymmetricKeyAlgorithm;
use pgp::packet::{SignatureConfig, SignatureType, Subpacket, SubpacketData};
use pgp::types::{CompressionAlgorithm, EncryptionKey, KeyDetails, KeyVersion, Tag, Timestamp};
use rand_08::RngCore;
use zeroize::Zeroizing;

use super::errors::CryptoError;
use super::keys::PrivateKey;

/// A generic operation run against a recipient's encryption-capable public key.
///
/// `dyn PublicKeyTrait` is not itself `PublicKeyTrait` (and the packet
/// constructors take `&impl PublicKeyTrait`, a `Sized` generic), so a plain
/// trait-object closure cannot carry the selected key. This trait is the
/// generic-callback workaround: [`recipient_encryption_key`] picks the concrete
/// key type and dispatches into `run` monomorphized for that type.
pub(crate) trait RecipientOp {
    /// The value produced by the operation.
    type Out;
    /// Run the operation against the selected public key.
    fn run(self, pubkey: &impl EncryptionKey) -> pgp::errors::Result<Self::Out>;
}

/// Run `op` against the encryption-capable public key of `key`.
///
/// Proton keys are typically an Ed25519 signing primary plus an X25519
/// encryption subkey, so the primary is used only when it is itself an
/// encryption key, otherwise the first encryption-capable subkey is selected.
pub(crate) fn recipient_encryption_key<Op: RecipientOp>(
    key: &SignedSecretKey,
    op: Op,
) -> Result<Op::Out, CryptoError> {
    let primary = key.primary_key.public_key();
    if primary.algorithm().can_encrypt() {
        return op
            .run(primary)
            .map_err(|e| CryptoError::Encrypt(format!("encrypt to primary key: {e}")));
    }
    for sub in &key.secret_subkeys {
        let pubsub = sub.public_key();
        if pubsub.algorithm().can_encrypt() {
            return op
                .run(&pubsub)
                .map_err(|e| CryptoError::Encrypt(format!("encrypt to subkey: {e}")));
        }
    }
    Err(CryptoError::Encrypt(
        "key has no encryption-capable (sub)key".into(),
    ))
}

/// [`recipient_encryption_key`] for someone else's public key.
pub(crate) fn recipient_encryption_key_public<Op: RecipientOp>(
    key: &SignedPublicKey,
    op: Op,
) -> Result<Op::Out, CryptoError> {
    if key.primary_key.algorithm().can_encrypt() {
        return op
            .run(&key.primary_key)
            .map_err(|e| CryptoError::Encrypt(format!("encrypt to primary key: {e}")));
    }
    for sub in &key.public_subkeys {
        if sub.key.algorithm().can_encrypt() {
            return op
                .run(&sub.key)
                .map_err(|e| CryptoError::Encrypt(format!("encrypt to subkey: {e}")));
        }
    }
    Err(CryptoError::Encrypt(
        "public key has no encryption-capable (sub)key".into(),
    ))
}

/// A freshly generated, passphrase-locked node key.
pub struct GeneratedNodeKey {
    /// The unlocked node key, ready to sign and decrypt.
    pub key: PrivateKey,
    /// The armored, passphrase-locked secret key (the `NodeKey` request field).
    pub locked_armored: String,
    /// The random passphrase that locks the key, base64 of 32 random bytes.
    /// Mirrors C# `CryptoGenerator.GeneratePassphrase`.
    pub passphrase: Zeroizing<Vec<u8>>,
}

/// Generate a new Proton node key: an Ed25519 signing primary plus an X25519
/// encryption subkey, locked with a random base64 passphrase.
///
/// Mirrors C# `NodeOperations.GetCommonCreationParameters` key generation
/// (`PgpPrivateKey.Generate("Drive key", "no-reply@proton.me", Default)` then
/// `key.Lock(passphrase)`).
pub fn generate_node_key() -> Result<GeneratedNodeKey, CryptoError> {
    generate_key(
        "Drive key <no-reply@proton.me>",
        Zeroizing::new(generate_passphrase()),
    )
}

/// An account key for sign-up: a user key locked with the passphrase
/// derived from the password, or an address key locked with a random one.
pub struct GeneratedAccountKey {
    pub generated: GeneratedNodeKey,
    pub public_armored: String,
    /// Lowercase hex of the primary key's fingerprint.
    pub fingerprint: String,
}

/// Generate an account key for `user_id` (`Name <email>`), locked with
/// `passphrase`, or a fresh random one when `None`. Same profile as node
/// keys and psh-provision: Ed25519 with an X25519 subkey.
pub fn generate_account_key(
    user_id: &str,
    passphrase: Option<&[u8]>,
) -> Result<GeneratedAccountKey, CryptoError> {
    let passphrase = Zeroizing::new(passphrase.map_or_else(generate_passphrase, <[u8]>::to_vec));
    let generated = generate_key(user_id, passphrase)?;
    let secret = generated.key.key();
    let public_armored = secret
        .to_public_key()
        .to_armored_string(None.into())
        .map_err(|e| CryptoError::Encrypt(format!("armor public key: {e}")))?;
    let fingerprint = format!("{:x}", secret.primary_key.fingerprint());
    Ok(GeneratedAccountKey {
        generated,
        public_armored,
        fingerprint,
    })
}

fn generate_key(
    user_id: &str,
    passphrase: Zeroizing<Vec<u8>>,
) -> Result<GeneratedNodeKey, CryptoError> {
    let mut rng = rand_08::thread_rng();
    let version = KeyVersion::V4;
    let created = super::time::key_time();
    let subkey = SubkeyParamsBuilder::default()
        .version(version)
        .created_at(created)
        .key_type(KeyType::X25519)
        .can_encrypt(EncryptionCaps::All)
        .build()
        .map_err(|e| CryptoError::Encrypt(format!("node subkey params: {e}")))?;

    let params = SecretKeyParamsBuilder::default()
        .version(version)
        .created_at(created)
        .key_type(KeyType::Ed25519)
        .can_certify(true)
        .can_sign(true)
        .primary_user_id(user_id.into())
        .subkey(subkey)
        .build()
        .map_err(|e| CryptoError::Encrypt(format!("node key params: {e}")))?;

    let signed = params
        .generate(&mut rng)
        .map_err(|e| CryptoError::Encrypt(format!("generate node key: {e}")))?;
    let signed = restamp_self_signatures(signed, created)?;
    // Sign with the unlocked key and lock only the serialized copy. This
    // avoids running the expensive S2K for each self-signature and then
    // immediately unlocking both packets again.
    let mut locked = signed.clone();
    let password = super::keys::password_from_bytes(&passphrase);
    let lock_error = |error| CryptoError::Encrypt(format!("lock node key: {error}"));
    locked
        .primary_key
        .set_password(&mut rng, &password)
        .map_err(lock_error)?;
    for subkey in &mut locked.secret_subkeys {
        subkey
            .key
            .set_password(&mut rng, &password)
            .map_err(lock_error)?;
    }
    let locked_armored = locked
        .to_armored_string(None.into())
        .map_err(|e| CryptoError::Encrypt(format!("armor node key: {e}")))?;
    let key = PrivateKey::from_generated(signed);

    Ok(GeneratedNodeKey {
        key,
        locked_armored,
        passphrase,
    })
}

/// Sign a freshly generated key's self-signatures again, dated `at`.
///
/// rPGP dates a generated key's certification and binding signatures with the
/// device clock, which can be ahead of Proton's; see [`super::time`]. Each
/// signature keeps its subpackets and only its creation time changes.
fn restamp_self_signatures(
    key: SignedSecretKey,
    at: Timestamp,
) -> Result<SignedSecretKey, CryptoError> {
    let password = pgp::types::Password::empty();
    let SignedSecretKey {
        primary_key,
        mut details,
        public_subkeys,
        mut secret_subkeys,
    } = key;
    let primary_public = primary_key.public_key();
    let failed = |e: pgp::errors::Error| CryptoError::Encrypt(format!("restamp node key: {e}"));
    for signature in &mut details.direct_signatures {
        *signature = dated(signature, at)?
            .sign_key(&primary_key, &password, primary_public)
            .map_err(failed)?;
    }
    for user in &mut details.users {
        for signature in &mut user.signatures {
            *signature = dated(signature, at)?
                .sign_certification(
                    &primary_key,
                    primary_public,
                    &password,
                    Tag::UserId,
                    &user.id,
                )
                .map_err(failed)?;
        }
    }
    for subkey in &mut secret_subkeys {
        for signature in &mut subkey.signatures {
            *signature = dated(signature, at)?
                .sign_subkey_binding(
                    &primary_key,
                    primary_public,
                    &password,
                    subkey.key.public_key(),
                )
                .map_err(failed)?;
        }
    }
    Ok(SignedSecretKey {
        primary_key,
        details,
        public_subkeys,
        secret_subkeys,
    })
}

/// The configuration of `signature` with its creation time set to `at`.
fn dated(
    signature: &pgp::packet::Signature,
    at: Timestamp,
) -> Result<SignatureConfig, CryptoError> {
    let mut config = signature
        .config()
        .cloned()
        .ok_or_else(|| CryptoError::Encrypt("self-signature has no configuration".into()))?;
    for subpacket in &mut config.hashed_subpackets {
        if matches!(subpacket.data, SubpacketData::SignatureCreationTime(_)) {
            *subpacket = Subpacket::regular(SubpacketData::SignatureCreationTime(at))
                .map_err(|e| CryptoError::Encrypt(format!("signature time: {e}")))?;
        }
    }
    Ok(config)
}

/// 32 random bytes, base64-encoded (the locking passphrase format).
fn generate_passphrase() -> Vec<u8> {
    let mut bytes = [0u8; 32];
    rand_08::thread_rng().fill_bytes(&mut bytes);
    BASE64.encode(bytes).into_bytes()
}

/// Generate a folder's node hash key: 32 random bytes encrypted to **and**
/// signed by the folder's own `node_key`.
///
/// This is the HMAC-SHA256 key used to hash child names under the folder; the
/// read path recovers it via `decrypt_armored_message` with the folder node key
/// (see drive `parent_hash_key`). Mirrors C# `FolderOperations.CreateAsync`
/// (`key.EncryptAndSign(hashKey, key)` — the node key is both recipient and
/// signer) with `CryptoGenerator.GenerateFolderHashKey` (32 bytes).
pub fn generate_node_hash_key(node_key: &PrivateKey) -> Result<String, CryptoError> {
    let mut bytes = [0u8; 32];
    rand_08::thread_rng().fill_bytes(&mut bytes);
    encrypt_and_sign(node_key.key(), Some(node_key), &bytes, false, false)
}

/// The encrypted/locked material for a new volume's root share + root folder.
///
/// Mirrors the output of C# `VolumeOperations.GetCreationRequest`: a fresh root
/// share key and root folder key (each Ed25519 + X25519, locked with a random
/// passphrase), plus the passphrases/name/hash-key encrypted into the request
/// shape the `volumes` endpoint expects.
pub struct VolumeCreationMaterial {
    /// Locked root share key (armored secret key) — `ShareKey`.
    pub share_key_armored: String,
    /// Share passphrase encrypted (encrypt-only) to the address key — `SharePassphrase`.
    pub share_passphrase: String,
    /// Detached signature over the share passphrase by the address key.
    pub share_passphrase_signature: String,
    /// Root folder name encrypted + inline-signed to the share key — `FolderName`.
    pub folder_name: String,
    /// Locked root folder key (armored secret key) — `FolderKey`.
    pub folder_key_armored: String,
    /// Folder passphrase encrypted (encrypt-only) to the share key — `FolderPassphrase`.
    pub folder_passphrase: String,
    /// Detached signature over the folder passphrase by the address key.
    pub folder_passphrase_signature: String,
    /// Folder hash key encrypted + inline-signed to the folder key — `FolderHashKey`.
    pub folder_hash_key: String,
}

/// Build the crypto material for creating a volume's root share and folder.
///
/// Mirrors C# `VolumeOperations.GetCreationRequest`:
/// - root share key + folder key are generated and locked with random passphrases;
/// - the **share** passphrase is encrypted (encrypt-only) to `address_key` with a
///   detached signature by the address key (it is the address key that unwraps it);
/// - the **folder** passphrase is encrypted (encrypt-only) to the share key with a
///   detached signature by the address key;
/// - the folder **name** (`"root"`) is encrypted + inline-signed to the share key;
/// - the folder **hash key** (32 random bytes) is encrypted + inline-signed to the
///   folder key. All inline/detached signatures are made by `address_key`.
pub fn build_volume_creation_material(
    address_key: &PrivateKey,
    root_folder_name: &str,
) -> Result<VolumeCreationMaterial, CryptoError> {
    let share = generate_node_key()?;
    let folder = generate_node_key()?;

    let share_passphrase = address_key.encrypt(&share.passphrase)?;
    let share_passphrase_signature = address_key.sign_detached(&share.passphrase)?;

    let folder_name =
        share
            .key
            .encrypt_and_sign(address_key, root_folder_name.as_bytes(), true, false)?;
    let folder_passphrase = share.key.encrypt(&folder.passphrase)?;
    let folder_passphrase_signature = address_key.sign_detached(&folder.passphrase)?;

    let mut hash_key = [0u8; 32];
    rand_08::thread_rng().fill_bytes(&mut hash_key);
    let folder_hash_key = folder
        .key
        .encrypt_and_sign(address_key, &hash_key, false, false)?;

    Ok(VolumeCreationMaterial {
        share_key_armored: share.locked_armored,
        share_passphrase,
        share_passphrase_signature,
        folder_name,
        folder_key_armored: folder.locked_armored,
        folder_passphrase,
        folder_passphrase_signature,
        folder_hash_key,
    })
}

/// Encrypt `data` to `recipient`, optionally inline-signing with `signer`, and
/// return the armored PGP message. Mirrors C# `PgpEncrypter.EncryptAndSign`
/// (and the encrypt-only path when `signer` is `None`).
pub(crate) fn encrypt_and_sign(
    recipient: &SignedSecretKey,
    signer: Option<&PrivateKey>,
    data: &[u8],
    text: bool,
    compress: bool,
) -> Result<String, CryptoError> {
    recipient_encryption_key(
        recipient,
        EncryptSignOp {
            data: data.to_vec(),
            signer,
            text,
            compress,
        },
    )
}

/// Produce an armored detached signature over `data` by `signer`'s primary
/// (signing) key. Mirrors C# `PgpPrivateKey.Sign` / `SignDetached`.
pub(crate) fn sign_detached(signer: &PrivateKey, data: &[u8]) -> Result<String, CryptoError> {
    let mut rng = rand_08::thread_rng();
    let key = &signer.signing_key().primary_key;
    let pw = signer.password();

    let mut config = SignatureConfig::from_key(&mut rng, key, SignatureType::Binary)
        .map_err(|e| CryptoError::Encrypt(format!("signature config: {e}")))?;

    // `from_key` leaves the subpacket lists empty, which produces a signature with
    // a zero creation time and a zero (missing) issuer key id. GopenPGP — what the
    // Proton server verifies with — rejects such signatures ("Invalid manifest
    // signature"). Mirror rPGP's own MessageBuilder: stamp the issuer fingerprint +
    // creation time in the hashed subpackets and the issuer key id in the unhashed.
    config.hashed_subpackets = vec![
        Subpacket::regular(SubpacketData::IssuerFingerprint(key.fingerprint()))
            .map_err(|e| CryptoError::Encrypt(format!("issuer fingerprint subpacket: {e}")))?,
        Subpacket::regular(SubpacketData::SignatureCreationTime(
            pgp::types::Timestamp::now(),
        ))
        .map_err(|e| CryptoError::Encrypt(format!("creation-time subpacket: {e}")))?,
    ];
    if key.version() <= KeyVersion::V4 {
        config.unhashed_subpackets = vec![
            Subpacket::regular(SubpacketData::IssuerKeyId(key.legacy_key_id()))
                .map_err(|e| CryptoError::Encrypt(format!("issuer subpacket: {e}")))?,
        ];
    }

    let signature = config
        .sign(key, &pw, data)
        .map_err(|e| CryptoError::Encrypt(format!("detached sign: {e}")))?;

    DetachedSignature::new(signature)
        .to_armored_string(ArmorOptions::default())
        .map_err(|e| CryptoError::Encrypt(format!("armor signature: {e}")))
}

/// The `context@proton.ch` notation name of a GopenPGP signature context.
const SIGNATURE_CONTEXT_NOTATION: &[u8] = b"context@proton.ch";

/// Like [`sign_detached`] with a critical signature context, returning the
/// binary signature packet. Ported from the SDK's
/// `sign_detached_binary_with_context`; sharing endpoints carry these as
/// base64 of the packet.
pub(crate) fn sign_detached_binary_with_context(
    signer: &PrivateKey,
    data: &[u8],
    context: &str,
) -> Result<Vec<u8>, CryptoError> {
    let mut rng = rand_08::thread_rng();
    let key = &signer.signing_key().primary_key;
    let pw = signer.password();

    let mut config = SignatureConfig::from_key(&mut rng, key, SignatureType::Binary)
        .map_err(|e| CryptoError::Encrypt(format!("signature config: {e}")))?;
    config.hashed_subpackets = vec![
        Subpacket::regular(SubpacketData::IssuerFingerprint(key.fingerprint()))
            .map_err(|e| CryptoError::Encrypt(format!("issuer fingerprint subpacket: {e}")))?,
        Subpacket::regular(SubpacketData::SignatureCreationTime(
            pgp::types::Timestamp::now(),
        ))
        .map_err(|e| CryptoError::Encrypt(format!("creation-time subpacket: {e}")))?,
        Subpacket::critical(SubpacketData::Notation(pgp::packet::Notation {
            readable: true,
            name: Bytes::from_static(SIGNATURE_CONTEXT_NOTATION),
            value: Bytes::copy_from_slice(context.as_bytes()),
        }))
        .map_err(|e| CryptoError::Encrypt(format!("context notation subpacket: {e}")))?,
    ];
    if key.version() <= KeyVersion::V4 {
        config.unhashed_subpackets = vec![
            Subpacket::regular(SubpacketData::IssuerKeyId(key.legacy_key_id()))
                .map_err(|e| CryptoError::Encrypt(format!("issuer subpacket: {e}")))?,
        ];
    }

    let signature = config
        .sign(key, &pw, data)
        .map_err(|e| CryptoError::Encrypt(format!("detached sign: {e}")))?;
    let mut bytes = Vec::new();
    pgp::ser::Serialize::to_writer(&DetachedSignature::new(signature), &mut bytes)
        .map_err(|e| CryptoError::Encrypt(format!("serialize signature: {e}")))?;
    Ok(bytes)
}

/// Inline encrypt-and-sign against a selected recipient public key.
struct EncryptSignOp<'a> {
    data: Vec<u8>,
    signer: Option<&'a PrivateKey>,
    text: bool,
    compress: bool,
}

impl RecipientOp for EncryptSignOp<'_> {
    type Out = String;

    fn run(self, pubkey: &impl EncryptionKey) -> pgp::errors::Result<String> {
        let mut rng = rand_08::thread_rng();
        let mut builder = MessageBuilder::from_bytes(Bytes::new(), self.data)
            .seipd_v1(&mut rng, SymmetricKeyAlgorithm::AES256);

        if self.compress {
            builder.compression(CompressionAlgorithm::ZLIB);
        }
        if self.text {
            builder.sign_text();
        }
        if let Some(signer) = self.signer {
            builder.sign(
                &signer.signing_key().primary_key,
                signer.password(),
                HashAlgorithm::Sha256,
            );
        }

        builder.encrypt_to_key(&mut rng, pubkey)?;
        builder.to_armored_string(&mut rng, ArmorOptions::default())
    }
}

/// The crypto payload `volumes/{vid}/shares` needs to create a standard
/// share on a node, and the unsent share passphrase session key that a
/// public link wraps under its password.
pub struct StandardShareMaterial {
    pub share_key_armored: String,
    /// The share passphrase encrypted to both the node key and the address
    /// key.
    pub share_passphrase: String,
    pub share_passphrase_signature: String,
    /// The node passphrase's session key, encrypted to the share key.
    pub passphrase_key_packet: String,
    /// The node name's session key, encrypted to the share key.
    pub name_key_packet: String,
    pub share_session_key: super::content::ContentKey,
}

/// Build a standard share over a node, as the SDK's
/// `build_standard_share_material` and the web client's
/// `generateShareKeys` do.
pub fn build_standard_share_material(
    node_key: &PrivateKey,
    node_passphrase_session_key: &super::content::ContentKey,
    node_name_session_key: &super::content::ContentKey,
    address_key: &PrivateKey,
) -> Result<StandardShareMaterial, CryptoError> {
    let generated = generate_node_key()?;
    let share_session_key = super::content::ContentKey::generate();
    let share_passphrase =
        share_session_key.encrypt_message_to(&[node_key, address_key], &generated.passphrase)?;
    let share_passphrase_signature = address_key.sign_detached(&generated.passphrase)?;
    let passphrase_key_packet =
        BASE64.encode(node_passphrase_session_key.to_packet(&generated.key)?);
    let name_key_packet = BASE64.encode(node_name_session_key.to_packet(&generated.key)?);
    Ok(StandardShareMaterial {
        share_key_armored: generated.locked_armored,
        share_passphrase,
        share_passphrase_signature,
        passphrase_key_packet,
        name_key_packet,
        share_session_key,
    })
}
