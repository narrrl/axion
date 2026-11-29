//! Shared albums through `ProtonPhotosClient`: an owner shares an album and
//! a member lists it and its photos.
//!
//! proton-drive-rs 0.12.11 cannot decrypt an album another user shares (see
//! FINDINGS.md), so saving its photos — the cross-volume copy, then
//! `transfer-multiple` and the album delete that names photos living only
//! in the album — runs in the ignored test below, which passes against the
//! SDK fix; the canary fails once the pinned SDK carries it.

use proton_drive_rs::proton_sdk::error::ProtonError;
use proton_drive_rs::proton_sdk::ids::NodeUid;
use proton_drive_rs::{MemberRole, PhotoUploadMetadata, ProtonPhotosClient};
use psh_conformance::Instance;

const PASSWORD: &str = "correct horse battery staple";

async fn photos(instance: &Instance, user: &str) -> ProtonPhotosClient {
    instance.create_user(user, PASSWORD).await;
    ProtonPhotosClient::from_drive_client(instance.drive(user, PASSWORD).await)
}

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

async fn upload(photos: &ProtonPhotosClient, name: &str, seed: u8, at: i64) -> NodeUid {
    photos
        .upload_photo(
            name,
            "image/jpeg",
            &content(10_000, seed),
            PhotoUploadMetadata {
                capture_time: Some(at),
                ..PhotoUploadMetadata::default()
            },
        )
        .await
        .unwrap()
}

async fn accept_all(member: &ProtonPhotosClient) {
    let drive = member.drive_client();
    for invitation in drive.list_incoming_invitations().await.unwrap() {
        drive
            .accept_invitation(&invitation.invitation_id)
            .await
            .unwrap();
    }
}

/// Alice's album "Summer" holding one photo, shared with Bob as a viewer.
async fn shared_album(
    instance: &Instance,
) -> (ProtonPhotosClient, ProtonPhotosClient, NodeUid, NodeUid) {
    let alice = photos(instance, "alice").await;
    let bob = photos(instance, "bob").await;
    let beach = upload(&alice, "beach.jpg", 1, 1_600_000_000).await;
    let album = alice.create_album("Summer").await.unwrap();
    for (_, outcome) in alice
        .add_photos_to_album(&album, std::slice::from_ref(&beach))
        .await
        .unwrap()
    {
        outcome.unwrap();
    }
    alice
        .drive_client()
        .share_node(&album, &[(BOB.into(), MemberRole::Viewer)], None)
        .await
        .unwrap();
    accept_all(&bob).await;
    (alice, bob, album, beach)
}

const BOB: &str = "bob@conformance.test";

#[tokio::test]
async fn a_member_lists_a_shared_album_and_its_photos() {
    let instance = Instance::start().await;
    let (alice, bob, album, beach) = shared_album(&instance).await;

    assert_eq!(
        bob.enumerate_shared_with_me_album_uids().await.unwrap(),
        std::slice::from_ref(&album)
    );
    assert_eq!(
        bob.enumerate_shared_with_me_node_uids().await.unwrap(),
        std::slice::from_ref(&album)
    );
    // Only albums: a shared folder is not listed there.
    assert!(
        alice
            .enumerate_shared_with_me_album_uids()
            .await
            .unwrap()
            .is_empty()
    );

    let items = bob.enumerate_album(&album).await.unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].uid, beach);
    assert_eq!(items[0].capture_time, 1_600_000_000);

    // The album lends its photos; the member cannot change it.
    let added = bob
        .add_photos_to_album(&album, std::slice::from_ref(&beach))
        .await;
    assert!(
        added.is_err() || added.unwrap().iter().all(|(_, outcome)| outcome.is_err()),
        "a viewer added to the album"
    );

    // Once Alice stops sharing it, Bob reads nothing.
    let members = alice
        .drive_client()
        .list_share_members(&album)
        .await
        .unwrap();
    alice
        .drive_client()
        .remove_member(&members[0])
        .await
        .unwrap();
    assert!(
        bob.enumerate_shared_with_me_album_uids()
            .await
            .unwrap()
            .is_empty()
    );
    assert!(bob.enumerate_album(&album).await.is_err());
}

#[tokio::test]
#[ignore = "needs proton-drive-rs after 0.12.11, which opens albums another user shares; see FINDINGS.md"]
async fn a_member_saves_photos_from_a_shared_album() {
    let instance = Instance::start().await;
    let (_alice, bob, _album, beach) = shared_album(&instance).await;
    assert_eq!(
        bob.download_photo(&beach).await.unwrap(),
        content(10_000, 1)
    );

    // Adding the photo to an own album copies it into that album, outside
    // the timeline.
    let own = bob.create_album("Copied").await.unwrap();
    for (_, outcome) in bob
        .add_photos_to_album(&own, std::slice::from_ref(&beach))
        .await
        .unwrap()
    {
        outcome.unwrap();
    }
    assert!(bob.enumerate_timeline().await.unwrap().is_empty());
    assert_eq!(bob.enumerate_album(&own).await.unwrap().len(), 1);

    // Deleting that album refuses with 200302 until the SDK moves the copy
    // into the timeline (`transfer-multiple`), then deletes it.
    bob.delete_album_saving_photos(&own).await.unwrap();
    let timeline = bob.enumerate_timeline().await.unwrap();
    assert_eq!(timeline.len(), 1);
    assert_ne!(timeline[0].uid, beach);
    assert_eq!(
        bob.download_photo(&timeline[0].uid).await.unwrap(),
        content(10_000, 1)
    );

    // Saving the same photo to the timeline again copies it onto Bob's own
    // volume under the same name, which is now taken.
    let outcomes = bob
        .save_photos_to_timeline(std::slice::from_ref(&beach))
        .await
        .unwrap();
    assert_eq!(outcomes.len(), 1);
    assert!(outcomes[0].1.is_err());
    assert_eq!(bob.enumerate_timeline().await.unwrap().len(), 1);
}

/// What the SDK answers when Bob opens a photo of Alice's shared album.
#[tokio::test]
async fn the_sdk_cannot_yet_open_a_photo_of_a_shared_album() {
    let instance = Instance::start().await;
    let (_alice, bob, _album, beach) = shared_album(&instance).await;
    match bob.download_photo(&beach).await {
        Err(ProtonError::InvalidOperation(message)) => {
            assert!(message.contains("missing key"), "{message}")
        }
        Ok(_) => panic!("the SDK opens shared albums now: drop this test and run the ignored one"),
        Err(other) => panic!("unexpected error {other:?}"),
    }
}
