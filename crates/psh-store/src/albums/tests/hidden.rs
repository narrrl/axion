//! Hidden albums: photos move into them and back, and every listing but
//! the hidden ones leaves them out.

use psh_domain::ids::{EventId, ShareId};
use psh_domain::model::drive::{EventType, HideBlock, SkippedPhoto, TrashedLink};
use psh_domain::model::sharing::{NewShare, ShareKeyPackets};
use psh_domain::ports::AccountStore;

use super::*;

const T2: UnixTime = UnixTime(T0.0 + 20);

impl Fixture {
    async fn link(&self, id: &LinkId) -> Link {
        self.store
            .links(&self.volume, std::slice::from_ref(id))
            .await
            .unwrap()
            .remove(0)
    }

    async fn album_list(&self, hidden: bool) -> Vec<LinkId> {
        let (albums, _) = self
            .store
            .albums(&self.volume, None, 10, hidden)
            .await
            .unwrap();
        albums.into_iter().map(|a| a.link_id).collect()
    }

    async fn share_link(&self, link: &LinkId) -> psh_domain::Result<()> {
        let address = self.store.addresses(&self.user).await.unwrap().remove(0);
        self.store
            .create_share(
                &NewShare {
                    id: ShareId::generate(),
                    volume_id: self.volume.clone(),
                    root_link_id: link.clone(),
                    address_id: address.id,
                    address_key_id: address.keys[0].id.clone(),
                    creator_email: address.email,
                    armored_key: "k".into(),
                    passphrase: "p".into(),
                    passphrase_signature: "s".into(),
                    key_packets: ShareKeyPackets {
                        passphrase: "a".into(),
                        name: "b".into(),
                    },
                },
                T1,
            )
            .await
    }

    async fn cursor(&self) -> EventId {
        self.store
            .latest_event(&self.volume)
            .await
            .unwrap()
            .unwrap()
    }

    async fn hide(&self, album: &LinkId, hidden: bool) {
        self.store
            .set_album_hidden(&self.volume, album, hidden, false, T2)
            .await
            .unwrap();
    }

    async fn add(&self, album: &LinkId, photo: &LinkId, n: u8) {
        let outcomes = self
            .store
            .add_to_album(&self.volume, album, &[entry(photo, n)], T1)
            .await
            .unwrap();
        assert!(outcomes[0].1.is_ok(), "{outcomes:?}");
    }
}

fn ids(links: Vec<TrashedLink>) -> Vec<LinkId> {
    links.into_iter().map(|l| l.link_id).collect()
}

#[tokio::test]
async fn a_hidden_album_takes_its_photos_out_of_the_timeline_and_gives_them_back() {
    let f = fixture().await;
    f.make_photos_volume().await;
    let hidden = f.album(1).await;
    let shown = f.album(2).await;
    let photo = f.photo_at(3, 100, None).await;
    f.add(&hidden, &photo, 3).await;
    f.add(&shown, &photo, 3).await;
    let cursor = f.cursor().await;

    f.hide(&hidden, true).await;
    // The photo lives in the album now, under its album entry.
    let link = f.link(&photo).await;
    assert_eq!(link.parent_id.as_ref(), Some(&hidden));
    assert_eq!(link.name_hash, Some(hash(53)));
    assert_eq!(link.node_passphrase, "passphrase for the album");
    assert_eq!(f.timeline_len().await, 0);
    assert_eq!(f.album_list(false).await, std::slice::from_ref(&shown));
    assert_eq!(f.album_list(true).await, std::slice::from_ref(&hidden));
    let (children, _) = f
        .store
        .children(&f.volume, &f.root, None, 10)
        .await
        .unwrap();
    assert!(!children.contains(&hidden));
    // Hidden wins: the album that is shown lost it.
    assert!(f.album_ids(&shown, by_capture(10)).await.0.is_empty());
    assert_eq!(
        f.album_ids(&hidden, by_capture(10)).await.0,
        std::slice::from_ref(&photo)
    );
    // Its timeline name still counts as taken.
    let duplicates = f.store.duplicates(&f.volume, &[hash(3)]).await.unwrap();
    assert_eq!(duplicates.len(), 1);
    assert_eq!(duplicates[0].link_id, photo);
    assert_eq!(duplicates[0].name_hash, hash(3));
    // Events record what is hidden.
    let (events, _) = f
        .store
        .events_after(&f.volume, &cursor, 50)
        .await
        .unwrap()
        .unwrap();
    for id in [&photo, &hidden] {
        let event = events.iter().rev().find(|e| &e.link_id == id).unwrap();
        assert!(event.is_hidden, "{id:?}");
    }
    assert!(events.iter().any(|e| e.link_id == shown && !e.is_hidden));

    // Again changes nothing.
    let cursor = f.cursor().await;
    f.hide(&hidden, true).await;
    assert_eq!(f.cursor().await, cursor);

    f.hide(&hidden, false).await;
    let link = f.link(&photo).await;
    assert_eq!(link.parent_id.as_ref(), Some(&f.root));
    assert_eq!(link.name_hash, Some(hash(3)));
    assert_eq!(f.timeline_len().await, 1);
    assert_eq!(
        f.album_ids(&hidden, by_capture(10)).await.0,
        std::slice::from_ref(&photo)
    );
    assert!(f.album_ids(&shown, by_capture(10)).await.0.is_empty());
    assert_eq!(f.album_list(false).await.len(), 2);
    let (events, _) = f
        .store
        .events_after(&f.volume, &cursor, 50)
        .await
        .unwrap()
        .unwrap();
    let event = events.iter().find(|e| e.link_id == photo).unwrap();
    assert!(!event.is_hidden);
    assert_eq!(event.kind, EventType::Create);
}

#[tokio::test]
async fn adding_to_a_hidden_album_hides_and_removing_shows() {
    let f = fixture().await;
    f.make_photos_volume().await;
    let hidden = f.album(1).await;
    let shown = f.album(2).await;
    f.hide(&hidden, true).await;
    let main = f.photo_at(3, 100, None).await;
    let video = f.photo_at(4, 100, Some(&main)).await;
    let outcomes = f
        .store
        .add_to_album(&f.volume, &hidden, &[entry(&main, 3), entry(&video, 4)], T1)
        .await
        .unwrap();
    assert!(outcomes.iter().all(|(_, o)| o.is_ok()), "{outcomes:?}");
    for photo in [&main, &video] {
        assert_eq!(f.link(photo).await.parent_id.as_ref(), Some(&hidden));
    }
    assert_eq!(f.timeline_len().await, 0);

    // A hidden photo joins no album that is shown.
    let outcomes = f
        .store
        .add_to_album(&f.volume, &shown, &[entry(&main, 3), entry(&video, 4)], T1)
        .await
        .unwrap();
    assert!(
        matches!(outcomes[0].1, Err(Error::IncompatibleState(_))),
        "{outcomes:?}"
    );
    // Nor does it move out of its album any other way.
    let outcomes = f
        .store
        .transfer_photos(
            &f.volume,
            &f.root,
            &[transfer(&main, hash(53), 3)],
            "alice@example.test",
            None,
            T2,
        )
        .await
        .unwrap();
    assert!(
        matches!(outcomes[0].1, Err(Error::IncompatibleState(_))),
        "{outcomes:?}"
    );

    let outcomes = f
        .store
        .remove_from_album(&f.volume, &hidden, &[main.clone(), video.clone()], T2)
        .await
        .unwrap();
    assert!(outcomes.iter().all(|(_, o)| o.is_ok()), "{outcomes:?}");
    for photo in [&main, &video] {
        assert_eq!(f.link(photo).await.parent_id.as_ref(), Some(&f.root));
    }
    assert_eq!(f.timeline_len().await, 1);
}

#[tokio::test]
async fn a_photo_in_two_hidden_albums_stays_hidden_until_both_are_shown() {
    let f = fixture().await;
    f.make_photos_volume().await;
    let first = f.album(1).await;
    let second = f.album(2).await;
    let photo = f.photo_at(3, 100, None).await;
    // Hiding one album takes its photos out of the shown ones, so a photo
    // gets into two hidden albums by being added to them while hidden.
    for album in [&first, &second] {
        f.hide(album, true).await;
    }
    for album in [&first, &second] {
        f.add(album, &photo, 3).await;
    }
    assert_eq!(f.link(&photo).await.parent_id.as_ref(), Some(&first));
    f.hide(&first, false).await;
    assert_eq!(f.link(&photo).await.parent_id.as_ref(), Some(&second));
    assert_eq!(f.timeline_len().await, 0);
    f.hide(&second, false).await;
    assert_eq!(f.link(&photo).await.parent_id.as_ref(), Some(&f.root));
    assert_eq!(f.timeline_len().await, 1);
}

#[tokio::test]
async fn deleting_a_hidden_album_shows_its_photos_again() {
    let f = fixture().await;
    f.make_photos_volume().await;
    let first = f.album(1).await;
    let second = f.album(2).await;
    let alone = f.photo_at(3, 100, None).await;
    let shared = f.photo_at(4, 100, None).await;
    for album in [&first, &second] {
        f.hide(album, true).await;
    }
    f.add(&first, &alone, 3).await;
    f.add(&first, &shared, 4).await;
    f.add(&second, &shared, 5).await;
    assert_eq!(f.timeline_len().await, 0);

    f.store
        .delete_album(&f.volume, &first, false, T2)
        .await
        .unwrap();
    // Back in the timeline under its old name, or in the other hidden album.
    let link = f.link(&alone).await;
    assert_eq!(link.parent_id.as_ref(), Some(&f.root));
    assert_eq!(link.name_hash, Some(hash(3)));
    assert_eq!(f.link(&shared).await.parent_id.as_ref(), Some(&second));
    assert_eq!(f.timeline_len().await, 1);
    assert_eq!(f.album_list(true).await, std::slice::from_ref(&second));

    // Deleting the last one shows the rest.
    f.store
        .delete_album(&f.volume, &second, false, T2)
        .await
        .unwrap();
    assert_eq!(f.link(&shared).await.parent_id.as_ref(), Some(&f.root));
    assert_eq!(f.timeline_len().await, 2);
}

#[tokio::test]
async fn hidden_and_shared_exclude_each_other() {
    let f = fixture().await;
    f.make_photos_volume().await;
    let album = f.album(1).await;
    let photo = f.photo_at(3, 100, None).await;
    f.add(&album, &photo, 3).await;
    f.share_link(&photo).await.unwrap();
    let refused = f
        .store
        .set_album_hidden(&f.volume, &album, true, false, T2)
        .await;
    assert!(
        matches!(refused, Err(Error::IncompatibleState(_))),
        "{refused:?}"
    );
    assert_eq!(f.link(&photo).await.parent_id.as_ref(), Some(&f.root));

    let other = f.album(2).await;
    f.hide(&other, true).await;
    let refused = f.share_link(&other).await;
    assert!(
        matches!(refused, Err(Error::IncompatibleState(_))),
        "{refused:?}"
    );
}

#[tokio::test]
async fn skip_blocked_hides_the_rest_and_leaves_shared_photos_in_the_timeline() {
    let f = fixture().await;
    f.make_photos_volume().await;
    let album = f.album(1).await;
    let shared = f.photo_at(3, 100, None).await;
    let plain = f.photo_at(4, 200, None).await;
    f.add(&album, &shared, 3).await;
    f.add(&album, &plain, 4).await;
    f.share_link(&shared).await.unwrap();

    let skipped = f
        .store
        .set_album_hidden(&f.volume, &album, true, true, T2)
        .await
        .unwrap();
    assert_eq!(
        skipped,
        vec![SkippedPhoto {
            link_id: shared.clone(),
            reason: HideBlock::Shared,
        }]
    );
    assert_eq!(f.link(&plain).await.parent_id.as_ref(), Some(&album));
    assert_eq!(f.link(&shared).await.parent_id.as_ref(), Some(&f.root));
    let members = f
        .store
        .album_photos(&f.volume, &album, &by_capture(10))
        .await
        .unwrap();
    let members: Vec<LinkId> = members.0.into_iter().map(|p| p.link_id).collect();
    assert_eq!(members, vec![plain.clone()]);
    assert_eq!(f.album_list(true).await, vec![album]);
}

#[tokio::test]
async fn skip_blocked_leaves_a_photo_whose_name_the_album_holds() {
    let f = fixture().await;
    f.make_photos_volume().await;
    let album = f.album(1).await;
    let first = f.photo_at(3, 100, None).await;
    let second = f.photo_at(4, 200, None).await;
    f.add(&album, &first, 3).await;
    f.add(&album, &second, 4).await;
    // A photo already living in the album holds the name `second` would
    // take there.
    let blocker = f.photo_at(5, 300, None).await;
    query("UPDATE links SET parent_id = ?, name_hash = ? WHERE id = ?")
        .bind(album.as_str())
        .bind(entry(&second, 4).name_hash)
        .bind(blocker.as_str())
        .execute(&f.store.pool)
        .await
        .unwrap();

    let skipped = f
        .store
        .set_album_hidden(&f.volume, &album, true, true, T2)
        .await
        .unwrap();
    assert_eq!(
        skipped,
        vec![SkippedPhoto {
            link_id: second.clone(),
            reason: HideBlock::NameConflict,
        }]
    );
    assert_eq!(f.link(&first).await.parent_id.as_ref(), Some(&album));
    assert_eq!(f.link(&second).await.parent_id.as_ref(), Some(&f.root));
    let kept: Option<i64> = query_scalar("SELECT 1 FROM timeline_entries WHERE photo_id = ?")
        .bind(second.as_str())
        .fetch_optional(&f.store.pool)
        .await
        .unwrap();
    assert_eq!(kept, None, "the rolled-back photo keeps no timeline entry");
}

#[tokio::test]
async fn hidden_trash_is_listed_apart_and_survives_emptying() {
    let f = fixture().await;
    f.make_photos_volume().await;
    let album = f.album(1).await;
    let hidden = f.photo_at(3, 100, None).await;
    let shown = f.photo_at(4, 100, None).await;
    f.add(&album, &hidden, 3).await;
    f.hide(&album, true).await;
    for photo in [&hidden, &shown] {
        f.store.trash_link(&f.volume, photo, T2).await.unwrap();
    }
    assert_eq!(
        ids(f.store.trashed(&f.volume, 0, 10, false).await.unwrap()),
        std::slice::from_ref(&shown)
    );
    assert_eq!(
        ids(f.store.trashed(&f.volume, 0, 10, true).await.unwrap()),
        std::slice::from_ref(&hidden)
    );
    assert_eq!(f.store.empty_trash(&f.volume, T2).await.unwrap(), 1);
    assert_eq!(
        ids(f.store.trashed(&f.volume, 0, 10, true).await.unwrap()),
        std::slice::from_ref(&hidden)
    );
    // Restored, it is back in its hidden album.
    f.store.restore_link(&f.volume, &hidden, T2).await.unwrap();
    assert_eq!(f.link(&hidden).await.parent_id.as_ref(), Some(&album));
    assert_eq!(f.timeline_len().await, 0);
}
