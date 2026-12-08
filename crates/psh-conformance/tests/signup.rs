//! Invite sign-up: `axion/v1/signup/check` and `axion/v1/signup`. The keys are made
//! the way a client makes them (here with psh-provision, which uses the
//! SDK's crypto), and the new account is then used through the SDK.

use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use proton_drive_rs::ProtonDriveClient;
use proton_sdk::api::ResponseCode;
use proton_sdk::error::ProtonError;
use proton_sdk::http::post_unauthenticated;
use psh_conformance::Instance;
use psh_domain::time::{Clock, SystemClock};
use psh_provision::AccountSpec;
use serde_json::{Value, json};
use zeroize::Zeroizing;

const PASSWORD: &str = "a password chosen in the browser";

/// The `axion/v1/signup` body for `username`, with keys built as a client
/// builds them.
fn signup_body(instance: &Instance, token: &str, username: &str) -> Value {
    let spec = AccountSpec {
        username: username.into(),
        email: format!("{username}@ignored.test"),
        display_name: "Carol C.".into(),
        password: Zeroizing::new(PASSWORD.into()),
        max_space: 0,
        modulus: instance.services.moduli.current().clone(),
    };
    let account = psh_provision::build_account(&spec, SystemClock.now())
        .unwrap()
        .account;
    let user_key = &account.keys[0];
    let address_key = &account.addresses[0].keys[0];
    json!({
        "Token": token,
        "Username": username,
        "DisplayName": "Carol C.",
        "UserKey": {
            "PrivateKey": user_key.armored_private_key,
            "Fingerprint": user_key.fingerprint,
            "KeySalt": BASE64.encode(&user_key.key_salt),
        },
        "AddressKey": {
            "PrivateKey": address_key.armored_private_key,
            "PublicKey": address_key.armored_public_key,
            "Fingerprint": address_key.fingerprint,
            "Token": address_key.token,
            "Signature": address_key.signature,
        },
        "Auth": {
            "Version": account.user.srp.version,
            "ModulusID": account.user.srp.modulus_id,
            "Salt": BASE64.encode(&account.user.srp.salt),
            "Verifier": BASE64.encode(&account.user.srp.verifier),
        },
    })
}

fn status(result: Result<Value, ProtonError>) -> ResponseCode {
    match result {
        Err(ProtonError::Api(api)) => api.code,
        other => panic!("expected an API error, got {other:?}"),
    }
}

#[tokio::test]
async fn an_invite_creates_an_account_the_sdk_signs_into() {
    let instance = Instance::start().await;
    let (_, token) = instance
        .services
        .signup
        .create_invite(3 << 30, Duration::from_secs(3600))
        .await
        .unwrap();
    let config = instance.client_config();

    let capabilities: Value =
        proton_sdk::http::get_unauthenticated(&config, "axion/v1/capabilities")
            .await
            .unwrap();
    assert!(
        capabilities["Features"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f == "x.signup")
    );

    let offer: Value =
        post_unauthenticated(&config, "axion/v1/signup/check", &json!({"Token": *token}))
            .await
            .unwrap();
    assert_eq!(offer["MaxSpace"], 3_i64 << 30);
    let domain = offer["Domain"].as_str().unwrap().to_owned();

    let created: Value = post_unauthenticated(
        &config,
        "axion/v1/signup",
        &signup_body(&instance, &token, "carol"),
    )
    .await
    .unwrap();
    assert_eq!(created["Email"], format!("carol@{domain}"));
    // The operator's audit log records the sign-up.
    let audit = instance.services.admin.audit(None, 10).await.unwrap();
    assert!(audit.iter().any(|entry| entry.action == "account.signup"
        && entry.actor == "invite"
        && entry.target.as_deref() == Some("carol")
        && entry.outcome == "ok"));

    // The invite is used up.
    assert_eq!(
        status(
            post_unauthenticated(&config, "axion/v1/signup/check", &json!({"Token": *token})).await
        ),
        ResponseCode::DoesNotExist
    );
    assert_eq!(
        status(
            post_unauthenticated(
                &config,
                "axion/v1/signup",
                &signup_body(&instance, &token, "dave"),
            )
            .await
        ),
        ResponseCode::DoesNotExist
    );

    // The SDK signs in, unlocks the key chain and uses Drive.
    let unlocked = instance.sign_in("carol", PASSWORD).await;
    let account = proton_sdk::account::AccountClient::with_key_passphrases(
        &unlocked.session,
        unlocked.key_passphrases.clone(),
    );
    let address = account.default_address().await.unwrap();
    assert_eq!(address.email, format!("carol@{domain}"));
    assert_eq!(
        account
            .address_private_keys(&address.id)
            .await
            .unwrap()
            .len(),
        1
    );
    assert_eq!(account.quota().await.unwrap().max_space, 3 << 30);
    let drive =
        ProtonDriveClient::with_key_passphrases(&unlocked.session, unlocked.key_passphrases);
    drive.get_my_files_folder().await.expect("my files");
}

#[tokio::test]
async fn bad_tokens_and_taken_names_are_refused() {
    let instance = Instance::start().await;
    instance.create_user("alice", "pw").await;
    let config = instance.client_config();
    assert_eq!(
        status(
            post_unauthenticated(&config, "axion/v1/signup/check", &json!({"Token": "nope"})).await
        ),
        ResponseCode::DoesNotExist
    );

    let (_, token) = instance
        .services
        .signup
        .create_invite(0, Duration::from_secs(3600))
        .await
        .unwrap();
    assert_eq!(
        status(
            post_unauthenticated(
                &config,
                "axion/v1/signup",
                &signup_body(&instance, &token, "alice"),
            )
            .await
        ),
        ResponseCode::AlreadyExists
    );
    // The refused attempt left the invite open.
    let _: Value = post_unauthenticated(
        &config,
        "axion/v1/signup",
        &signup_body(&instance, &token, "bob"),
    )
    .await
    .unwrap();
}
