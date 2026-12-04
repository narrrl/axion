//! Public links through the published `proton-drive-rs` over HTTP: an
//! owner opens a folder to anyone with its URL, and a visitor without an
//! account reads it with the URL's password alone.

use proton_drive_rs::proton_sdk::api::ResponseCode;
use proton_drive_rs::proton_sdk::error::ProtonError;
use proton_drive_rs::{MemberRole, ProtonDriveClient, ProtonDrivePublicLinkClient};
use psh_conformance::Instance;

const PASSWORD: &str = "correct horse battery staple";

async fn alice() -> (Instance, ProtonDriveClient) {
    let instance = Instance::start().await;
    instance.create_user("alice", PASSWORD).await;
    let drive = instance.drive("alice", PASSWORD).await;
    (instance, drive)
}

fn api_code<T>(result: &Result<T, ProtonError>) -> Option<ResponseCode> {
    match result {
        Ok(_) => None,
        Err(ProtonError::Api(error)) => Some(error.code),
        Err(other) => panic!("expected an API error, got {other:?}"),
    }
}

/// GET a URL from the instance over plain HTTP, dropping its fragment.
async fn get_page(url: &str) -> (u16, String) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let rest = url.strip_prefix("http://").unwrap();
    let (host, path) = rest.split_once('/').unwrap();
    let path = path.split('#').next().unwrap();
    let mut stream = tokio::net::TcpStream::connect(host).await.unwrap();
    stream
        .write_all(
            format!("GET /{path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n").as_bytes(),
        )
        .await
        .unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).await.unwrap();
    let status = response[9..12].parse().unwrap();
    (status, response)
}

#[tokio::test]
async fn a_visitor_reads_a_public_folder_with_the_url_alone() {
    let (instance, alice) = alice().await;
    let root = alice.get_my_files_folder().await.unwrap();
    let folder = alice
        .create_folder(&root.uid, "Holiday", None)
        .await
        .unwrap();
    let inner = alice.create_folder(&folder, "Day 1", None).await.unwrap();
    let file = alice
        .upload_file(&inner, "beach.txt", "text/plain", b"sand and sea")
        .await
        .unwrap();
    let private = alice
        .upload_file(&root.uid, "diary.txt", "text/plain", b"secret")
        .await
        .unwrap();

    let link = alice
        .create_public_link(&folder, MemberRole::Viewer, None, None)
        .await
        .unwrap();
    let url = link.url.clone().unwrap();
    assert!(url.contains("/urls/"), "{url}");
    assert!(!link.has_custom_password);
    let node = alice.get_node(&folder).await.unwrap().unwrap();
    assert!(node.is_shared_publicly);

    // The owner reads the link back, with the same URL.
    let again = alice.get_public_link(&folder).await.unwrap().unwrap();
    assert_eq!(again.url.as_deref(), Some(url.as_str()));
    assert_eq!(again.role, MemberRole::Viewer);
    assert_eq!(
        alice.enumerate_shared_by_me_node_uids().await.unwrap(),
        std::slice::from_ref(&folder)
    );

    let info = ProtonDrivePublicLinkClient::info(instance.client_config(), &url)
        .await
        .unwrap();
    assert!(!info.is_custom_password_protected);
    assert!(!info.is_legacy);

    let visitor = ProtonDrivePublicLinkClient::open(instance.client_config(), &url, None)
        .await
        .unwrap();
    assert_eq!(visitor.public_role(), MemberRole::Viewer);
    let shared = visitor.get_root_node().await.unwrap();
    assert_eq!(shared.name, "Holiday");
    let children = visitor
        .enumerate_folder_children_node_uids(&folder)
        .await
        .unwrap();
    assert_eq!(children, std::slice::from_ref(&inner));
    assert_eq!(
        visitor.get_node(&file).await.unwrap().unwrap().name,
        "beach.txt"
    );
    assert_eq!(visitor.download_file(&file).await.unwrap(), b"sand and sea");

    // The URL itself opens the browser page, which reads the password from
    // the fragment; the server never sees it.
    let (status, page) = get_page(&url).await;
    assert_eq!(status, 200);
    assert!(page.contains("/web/js/public.js"), "{page}");

    // Nothing outside the shared folder is reachable.
    assert!(visitor.get_node(&private).await.unwrap_or(None).is_none());
    assert!(visitor.download_file(&private).await.is_err());

    // A wrong password fails the handshake.
    let (base, _) = url.split_once('#').unwrap();
    let wrong = ProtonDrivePublicLinkClient::open(
        instance.client_config(),
        &format!("{base}#AAAAAAAAAAAA"),
        None,
    )
    .await;
    assert!(wrong.is_err());

    // Removing the link closes it.
    alice.remove_public_link(&again).await.unwrap();
    assert!(alice.get_public_link(&folder).await.unwrap().is_none());
    let closed = ProtonDrivePublicLinkClient::open(instance.client_config(), &url, None).await;
    assert_eq!(api_code(&closed), Some(ResponseCode::DoesNotExist));
    assert!(visitor.get_root_node().await.is_err());
}

#[tokio::test]
async fn custom_passwords_and_updates_keep_the_url() {
    let (instance, alice) = alice().await;
    let root = alice.get_my_files_folder().await.unwrap();
    let file = alice
        .upload_file(&root.uid, "plan.txt", "text/plain", b"the plan")
        .await
        .unwrap();

    let link = alice
        .create_public_link(&file, MemberRole::Viewer, Some("hunter2"), None)
        .await
        .unwrap();
    let url = link.url.clone().unwrap();
    assert!(link.has_custom_password);
    let info = ProtonDrivePublicLinkClient::info(instance.client_config(), &url)
        .await
        .unwrap();
    assert!(info.is_custom_password_protected);
    assert!(
        ProtonDrivePublicLinkClient::open(instance.client_config(), &url, None)
            .await
            .is_err()
    );
    let visitor =
        ProtonDrivePublicLinkClient::open(instance.client_config(), &url, Some("hunter2"))
            .await
            .unwrap();
    assert_eq!(visitor.download_file(&file).await.unwrap(), b"the plan");

    // Dropping the custom password and adding an expiry keeps the URL.
    let expiry = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
        + 3600;
    let updated = alice
        .update_public_link(&file, MemberRole::Viewer, None, Some(expiry))
        .await
        .unwrap();
    assert_eq!(updated.url.as_deref(), Some(url.as_str()));
    let read = alice.get_public_link(&file).await.unwrap().unwrap();
    assert_eq!(read.expiration_time, Some(expiry));
    assert!(!read.has_custom_password);
    let visitor = ProtonDrivePublicLinkClient::open(instance.client_config(), &url, None)
        .await
        .unwrap();
    assert_eq!(visitor.get_root_node().await.unwrap().name, "plan.txt");
}

#[tokio::test]
async fn guessing_a_link_password_is_throttled() {
    let (instance, alice) = alice().await;
    let root = alice.get_my_files_folder().await.unwrap();
    let file = alice
        .upload_file(&root.uid, "plan.txt", "text/plain", b"the plan")
        .await
        .unwrap();
    let link = alice
        .create_public_link(&file, MemberRole::Viewer, Some("hunter2"), None)
        .await
        .unwrap();
    let url = link.url.clone().unwrap();
    for _ in 0..10 {
        let guess =
            ProtonDrivePublicLinkClient::open(instance.client_config(), &url, Some("guess")).await;
        assert!(guess.is_err());
    }
    let throttled =
        ProtonDrivePublicLinkClient::open(instance.client_config(), &url, Some("hunter2")).await;
    assert_eq!(api_code(&throttled), Some(ResponseCode::TooManyRequests));
}

#[tokio::test]
async fn bookmarks_keep_links_found_elsewhere() {
    let (instance, alice) = alice().await;
    instance.create_user("bob", PASSWORD).await;
    let bob = instance.drive("bob", PASSWORD).await;
    bob.get_my_files_folder().await.unwrap();
    let root = alice.get_my_files_folder().await.unwrap();
    let folder = alice
        .create_folder(&root.uid, "Recipes", None)
        .await
        .unwrap();
    let link = alice
        .create_public_link(&folder, MemberRole::Viewer, None, None)
        .await
        .unwrap();
    let url = link.url.unwrap();
    let token = url
        .split_once("/urls/")
        .and_then(|(_, rest)| rest.split_once('#'))
        .map(|(token, _)| token.to_owned())
        .unwrap();

    bob.create_bookmark(&url, None).await.unwrap();
    let bookmarks = bob.list_bookmarks().await.unwrap();
    assert_eq!(bookmarks.len(), 1);
    assert_eq!(bookmarks[0].token, token);
    assert_eq!(bookmarks[0].node_name.as_deref(), Some("Recipes"));
    assert!(bookmarks[0].is_folder);

    bob.delete_bookmark(&token).await.unwrap();
    assert!(bob.list_bookmarks().await.unwrap().is_empty());
    let missing = bob.delete_bookmark(&token).await;
    assert_eq!(api_code(&missing), Some(ResponseCode::DoesNotExist));
}

#[tokio::test]
async fn visitors_of_an_editable_link_add_change_and_remove_their_own_nodes() {
    let (instance, alice) = alice().await;
    let root = alice.get_my_files_folder().await.unwrap();
    let inbox = alice.create_folder(&root.uid, "Inbox", None).await.unwrap();
    let theirs = alice
        .upload_file(&inbox, "rules.txt", "text/plain", b"be nice")
        .await
        .unwrap();
    let link = alice
        .create_public_link(&inbox, MemberRole::Editor, None, None)
        .await
        .unwrap();
    let url = link.url.unwrap();

    let visitor = ProtonDrivePublicLinkClient::open(instance.client_config(), &url, None)
        .await
        .unwrap();
    assert_eq!(visitor.public_role(), MemberRole::Editor);

    // A folder, a file of more than one block, a new revision and a rename.
    let drop = visitor.create_folder(&inbox, "Drop").await.unwrap();
    let big: Vec<u8> = (0..4 * 1024 * 1024 + 4096)
        .map(|i| (i % 251) as u8)
        .collect();
    let file = visitor
        .upload_file(&drop, "big.bin", "application/octet-stream", &big)
        .await
        .unwrap();
    assert_eq!(visitor.download_file(&file).await.unwrap(), big);
    visitor
        .upload_new_revision(&file, b"second version")
        .await
        .unwrap();
    visitor.rename_node(&file, "renamed.bin").await.unwrap();
    assert!(visitor.rename_node(&inbox, "Outbox").await.is_err());

    // The owner sees all of it, signed by node keys rather than an address.
    let node = alice.get_node(&file).await.unwrap().unwrap();
    assert_eq!(node.name, "renamed.bin");
    assert_eq!(alice.download_file(&file).await.unwrap(), b"second version");
    assert_eq!(alice.get_node(&drop).await.unwrap().unwrap().name, "Drop");

    // Another visitor session cannot remove them, nor can anyone remove
    // the owner's nodes through the link.
    let stranger = ProtonDrivePublicLinkClient::open(instance.client_config(), &url, None)
        .await
        .unwrap();
    let refused = stranger
        .delete_nodes(std::slice::from_ref(&file))
        .await
        .unwrap();
    assert!(
        refused.iter().all(|(_, outcome)| outcome.is_err()),
        "{refused:?}"
    );
    let refused = visitor
        .delete_nodes(std::slice::from_ref(&theirs))
        .await
        .unwrap();
    assert!(
        refused.iter().all(|(_, outcome)| outcome.is_err()),
        "{refused:?}"
    );

    // A folder goes only once it is empty.
    let refused = visitor
        .delete_nodes(std::slice::from_ref(&drop))
        .await
        .unwrap();
    assert!(
        refused.iter().all(|(_, outcome)| outcome.is_err()),
        "{refused:?}"
    );
    let removed = visitor
        .delete_nodes(std::slice::from_ref(&file))
        .await
        .unwrap();
    assert!(
        removed.iter().all(|(_, outcome)| outcome.is_ok()),
        "{removed:?}"
    );
    let removed = visitor
        .delete_nodes(std::slice::from_ref(&drop))
        .await
        .unwrap();
    assert!(
        removed.iter().all(|(_, outcome)| outcome.is_ok()),
        "{removed:?}"
    );
    // A fresh client, so nothing comes from the first one's cache.
    let alice = instance.drive("alice", PASSWORD).await;
    assert!(alice.get_node(&file).await.unwrap().is_none());
    assert_eq!(
        alice
            .enumerate_folder_children_node_uids(&inbox)
            .await
            .unwrap(),
        std::slice::from_ref(&theirs)
    );
}

#[tokio::test]
async fn viewers_of_a_public_link_change_nothing() {
    let (instance, alice) = alice().await;
    let root = alice.get_my_files_folder().await.unwrap();
    let folder = alice
        .create_folder(&root.uid, "Read only", None)
        .await
        .unwrap();
    let link = alice
        .create_public_link(&folder, MemberRole::Viewer, None, None)
        .await
        .unwrap();
    let visitor =
        ProtonDrivePublicLinkClient::open(instance.client_config(), &link.url.unwrap(), None)
            .await
            .unwrap();
    assert!(visitor.create_folder(&folder, "Nope").await.is_err());
    assert!(
        visitor
            .upload_file(&folder, "nope.txt", "text/plain", b"no")
            .await
            .is_err()
    );
    assert!(
        alice
            .enumerate_folder_children_node_uids(&folder)
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn a_public_document_uses_the_instances_pdf_worker() {
    let assets = tempfile::tempdir().unwrap();
    let dir = assets.path();
    std::fs::create_dir_all(dir.join("pdfjs/build")).unwrap();
    for (name, bytes) in [
        ("psh_web.js", ""),
        ("psh_web_bg.wasm", ""),
        (
            "pdfjs/build/pdf.worker.min.mjs",
            "export const fixture = true;",
        ),
    ] {
        std::fs::write(dir.join(name), bytes).unwrap();
    }
    let mut config = psh_server::config::Config::default();
    config.server.web_assets = Some(dir.into());
    let instance = Instance::start_with(config).await;
    instance.create_user("reader", PASSWORD).await;
    let owner = instance.drive("reader", PASSWORD).await;
    let root = owner.get_my_files_folder().await.unwrap();
    let file = owner
        .upload_file(&root.uid, "notes.pdf", "application/pdf", b"%PDF-")
        .await
        .unwrap();
    let share = owner
        .create_public_link(&file, MemberRole::Viewer, None, None)
        .await
        .unwrap();
    let url = share.url.unwrap();
    let guest = ProtonDrivePublicLinkClient::open(instance.client_config(), &url, None)
        .await
        .unwrap();
    assert_eq!(guest.download_file(&file).await.unwrap(), b"%PDF-");
    let (origin, _) = url.split_once("/urls/").unwrap();
    let (status, response) =
        get_page(&format!("{origin}/web/pdfjs/build/pdf.worker.min.mjs")).await;
    assert_eq!(status, 200);
    assert!(response.ends_with("export const fixture = true;"));
    assert!(
        response
            .to_lowercase()
            .contains("content-type: application/javascript")
    );
}
