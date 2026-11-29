//! Wire types of the Proton API.
//!
//! This crate is the single place that knows how Proton spells things on the
//! wire: PascalCase field names, booleans as `0`/`1`, the `{"Code": …}`
//! envelope every response carries, and the numeric response codes clients
//! branch on. It holds no logic, so the shapes can be checked against the
//! upstream OpenAPI schema (`sdk/client/js/src/internal/apiService/*Types.ts`)
//! line by line.
//!
//! Request types derive `Deserialize` and ignore unknown fields, because
//! clients send more than the server needs. Response types derive `Serialize`.

pub mod auth;
pub mod code;
pub mod core;
pub mod devices;
pub mod drive;
pub mod envelope;
pub mod extensions;
pub mod files;
pub mod photos;
pub mod public_links;
pub mod sharing;
pub mod trash;

pub use code::Code;
pub use envelope::{ErrorBody, Ok};

/// Proton's boolean: `0` or `1` on the wire.
pub fn flag(value: bool) -> u8 {
    u8::from(value)
}
