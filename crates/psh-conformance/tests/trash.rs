//! The trash and devices, through the published `proton-drive-rs` over
//! HTTP.

use proton_drive_rs::proton_sdk::api::ResponseCode;
use proton_drive_rs::proton_sdk::error::ProtonError;
use proton_drive_rs::{DeviceType, DriveEvent, ProtonDriveClient};
use psh_conformance::Instance;
use psh_domain::ports::AccountStore;

const PASSWORD: &str = "correct horse battery staple";

async fn alice() -> (Instance, ProtonDriveClient) {
    let instance = Instance::start().await;
    instance.create_user("alice", PASSWORD).await;
    let drive = instance.drive("alice", PASSWORD).await;
    (instance, drive)
}

fn code(result: &Result<(), ProtonError>) -> Option<ResponseCode> {
    match result {
        Ok(()) => None,
        Err(ProtonError::Api(error)) => Some(error.code),
        Err(other) => panic!("expected an API error, got {other:?}"),
    }
}

#[tokio::test]
async fn nodes_go_to_the_trash_and_come_back() {
    let (_instance, drive) = alice().await;
    let root = drive.get_my_files_folder().await.unwrap();
    let folder = drive
        .create_folder(&root.uid, "photos", None)
        .await
        .unwrap();
    let file = drive
        .upload_file(&folder, "beach.jpg", "image/jpeg", b"sand")
        .await
        .unwrap();
    let loose = drive
        .upload_file(&root.uid, "notes.txt", "text/plain", b"notes")
        .await
        .unwrap();

    let scope = root.tree_event_scope_id();
    let seeded = drive.enumerate_events(&scope, None).await.unwrap();
    let [DriveEvent::CursorAdvanced { id: cursor }] = seeded.as_slice() else {
        panic!("seeding yields one cursor, got {seeded:?}");
    };

    let outcomes = drive
        .trash_nodes(&[folder.clone(), loose.clone()])
        .await
        .unwrap();
    assert_eq!(outcomes.len(), 2);
    assert!(outcomes.iter().all(|(_, outcome)| outcome.is_ok()));
    let again = drive
        .trash_nodes(std::slice::from_ref(&loose))
        .await
        .unwrap();
    assert_eq!(code(&again[0].1), Some(ResponseCode::IncompatibleState));

    let trashed = drive.enumerate_trash_node_uids().await.unwrap();
    assert_eq!(trashed.len(), 2);
    assert!(trashed.contains(&folder) && trashed.contains(&loose));
    let nodes = drive.enumerate_nodes(&trashed).await.unwrap();
    assert!(nodes.iter().all(|node| node.trashed));
    assert!(nodes.iter().any(|node| node.name == "photos"));

    let events = drive.enumerate_events(&scope, Some(cursor)).await.unwrap();
    let trashed_events = events
        .iter()
        .filter(|event| {
            matches!(
                event,
                DriveEvent::NodeUpdated {
                    is_trashed: true,
                    ..
                }
            )
        })
        .count();
    assert_eq!(trashed_events, 2);

    // The name is free while the folder is in the trash.
    let stand_in = drive
        .create_folder(&root.uid, "photos", None)
        .await
        .unwrap();
    let blocked = drive
        .restore_nodes(std::slice::from_ref(&folder))
        .await
        .unwrap();
    assert_eq!(code(&blocked[0].1), Some(ResponseCode::AlreadyExists));

    drive
        .trash_nodes(std::slice::from_ref(&stand_in))
        .await
        .unwrap();
    let restored = drive
        .restore_nodes(std::slice::from_ref(&folder))
        .await
        .unwrap();
    assert!(restored[0].1.is_ok(), "{:?}", restored[0].1);
    let back = drive
        .get_node_by_path(&root.uid, "/photos/beach.jpg")
        .await
        .unwrap()
        .expect("the subtree comes back with its folder");
    assert_eq!(back.uid, file);
    assert_eq!(drive.download_file(&file).await.unwrap(), b"sand");
}

#[tokio::test]
async fn deleting_and_emptying_the_trash_frees_space() {
    let (instance, drive) = alice().await;
    let root = drive.get_my_files_folder().await.unwrap();
    let a = drive
        .upload_file(&root.uid, "a.bin", "application/octet-stream", &[1; 5000])
        .await
        .unwrap();
    let b = drive
        .upload_file(&root.uid, "b.bin", "application/octet-stream", &[2; 5000])
        .await
        .unwrap();
    let c = drive
        .upload_file(&root.uid, "c.bin", "application/octet-stream", &[3; 5000])
        .await
        .unwrap();
    let used = || async {
        let user = instance.services.store.users().await.unwrap();
        user[0].used_space
    };
    let full = used().await;
    assert!(full > 15_000);

    let active = drive.delete_nodes(std::slice::from_ref(&a)).await.unwrap();
    assert_eq!(
        code(&active[0].1),
        Some(ResponseCode::IncompatibleState),
        "only trashed nodes can be deleted"
    );

    drive
        .trash_nodes(&[a.clone(), b.clone(), c.clone()])
        .await
        .unwrap();
    let deleted = drive.delete_nodes(std::slice::from_ref(&a)).await.unwrap();
    assert!(deleted[0].1.is_ok(), "{:?}", deleted[0].1);
    assert!(used().await < full);
    assert_eq!(drive.enumerate_trash_node_uids().await.unwrap().len(), 2);

    drive.empty_trash().await.unwrap();
    assert!(drive.enumerate_trash_node_uids().await.unwrap().is_empty());
    assert_eq!(used().await, 0);
    assert_eq!(instance.services.files.sweep_orphans().await.unwrap(), 3);
    assert!(drive.get_node(&b).await.unwrap().is_none());
}

#[tokio::test]
async fn devices_hold_their_own_folder_trees() {
    let (instance, drive) = alice().await;
    let device = drive
        .create_device("work laptop", DeviceType::Linux)
        .await
        .unwrap();
    let listed = drive.enumerate_devices().await.unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].uid, device.uid);
    assert_eq!(listed[0].name.as_deref().unwrap(), "work laptop");
    assert_eq!(listed[0].device_type, DeviceType::Linux);
    assert_eq!(listed[0].root_folder_uid, device.root_folder_uid);

    // The device's root works like any folder.
    let backup = drive
        .create_folder(&device.root_folder_uid, "Documents", None)
        .await
        .unwrap();
    let file = drive
        .upload_file(&backup, "cv.pdf", "application/pdf", b"%PDF")
        .await
        .unwrap();
    assert_eq!(drive.download_file(&file).await.unwrap(), b"%PDF");
    let children = drive
        .enumerate_folder_children_node_uids(&device.root_folder_uid)
        .await
        .unwrap();
    assert_eq!(children, std::slice::from_ref(&backup));

    let renamed = drive
        .rename_device(&device.uid, "old laptop")
        .await
        .unwrap();
    assert_eq!(renamed.name.as_deref().unwrap(), "old laptop");
    let listed = drive.enumerate_devices().await.unwrap();
    assert_eq!(listed[0].name.as_deref().unwrap(), "old laptop");

    // Device content goes to the trash like any other.
    drive
        .trash_nodes(std::slice::from_ref(&file))
        .await
        .unwrap();
    assert_eq!(
        drive.enumerate_trash_node_uids().await.unwrap(),
        std::slice::from_ref(&file)
    );

    drive.delete_device(&device.uid).await.unwrap();
    assert!(drive.enumerate_devices().await.unwrap().is_empty());
    assert_eq!(instance.services.files.sweep_orphans().await.unwrap(), 1);
    assert!(drive.enumerate_trash_node_uids().await.unwrap().is_empty());
}
