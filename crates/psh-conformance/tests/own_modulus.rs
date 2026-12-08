//! An instance with its own SRP modulus: apps that trust its key sign in and
//! open public links; apps that do not are refused; accounts and links made
//! over Proton's modulus before the switch keep working.
//!
//! The fixture was made by `psh modulus generate`; its signing key is gone.

use std::path::PathBuf;

use proton_drive_rs::{MemberRole, ProtonDrivePublicLinkClient};
use proton_sdk::login;
use psh_conformance::Instance;
use psh_server::config::Config;

const PASSWORD: &str = "correct horse battery staple";

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

fn own_modulus() -> Config {
    let mut config = Config::default();
    config.auth.srp_modulus = Some(fixture("srp-modulus.asc"));
    config.auth.srp_modulus_key = Some(fixture("srp-modulus-key.asc"));
    config
}

#[tokio::test]
async fn apps_that_trust_the_key_sign_in_and_others_are_refused() {
    let instance = Instance::start_with(own_modulus()).await;
    let current = instance.services.moduli.current();
    assert_ne!(current.id(), psh_srp::MODULUS_ID);
    instance.create_user("alice", PASSWORD).await;

    let drive = instance.drive("alice", PASSWORD).await;
    let root = drive.get_my_files_folder().await.unwrap();
    drive.create_folder(&root.uid, "Inbox", None).await.unwrap();

    // An app that was not given the key refuses the modulus.
    let mut untrusting = instance.client_config();
    untrusting.trusted_modulus_keys.clear();
    let error = login::begin(untrusting, "alice", PASSWORD, None)
        .await
        .err()
        .expect("an app without the key must not sign in");
    assert!(error.to_string().contains("modulus"), "{error}");
}

#[tokio::test]
async fn link_passwords_use_the_own_modulus() {
    let instance = Instance::start_with(own_modulus()).await;
    instance.create_user("alice", PASSWORD).await;
    let alice = instance.drive("alice", PASSWORD).await;
    let root = alice.get_my_files_folder().await.unwrap();
    let folder = alice
        .create_folder(&root.uid, "Shared", None)
        .await
        .unwrap();
    let link = alice
        .create_public_link(&folder, MemberRole::Viewer, None, None)
        .await
        .unwrap();
    let url = link.url.unwrap();

    // The link's verifier is over the instance's modulus: a visitor whose
    // app does not trust the key cannot open it.
    let mut untrusting = instance.client_config();
    untrusting.trusted_modulus_keys.clear();
    assert!(
        ProtonDrivePublicLinkClient::open(untrusting, &url, None)
            .await
            .is_err()
    );

    let visitor = ProtonDrivePublicLinkClient::open(instance.client_config(), &url, None)
        .await
        .unwrap();
    assert_eq!(visitor.get_root_node().await.unwrap().name, "Shared");
}

#[tokio::test]
async fn accounts_and_links_from_before_the_switch_keep_working() {
    let instance = Instance::start().await;
    instance.create_user("alice", PASSWORD).await;
    let alice = instance.drive("alice", PASSWORD).await;
    let root = alice.get_my_files_folder().await.unwrap();
    let folder = alice.create_folder(&root.uid, "Old", None).await.unwrap();
    let url = alice
        .create_public_link(&folder, MemberRole::Viewer, None, None)
        .await
        .unwrap()
        .url
        .unwrap();

    let instance = instance.restart_with(own_modulus()).await;
    instance.create_user("bob", PASSWORD).await;
    // Alice's verifier is over Proton's modulus, Bob's over the instance's.
    instance.sign_in("alice", PASSWORD).await;
    instance.sign_in("bob", PASSWORD).await;
    let visitor = ProtonDrivePublicLinkClient::open(instance.client_config(), &url, None)
        .await
        .unwrap();
    assert_eq!(visitor.get_root_node().await.unwrap().name, "Old");
}

/// An app that knows nothing but the address: axion-client finds the
/// modulus key in `axion/v1/server`, the app signs in with it, and a later
/// sign-in refuses a key other than the one pinned.
#[tokio::test]
async fn axion_client_discovers_and_pins_the_modulus_key() {
    let instance = Instance::start_with(own_modulus()).await;
    instance.create_user("alice", PASSWORD).await;
    let mut base = instance.client_config();
    base.trusted_modulus_keys.clear();

    let server = axion_client::Server::parse(&instance.running.base_url())
        .unwrap()
        .expect("not Proton");
    let identity = axion_client::ServerIdentity::probe(&server, &base)
        .await
        .unwrap();
    let key = identity
        .modulus_key()
        .expect("the own modulus key is published");
    assert_eq!(
        Some(key.armored()),
        instance.services.moduli.current().signer()
    );

    let config = identity.configure(base.clone(), None).unwrap();
    let step = login::begin(config, "alice", PASSWORD, None).await.unwrap();
    let login::Step::Unlock(pending) = step else {
        panic!("expected a single-password account");
    };
    pending.unlock().await.unwrap();

    let pinned = key.fingerprint().to_owned();
    assert!(identity.configure(base.clone(), Some(&pinned)).is_ok());
    assert!(matches!(
        identity.configure(base, Some("0123456789ABCDEF0123456789ABCDEF01234567")),
        Err(axion_client::Error::ModulusKeyChanged { .. })
    ));
}
