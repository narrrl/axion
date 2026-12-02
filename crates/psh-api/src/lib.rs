//! The HTTP API: Proton's wire protocol on top of the `psh-domain` services.
//!
//! Handlers are thin. Each one extracts and decodes the request
//! ([`extract`]), calls one service method, and maps the result to a wire
//! type (`psh-wire`). Errors become Proton envelopes in exactly one place
//! ([`error`]).
//!
//! Requests the server does not implement get a Proton-shaped 404 and a
//! `warn` log line naming the endpoint, so a client exercising a missing
//! part of the API shows up in the logs instead of failing silently.

pub mod client_address;
pub mod error;
pub mod extract;
pub mod faults;
pub mod metrics;
mod observe;
pub mod push;
mod routes;
pub mod state;

pub use client_address::TrustedProxies;
pub use faults::{FaultProfile, Faults};
pub use metrics::{Metrics, metrics_router};
pub use observe::export_traces;
pub use routes::router;
pub use state::{AppState, ServerInfo};
