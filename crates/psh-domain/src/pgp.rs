//! OpenPGP message framing, without any cryptography.
//!
//! Sharing hands one encrypted message to several readers by adding a key
//! packet per reader: a PKESK that wraps the same session key for another
//! public key. Clients produce those key packets; the server only splices
//! them into the stored message, next to the packets already there, so that
//! whoever holds the matching private key can decrypt it (RFC 9580, sections
//! 4.2 and 6).

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;

use crate::{Error, Result};

const BEGIN: &str = "-----BEGIN PGP MESSAGE-----";
const END: &str = "-----END PGP MESSAGE-----";
/// Public-key encrypted session key packet.
const TAG_PKESK: u8 = 1;
/// Symmetric-key encrypted session key packet.
const TAG_SKESK: u8 = 3;

/// An armored message split into its session key packets and the
/// encrypted data that follows them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    /// Each session key packet with its header, in message order.
    pub key_packets: Vec<Vec<u8>>,
    /// Everything after the key packets: the encrypted data packet.
    pub data: Vec<u8>,
}

impl Message {
    /// Parse an ASCII-armored message.
    pub fn from_armored(armored: &str) -> Result<Self> {
        Self::from_bytes(&dearmor(armored)?)
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        let mut key_packets = Vec::new();
        let mut rest = bytes;
        while !rest.is_empty() {
            let (tag, len) = header(rest)?;
            if tag != TAG_PKESK && tag != TAG_SKESK {
                break;
            }
            key_packets.push(rest[..len].to_vec());
            rest = &rest[len..];
        }
        if rest.is_empty() {
            return Err(malformed("the message has no encrypted data"));
        }
        Ok(Self {
            key_packets,
            data: rest.to_vec(),
        })
    }

    /// The same data with `key_packets` in front of it, armored.
    pub fn armored_with(&self, key_packets: &[&[u8]]) -> String {
        let mut bytes = Vec::new();
        for packet in key_packets {
            bytes.extend_from_slice(packet);
        }
        bytes.extend_from_slice(&self.data);
        armor(&bytes)
    }
}

/// Decode a base64 key packet as clients send it (`KeyPacket`,
/// `NameKeyPacket` and the like): one PKESK with its header.
pub fn key_packet(base64: &str) -> Result<Vec<u8>> {
    single_packet(base64, TAG_PKESK).map_err(|_| {
        Error::invalid("a key packet must be exactly one public-key session key packet")
    })
}

/// Decode a base64 key packet sealed with a password
/// (`SharePassphraseKeyPacket` of a public link): one SKESK with its header.
pub fn password_key_packet(base64: &str) -> Result<Vec<u8>> {
    single_packet(base64, TAG_SKESK).map_err(|_| {
        Error::invalid("a password key packet must be exactly one symmetric-key session key packet")
    })
}

fn single_packet(base64: &str, expected: u8) -> Result<Vec<u8>> {
    let bytes = BASE64
        .decode(base64.trim())
        .map_err(|_| Error::invalid("not base64"))?;
    let (tag, len) = header(&bytes)?;
    if tag != expected || len != bytes.len() {
        return Err(Error::invalid("not one packet of the expected kind"));
    }
    Ok(bytes)
}

/// `armored` with `extra` key packets added after its own.
pub fn with_key_packets(armored: &str, extra: &[&[u8]]) -> Result<String> {
    let message = Message::from_armored(armored)?;
    let mut packets: Vec<&[u8]> = message.key_packets.iter().map(Vec::as_slice).collect();
    packets.extend_from_slice(extra);
    Ok(message.armored_with(&packets))
}

/// The tag and full length (header included) of the packet at the start of
/// `bytes`. Partial body lengths are not followed: session key packets never
/// use them, and parsing stops at the first packet that is not one.
fn header(bytes: &[u8]) -> Result<(u8, usize)> {
    let first = *bytes.first().ok_or_else(|| malformed("truncated packet"))?;
    if first & 0x80 == 0 {
        return Err(malformed("not a packet header"));
    }
    let (tag, header_len, body_len) = if first & 0x40 != 0 {
        let tag = first & 0x3f;
        let o1 = usize::from(*bytes.get(1).ok_or_else(|| malformed("truncated header"))?);
        match o1 {
            0..=191 => (tag, 2, Some(o1)),
            192..=223 => {
                let o2 = usize::from(*bytes.get(2).ok_or_else(|| malformed("truncated header"))?);
                (tag, 3, Some(((o1 - 192) << 8) + o2 + 192))
            }
            255 => {
                let raw = bytes
                    .get(2..6)
                    .ok_or_else(|| malformed("truncated header"))?;
                let len = u32::from_be_bytes([raw[0], raw[1], raw[2], raw[3]]);
                (tag, 6, Some(len as usize))
            }
            // Partial body length.
            _ => (tag, 2, None),
        }
    } else {
        let tag = (first >> 2) & 0x0f;
        match first & 0x03 {
            0 => {
                let len = *bytes.get(1).ok_or_else(|| malformed("truncated header"))?;
                (tag, 2, Some(usize::from(len)))
            }
            1 => {
                let raw = bytes
                    .get(1..3)
                    .ok_or_else(|| malformed("truncated header"))?;
                (
                    tag,
                    3,
                    Some(usize::from(u16::from_be_bytes([raw[0], raw[1]]))),
                )
            }
            2 => {
                let raw = bytes
                    .get(1..5)
                    .ok_or_else(|| malformed("truncated header"))?;
                let len = u32::from_be_bytes([raw[0], raw[1], raw[2], raw[3]]);
                (tag, 5, Some(len as usize))
            }
            // Indeterminate length: the rest of the message.
            _ => (tag, 1, None),
        }
    };
    let len = match body_len {
        Some(body) => header_len + body,
        None if tag == TAG_PKESK || tag == TAG_SKESK => {
            return Err(malformed("a session key packet has no definite length"));
        }
        None => bytes.len(),
    };
    if len > bytes.len() {
        return Err(malformed("truncated packet"));
    }
    Ok((tag, len))
}

fn malformed(what: &str) -> Error {
    Error::invalid(format!("malformed OpenPGP message: {what}"))
}

/// The binary content of an armored message. Armor headers are skipped and
/// the checksum, when present, is checked.
pub fn dearmor(armored: &str) -> Result<Vec<u8>> {
    let mut lines = armored.lines().map(str::trim);
    if !lines.by_ref().any(|line| line == BEGIN) {
        return Err(malformed("no armor header"));
    }
    // Armor headers ("Version: …") end at the first blank line. Some
    // writers leave the blank line out when there are no headers.
    let mut body = String::new();
    let mut checksum = None;
    let mut in_headers = true;
    let mut ended = false;
    for line in lines {
        if line == END {
            ended = true;
            break;
        }
        if in_headers {
            if line.is_empty() {
                in_headers = false;
                continue;
            }
            if line.contains(": ") {
                continue;
            }
            in_headers = false;
        }
        if let Some(sum) = line.strip_prefix('=') {
            checksum = Some(sum.to_owned());
        } else {
            body.push_str(line);
        }
    }
    if !ended {
        return Err(malformed("no armor footer"));
    }
    let bytes = BASE64
        .decode(body)
        .map_err(|_| malformed("invalid base64 in the armor"))?;
    if let Some(sum) = checksum {
        let expected = BASE64
            .decode(sum)
            .map_err(|_| malformed("invalid armor checksum"))?;
        if expected != crc24(&bytes).to_be_bytes()[1..] {
            return Err(malformed("armor checksum mismatch"));
        }
    }
    Ok(bytes)
}

/// Armor `bytes` as a PGP message, with a checksum.
pub fn armor(bytes: &[u8]) -> String {
    let encoded = BASE64.encode(bytes);
    let mut out = String::with_capacity(encoded.len() + encoded.len() / 64 + 80);
    out.push_str(BEGIN);
    out.push_str("\n\n");
    for chunk in encoded.as_bytes().chunks(64) {
        // Base64 output is ASCII.
        out.push_str(std::str::from_utf8(chunk).unwrap_or_default());
        out.push('\n');
    }
    out.push('=');
    out.push_str(&BASE64.encode(&crc24(bytes).to_be_bytes()[1..]));
    out.push('\n');
    out.push_str(END);
    out.push('\n');
    out
}

fn crc24(bytes: &[u8]) -> u32 {
    const INIT: u32 = 0x00B7_04CE;
    const POLY: u32 = 0x0186_4CFB;
    let mut crc = INIT;
    for &byte in bytes {
        crc ^= u32::from(byte) << 16;
        for _ in 0..8 {
            crc <<= 1;
            if crc & 0x0100_0000 != 0 {
                crc ^= POLY;
            }
        }
    }
    crc & 0x00FF_FFFF
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A PKESK with a new-format header and a body of `len` bytes.
    fn pkesk(len: u8, fill: u8) -> Vec<u8> {
        let mut packet = vec![0xC0 | TAG_PKESK, len];
        packet.extend(std::iter::repeat_n(fill, usize::from(len)));
        packet
    }

    /// A SEIPD packet with an old-format two-byte length.
    fn seipd(len: u16) -> Vec<u8> {
        let mut packet = vec![0x80 | (18 << 2) | 1];
        packet.extend_from_slice(&len.to_be_bytes());
        packet.extend(std::iter::repeat_n(0xAB, usize::from(len)));
        packet
    }

    #[test]
    fn key_packets_are_spliced_in_after_the_existing_ones() {
        let first = pkesk(20, 1);
        let data = seipd(300);
        let original = armor(&[first.clone(), data.clone()].concat());
        let extra = pkesk(30, 2);

        let combined = with_key_packets(&original, &[&extra]).unwrap();
        let message = Message::from_armored(&combined).unwrap();
        assert_eq!(message.key_packets, [first, extra]);
        assert_eq!(message.data, data);
    }

    #[test]
    fn password_key_packets_are_one_skesk() {
        let mut skesk = vec![0xC0 | TAG_SKESK, 4];
        skesk.extend([4, 9, 3, 1]);
        assert_eq!(password_key_packet(&BASE64.encode(&skesk)).unwrap(), skesk);
        assert!(password_key_packet(&BASE64.encode(pkesk(4, 1))).is_err());
        assert!(key_packet(&BASE64.encode(&skesk)).is_err());
        assert!(password_key_packet(&BASE64.encode([skesk.clone(), skesk].concat())).is_err());
    }

    #[test]
    fn armor_round_trips_with_headers_and_checksum() {
        let bytes = [pkesk(10, 3), seipd(5)].concat();
        let armored = armor(&bytes);
        assert_eq!(dearmor(&armored).unwrap(), bytes);
        let with_headers = armored.replacen("\n\n", "\nVersion: test\nComment: x\n\n", 1);
        assert_eq!(dearmor(&with_headers).unwrap(), bytes);
        let no_blank = armored.replacen("\n\n", "\n", 1);
        assert_eq!(dearmor(&no_blank).unwrap(), bytes);
        let corrupt = armored.replacen("=", "=AAAA\n#", 1);
        assert!(dearmor(&corrupt).is_err());
    }

    #[test]
    fn crc24_matches_the_rfc_example() {
        assert_eq!(crc24(b""), 0x00B7_04CE);
        assert_eq!(crc24(b"123456789"), 0x0021_CF02);
    }

    #[test]
    fn key_packets_from_clients_are_checked() {
        let packet = pkesk(12, 9);
        assert_eq!(key_packet(&BASE64.encode(&packet)).unwrap(), packet);
        assert!(key_packet("not base64!").is_err());
        assert!(key_packet(&BASE64.encode(seipd(4))).is_err());
        assert!(key_packet(&BASE64.encode([packet.clone(), packet].concat())).is_err());
    }

    #[test]
    fn a_message_without_data_is_refused() {
        assert!(Message::from_bytes(&pkesk(4, 0)).is_err());
        assert!(Message::from_bytes(&[0xC1, 50, 1]).is_err());
    }
}
