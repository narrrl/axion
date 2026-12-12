//! Runs enabled server halves: delivers instance events to those granted
//! `events`, and calls `axion_on_tick` on those with a schedule.
//!
//! Events wait in a bounded queue and run after the request that caused
//! them has answered; a full queue drops events and counts them. A plugin
//! that fails [`MAX_FAILURES`] calls in a row is disabled, as if the
//! operator had turned it off, and the dashboard shows why.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use psh_domain::events::{EventSink, Stamped};
use psh_domain::model::plugins::InstalledPlugin;
use psh_domain::ports::PluginStore;
use tokio::sync::mpsc;

use super::runtime::{self, Call, Compiled, Grants, PluginContext};
use super::{Manifest, PluginService};

/// Events that may wait for plugins.
const QUEUE: usize = 1024;
/// Failed calls in a row before a plugin is disabled.
pub const MAX_FAILURES: u32 = 5;
/// How often the host looks for plugins whose tick is due.
const TICK_CHECK: Duration = Duration::from_secs(30);

/// The event sink services emit into.
#[derive(Debug, Clone)]
pub struct PluginEvents {
    queue: mpsc::Sender<Stamped>,
    dropped: Arc<AtomicU64>,
}

impl EventSink for PluginEvents {
    fn emit(&self, event: Stamped) {
        if self.queue.try_send(event).is_err() {
            self.dropped.fetch_add(1, Ordering::Relaxed);
        }
    }
}

/// What the dashboard shows about server halves.
#[derive(Debug, Clone, Default)]
pub struct HostStatus {
    pub dropped: u64,
    /// Plugins the host disabled, and the last error of each.
    pub faults: HashMap<String, String>,
}

/// Shared between the host task and the dashboard.
#[derive(Debug, Clone, Default)]
pub struct HostHealth {
    dropped: Arc<AtomicU64>,
    faults: Arc<Mutex<HashMap<String, String>>>,
}

impl HostHealth {
    pub fn status(&self) -> HostStatus {
        HostStatus {
            dropped: self.dropped.load(Ordering::Relaxed),
            faults: self.faults.lock().expect("faults").clone(),
        }
    }

    /// Forget a fault, when the operator turns the plugin on again.
    pub fn clear(&self, id: &str) {
        self.faults.lock().expect("faults").remove(id);
    }
}

/// A sink for services and the receiving end for [`run`].
pub fn channel(health: &HostHealth) -> (PluginEvents, mpsc::Receiver<Stamped>) {
    let (queue, events) = mpsc::channel(QUEUE);
    (
        PluginEvents {
            queue,
            dropped: health.dropped.clone(),
        },
        events,
    )
}

struct Loaded {
    version: String,
    compiled: Compiled,
    context: Arc<PluginContext>,
    every: Option<Duration>,
    next_tick: Option<Instant>,
    failures: u32,
}

/// The host loop: until `events` closes or `stopped` changes.
pub async fn run(
    plugins: PluginService,
    store: Arc<dyn PluginStore>,
    health: HostHealth,
    mut events: mpsc::Receiver<Stamped>,
    mut stopped: tokio::sync::watch::Receiver<bool>,
) {
    let http = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .user_agent(concat!("axion-plugin/", env!("CARGO_PKG_VERSION")))
        .build()
        .expect("an HTTP client");
    let mut loaded: HashMap<String, Loaded> = HashMap::new();
    let mut ticks = tokio::time::interval(TICK_CHECK);
    loop {
        let event = tokio::select! {
            event = events.recv() => match event {
                Some(event) => Some(event),
                None => break,
            },
            _ = ticks.tick() => None,
            _ = stopped.changed() => break,
        };
        refresh(&plugins, &store, &http, &mut loaded).await;
        match event {
            Some(event) => {
                let Ok(json) = serde_json::to_vec(&event) else {
                    continue;
                };
                let json: Arc<[u8]> = json.into();
                for (id, plugin) in &mut loaded {
                    if plugin.context.grants.events {
                        let outcome = call(plugin, Payload::Event(json.clone())).await;
                        settle(&plugins, &health, id, plugin, outcome).await;
                    }
                }
            }
            None => {
                let now = Instant::now();
                for (id, plugin) in &mut loaded {
                    if plugin.next_tick.is_some_and(|due| due <= now) {
                        plugin.next_tick = plugin.every.map(|every| now + every);
                        let outcome = call(plugin, Payload::Tick).await;
                        settle(&plugins, &health, id, plugin, outcome).await;
                    }
                }
            }
        }
    }
}

enum Payload {
    Event(Arc<[u8]>),
    Tick,
}

async fn call(plugin: &Loaded, payload: Payload) -> anyhow::Result<()> {
    let compiled = plugin.compiled.clone();
    let context = plugin.context.clone();
    tokio::task::spawn_blocking(move || match &payload {
        Payload::Event(json) => runtime::run(&compiled, context, Call::Event(json)),
        Payload::Tick => runtime::run(&compiled, context, Call::Tick),
    })
    .await?
}

async fn settle(
    plugins: &PluginService,
    health: &HostHealth,
    id: &str,
    plugin: &mut Loaded,
    outcome: anyhow::Result<()>,
) {
    let Err(error) = outcome else {
        plugin.failures = 0;
        return;
    };
    plugin.failures += 1;
    let message = format!("{error:#}");
    tracing::warn!(plugin = id, failures = plugin.failures, error = %message, "plugin call failed");
    if plugin.failures >= MAX_FAILURES {
        tracing::error!(plugin = id, "plugin disabled after failing repeatedly");
        health
            .faults
            .lock()
            .expect("faults")
            .insert(id.to_owned(), message);
        if let Err(error) = plugins.set_enabled(id, false).await {
            tracing::warn!(plugin = id, error = %error, "could not disable the plugin");
        }
    }
}

/// Load enabled server halves that are new or changed, and drop the rest.
async fn refresh(
    plugins: &PluginService,
    store: &Arc<dyn PluginStore>,
    http: &reqwest::Client,
    loaded: &mut HashMap<String, Loaded>,
) {
    let enabled = match plugins.enabled().await {
        Ok(enabled) => enabled,
        Err(error) => {
            tracing::warn!(error = %error, "listing plugins failed");
            return;
        }
    };
    let mut keep = Vec::new();
    for (plugin, manifest) in enabled {
        let Some(server) = &manifest.server else {
            continue;
        };
        keep.push(plugin.id.clone());
        let config = plugin.config.clone();
        if let Some(current) = loaded.get_mut(&plugin.id)
            && current.version == plugin.version
        {
            if current.context.config != config {
                current.context = Arc::new(context(&plugin, &manifest, store, http));
            }
            continue;
        }
        let path = plugins
            .files(&plugin.id, &plugin.version)
            .join(&server.wasm);
        let compiled = match tokio::fs::read(&path)
            .await
            .map_err(anyhow::Error::from)
            .and_then(|wasm| runtime::compile(&wasm))
        {
            Ok(compiled) => compiled,
            Err(error) => {
                tracing::warn!(plugin = %plugin.id, error = %format!("{error:#}"), "loading a plugin failed");
                continue;
            }
        };
        let every = server.interval();
        loaded.insert(
            plugin.id.clone(),
            Loaded {
                version: plugin.version.clone(),
                compiled,
                context: Arc::new(context(&plugin, &manifest, store, http)),
                every,
                // The first tick comes one interval after loading.
                next_tick: every.map(|every| Instant::now() + every),
                failures: 0,
            },
        );
        tracing::info!(plugin = %plugin.id, version = %plugin.version, "server plugin loaded");
    }
    loaded.retain(|id, _| keep.contains(id));
}

fn context(
    plugin: &InstalledPlugin,
    manifest: &Manifest,
    store: &Arc<dyn PluginStore>,
    http: &reqwest::Client,
) -> PluginContext {
    let granted: Vec<String> = serde_json::from_str(&plugin.permissions).unwrap_or_default();
    // Only what the operator granted and the package still asks for.
    let permissions: Vec<String> = granted
        .into_iter()
        .filter(|p| manifest.permissions.contains(p))
        .collect();
    PluginContext {
        id: plugin.id.clone(),
        config: plugin.config.clone(),
        grants: Grants::from_permissions(&permissions),
        store: store.clone(),
        http: http.clone(),
        runtime: tokio::runtime::Handle::current(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::PluginsConfig;
    use crate::plugins::package;
    use psh_domain::events::{Events, InstanceEvent};
    use psh_domain::time::UnixTime;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// Stores each event under "last", then sends the request its settings
    /// hold, as JSON, unchanged. A `fail` setting makes every call fail.
    const PLUGIN: &str = r#"
(module
  (import "axion" "config" (func $config (result i32)))
  (import "axion" "reply_read" (func $reply_read (param i32)))
  (import "axion" "kv_set" (func $kv_set (param i32 i32 i32 i32) (result i32)))
  (import "axion" "http" (func $http (param i32 i32) (result i32)))
  (memory (export "memory") 2)
  (data (i32.const 0) "last")
  (global $next (mut i32) (i32.const 1024))
  (func $alloc (export "axion_alloc") (param $len i32) (result i32)
    (local $ptr i32)
    (local.set $ptr (global.get $next))
    (global.set $next (i32.add (global.get $next) (local.get $len)))
    (local.get $ptr))
  (func (export "axion_on_event") (param $ptr i32) (param $len i32) (result i32)
    (local $clen i32) (local $cptr i32)
    (drop (call $kv_set (i32.const 0) (i32.const 4) (local.get $ptr) (local.get $len)))
    (local.set $clen (call $config))
    (local.set $cptr (call $alloc (local.get $clen)))
    (call $reply_read (local.get $cptr))
    ;; Settings of "{}" (two bytes) ask for no request.
    (if (i32.le_s (local.get $clen) (i32.const 2)) (then (return (i32.const 0))))
    (if (i32.lt_s (call $http (local.get $cptr) (local.get $clen)) (i32.const 0))
      (then (return (i32.const 1))))
    (i32.const 0)))
"#;

    async fn installed(data: &std::path::Path, permissions: &str) -> PluginService {
        let source = data.join("src");
        std::fs::create_dir_all(&source).unwrap();
        std::fs::write(
            source.join(package::MANIFEST),
            format!(
                "id = \"hook\"\nversion = \"1.0.0\"\napi = 1\nname = \"Hook\"\n\
                 permissions = {permissions}\n[server]\nwasm = \"plugin.wasm\"\n\
                 [config]\ntype = \"object\"\nproperties.method = {{ type = \"string\" }}\n\
                 properties.url = {{ type = \"string\" }}\nproperties.body = {{ type = \"string\" }}\n"
            ),
        )
        .unwrap();
        std::fs::write(source.join("plugin.wasm"), wat::parse_str(PLUGIN).unwrap()).unwrap();
        let (_, bytes) = package::pack(&source).unwrap();
        let file = data.join("hook.tar.gz");
        std::fs::write(&file, bytes).unwrap();
        let store = Arc::new(psh_store::testing::store().await);
        let config = PluginsConfig {
            official: false,
            ..PluginsConfig::default()
        };
        let plugins = PluginService::new(store, &data.join("data"), &config);
        plugins.install_file(&file, UnixTime(1)).await.unwrap();
        plugins
    }

    /// A one-shot HTTP server: answers 200 and hands over the request.
    async fn hook() -> (String, tokio::sync::oneshot::Receiver<String>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!(
            "http://127.0.0.1:{}/hook",
            listener.local_addr().unwrap().port()
        );
        let (sent, received) = tokio::sync::oneshot::channel();
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            // Read until the headers and the body they announce are in.
            let mut buffer = Vec::new();
            let mut chunk = vec![0; 4096];
            loop {
                let n = socket.read(&mut chunk).await.unwrap();
                buffer.extend_from_slice(&chunk[..n]);
                let text = String::from_utf8_lossy(&buffer).to_ascii_lowercase();
                if let Some((head, body)) = text.split_once("\r\n\r\n") {
                    let length = head
                        .lines()
                        .find_map(|line| line.strip_prefix("content-length:"))
                        .and_then(|value| value.trim().parse::<usize>().ok())
                        .unwrap_or(0);
                    if body.len() >= length {
                        break;
                    }
                }
                if n == 0 {
                    break;
                }
            }
            let n = buffer.len();
            socket
                .write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 0\r\nconnection: close\r\n\r\n")
                .await
                .unwrap();
            let _ = sent.send(String::from_utf8_lossy(&buffer[..n]).into_owned());
        });
        (url, received)
    }

    fn start(plugins: &PluginService) -> (Events, tokio::sync::watch::Sender<bool>) {
        let (sink, events) = channel(plugins.health());
        let (stop, stopped) = tokio::sync::watch::channel(false);
        tokio::spawn(run(
            plugins.clone(),
            plugins.store.clone(),
            plugins.health().clone(),
            events,
            stopped,
        ));
        (Events::new(Arc::new(sink)), stop)
    }

    fn failed_sign_in() -> InstanceEvent {
        InstanceEvent::SignInFailed {
            username: "alice".into(),
            address: None,
        }
    }

    #[tokio::test]
    async fn a_server_plugin_gets_events_keeps_values_and_calls_its_host() {
        let temp = tempfile::tempdir().unwrap();
        let plugins = installed(temp.path(), r#"["events", "kv", "http:127.0.0.1"]"#).await;
        let (url, received) = hook().await;
        let settings = serde_json::json!({"method": "POST", "url": url, "body": "signed in"});
        plugins
            .set_config("hook", settings.as_object().unwrap().clone())
            .await
            .unwrap();
        let (events, _stop) = start(&plugins);

        events.emit(UnixTime(9), failed_sign_in());
        let request = tokio::time::timeout(Duration::from_secs(10), received)
            .await
            .unwrap()
            .unwrap();
        assert!(request.starts_with("POST /hook "), "{request}");
        assert!(request.ends_with("signed in"), "{request}");
        let last = plugins.store.plugin_kv_get("hook", "last").await.unwrap();
        let last: serde_json::Value = serde_json::from_str(&last.unwrap()).unwrap();
        assert_eq!(
            last,
            serde_json::json!({"time": 9, "kind": "user.sign-in-failed", "username": "alice"})
        );
    }

    #[tokio::test]
    async fn a_host_that_was_not_granted_fails_and_disables_the_plugin() {
        let temp = tempfile::tempdir().unwrap();
        let plugins = installed(temp.path(), r#"["events", "kv"]"#).await;
        let settings = serde_json::json!({"url": "http://127.0.0.1:9/hook"});
        plugins
            .set_config("hook", settings.as_object().unwrap().clone())
            .await
            .unwrap();
        let (events, _stop) = start(&plugins);
        for _ in 0..MAX_FAILURES {
            events.emit(UnixTime(9), failed_sign_in());
        }
        let deadline = Instant::now() + Duration::from_secs(10);
        while plugins.health().status().faults.is_empty() {
            assert!(Instant::now() < deadline, "the plugin was not disabled");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(plugins.health().status().faults["hook"].contains("status 1"));
        assert!(!plugins.get("hook").await.unwrap().unwrap().enabled);
        plugins.set_enabled("hook", true).await.unwrap();
        assert!(plugins.health().status().faults.is_empty());
    }

    #[tokio::test]
    async fn settings_are_checked_against_the_schema() {
        let temp = tempfile::tempdir().unwrap();
        let plugins = installed(temp.path(), r#"["events"]"#).await;
        let wrong = serde_json::json!({"url": 5});
        let error = plugins
            .set_config("hook", wrong.as_object().unwrap().clone())
            .await
            .unwrap_err();
        assert!(error.to_string().contains("must be a string"), "{error}");
        let unknown = serde_json::json!({"colour": "red"});
        assert!(
            plugins
                .set_config("hook", unknown.as_object().unwrap().clone())
                .await
                .is_err()
        );
    }
}
