//! Mail adapters: how mail reaches the server.
//!
//! - [`seal`]: the [`MailSealer`](psh_domain::ports::MailSealer) that
//!   encrypts each received message to its recipient with OpenPGP.
//! - [`lmtp`]: an LMTP listener (RFC 2033) that a mail transfer agent such
//!   as Postfix or Stalwart delivers to.
//!
//! Neither logs addresses, subjects or content.

pub mod lmtp;
pub mod seal;

pub use lmtp::{Delivery, Lmtp};
pub use seal::PgpSealer;
