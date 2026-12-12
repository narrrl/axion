//! Configuration: defaults, then a TOML file, then `PSH_*` environment
//! variables (`PSH_SERVER__LISTEN=0.0.0.0:8080`).

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, bail};
use figment::Figment;
use figment::providers::{Env, Format, Serialized, Toml};
use psh_api::faults::{FaultProfile, Latency, Trigger};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Config {
    pub server: ServerConfig,
    pub storage: StorageConfig,
    pub instance: InstanceConfig,
    pub auth: AuthTtls,
    pub log: LogConfig,
    pub metrics: MetricsConfig,
    pub telemetry: TelemetryConfig,
    pub faults: FaultsConfig,
    pub mail: MailConfig,
    pub smtp: Option<SmtpConfig>,
    pub trash: TrashConfig,
    pub versions: VersionsConfig,
    pub jobs: JobsConfig,
    pub backup: BackupConfig,
    pub plugins: PluginsConfig,
}

/// Where plugins come from (docs/PLUGINS.md).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct PluginsConfig {
    /// Offer the project's official repository besides the added ones.
    pub official: bool,
    /// Where the official repository lives. Its key is built into psh.
    pub official_url: String,
}

impl Default for PluginsConfig {
    fn default() -> Self {
        Self {
            official: true,
            official_url:
                "https://raw.githubusercontent.com/narrrl/axion-official-plugins/main/dist/".into(),
        }
    }
}

/// How long the trash keeps items. The dashboard can override it.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct TrashConfig {
    /// Items trashed longer ago are deleted for good. Unset, the trash keeps
    /// them until the user deletes them.
    #[serde(with = "humantime_serde", skip_serializing_if = "Option::is_none")]
    pub retention: Option<Duration>,
}

/// Old versions of files. Unset, every version is kept until its file is
/// deleted. The current version always stays.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct VersionsConfig {
    /// Keep at most this many old versions of each file; older ones are
    /// deleted for good.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub keep: Option<u32>,
    /// Delete old versions made longer ago than this.
    #[serde(with = "humantime_serde", skip_serializing_if = "Option::is_none")]
    pub retention: Option<Duration>,
}

/// Scheduled backups into one directory, as `psh backup` makes them. Each
/// run copies only new blocks; the database snapshot of the last `keep`
/// runs stays under `history/`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct BackupConfig {
    /// How often to back up. Unset, the server makes no backups itself.
    #[serde(with = "humantime_serde", skip_serializing_if = "Option::is_none")]
    pub interval: Option<Duration>,
    /// Where backups go; `backups` under the data directory when unset.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dir: Option<PathBuf>,
    /// Earlier database snapshots to keep besides the latest.
    pub keep: u32,
}

impl Default for BackupConfig {
    fn default() -> Self {
        Self {
            interval: None,
            dir: None,
            keep: 7,
        }
    }
}

impl BackupConfig {
    pub fn validate(&self) -> anyhow::Result<()> {
        if self
            .interval
            .is_some_and(|interval| interval < Duration::from_secs(60))
        {
            bail!("backup.interval must be at least one minute");
        }
        if self.keep > 1000 {
            bail!("backup.keep must be at most 1000");
        }
        Ok(())
    }
}

/// How often the background jobs run.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct JobsConfig {
    /// Deleting expired sessions, old events and old audit entries.
    #[serde(with = "humantime_serde")]
    pub purge_interval: Duration,
    /// Deleting payloads of deleted blocks.
    #[serde(with = "humantime_serde")]
    pub sweep_interval: Duration,
    /// Deleting trash past its retention.
    #[serde(with = "humantime_serde")]
    pub trash_interval: Duration,
}

impl Default for JobsConfig {
    fn default() -> Self {
        Self {
            purge_interval: Duration::from_secs(10 * 60),
            sweep_interval: Duration::from_secs(60),
            trash_interval: Duration::from_secs(60 * 60),
        }
    }
}

impl JobsConfig {
    pub fn validate(&self) -> anyhow::Result<()> {
        for (name, value) in [
            ("purge_interval", self.purge_interval),
            ("sweep_interval", self.sweep_interval),
            ("trash_interval", self.trash_interval),
        ] {
            if value < Duration::from_secs(1) {
                bail!("jobs.{name} must be at least one second");
            }
        }
        Ok(())
    }
}

/// Outbound system mail. Only the path to the SMTP secret is configurable.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SmtpConfig {
    pub host: String,
    pub port: Option<u16>,
    #[serde(default)]
    pub tls: SubmissionTls,
    pub from: String,
    pub username: String,
    pub password_file: PathBuf,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SubmissionTls {
    #[default]
    Starttls,
    Implicit,
}

/// `[mail]`: receiving mail for the instance's addresses.
///
/// A mail transfer agent (Postfix, Stalwart, ...) receives mail from the
/// internet and delivers it here over LMTP. Each message is encrypted to its
/// recipient before it is stored.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct MailConfig {
    /// Where to accept LMTP, e.g. `127.0.0.1:2424`. Unset, no listener
    /// runs. LMTP has no authentication: only the transfer agent may reach
    /// this address.
    pub lmtp_listen: Option<SocketAddr>,
    /// Name in the LMTP greeting; defaults to `instance.domain`.
    pub hostname: Option<String>,
    /// Largest message accepted, e.g. `"32 MiB"`.
    pub max_message_size: String,
}

impl Default for MailConfig {
    fn default() -> Self {
        Self {
            lmtp_listen: None,
            hostname: None,
            max_message_size: "32 MiB".into(),
        }
    }
}

impl MailConfig {
    pub fn max_message_size(&self) -> anyhow::Result<usize> {
        let bytes = crate::size::parse(&self.max_message_size)
            .map_err(|error| anyhow::anyhow!("mail.max_message_size: {error}"))?;
        usize::try_from(bytes)
            .ok()
            .filter(|bytes| *bytes > 0)
            .context("mail.max_message_size must be positive")
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct ServerConfig {
    pub listen: SocketAddr,
    /// The URL clients use to reach this server, e.g.
    /// `https://drive.example.org/`. Block storage URLs and public link URLs
    /// handed to clients are built from it. Unset, they follow each request's `Host` and
    /// `X-Forwarded-Proto` headers, which suits a single reverse proxy.
    pub public_url: Option<String>,
    /// wasm-bindgen assets for the browser client. Defaults to target/web when present.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub web_assets: Option<PathBuf>,
    /// How long in-flight requests get to finish on shutdown.
    #[serde(with = "humantime_serde")]
    pub shutdown_grace: Duration,
    /// Reverse proxies (addresses or CIDR ranges) whose `X-Forwarded-For`
    /// names the client. Sign-in throttling counts per client address, so
    /// behind a proxy that is not listed every client shares the proxy's
    /// address. Loopback only by default.
    pub trusted_proxies: Vec<String>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct StorageConfig {
    /// Holds `psh.sqlite`, unless `database_url` is set, and `blocks/`, the
    /// encrypted block payloads, unless `s3` is set.
    pub data_dir: PathBuf,
    /// A PostgreSQL database to keep metadata in instead of
    /// `data_dir/psh.sqlite`, e.g. `postgres://psh:secret@db/psh`
    /// (`?sslmode=require` for TLS). Prefer `PSH_STORAGE__DATABASE_URL` to
    /// writing the password into the file. The two backends do not share
    /// data: moving an instance between them is not supported.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub database_url: Option<String>,
    /// Keep block payloads in an S3-compatible bucket instead of
    /// `data_dir/blocks`. The database stays in `data_dir`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub s3: Option<S3Config>,
    /// How long volume events are kept. A client whose cursor is older
    /// refreshes its whole view instead of replaying changes.
    #[serde(with = "humantime_serde")]
    pub event_retention: Duration,
}

/// `[storage.s3]`. Unset credentials and region fall back to the `AWS_*`
/// environment variables; prefer those (or
/// `PSH_STORAGE__S3__SECRET_ACCESS_KEY`) to writing the secret into the
/// file.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct S3Config {
    pub bucket: String,
    /// For MinIO, Garage and other non-AWS stores, e.g.
    /// `http://127.0.0.1:9000`.
    #[serde(default)]
    pub endpoint: Option<String>,
    #[serde(default)]
    pub region: Option<String>,
    /// Objects go under this prefix.
    #[serde(default = "S3Config::default_prefix")]
    pub prefix: String,
    #[serde(default)]
    pub access_key_id: Option<String>,
    #[serde(default)]
    pub secret_access_key: Option<String>,
    /// Allow a plain `http://` endpoint.
    #[serde(default)]
    pub allow_http: bool,
    /// Per request.
    #[serde(with = "humantime_serde", default = "S3Config::default_timeout")]
    pub timeout: Duration,
}

impl S3Config {
    fn default_prefix() -> String {
        "blocks".into()
    }

    fn default_timeout() -> Duration {
        Duration::from_secs(30)
    }

    pub fn settings(&self) -> psh_blobs::S3Settings {
        psh_blobs::S3Settings {
            bucket: self.bucket.clone(),
            endpoint: self.endpoint.clone(),
            region: self.region.clone(),
            prefix: self.prefix.clone(),
            access_key_id: self.access_key_id.clone(),
            secret_access_key: self.secret_access_key.clone(),
            allow_http: self.allow_http,
            timeout: self.timeout,
        }
    }
}

impl std::fmt::Debug for StorageConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StorageConfig")
            .field("data_dir", &self.data_dir)
            // The URL may carry a password.
            .field(
                "database_url",
                &self.database_url.as_ref().map(|_| "<redacted>"),
            )
            .field("s3", &self.s3)
            .field("event_retention", &self.event_retention)
            .finish()
    }
}

impl std::fmt::Debug for S3Config {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.settings().fmt(f)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct InstanceConfig {
    /// The product name users see. The dashboard can override it.
    pub name: String,
    /// Domain for default addresses (`<username>@<domain>`) and the TOTP
    /// issuer label.
    pub domain: String,
    /// Default quota for new accounts, e.g. `"50 GiB"`.
    pub default_quota: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct AuthTtls {
    #[serde(with = "humantime_serde")]
    pub access_token_ttl: Duration,
    #[serde(with = "humantime_serde")]
    pub refresh_token_ttl: Duration,
    /// How long `auth/v4/info` waits for `auth/v4`.
    #[serde(with = "humantime_serde")]
    pub handshake_ttl: Duration,
    /// How long after a password proof security changes are allowed.
    #[serde(with = "humantime_serde")]
    pub password_scope_ttl: Duration,
    /// The instance's own SRP modulus, clear-signed (`psh modulus generate`
    /// writes it). Unset, the server uses Proton's published modulus, which
    /// every app accepts. Set, new accounts and link passwords use this one,
    /// and apps need `srp_modulus_key` to sign in to those accounts.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub srp_modulus: Option<PathBuf>,
    /// The armored public key that signed `srp_modulus`. Required with it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub srp_modulus_key: Option<PathBuf>,
    /// Refuse sign-ins and link passwords for a while after too many
    /// failures from one address or on one account. Off only for load
    /// tests.
    pub throttle: bool,
}

impl AuthTtls {
    /// The moduli to serve: the instance's own if configured, and always
    /// Proton's, which older accounts and links are over.
    pub fn moduli(&self) -> anyhow::Result<psh_srp::Moduli> {
        let (modulus, key) = match (&self.srp_modulus, &self.srp_modulus_key) {
            (None, None) => return Ok(psh_srp::Moduli::proton()),
            (Some(modulus), Some(key)) => (modulus, key),
            _ => bail!("auth.srp_modulus and auth.srp_modulus_key must be set together"),
        };
        let read = |path: &Path| {
            std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))
        };
        let own = psh_srp::Modulus::from_signed(&read(modulus)?, &read(key)?)
            .with_context(|| format!("auth.srp_modulus: {}", modulus.display()))?;
        Ok(psh_srp::Moduli::own(own))
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum LogFormat {
    Pretty,
    Json,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct LogConfig {
    pub format: LogFormat,
    /// `tracing` filter directives; `RUST_LOG` overrides.
    pub filter: String,
}

/// `[telemetry]`: OpenTelemetry trace export.
///
/// Each request becomes a server span named after its route template,
/// continuing a W3C `traceparent` from the client or a reverse proxy. Spans
/// carry what the request log carries: no IDs, names or tokens.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct TelemetryConfig {
    /// OTLP/HTTP collector base URL, e.g. `http://127.0.0.1:4318`; spans go
    /// to `<endpoint>/v1/traces`. Unset, nothing is exported. Headers, for
    /// a hosted collector's API key, come from `OTEL_EXPORTER_OTLP_HEADERS`.
    pub otlp_endpoint: Option<String>,
    /// `service.name` of the exported spans.
    pub service_name: String,
    /// Share of new traces to record, from 0 to 1. A request whose
    /// `traceparent` says sampled or not keeps that decision.
    pub sample_ratio: f64,
}

impl Default for TelemetryConfig {
    fn default() -> Self {
        Self {
            otlp_endpoint: None,
            service_name: "axion".into(),
            sample_ratio: 1.0,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct MetricsConfig {
    /// Where to serve Prometheus metrics at `/metrics`, e.g.
    /// `127.0.0.1:9464`. Unset, no metrics listener runs. Keep it off the
    /// public API address: the counters describe the whole instance.
    pub listen: Option<SocketAddr>,
    /// Also serve `GET`/`PUT`/`DELETE /faults` on the metrics listener, to
    /// change the fault profile while the server runs. It has no
    /// authentication: only turn it on for a test instance whose metrics
    /// address nobody else can reach.
    pub fault_control: bool,
    /// Serve the operator dashboard on a loopback metrics listener. Its
    /// account actions also need the token from `psh admin token`.
    pub dashboard: bool,
    /// Also serve the dashboard at `/admin/` on the API listener, for
    /// containers whose loopback the operator cannot reach. Every route,
    /// traffic included, then needs the operator token. Put the API behind
    /// HTTPS before turning this on.
    pub dashboard_public: bool,
}

/// Fault injection, for testing apps against a slow or failing server.
/// Everything is off by default. Never enable it on an instance people rely
/// on.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct FaultsConfig {
    /// `"off"`, `"lan"`, `"wifi"`, `"mobile"`, or
    /// `{ base = "50ms", jitter = "20ms" }`.
    pub latency: LatencyConfig,
    /// Answer `503` with `Retry-After`.
    pub unavailable: TriggerConfig,
    /// Answer `429` with `Retry-After`.
    pub throttle: TriggerConfig,
    /// The `Retry-After` for `503` and `429`, in whole seconds.
    #[serde(with = "humantime_serde")]
    pub retry_after: Duration,
    /// Answer `401` to authenticated requests, as if the token had expired.
    pub expire_token: TriggerConfig,
    /// Handle the request, then wait `stall_for` before answering.
    pub stall: TriggerConfig,
    #[serde(with = "humantime_serde")]
    pub stall_for: Duration,
    /// Handle the request, then break the response body.
    pub drop_response: TriggerConfig,
    /// Also inject on block uploads and downloads.
    pub storage: bool,
    /// Seed for random triggers and jitter, for reproducible runs.
    pub seed: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(untagged)]
pub enum LatencyConfig {
    Preset(String),
    Custom {
        #[serde(with = "humantime_serde")]
        base: Duration,
        #[serde(with = "humantime_serde", default)]
        jitter: Duration,
    },
}

/// Fires at random for `rate` of requests (`0.0` to `1.0`), or, when
/// `every` is set, on the first request and every `every`th after it.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields, default)]
pub struct TriggerConfig {
    pub rate: f64,
    pub every: u64,
}

impl Default for FaultsConfig {
    fn default() -> Self {
        Self {
            latency: LatencyConfig::Preset("off".into()),
            unavailable: TriggerConfig::default(),
            throttle: TriggerConfig::default(),
            retry_after: Duration::from_secs(1),
            expire_token: TriggerConfig::default(),
            stall: TriggerConfig::default(),
            stall_for: Duration::from_secs(30),
            drop_response: TriggerConfig::default(),
            storage: true,
            seed: None,
        }
    }
}

impl FaultsConfig {
    pub fn profile(&self) -> anyhow::Result<FaultProfile> {
        let latency = match &self.latency {
            LatencyConfig::Preset(name) => match name.as_str() {
                "off" => Latency::default(),
                "lan" => Latency::LAN,
                "wifi" => Latency::WIFI,
                "mobile" => Latency::MOBILE,
                other => bail!(
                    "faults.latency: unknown preset {other:?}; use off, lan, wifi, mobile or {{ base, jitter }}"
                ),
            },
            LatencyConfig::Custom { base, jitter } => Latency {
                base: *base,
                jitter: *jitter,
            },
        };
        Ok(FaultProfile {
            latency,
            unavailable: self.unavailable.trigger().context("faults.unavailable")?,
            throttle: self.throttle.trigger().context("faults.throttle")?,
            retry_after: self.retry_after,
            expire_token: self.expire_token.trigger().context("faults.expire_token")?,
            stall: self.stall.trigger().context("faults.stall")?,
            stall_for: self.stall_for,
            drop_response: self
                .drop_response
                .trigger()
                .context("faults.drop_response")?,
            storage: self.storage,
            seed: self.seed,
        })
    }
}

impl FaultsConfig {
    /// The `[faults]` table that gives `profile`, for showing the profile in
    /// force. Latency that matches a preset is named by it.
    pub fn from_profile(profile: &FaultProfile) -> Self {
        let latency = match profile.latency {
            l if l == Latency::default() => LatencyConfig::Preset("off".into()),
            l if l == Latency::LAN => LatencyConfig::Preset("lan".into()),
            l if l == Latency::WIFI => LatencyConfig::Preset("wifi".into()),
            l if l == Latency::MOBILE => LatencyConfig::Preset("mobile".into()),
            Latency { base, jitter } => LatencyConfig::Custom { base, jitter },
        };
        Self {
            latency,
            unavailable: TriggerConfig::from(profile.unavailable),
            throttle: TriggerConfig::from(profile.throttle),
            retry_after: profile.retry_after,
            expire_token: TriggerConfig::from(profile.expire_token),
            stall: TriggerConfig::from(profile.stall),
            stall_for: profile.stall_for,
            drop_response: TriggerConfig::from(profile.drop_response),
            storage: profile.storage,
            seed: profile.seed,
        }
    }
}

impl From<Trigger> for TriggerConfig {
    fn from(trigger: Trigger) -> Self {
        match trigger {
            Trigger::Never => Self::default(),
            Trigger::Rate(rate) => Self { rate, every: 0 },
            Trigger::Every(every) => Self { rate: 0.0, every },
        }
    }
}

impl TriggerConfig {
    fn trigger(&self) -> anyhow::Result<Trigger> {
        if !(0.0..=1.0).contains(&self.rate) {
            bail!("rate must be between 0.0 and 1.0, got {}", self.rate);
        }
        Ok(match (self.every, self.rate) {
            (0, 0.0) => Trigger::Never,
            (0, rate) => Trigger::Rate(rate),
            (every, _) => Trigger::Every(every),
        })
    }
}

impl ServerConfig {
    pub fn proxies(&self) -> anyhow::Result<psh_api::TrustedProxies> {
        let ranges = self
            .trusted_proxies
            .iter()
            .map(|range| range.parse().map_err(anyhow::Error::msg))
            .collect::<anyhow::Result<Vec<_>>>()
            .context("server.trusted_proxies")?;
        Ok(psh_api::TrustedProxies::new(ranges))
    }
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            listen: SocketAddr::from(([127, 0, 0, 1], 8080)),
            public_url: None,
            web_assets: None,
            shutdown_grace: Duration::from_secs(10),
            trusted_proxies: vec!["127.0.0.0/8".into(), "::1".into()],
        }
    }
}

impl Default for StorageConfig {
    fn default() -> Self {
        Self {
            data_dir: PathBuf::from("./data"),
            database_url: None,
            s3: None,
            event_retention: Duration::from_secs(30 * 24 * 60 * 60),
        }
    }
}

impl Default for InstanceConfig {
    fn default() -> Self {
        Self {
            name: "Axion".into(),
            domain: "localhost".into(),
            default_quota: "50 GiB".into(),
        }
    }
}

impl Default for AuthTtls {
    fn default() -> Self {
        Self {
            access_token_ttl: Duration::from_secs(60 * 60),
            handshake_ttl: Duration::from_secs(5 * 60),
            password_scope_ttl: Duration::from_secs(10 * 60),
            refresh_token_ttl: Duration::from_secs(180 * 24 * 60 * 60),
            srp_modulus: None,
            srp_modulus_key: None,
            throttle: true,
        }
    }
}

impl Default for LogConfig {
    fn default() -> Self {
        Self {
            format: LogFormat::Pretty,
            filter: "info,sqlx=warn,pgp=error".into(),
        }
    }
}

impl Config {
    /// Load from `file` (optional) and the environment.
    pub fn load(file: Option<&Path>) -> Result<Self, Box<figment::Error>> {
        let mut figment = Figment::from(Serialized::defaults(Config::default()));
        if let Some(file) = file {
            figment = figment.merge(Toml::file_exact(file));
        }
        figment
            .merge(
                // PSH_CONFIG selects the TOML file. PSH_TEST_* configures tests.
                Env::prefixed("PSH_")
                    .filter(|key| {
                        let key = key.as_str().to_ascii_lowercase();
                        key != "config" && !key.starts_with("test_")
                    })
                    .split("__"),
            )
            .extract()
            .map_err(Box::new)
    }

    /// The SQLite database file, used unless `storage.database_url` is
    /// set.
    pub fn database_path(&self) -> PathBuf {
        self.storage.data_dir.join("psh.sqlite")
    }

    /// Where the metadata lives, for logs: the SQLite file, or
    /// `postgres` without the URL, which may carry a password.
    pub fn database_label(&self) -> String {
        match &self.storage.database_url {
            Some(_) => "postgres".to_owned(),
            None => self.database_path().display().to_string(),
        }
    }

    pub fn blocks_path(&self) -> PathBuf {
        self.storage.data_dir.join("blocks")
    }

    /// Where scheduled backups go.
    pub fn backup_path(&self) -> PathBuf {
        self.backup
            .dir
            .clone()
            .unwrap_or_else(|| self.storage.data_dir.join("backups"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_overrides_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("psh.toml");
        std::fs::write(
            &path,
            "[server]\nlisten = \"0.0.0.0:9000\"\n[auth]\naccess_token_ttl = \"5m\"\n",
        )
        .unwrap();
        let config = Config::load(Some(&path)).unwrap();
        assert_eq!(config.server.listen.port(), 9000);
        assert_eq!(config.auth.access_token_ttl, Duration::from_secs(300));
        assert_eq!(config.instance.domain, "localhost");
    }

    #[test]
    fn fault_profiles_parse_presets_and_custom_latency() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("psh.toml");
        std::fs::write(
            &path,
            "[faults]\nlatency = \"wifi\"\nthrottle = { every = 4 }\nunavailable = { rate = 0.1 }\n",
        )
        .unwrap();
        let profile = Config::load(Some(&path)).unwrap().faults.profile().unwrap();
        assert_eq!(profile.latency, Latency::WIFI);
        assert_eq!(profile.throttle, Trigger::Every(4));
        assert_eq!(profile.unavailable, Trigger::Rate(0.1));
        assert_eq!(profile.expire_token, Trigger::Never);
        assert!(profile.is_active());

        std::fs::write(&path, "[faults]\nlatency = { base = \"50ms\" }\n").unwrap();
        let profile = Config::load(Some(&path)).unwrap().faults.profile().unwrap();
        assert_eq!(profile.latency.base, Duration::from_millis(50));
        assert_eq!(profile.latency.jitter, Duration::ZERO);

        assert!(!Config::default().faults.profile().unwrap().is_active());
    }

    #[test]
    fn a_profile_round_trips_through_its_table() {
        let config = FaultsConfig {
            latency: LatencyConfig::Preset("mobile".into()),
            throttle: TriggerConfig {
                rate: 0.0,
                every: 3,
            },
            drop_response: TriggerConfig {
                rate: 0.25,
                every: 0,
            },
            seed: Some(7),
            ..FaultsConfig::default()
        };
        let profile = config.profile().unwrap();
        let back = FaultsConfig::from_profile(&profile);
        assert_eq!(back.latency, config.latency);
        assert_eq!(back.throttle, config.throttle);
        assert_eq!(back.drop_response, config.drop_response);
        assert_eq!(back.profile().unwrap().seed, Some(7));

        let custom = FaultProfile {
            latency: Latency {
                base: Duration::from_millis(5),
                jitter: Duration::ZERO,
            },
            ..FaultProfile::default()
        };
        assert_eq!(
            FaultsConfig::from_profile(&custom).latency,
            LatencyConfig::Custom {
                base: Duration::from_millis(5),
                jitter: Duration::ZERO
            }
        );
    }

    #[test]
    fn bad_fault_settings_are_errors() {
        let mut config = Config::default();
        config.faults.latency = LatencyConfig::Preset("dialup".into());
        assert!(config.faults.profile().is_err());
        let mut config = Config::default();
        config.faults.throttle.rate = 1.5;
        assert!(config.faults.profile().is_err());
    }

    #[test]
    fn s3_storage_parses_with_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("psh.toml");
        std::fs::write(
            &path,
            "[storage.s3]\nbucket = \"drive\"\nendpoint = \"http://127.0.0.1:9000\"\nallow_http = true\nsecret_access_key = \"hunter2\"\n",
        )
        .unwrap();
        let config = Config::load(Some(&path)).unwrap();
        let s3 = config.storage.s3.as_ref().unwrap();
        assert_eq!(s3.bucket, "drive");
        assert_eq!(s3.prefix, "blocks");
        assert_eq!(s3.timeout, Duration::from_secs(30));
        assert!(!format!("{config:?}").contains("hunter2"));
        assert!(Config::default().storage.s3.is_none());
    }

    #[test]
    fn unknown_keys_are_errors() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("psh.toml");
        std::fs::write(&path, "[server]\nlisen = \"0.0.0.0:9000\"\n").unwrap();
        assert!(Config::load(Some(&path)).is_err());
    }
}
