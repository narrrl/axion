//! What `psh diagnose` reports about an instance.

use std::collections::BTreeMap;

/// Instance-wide counts, safe to hand to someone helping debug the
/// instance: numbers only, never names, emails, IDs or key material.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InstanceStats {
    /// The newest applied migration.
    pub schema_version: i64,
    /// The database engine and its version, e.g. `SQLite 3.46.0`.
    pub database: String,
    /// Named counters, e.g. `links.file.active` or `blocks.bytes`. Names are
    /// stable so reports can be compared over time.
    pub counters: BTreeMap<String, i64>,
}
