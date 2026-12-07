//! The `psh` binary's building blocks, as a library so the conformance
//! suite can start a real server in-process.

pub mod admin_token;
pub mod backup;
pub mod config;
mod dashboard;
pub mod diagnose;
pub mod jobs;
pub mod ops;
pub mod plugins;
pub mod server;
pub mod size;
pub mod system_mail;
pub mod telemetry;
mod web;
