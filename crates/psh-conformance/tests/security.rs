//! Account security a user manages themself: setting up an authenticator
//! app with recovery codes (`core/v4/settings/2fa/totp`), and listing and
//! ending sessions (`auth/v4/sessions`). The SDK has no calls for these, so
//! the tests drive them over the SDK's HTTP client the way Proton's web
//! client does, and check the effect through SDK sign-in.

use proton_sdk::account::AccountClient;
use proton_sdk::login::{self, Step};
use psh_conformance::Instance;
use psh_domain::time::UnixTime;
use psh_domain::totp;
use serde_json::{Value, json};

const PASSWORD: &str = "correct horse battery staple";

fn now() -> UnixTime {
    UnixTime(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64,
    )
}

#[tokio::test]
async fn authenticator_setup_issues_recovery_codes_that_sign_in_once() {
    let instance = Instance::start().await;
    instance.create_user("alice", PASSWORD).await;
    let unlocked = instance.sign_in("alice", PASSWORD).await;
    let http = unlocked.session.http();

    let settings: Value = http.get("core/v4/settings").await.unwrap();
    assert_eq!(settings["UserSettings"]["2FA"]["Enabled"], 0);
    assert_eq!(
        settings["UserSettings"]["Email"]["Value"],
        "alice@conformance.test"
    );

    let secret = psh_domain::ids::random_bytes(totp::SECRET_LEN);
    let encoded = totp::base32(&secret);
    let wrong = http
        .post::<_, Value>(
            "core/v4/settings/2fa/totp",
            &json!({"TOTPSharedSecret": encoded, "TOTPConfirmation": "000000"}),
        )
        .await;
    assert!(wrong.is_err(), "a code from another secret is refused");
    let code = totp::code_at_step(&secret, totp::step_of(now()));
    let setup: Value = http
        .post(
            "core/v4/settings/2fa/totp",
            &json!({"TOTPSharedSecret": encoded, "TOTPConfirmation": code}),
        )
        .await
        .unwrap();
    let codes: Vec<String> = setup["TwoFactorRecoveryCodes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c.as_str().unwrap().to_owned())
        .collect();
    assert_eq!(codes.len(), 10);
    assert_eq!(setup["UserSettings"]["2FA"]["Enabled"], 1);
    assert_eq!(setup["UserSettings"]["2FA"]["RecoveryCodesLeft"], 10);

    // Sign-in now asks for a second factor; a recovery code answers it.
    let Step::SecondFactor(pending) =
        login::begin(instance.client_config(), "alice", PASSWORD, None)
            .await
            .unwrap()
    else {
        panic!("expected a second-factor step");
    };
    assert!(pending.session().second_factor_methods().totp);
    let Step::Unlock(pending) = pending
        .second_factor(&codes[0])
        .await
        .expect("recovery code accepted")
    else {
        panic!("expected unlock after the second factor");
    };
    let fresh = pending.unlock().await.unwrap();
    let left: Value = fresh.session.http().get("core/v4/settings").await.unwrap();
    assert_eq!(left["UserSettings"]["2FA"]["RecoveryCodesLeft"], 9);

    // The same code does not work twice.
    let Step::SecondFactor(pending) =
        login::begin(instance.client_config(), "alice", PASSWORD, None)
            .await
            .unwrap()
    else {
        panic!("expected a second-factor step");
    };
    assert!(pending.second_factor(&codes[0]).await.is_err());

    // Turning it off within the password scope of the fresh sign-in.
    let off: Value = fresh
        .session
        .http()
        .put("core/v4/settings/2fa/totp", &json!({}))
        .await
        .unwrap();
    assert_eq!(off["UserSettings"]["2FA"]["Enabled"], 0);
    assert!(matches!(
        login::begin(instance.client_config(), "alice", PASSWORD, None)
            .await
            .unwrap(),
        Step::Unlock(_)
    ));
}

#[tokio::test]
async fn sessions_are_listed_and_ended_by_their_owner() {
    let instance = Instance::start().await;
    instance.create_user("alice", PASSWORD).await;
    instance.create_user("bob", PASSWORD).await;
    let first = instance.sign_in("alice", PASSWORD).await;
    let second = instance.sign_in("alice", PASSWORD).await;
    let third = instance.sign_in("alice", PASSWORD).await;
    let bob = instance.sign_in("bob", PASSWORD).await;
    let http = first.session.http();

    let listed: Value = http.get("auth/v4/sessions").await.unwrap();
    let sessions = listed["Sessions"].as_array().unwrap();
    assert_eq!(sessions.len(), 3);
    let current: Vec<&Value> = sessions.iter().filter(|s| s["Current"] == 1).collect();
    assert_eq!(current.len(), 1);
    assert_eq!(current[0]["Revocable"], 0);
    assert!(current[0]["CreateTime"].as_i64().unwrap() > 0);
    let other = sessions.iter().find(|s| s["Current"] == 0).unwrap()["UID"]
        .as_str()
        .unwrap()
        .to_owned();

    // Another user's session cannot be ended from here.
    let bob_sessions: Value = bob.session.http().get("auth/v4/sessions").await.unwrap();
    let bob_uid = bob_sessions["Sessions"][0]["UID"].as_str().unwrap();
    assert!(
        http.delete::<Value>(&format!("auth/v4/sessions/{bob_uid}"))
            .await
            .is_err()
    );

    let _: Value = http
        .delete(&format!("auth/v4/sessions/{other}"))
        .await
        .unwrap();
    let listed: Value = http.get("auth/v4/sessions").await.unwrap();
    assert_eq!(listed["Sessions"].as_array().unwrap().len(), 2);

    let _: Value = http.delete("auth/v4/sessions").await.unwrap();
    let listed: Value = http.get("auth/v4/sessions").await.unwrap();
    assert_eq!(listed["Sessions"].as_array().unwrap().len(), 1);

    for gone in [&second, &third] {
        let account =
            AccountClient::with_key_passphrases(&gone.session, gone.key_passphrases.clone());
        assert!(account.quota().await.is_err(), "ended sessions sign out");
    }
    let account =
        AccountClient::with_key_passphrases(&first.session, first.key_passphrases.clone());
    account.quota().await.expect("the asking session continues");
    let account = AccountClient::with_key_passphrases(&bob.session, bob.key_passphrases.clone());
    account.quota().await.expect("other users are untouched");
}
