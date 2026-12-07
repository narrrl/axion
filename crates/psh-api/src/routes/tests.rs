//! Router tests over an in-memory database: wire shapes, envelopes, headers.
//! End-to-end behaviour with the real SDK is in `psh-conformance`.

use std::sync::Arc;

use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use psh_domain::ports::AccountStore;
use psh_domain::services::account::AccountService;
use psh_domain::services::auth::{AuthConfig, AuthService};
use psh_domain::services::devices::DeviceService;
use psh_domain::services::drive::DriveService;
use psh_domain::services::files::FileService;
use psh_domain::services::photos::PhotoService;
use psh_domain::services::public_links::{PublicLinkConfig, PublicLinkService};
use psh_domain::services::search_indexes::SearchIndexService;
use psh_domain::services::sharing::SharingService;
use psh_domain::services::trash::TrashService;
use psh_domain::storage_token::StorageTokens;
use psh_domain::testing::{client_proofs, test_account};
use psh_domain::time::SystemClock;
use serde_json::{Value, json};
use tower::ServiceExt;

use crate::{AppState, ServerInfo, router};

const APP: &str = "external-drive-tests@1.0.0";

async fn app() -> axum::Router {
    let store = Arc::new(
        psh_store::SqlStore::open_url("sqlite::memory:")
            .await
            .unwrap(),
    );
    store
        .create_account(&test_account("alice", b"pw"))
        .await
        .unwrap();
    let auth = AuthService::new(
        store.clone(),
        Arc::new(SystemClock),
        AuthConfig::with_decoy_key([1; 32]),
    );
    let drive = DriveService::new(
        store.clone(),
        store.clone(),
        store.clone(),
        Arc::new(SystemClock),
    );
    let files = FileService::new(
        store.clone(),
        store.clone(),
        store.clone(),
        store.clone(),
        Arc::new(psh_blobs::MemoryBlobs::new()),
        StorageTokens::new([2; 32]),
        Arc::new(SystemClock),
    );
    router(AppState {
        auth,
        public_links: PublicLinkService::new(
            store.clone(),
            store.clone(),
            store.clone(),
            drive.clone(),
            files.clone(),
            Arc::new(SystemClock),
            PublicLinkConfig::default(),
        ),
        drive,
        sharing: SharingService::new(
            store.clone(),
            store.clone(),
            store.clone(),
            store.clone(),
            Arc::new(SystemClock),
        ),
        files,
        trash: TrashService::new(
            store.clone(),
            store.clone(),
            store.clone(),
            Arc::new(SystemClock),
        ),
        photos: PhotoService::new(
            store.clone(),
            store.clone(),
            store.clone(),
            store.clone(),
            Arc::new(SystemClock),
        ),
        devices: DeviceService::new(
            store.clone(),
            store.clone(),
            store.clone(),
            Arc::new(SystemClock),
        ),
        search_indexes: SearchIndexService::new(
            store.clone(),
            Arc::new(psh_blobs::MemoryBlobs::new()),
            Arc::new(SystemClock),
        ),
        settings: psh_domain::services::settings::SettingsService::new(
            store.clone(),
            psh_domain::services::settings::SettingDefaults {
                name: "Axion".into(),
                default_quota: 1 << 30,
                trash_retention: None,
            },
        ),
        signup: psh_domain::services::signup::SignupService::new(
            store.clone(),
            Arc::new(SystemClock),
            psh_srp::Moduli::default(),
            "example.test",
            psh_domain::throttle::Throttle::new(
                psh_domain::throttle::ThrottleConfig::default(),
                Arc::new(SystemClock),
            ),
        ),
        mail: psh_domain::services::mail::MailService::new(
            store.clone(),
            store.clone(),
            Arc::new(psh_blobs::MemoryBlobs::new()),
            Arc::new(psh_mail::PgpSealer),
            Arc::new(SystemClock),
        ),
        accounts: AccountService::new(store),
        public_url: None,
        info: ServerInfo::default(),
        health: None,
        metrics: crate::metrics::Metrics::default(),
        faults: crate::faults::Faults::default(),
        proxies: Default::default(),
        push: Default::default(),
    })
}

struct Call {
    method: &'static str,
    path: String,
    body: Option<Value>,
    headers: Vec<(&'static str, String)>,
}

impl Call {
    fn new(method: &'static str, path: &str) -> Self {
        Self {
            method,
            path: path.into(),
            body: None,
            headers: vec![("x-pm-appversion", APP.into())],
        }
    }
    fn json(mut self, body: Value) -> Self {
        self.body = Some(body);
        self
    }
    fn session(mut self, uid: &str, token: &str) -> Self {
        self.headers.push(("x-pm-uid", uid.into()));
        self.headers
            .push(("authorization", format!("Bearer {token}")));
        self
    }
    fn without_app_version(mut self) -> Self {
        self.headers.retain(|(name, _)| *name != "x-pm-appversion");
        self
    }
    async fn send(self, app: &axum::Router) -> (StatusCode, axum::http::HeaderMap, Value) {
        let mut request = Request::builder().method(self.method).uri(&self.path);
        for (name, value) in &self.headers {
            request = request.header(*name, value);
        }
        let body = match &self.body {
            Some(json) => {
                request = request.header("content-type", "application/json");
                Body::from(json.to_string())
            }
            None => Body::empty(),
        };
        let response = app
            .clone()
            .oneshot(request.body(body).unwrap())
            .await
            .unwrap();
        let status = response.status();
        let headers = response.headers().clone();
        let bytes = to_bytes(response.into_body(), 1 << 20).await.unwrap();
        let value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        (status, headers, value)
    }
}

/// Sign in over HTTP; returns `(uid, access, refresh, auth response)`.
async fn sign_in(app: &axum::Router, password: &[u8]) -> (StatusCode, Value) {
    let (_, _, info) = Call::new("POST", "/auth/v4/info")
        .json(json!({"Username": "alice"}))
        .send(app)
        .await;
    let salt = BASE64.decode(info["Salt"].as_str().unwrap()).unwrap();
    let b = BASE64
        .decode(info["ServerEphemeral"].as_str().unwrap())
        .unwrap();
    let (a, m1) = client_proofs(password, &salt, &b);
    let (status, _, body) = Call::new("POST", "/auth/v4")
        .json(json!({
            "Username": "alice",
            "ClientEphemeral": BASE64.encode(a),
            "ClientProof": BASE64.encode(m1),
            "SRPSession": info["SRPSession"],
        }))
        .send(app)
        .await;
    (status, body)
}

#[tokio::test]
async fn info_has_proton_shape() {
    let app = app().await;
    let (status, _, body) = Call::new("POST", "/auth/v4/info")
        .json(json!({"Username": "alice"}))
        .send(&app)
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["Code"], 1000);
    assert_eq!(body["Version"], 4);
    assert!(
        body["Modulus"]
            .as_str()
            .unwrap()
            .starts_with("-----BEGIN PGP SIGNED MESSAGE-----")
    );
    for field in ["ServerEphemeral", "Salt", "SRPSession"] {
        assert!(body[field].is_string(), "{field}");
    }
}

#[tokio::test]
async fn sign_in_then_read_account_then_logout() {
    let app = app().await;
    let (status, login) = sign_in(&app, b"pw").await;
    assert_eq!(status, StatusCode::OK, "{login}");
    assert_eq!(login["TokenType"], "Bearer");
    assert_eq!(login["PasswordMode"], 1);
    assert_eq!(login["2FA"]["Enabled"], 0);
    let uid = login["UID"].as_str().unwrap();
    let token = login["AccessToken"].as_str().unwrap();

    let (status, headers, user) = Call::new("GET", "/core/v4/users")
        .session(uid, token)
        .send(&app)
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(user["User"]["Name"], "alice");
    assert_eq!(user["User"]["Keys"][0]["Primary"], 1);
    assert!(headers.contains_key("x-request-id"));

    let (_, _, salts) = Call::new("GET", "/core/v4/keys/salts")
        .session(uid, token)
        .send(&app)
        .await;
    assert_eq!(salts["KeySalts"][0]["KeySalt"], BASE64.encode([1u8; 16]));

    let (_, _, addresses) = Call::new("GET", "/core/v4/addresses")
        .session(uid, token)
        .send(&app)
        .await;
    assert_eq!(addresses["Addresses"][0]["Email"], "alice@example.test");
    assert_eq!(addresses["Addresses"][0]["Keys"][0]["Token"], "token");

    let (_, _, keys) = Call::new(
        "GET",
        "/core/v4/keys/all?InternalOnly=1&Email=Alice%40example.test",
    )
    .session(uid, token)
    .send(&app)
    .await;
    assert_eq!(keys["Address"]["Keys"][0]["Flags"], 3);

    let (status, _, _) = Call::new("DELETE", "/auth/v4")
        .session(uid, token)
        .send(&app)
        .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _, body) = Call::new("GET", "/core/v4/users")
        .session(uid, token)
        .send(&app)
        .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(body["Code"], 401);
}

#[tokio::test]
async fn wrong_password_is_8002() {
    let app = app().await;
    let (status, body) = sign_in(&app, b"nope").await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(body["Code"], 8002);
}

#[tokio::test]
async fn refresh_rotates_tokens_and_drops_locked_scope() {
    let app = app().await;
    let (_, login) = sign_in(&app, b"pw").await;
    let uid = login["UID"].as_str().unwrap();
    let mut call = Call::new("POST", "/auth/v4/refresh").json(json!({
        "ResponseType": "token",
        "GrantType": "refresh_token",
        "RefreshToken": login["RefreshToken"],
        "RedirectURI": "https://proton.me",
    }));
    call.headers.push(("x-pm-uid", uid.into()));
    let (status, _, refreshed) = call.send(&app).await;
    assert_eq!(status, StatusCode::OK, "{refreshed}");
    assert_ne!(refreshed["AccessToken"], login["AccessToken"]);

    let (status, _, body) = Call::new("GET", "/core/v4/keys/salts")
        .session(uid, refreshed["AccessToken"].as_str().unwrap())
        .send(&app)
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(body["Code"], 9101);
}

#[tokio::test]
async fn missing_app_version_is_5002() {
    let (status, _, body) = Call::new("POST", "/auth/v4/info")
        .without_app_version()
        .json(json!({"Username": "alice"}))
        .send(&app().await)
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["Code"], 5002);
}

#[tokio::test]
async fn bad_json_is_an_envelope() {
    let (status, _, body) = Call::new("POST", "/auth/v4/info")
        .json(json!({"Nope": 1}))
        .send(&app().await)
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["Code"], 2001);
}

#[tokio::test]
async fn unknown_endpoints_and_methods_are_envelopes() {
    let app = app().await;
    let (status, _, body) = Call::new("GET", "/drive/photos/volumes").send(&app).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["Code"], 404);
    let (status, _, body) = Call::new("PUT", "/core/v4/users").send(&app).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["Code"], 404);
}

#[tokio::test]
async fn unknown_paths_miss_without_an_app_version() {
    let app = app().await;
    let (status, _, body) = Call::new("GET", "/.env")
        .without_app_version()
        .send(&app)
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["Code"], 404);
    // A real route still demands the header.
    let (status, _, _) = Call::new("GET", "/core/v4/users")
        .without_app_version()
        .send(&app)
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn health_and_capabilities() {
    let app = app().await;
    let (status, _, body) = Call::new("GET", "/healthz")
        .without_app_version()
        .send(&app)
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["Status"], "ok");
    let (_, _, caps) = Call::new("GET", "/x/v1/capabilities").send(&app).await;
    assert_eq!(caps["Server"], "proton-drive-selfhosted");
    assert!(
        caps["Features"]
            .as_array()
            .unwrap()
            .contains(&json!("auth"))
    );
}

// ---- Drive wire shapes ----------------------------------------------------

const ARMORED: &str = "-----BEGIN PGP MESSAGE-----\n\nplaceholder\n-----END PGP MESSAGE-----";

struct Signed {
    app: axum::Router,
    uid: String,
    token: String,
}

impl Signed {
    async fn new() -> Self {
        let app = app().await;
        let (_, login) = sign_in(&app, b"pw").await;
        Self {
            uid: login["UID"].as_str().unwrap().into(),
            token: login["AccessToken"].as_str().unwrap().into(),
            app,
        }
    }

    async fn call(
        &self,
        method: &'static str,
        path: &str,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let mut call = Call::new(method, path).session(&self.uid, &self.token);
        if let Some(body) = body {
            call = call.json(body);
        }
        let (status, _, value) = call.send(&self.app).await;
        (status, value)
    }

    /// Create the volume as the SDK does; returns `(volume, root)`.
    async fn volume(&self) -> (String, String) {
        let (_, addresses) = self.call("GET", "/core/v4/addresses", None).await;
        let (status, created) = self
            .call(
                "POST",
                "/drive/volumes",
                Some(json!({
                    "AddressID": addresses["Addresses"][0]["ID"],
                    "ShareKey": ARMORED, "SharePassphrase": ARMORED,
                    "SharePassphraseSignature": ARMORED, "FolderName": ARMORED,
                    "FolderKey": ARMORED, "FolderPassphrase": ARMORED,
                    "FolderPassphraseSignature": ARMORED, "FolderHashKey": ARMORED,
                })),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{created}");
        let volume = &created["Volume"];
        (
            volume["VolumeID"].as_str().unwrap().into(),
            volume["Share"]["LinkID"].as_str().unwrap().into(),
        )
    }

    async fn folder(&self, volume: &str, parent: &str, hash: char) -> (StatusCode, Value) {
        self.call(
            "POST",
            &format!("/drive/v2/volumes/{volume}/folders"),
            Some(json!({
                "ParentLinkID": parent, "Name": ARMORED, "Hash": hash.to_string().repeat(64),
                "NodeKey": ARMORED, "NodePassphrase": ARMORED,
                "NodePassphraseSignature": ARMORED, "NodeHashKey": ARMORED,
                "SignatureEmail": "alice@example.test",
            })),
        )
        .await
    }
}

#[tokio::test]
async fn my_files_is_missing_until_the_volume_exists() {
    let s = Signed::new().await;
    let (status, body) = s.call("GET", "/drive/v2/shares/my-files", None).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(body["Code"], 2501);

    let (volume, root) = s.volume().await;
    let (status, body) = s.call("GET", "/drive/v2/shares/my-files", None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["Volume"]["VolumeID"], volume.as_str());
    assert_eq!(body["Share"]["CreatorEmail"], "alice@example.test");
    assert_eq!(body["Link"]["Link"]["LinkID"], root.as_str());
    assert_eq!(body["Link"]["Link"]["ParentLinkID"], Value::Null);
    assert_eq!(body["Link"]["Folder"]["NodeHashKey"], ARMORED);
    assert_eq!(body["Link"]["File"], Value::Null);

    let (_, again) = s.call("POST", "/drive/volumes", Some(json!({}))).await;
    assert_eq!(again["Code"], 2001, "missing fields are a bad request");
}

#[tokio::test]
async fn a_name_conflict_names_the_existing_link() {
    let s = Signed::new().await;
    let (volume, root) = s.volume().await;
    let (status, first) = s.folder(&volume, &root, 'a').await;
    assert_eq!(status, StatusCode::OK, "{first}");
    let existing = first["Folder"]["ID"].as_str().unwrap();

    let (status, clash) = s.folder(&volume, &root, 'a').await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(clash["Code"], 2500);
    assert_eq!(clash["Details"]["ConflictLinkID"], existing);
}

#[tokio::test]
async fn move_multiple_answers_per_link() {
    let s = Signed::new().await;
    let (volume, root) = s.volume().await;
    let (_, target) = s.folder(&volume, &root, 'a').await;
    let (_, child) = s.folder(&volume, &root, 'b').await;
    let target = target["Folder"]["ID"].as_str().unwrap();
    let child = child["Folder"]["ID"].as_str().unwrap();

    let item = |link: &str| {
        json!({"LinkID": link, "Name": ARMORED, "NodePassphrase": ARMORED,
               "Hash": "c".repeat(64), "OriginalHash": "b".repeat(64)})
    };
    let (status, body) = s
        .call(
            "PUT",
            &format!("/drive/volumes/{volume}/links/move-multiple"),
            Some(json!({
                "ParentLinkID": target,
                "Links": [item(child), item("missing")],
                "NameSignatureEmail": "alice@example.test",
            })),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["Code"], 1001);
    assert_eq!(body["Responses"][0]["LinkID"], child);
    assert_eq!(body["Responses"][0]["Response"]["Code"], 1000);
    assert_eq!(body["Responses"][1]["Response"]["Code"], 2501);
}

#[tokio::test]
async fn events_page_from_a_cursor() {
    let s = Signed::new().await;
    let (volume, root) = s.volume().await;
    let (_, latest) = s
        .call(
            "GET",
            &format!("/drive/volumes/{volume}/events/latest"),
            None,
        )
        .await;
    let cursor = latest["EventID"].as_str().unwrap().to_owned();
    s.folder(&volume, &root, 'a').await;

    let (status, page) = s
        .call(
            "GET",
            &format!("/drive/v2/volumes/{volume}/events/{cursor}"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert_eq!(page["Events"].as_array().unwrap().len(), 1);
    assert_eq!(page["Events"][0]["EventType"], 1);
    assert_eq!(page["Events"][0]["Link"]["ParentLinkID"], root.as_str());
    assert_eq!(page["Events"][0]["Link"]["IsTrashed"], false);
    assert_eq!(page["EventID"], page["Events"][0]["EventID"]);
    assert_eq!(page["More"], false);
    assert_eq!(page["Refresh"], false);

    let (_, lost) = s
        .call(
            "GET",
            &format!("/drive/v2/volumes/{volume}/events/nope"),
            None,
        )
        .await;
    assert_eq!(lost["Refresh"], true);
    assert_eq!(lost["EventID"], page["EventID"]);
}

impl Signed {
    /// Create a draft file; returns `(link, revision)`.
    async fn draft(&self, volume: &str, parent: &str, client: &str) -> (StatusCode, Value) {
        self.call(
            "POST",
            &format!("/drive/v2/volumes/{volume}/files"),
            Some(json!({
                "ParentLinkID": parent, "Name": ARMORED, "Hash": "f".repeat(64),
                "NodeKey": ARMORED, "NodePassphrase": ARMORED,
                "NodePassphraseSignature": ARMORED, "MIMEType": "text/plain",
                "ContentKeyPacket": BASE64.encode([7u8; 64]),
                "ContentKeyPacketSignature": ARMORED,
                "SignatureAddress": "alice@example.test", "ClientUID": client,
                "IntendedUploadSize": 10,
            })),
        )
        .await
    }
}

#[tokio::test]
async fn a_draft_in_the_way_names_its_revision_and_client() {
    let s = Signed::new().await;
    let (volume, root) = s.volume().await;
    let (status, created) = s.draft(&volume, &root, "client-1").await;
    assert_eq!(status, StatusCode::OK, "{created}");
    let link = created["File"]["ID"].as_str().unwrap();
    let revision = created["File"]["RevisionID"].as_str().unwrap();

    let (status, clash) = s.draft(&volume, &root, "client-2").await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(clash["Code"], 2500);
    let details = &clash["Details"];
    assert_eq!(details["ConflictLinkID"], link);
    assert_eq!(details["ConflictRevisionID"], Value::Null);
    assert_eq!(details["ConflictDraftRevisionID"], revision);
    assert_eq!(details["ConflictDraftClientUID"], "client-1");

    // The verification code is the content key packet's last 32 bytes.
    let (status, verification) = s
        .call(
            "GET",
            &format!("/drive/v2/volumes/{volume}/links/{link}/revisions/{revision}/verification"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{verification}");
    assert_eq!(verification["VerificationCode"], BASE64.encode([7u8; 32]));
}

#[tokio::test]
async fn upload_links_point_at_this_server() {
    let s = Signed::new().await;
    let (volume, root) = s.volume().await;
    let (_, created) = s.draft(&volume, &root, "client-1").await;
    let (_, addresses) = s.call("GET", "/core/v4/addresses", None).await;
    let (status, links) = s
        .call(
            "POST",
            "/drive/blocks",
            Some(json!({
                "AddressID": addresses["Addresses"][0]["ID"], "VolumeID": volume,
                "LinkID": created["File"]["ID"], "RevisionID": created["File"]["RevisionID"],
                "BlockList": [{"Index": 1, "Size": 10, "EncSignature": ARMORED,
                    "Hash": BASE64.encode([0u8; 32]),
                    "Verifier": {"Token": BASE64.encode([0u8; 32])}}],
                "ThumbnailList": [{"Size": 5, "Type": 1, "Hash": BASE64.encode([1u8; 32])}],
            })),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{links}");
    let upload = &links["UploadLinks"][0];
    assert_eq!(upload["Index"], 1);
    assert!(
        upload["BareURL"]
            .as_str()
            .unwrap()
            .starts_with("http://localhost/storage/blocks/")
    );
    assert_eq!(links["ThumbnailLinks"][0]["ThumbnailType"], 1);
}

#[tokio::test]
async fn storage_rejects_bad_tokens_without_a_session() {
    let app = app().await;
    let block = "unknown-block";
    // No app version and no session: storage requests carry neither.
    let (status, _, body) = Call::new("GET", &format!("/storage/blocks/{block}"))
        .without_app_version()
        .send(&app)
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");

    let mut forged = Call::new("GET", &format!("/storage/blocks/{block}")).without_app_version();
    forged
        .headers
        .push(("pm-storage-token", "9999999999.AAAA".into()));
    let (status, _, body) = forged.send(&app).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["Code"], 2011);
}
