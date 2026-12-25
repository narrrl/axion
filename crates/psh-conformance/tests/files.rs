//! Files, revisions, blocks and thumbnails, through the published
//! `proton-drive-rs` over HTTP: uploads go through `POST blocks` and the
//! storage endpoint, downloads through revision listings.

use std::io::Read;

use proton_drive_rs::proton_sdk::api::ResponseCode;
use proton_drive_rs::proton_sdk::error::ProtonError;
use proton_drive_rs::{DriveEvent, NodeKind, ProtonDriveClient, Thumbnail, ThumbnailType};
use psh_conformance::Instance;

const PASSWORD: &str = "correct horse battery staple";
const MIB: usize = 1024 * 1024;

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

/// Deterministic, incompressible-looking content.
fn content(len: usize, seed: u8) -> Vec<u8> {
    let mut state = u32::from(seed) | 1;
    (0..len)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            state as u8
        })
        .collect()
}

#[tokio::test]
async fn a_file_round_trips() {
    let (_instance, drive) = alice().await;
    let root = drive.get_my_files_folder().await.unwrap();
    let data = content(100_000, 1);

    let file = drive
        .upload_file(&root.uid, "notes.txt", "text/plain", &data)
        .await
        .unwrap();
    assert_eq!(drive.download_file(&file).await.unwrap(), data);

    let node = drive
        .enumerate_nodes(std::slice::from_ref(&file))
        .await
        .unwrap()
        .remove(0);
    assert_eq!(node.name, "notes.txt");
    let NodeKind::File {
        media_type,
        total_size_on_storage,
        active_revision_id,
        ..
    } = node.kind
    else {
        panic!("expected a file, got {:?}", node.kind);
    };
    assert_eq!(media_type, "text/plain");
    assert!(total_size_on_storage > data.len() as i64);
    assert!(active_revision_id.is_some());

    let uids = drive
        .enumerate_folder_children_node_uids(&root.uid)
        .await
        .unwrap();
    assert_eq!(uids, [file]);
}

#[tokio::test]
async fn large_files_span_several_blocks() {
    let (_instance, drive) = alice().await;
    let root = drive.get_my_files_folder().await.unwrap();
    // Three blocks: 4 MiB, 4 MiB and a remainder.
    let data = content(9 * MIB + 123, 2);
    let file = drive
        .upload_file(&root.uid, "video.bin", "application/octet-stream", &data)
        .await
        .unwrap();
    assert_eq!(drive.download_file(&file).await.unwrap(), data);

    // A range in the middle, across the first block boundary.
    let range = drive
        .download_range(&file, 4 * MIB as u64 - 10, 20)
        .await
        .unwrap();
    assert_eq!(range, data[4 * MIB - 10..4 * MIB + 10]);
}

#[tokio::test]
async fn empty_files_have_no_blocks() {
    let (_instance, drive) = alice().await;
    let root = drive.get_my_files_folder().await.unwrap();
    let file = drive
        .upload_file(&root.uid, "empty", "text/plain", &[])
        .await
        .unwrap();
    assert!(drive.download_file(&file).await.unwrap().is_empty());
}

#[tokio::test]
async fn a_taken_name_is_a_conflict() {
    let (_instance, drive) = alice().await;
    let root = drive.get_my_files_folder().await.unwrap();
    drive
        .upload_file(&root.uid, "a.txt", "text/plain", b"one")
        .await
        .unwrap();
    assert_eq!(
        api_code(
            drive
                .upload_file(&root.uid, "a.txt", "text/plain", b"two")
                .await
        ),
        ResponseCode::AlreadyExists
    );
}

/// Fails after handing out `ok` bytes, like a file that vanishes mid-read.
struct FailingReader {
    ok: usize,
}

impl Read for FailingReader {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.ok == 0 {
            return Err(std::io::Error::other("disk went away"));
        }
        let n = buf.len().min(self.ok);
        buf[..n].fill(7);
        self.ok -= n;
        Ok(n)
    }
}

#[tokio::test]
async fn an_interrupted_upload_leaves_the_name_free() {
    let (instance, drive) = alice().await;
    let root = drive.get_my_files_folder().await.unwrap();
    let failed = drive
        .upload_file_from(
            &root.uid,
            "big.bin",
            "application/octet-stream",
            FailingReader { ok: 5 * MIB },
            8 * MIB as i64,
            Vec::new(),
            None,
            false,
        )
        .await;
    assert!(failed.is_err());
    // The SDK deleted its draft through `delete_multiple`.
    drive
        .upload_file(&root.uid, "big.bin", "application/octet-stream", b"retry")
        .await
        .unwrap();

    // The first attempt's stored block is queued for deletion and swept.
    while instance.services.files.sweep_orphans().await.unwrap() > 0 {}
}

#[tokio::test]
async fn revisions_supersede_restore_and_delete() {
    let (_instance, drive) = alice().await;
    let root = drive.get_my_files_folder().await.unwrap();
    let file = drive
        .upload_file(&root.uid, "draft.md", "text/markdown", b"first")
        .await
        .unwrap();
    drive.upload_new_revision(&file, b"second").await.unwrap();
    assert_eq!(drive.download_file(&file).await.unwrap(), b"second");

    let revisions = drive.enumerate_revisions(&file).await.unwrap();
    assert_eq!(revisions.len(), 2);
    let active: Vec<_> = revisions.iter().filter(|r| r.is_active()).collect();
    assert_eq!(active.len(), 1);
    let old = revisions.iter().find(|r| !r.is_active()).unwrap();
    assert_eq!(old.claimed_size, Some(5));

    drive
        .restore_revision(&file, &old.revision_id)
        .await
        .unwrap();
    assert_eq!(drive.download_file(&file).await.unwrap(), b"first");

    let superseded = &active[0].revision_id;
    drive.delete_revision(&file, superseded).await.unwrap();
    assert_eq!(drive.enumerate_revisions(&file).await.unwrap().len(), 1);
    assert!(
        drive
            .get_revision(&file, superseded)
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn thumbnails_ride_along_with_the_upload() {
    let (_instance, drive) = alice().await;
    let root = drive.get_my_files_folder().await.unwrap();
    let small = content(2_000, 3);
    let preview = content(30_000, 4);
    let file = drive
        .upload_file_from(
            &root.uid,
            "photo.jpg",
            "image/jpeg",
            &content(50_000, 5)[..],
            50_000,
            vec![
                Thumbnail::new(ThumbnailType::Thumbnail, small.clone()).unwrap(),
                Thumbnail::new(ThumbnailType::Preview, preview.clone()).unwrap(),
            ],
            None,
            false,
        )
        .await
        .unwrap();
    assert_eq!(
        drive
            .download_thumbnail(&file, ThumbnailType::Thumbnail)
            .await
            .unwrap(),
        Some(small)
    );
    assert_eq!(
        drive
            .download_thumbnail(&file, ThumbnailType::Preview)
            .await
            .unwrap(),
        Some(preview)
    );
}

/// The batch a grid asks for: `POST volumes/{vid}/revisions/thumbnails`.
#[tokio::test]
async fn thumbnails_of_many_files_come_in_one_batch() {
    let (_instance, drive) = alice().await;
    let root = drive.get_my_files_folder().await.unwrap();
    let mut expected = Vec::new();
    // More than one request for thumbnails by their own IDs may name.
    for n in 0..32_u8 {
        let picture = (n > 0).then(|| content(500, n.into()));
        let thumbnails = picture
            .iter()
            .map(|picture| Thumbnail::new(ThumbnailType::Thumbnail, picture.clone()).unwrap());
        let file = drive
            .upload_file_from(
                &root.uid,
                &format!("{n}.jpg"),
                "image/jpeg",
                &content(100, 5)[..],
                100,
                thumbnails.collect(),
                None,
                false,
            )
            .await
            .unwrap();
        expected.push((file, picture));
    }
    let files: Vec<_> = expected.iter().map(|(file, _)| file.clone()).collect();
    let found = drive
        .enumerate_thumbnails(&files, ThumbnailType::Thumbnail)
        .await
        .unwrap();
    assert_eq!(found.len(), files.len());
    for thumbnail in found {
        let (_, picture) = expected
            .iter()
            .find(|(file, _)| *file == thumbnail.file_uid)
            .unwrap();
        assert_eq!(thumbnail.result.ok(), *picture);
    }
}

#[tokio::test]
async fn folder_sizes_count_what_is_below() {
    let (_instance, drive) = alice().await;
    let root = drive.get_my_files_folder().await.unwrap();
    let folder = drive.create_folder(&root.uid, "docs", None).await.unwrap();
    drive
        .upload_file(&folder, "a", "text/plain", &content(1_000, 6))
        .await
        .unwrap();
    drive
        .upload_file(&folder, "b", "text/plain", &content(2_000, 7))
        .await
        .unwrap();
    let size = drive.get_folder_size(&folder).await.unwrap();
    assert_eq!(size.descendants, 2);
    assert!(size.size > 3_000);
    let total = drive.get_folder_size(&root.uid).await.unwrap();
    assert_eq!(total.descendants, 3);
    assert_eq!(total.size, size.size);
}

#[tokio::test]
async fn uploads_beyond_the_quota_are_refused() {
    let instance = Instance::start().await;
    instance
        .create_user_with_quota("alice", PASSWORD, 64 * 1024)
        .await;
    let drive = instance.drive("alice", PASSWORD).await;
    let root = drive.get_my_files_folder().await.unwrap();
    assert_eq!(
        api_code(
            drive
                .upload_file(&root.uid, "big", "text/plain", &content(100_000, 8))
                .await
        ),
        ResponseCode::InsufficientQuota
    );
    drive
        .upload_file(&root.uid, "small", "text/plain", &content(10_000, 9))
        .await
        .unwrap();
}

#[tokio::test]
async fn a_sealed_upload_is_an_event() {
    let (_instance, drive) = alice().await;
    let root = drive.get_my_files_folder().await.unwrap();
    let scope = root.tree_event_scope_id();
    let seeded = drive.enumerate_events(&scope, None).await.unwrap();
    let [DriveEvent::CursorAdvanced { id: cursor }] = seeded.as_slice() else {
        panic!("seeding yields one cursor, got {seeded:?}");
    };

    let file = drive
        .upload_file(&root.uid, "new.txt", "text/plain", b"hello")
        .await
        .unwrap();
    drive
        .upload_new_revision(&file, b"hello again")
        .await
        .unwrap();

    let events = drive.enumerate_events(&scope, Some(cursor)).await.unwrap();
    let touched: Vec<_> = events
        .iter()
        .map(|event| match event {
            DriveEvent::NodeUpdated { node_uid, .. } => node_uid.clone(),
            other => panic!("unexpected event {other:?}"),
        })
        .collect();
    assert_eq!(touched, [file.clone(), file]);
}

#[tokio::test]
async fn another_user_cannot_read_a_file() {
    let (instance, alice) = alice().await;
    let root = alice.get_my_files_folder().await.unwrap();
    let file = alice
        .upload_file(&root.uid, "secret", "text/plain", b"mine")
        .await
        .unwrap();
    instance.create_user("bob", PASSWORD).await;
    let bob = instance.drive("bob", PASSWORD).await;
    bob.get_my_files_folder().await.unwrap();
    assert!(bob.download_file(&file).await.is_err());
    assert!(bob.enumerate_revisions(&file).await.is_err());
}

/// A client that sends files up to about 119 KiB in one request, as
/// proton-drive-linux does.
async fn small_alice() -> (Instance, ProtonDriveClient) {
    let (instance, drive) = alice().await;
    (instance, drive.with_small_file_upload(true))
}

#[tokio::test]
async fn small_files_upload_in_one_request() {
    let (instance, drive) = small_alice().await;
    let root = drive.get_my_files_folder().await.unwrap();
    let data = content(50_000, 10);
    let thumbnail = content(3_000, 11);
    let file = drive
        .upload_file_from(
            &root.uid,
            "small.jpg",
            "image/jpeg",
            &data[..],
            data.len() as i64,
            vec![Thumbnail::new(ThumbnailType::Thumbnail, thumbnail.clone()).unwrap()],
            None,
            false,
        )
        .await
        .unwrap();
    assert_eq!(drive.download_file(&file).await.unwrap(), data);
    assert_eq!(
        drive
            .download_thumbnail(&file, ThumbnailType::Thumbnail)
            .await
            .unwrap(),
        Some(thumbnail)
    );

    // An empty file is a small upload with no content block.
    let empty = drive
        .upload_file(&root.uid, "empty", "text/plain", &[])
        .await
        .unwrap();
    assert!(drive.download_file(&empty).await.unwrap().is_empty());

    // New revisions take the small path too.
    drive.upload_new_revision(&file, b"replaced").await.unwrap();
    assert_eq!(drive.download_file(&file).await.unwrap(), b"replaced");
    assert_eq!(drive.enumerate_revisions(&file).await.unwrap().len(), 2);

    // Nothing was left behind for the sweeper.
    assert_eq!(instance.services.files.sweep_orphans().await.unwrap(), 0);
}

#[tokio::test]
async fn a_small_upload_conflict_falls_back_to_blocks() {
    let (_instance, drive) = small_alice().await;
    let root = drive.get_my_files_folder().await.unwrap();
    drive
        .upload_file(&root.uid, "same.txt", "text/plain", b"one")
        .await
        .unwrap();
    // The small request conflicts, the SDK retries on the block path, which
    // conflicts for real.
    assert_eq!(
        api_code(
            drive
                .upload_file(&root.uid, "same.txt", "text/plain", b"two")
                .await
        ),
        ResponseCode::AlreadyExists
    );
}

#[tokio::test]
async fn files_and_folders_copy() {
    let (instance, drive) = alice().await;
    let root = drive.get_my_files_folder().await.unwrap();
    let data = content(5 * MIB, 12);
    let folder = drive.create_folder(&root.uid, "album", None).await.unwrap();
    let file = drive
        .upload_file(&folder, "track.flac", "audio/flac", &data)
        .await
        .unwrap();

    let copy = drive
        .copy_node(&file, &root.uid, Some("track copy.flac"))
        .await
        .unwrap();
    assert_eq!(drive.download_file(&copy).await.unwrap(), data);

    drive
        .copy_node(&folder, &root.uid, Some("album copy"))
        .await
        .unwrap();
    let inside = drive
        .get_node_by_path(&root.uid, "/album copy/track.flac")
        .await
        .unwrap()
        .expect("the copied folder holds the file");
    assert_eq!(drive.download_file(&inside.uid).await.unwrap(), data);
    assert_ne!(inside.uid, file);

    // Copies share payloads rather than duplicating them, so there is
    // nothing to sweep. (Store tests cover deleting one of the sharers.)
    assert_eq!(instance.services.files.sweep_orphans().await.unwrap(), 0);
}
