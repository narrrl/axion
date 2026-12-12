//! `psh`: run the server and manage accounts.

use std::io::{IsTerminal, Read};
use std::path::PathBuf;

use anyhow::{Context, bail};
use clap::{Parser, Subcommand};
use psh_domain::time::{Clock, SystemClock};
use psh_provision::AccountSpec;
use psh_server::config::{Config, LogFormat};
use psh_server::server::{self, Services};
use psh_server::size;
use psh_server::telemetry::Telemetry;
use tracing_subscriber::EnvFilter;
use tracing_subscriber::prelude::*;
use zeroize::Zeroizing;

#[derive(Debug, Parser)]
#[command(name = "psh", version, about = "Axion server")]
struct Cli {
    /// TOML configuration file. `PSH_*` environment variables override it.
    #[arg(long, short, env = "PSH_CONFIG", global = true)]
    config: Option<PathBuf>,

    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Run the API server.
    Serve,
    /// Print the effective configuration.
    Config,
    /// Exit 0 if the server on `server.listen` answers `/healthz`, for
    /// container health checks where no curl exists.
    Healthcheck,
    /// Print a JSON report on the instance to attach to a bug report: versions,
    /// settings and counts, never names, addresses, IDs or keys.
    Diagnose {
        /// Write the report to this file instead of standard output.
        #[arg(long, short)]
        output: Option<PathBuf>,
    },
    /// Copy the database (a consistent SQLite snapshot) and the block files
    /// into a directory. The server may keep running. Backing up into the
    /// same directory again copies only new blocks. With PostgreSQL, run
    /// pg_dump first; this then copies the blocks.
    Backup {
        /// Backup directory, created if missing.
        target: PathBuf,
    },
    /// Restore a backup made with `psh backup` into an empty data
    /// directory. Stop the server first.
    Restore {
        /// Backup directory.
        source: PathBuf,
    },
    /// Manage accounts.
    #[command(subcommand)]
    User(UserCommand),
    /// Manage the instance's own SRP modulus.
    #[command(subcommand)]
    Modulus(ModulusCommand),
    /// Manage the dashboard's operator token.
    #[command(subcommand)]
    Admin(AdminCommand),
    /// Manage one-time sign-up links.
    #[command(subcommand)]
    Invite(InviteCommand),
    /// Install and manage plugins (docs/PLUGINS.md).
    #[command(subcommand)]
    Plugin(PluginCommand),
}

#[derive(Debug, Subcommand)]
enum PluginCommand {
    /// List installed plugins.
    List,
    /// List what the repositories offer, optionally matching TEXT.
    Search { text: Option<String> },
    /// Install a plugin from a repository, or a package file.
    Install {
        /// Plugin ID.
        #[arg(required_unless_present = "file")]
        id: Option<String>,
        /// A version other than the newest.
        #[arg(long)]
        version: Option<String>,
        /// Install this package file, which no repository vouches for.
        #[arg(long, conflicts_with_all = ["id", "version"])]
        file: Option<PathBuf>,
        /// Do not ask for confirmation.
        #[arg(long)]
        yes: bool,
    },
    /// Update one plugin, or every installed plugin, to its newest version.
    Update { id: Option<String> },
    /// Let the web app use a plugin.
    Enable { id: String },
    /// Show a plugin's settings, or change some with --set key=value.
    Config {
        id: String,
        /// A setting to change, as key=value; repeat for more. An empty
        /// value removes the setting.
        #[arg(long = "set", value_name = "KEY=VALUE")]
        set: Vec<String>,
    },
    /// Stop offering a plugin without removing it.
    Disable { id: String },
    /// Uninstall a plugin and delete its files.
    Remove { id: String },
    /// Manage repositories besides the official one.
    #[command(subcommand)]
    Repo(RepoCommand),
    /// For repository maintainers: make a signing key pair. The secret
    /// goes to FILE; the public key is printed.
    Keygen { file: PathBuf },
    /// For plugin authors: pack a plugin source folder into OUT.
    Pack {
        dir: PathBuf,
        #[arg(long, default_value = ".")]
        out: PathBuf,
    },
    /// For repository maintainers: write index.json and its signature for
    /// the packages in DIR.
    Sign {
        dir: PathBuf,
        /// File holding the secret key from `psh plugin keygen`.
        #[arg(long)]
        key: PathBuf,
    },
}

#[derive(Debug, Subcommand)]
enum RepoCommand {
    /// Trust a repository and its signing key.
    Add {
        url: String,
        /// The repository's Ed25519 public key, base64.
        #[arg(long)]
        key: String,
    },
    List,
    Remove {
        url: String,
    },
}

#[derive(Debug, Subcommand)]
enum InviteCommand {
    /// Make a one-time sign-up link. Whoever opens it chooses a username
    /// and password in the browser; the keys are made there.
    Create {
        /// Quota of the new account, e.g. "100 GiB"; defaults to
        /// the instance's default quota (dashboard settings, else
        /// instance.default_quota).
        #[arg(long)]
        quota: Option<String>,
        /// How long the link stays valid, e.g. "7days" or "12h".
        #[arg(long, default_value = "7days")]
        expires: String,
        /// Deliver the signup link through configured SMTP.
        #[arg(long)]
        email: Option<String>,
    },
    /// List invites, open and used.
    List,
    /// Remove an invite. A used one only disappears from the list.
    Revoke { id: String },
}

#[derive(Debug, Subcommand)]
enum AdminCommand {
    /// Print a new operator token for the dashboard's account actions
    /// (quota, disable, sign out). Replaces the previous token; the
    /// running server picks it up without a restart.
    Token,
    /// Remove the operator token, turning the account actions off.
    Revoke,
}

#[derive(Debug, Subcommand)]
enum ModulusCommand {
    /// Generate a 2048-bit safe prime, sign it with a fresh key, and write
    /// `srp-modulus.asc` and `srp-modulus-key.asc` into a directory. The
    /// signing key is thrown away. Point `auth.srp_modulus` and
    /// `auth.srp_modulus_key` at the files, and give apps the key.
    Generate {
        /// Where to write the two files; must not hold them already.
        #[arg(default_value = ".")]
        dir: PathBuf,
    },
    /// Print the key apps must trust to sign in, or nothing if the instance
    /// uses Proton's modulus. Apps fetch it from `axion/v1/server` and pin
    /// it on first use.
    Key {
        /// Print only its OpenPGP fingerprint, the one apps pin: give it to
        /// users so they can compare before their first sign-in.
        #[arg(long)]
        fingerprint: bool,
    },
}

#[derive(Debug, Subcommand)]
enum UserCommand {
    /// Create an account. Prompts for the password unless --password-stdin.
    Create {
        username: String,
        /// Primary address; defaults to <username>@<instance.domain>.
        #[arg(long)]
        email: Option<String>,
        #[arg(long)]
        display_name: Option<String>,
        /// Quota, e.g. "100 GiB"; defaults to the instance's default quota.
        #[arg(long)]
        quota: Option<String>,
        /// Read the password from standard input instead of prompting.
        #[arg(long)]
        password_stdin: bool,
    },
    /// Give an account made before photos volumes were provisioned a photos
    /// volume. Needs the account's password to unlock its keys.
    Photos {
        username: String,
        /// Read the password from standard input instead of prompting.
        #[arg(long)]
        password_stdin: bool,
    },
    /// List accounts.
    List,
    /// Change the storage quota for an existing account.
    Quota {
        username: String,
        /// New quota, e.g. "100 GiB" or "0 B" to block new storage.
        quota: String,
    },
    /// Delete an account and everything it owns.
    Delete {
        username: String,
        /// Do not ask for confirmation.
        #[arg(long)]
        yes: bool,
    },
    /// Block sign-ins and end all sessions.
    Disable { username: String },
    /// Allow sign-ins again.
    Enable { username: String },
    /// End all sessions of an account.
    SignOut { username: String },
    /// Turn TOTP two-factor authentication on or off.
    #[command(subcommand)]
    Totp(TotpCommand),
}

#[derive(Debug, Subcommand)]
enum TotpCommand {
    /// Generate a secret and print the otpauth:// URI to enrol an app.
    Enable {
        username: String,
    },
    Disable {
        username: String,
    },
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    let config = Config::load(cli.config.as_deref()).context("loading configuration")?;
    let telemetry = init_logging(&config, matches!(cli.command, Command::Serve))?;

    match cli.command {
        Command::Serve => {
            let result = serve(config).await;
            if let Some(telemetry) = telemetry {
                // Flushing blocks on the exporter's HTTP request.
                tokio::task::spawn_blocking(move || telemetry.shutdown()).await?;
            }
            result
        }
        Command::Config => {
            println!("{config:#?}");
            Ok(())
        }
        Command::Healthcheck => healthcheck(&config).await,
        Command::User(command) => user(config, command).await,
        Command::Invite(command) => invite(config, command).await,
        Command::Plugin(command) => plugin(config, command).await,
        Command::Modulus(command) => modulus(config, command).await,
        Command::Admin(command) => {
            let path = psh_server::admin_token::path(&config.storage.data_dir);
            match command {
                AdminCommand::Token => {
                    std::fs::create_dir_all(&config.storage.data_dir)?;
                    let token = psh_server::admin_token::issue(&path)?;
                    eprintln!(
                        "Paste this into the dashboard. It is shown once; the previous token no longer works."
                    );
                    println!("{token}");
                }
                AdminCommand::Revoke => {
                    if psh_server::admin_token::revoke(&path)? {
                        eprintln!("operator token removed; dashboard account actions are off");
                    } else {
                        eprintln!("no operator token was issued");
                    }
                }
            }
            Ok(())
        }
        Command::Diagnose { output } => diagnose(config, output).await,
        Command::Backup { target } => {
            let services = Services::open(&config).await?;
            let result = psh_server::backup::backup(&config, &services.store, &target).await;
            services.store.close().await;
            let report = result?;
            if config.storage.database_url.is_some() {
                eprintln!("database not included: back it up with pg_dump before the blocks");
            }
            if config.storage.s3.is_some() {
                eprintln!("blocks not included: back up the S3 bucket with its own tooling");
            }
            println!(
                "backed up to {}: {} blocks copied ({}), {} already present",
                target.display(),
                report.copied,
                size::format(i64::try_from(report.bytes).unwrap_or(i64::MAX)),
                report.skipped
            );
            Ok(())
        }
        Command::Restore { source } => {
            let report = psh_server::backup::restore(&config, &source).await?;
            println!(
                "restored {} into {}: {} blocks copied ({})",
                source.display(),
                config.storage.data_dir.display(),
                report.copied,
                size::format(i64::try_from(report.bytes).unwrap_or(i64::MAX)),
            );
            Ok(())
        }
    }
}

async fn diagnose(config: Config, output: Option<PathBuf>) -> anyhow::Result<()> {
    let services = Services::open(&config).await?;
    let report = psh_server::diagnose::report(&config, &services).await;
    services.store.close().await;
    let json = serde_json::to_string_pretty(&report?)?;
    match output {
        Some(path) => {
            std::fs::write(&path, json + "\n")
                .with_context(|| format!("writing {}", path.display()))?;
            eprintln!("wrote {}", path.display());
        }
        None => println!("{json}"),
    }
    Ok(())
}

/// Log to standard error, and export traces when serving with
/// `[telemetry]` set.
fn init_logging(config: &Config, serving: bool) -> anyhow::Result<Option<Telemetry>> {
    // rPGP warns about packet re-encoding while generating keys; that is
    // noise for an operator creating an account.
    let default = if serving {
        config.log.filter.as_str()
    } else {
        "warn,pgp=error"
    };
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(default));
    let fmt = tracing_subscriber::fmt::layer().with_writer(std::io::stderr);
    let fmt = match config.log.format {
        LogFormat::Json => fmt.json().flatten_event(true).boxed(),
        LogFormat::Pretty => fmt.compact().boxed(),
    };
    let telemetry = if serving {
        Telemetry::new(&config.telemetry)?
    } else {
        None
    };
    tracing_subscriber::registry()
        .with(filter)
        .with(fmt)
        .with(telemetry.as_ref().map(Telemetry::layer))
        .init();
    if telemetry.is_some() {
        tracing::info!("exporting traces over OTLP");
    }
    Ok(telemetry)
}

async fn serve(config: Config) -> anyhow::Result<()> {
    if config.metrics.dashboard
        && config
            .metrics
            .listen
            .is_none_or(|addr| !addr.ip().is_loopback())
    {
        bail!("metrics.dashboard requires a loopback metrics.listen address");
    }
    let services = Services::open(&config).await?;
    tracing::info!(
        version = env!("CARGO_PKG_VERSION"),
        database = %config.database_label(),
        "starting Axion"
    );
    let running = server::spawn(services.clone(), config.server.listen).await?;
    let metrics = match config.metrics.listen {
        Some(listen) => Some(server::spawn_metrics(&services, listen).await?),
        None => None,
    };
    let lmtp = match config.mail.lmtp_listen {
        Some(listen) => {
            let hostname = config
                .mail
                .hostname
                .as_deref()
                .unwrap_or(&config.instance.domain);
            Some(server::spawn_lmtp(&services, listen, hostname).await?)
        }
        None => None,
    };
    server::shutdown_signal().await;
    tracing::info!("shutting down");
    if let Some(lmtp) = lmtp {
        lmtp.stop().await?;
    }
    if let Some(metrics) = metrics {
        metrics.stop().await?;
    }
    match tokio::time::timeout(config.server.shutdown_grace, running.stop()).await {
        Ok(result) => result?,
        Err(_) => tracing::warn!("in-flight requests did not finish in time"),
    }
    services.store.close().await;
    Ok(())
}

async fn modulus(config: Config, command: ModulusCommand) -> anyhow::Result<()> {
    match command {
        ModulusCommand::Generate { dir } => {
            let modulus_path = dir.join("srp-modulus.asc");
            let key_path = dir.join("srp-modulus-key.asc");
            for path in [&modulus_path, &key_path] {
                if path.exists() {
                    bail!("{} exists; refusing to replace it", path.display());
                }
            }
            eprintln!("searching for a 2048-bit safe prime; this takes a while");
            let own = tokio::task::spawn_blocking(psh_provision::generate_modulus).await??;
            std::fs::create_dir_all(&dir)?;
            std::fs::write(&modulus_path, &own.signed)
                .with_context(|| format!("writing {}", modulus_path.display()))?;
            std::fs::write(&key_path, &own.public_key)
                .with_context(|| format!("writing {}", key_path.display()))?;
            println!(
                "wrote {} and {}",
                modulus_path.display(),
                key_path.display()
            );
            println!(
                "set auth.srp_modulus and auth.srp_modulus_key to them; apps need the key to sign in"
            );
        }
        ModulusCommand::Key { fingerprint } => {
            if let Some(key) = config.auth.moduli()?.current().signer() {
                if fingerprint {
                    let parsed = proton_sdk::crypto::PublicKey::from_armored(key)
                        .context("the configured modulus key does not parse")?;
                    println!("{}", parsed.fingerprint());
                } else {
                    print!("{key}");
                }
            }
        }
    }
    Ok(())
}

async fn plugin(config: Config, command: PluginCommand) -> anyhow::Result<()> {
    use psh_server::plugins::{package, repository};
    // The maintainer commands work without an instance.
    match command {
        PluginCommand::Keygen { file } => {
            if file.exists() {
                bail!("{} exists; not overwriting a key", file.display());
            }
            let (secret, public) = repository::generate_key()?;
            write_private(&file, &secret)?;
            println!(
                "secret key written to {}; keep it safe and out of git",
                file.display()
            );
            println!("public key: {public}");
            return Ok(());
        }
        PluginCommand::Pack { dir, out } => {
            let (manifest, bytes) = package::pack(&dir)?;
            let path = out.join(package::file_name(&manifest));
            std::fs::write(&path, bytes)?;
            println!("{}", path.display());
            return Ok(());
        }
        PluginCommand::Sign { dir, key } => {
            let secret = Zeroizing::new(
                std::fs::read_to_string(&key)
                    .with_context(|| format!("reading {}", key.display()))?,
            );
            let index = repository::sign(&dir, &secret)?;
            for entry in index.plugins {
                println!("{} {}", entry.manifest.id, entry.manifest.version);
            }
            return Ok(());
        }
        _ => {}
    }
    let services = Services::open(&config).await?;
    let plugins = &services.plugins;
    let now = SystemClock.now();
    match command {
        PluginCommand::List => {
            for plugin in plugins.list().await? {
                println!(
                    "{:<24} {:<10} {:<9} {}",
                    plugin.id,
                    plugin.version,
                    if plugin.enabled {
                        "enabled"
                    } else {
                        "disabled"
                    },
                    plugin.repository,
                );
            }
        }
        PluginCommand::Search { text } => {
            let text = text.map(|text| text.to_lowercase());
            for (source, index) in plugins.indexes().await? {
                let index = match index {
                    Ok(index) => index,
                    Err(error) => {
                        eprintln!("{}: {error:#}", source.url);
                        continue;
                    }
                };
                for entry in index.latest() {
                    let manifest = &entry.manifest;
                    let haystack =
                        format!("{} {} {}", manifest.id, manifest.name, manifest.description)
                            .to_lowercase();
                    if text
                        .as_ref()
                        .is_none_or(|text| haystack.contains(text.as_str()))
                    {
                        println!(
                            "{:<24} {:<10} {}",
                            manifest.id, manifest.version, manifest.description
                        );
                    }
                }
            }
        }
        PluginCommand::Install {
            id,
            version,
            file,
            yes,
        } => {
            if let Some(file) = file {
                if !yes && !ask("This package is not signed by any repository. Install it anyway?")?
                {
                    bail!("aborted");
                }
                let plugin = plugins.install_file(&file, now).await?;
                println!("installed {} {}", plugin.id, plugin.version);
                return Ok(());
            }
            let id = id.expect("clap requires an ID without --file");
            let (source, entry) = plugins.find(&id, version.as_deref()).await?;
            let manifest = &entry.manifest;
            println!("{} {}: {}", manifest.id, manifest.version, manifest.name);
            if !manifest.description.is_empty() {
                println!("  {}", manifest.description);
            }
            println!(
                "  from {}{}",
                source.url,
                if source.official { " (official)" } else { "" }
            );
            println!("  runs in the browser only; asks for no server permissions");
            if !yes && !ask("Install it?")? {
                bail!("aborted");
            }
            let plugin = plugins.install(&source, &entry, now).await?;
            println!("installed {} {}", plugin.id, plugin.version);
        }
        PluginCommand::Update { id } => {
            let installed = plugins.list().await?;
            let mut updated = 0;
            for plugin in installed
                .iter()
                .filter(|plugin| id.as_ref().is_none_or(|id| &plugin.id == id))
            {
                if plugin.repository == "local file" {
                    continue;
                }
                let (source, entry) = plugins.find(&plugin.id, None).await?;
                let newer = psh_server::plugins::manifest::parse_version(&entry.manifest.version)
                    > psh_server::plugins::manifest::parse_version(&plugin.version);
                if newer {
                    plugins.install(&source, &entry, now).await?;
                    println!(
                        "updated {} {} -> {}",
                        plugin.id, plugin.version, entry.manifest.version
                    );
                    updated += 1;
                }
            }
            if let Some(id) = &id
                && !installed.iter().any(|plugin| &plugin.id == id)
            {
                bail!("{id} is not installed");
            }
            if updated == 0 {
                println!("everything is up to date");
            }
        }
        PluginCommand::Enable { id } => {
            plugins.set_enabled(&id, true).await?;
            println!("enabled {id}");
        }
        PluginCommand::Disable { id } => {
            plugins.set_enabled(&id, false).await?;
            println!("disabled {id}");
        }
        PluginCommand::Config { id, set } => {
            let plugin = plugins
                .get(&id)
                .await?
                .ok_or_else(|| anyhow::anyhow!("{id} is not installed"))?;
            let manifest: psh_server::plugins::Manifest = serde_json::from_str(&plugin.manifest)?;
            let mut config: serde_json::Map<String, serde_json::Value> =
                serde_json::from_str(&plugin.config)?;
            if !set.is_empty() {
                for setting in &set {
                    let (key, value) =
                        psh_server::plugins::parse_setting(manifest.config.as_ref(), setting)?;
                    if value.as_str() == Some("") {
                        config.remove(&key);
                    } else {
                        config.insert(key, value);
                    }
                }
                plugins.set_config(&id, config.clone()).await?;
            }
            let properties = manifest
                .config
                .as_ref()
                .and_then(|schema| schema.get("properties"))
                .and_then(serde_json::Value::as_object);
            match properties {
                None => println!("{id} has no settings"),
                Some(properties) => {
                    for (key, property) in properties {
                        let kind = property["type"].as_str().unwrap_or("value");
                        match config.get(key) {
                            Some(value) => println!("{key} = {value}"),
                            None => println!("{key} ({kind}) not set"),
                        }
                    }
                }
            }
        }
        PluginCommand::Remove { id } => {
            plugins.remove(&id).await?;
            println!("removed {id}");
        }
        PluginCommand::Repo(RepoCommand::Add { url, key }) => {
            let index = plugins.add_repository(&url, &key, now).await?;
            println!("added {url}: {} plugin version(s)", index.plugins.len());
        }
        PluginCommand::Repo(RepoCommand::List) => {
            for source in plugins.repositories().await? {
                println!(
                    "{}{}",
                    source.url,
                    if source.official { "  (official)" } else { "" }
                );
            }
        }
        PluginCommand::Repo(RepoCommand::Remove { url }) => {
            plugins.remove_repository(&url).await?;
            println!("removed {url}");
        }
        PluginCommand::Keygen { .. } | PluginCommand::Pack { .. } | PluginCommand::Sign { .. } => {
            unreachable!("handled above")
        }
    }
    Ok(())
}

/// Writes a file only its owner can read.
fn write_private(path: &std::path::Path, text: &str) -> anyhow::Result<()> {
    use std::io::Write;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options
        .open(path)
        .with_context(|| format!("creating {}", path.display()))?;
    file.write_all(text.as_bytes())?;
    Ok(())
}

/// A yes/no question on the terminal.
fn ask(question: &str) -> anyhow::Result<bool> {
    if !std::io::stdin().is_terminal() {
        bail!("pass --yes to confirm when not on a terminal");
    }
    eprint!("{question} [y/N] ");
    let mut answer = String::new();
    std::io::stdin().read_line(&mut answer)?;
    Ok(matches!(answer.trim(), "y" | "Y" | "yes"))
}

async fn invite(config: Config, command: InviteCommand) -> anyhow::Result<()> {
    let services = Services::open(&config).await?;
    let admin = &services.admin;
    match command {
        InviteCommand::Create {
            quota,
            expires,
            email,
        } => {
            let max_space = match quota.as_deref() {
                Some(quota) => size::parse(quota).map_err(anyhow::Error::msg)?,
                None => services.settings.effective().await?.default_quota,
            };
            let ttl = humantime::parse_duration(&expires)
                .with_context(|| format!("--expires {expires:?} is not a duration"))?;
            let mail = email
                .map(|recipient| {
                    psh_server::system_mail::Submission::new(
                        config
                            .smtp
                            .as_ref()
                            .context("Configure [smtp] before using --email")?,
                        &recipient,
                    )
                })
                .transpose()?;
            let base = config
                .server
                .public_url
                .clone()
                .unwrap_or_else(|| format!("https://{}/", config.instance.domain));
            let base = base.trim_end_matches('/');
            let (invite, token) = admin.create_invite(max_space, ttl).await?;
            let url = format!("{base}/signup#{}", token.as_str());
            if let Some(mail) = mail {
                let sent = tokio::task::spawn_blocking(move || mail.send_invite(&url)).await;
                if !matches!(sent, Ok(Ok(()))) {
                    admin
                        .revoke_invite(&invite.id)
                        .await
                        .context("Delivery failed and the new invite could not be revoked")?;
                    bail!(
                        "SMTP delivery failed. The new invite was revoked. Check SMTP credentials, TLS settings and sender permissions."
                    );
                }
                println!("Invite {} submitted for delivery.", invite.id);
            } else {
                eprintln!(
                    "Invite {} for {} until {}. The link is shown once:",
                    invite.id,
                    size::format(invite.max_space),
                    timestamp(invite.expires_at.0)
                );
                println!("{url}");
            }
        }
        InviteCommand::List => {
            let now = SystemClock.now();
            for invite in admin.invites().await? {
                let state = match (&invite.used_by, invite.used_at) {
                    (_, Some(at)) => format!(
                        "used {} by {}",
                        timestamp(at.0),
                        invite
                            .used_by
                            .as_ref()
                            .map_or("a deleted user", |id| id.as_str())
                    ),
                    _ if invite.open(now) => {
                        format!("open until {}", timestamp(invite.expires_at.0))
                    }
                    _ => format!("expired {}", timestamp(invite.expires_at.0)),
                };
                println!("{}  {}  {state}", invite.id, size::format(invite.max_space));
            }
        }
        InviteCommand::Revoke { id } => {
            admin
                .revoke_invite(&psh_domain::ids::InviteId::new(id))
                .await?;
            eprintln!("invite removed");
        }
    }
    services.store.close().await;
    Ok(())
}

/// `GET /healthz` on the configured listener; an unspecified address is
/// reached over loopback.
async fn healthcheck(config: &Config) -> anyhow::Result<()> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut addr = config.server.listen;
    if addr.ip().is_unspecified() {
        addr.set_ip(match addr {
            std::net::SocketAddr::V4(_) => std::net::Ipv4Addr::LOCALHOST.into(),
            std::net::SocketAddr::V6(_) => std::net::Ipv6Addr::LOCALHOST.into(),
        });
    }
    let probe = async {
        let mut stream = tokio::net::TcpStream::connect(addr).await?;
        stream
            .write_all(b"GET /healthz HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
            .await?;
        let mut response = Vec::new();
        stream.read_to_end(&mut response).await?;
        anyhow::Ok(response)
    };
    let response = tokio::time::timeout(std::time::Duration::from_secs(5), probe)
        .await
        .context("no answer within 5 seconds")??;
    let status = response.get(9..12).unwrap_or_default();
    anyhow::ensure!(
        status == b"200",
        "unhealthy: {}",
        String::from_utf8_lossy(response.split(|b| *b == b'\r').next().unwrap_or_default())
    );
    Ok(())
}

fn timestamp(seconds: i64) -> String {
    std::time::UNIX_EPOCH
        .checked_add(std::time::Duration::from_secs(seconds.max(0) as u64))
        .map(|time| humantime::format_rfc3339_seconds(time).to_string())
        .unwrap_or_default()
}

async fn user(config: Config, command: UserCommand) -> anyhow::Result<()> {
    let services = Services::open(&config).await?;
    let admin = &services.admin;
    match command {
        UserCommand::Create {
            username,
            email,
            display_name,
            quota,
            password_stdin,
        } => {
            let username = username.trim().to_lowercase();
            psh_domain::services::admin::validate_username(&username)?;
            let email = email.unwrap_or_else(|| format!("{username}@{}", config.instance.domain));
            let max_space = match quota.as_deref() {
                Some(quota) => size::parse(quota).map_err(anyhow::Error::msg)?,
                None => services.settings.effective().await?.default_quota,
            };
            let password = read_password(password_stdin)?;
            let spec = AccountSpec {
                display_name: display_name.unwrap_or_else(|| username.clone()),
                username,
                email,
                password,
                max_space,
                modulus: services.moduli.current().clone(),
            };
            let provisioned = tokio::task::spawn_blocking(move || {
                psh_provision::build_account(&spec, SystemClock.now())
            })
            .await??;
            let user = admin.create_account(provisioned.account).await?;
            println!(
                "created {} <{}> ({})",
                user.username,
                user.email,
                size::format(user.max_space)
            );
            admin
                .create_photos_volume(&user.id, provisioned.photos_volume)
                .await
                .context("the account exists, but its photos volume could not be created; retry with `psh user photos`")?;
        }
        UserCommand::Photos {
            username,
            password_stdin,
        } => {
            let user = admin.find(&username).await?;
            let (keys, addresses) = admin.locked_keys(&user.id).await?;
            let password = read_password_once(password_stdin)?;
            let request = tokio::task::spawn_blocking(move || {
                psh_provision::build_photos_volume(&keys, &addresses, password.as_bytes())
            })
            .await??;
            match admin.create_photos_volume(&user.id, request).await {
                Ok(_) => println!("created a photos volume for {}", user.username),
                Err(psh_domain::Error::AlreadyExists(_)) => {
                    bail!("{} already has a photos volume", user.username)
                }
                Err(error) => return Err(error.into()),
            }
        }
        UserCommand::List => {
            let users = admin.users().await?;
            if users.is_empty() {
                println!("no accounts; create one with `psh user create <username>`");
            }
            for user in users {
                println!(
                    "{:<24} {:<36} {:>10} used of {:>10}{}{}",
                    user.username,
                    user.email,
                    size::format(user.used_space),
                    size::format(user.max_space),
                    if user.has_totp() { "  totp" } else { "" },
                    if user.disabled { "  disabled" } else { "" },
                );
            }
        }
        UserCommand::Quota { username, quota } => {
            let bytes = size::parse(&quota).map_err(anyhow::Error::msg)?;
            admin.set_quota(&username, bytes).await?;
            println!("set quota for {username} to {}", size::format(bytes));
        }
        UserCommand::Delete { username, yes } => {
            if !yes && !confirm(&format!("Delete {username} and all of its data?"))? {
                bail!("aborted");
            }
            admin.delete(&username).await?;
            println!("deleted {username}");
        }
        UserCommand::Disable { username } => {
            admin.set_disabled(&username, true).await?;
            println!("disabled {username}");
        }
        UserCommand::Enable { username } => {
            admin.set_disabled(&username, false).await?;
            println!("enabled {username}");
        }
        UserCommand::SignOut { username } => {
            let ended = admin.revoke_sessions(&username).await?;
            println!("ended {ended} session(s) of {username}");
        }
        UserCommand::Totp(TotpCommand::Enable { username }) => {
            let enrollment = admin
                .enable_totp(&username, &config.instance.domain)
                .await?;
            println!("TOTP enabled for {username}. Add this to an authenticator app:");
            println!("{}", enrollment.uri);
        }
        UserCommand::Totp(TotpCommand::Disable { username }) => {
            admin.disable_totp(&username).await?;
            println!("TOTP disabled for {username}");
        }
    }
    services.store.close().await;
    Ok(())
}

fn read_password(from_stdin: bool) -> anyhow::Result<Zeroizing<String>> {
    if from_stdin || !std::io::stdin().is_terminal() {
        let mut password = Zeroizing::new(String::new());
        std::io::stdin().read_to_string(&mut password)?;
        let trimmed = Zeroizing::new(password.trim_end_matches(['\r', '\n']).to_owned());
        if trimmed.is_empty() {
            bail!("empty password on standard input");
        }
        return Ok(trimmed);
    }
    let first = Zeroizing::new(rpassword::prompt_password("Password: ")?);
    let second = Zeroizing::new(rpassword::prompt_password("Repeat password: ")?);
    if *first != *second {
        bail!("passwords do not match");
    }
    if first.is_empty() {
        bail!("password must not be empty");
    }
    Ok(first)
}

/// An existing password: asked once, since a typo only fails to unlock.
fn read_password_once(from_stdin: bool) -> anyhow::Result<Zeroizing<String>> {
    if from_stdin || !std::io::stdin().is_terminal() {
        return read_password(true);
    }
    Ok(Zeroizing::new(rpassword::prompt_password("Password: ")?))
}

fn confirm(question: &str) -> anyhow::Result<bool> {
    if !std::io::stdin().is_terminal() {
        bail!("refusing to delete without --yes when not on a terminal");
    }
    eprint!("{question} [y/N] ");
    let mut answer = String::new();
    std::io::stdin().read_line(&mut answer)?;
    Ok(matches!(answer.trim(), "y" | "Y" | "yes"))
}
