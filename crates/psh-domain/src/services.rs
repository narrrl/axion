//! Application services: one per area of the API.

mod access;
pub mod account;
pub mod admin;
pub mod auth;
pub mod devices;
pub mod diagnostics;
pub mod drive;
pub mod files;
pub mod mail;
pub mod photos;
pub mod public_links;
pub mod search_indexes;
pub mod settings;
pub mod sharing;
pub mod signup;
pub mod trash;

pub use access::PresentedLinks;
