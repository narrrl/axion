//! Mail: messages received for an address on this instance.
//!
//! Mail reaches the server in plain text (over LMTP from the mail transfer
//! agent in front of it), and is encrypted to the recipient address's public
//! key before anything is stored. The server keeps only what it needs to
//! file and count messages: the mailbox, the flags, the arrival time and the
//! size. Sender, recipients, subject and content are in the encrypted
//! header summary and body, which only the user's keys open.

use crate::ids::{AddressId, BlockId, MailId};
use crate::time::UnixTime;
use crate::{Error, Result};

/// Where a message is filed. Each message is in exactly one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Mailbox {
    Inbox,
    Archive,
    Spam,
    Trash,
}

impl Mailbox {
    pub const ALL: [Mailbox; 4] = [
        Mailbox::Inbox,
        Mailbox::Archive,
        Mailbox::Spam,
        Mailbox::Trash,
    ];

    /// The wire and database code.
    pub fn code(self) -> u8 {
        match self {
            Mailbox::Inbox => 0,
            Mailbox::Archive => 1,
            Mailbox::Spam => 2,
            Mailbox::Trash => 3,
        }
    }

    pub fn from_code(code: i64) -> Result<Self> {
        match code {
            0 => Ok(Mailbox::Inbox),
            1 => Ok(Mailbox::Archive),
            2 => Ok(Mailbox::Spam),
            3 => Ok(Mailbox::Trash),
            _ => Err(Error::invalid(
                "Mailbox must be 0 (inbox), 1 (archive), 2 (spam) or 3 (trash)",
            )),
        }
    }
}

/// A stored message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MailMessage {
    pub id: MailId,
    pub address_id: AddressId,
    pub mailbox: Mailbox,
    pub seen: bool,
    pub flagged: bool,
    /// When this server accepted the message.
    pub received_at: UnixTime,
    /// Bytes of the encrypted body in the blob store; what the message
    /// costs against the quota.
    pub size: i64,
    pub blob_id: BlockId,
    /// The armored OpenPGP message holding the header summary (see
    /// [`SealedMail::header`]).
    pub header: String,
}

/// What a change to a message sets; `None` leaves a field as it is.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MailUpdate {
    pub mailbox: Option<Mailbox>,
    pub seen: Option<bool>,
    pub flagged: Option<bool>,
}

/// How many messages a mailbox holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MailboxCount {
    pub mailbox: Mailbox,
    pub total: i64,
    pub unread: i64,
}

/// A received message, encrypted to the recipient.
#[derive(Debug, Clone)]
pub struct SealedMail {
    /// Armored OpenPGP message of a JSON object summarizing the headers:
    /// `From`, `To`, `Cc`, `Subject`, `Date`, `MessageID`, `Snippet` and
    /// `Attachments`, for listing without fetching the body.
    pub header: String,
    /// Binary OpenPGP message of the complete RFC 5322 message as received.
    pub body: Vec<u8>,
}
