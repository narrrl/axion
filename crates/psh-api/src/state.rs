use std::sync::Arc;

use psh_domain::services::account::AccountService;
use psh_domain::services::auth::AuthService;
use psh_domain::services::devices::DeviceService;
use psh_domain::services::drive::DriveService;
use psh_domain::services::files::FileService;
use psh_domain::services::mail::MailService;
use psh_domain::services::photos::PhotoService;
use psh_domain::services::public_links::PublicLinkService;
use psh_domain::services::search_indexes::SearchIndexService;
use psh_domain::services::settings::SettingsService;
use psh_domain::services::sharing::SharingService;
use psh_domain::services::signup::SignupService;
use psh_domain::services::trash::TrashService;

/// Static facts about this server, for `axion/v1/server`,
/// `axion/v1/capabilities` and logs.
#[derive(Debug, Clone)]
pub struct ServerInfo {
    /// Machine name, `"axion"`.
    pub name: &'static str,
    /// Product name, `"Axion"`.
    pub product: &'static str,
    pub version: &'static str,
    /// The armored key the instance's own SRP modulus is signed with; `None`
    /// while it uses Proton's modulus.
    pub modulus_key: Option<Arc<str>>,
}

impl Default for ServerInfo {
    fn default() -> Self {
        Self {
            name: "axion",
            product: "Axion",
            version: env!("CARGO_PKG_VERSION"),
            modulus_key: None,
        }
    }
}

impl ServerInfo {
    /// Publish `key` as the modulus signing key in `axion/v1/server`.
    pub fn with_modulus_key(mut self, key: Option<&str>) -> Self {
        self.modulus_key = key.map(Arc::from);
        self
    }
}

/// A readiness probe for `/healthz`.
pub trait Health: Send + Sync + std::fmt::Debug {
    fn check(&self) -> std::pin::Pin<Box<dyn Future<Output = bool> + Send + '_>>;
}

/// Everything handlers need, cheap to clone.
#[derive(Debug, Clone)]
pub struct AppState {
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
    /// Invite sign-up; `axion/v1/signup*`.
    pub signup: SignupService,
    /// Received mail; `axion/v1/mail`.
    pub mail: MailService,
    /// Operator settings; `axion/v1/instance`.
    pub settings: SettingsService,
    /// The base URL clients reach this server at, e.g.
    /// `https://drive.example.org/`. Storage URLs are built from it. When
    /// unset, it is derived from each request's `Host` and
    /// `X-Forwarded-Proto` headers.
    pub public_url: Option<Arc<str>>,
    pub info: ServerInfo,
    pub health: Option<Arc<dyn Health>>,
    /// Where the request log records each request for `/metrics`.
    pub metrics: crate::metrics::Metrics,
    /// Faults to inject; inactive by default.
    pub faults: crate::faults::Faults,
    /// Proxies whose `X-Forwarded-For` names the client.
    pub proxies: crate::client_address::TrustedProxies,
    /// Wakes `axion/v1/events/stream` after writes.
    pub push: crate::push::EventPush,
}
