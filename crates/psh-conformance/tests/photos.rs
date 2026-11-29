//! Photos through `ProtonPhotosClient`: the photos volume, uploads with
//! photo metadata, the timeline, related photos, thumbnails and duplicate
//! detection.

use proton_drive_rs::proton_sdk::api::ResponseCode;
use proton_drive_rs::proton_sdk::error::ProtonError;
use proton_drive_rs::{
    NodeKind, PhotoLocation, PhotoTag, PhotoUploadMetadata, ProtonDriveClient, ProtonPhotosClient,
    Thumbnail, ThumbnailType,
};
use psh_conformance::Instance;
use serde_json::json;

const PASSWORD: &str = "correct horse battery staple";
const MIB: usize = 1024 * 1024;

async fn alice() -> (Instance, ProtonPhotosClient) {
    let instance = Instance::start().await;
    instance.create_user("alice", PASSWORD).await;
    let photos = photos_client(&instance).await;
    (instance, photos)
}

async fn photos_client(instance: &Instance) -> ProtonPhotosClient {
    let drive: ProtonDriveClient = instance.drive("alice", PASSWORD).await;
    ProtonPhotosClient::from_drive_client(drive)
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

fn taken_at(capture_time: i64, tags: Vec<PhotoTag>) -> PhotoUploadMetadata {
    PhotoUploadMetadata {
        capture_time: Some(capture_time),
        tags,
        ..PhotoUploadMetadata::default()
    }
}

#[tokio::test]
async fn a_new_account_has_a_photos_root() {
    let (_instance, photos) = alice().await;
    let root = photos
        .get_photos_root()
        .await
        .unwrap()
        .expect("provisioned accounts have a photos volume");
    assert!(matches!(root.kind, NodeKind::Folder));
    assert!(photos.enumerate_timeline().await.unwrap().is_empty());

    // My Files is a different volume, created on first use as before.
    let my_files = photos.drive_client().get_my_files_folder().await.unwrap();
    assert_ne!(my_files.uid.volume_id, root.uid.volume_id);
}

#[tokio::test]
async fn photos_come_back_on_the_timeline_with_their_metadata() {
    let (_instance, photos) = alice().await;
    let beach = content(40_000, 1);
    let older = photos
        .upload_photo(
            "beach.jpg",
            "image/jpeg",
            &beach,
            PhotoUploadMetadata {
                location: PhotoLocation::from_claimed(Some(43.7), Some(7.26)),
                ..taken_at(1_600_000_000, vec![PhotoTag::Favorite])
            },
        )
        .await
        .unwrap();
    let newer = photos
        .upload_photo(
            "city.jpg",
            "image/jpeg",
            &content(30_000, 2),
            taken_at(1_700_000_000, vec![]),
        )
        .await
        .unwrap();

    let timeline = photos.enumerate_timeline().await.unwrap();
    let order: Vec<_> = timeline.iter().map(|item| item.uid.clone()).collect();
    assert_eq!(order, [newer.clone(), older.clone()]);
    assert_eq!(timeline[1].capture_time, 1_600_000_000);

    let node = photos.get_node(&older).await.unwrap().unwrap();
    assert_eq!(node.name, "beach.jpg");
    let photo = node.photo.expect("a photo node carries photo properties");
    assert_eq!(photo.capture_time, 1_600_000_000);
    assert_eq!(photo.tags, [PhotoTag::Favorite]);
    assert!(photo.content_hash.is_some());
    assert!(photo.main_photo_uid.is_none());
    let location = photo.location.expect("the location round-trips in XAttr");
    assert!((location.latitude - 43.7).abs() < 1e-9);

    assert_eq!(photos.download_photo(&older).await.unwrap(), beach);
}

#[tokio::test]
async fn related_photos_stay_off_the_timeline() {
    let (_instance, photos) = alice().await;
    let still = photos
        .upload_photo(
            "IMG_0001.HEIC",
            "image/heic",
            &content(20_000, 3),
            taken_at(1_650_000_000, vec![PhotoTag::LivePhoto]),
        )
        .await
        .unwrap();
    let motion = photos
        .upload_photo(
            "IMG_0001.MOV",
            "video/quicktime",
            &content(60_000, 4),
            PhotoUploadMetadata {
                main_photo_uid: Some(still.clone()),
                ..taken_at(1_650_000_000, vec![PhotoTag::Video])
            },
        )
        .await
        .unwrap();

    let timeline = photos.enumerate_timeline().await.unwrap();
    assert_eq!(timeline.len(), 1);
    assert_eq!(timeline[0].uid, still);

    let main = photos.get_node(&still).await.unwrap().unwrap();
    assert_eq!(
        main.photo.unwrap().related_photo_uids,
        std::slice::from_ref(&motion)
    );
    let related = photos.get_node(&motion).await.unwrap().unwrap();
    assert_eq!(related.photo.unwrap().main_photo_uid, Some(still));
}

#[tokio::test]
async fn large_photos_and_their_thumbnails_round_trip() {
    let (_instance, photos) = alice().await;
    let video = content(5 * MIB, 5);
    let preview = content(3_000, 6);
    let uid = photos
        .upload_photo_from(
            "clip.mp4",
            "video/mp4",
            std::io::Cursor::new(video.clone()),
            video.len() as i64,
            vec![
                Thumbnail::new(ThumbnailType::Thumbnail, content(500, 7)).unwrap(),
                Thumbnail::new(ThumbnailType::Preview, preview.clone()).unwrap(),
            ],
            taken_at(1_690_000_000, vec![PhotoTag::Video]),
            false,
        )
        .await
        .unwrap();

    assert_eq!(photos.download_photo(&uid).await.unwrap(), video);
    let fetched = photos
        .download_thumbnail(&uid, ThumbnailType::Preview)
        .await
        .unwrap();
    assert_eq!(fetched, Some(preview));
    assert!(
        photos
            .find_missing_thumbnails(std::slice::from_ref(&uid))
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn duplicates_match_on_name_and_content() {
    let (_instance, photos) = alice().await;
    let bytes = content(25_000, 8);
    let uid = photos
        .upload_photo(
            "dup.jpg",
            "image/jpeg",
            &bytes,
            taken_at(1_610_000_000, vec![]),
        )
        .await
        .unwrap();

    assert_eq!(
        photos.find_duplicates("dup.jpg", &bytes).await.unwrap(),
        std::slice::from_ref(&uid)
    );
    assert!(
        photos
            .find_duplicates("dup.jpg", &content(25_000, 10))
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        photos
            .find_duplicates("other.jpg", &bytes)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        photos
            .name_collisions(&["dup.jpg".into(), "fresh.jpg".into()])
            .await
            .unwrap(),
        [true, false]
    );
}

/// Accounts made before photos volumes were provisioned get one from
/// `psh user photos`, which builds the keys with the password and goes
/// through the same service as `POST photos/volumes`. Here the request is
/// sent over HTTP, the way a client that can create photos volumes would.
#[tokio::test]
async fn an_older_account_gets_a_photos_volume_later() {
    let instance = Instance::start().await;
    instance.create_user_without_photos("alice", PASSWORD).await;
    let before = photos_client(&instance).await;
    assert!(before.get_photos_root().await.unwrap().is_none());
    assert!(before.enumerate_timeline().await.unwrap().is_empty());

    let admin = &instance.services.admin;
    let user = admin.find("alice").await.unwrap();
    let (keys, addresses) = admin.locked_keys(&user.id).await.unwrap();
    let volume =
        psh_provision::build_photos_volume(&keys, &addresses, PASSWORD.as_bytes()).unwrap();
    let body = json!({
        "Share": {
            "AddressID": volume.address_id.as_str(),
            "AddressKeyID": volume.address_key_id.as_ref().map(|id| id.as_str()),
            "Key": volume.share_key,
            "Passphrase": volume.share_passphrase,
            "PassphraseSignature": volume.share_passphrase_signature,
        },
        "Link": {
            "Name": volume.folder_name,
            "NodeKey": volume.folder_key,
            "NodePassphrase": volume.folder_passphrase,
            "NodePassphraseSignature": volume.folder_passphrase_signature,
            "NodeHashKey": volume.folder_hash_key,
        },
    });
    let session = instance.sign_in("alice", PASSWORD).await.session;
    let drive_api = session.http().with_base_route("drive/");
    let created: serde_json::Value = drive_api.post("photos/volumes", &body).await.unwrap();
    assert_eq!(created["Volume"]["Type"], 2);

    let again: Result<serde_json::Value, ProtonError> =
        drive_api.post("photos/volumes", &body).await;
    match again {
        Err(ProtonError::Api(error)) => assert_eq!(error.code, ResponseCode::AlreadyExists),
        other => panic!("expected AlreadyExists, got {other:?}"),
    }

    let after = photos_client(&instance).await;
    assert!(after.get_photos_root().await.unwrap().is_some());
    after
        .upload_photo(
            "first.jpg",
            "image/jpeg",
            &content(1_000, 10),
            taken_at(1_620_000_000, vec![]),
        )
        .await
        .unwrap();
    assert_eq!(after.enumerate_timeline().await.unwrap().len(), 1);
}
