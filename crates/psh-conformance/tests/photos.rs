//! Photos through `ProtonPhotosClient`: the photos volume, uploads with
//! photo metadata, the timeline, related photos, thumbnails, duplicate
//! detection, tags, favorites and albums.

use proton_drive_rs::proton_sdk::api::ResponseCode;
use proton_drive_rs::proton_sdk::error::ProtonError;
use proton_drive_rs::proton_sdk::ids::NodeUid;
use proton_drive_rs::{
    NodeKind, PhotoLocation, PhotoTag, PhotoTagsUpdate, PhotoUploadMetadata, ProtonDriveClient,
    ProtonPhotosClient, RecentlyAccessedReportItem, Thumbnail, ThumbnailType,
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

/// The first photo of an account without a photos volume creates one
/// (`POST photos/volumes`), as C# `GetOrCreatePhotosFolderAsync` does.
#[tokio::test]
async fn the_first_photo_creates_the_photos_volume() {
    let instance = Instance::start().await;
    instance.create_user_without_photos("alice", PASSWORD).await;
    let photos = photos_client(&instance).await;
    assert!(photos.get_photos_root().await.unwrap().is_none());

    let first = photos
        .upload_photo(
            "first.jpg",
            "image/jpeg",
            &content(1_000, 11),
            taken_at(1_620_000_000, vec![]),
        )
        .await
        .unwrap();
    let root = photos
        .get_photos_root()
        .await
        .unwrap()
        .expect("a photos root");
    assert_eq!(root.uid.volume_id, first.volume_id);
    assert_eq!(photos.enumerate_timeline().await.unwrap().len(), 1);

    // Another client of the account finds the same volume, not a new one.
    let other = photos_client(&instance).await;
    let again = other
        .get_photos_root()
        .await
        .unwrap()
        .expect("a photos root");
    assert_eq!(again.uid, root.uid);
}

async fn upload(photos: &ProtonPhotosClient, name: &str, seed: u8, at: i64) -> NodeUid {
    photos
        .upload_photo(
            name,
            "image/jpeg",
            &content(10_000, seed),
            taken_at(at, vec![]),
        )
        .await
        .unwrap()
}

#[tokio::test]
async fn albums_hold_photos_that_stay_in_the_timeline() {
    let (_instance, photos) = alice().await;
    let old = upload(&photos, "old.jpg", 20, 1_500_000_000).await;
    let new = upload(&photos, "new.jpg", 22, 1_700_000_000).await;

    let album = photos.create_album("Holidays").await.unwrap();
    // Proton allows two albums of one name, and so does this server.
    let twin = photos.create_album("Holidays").await.unwrap();
    assert_eq!(
        photos.enumerate_album_node_uids().await.unwrap(),
        [album.clone(), twin.clone()]
    );

    let outcomes = photos
        .add_photos_to_album(&album, &[old.clone(), new.clone()])
        .await
        .unwrap();
    assert!(outcomes.iter().all(|(_, outcome)| outcome.is_ok()));
    let again = photos
        .add_photos_to_album(&album, std::slice::from_ref(&old))
        .await
        .unwrap();
    assert!(again[0].1.is_err(), "a photo is added to an album once");

    let items = photos.enumerate_album(&album).await.unwrap();
    let order: Vec<_> = items.iter().map(|item| item.uid.clone()).collect();
    assert_eq!(order, [new.clone(), old.clone()]);
    assert_eq!(items[1].capture_time, 1_500_000_000);
    assert_eq!(photos.enumerate_timeline().await.unwrap().len(), 2);

    let node = photos.get_node(&album).await.unwrap().unwrap();
    assert_eq!(node.name, "Holidays");
    assert!(matches!(node.kind, NodeKind::Folder));
    let properties = node.album.expect("an album node carries album properties");
    assert_eq!(properties.photo_count, 2);
    assert!(properties.last_activity_time.is_some());
    let photo = photos.get_node(&old).await.unwrap().unwrap();
    assert_eq!(
        photo.photo.unwrap().album_uids,
        std::slice::from_ref(&album)
    );

    photos.rename_album(&album, "Summer").await.unwrap();
    photos.set_album_cover(&album, &new).await.unwrap();
    let node = photos.get_node(&album).await.unwrap().unwrap();
    assert_eq!(node.name, "Summer");
    assert_eq!(node.album.unwrap().cover_photo_uid, Some(new.clone()));

    let removed = photos
        .remove_photos_from_album(&album, std::slice::from_ref(&new))
        .await
        .unwrap();
    assert!(removed[0].1.is_ok());
    let left: Vec<_> = photos
        .enumerate_album(&album)
        .await
        .unwrap()
        .into_iter()
        .map(|item| item.uid)
        .collect();
    assert_eq!(left, std::slice::from_ref(&old));
    assert_eq!(
        photos
            .get_node(&album)
            .await
            .unwrap()
            .unwrap()
            .album
            .unwrap()
            .cover_photo_uid,
        None
    );

    photos.delete_album(&album, false).await.unwrap();
    photos.delete_album_saving_photos(&twin).await.unwrap();
    assert!(photos.enumerate_album_node_uids().await.unwrap().is_empty());
    assert_eq!(photos.enumerate_timeline().await.unwrap().len(), 2);
    assert!(photos.download_photo(&old).await.is_ok());
}

#[tokio::test]
async fn a_live_photo_goes_into_an_album_with_its_video() {
    let (_instance, photos) = alice().await;
    let still = upload(&photos, "IMG_0002.HEIC", 24, 1_650_000_000).await;
    let motion = photos
        .upload_photo(
            "IMG_0002.MOV",
            "video/quicktime",
            &content(10_000, 26),
            PhotoUploadMetadata {
                main_photo_uid: Some(still.clone()),
                ..taken_at(1_650_000_000, vec![PhotoTag::Video])
            },
        )
        .await
        .unwrap();
    let album = photos.create_album("Live").await.unwrap();

    // The SDK sends the video along with its main photo.
    let outcomes = photos
        .add_photos_to_album(&album, std::slice::from_ref(&still))
        .await
        .unwrap();
    assert!(outcomes.iter().all(|(_, outcome)| outcome.is_ok()));
    let items = photos.enumerate_album(&album).await.unwrap();
    assert_eq!(items.len(), 1, "related photos list with their main photo");
    assert_eq!(items[0].uid, still);
    let video = photos.get_node(&motion).await.unwrap().unwrap();
    assert_eq!(
        video.photo.unwrap().album_uids,
        std::slice::from_ref(&album)
    );
    let node = photos.get_node(&album).await.unwrap().unwrap();
    assert_eq!(node.album.unwrap().photo_count, 2);
}

#[tokio::test]
async fn a_main_photo_without_its_related_photos_is_refused() {
    let (instance, photos) = alice().await;
    let still = upload(&photos, "IMG_0003.HEIC", 28, 1_650_000_000).await;
    photos
        .upload_photo(
            "IMG_0003.MOV",
            "video/quicktime",
            &content(10_000, 30),
            PhotoUploadMetadata {
                main_photo_uid: Some(still.clone()),
                ..taken_at(1_650_000_000, vec![])
            },
        )
        .await
        .unwrap();
    let album = photos.create_album("Strict").await.unwrap();
    // Raw request: the SDK always sends related photos, so this checks the
    // server's own answer.
    let session = instance.sign_in("alice", PASSWORD).await.session;
    let body = json!({ "AlbumData": [{
        "LinkID": still.link_id.to_string(),
        "Hash": "a".repeat(64),
        "Name": "-----BEGIN PGP MESSAGE-----\n\nx\n-----END PGP MESSAGE-----",
        "NameSignatureEmail": "alice@example.test",
        "NodePassphrase": "-----BEGIN PGP MESSAGE-----\n\nx\n-----END PGP MESSAGE-----",
        "ContentHash": "b".repeat(64),
    }]});
    let response: serde_json::Value = session
        .http()
        .with_base_route("drive/")
        .post(
            &format!(
                "photos/volumes/{}/albums/{}/add-multiple",
                album.volume_id, album.link_id
            ),
            &body,
        )
        .await
        .unwrap();
    let outcome = &response["Responses"][0]["Response"];
    assert_eq!(outcome["Code"], 2000);
    assert_eq!(outcome["Details"]["Missing"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn tags_and_favorites_update_through_the_sdk() {
    let (_instance, photos) = alice().await;
    let photo = upload(&photos, "cat.jpg", 32, 1_600_000_000).await;

    let outcomes = photos
        .update_photos(&[PhotoTagsUpdate {
            node_uid: photo.clone(),
            tags_to_add: vec![PhotoTag::Favorite, PhotoTag::Screenshot],
            tags_to_remove: vec![],
        }])
        .await
        .unwrap();
    assert!(
        outcomes.iter().all(|(_, outcome)| outcome.is_ok()),
        "{outcomes:?}"
    );
    let tags = photos
        .get_node(&photo)
        .await
        .unwrap()
        .unwrap()
        .photo
        .unwrap()
        .tags;
    assert_eq!(tags, [PhotoTag::Favorite, PhotoTag::Screenshot]);

    let outcomes = photos
        .update_photos(&[PhotoTagsUpdate {
            node_uid: photo.clone(),
            tags_to_add: vec![],
            tags_to_remove: vec![PhotoTag::Favorite],
        }])
        .await
        .unwrap();
    assert!(outcomes[0].1.is_ok());
    let tags = photos
        .get_node(&photo)
        .await
        .unwrap()
        .unwrap()
        .photo
        .unwrap()
        .tags;
    assert_eq!(tags, [PhotoTag::Screenshot]);
}

#[tokio::test]
async fn sharing_lists_and_recent_reports_are_accepted() {
    let (_instance, photos) = alice().await;
    let photo = upload(&photos, "dog.jpg", 34, 1_600_000_000).await;
    assert!(
        photos
            .enumerate_shared_with_me_album_uids()
            .await
            .unwrap()
            .is_empty()
    );
    let item = RecentlyAccessedReportItem {
        uid: photo,
        access_time: None,
    };
    photos
        .report_recently_accessed(std::slice::from_ref(&item))
        .await
        .unwrap();
    photos
        .drive_client()
        .report_recently_accessed(&[item])
        .await
        .unwrap();
}

#[tokio::test]
async fn changing_the_capture_time_moves_a_photo_in_the_timeline() {
    let (instance, photos) = alice().await;
    let old = photos
        .upload_photo(
            "old.jpg",
            "image/jpeg",
            &content(1000, 1),
            taken_at(1_000, vec![]),
        )
        .await
        .unwrap();
    let new = photos
        .upload_photo(
            "new.jpg",
            "image/jpeg",
            &content(1000, 2),
            taken_at(2_000, vec![]),
        )
        .await
        .unwrap();
    let order = |items: Vec<proton_drive_rs::PhotosTimelineItem>| {
        items
            .into_iter()
            .map(|item| (item.uid, item.capture_time))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        order(photos.enumerate_timeline().await.unwrap()),
        [(new.clone(), 2_000), (old.clone(), 1_000)]
    );

    let session = instance.sign_in("alice", PASSWORD).await.session;
    let _: serde_json::Value = session
        .http()
        .put(
            &format!(
                "drive/photos/volumes/{}/links/{}/capture-time",
                old.volume_id, old.link_id
            ),
            &json!({ "CaptureTime": 3_000 }),
        )
        .await
        .unwrap();
    let fresh = photos_client(&instance).await;
    assert_eq!(
        order(fresh.enumerate_timeline().await.unwrap()),
        [(old, 3_000), (new, 2_000)]
    );
}
