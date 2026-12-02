//! `x/v1` extensions, driven through the SDK's authenticated HTTP client the
//! way an app would call them after probing `x/v1/capabilities`.

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use proton_drive_rs::proton_sdk::api::ResponseCode;
use proton_drive_rs::proton_sdk::error::ProtonError;
use psh_conformance::Instance;
use serde_json::{Value, json};

const PASSWORD: &str = "correct horse battery staple";

fn api_code<T>(result: &Result<T, ProtonError>) -> Option<ResponseCode> {
    match result {
        Err(ProtonError::Api(error)) => Some(error.code),
        _ => None,
    }
}

#[tokio::test]
async fn capabilities_name_the_search_index_extension() {
    let instance = Instance::start().await;
    instance.create_user("alice", PASSWORD).await;
    let session = instance.sign_in("alice", PASSWORD).await.session;
    let capabilities: Value = session.http().get("x/v1/capabilities").await.unwrap();
    let features = capabilities["Features"].as_array().unwrap();
    assert!(features.iter().any(|f| f == "x.search-indexes"));
}

#[tokio::test]
async fn devices_sync_an_encrypted_search_index() {
    let instance = Instance::start().await;
    instance.create_user("alice", PASSWORD).await;
    instance.create_user("bob", PASSWORD).await;
    let laptop = instance.sign_in("alice", PASSWORD).await.session;
    let phone = instance.sign_in("alice", PASSWORD).await.session;
    let bob = instance.sign_in("bob", PASSWORD).await.session;
    let path = "x/v1/search-indexes/drive-names-v1";

    // The laptop creates the index; the content is opaque to the server.
    let first = b"ciphertext of the first index".to_vec();
    let created: Value = laptop
        .http()
        .put(path, &json!({"Revision": 0, "Data": BASE64.encode(&first)}))
        .await
        .unwrap();
    assert_eq!(created["Index"]["Revision"], 1);
    assert_eq!(created["Index"]["Size"], first.len());

    // The phone lists and fetches it.
    let listed: Value = phone.http().get("x/v1/search-indexes").await.unwrap();
    assert_eq!(listed["Indexes"][0]["Name"], "drive-names-v1");
    assert!(listed["MaxSize"].as_u64().unwrap() > 0);
    let fetched: Value = phone.http().get(path).await.unwrap();
    assert_eq!(
        BASE64.decode(fetched["Data"].as_str().unwrap()).unwrap(),
        first
    );

    // Both write from revision 1: the phone wins, the laptop must re-read.
    let phone_write: Value = phone
        .http()
        .put(
            path,
            &json!({"Revision": 1, "Data": BASE64.encode(b"phone")}),
        )
        .await
        .unwrap();
    assert_eq!(phone_write["Index"]["Revision"], 2);
    let stale: Result<Value, _> = laptop
        .http()
        .put(
            path,
            &json!({"Revision": 1, "Data": BASE64.encode(b"laptop")}),
        )
        .await;
    assert_eq!(api_code(&stale), Some(ResponseCode::InvalidRequirements));

    // Another user sees none of it.
    let bobs: Value = bob.http().get("x/v1/search-indexes").await.unwrap();
    assert!(bobs["Indexes"].as_array().unwrap().is_empty());
    let probe: Result<Value, _> = bob.http().get(path).await;
    assert_eq!(api_code(&probe), Some(ResponseCode::DoesNotExist));

    // A delete with an old revision is refused; with the current one it goes.
    let refused: Result<Value, _> = laptop.http().delete(&format!("{path}?Revision=1")).await;
    assert_eq!(api_code(&refused), Some(ResponseCode::InvalidRequirements));
    let _: Value = laptop
        .http()
        .delete(&format!("{path}?Revision=2"))
        .await
        .unwrap();
    let gone: Result<Value, _> = phone.http().get(path).await;
    assert_eq!(api_code(&gone), Some(ResponseCode::DoesNotExist));
}

#[tokio::test]
async fn search_index_names_and_content_are_checked() {
    let instance = Instance::start().await;
    instance.create_user("alice", PASSWORD).await;
    let session = instance.sign_in("alice", PASSWORD).await.session;
    let bad_name: Result<Value, _> = session
        .http()
        .put(
            "x/v1/search-indexes/not%20plain",
            &json!({"Revision": 0, "Data": BASE64.encode(b"x")}),
        )
        .await;
    assert_eq!(api_code(&bad_name), Some(ResponseCode::InvalidValue));
    let not_base64: Result<Value, _> = session
        .http()
        .put(
            "x/v1/search-indexes/names",
            &json!({"Revision": 0, "Data": "***"}),
        )
        .await;
    assert_eq!(api_code(&not_base64), Some(ResponseCode::InvalidValue));
}

#[tokio::test]
async fn authenticated_profile_edit_is_visible_through_core_and_scoped_to_the_session() {
    let instance = Instance::start().await;
    instance.create_user("alice", PASSWORD).await;
    instance.create_user("bob", PASSWORD).await;
    let alice = instance.sign_in("alice", PASSWORD).await.session;
    let bob = instance.sign_in("bob", PASSWORD).await.session;
    let route = "x/v1/account/profile";

    let changed: Value = alice
        .http()
        .put(
            route,
            &json!({"DisplayName": "  Alice Example  ", "UserID": "bob"}),
        )
        .await
        .unwrap();
    assert_eq!(changed["DisplayName"], "Alice Example");

    let invalid: Result<Value, _> = alice
        .http()
        .put(route, &json!({"DisplayName": "a\nb"}))
        .await;
    assert_eq!(api_code(&invalid), Some(ResponseCode::InvalidValue));

    let user: Value = alice.http().get("core/v4/users").await.unwrap();
    let other: Value = bob.http().get("core/v4/users").await.unwrap();
    assert_eq!(user["User"]["DisplayName"], "Alice Example");
    assert_ne!(other["User"]["DisplayName"], "Alice Example");
}
