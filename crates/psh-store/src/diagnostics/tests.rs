use psh_domain::ports::DiagnosticsStore;

use crate::Backend;
use crate::files::tests::{T0, fixture};

#[tokio::test]
async fn stats_count_the_instance_without_naming_anything() {
    let f = fixture().await;
    let stats = f.store.instance_stats(T0).await.unwrap();

    assert!(stats.schema_version >= 9);
    let product = match f.store.backend() {
        Backend::Sqlite => "SQLite ",
        Backend::Postgres => "PostgreSQL ",
    };
    assert!(stats.database.starts_with(product), "{}", stats.database);
    let count = |name: &str| stats.counters.get(name).copied();
    assert_eq!(count("users"), Some(1));
    assert_eq!(count("users.disabled"), Some(0));
    assert_eq!(count("volumes.regular.active"), Some(1));
    assert_eq!(count("shares.main"), Some(1));
    assert_eq!(count("links.folder.active"), Some(1));
    assert_eq!(count("blocks.bytes"), Some(0));
    assert_eq!(count("sessions.live"), Some(0));

    // Counter names are fixed words and splits, never stored values.
    let username = "alice";
    assert!(stats.counters.keys().all(|name| !name.contains(username)));
}
