//! Wiring: open storage, build services, serve.

use psh_domain::events::{Events, InstanceEvent, Stamped};
use std::future::Future;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use psh_api::state::Health;
use psh_api::{AppState, Faults, Metrics, ServerInfo};
use psh_domain::ids::random_bytes;
use psh_domain::services::account::AccountService;
use psh_domain::services::admin::AdminService;
use psh_domain::services::auth::{AuthConfig, AuthService};
use psh_domain::services::devices::DeviceService;
use psh_domain::services::diagnostics::DiagnosticsService;
use psh_domain::services::drive::DriveService;
use psh_domain::services::files::FileService;
use psh_domain::services::mail::MailService;
use psh_domain::services::photos::PhotoService;
use psh_domain::services::public_links::{PublicLinkConfig, PublicLinkService};
use psh_domain::services::search_indexes::SearchIndexService;
use psh_domain::services::settings::{SettingDefaults, SettingsService};
use psh_domain::services::sharing::SharingService;
use psh_domain::services::signup::SignupService;
use psh_domain::services::trash::TrashService;
use psh_domain::storage_token::StorageTokens;
use psh_domain::throttle::{Throttle, ThrottleConfig};
use psh_domain::time::{Clock, SystemClock};
use psh_store::SqlStore;
use tokio::net::TcpListener;

use crate::config::Config;

/// Most trashed items one retention run deletes.
const TRASH_BATCH: usize = 500;
/// Old versions deleted per transaction batch.
const VERSION_BATCH: u32 = 500;
/// How long operator audit entries are kept.
const AUDIT_RETENTION: Duration = Duration::from_secs(400 * 24 * 60 * 60);

/// Services over one store.
#[derive(Debug, Clone)]
pub struct Services {
    pub store: SqlStore,
    pub auth: AuthService,
    pub accounts: AccountService,
    pub drive: DriveService,
    pub files: FileService,
    pub photos: PhotoService,
    pub sharing: SharingService,
    pub public_links: PublicLinkService,
    pub trash: TrashService,
    pub devices: DeviceService,
    pub search_indexes: SearchIndexService,
    pub signup: SignupService,
    pub mail: MailService,
    pub diagnostics: DiagnosticsService,
    pub admin: AdminService,
    pub settings: SettingsService,
    /// Installed plugins and their repositories.
    pub plugins: crate::plugins::PluginService,
    /// Request metrics the API records and `/metrics` serves.
    pub metrics: Metrics,
    /// The configured fault profile; inactive unless `[faults]` sets one.
    pub faults: Faults,
    /// The SRP moduli: Proton's, and the instance's own if configured.
    pub moduli: psh_srp::Moduli,
    /// Whether the metrics listener also serves `/faults`.
    fault_control: bool,
    /// The last runs of background jobs, for the dashboard.
    pub jobs: crate::jobs::JobBoard,
    dashboard_setup: Arc<crate::dashboard::Setup>,
    /// The operator token's hash file, for dashboard account actions.
    admin_token: Arc<std::path::PathBuf>,
    started: std::time::Instant,
    web: crate::web::Assets,
    public_url: Option<Arc<str>>,
    proxies: psh_api::TrustedProxies,
    push: psh_api::push::EventPush,
    event_retention: Duration,
    jobs_config: crate::config::JobsConfig,
    /// The configuration, for scheduled backups.
    config: Arc<Config>,
    /// Instance events for server plugins.
    pub events: Events,
    /// Where those events wait until [`spawn`] starts the plugin host.
    plugin_events: Arc<std::sync::Mutex<Option<tokio::sync::mpsc::Receiver<Stamped>>>>,
}

impl Services {
    pub async fn open(config: &Config) -> anyhow::Result<Self> {
        std::fs::create_dir_all(&config.storage.data_dir)?;
        let store = match &config.storage.database_url {
            Some(url) => SqlStore::open_url(url).await?,
            None => SqlStore::open(&config.database_path()).await?,
        };
        Self::with_store(config, store).await
    }

    pub async fn with_store(config: &Config, store: SqlStore) -> anyhow::Result<Self> {
        let decoy_key: [u8; 32] = store
            .instance_secret("decoy_key", || random_bytes(32))
            .await?
            .try_into()
            .map_err(|_| anyhow::anyhow!("instance_meta.decoy_key is corrupt"))?;
        let mut auth_config = AuthConfig::with_decoy_key(decoy_key);
        auth_config.access_token_ttl = config.auth.access_token_ttl;
        auth_config.refresh_token_ttl = config.auth.refresh_token_ttl;
        auth_config.handshake_ttl = config.auth.handshake_ttl;
        auth_config.password_scope_ttl = config.auth.password_scope_ttl;
        config.jobs.validate()?;
        config.backup.validate()?;

        let storage_key: [u8; 32] = store
            .instance_secret("storage_token_key", || random_bytes(32))
            .await?
            .try_into()
            .map_err(|_| anyhow::anyhow!("instance_meta.storage_token_key is corrupt"))?;
        let blob_label = match &config.storage.s3 {
            Some(s3) => format!("S3 bucket {}", s3.bucket),
            None => format!("filesystem {}", config.blocks_path().display()),
        };
        let blobs: Arc<dyn psh_domain::ports::BlobStore> = match &config.storage.s3 {
            Some(s3) => {
                let blobs = psh_blobs::ObjectBlobs::s3(&s3.settings())?;
                blobs.check().await.map_err(|error| {
                    anyhow::anyhow!("storage.s3: cannot reach the bucket: {error}")
                })?;
                tracing::info!(bucket = %s3.bucket, "block payloads in S3");
                Arc::new(blobs)
            }
            None => Arc::new(psh_blobs::FsBlobs::open(config.blocks_path()).await?),
        };

        let moduli = config.auth.moduli()?;
        if moduli.current().signer().is_some() {
            tracing::info!(modulus = moduli.current().id(), "own SRP modulus");
        }

        let faults = Faults::new(config.faults.profile()?);
        if faults.is_active() {
            tracing::warn!(profile = ?faults.profile(), "fault injection is on");
        }

        let throttle = Throttle::new(
            if config.auth.throttle {
                ThrottleConfig::default()
            } else {
                tracing::warn!("sign-in throttling is off");
                ThrottleConfig::disabled()
            },
            Arc::new(SystemClock),
        );

        let default_quota = crate::size::parse(&config.instance.default_quota)
            .map_err(|error| anyhow::anyhow!("instance.default_quota: {error}"))?;
        let invite_base = config
            .server
            .public_url
            .clone()
            .unwrap_or_else(|| format!("https://{}/", config.instance.domain))
            .trim_end_matches('/')
            .to_owned();
        let dashboard_setup = Arc::new(crate::dashboard::Setup {
            config: format!("{config:#?}"),
            invite_base,
            domain: config.instance.domain.clone(),
            smtp: config.smtp.clone(),
            blobs: blob_label,
            database: config.database_label(),
            lmtp: config.mail.lmtp_listen.map(|addr| addr.to_string()),
            public_url: config.server.public_url.clone(),
            local_dashboard: config.metrics.dashboard,
            public_dashboard: config.metrics.dashboard_public,
        });

        let settings = SettingsService::new(
            Arc::new(store.clone()),
            SettingDefaults {
                name: config.instance.name.clone(),
                default_quota,
                trash_retention: config.trash.retention,
            },
        );
        let shared: Arc<dyn psh_domain::ports::Store> = Arc::new(store.clone());
        let arc = Arc::new(store.clone());
        let plugins = crate::plugins::PluginService::new(
            arc.clone(),
            &config.storage.data_dir,
            &config.plugins,
        );
        let (sink, plugin_events) = crate::plugins::host::channel(plugins.health());
        let events = Events::new(Arc::new(sink));
        let drive = DriveService::new(arc.clone(), arc.clone(), arc.clone(), Arc::new(SystemClock));
        let files = FileService::new(
            arc.clone(),
            arc.clone(),
            arc.clone(),
            arc.clone(),
            blobs.clone(),
            StorageTokens::new(storage_key),
            Arc::new(SystemClock),
        )
        .with_events(events.clone());
        let signup = SignupService::new(
            shared.clone(),
            Arc::new(SystemClock),
            moduli.clone(),
            config.instance.domain.clone(),
            throttle.clone(),
        )
        .with_events(events.clone());
        Ok(Self {
            plugins,
            public_links: PublicLinkService::new(
                arc.clone(),
                arc.clone(),
                arc.clone(),
                drive.clone(),
                files.clone(),
                Arc::new(SystemClock),
                PublicLinkConfig::default(),
            )
            .with_moduli(moduli.clone())
            .with_throttle(throttle.clone()),
            drive,
            files,
            sharing: SharingService::new(
                arc.clone(),
                arc.clone(),
                arc.clone(),
                arc.clone(),
                Arc::new(SystemClock),
            )
            .with_moduli(moduli.clone())
            .with_events(events.clone()),
            trash: TrashService::new(arc.clone(), arc.clone(), arc.clone(), Arc::new(SystemClock)),
            photos: PhotoService::new(
                arc.clone(),
                arc.clone(),
                arc.clone(),
                arc.clone(),
                Arc::new(SystemClock),
            ),
            devices: DeviceService::new(
                arc.clone(),
                arc.clone(),
                arc.clone(),
                Arc::new(SystemClock),
            ),
            search_indexes: SearchIndexService::new(
                arc.clone(),
                blobs.clone(),
                Arc::new(SystemClock),
            ),
            mail: MailService::new(
                shared.clone(),
                arc.clone(),
                blobs,
                Arc::new(psh_mail::PgpSealer),
                Arc::new(SystemClock),
            )
            .with_max_size(config.mail.max_message_size()?)
            .with_events(events.clone()),
            signup: signup.clone(),
            diagnostics: DiagnosticsService::new(arc.clone(), Arc::new(SystemClock)),
            metrics: Metrics::default(),
            faults,
            fault_control: config.metrics.fault_control,
            jobs: crate::jobs::JobBoard::default(),
            dashboard_setup,
            admin_token: Arc::new(crate::admin_token::path(&config.storage.data_dir)),
            started: std::time::Instant::now(),
            web: crate::web::Assets::load(config.server.web_assets.as_deref())?,
            public_url: config.server.public_url.as_deref().map(Arc::from),
            proxies: config.server.proxies()?,
            push: psh_api::push::EventPush::default(),
            event_retention: config.storage.event_retention,
            jobs_config: config.jobs.clone(),
            config: Arc::new(config.clone()),
            settings: settings.clone(),
            auth: AuthService::new(shared.clone(), Arc::new(SystemClock), auth_config)
                .with_moduli(moduli.clone())
                .with_throttle(throttle)
                .with_events(events.clone()),
            events,
            plugin_events: Arc::new(std::sync::Mutex::new(Some(plugin_events))),
            moduli,
            accounts: AccountService::new(shared.clone()),
            admin: AdminService::new(shared, arc, Arc::new(SystemClock)).with_signup(signup),
            store,
        })
    }

    /// Issue a new operator token for dashboard account actions, as
    /// `psh admin token` does, replacing any earlier one.
    pub fn issue_admin_token(&self) -> anyhow::Result<String> {
        crate::admin_token::issue(&self.admin_token)
    }

    fn dashboard(&self) -> crate::dashboard::Dashboard {
        crate::dashboard::Dashboard {
            metrics: self.metrics.clone(),
            diagnostics: self.diagnostics.clone(),
            admin: self.admin.acting_as("dashboard"),
            faults: self.faults.clone(),
            started: self.started,
            token: self.admin_token.clone(),
            store: self.store.clone(),
            jobs: self.jobs.clone(),
            setup: self.dashboard_setup.clone(),
            settings: self.settings.clone(),
            plugins: self.plugins.clone(),
            mount: crate::dashboard::Mount::Local,
        }
    }

    pub fn router(&self) -> axum::Router {
        let router = psh_api::router(AppState {
            auth: self.auth.clone(),
            accounts: self.accounts.clone(),
            drive: self.drive.clone(),
            files: self.files.clone(),
            photos: self.photos.clone(),
            sharing: self.sharing.clone(),
            public_links: self.public_links.clone(),
            trash: self.trash.clone(),
            devices: self.devices.clone(),
            search_indexes: self.search_indexes.clone(),
            signup: self.signup.clone(),
            mail: self.mail.clone(),
            settings: self.settings.clone(),
            public_url: self.public_url.clone(),
            info: ServerInfo::default().with_modulus_key(self.moduli.current().signer()),
            health: Some(Arc::new(StoreHealth(self.store.clone()))),
            metrics: self.metrics.clone(),
            faults: self.faults.clone(),
            proxies: self.proxies.clone(),
            push: self.push.clone(),
        })
        .merge(crate::web::routes(
            self.web.clone(),
            self.moduli.current().signer(),
        ))
        .merge(crate::plugins::routes(self.plugins.clone()));
        if self.dashboard_setup.public_dashboard {
            router.merge(crate::dashboard::routes(
                self.dashboard(),
                crate::dashboard::Mount::Public,
            ))
        } else {
            router
        }
    }

    /// `/metrics`, and `/faults` if `metrics.fault_control` is on, for the
    /// metrics listener.
    pub fn metrics_router(&self) -> axum::Router {
        let router = psh_api::metrics_router(
            self.metrics.clone(),
            Some(self.diagnostics.clone()),
            ServerInfo::default(),
        );
        let router = if self.fault_control {
            router.merge(crate::ops::fault_routes(self.faults.clone()))
        } else {
            router
        };
        if self.dashboard_setup.local_dashboard {
            router.merge(crate::dashboard::routes(
                self.dashboard(),
                crate::dashboard::Mount::Local,
            ))
        } else {
            router
        }
    }
}

#[derive(Debug)]
struct StoreHealth(SqlStore);

impl Health for StoreHealth {
    fn check(&self) -> Pin<Box<dyn Future<Output = bool> + Send + '_>> {
        Box::pin(async { self.0.ping().await.is_ok() })
    }
}

/// A running server, for tests and the binary.
#[derive(Debug)]
pub struct Running {
    pub addr: SocketAddr,
    shutdown: tokio::sync::watch::Sender<bool>,
    task: tokio::task::JoinHandle<std::io::Result<()>>,
}

impl Running {
    pub fn base_url(&self) -> String {
        format!("http://{}/", self.addr)
    }

    pub async fn stop(self) -> std::io::Result<()> {
        let _ = self.shutdown.send(true);
        self.task.await.unwrap_or(Ok(()))
    }
}

/// Bind and serve in the background until [`Running::stop`].
pub async fn spawn(services: Services, listen: SocketAddr) -> std::io::Result<Running> {
    let listener = TcpListener::bind(listen).await?;
    let (shutdown, stopped) = tokio::sync::watch::channel(false);

    let purger = services.auth.clone();
    let visitors = services.public_links.clone();
    let audit = services.admin.clone();
    let jobs = services.jobs.clone();
    let events = services.drive.clone();
    let retention = services.event_retention;
    let mut purge_stopped = stopped.clone();
    let purge_interval = services.jobs_config.purge_interval;
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(purge_interval);
        loop {
            tokio::select! {
                _ = tick.tick() => {
                    let purged = match purger.purge_expired().await {
                        Ok(n) => visitors.purge_expired().await.map(|m| n + m),
                        Err(error) => Err(error),
                    };
                    match &purged {
                        Ok(0) => {}
                        Ok(n) => tracing::debug!(rows = n, "purged expired sessions"),
                        Err(error) => tracing::warn!(%error, "purging expired sessions failed"),
                    }
                    jobs.record("session_purge", purged.ok());
                    let mut pruned = Some(0);
                    loop {
                        match events.prune_events(retention).await {
                            Ok(0) => break,
                            Ok(n) => {
                                tracing::debug!(events = n, "deleted old events");
                                pruned = pruned.map(|total| total + n);
                            }
                            Err(error) => {
                                tracing::warn!(%error, "deleting old events failed");
                                pruned = None;
                                break;
                            }
                        }
                    }
                    jobs.record("event_prune", pruned);
                    let audit_pruned = audit.prune_audit(AUDIT_RETENTION).await;
                    if let Err(error) = &audit_pruned {
                        tracing::warn!(%error, "deleting old audit entries failed");
                    }
                    jobs.record("audit_prune", audit_pruned.ok());
                },
                _ = purge_stopped.changed() => break,
            }
        }
    });

    let sweeper = services.files.clone();
    let sweep_jobs = services.jobs.clone();
    let mut sweep_stopped = stopped.clone();
    let sweep_interval = services.jobs_config.sweep_interval;
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(sweep_interval);
        loop {
            tokio::select! {
                _ = tick.tick() => {
                    let mut swept = Some(0);
                    loop {
                        match sweeper.sweep_orphans().await {
                            Ok(0) => break,
                            Ok(n) => {
                                tracing::debug!(blocks = n, "deleted orphaned block payloads");
                                swept = swept.map(|total| total + n as u64);
                            }
                            Err(error) => {
                                tracing::warn!(%error, "deleting orphaned block payloads failed");
                                swept = None;
                                break;
                            }
                        }
                    }
                    sweep_jobs.record("block_sweep", swept);
                },
                _ = sweep_stopped.changed() => break,
            }
        }
    });

    let trash = services.trash.clone();
    let settings = services.settings.clone();
    let trash_jobs = services.jobs.clone();
    let mut trash_stopped = stopped.clone();
    let trash_interval = services.jobs_config.trash_interval;
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(trash_interval);
        loop {
            tokio::select! {
                _ = tick.tick() => {
                    let retention = match settings.effective().await {
                        Ok(effective) => effective.trash_retention,
                        Err(error) => {
                            tracing::warn!(%error, "reading the trash retention failed");
                            trash_jobs.record("trash_retention", None);
                            continue;
                        }
                    };
                    let Some(retention) = retention else { continue };
                    let mut purged = Some(0);
                    loop {
                        match trash.purge_older_than(retention, TRASH_BATCH).await {
                            Ok(0) => break,
                            Ok(n) => {
                                tracing::debug!(items = n, "deleted expired trash");
                                purged = purged.map(|total| total + n);
                            }
                            Err(error) => {
                                tracing::warn!(%error, "deleting expired trash failed");
                                purged = None;
                                break;
                            }
                        }
                    }
                    trash_jobs.record("trash_retention", purged);
                },
                _ = trash_stopped.changed() => break,
            }
        }
    });

    let versions = services.config.versions.clone();
    if versions.keep.is_some() || versions.retention.is_some() {
        let files = services.files.clone();
        let version_jobs = services.jobs.clone();
        let mut version_stopped = stopped.clone();
        let interval = services.jobs_config.trash_interval;
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(interval);
            loop {
                tokio::select! {
                    _ = tick.tick() => {
                        let mut pruned = Some(0);
                        loop {
                            match files.prune_versions(versions.keep, versions.retention, VERSION_BATCH).await {
                                Ok(0) => break,
                                Ok(n) => pruned = pruned.map(|total| total + n),
                                Err(error) => {
                                    tracing::warn!(%error, "deleting old versions failed");
                                    pruned = None;
                                    break;
                                }
                            }
                        }
                        version_jobs.record("version_retention", pruned);
                    },
                    _ = version_stopped.changed() => break,
                }
            }
        });
    }

    if let Some(interval) = services.config.backup.interval {
        let config = services.config.clone();
        let store = services.store.clone();
        let backup_jobs = services.jobs.clone();
        let backup_events = services.events.clone();
        let mut backup_stopped = stopped.clone();
        tokio::spawn(async move {
            let target = config.backup_path();
            let mut tick = tokio::time::interval(interval);
            // The first tick fires at once; back up one interval after start.
            tick.tick().await;
            loop {
                tokio::select! {
                    _ = tick.tick() => {
                        match crate::backup::scheduled(&config, &store, &target, config.backup.keep).await {
                            Ok(report) => {
                                tracing::info!(copied = report.copied, bytes = report.bytes, "scheduled backup done");
                                backup_jobs.record("backup", Some(report.copied));
                                backup_events.emit(SystemClock.now(), InstanceEvent::BackupFinished { bytes: report.bytes });
                            }
                            Err(error) => {
                                tracing::warn!(error = %format!("{error:#}"), "scheduled backup failed");
                                backup_jobs.record("backup", None);
                                backup_events.emit(SystemClock.now(), InstanceEvent::BackupFailed { reason: format!("{error:#}") });
                            }
                        }
                    },
                    _ = backup_stopped.changed() => break,
                }
            }
        });
    }

    let taken = services.plugin_events.lock().expect("plugin events").take();
    if let Some(events) = taken {
        tokio::spawn(crate::plugins::host::run(
            services.plugins.clone(),
            Arc::new(services.store.clone()),
            services.plugins.health().clone(),
            events,
            stopped.clone(),
        ));
    }

    let running = serve(services.router(), listener, shutdown, stopped)?;
    tracing::info!(addr = %running.addr, "listening");
    Ok(running)
}

/// Accept LMTP deliveries on `listen` until [`Running::stop`]. Keep it off
/// any public address: LMTP has no authentication.
pub async fn spawn_lmtp(
    services: &Services,
    listen: SocketAddr,
    hostname: &str,
) -> std::io::Result<Running> {
    let listener = TcpListener::bind(listen).await?;
    let addr = listener.local_addr()?;
    let (shutdown, stopped) = tokio::sync::watch::channel(false);
    let lmtp = psh_mail::Lmtp::new(services.mail.clone(), hostname.to_owned());
    let task = tokio::spawn(lmtp.serve(listener, stopped));
    tracing::info!(%addr, "accepting LMTP");
    Ok(Running {
        addr,
        shutdown,
        task,
    })
}

/// Serve `/metrics` on its own listener until [`Running::stop`]. Keep it off
/// the public API port: it describes the whole instance.
pub async fn spawn_metrics(services: &Services, listen: SocketAddr) -> std::io::Result<Running> {
    if services.dashboard_setup.local_dashboard && !listen.ip().is_loopback() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "metrics.dashboard requires a loopback metrics.listen address",
        ));
    }
    let listener = TcpListener::bind(listen).await?;
    let (shutdown, stopped) = tokio::sync::watch::channel(false);
    let running = serve(services.metrics_router(), listener, shutdown, stopped)?;
    tracing::info!(addr = %running.addr, "serving metrics");
    Ok(running)
}

fn serve(
    router: axum::Router,
    listener: TcpListener,
    shutdown: tokio::sync::watch::Sender<bool>,
    mut stopped: tokio::sync::watch::Receiver<bool>,
) -> std::io::Result<Running> {
    let addr = listener.local_addr()?;
    let task = tokio::spawn(async move {
        axum::serve(
            listener,
            router.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .with_graceful_shutdown(async move {
            let _ = stopped.changed().await;
        })
        .await
    });
    Ok(Running {
        addr,
        shutdown,
        task,
    })
}

/// Resolve on Ctrl-C or SIGTERM.
pub async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut signal) => {
                signal.recv().await;
            }
            Err(_) => std::future::pending::<()>().await,
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }
}
