//! Changing the password: `PUT core/v4/users/password` proves the current
//! one again, then `PUT core/v4/keys/private` stores the user keys re-locked
//! under the new one with its SRP verifier. The SDK has no call for either,
//! so the test drives them over the SDK's HTTP client the way Proton's web
//! client does, and checks the result through SDK sign-in and key unlock.

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use proton_sdk::account::AccountClient;
use proton_sdk::crypto;
use proton_sdk::login::{self, Step};
use std::time::Duration;

use proton_sdk::error::ProtonError;
use psh_conformance::Instance;
use psh_server::config::Config;
use serde_json::{Value, json};

const OLD: &str = "correct horse battery staple";
const NEW: &str = "a different and longer passphrase";

#[tokio::test]
async fn password_change_relocks_the_keys_and_ends_other_sessions() {
    let instance = Instance::start().await;
    instance.create_user("alice", OLD).await;
    let other = instance.sign_in("alice", OLD).await;
    let unlocked = instance.sign_in("alice", OLD).await;
    let http = unlocked.session.http();

    // Prove the password again, as an app does before the change.
    let info: Value = http
        .post("auth/v4/info", &json!({"Username": "alice"}))
        .await
        .unwrap();
    let decode = |field: &str| BASE64.decode(info[field].as_str().unwrap()).unwrap();
    let wrong = crypto::generate_proofs(
        4,
        b"not the password",
        &decode("Salt"),
        info["Modulus"].as_str().unwrap(),
        &decode("ServerEphemeral"),
        2048,
    )
    .unwrap();
    let refused = http
        .put::<_, Value>(
            "core/v4/users/password",
            &json!({
                "ClientEphemeral": BASE64.encode(&wrong.client_ephemeral),
                "ClientProof": BASE64.encode(&wrong.client_proof),
                "SRPSession": info["SRPSession"],
            }),
        )
        .await;
    assert!(refused.is_err(), "a wrong password does not unlock");

    // The refused proof used up the handshake; open another.
    let info: Value = http
        .post("auth/v4/info", &json!({"Username": "alice"}))
        .await
        .unwrap();
    let decode = |field: &str| BASE64.decode(info[field].as_str().unwrap()).unwrap();
    let proofs_again = crypto::generate_proofs(
        4,
        OLD.as_bytes(),
        &decode("Salt"),
        info["Modulus"].as_str().unwrap(),
        &decode("ServerEphemeral"),
        2048,
    )
    .unwrap();
    let unlock: Value = http
        .put(
            "core/v4/users/password",
            &json!({
                "ClientEphemeral": BASE64.encode(&proofs_again.client_ephemeral),
                "ClientProof": BASE64.encode(&proofs_again.client_proof),
                "SRPSession": info["SRPSession"],
            }),
        )
        .await
        .unwrap();
    assert_eq!(
        BASE64
            .decode(unlock["ServerProof"].as_str().unwrap())
            .unwrap(),
        proofs_again.expected_server_proof
    );
    assert!(
        unlock["Scopes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|scope| scope == "password")
    );

    // Re-lock every user key under the new password's passphrase.
    let user: Value = http.get("core/v4/users").await.unwrap();
    let key_salt = psh_domain::ids::random_bytes(16);
    let passphrase = crypto::derive_key_passphrase(NEW.as_bytes(), &key_salt).unwrap();
    let keys: Vec<Value> = user["User"]["Keys"]
        .as_array()
        .unwrap()
        .iter()
        .map(|key| {
            let id = key["ID"].as_str().unwrap();
            let old = unlocked.key_passphrases.get(id).unwrap();
            let armored = key["PrivateKey"].as_str().unwrap();
            json!({
                "ID": id,
                "PrivateKey": psh_provision::relock_key(armored, old, &passphrase).unwrap(),
            })
        })
        .collect();
    let modulus: Value = http.get("auth/v4/modulus").await.unwrap();
    let verifier =
        crypto::generate_verifier(NEW.as_bytes(), modulus["Modulus"].as_str().unwrap(), 2048)
            .unwrap();
    let _: Value = http
        .put(
            "core/v4/keys/private",
            &json!({
                "KeySalt": BASE64.encode(&key_salt),
                "UserKeys": keys,
                "Auth": {
                    "Version": 4,
                    "ModulusID": modulus["ModulusID"],
                    "Salt": verifier.salt,
                    "Verifier": verifier.verifier,
                },
            }),
        )
        .await
        .unwrap();

    // The session that changed it keeps going; the other one ended.
    let account =
        AccountClient::with_key_passphrases(&unlocked.session, unlocked.key_passphrases.clone());
    account.quota().await.expect("changing session continues");
    let stale = AccountClient::with_key_passphrases(&other.session, other.key_passphrases.clone());
    assert!(stale.quota().await.is_err(), "other sessions end");

    // The old password no longer signs in; the new one unlocks the whole
    // key chain, address keys included through their tokens.
    assert!(
        login::begin(instance.client_config(), "alice", OLD, None)
            .await
            .is_err()
    );
    let step = login::begin(instance.client_config(), "alice", NEW, None)
        .await
        .unwrap();
    let Step::Unlock(pending) = step else {
        panic!("expected the unlock step");
    };
    let fresh = pending
        .unlock()
        .await
        .expect("new password unlocks the keys");
    let account = AccountClient::with_key_passphrases(&fresh.session, fresh.key_passphrases);
    let address = account.default_address().await.unwrap();
    assert_eq!(
        account
            .address_private_keys(&address.id)
            .await
            .unwrap()
            .len(),
        1
    );
}

#[tokio::test]
async fn key_change_without_the_password_scope_is_refused() {
    let mut config = Config::default();
    config.auth.access_token_ttl = Duration::from_secs(3);
    let instance = Instance::start_with(config).await;
    instance.create_user("bob", OLD).await;
    let unlocked = instance.sign_in("bob", OLD).await;
    let http = unlocked.session.http();
    let user: Value = http.get("core/v4/users").await.unwrap();
    let modulus: Value = http.get("auth/v4/modulus").await.unwrap();
    let verifier =
        crypto::generate_verifier(NEW.as_bytes(), modulus["Modulus"].as_str().unwrap(), 2048)
            .unwrap();
    let body = |keys: Value| {
        json!({
            "KeySalt": BASE64.encode([0u8; 16]),
            "UserKeys": keys,
            "Auth": {
                "Version": 4, "ModulusID": modulus["ModulusID"],
                "Salt": verifier.salt, "Verifier": verifier.verifier,
            },
        })
    };
    // Leaving a key out is refused and changes nothing.
    match http
        .put::<_, Value>("core/v4/keys/private", &body(json!([])))
        .await
    {
        Err(ProtonError::Api(api)) => assert_eq!(api.http_status, 400),
        other => panic!("expected 400, got {other:?}"),
    }

    // A refreshed session no longer holds the password scope.
    tokio::time::sleep(Duration::from_millis(3100)).await;
    let keys = json!([{
        "ID": user["User"]["Keys"][0]["ID"],
        "PrivateKey": user["User"]["Keys"][0]["PrivateKey"],
    }]);
    match http
        .put::<_, Value>("core/v4/keys/private", &body(keys))
        .await
    {
        Err(ProtonError::Api(api)) => assert_eq!(api.http_status, 403),
        other => panic!("expected 403, got {other:?}"),
    }
    instance.sign_in("bob", OLD).await;
}
