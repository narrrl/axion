//! The folder tree and volume events, through the published
//! `proton-drive-rs` over HTTP.

use proton_drive_rs::proton_sdk::api::ResponseCode;
use proton_drive_rs::proton_sdk::error::ProtonError;
use proton_drive_rs::{AvailableNameTarget, DriveEvent, NodeKind, ProtonDriveClient};
use psh_conformance::Instance;
use psh_domain::ids::{LinkId, VolumeId};
use psh_domain::model::drive::NewFolder;
use psh_domain::ports::DriveStore;
use psh_domain::time::UnixTime;

const PASSWORD: &str = "correct horse battery staple";

async fn alice() -> (Instance, ProtonDriveClient) {
    let instance = Instance::start().await;
    instance.create_user("alice", PASSWORD).await;
    let drive = instance.drive("alice", PASSWORD).await;
    (instance, drive)
}

fn api_code<T: std::fmt::Debug>(result: Result<T, ProtonError>) -> ResponseCode {
    match result {
        Err(ProtonError::Api(error)) => error.code,
        other => panic!("expected an API error, got {other:?}"),
    }
}

async fn names(
    drive: &ProtonDriveClient,
    folder: &proton_drive_rs::proton_sdk::ids::NodeUid,
) -> Vec<String> {
    let uids = drive
        .enumerate_folder_children_node_uids(folder)
        .await
        .unwrap();
    let mut names: Vec<String> = drive
        .enumerate_nodes(&uids)
        .await
        .unwrap()
        .into_iter()
        .map(|node| node.name)
        .collect();
    names.sort();
    names
}

#[tokio::test]
async fn a_new_account_gets_its_volume_on_first_use() {
    let (instance, drive) = alice().await;
    let root = drive.get_my_files_folder().await.expect("my files");
    assert!(matches!(root.kind, NodeKind::Folder));
    assert!(root.parent_uid.is_none());
    assert!(
        drive
            .enumerate_folder_children_node_uids(&root.uid)
            .await
            .unwrap()
            .is_empty()
    );

    // Another client of the same account finds the same volume.
    let second = instance.drive("alice", PASSWORD).await;
    let again = second.get_my_files_folder().await.unwrap();
    assert_eq!(again.uid, root.uid);
    assert_eq!(second.main_volume_id().await.unwrap(), root.uid.volume_id);
}

#[tokio::test]
async fn folders_are_created_listed_renamed_and_moved() {
    let (_instance, drive) = alice().await;
    let root = drive.get_my_files_folder().await.unwrap();

    let docs = drive
        .create_folder(&root.uid, "Documents", None)
        .await
        .unwrap();
    let pics = drive
        .create_folder(&root.uid, "Pictures", None)
        .await
        .unwrap();
    let nested = drive
        .create_folder(&docs, "2026 taxes", None)
        .await
        .unwrap();
    assert_eq!(names(&drive, &root.uid).await, ["Documents", "Pictures"]);

    drive.rename_node(&docs, "Papers", None).await.unwrap();
    let renamed = drive
        .enumerate_nodes(std::slice::from_ref(&docs))
        .await
        .unwrap();
    assert_eq!(renamed[0].name, "Papers");

    drive.move_node(&nested, &pics).await.unwrap();
    assert_eq!(
        drive.get_node_path(&nested).await.unwrap().as_deref(),
        Some("/Pictures/2026 taxes")
    );
    assert!(names(&drive, &docs).await.is_empty());

    let found = drive
        .get_node_by_path(&root.uid, "/Pictures/2026 taxes")
        .await
        .unwrap()
        .expect("found by path");
    assert_eq!(found.uid, nested);
}

#[tokio::test]
async fn sibling_names_conflict_and_alternatives_are_offered() {
    let (_instance, drive) = alice().await;
    let root = drive.get_my_files_folder().await.unwrap();
    drive.create_folder(&root.uid, "Music", None).await.unwrap();

    assert_eq!(
        api_code(drive.create_folder(&root.uid, "Music", None).await),
        ResponseCode::AlreadyExists
    );
    let free = drive
        .get_available_name(&root.uid, "Music", AvailableNameTarget::Folder)
        .await
        .unwrap();
    assert_eq!(free, "Music (1)");
    let unused = drive
        .get_available_name(&root.uid, "Video", AvailableNameTarget::Folder)
        .await
        .unwrap();
    assert_eq!(unused, "Video");

    let other = drive.create_folder(&root.uid, "Other", None).await.unwrap();
    assert_eq!(
        api_code(drive.rename_node(&other, "Music", None).await),
        ResponseCode::AlreadyExists
    );
}

#[tokio::test]
async fn a_folder_cannot_move_into_its_own_subtree() {
    let (_instance, drive) = alice().await;
    let root = drive.get_my_files_folder().await.unwrap();
    let outer = drive.create_folder(&root.uid, "outer", None).await.unwrap();
    let inner = drive.create_folder(&outer, "inner", None).await.unwrap();
    assert_eq!(
        api_code(drive.move_node(&outer, &inner).await),
        ResponseCode::IncompatibleState
    );
}

#[tokio::test]
async fn batch_moves_report_each_link() {
    let (_instance, drive) = alice().await;
    let root = drive.get_my_files_folder().await.unwrap();
    let target = drive
        .create_folder(&root.uid, "target", None)
        .await
        .unwrap();
    let a = drive.create_folder(&root.uid, "a", None).await.unwrap();
    let b = drive.create_folder(&root.uid, "b", None).await.unwrap();
    // Taken in the target: this one must fail alone.
    drive.create_folder(&target, "c", None).await.unwrap();
    let c = drive.create_folder(&root.uid, "c", None).await.unwrap();

    let outcomes = drive
        .move_nodes(&[a.clone(), b.clone(), c.clone()], &target)
        .await
        .unwrap();
    let failed: Vec<_> = outcomes
        .iter()
        .filter(|(_, result)| result.is_err())
        .map(|(uid, _)| uid.clone())
        .collect();
    assert_eq!(failed, [c]);
    assert_eq!(names(&drive, &target).await, ["a", "b", "c"]);
    assert_eq!(names(&drive, &root.uid).await, ["c", "target"]);
}

#[tokio::test]
async fn listings_page_past_one_response() {
    let (instance, drive) = alice().await;
    let root = drive.get_my_files_folder().await.unwrap();
    // More than one page (150) of children. Listing returns IDs only, so
    // the children are seeded straight into the store: making 160 real
    // folders through the SDK costs over a minute of client-side crypto.
    let volume = VolumeId::new(root.uid.volume_id.to_string());
    let parent = LinkId::new(root.uid.link_id.to_string());
    let armored = "-----BEGIN PGP MESSAGE-----";
    for n in 0..160u8 {
        let folder = NewFolder {
            visitor_session: None,
            parent_id: parent.clone(),
            name: armored.into(),
            name_hash: format!("{:064x}", n),
            node_key: armored.into(),
            node_passphrase: armored.into(),
            node_passphrase_signature: armored.into(),
            signature_email: "alice@conformance.test".into(),
            node_hash_key: armored.into(),
            xattr: None,
        };
        instance
            .services
            .store
            .create_folder(&volume, &LinkId::generate(), &folder, UnixTime(1))
            .await
            .unwrap();
    }
    let children = drive
        .enumerate_folder_children_node_uids(&root.uid)
        .await
        .unwrap();
    assert_eq!(children.len(), 160);
}

#[tokio::test]
async fn events_follow_every_change() {
    let (_instance, drive) = alice().await;
    let root = drive.get_my_files_folder().await.unwrap();
    let scope = root.tree_event_scope_id();

    let seeded = drive.enumerate_events(&scope, None).await.unwrap();
    let [DriveEvent::CursorAdvanced { id: cursor }] = seeded.as_slice() else {
        panic!("seeding yields one cursor, got {seeded:?}");
    };

    let folder = drive
        .create_folder(&root.uid, "watched", None)
        .await
        .unwrap();
    drive.rename_node(&folder, "renamed", None).await.unwrap();

    let events = drive.enumerate_events(&scope, Some(cursor)).await.unwrap();
    let touched: Vec<_> = events
        .iter()
        .map(|event| match event {
            DriveEvent::NodeUpdated {
                node_uid,
                parent_node_uid,
                is_trashed,
                ..
            } => {
                assert_eq!(parent_node_uid.as_ref(), Some(&root.uid));
                assert!(!is_trashed);
                node_uid.clone()
            }
            other => panic!("unexpected event {other:?}"),
        })
        .collect();
    assert_eq!(touched, [folder.clone(), folder]);

    // Nothing new: the cursor stays put and nothing is reported.
    let DriveEvent::NodeUpdated { id: last, .. } = events.last().unwrap() else {
        unreachable!()
    };
    assert!(
        drive
            .enumerate_events(&scope, Some(last))
            .await
            .unwrap()
            .is_empty()
    );

    // A cursor the server never issued means: resync.
    let unknown = proton_drive_rs::proton_sdk::ids::DriveEventId::from("not-an-event".to_owned());
    let lost = drive
        .enumerate_events(&scope, Some(&unknown))
        .await
        .unwrap();
    assert!(matches!(
        lost.as_slice(),
        [DriveEvent::ContinuityLost { .. }]
    ));
}

#[tokio::test]
async fn volumes_of_other_users_are_invisible() {
    let (instance, alice) = alice().await;
    let root = alice.get_my_files_folder().await.unwrap();
    alice
        .create_folder(&root.uid, "private", None)
        .await
        .unwrap();

    instance.create_user("bob", PASSWORD).await;
    let bob = instance.drive("bob", PASSWORD).await;
    let bobs_root = bob.get_my_files_folder().await.unwrap();
    assert_ne!(bobs_root.uid.volume_id, root.uid.volume_id);
    assert_eq!(
        api_code(bob.enumerate_folder_children_node_uids(&root.uid).await),
        ResponseCode::DoesNotExist
    );
}
