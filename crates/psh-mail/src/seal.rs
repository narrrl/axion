//! Encrypting received mail to its recipient.
//!
//! The complete message is encrypted as received, so a client gets back
//! exactly the bytes the sender's server sent. Next to it goes a small
//! summary of the headers, encrypted to the same key, so a client can list
//! a mailbox without fetching every body.

use std::io::Cursor;

use async_trait::async_trait;
use bytes::Bytes;
use mail_parser::{Address, MessageParser};
use pgp::composed::{ArmorOptions, Deserializable, MessageBuilder, SignedPublicKey};
use pgp::crypto::sym::SymmetricKeyAlgorithm;
use pgp::types::{CompressionAlgorithm, EncryptionKey, KeyDetails};
use psh_domain::model::mail::SealedMail;
use psh_domain::ports::MailSealer;
use psh_domain::{Error, Result};
use serde_json::{Value, json};

/// Characters of body text kept in the summary.
const SNIPPET_LENGTH: usize = 160;

/// Seals with rPGP, on the blocking thread pool.
#[derive(Debug, Clone, Copy, Default)]
pub struct PgpSealer;

#[async_trait]
impl MailSealer for PgpSealer {
    async fn seal(&self, public_key: &str, raw: Bytes) -> Result<SealedMail> {
        let public_key = public_key.to_owned();
        tokio::task::spawn_blocking(move || seal(&public_key, &raw))
            .await
            .map_err(Error::internal)?
    }
}

/// Encrypt `raw` and its header summary to the encryption key of
/// `public_key` (armored).
pub fn seal(public_key: &str, raw: &[u8]) -> Result<SealedMail> {
    let (key, _) = SignedPublicKey::from_armor_single(Cursor::new(public_key.as_bytes()))
        .map_err(|_| Error::internal("an address has an unreadable public key"))?;
    let summary = serde_json::to_vec(&summarize(raw)).map_err(Error::internal)?;
    let header = String::from_utf8(encrypt(&key, summary, true)?).map_err(Error::internal)?;
    let body = encrypt(&key, raw.to_vec(), false)?;
    Ok(SealedMail { header, body })
}

/// Encrypt to the key's encryption-capable key: the primary if it can,
/// else the first subkey that can (Proton keys sign with the primary and
/// encrypt with an X25519 subkey).
fn encrypt(key: &SignedPublicKey, data: Vec<u8>, armored: bool) -> Result<Vec<u8>> {
    if key.primary_key.algorithm().can_encrypt() {
        return encrypt_to(&key.primary_key, data, armored);
    }
    let subkey = key
        .public_subkeys
        .iter()
        .find(|subkey| subkey.key.algorithm().can_encrypt())
        .ok_or_else(|| Error::internal("an address key cannot encrypt"))?;
    encrypt_to(subkey, data, armored)
}

fn encrypt_to(recipient: &impl EncryptionKey, data: Vec<u8>, armored: bool) -> Result<Vec<u8>> {
    let mut rng = rand::thread_rng();
    let mut builder =
        MessageBuilder::from_bytes("", data).seipd_v1(&mut rng, SymmetricKeyAlgorithm::AES256);
    builder.compression(CompressionAlgorithm::ZLIB);
    builder
        .encrypt_to_key(&mut rng, recipient)
        .map_err(Error::internal)?;
    if armored {
        builder
            .to_armored_string(&mut rng, ArmorOptions::default())
            .map(String::into_bytes)
    } else {
        builder.to_vec(&mut rng)
    }
    .map_err(Error::internal)
}

/// The header summary: `From`, `To`, `Cc` and `ReplyTo` as lists of
/// `{Name, Address}`, `Subject`, `Date` (Unix time), `MessageID`,
/// `Snippet` (the start of the text body) and `Attachments` (a count).
/// Fields the message lacks are null or empty. A message that does not
/// parse gets an empty summary; its body is still stored.
pub fn summarize(raw: &[u8]) -> Value {
    let Some(message) = MessageParser::default().parse(raw) else {
        return json!({
            "From": [], "To": [], "Cc": [], "ReplyTo": [], "Subject": null, "Date": null,
            "MessageID": null, "Snippet": "", "Attachments": 0,
        });
    };
    let snippet: String = message
        .body_preview(SNIPPET_LENGTH)
        .map(|text| {
            text.split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .chars()
                .take(SNIPPET_LENGTH)
                .collect()
        })
        .unwrap_or_default();
    json!({
        "From": addresses(message.from()),
        "To": addresses(message.to()),
        "Cc": addresses(message.cc()),
        "ReplyTo": addresses(message.reply_to()),
        "Subject": message.subject(),
        "Date": message.date().filter(|date| date.is_valid()).map(|date| date.to_timestamp()),
        "MessageID": message.message_id(),
        "Snippet": snippet,
        "Attachments": message.attachment_count(),
    })
}

fn addresses(address: Option<&Address<'_>>) -> Value {
    address
        .map(|address| {
            address
                .iter()
                .map(|addr| json!({"Name": addr.name(), "Address": addr.address()}))
                .collect()
        })
        .unwrap_or_else(|| Value::Array(Vec::new()))
}

#[cfg(test)]
mod tests {
    use proton_sdk::crypto::PrivateKey;

    use super::*;

    const MESSAGE: &[u8] = b"From: Alice Example <alice@example.org>\r\n\
To: carol@example.test, \"Dave\" <dave@example.test>\r\n\
Subject: =?utf-8?q?Gr=C3=BC=C3=9Fe?=\r\n\
Date: Tue, 1 Dec 2026 10:00:00 +0000\r\n\
Message-ID: <1@example.org>\r\n\
Content-Type: text/plain; charset=utf-8\r\n\
\r\n\
Hello   there,\r\nsee you soon.\r\n";

    #[test]
    fn summarizes_headers_and_the_start_of_the_body() {
        let summary = summarize(MESSAGE);
        assert_eq!(summary["From"][0]["Name"], "Alice Example");
        assert_eq!(summary["From"][0]["Address"], "alice@example.org");
        assert_eq!(summary["To"][1]["Name"], "Dave");
        assert_eq!(summary["To"].as_array().unwrap().len(), 2);
        assert_eq!(summary["Subject"], "Grüße");
        assert_eq!(summary["Date"], 1_796_119_200);
        assert_eq!(summary["MessageID"], "1@example.org");
        assert_eq!(summary["Snippet"], "Hello there, see you soon.");
        assert_eq!(summary["Attachments"], 0);
        assert_eq!(summarize(b"")["Subject"], Value::Null);
    }

    #[test]
    fn only_the_address_key_opens_a_sealed_message() {
        let generated = proton_sdk::crypto::generate_node_key().unwrap();
        let (secret, _) = pgp::composed::SignedSecretKey::from_armor_single(Cursor::new(
            generated.locked_armored.as_bytes(),
        ))
        .unwrap();
        let public = secret
            .to_public_key()
            .to_armored_string(ArmorOptions::default())
            .unwrap();
        let key =
            PrivateKey::from_armored(&generated.locked_armored, &generated.passphrase).unwrap();
        let sealed = seal(&public, MESSAGE).unwrap();
        assert!(sealed.header.starts_with("-----BEGIN PGP MESSAGE-----"));
        assert_eq!(key.decrypt_binary_message(&sealed.body).unwrap(), MESSAGE);
        let summary: Value =
            serde_json::from_slice(&key.decrypt_armored_message(&sealed.header).unwrap()).unwrap();
        assert_eq!(summary["Subject"], "Grüße");
        // Nothing of the plain text is visible in what is stored.
        assert!(!sealed.body.windows(5).any(|w| w == b"Hello"));
    }
}
