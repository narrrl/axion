use std::sync::Arc;

use psh_domain::services::account::AccountService;
use psh_domain::services::auth::AuthService;
use psh_domain::services::drive::DriveService;

/// Static facts about this server, for `x/v1/capabilities` and logs.
#[derive(Debug, Clone)]
pub struct ServerInfo {
    pub name: &'static str,
    pub version: &'static str,
}

impl Default for ServerInfo {
    fn default() -> Self {
        Self {
            name: "proton-drive-selfhosted",
            version: env!("CARGO_PKG_VERSION"),
        }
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
    pub info: ServerInfo,
    pub health: Option<Arc<dyn Health>>,
}
