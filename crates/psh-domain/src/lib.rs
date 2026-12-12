//! Domain model, ports and application services.
//!
//! Layering (see `docs/ARCHITECTURE.md`):
//!
//! * [`model`] — plain data: users, keys, addresses, sessions. No behaviour
//!   beyond invariants.
//! * [`ports`] — the traits the outside world implements: persistence and the
//!   clock. Adapters live in other crates (`psh-store`).
//! * [`services`] — use cases (sign in, refresh, read the account). They own
//!   the rules and talk only to ports, so they are tested without a database
//!   or HTTP.
//!
//! Nothing here knows about HTTP or JSON; `psh-api` translates between the
//! wire (`psh-wire`) and these types.

pub mod error;
pub mod events;
pub mod ids;
pub mod model;
pub mod pgp;
pub mod ports;
pub mod secret;
pub mod services;
pub mod storage_token;
#[cfg(any(test, feature = "testing"))]
pub mod testing;
pub mod throttle;
pub mod time;
pub mod totp;

pub use error::{Error, Result};
