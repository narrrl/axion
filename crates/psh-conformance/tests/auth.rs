//! Sign-in, key unlock, refresh, second factor and logout, through the
//! published `proton-sdk` over HTTP.

use std::time::Duration;

use proton_sdk::account::AccountClient;
use proton_sdk::error::ProtonError;
use proton_sdk::login::{self, LoginError, Step};
use proton_sdk::session::ProtonApiSession;
use psh_conformance::Instance;
use psh_server::config::Config;

const PASSWORD: &str = "correct horse battery staple";

/// Sign in a single-password account and unlock its keys.
async fn sign_in(instance: &Instance, username: &str) -> login::Unlocked {
    let step = login::begin(instance.client_config(), username, PASSWORD, None)
        .await
        .expect("begin sign-in");
    let Step::Unlock(pending) = step else {
        panic!("expected a single-password account to go straight to unlock");
    };
    pending.unlock().await.expect("unlock keys")
}

#[tokio::test]
async fn sdk_signs_in_and_unlocks_the_key_chain() {
    let instance = Instance::start().await;
    instance.create_user("alice", PASSWORD).await;

    let unlocked = sign_in(&instance, "alice").await;
    assert_eq!(unlocked.key_salts.len(), 1);
    assert_eq!(unlocked.key_passphrases.len(), 1);

    let account =
        AccountClient::with_key_passphrases(&unlocked.session, unlocked.key_passphrases.clone());
    let address = account.default_address().await.expect("default address");
    assert_eq!(address.email, "alice@conformance.test");
    let keys = account
        .address_private_keys(&address.id)
        .await
        .expect("address key opens through its token");
    assert_eq!(keys.len(), 1);

    let quota = account.quota().await.unwrap();
    assert_eq!(quota.max_space, 5 << 30);
    assert_eq!(quota.used_space, 0);

    let public = account.public_keys("alice@conformance.test").await;
    assert_eq!(public.len(), 1, "own address public key resolves");
}

#[tokio::test]
async fn username_is_case_insensitive_and_email_works() {
    let instance = Instance::start().await;
    instance.create_user("alice", PASSWORD).await;
    sign_in(&instance, "  ALICE ").await;
    sign_in(&instance, "alice@conformance.test").await;
}

#[tokio::test]
async fn wrong_password_and_unknown_user_are_rejected_alike() {
    let instance = Instance::start().await;
    instance.create_user("alice", PASSWORD).await;
    for (user, password) in [("alice", "wrong"), ("nobody", PASSWORD)] {
        let result = login::begin(instance.client_config(), user, password, None).await;
        match result {
            Err(LoginError::Rejected(api)) => assert_eq!(api.http_status, 422),
            Err(other) => panic!("{user}: expected Rejected, got {other}"),
            Ok(_) => panic!("{user}: sign-in should fail"),
        }
    }
}

#[tokio::test]
async fn repeated_wrong_passwords_are_throttled_with_429() {
    let instance = Instance::start().await;
    instance.create_user("alice", PASSWORD).await;
    let status = |result: Result<Step, LoginError>| match result {
        Err(LoginError::Rejected(api)) => api.http_status,
        Err(LoginError::Proton(ProtonError::Api(api))) => api.http_status,
        Err(other) => panic!("expected an API refusal, got {other}"),
        Ok(_) => panic!("sign-in should fail"),
    };
    let mut statuses = Vec::new();
    for _ in 0..11 {
        statuses.push(status(
            login::begin(instance.client_config(), "alice", "wrong", None).await,
        ));
    }
    assert_eq!(statuses[..10], [422; 10]);
    assert_eq!(statuses[10], 429, "the eleventh guess is not checked");

    // The right password waits too, so guessing stays as slow as the
    // throttle allows. Another account from the same address does not.
    assert_eq!(
        status(login::begin(instance.client_config(), "alice", PASSWORD, None).await),
        429
    );
    instance.create_user("bob", PASSWORD).await;
    sign_in(&instance, "bob").await;
}

#[tokio::test]
async fn expired_access_token_is_refreshed_transparently() {
    let mut config = Config::default();
    // Long enough that sign-in finishes before it expires even on a loaded
    // machine: a session refreshed mid-sign-in can no longer read key salts.
    config.auth.access_token_ttl = Duration::from_secs(3);
    let instance = Instance::start_with(config).await;
    instance.create_user("alice", PASSWORD).await;
    let unlocked = sign_in(&instance, "alice").await;
    let before = unlocked.session.current_tokens().await;

    tokio::time::sleep(Duration::from_millis(3100)).await;
    let account =
        AccountClient::with_key_passphrases(&unlocked.session, unlocked.key_passphrases.clone());
    account
        .quota()
        .await
        .expect("request succeeds after a refresh");

    let after = unlocked.session.current_tokens().await;
    assert_ne!(before.access_token, after.access_token);
    assert_ne!(before.refresh_token, after.refresh_token);

    // As on Proton, a refreshed session no longer reads key salts.
    let fresh = AccountClient::new(&unlocked.session, PASSWORD.as_bytes().to_vec());
    match fresh.key_salts().await {
        Err(ProtonError::Api(api)) => assert_eq!(api.http_status, 403),
        other => panic!("expected 403, got {other:?}"),
    }
}

#[tokio::test]
async fn resumed_session_keeps_working() {
    let instance = Instance::start().await;
    instance.create_user("alice", PASSWORD).await;
    let unlocked = sign_in(&instance, "alice").await;
    let params = unlocked.resume_parameters().await;
    drop(unlocked);

    let session = ProtonApiSession::resume(instance.client_config(), params).expect("resume");
    let account = AccountClient::new(&session, PASSWORD.as_bytes().to_vec());
    account.quota().await.expect("resumed session is valid");
}

#[tokio::test]
async fn totp_second_factor() {
    let instance = Instance::start().await;
    instance.create_user("alice", PASSWORD).await;
    let enrollment = instance
        .services
        .admin
        .enable_totp("alice", "conformance.test")
        .await
        .unwrap();

    let step = login::begin(instance.client_config(), "alice", PASSWORD, None)
        .await
        .unwrap();
    let Step::SecondFactor(pending) = step else {
        panic!("expected a second-factor step");
    };
    assert!(pending.session().second_factor_methods().totp);

    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let code = psh_domain::totp::code_at_step(
        &enrollment.secret,
        psh_domain::totp::step_of(psh_domain::time::UnixTime(now)),
    );
    let Step::Unlock(pending) = pending.second_factor(&code).await.expect("code accepted") else {
        panic!("expected unlock after the second factor");
    };
    pending.unlock().await.expect("keys unlock after 2FA");
}

#[tokio::test]
async fn wrong_totp_code_ends_the_attempt() {
    let instance = Instance::start().await;
    instance.create_user("alice", PASSWORD).await;
    instance
        .services
        .admin
        .enable_totp("alice", "conformance.test")
        .await
        .unwrap();
    let Step::SecondFactor(pending) =
        login::begin(instance.client_config(), "alice", PASSWORD, None)
            .await
            .unwrap()
    else {
        panic!("expected a second-factor step");
    };
    assert!(matches!(
        pending.second_factor("000000").await,
        Err(LoginError::WrongCode(_))
    ));
}

#[tokio::test]
async fn logout_ends_the_session() {
    let instance = Instance::start().await;
    instance.create_user("alice", PASSWORD).await;
    let unlocked = sign_in(&instance, "alice").await;
    unlocked.session.end().await.expect("logout");
    let account = AccountClient::new(&unlocked.session, PASSWORD.as_bytes().to_vec());
    assert!(account.quota().await.is_err());
}

#[tokio::test]
async fn disabled_account_is_signed_out() {
    let instance = Instance::start().await;
    instance.create_user("alice", PASSWORD).await;
    let unlocked = sign_in(&instance, "alice").await;
    instance
        .services
        .admin
        .set_disabled("alice", true)
        .await
        .unwrap();
    let account = AccountClient::new(&unlocked.session, PASSWORD.as_bytes().to_vec());
    assert!(account.quota().await.is_err());
    assert!(
        login::begin(instance.client_config(), "alice", PASSWORD, None)
            .await
            .is_err()
    );
}

/// `axion/v1/sessions/fork`: a browser that keeps its user signed in forks
/// a session per tab from one it holds back. The fork works with the SDK
/// like any session, and the parent's refresh token stays valid.
#[tokio::test]
async fn a_forked_session_works_and_the_parent_keeps_its_token() {
    let instance = Instance::start().await;
    instance.create_user("alice", PASSWORD).await;
    let unlocked = sign_in(&instance, "alice").await;
    let parent = unlocked.resume_parameters().await;

    let fork = |uid: String, refresh: String| {
        let url = format!("{}axion/v1/sessions/fork", instance.running.base_url());
        async move {
            reqwest::Client::new()
                .post(url)
                .header("x-pm-uid", uid)
                .header("x-pm-appversion", psh_conformance::APP_VERSION)
                .json(&serde_json::json!({ "RefreshToken": refresh }))
                .send()
                .await
                .unwrap()
        }
    };
    let mut forks = Vec::new();
    for _ in 0..2 {
        let response = fork(parent.session_id.to_string(), parent.refresh_token.clone()).await;
        assert_eq!(response.status(), 200);
        let body: serde_json::Value = response.json().await.unwrap();
        assert_ne!(body["UID"], parent.session_id.as_str());
        let mut params = parent.clone();
        params.session_id = proton_sdk::ids::SessionId::new(body["UID"].as_str().unwrap());
        params.access_token = body["AccessToken"].as_str().unwrap().to_owned();
        params.refresh_token = body["RefreshToken"].as_str().unwrap().to_owned();
        forks.push(params);
    }
    for params in forks {
        let session = ProtonApiSession::resume(instance.client_config(), params).expect("resume");
        let account =
            AccountClient::with_key_passphrases(&session, unlocked.key_passphrases.clone());
        account.quota().await.expect("a fork is a working session");
        session.end().await.expect("a fork signs out alone");
    }
    let account =
        AccountClient::with_key_passphrases(&unlocked.session, unlocked.key_passphrases.clone());
    account.quota().await.expect("the parent still works");

    let wrong = fork(parent.session_id.to_string(), "not-the-token".into()).await;
    assert_eq!(wrong.status(), 422);
}
