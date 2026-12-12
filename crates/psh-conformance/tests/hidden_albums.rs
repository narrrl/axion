//! Hidden albums (`axion/v1`, capability `hidden-albums`). An app hides an
//! album through Axion; everything else is the Proton API as the SDK drives
//! it, and must show the album and its photos nowhere, yet still open them
//! by ID.

use proton_drive_rs::proton_sdk::ids::NodeUid;
use proton_drive_rs::{
    DriveEvent, MemberRole, PhotoUploadMetadata, ProtonDriveClient, ProtonPhotosClient,
};
use psh_conformance::Instance;
use serde_json::{Value, json};

const PASSWORD: &str = "correct horse battery staple";

async fn photos_client(instance: &Instance) -> ProtonPhotosClient {
    let drive: ProtonDriveClient = instance.drive("alice", PASSWORD).await;
    ProtonPhotosClient::from_drive_client(drive)
}

fn content(seed: u8) -> Vec<u8> {
    (0..10_000u32)
        .map(|i| (i.wrapping_mul(31) as u8) ^ seed)
        .collect()
}

async fn upload(photos: &ProtonPhotosClient, name: &str, seed: u8, at: i64) -> NodeUid {
    photos
        .upload_photo(
            name,
            "image/jpeg",
            &content(seed),
            PhotoUploadMetadata {
                capture_time: Some(at),
                ..PhotoUploadMetadata::default()
            },
        )
        .await
        .unwrap()
}

fn uids<T>(items: Vec<T>, uid: impl Fn(T) -> NodeUid) -> Vec<NodeUid> {
    items.into_iter().map(uid).collect()
}

/// Hide or show `album` the way an Axion app does.
async fn set_hidden(instance: &Instance, album: &NodeUid, hidden: bool) {
    let session = instance.sign_in("alice", PASSWORD).await.session;
    let _: Value = session
        .http()
        .put(
            &format!(
                "axion/v1/photos/volumes/{}/albums/{}/hidden",
                album.volume_id, album.link_id
            ),
            &json!({ "Hidden": hidden }),
        )
        .await
        .unwrap();
}

async fn get(instance: &Instance, path: &str) -> Value {
    let session = instance.sign_in("alice", PASSWORD).await.session;
    session.http().get(path).await.unwrap()
}

#[tokio::test]
async fn a_hidden_album_shows_up_in_no_proton_listing() {
    let instance = Instance::start().await;
    instance.create_user("alice", PASSWORD).await;
    let photos = photos_client(&instance).await;
    let secret = upload(&photos, "secret.jpg", 1, 1_600_000_000).await;
    let beach = upload(&photos, "beach.jpg", 2, 1_700_000_000).await;
    let private = photos.create_album("Private").await.unwrap();
    let trip = photos.create_album("Trip").await.unwrap();
    for (album, members) in [
        (&private, vec![secret.clone()]),
        (&trip, vec![secret.clone(), beach.clone()]),
    ] {
        let outcomes = photos.add_photos_to_album(album, &members).await.unwrap();
        assert!(outcomes.iter().all(|(_, o)| o.is_ok()));
    }
    let root = photos.get_photos_root().await.unwrap().unwrap();
    let scope = root.tree_event_scope_id();
    let seeded = photos.enumerate_events(&scope, None).await.unwrap();
    let [DriveEvent::CursorAdvanced { id: cursor }] = seeded.as_slice() else {
        panic!("seeding yields one cursor, got {seeded:?}");
    };

    let capabilities = get(&instance, "axion/v1/capabilities").await;
    assert!(
        capabilities["Axion"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f == "hidden-albums")
    );
    set_hidden(&instance, &private, true).await;

    // A client that knows nothing of hidden albums sees neither.
    let fresh = photos_client(&instance).await;
    let timeline = uids(fresh.enumerate_timeline().await.unwrap(), |i| i.uid);
    assert_eq!(timeline, std::slice::from_ref(&beach));
    assert_eq!(
        fresh.enumerate_album_node_uids().await.unwrap(),
        std::slice::from_ref(&trip)
    );
    // Hidden wins: the shown album lost the hidden photo.
    let in_trip = uids(fresh.enumerate_album(&trip).await.unwrap(), |i| i.uid);
    assert_eq!(in_trip, std::slice::from_ref(&beach));
    let children = fresh
        .drive_client()
        .enumerate_folder_children_node_uids(&root.uid)
        .await
        .unwrap();
    assert!(!children.contains(&private));
    assert!(!children.contains(&secret));

    // By ID it still opens, decrypted through the album's key.
    let in_private = uids(fresh.enumerate_album(&private).await.unwrap(), |i| i.uid);
    assert_eq!(in_private, std::slice::from_ref(&secret));
    assert_eq!(fresh.download_photo(&secret).await.unwrap(), content(1));
    let node = fresh.get_node(&secret).await.unwrap().unwrap();
    assert_eq!(node.name, "secret.jpg");
    assert_eq!(node.parent_uid.as_ref(), Some(&private));

    // A backup does not upload it into the timeline again.
    let duplicates = fresh
        .find_duplicates("secret.jpg", &content(1))
        .await
        .unwrap();
    assert_eq!(duplicates, std::slice::from_ref(&secret));

    // Followers of the event stream drop both.
    let events = photos.enumerate_events(&scope, Some(cursor)).await.unwrap();
    for uid in [&secret, &private] {
        let last = events
            .iter()
            .rev()
            .find(|e| matches!(e, DriveEvent::NodeUpdated { node_uid, .. } | DriveEvent::NodeDeleted { node_uid, .. } if node_uid == uid))
            .unwrap_or_else(|| panic!("no event for {uid}"));
        assert!(matches!(last, DriveEvent::NodeDeleted { .. }), "{last:?}");
    }

    // Axion lists it apart.
    let hidden = get(
        &instance,
        &format!(
            "axion/v1/photos/volumes/{}/albums/hidden",
            root.uid.volume_id
        ),
    )
    .await;
    let listed: Vec<&str> = hidden["Albums"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["LinkID"].as_str().unwrap())
        .collect();
    assert_eq!(listed, [private.link_id.to_string()]);
    assert_eq!(hidden["Albums"][0]["PhotoCount"], 1);

    // A hidden photo joins no album that is shown.
    let refused = fresh
        .add_photos_to_album(&trip, std::slice::from_ref(&secret))
        .await
        .unwrap();
    assert!(refused[0].1.is_err());

    // Shown again, it is back in the timeline, and new to event followers.
    let cursor = match photos
        .enumerate_events(&scope, Some(cursor))
        .await
        .unwrap()
        .last()
    {
        Some(
            DriveEvent::CursorAdvanced { id }
            | DriveEvent::NodeUpdated { id, .. }
            | DriveEvent::NodeDeleted { id, .. },
        ) => id.clone(),
        other => panic!("unexpected {other:?}"),
    };
    set_hidden(&instance, &private, false).await;
    let fresh = photos_client(&instance).await;
    let timeline = uids(fresh.enumerate_timeline().await.unwrap(), |i| i.uid);
    assert_eq!(timeline, [beach.clone(), secret.clone()]);
    assert_eq!(
        fresh.enumerate_album_node_uids().await.unwrap(),
        [private.clone(), trip.clone()]
    );
    assert_eq!(fresh.download_photo(&secret).await.unwrap(), content(1));
    let node = fresh.get_node(&secret).await.unwrap().unwrap();
    assert_eq!(node.parent_uid.as_ref(), Some(&root.uid));
    let events = photos
        .enumerate_events(&scope, Some(&cursor))
        .await
        .unwrap();
    assert!(
        events
            .iter()
            .any(|e| matches!(e, DriveEvent::NodeUpdated { node_uid, .. } if node_uid == &secret))
    );
}

#[tokio::test]
async fn the_trash_keeps_hidden_photos_apart() {
    let instance = Instance::start().await;
    instance.create_user("alice", PASSWORD).await;
    let photos = photos_client(&instance).await;
    let secret = upload(&photos, "secret.jpg", 1, 1_600_000_000).await;
    let plain = upload(&photos, "plain.jpg", 2, 1_700_000_000).await;
    let private = photos.create_album("Private").await.unwrap();
    photos
        .add_photos_to_album(&private, std::slice::from_ref(&secret))
        .await
        .unwrap();
    set_hidden(&instance, &private, true).await;

    let drive = photos.drive_client();
    let trashed = drive
        .trash_nodes(&[secret.clone(), plain.clone()])
        .await
        .unwrap();
    assert!(trashed.iter().all(|(_, o)| o.is_ok()), "{trashed:?}");
    let volume = &secret.volume_id;
    let listed = |trash: &Value| -> Vec<String> {
        trash["Trash"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|g| g["LinkIDs"].as_array().unwrap().clone())
            .map(|id| id.as_str().unwrap().to_owned())
            .collect()
    };
    let proton = get(&instance, &format!("drive/volumes/{volume}/trash")).await;
    assert_eq!(listed(&proton), [plain.link_id.to_string()]);
    let hidden = get(
        &instance,
        &format!("axion/v1/volumes/{volume}/trash/hidden"),
    )
    .await;
    assert_eq!(listed(&hidden), [secret.link_id.to_string()]);

    // Restored, it goes back into its hidden album, not the timeline.
    let restored = drive
        .restore_nodes(std::slice::from_ref(&secret))
        .await
        .unwrap();
    assert!(restored[0].1.is_ok(), "{restored:?}");
    assert!(
        photos_client(&instance)
            .await
            .enumerate_timeline()
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn deleting_a_hidden_album_shows_its_photos_again() {
    let instance = Instance::start().await;
    instance.create_user("alice", PASSWORD).await;
    let photos = photos_client(&instance).await;
    let secret = upload(&photos, "secret.jpg", 1, 1_600_000_000).await;
    let private = photos.create_album("Private").await.unwrap();
    let outcomes = photos
        .add_photos_to_album(&private, std::slice::from_ref(&secret))
        .await
        .unwrap();
    assert!(outcomes.iter().all(|(_, o)| o.is_ok()));
    set_hidden(&instance, &private, true).await;
    assert!(photos.enumerate_timeline().await.unwrap().is_empty());

    // A plain delete, as any Proton client sends it: the photo lives in
    // the album, yet the delete goes through and the photo is shown again.
    photos.delete_album(&private, false).await.unwrap();
    let fresh = photos_client(&instance).await;
    let timeline = uids(fresh.enumerate_timeline().await.unwrap(), |i| i.uid);
    assert_eq!(timeline, std::slice::from_ref(&secret));
    let node = fresh.get_node(&secret).await.unwrap().unwrap();
    assert_eq!(node.name, "secret.jpg");
    assert_eq!(fresh.download_photo(&secret).await.unwrap(), content(1));
    let hidden = get(
        &instance,
        &format!(
            "axion/v1/photos/volumes/{}/albums/hidden",
            private.volume_id
        ),
    )
    .await;
    assert_eq!(hidden["Albums"].as_array().map(Vec::len), Some(0));
}

#[tokio::test]
async fn skip_blocked_hides_what_it_can_and_names_the_rest() {
    let instance = Instance::start().await;
    instance.create_user("alice", PASSWORD).await;
    let photos = photos_client(&instance).await;
    let secret = upload(&photos, "secret.jpg", 1, 1_600_000_000).await;
    let linked = upload(&photos, "linked.jpg", 2, 1_600_000_100).await;
    let private = photos.create_album("Private").await.unwrap();
    let outcomes = photos
        .add_photos_to_album(&private, &[secret.clone(), linked.clone()])
        .await
        .unwrap();
    assert!(outcomes.iter().all(|(_, o)| o.is_ok()));
    photos
        .drive_client()
        .create_public_link(&linked, MemberRole::Viewer, None, None)
        .await
        .unwrap();

    let path = format!(
        "axion/v1/photos/volumes/{}/albums/{}/hidden",
        private.volume_id, private.link_id
    );
    let session = instance.sign_in("alice", PASSWORD).await.session;
    let refused = session
        .http()
        .put::<_, Value>(&path, &json!({ "Hidden": true }))
        .await;
    assert!(refused.is_err(), "all or nothing without SkipBlocked");

    let reply: Value = session
        .http()
        .put(&path, &json!({ "Hidden": true, "SkipBlocked": true }))
        .await
        .unwrap();
    assert_eq!(
        reply["Skipped"],
        json!([{ "LinkID": linked.link_id.to_string(), "Reason": "shared" }])
    );
    let fresh = photos_client(&instance).await;
    let timeline = uids(fresh.enumerate_timeline().await.unwrap(), |i| i.uid);
    assert_eq!(timeline, std::slice::from_ref(&linked));
    assert_eq!(fresh.download_photo(&secret).await.unwrap(), content(1));
}
