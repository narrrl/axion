//! Axion's own `axion/v1` endpoints, driven through the SDK's authenticated
//! HTTP client and through axion-client, the way an app calls them.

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
    let capabilities: Value = session.http().get("axion/v1/capabilities").await.unwrap();
    assert_eq!(capabilities["Server"], "axion");
    assert_eq!(capabilities["Product"], "Axion");
    let axion = capabilities["Axion"].as_array().unwrap();
    assert!(axion.iter().any(|f| f == "search-indexes"));
    let proton = capabilities["Proton"].as_array().unwrap();
    assert!(proton.iter().any(|f| f == "drive.sharing"));
    assert!(!proton.iter().any(|f| f == "search-indexes"));
    // The flat list older apps read keeps its `x.` names.
    let features = capabilities["Features"].as_array().unwrap();
    assert!(features.iter().any(|f| f == "x.search-indexes"));
}

/// The old `x/v1` prefix answers the same endpoints for one release, marked
/// deprecated and pointing at `axion/v1`.
#[tokio::test]
async fn the_x_v1_prefix_still_answers_but_is_deprecated() {
    let instance = Instance::start().await;
    let client = reqwest::Client::new();
    let base = instance.running.base_url();
    for path in ["x/v1/instance", "axion/v1/instance"] {
        let response = client.get(format!("{base}{path}")).send().await.unwrap();
        assert_eq!(response.status(), 200, "{path}");
        let deprecated = response.headers().get("deprecation").is_some();
        assert_eq!(deprecated, path.starts_with("x/"), "{path}");
        if deprecated {
            assert_eq!(
                response.headers()["link"],
                "</axion/v1/instance>; rel=\"successor-version\""
            );
        }
    }
}

/// Before sign-in, axion-client learns who the server is from
/// `axion/v1/server`, without an app version or a session.
#[tokio::test]
async fn axion_client_identifies_the_server_before_sign_in() {
    let instance = Instance::start().await;
    let server = axion_client::Server::parse(&instance.running.base_url())
        .unwrap()
        .expect("not Proton");
    let identity = axion_client::ServerIdentity::probe(&server, &instance.client_config())
        .await
        .unwrap();
    assert_eq!(identity.name(), "Axion");
    assert_eq!(identity.version(), env!("CARGO_PKG_VERSION"));
    assert!(
        identity.modulus_key().is_none(),
        "Proton's modulus by default"
    );
    assert_eq!(
        format!("{}/", identity.public_link_base()),
        instance.running.base_url()
    );

    let raw: Value = reqwest::get(format!("{}axion/v1/server", instance.running.base_url()))
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(raw["Product"], "Axion");
    assert_eq!(raw["Api"], "proton-drive");
}

#[tokio::test]
async fn devices_sync_an_encrypted_search_index() {
    let instance = Instance::start().await;
    instance.create_user("alice", PASSWORD).await;
    instance.create_user("bob", PASSWORD).await;
    let laptop = instance.sign_in("alice", PASSWORD).await.session;
    let phone = instance.sign_in("alice", PASSWORD).await.session;
    let bob = instance.sign_in("bob", PASSWORD).await.session;
    let path = "axion/v1/search-indexes/drive-names-v1";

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
    let listed: Value = phone.http().get("axion/v1/search-indexes").await.unwrap();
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
    let bobs: Value = bob.http().get("axion/v1/search-indexes").await.unwrap();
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
            "axion/v1/search-indexes/not%20plain",
            &json!({"Revision": 0, "Data": BASE64.encode(b"x")}),
        )
        .await;
    assert_eq!(api_code(&bad_name), Some(ResponseCode::InvalidValue));
    let not_base64: Result<Value, _> = session
        .http()
        .put(
            "axion/v1/search-indexes/names",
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
    let route = "axion/v1/account/profile";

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

/// An open `axion/v1/events/stream` response, read frame by frame. The SDK's
/// HTTP client buffers whole bodies, so the test speaks HTTP/1.1 itself,
/// with the headers the SDK sends.
struct EventStream {
    reader: tokio::io::BufReader<tokio::net::TcpStream>,
}

impl EventStream {
    /// Open the stream; the status code, and the stream when it is 200.
    async fn open(
        instance: &Instance,
        session: &proton_sdk::session::ProtonApiSession,
        volumes: &str,
    ) -> (u16, Self) {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
        let uid = session.resume_parameters().await.session_id.0;
        let token = session.current_tokens().await.access_token;
        let mut socket = tokio::net::TcpStream::connect(instance.running.addr)
            .await
            .unwrap();
        let request = format!(
            "GET /axion/v1/events/stream?Volumes={volumes} HTTP/1.1\r\n\
             Host: {}\r\nAccept: text/event-stream\r\n\
             x-pm-appversion: {}\r\nx-pm-uid: {uid}\r\n\
             Authorization: Bearer {token}\r\n\r\n",
            instance.running.addr,
            psh_conformance::APP_VERSION,
        );
        socket.write_all(request.as_bytes()).await.unwrap();
        let mut reader = tokio::io::BufReader::new(socket);
        let mut status = String::new();
        reader.read_line(&mut status).await.unwrap();
        let code = status.split(' ').nth(1).unwrap().parse().unwrap();
        // Skip the response headers.
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).await.unwrap();
            if line == "\r\n" {
                break;
            }
        }
        (code, Self { reader })
    }

    /// The next `event: volume` frame's data, skipping keep-alives and
    /// chunk sizes.
    async fn next(&mut self) -> Value {
        use tokio::io::AsyncBufReadExt;
        let read = async {
            let mut volume = false;
            loop {
                let mut line = String::new();
                assert!(
                    self.reader.read_line(&mut line).await.unwrap() > 0,
                    "stream ended"
                );
                let line = line.trim_end();
                if line == "event: volume" {
                    volume = true;
                } else if let Some(data) = line.strip_prefix("data: ")
                    && volume
                {
                    return serde_json::from_str(data).unwrap();
                }
            }
        };
        tokio::time::timeout(std::time::Duration::from_secs(10), read)
            .await
            .expect("a frame within 10 s")
    }
}

#[tokio::test]
async fn the_event_stream_announces_new_events() {
    let instance = Instance::start().await;
    instance.create_user("alice", PASSWORD).await;
    instance.create_user("bob", PASSWORD).await;
    let alice = instance.sign_in("alice", PASSWORD).await;
    let drive = proton_drive_rs::ProtonDriveClient::with_key_passphrases(
        &alice.session,
        alice.key_passphrases.clone(),
    );
    let root = drive.get_my_files_folder().await.unwrap();
    let volume = root.uid.volume_id.as_str().to_owned();

    let (status, mut stream) = EventStream::open(&instance, &alice.session, &volume).await;
    assert_eq!(status, 200);
    let opened = stream.next().await;
    assert_eq!(opened["VolumeID"], volume.as_str());

    // A write by another device of the same account shows up on the stream,
    // naming the ID `events/latest` now returns.
    drive.create_folder(&root.uid, "new", None).await.unwrap();
    let changed = stream.next().await;
    assert_ne!(changed["EventID"], opened["EventID"]);
    let latest: Value = alice
        .session
        .http()
        .get(&format!("drive/volumes/{volume}/events/latest"))
        .await
        .unwrap();
    assert_eq!(changed["EventID"], latest["EventID"]);

    // Another user cannot watch the volume.
    let bob = instance.sign_in("bob", PASSWORD).await.session;
    let (status, _) = EventStream::open(&instance, &bob, &volume).await;
    assert_ne!(status, 200);

    let features: Value = alice
        .session
        .http()
        .get("axion/v1/capabilities")
        .await
        .unwrap();
    assert!(
        features["Axion"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f == "events-stream")
    );
}

#[tokio::test]
async fn axion_client_follows_the_event_stream() {
    let instance = Instance::start().await;
    instance.create_user("alice", PASSWORD).await;
    let alice = instance.sign_in("alice", PASSWORD).await;
    let drive = proton_drive_rs::ProtonDriveClient::with_key_passphrases(
        &alice.session,
        alice.key_passphrases.clone(),
    );
    let root = drive.get_my_files_folder().await.unwrap();
    let volume = root.uid.volume_id.as_str().to_owned();

    let server = axion_client::AxionSession::connect(alice.session.http())
        .await
        .unwrap()
        .expect("an Axion server");
    assert!(server.supports(axion_client::features::EVENTS_STREAM));
    let mut notices = server.event_stream(vec![volume.clone()]);
    let opened = next_notice(&mut notices).await;
    assert_eq!(opened.volume_id, volume);

    drive
        .create_folder(&root.uid, "pushed", None)
        .await
        .unwrap();
    let changed = next_notice(&mut notices).await;
    assert_ne!(changed.event_id, opened.event_id);

    // Search indexes through the same client.
    let info = server
        .put_search_index("names-v1", 0, b"opaque")
        .await
        .unwrap();
    assert_eq!(info.revision, 1);
    let (_, data) = server.search_index("names-v1").await.unwrap().unwrap();
    assert_eq!(data, b"opaque");
    server
        .delete_search_index("names-v1", Some(1))
        .await
        .unwrap();
    assert!(server.search_index("names-v1").await.unwrap().is_none());
}

async fn next_notice(notices: &mut axion_client::EventStream) -> axion_client::VolumeEventNotice {
    use futures_util::StreamExt;
    tokio::time::timeout(std::time::Duration::from_secs(10), notices.next())
        .await
        .expect("a notice within 10 s")
        .expect("stream open")
        .expect("no error")
}
