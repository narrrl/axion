//! Conformance harness.
//!
//! The contract of this server is "the Proton SDK works against it". Each
//! test here starts a real server on a loopback port with a fresh database,
//! provisions accounts the way `psh user create` does, and drives it with
//! the `proton-sdk` crate from crates.io: the same code the apps ship.
//!
//! When the SDK is bumped, rerun this suite; a failure means the server
//! drifted from what clients expect.

use std::time::Duration;

use proton_drive_rs::ProtonDriveClient;
use proton_sdk::config::{ProtonClientConfiguration, RetryPolicy};
use proton_sdk::login::{self, Step};
use psh_domain::time::{Clock, SystemClock};
use psh_provision::AccountSpec;
use psh_server::config::Config;
use psh_server::server::{self, Running, Services};
use psh_store::SqlStore;
use zeroize::Zeroizing;

pub const APP_VERSION: &str = "external-drive-conformance@0.1.0";

/// A server with its own database, stopped on drop of the runtime.
#[derive(Debug)]
pub struct Instance {
    pub services: Services,
    pub running: Running,
    database_url: Option<String>,
    _dir: tempfile::TempDir,
}

impl Instance {
    pub async fn start() -> Self {
        Self::start_with(Config::default()).await
    }

    /// Start with `config`. With `PSH_TEST_POSTGRES_URL` set, and no
    /// database named in `config`, the instance gets a new PostgreSQL
    /// database on that server instead of a SQLite file.
    pub async fn start_with(mut config: Config) -> Self {
        if config.storage.database_url.is_none() {
            config.storage.database_url = psh_store::testing::scratch_postgres().await;
        }
        Self::open(config, tempfile::tempdir().expect("temp dir")).await
    }

    /// Stop this server and start another over the same data with
    /// `config`, as an operator restarting with a changed configuration.
    pub async fn restart_with(self, mut config: Config) -> Self {
        if config.storage.database_url.is_none() {
            config.storage.database_url = self.database_url.clone();
        }
        self.running.stop().await.expect("stop");
        self.services.store.close().await;
        Self::open(config, self._dir).await
    }

    async fn open(mut config: Config, dir: tempfile::TempDir) -> Self {
        config.storage.data_dir = dir.path().to_path_buf();
        let store = match &config.storage.database_url {
            Some(url) => SqlStore::open_url(url).await,
            None => SqlStore::open(&config.database_path()).await,
        }
        .expect("open store");
        let services = Services::with_store(&config, store)
            .await
            .expect("build services");
        let running = server::spawn(services.clone(), "127.0.0.1:0".parse().unwrap())
            .await
            .expect("bind");
        Self {
            services,
            running,
            database_url: config.storage.database_url,
            _dir: dir,
        }
    }

    /// An SDK configuration pointing at this instance. Retries are off so
    /// a failing request fails the test at once. Trusts the instance's own
    /// SRP modulus key, as a configured app would.
    pub fn client_config(&self) -> ProtonClientConfiguration {
        let config = ProtonClientConfiguration::new(APP_VERSION)
            .with_base_url(self.running.base_url())
            .with_request_timeout(Duration::from_secs(10))
            .with_retry_policy(RetryPolicy::disabled());
        match self.services.moduli.current().signer() {
            Some(key) => config.with_trusted_modulus_key(key),
            None => config,
        }
    }

    /// Provision `username` with `password`.
    pub async fn create_user(&self, username: &str, password: &str) {
        self.create_user_with_quota(username, password, 5 << 30)
            .await;
    }

    /// As [`create_user`](Self::create_user), with `max_space` bytes of
    /// storage.
    pub async fn create_user_with_quota(&self, username: &str, password: &str, max_space: i64) {
        let provisioned = self.provision(username, password, max_space).await;
        let user = self
            .services
            .admin
            .create_account(provisioned.account)
            .await
            .expect("create account");
        self.services
            .admin
            .create_photos_volume(&user.id, provisioned.photos_volume)
            .await
            .expect("create photos volume");
    }

    /// An account as `psh user create` made them before photos volumes were
    /// provisioned: no photos volume.
    pub async fn create_user_without_photos(&self, username: &str, password: &str) {
        let provisioned = self.provision(username, password, 5 << 30).await;
        self.services
            .admin
            .create_account(provisioned.account)
            .await
            .expect("create account");
    }

    /// Sign in a single-password account and unlock its keys.
    pub async fn sign_in(&self, username: &str, password: &str) -> login::Unlocked {
        self.sign_in_with(self.client_config(), username, password)
            .await
    }

    /// As [`sign_in`](Self::sign_in), with a client configuration of the
    /// test's own, e.g. one that retries.
    pub async fn sign_in_with(
        &self,
        config: ProtonClientConfiguration,
        username: &str,
        password: &str,
    ) -> login::Unlocked {
        let step = login::begin(config, username, password, None)
            .await
            .expect("begin sign-in");
        let Step::Unlock(pending) = step else {
            panic!("expected a single-password account to go straight to unlock");
        };
        pending.unlock().await.expect("unlock keys")
    }

    /// A signed-in Drive client for `username`, as an app builds one.
    pub async fn drive(&self, username: &str, password: &str) -> ProtonDriveClient {
        self.drive_with(self.client_config(), username, password)
            .await
    }

    /// As [`drive`](Self::drive), with a client configuration of the test's
    /// own.
    pub async fn drive_with(
        &self,
        config: ProtonClientConfiguration,
        username: &str,
        password: &str,
    ) -> ProtonDriveClient {
        let unlocked = self.sign_in_with(config, username, password).await;
        ProtonDriveClient::with_key_passphrases(&unlocked.session, unlocked.key_passphrases)
    }
}

impl Instance {
    async fn provision(
        &self,
        username: &str,
        password: &str,
        max_space: i64,
    ) -> psh_provision::Provisioned {
        let spec = AccountSpec {
            username: username.into(),
            email: format!("{username}@conformance.test"),
            display_name: username.into(),
            password: Zeroizing::new(password.into()),
            max_space,
            modulus: self.services.moduli.current().clone(),
        };
        tokio::task::spawn_blocking(move || psh_provision::build_account(&spec, SystemClock.now()))
            .await
            .unwrap()
            .expect("provision")
    }
}
