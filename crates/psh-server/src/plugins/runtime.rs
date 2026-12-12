//! Server halves: WebAssembly modules run with wasmi (docs/PLUGINS.md,
//! "Server half"). A plugin sees instance events and may keep values, read
//! its settings and call the hosts it was granted. It has no file system,
//! no sockets and no clock beyond what these host calls hand over.
//!
//! The ABI (plugin API 1), all integers little-endian `i32` unless noted:
//!
//! Exports: `memory`; `axion_alloc(len) -> ptr`, memory the host may write
//! `len` bytes to; `axion_on_event(ptr, len) -> status`, an event as JSON;
//! optionally `axion_on_tick() -> status`, called every `[server] every`.
//! A status other than 0 counts as a failure.
//!
//! Imports from module `axion`:
//!
//! | Call | Returns |
//! |---|---|
//! | `log(level, ptr, len)` | 0 debug, 1 info, 2 warn, 3 error |
//! | `now() -> i64` | Unix seconds |
//! | `config() -> len` | the operator's settings, as JSON, in the reply |
//! | `kv_get(kptr, klen) -> len` | the value in the reply, or -1 if unset |
//! | `kv_set(kptr, klen, vptr, vlen) -> status` | 0, or -1 if refused |
//! | `kv_delete(kptr, klen) -> status` | 0 |
//! | `http(ptr, len) -> len` | a request as JSON; the response as JSON in the reply, or minus the length of an error message |
//! | `reply_read(ptr)` | copies the last reply to `ptr` |
//!
//! `http` takes `{"method", "url", "headers": {..}, "body": "text"}` and
//! answers `{"status", "body"}`; only `https` URLs to a granted host, or
//! `http` to a granted `localhost` / `127.0.0.1`, are allowed.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context;
use psh_domain::ports::PluginStore;
use wasmi::{Caller, Config, Engine, Extern, Linker, Memory, Module, Store, StoreLimitsBuilder};

/// Fuel for one call: enough for JSON work and a few host calls, small
/// enough that a loop ends within a fraction of a second.
const FUEL: u64 = 200_000_000;
/// Memory one instance may grow to.
const MAX_MEMORY: usize = 32 << 20;
/// Longest key and value a plugin may store, and most keys.
const MAX_KEY: usize = 256;
const MAX_VALUE: usize = 64 << 10;
pub const MAX_KEYS: u32 = 1000;
/// Limits of outbound HTTP.
const HTTP_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_HTTP_BODY: usize = 1 << 20;
const MAX_LOG: usize = 1000;

/// What a running plugin may do, from the permissions the operator granted.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Grants {
    pub events: bool,
    pub kv: bool,
    pub schedule: bool,
    /// Hosts `http:` permissions name, lowercase.
    pub hosts: Vec<String>,
}

impl Grants {
    pub fn from_permissions(permissions: &[String]) -> Self {
        let mut grants = Self::default();
        for permission in permissions {
            match permission.as_str() {
                "events" => grants.events = true,
                "kv" => grants.kv = true,
                "schedule" => grants.schedule = true,
                other => {
                    if let Some(host) = other.strip_prefix("http:") {
                        grants.hosts.push(host.to_ascii_lowercase());
                    }
                }
            }
        }
        grants
    }

    /// Whether `url` may be called: https to a granted host, or plain http
    /// to a granted loopback name.
    fn allows(&self, url: &reqwest::Url) -> bool {
        let Some(host) = url.host_str().map(str::to_ascii_lowercase) else {
            return false;
        };
        if !self.hosts.contains(&host) {
            return false;
        }
        match url.scheme() {
            "https" => true,
            "http" => host == "localhost" || host == "127.0.0.1",
            _ => false,
        }
    }
}

/// A compiled server half, ready to run calls.
#[derive(Clone)]
pub struct Compiled {
    engine: Engine,
    module: Module,
}

impl std::fmt::Debug for Compiled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Compiled")
    }
}

/// Compile and check a module: it must export what the ABI requires.
pub fn compile(wasm: &[u8]) -> anyhow::Result<Compiled> {
    let mut config = Config::default();
    config.consume_fuel(true);
    let engine = Engine::new(&config);
    let module = Module::new(&engine, wasm).context("the server half is not valid WebAssembly")?;
    for name in ["memory", "axion_alloc", "axion_on_event"] {
        if module.get_export(name).is_none() {
            anyhow::bail!("the server half does not export {name}");
        }
    }
    for import in module.imports() {
        if import.module() != "axion" || !HOST_CALLS.contains(&import.name()) {
            anyhow::bail!(
                "the server half imports {}.{}, which this psh does not offer",
                import.module(),
                import.name()
            );
        }
    }
    Ok(Compiled { engine, module })
}

impl Compiled {
    /// Whether the module exports `axion_on_tick`.
    pub fn ticks(&self) -> bool {
        self.module.get_export("axion_on_tick").is_some()
    }
}

const HOST_CALLS: &[&str] = &[
    "log",
    "now",
    "config",
    "kv_get",
    "kv_set",
    "kv_delete",
    "http",
    "reply_read",
];

/// What the host calls of one plugin work with.
pub struct PluginContext {
    pub id: String,
    pub config: String,
    pub grants: Grants,
    pub store: Arc<dyn PluginStore>,
    pub http: reqwest::Client,
    pub runtime: tokio::runtime::Handle,
}

impl std::fmt::Debug for PluginContext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PluginContext")
            .field("id", &self.id)
            .field("grants", &self.grants)
            .finish_non_exhaustive()
    }
}

struct State {
    context: Arc<PluginContext>,
    reply: Vec<u8>,
    limits: wasmi::StoreLimits,
}

/// What a plugin is asked to do.
#[derive(Debug)]
pub enum Call<'a> {
    Event(&'a [u8]),
    Tick,
}

/// Run one call in a fresh instance. Blocks: run it on a blocking thread.
pub fn run(compiled: &Compiled, context: Arc<PluginContext>, call: Call<'_>) -> anyhow::Result<()> {
    let limits = StoreLimitsBuilder::new()
        .memory_size(MAX_MEMORY)
        .instances(1)
        .build();
    let mut store = Store::new(
        &compiled.engine,
        State {
            context,
            reply: Vec::new(),
            limits,
        },
    );
    store.limiter(|state| &mut state.limits);
    store.set_fuel(FUEL)?;
    let mut linker = Linker::<State>::new(&compiled.engine);
    link(&mut linker)?;
    let instance = linker
        .instantiate(&mut store, &compiled.module)?
        .start(&mut store)?;
    let status = match call {
        Call::Event(event) => {
            let alloc = instance.get_typed_func::<i32, i32>(&store, "axion_alloc")?;
            let len = i32::try_from(event.len())?;
            let ptr = alloc.call(&mut store, len)?;
            let memory = instance
                .get_memory(&store, "memory")
                .context("the plugin has no memory")?;
            memory.write(&mut store, usize::try_from(ptr)?, event)?;
            instance
                .get_typed_func::<(i32, i32), i32>(&store, "axion_on_event")?
                .call(&mut store, (ptr, len))?
        }
        Call::Tick => instance
            .get_typed_func::<(), i32>(&store, "axion_on_tick")?
            .call(&mut store, ())?,
    };
    if status != 0 {
        anyhow::bail!("the plugin answered status {status}");
    }
    Ok(())
}

fn memory(caller: &Caller<'_, State>) -> Result<Memory, wasmi::Error> {
    match caller.get_export("memory") {
        Some(Extern::Memory(memory)) => Ok(memory),
        _ => Err(wasmi::Error::new("the plugin has no memory")),
    }
}

fn read(
    caller: &Caller<'_, State>,
    ptr: i32,
    len: i32,
    max: usize,
) -> Result<Vec<u8>, wasmi::Error> {
    let len = usize::try_from(len).map_err(|_| wasmi::Error::new("negative length"))?;
    if len > max {
        return Err(wasmi::Error::new("argument too long"));
    }
    let ptr = usize::try_from(ptr).map_err(|_| wasmi::Error::new("negative pointer"))?;
    let mut buffer = vec![0; len];
    memory(caller)?
        .read(caller, ptr, &mut buffer)
        .map_err(|_| wasmi::Error::new("argument out of bounds"))?;
    Ok(buffer)
}

fn text(
    caller: &Caller<'_, State>,
    ptr: i32,
    len: i32,
    max: usize,
) -> Result<String, wasmi::Error> {
    String::from_utf8(read(caller, ptr, len, max)?)
        .map_err(|_| wasmi::Error::new("argument is not UTF-8"))
}

/// Put `reply` in the reply buffer and return its length.
fn answer(caller: &mut Caller<'_, State>, reply: Vec<u8>) -> i32 {
    let len = i32::try_from(reply.len()).unwrap_or(i32::MAX);
    caller.data_mut().reply = reply;
    len
}

fn link(linker: &mut Linker<State>) -> anyhow::Result<()> {
    linker.func_wrap(
        "axion",
        "log",
        |caller: Caller<'_, State>, level: i32, ptr: i32, len: i32| -> Result<(), wasmi::Error> {
            let message = text(&caller, ptr, len, MAX_LOG)?;
            let plugin = caller.data().context.id.as_str();
            match level {
                0 => tracing::debug!(target: "plugin", plugin, "{message}"),
                1 => tracing::info!(target: "plugin", plugin, "{message}"),
                2 => tracing::warn!(target: "plugin", plugin, "{message}"),
                _ => tracing::error!(target: "plugin", plugin, "{message}"),
            }
            Ok(())
        },
    )?;
    linker.func_wrap("axion", "now", |_: Caller<'_, State>| -> i64 {
        use psh_domain::time::Clock;
        psh_domain::time::SystemClock.now().0
    })?;
    linker.func_wrap("axion", "config", |mut caller: Caller<'_, State>| -> i32 {
        let config = caller.data().context.config.clone().into_bytes();
        answer(&mut caller, config)
    })?;
    linker.func_wrap(
        "axion",
        "reply_read",
        |mut caller: Caller<'_, State>, ptr: i32| -> Result<(), wasmi::Error> {
            let reply = std::mem::take(&mut caller.data_mut().reply);
            let ptr = usize::try_from(ptr).map_err(|_| wasmi::Error::new("negative pointer"))?;
            memory(&caller)?
                .write(&mut caller, ptr, &reply)
                .map_err(|_| wasmi::Error::new("reply out of bounds"))?;
            Ok(())
        },
    )?;
    linker.func_wrap(
        "axion",
        "kv_get",
        |mut caller: Caller<'_, State>, kptr: i32, klen: i32| -> Result<i32, wasmi::Error> {
            let key = text(&caller, kptr, klen, MAX_KEY)?;
            let context = caller.data().context.clone();
            if !context.grants.kv {
                return Err(wasmi::Error::new("kv was not granted"));
            }
            let value = context
                .runtime
                .block_on(context.store.plugin_kv_get(&context.id, &key))
                .map_err(|error| wasmi::Error::new(error.to_string()))?;
            Ok(match value {
                Some(value) => answer(&mut caller, value.into_bytes()),
                None => -1,
            })
        },
    )?;
    linker.func_wrap(
        "axion",
        "kv_set",
        |caller: Caller<'_, State>,
         kptr: i32,
         klen: i32,
         vptr: i32,
         vlen: i32|
         -> Result<i32, wasmi::Error> {
            let key = text(&caller, kptr, klen, MAX_KEY)?;
            let value = text(&caller, vptr, vlen, MAX_VALUE)?;
            let context = caller.data().context.clone();
            if !context.grants.kv {
                return Err(wasmi::Error::new("kv was not granted"));
            }
            let done = context.runtime.block_on(context.store.plugin_kv_put(
                &context.id,
                &key,
                Some(&value),
                MAX_KEYS,
            ));
            Ok(if done.is_ok() { 0 } else { -1 })
        },
    )?;
    linker.func_wrap(
        "axion",
        "kv_delete",
        |caller: Caller<'_, State>, kptr: i32, klen: i32| -> Result<i32, wasmi::Error> {
            let key = text(&caller, kptr, klen, MAX_KEY)?;
            let context = caller.data().context.clone();
            if !context.grants.kv {
                return Err(wasmi::Error::new("kv was not granted"));
            }
            let done = context.runtime.block_on(context.store.plugin_kv_put(
                &context.id,
                &key,
                None,
                MAX_KEYS,
            ));
            Ok(if done.is_ok() { 0 } else { -1 })
        },
    )?;
    linker.func_wrap(
        "axion",
        "http",
        |mut caller: Caller<'_, State>, ptr: i32, len: i32| -> Result<i32, wasmi::Error> {
            let request = read(&caller, ptr, len, MAX_HTTP_BODY + (64 << 10))?;
            let context = caller.data().context.clone();
            let outcome = context.runtime.block_on(http(&context, &request));
            Ok(match outcome {
                Ok(response) => answer(&mut caller, response),
                Err(message) => -answer(&mut caller, message.into_bytes()),
            })
        },
    )?;
    Ok(())
}

#[derive(serde::Deserialize)]
struct HttpRequest {
    #[serde(default = "get")]
    method: String,
    url: String,
    #[serde(default)]
    headers: HashMap<String, String>,
    #[serde(default)]
    body: Option<String>,
}

fn get() -> String {
    "GET".into()
}

async fn http(context: &PluginContext, request: &[u8]) -> Result<Vec<u8>, String> {
    let request: HttpRequest =
        serde_json::from_slice(request).map_err(|error| format!("bad request: {error}"))?;
    let url = reqwest::Url::parse(&request.url).map_err(|_| "bad URL".to_owned())?;
    if !context.grants.allows(&url) {
        return Err(format!(
            "{} was not granted",
            url.host_str().unwrap_or("this host")
        ));
    }
    let method = reqwest::Method::from_bytes(request.method.as_bytes())
        .map_err(|_| "bad method".to_owned())?;
    let mut builder = context.http.request(method, url).timeout(HTTP_TIMEOUT);
    for (name, value) in &request.headers {
        builder = builder.header(name.as_str(), value.as_str());
    }
    if let Some(body) = request.body {
        builder = builder.body(body);
    }
    let response = builder.send().await.map_err(|error| {
        if error.is_timeout() {
            "timed out".to_owned()
        } else {
            "could not connect".to_owned()
        }
    })?;
    let status = response.status().as_u16();
    let mut body = Vec::new();
    let mut response = response;
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| "read failed".to_owned())?
    {
        if body.len() + chunk.len() > MAX_HTTP_BODY {
            return Err("response too large".into());
        }
        body.extend_from_slice(&chunk);
    }
    let reply = serde_json::json!({
        "status": status,
        "body": String::from_utf8_lossy(&body),
    });
    Ok(reply.to_string().into_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grants_allow_only_named_hosts_over_https() {
        let grants = Grants::from_permissions(&[
            "events".into(),
            "http:ntfy.sh".into(),
            "http:127.0.0.1".into(),
        ]);
        assert!(grants.events && !grants.kv);
        let ok = |url: &str| grants.allows(&reqwest::Url::parse(url).unwrap());
        assert!(ok("https://ntfy.sh/topic"));
        assert!(!ok("http://ntfy.sh/topic"));
        assert!(!ok("https://evil.example/"));
        assert!(ok("http://127.0.0.1:9/x"));
    }
}
