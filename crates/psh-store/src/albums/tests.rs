use psh_domain::Error;
use psh_domain::ids::LinkId;
use psh_domain::model::drive::{
    AlbumEntry, AlbumQuery, AlbumRename, AlbumSort, AlbumUpdate, Copy, Link, LinkType, NewAlbum,
    PhotoAttributes, PhotoCopy, PhotoTag, PhotoTransfer, RelatedPhotoCopy, Seal, TimelineQuery,
};
use psh_domain::ports::{AlbumStore, DriveStore, FileStore, PhotoStore, SharingStore, TrashStore};
use psh_domain::time::UnixTime;

use crate::files::tests::{Fixture, T0, fixture, hash, seal};
use crate::sql::{query, query_scalar};

const T1: UnixTime = UnixTime(T0.0 + 10);

fn new_album(n: u8) -> NewAlbum {
    NewAlbum {
        name: "album".into(),
        name_hash: hash(n),
        node_key: "key".into(),
        node_passphrase: "passphrase".into(),
        node_passphrase_signature: "signature".into(),
        signature_email: "alice@example.test".into(),
        node_hash_key: "album hash key".into(),
        xattr: None,
        locked: false,
    }
}

fn entry(photo: &LinkId, n: u8) -> AlbumEntry {
    AlbumEntry {
        link_id: photo.clone(),
        name: "name for the album".into(),
        name_hash: hash(n + 50),
        name_signature_email: "alice@example.test".into(),
        node_passphrase: "passphrase for the album".into(),
        node_passphrase_signature: None,
        signature_email: None,
        content_hash: hash(n + 150),
    }
}

fn by_capture(limit: usize) -> AlbumQuery {
    AlbumQuery {
        sort: AlbumSort::Captured,
        descending: true,
        limit,
        after: None,
        tag: None,
    }
}

impl Fixture {
    async fn album(&self, n: u8) -> LinkId {
        let id = LinkId::generate();
        self.store
            .create_album(&self.volume, &id, &new_album(n), T0)
            .await
            .unwrap();
        id
    }

    async fn photo_at(&self, n: u8, capture_time: i64, main: Option<&LinkId>) -> LinkId {
        let (link, revision) = self.draft(n).await;
        let seal = Seal {
            photo: Some(PhotoAttributes {
                capture_time: UnixTime(capture_time),
                content_hash: hash(n + 100),
                main_photo_link_id: main.cloned(),
                tags: Vec::new(),
            }),
            ..seal()
        };
        self.upload_sealed(&link, &revision, &[10], &seal)
            .await
            .unwrap();
        link
    }

    async fn album_ids(&self, album: &LinkId, query: AlbumQuery) -> (Vec<LinkId>, bool) {
        let (photos, more) = self
            .store
            .album_photos(&self.volume, album, &query)
            .await
            .unwrap();
        (photos.into_iter().map(|p| p.link_id).collect(), more)
    }
}

#[tokio::test]
async fn albums_are_listed_with_their_counts_and_names_may_repeat() {
    let f = fixture().await;
    let a = f.album(1).await;
    let b = f.album(1).await;
    let photo = f.photo_at(3, 100, None).await;
    let outcomes = f
        .store
        .add_to_album(&f.volume, &a, &[entry(&photo, 3)], T1)
        .await
        .unwrap();
    assert!(outcomes[0].1.is_ok());

    let (albums, more) = f.store.albums(&f.volume, None, 10, false).await.unwrap();
    assert!(!more);
    assert_eq!(albums.len(), 2);
    assert_eq!(albums[0].link_id, a);
    assert_eq!(albums[0].properties.photo_count, 1);
    assert_eq!(albums[0].properties.last_activity_at, T1);
    assert_eq!(albums[1].properties.photo_count, 0);

    let (first, more) = f.store.albums(&f.volume, None, 1, false).await.unwrap();
    assert!(more);
    let (second, more) = f
        .store
        .albums(&f.volume, Some(&first[0].link_id), 1, false)
        .await
        .unwrap();
    assert!(!more);
    assert_eq!(second[0].link_id, b);

    let album = f.file(&a).await;
    assert_eq!(album.kind, LinkType::Album);
    let props = album.folder.unwrap().album.unwrap();
    assert_eq!(props.photo_count, 1);
    let membership = f.file(&photo).await.file.unwrap().photo.unwrap().albums;
    assert_eq!(membership.len(), 1);
    assert_eq!(membership[0].album_id, a);
    assert_eq!(membership[0].name_hash, hash(53));
}

#[tokio::test]
async fn a_main_photo_needs_its_related_photos_alongside() {
    let f = fixture().await;
    let album = f.album(1).await;
    let main = f.photo_at(2, 100, None).await;
    let video = f.photo_at(3, 100, Some(&main)).await;

    let outcomes = f
        .store
        .add_to_album(&f.volume, &album, &[entry(&main, 2)], T1)
        .await
        .unwrap();
    match &outcomes[0].1 {
        Err(Error::MissingRelatedPhotos(missing)) => {
            assert_eq!(missing, std::slice::from_ref(&video))
        }
        other => panic!("expected missing related photos, got {other:?}"),
    }
    assert!(f.album_ids(&album, by_capture(10)).await.0.is_empty());

    let outcomes = f
        .store
        .add_to_album(&f.volume, &album, &[entry(&main, 2), entry(&video, 3)], T1)
        .await
        .unwrap();
    assert!(outcomes.iter().all(|(_, o)| o.is_ok()));
    let (photos, _) = f
        .store
        .album_photos(&f.volume, &album, &by_capture(10))
        .await
        .unwrap();
    assert_eq!(photos.len(), 1);
    assert_eq!(photos[0].link_id, main);
    assert_eq!(photos[0].name_hash, hash(52));
    assert_eq!(photos[0].related[0].link_id, video);

    let again = f
        .store
        .add_to_album(&f.volume, &album, &[entry(&video, 3)], T1)
        .await
        .unwrap();
    assert!(matches!(again[0].1, Err(Error::AlreadyExists(_))));
}

#[tokio::test]
async fn album_photos_page_by_capture_or_added_time() {
    let f = fixture().await;
    let album = f.album(1).await;
    let old = f.photo_at(2, 100, None).await;
    let new = f.photo_at(3, 300, None).await;
    let mid = f.photo_at(4, 200, None).await;
    for (photo, n, at) in [(&new, 3, T0), (&old, 2, T1), (&mid, 4, UnixTime(T1.0 + 1))] {
        f.store
            .add_to_album(&f.volume, &album, &[entry(photo, n)], at)
            .await
            .unwrap();
    }

    let (first, more) = f.album_ids(&album, by_capture(2)).await;
    assert_eq!(first, [new.clone(), mid.clone()]);
    assert!(more);
    let (rest, more) = f
        .album_ids(
            &album,
            AlbumQuery {
                after: Some(mid.clone()),
                ..by_capture(2)
            },
        )
        .await;
    assert_eq!(rest, std::slice::from_ref(&old));
    assert!(!more);

    let (added, _) = f
        .album_ids(
            &album,
            AlbumQuery {
                sort: AlbumSort::Added,
                descending: false,
                ..by_capture(10)
            },
        )
        .await;
    assert_eq!(added, [new.clone(), old.clone(), mid.clone()]);

    // Trashed photos leave the album listing and the count.
    f.store.trash_link(&f.volume, &old, T1).await.unwrap();
    assert_eq!(f.album_ids(&album, by_capture(10)).await.0, [new, mid]);
    let (albums, _) = f.store.albums(&f.volume, None, 10, false).await.unwrap();
    assert_eq!(albums[0].properties.photo_count, 2);
}

#[tokio::test]
async fn updates_check_the_cover_and_the_original_name() {
    let f = fixture().await;
    let album = f.album(1).await;
    let photo = f.photo_at(2, 100, None).await;
    let outsider = f.photo_at(3, 100, None).await;
    f.store
        .add_to_album(&f.volume, &album, &[entry(&photo, 2)], T1)
        .await
        .unwrap();

    let cover = |id: &LinkId| AlbumUpdate {
        cover_link_id: Some(id.clone()),
        ..AlbumUpdate::default()
    };
    let refused = f
        .store
        .update_album(&f.volume, &album, &cover(&outsider), T1)
        .await;
    assert!(matches!(refused, Err(Error::NotFound(_))));
    f.store
        .update_album(&f.volume, &album, &cover(&photo), T1)
        .await
        .unwrap();

    let rename = |original: u8| AlbumUpdate {
        rename: Some(AlbumRename {
            name: "renamed".into(),
            name_hash: hash(9),
            original_hash: Some(hash(original)),
            name_signature_email: "alice@example.test".into(),
        }),
        ..AlbumUpdate::default()
    };
    let stale = f
        .store
        .update_album(&f.volume, &album, &rename(7), T1)
        .await;
    assert!(matches!(stale, Err(Error::StaleState(_))));
    f.store
        .update_album(&f.volume, &album, &rename(1), T1)
        .await
        .unwrap();
    let link = f.file(&album).await;
    assert_eq!(link.name, "renamed");
    assert_eq!(
        link.folder.unwrap().album.unwrap().cover_link_id,
        Some(photo.clone())
    );

    // Removing the cover photo clears the cover.
    let outcomes = f
        .store
        .remove_from_album(&f.volume, &album, &[photo.clone(), outsider], T1)
        .await
        .unwrap();
    assert!(outcomes[0].1.is_ok());
    assert!(matches!(outcomes[1].1, Err(Error::NotFound(_))));
    let props = f.file(&album).await.folder.unwrap().album.unwrap();
    assert_eq!(props.cover_link_id, None);
    assert_eq!(props.photo_count, 0);
}

#[tokio::test]
async fn deleting_an_album_keeps_its_photos() {
    let f = fixture().await;
    let album = f.album(1).await;
    let photo = f.photo_at(2, 100, None).await;
    f.store
        .add_to_album(&f.volume, &album, &[entry(&photo, 2)], T1)
        .await
        .unwrap();
    f.store
        .delete_album(&f.volume, &album, false, T1)
        .await
        .unwrap();

    assert!(
        f.store
            .albums(&f.volume, None, 10, false)
            .await
            .unwrap()
            .0
            .is_empty()
    );
    let photo = f.file(&photo).await;
    assert!(photo.file.unwrap().photo.unwrap().albums.is_empty());
    let gone = f
        .store
        .links(&f.volume, std::slice::from_ref(&album))
        .await
        .unwrap();
    assert!(gone.is_empty());
}

#[tokio::test]
async fn tags_and_favorites() {
    let f = fixture().await;
    let main = f.photo_at(2, 100, None).await;
    let video = f.photo_at(3, 100, Some(&main)).await;
    let screenshot = PhotoTag::new(1).unwrap();

    f.store
        .add_tags(&f.volume, &main, &[screenshot], T1)
        .await
        .unwrap();
    let again = f.store.add_tags(&f.volume, &main, &[screenshot], T1).await;
    assert!(matches!(again, Err(Error::AlreadyExists(_))));

    let related = f.store.favorite(&f.volume, &main, T1).await.unwrap();
    assert_eq!(related, std::slice::from_ref(&video));
    let main_tags = f.file(&main).await.file.unwrap().photo.unwrap().tags;
    assert_eq!(main_tags, [PhotoTag::FAVORITE, screenshot]);
    let video_tags = f.file(&video).await.file.unwrap().photo.unwrap().tags;
    assert_eq!(video_tags, [PhotoTag::FAVORITE]);
    assert!(matches!(
        f.store.favorite(&f.volume, &video, T1).await,
        Err(Error::IncompatibleState(_))
    ));

    f.store
        .remove_tags(&f.volume, &main, &[PhotoTag::FAVORITE, screenshot], T1)
        .await
        .unwrap();
    assert!(
        f.file(&main)
            .await
            .file
            .unwrap()
            .photo
            .unwrap()
            .tags
            .is_empty()
    );
}

fn photo_copy(photo: &LinkId, album: &LinkId, related: &[&LinkId]) -> Copy {
    Copy {
        link_id: photo.clone(),
        target_parent_id: album.clone(),
        name: "name for the album".into(),
        name_hash: hash(200),
        node_passphrase: "passphrase for the album".into(),
        node_passphrase_signature: None,
        signature_email: None,
        name_signature_email: "alice@example.test".into(),
        photo: Some(PhotoCopy {
            content_hash: hash(201),
            related: related
                .iter()
                .enumerate()
                .map(|(i, id)| RelatedPhotoCopy {
                    link_id: (*id).clone(),
                    name: "related name".into(),
                    name_hash: hash(210 + i as u8),
                    node_passphrase: "related passphrase".into(),
                    content_hash: hash(220 + i as u8),
                })
                .collect(),
        }),
    }
}

fn transfer(photo: &LinkId, original_hash: String, n: u8) -> PhotoTransfer {
    PhotoTransfer {
        link_id: photo.clone(),
        name: "name for the timeline".into(),
        name_hash: hash(n),
        original_hash,
        node_passphrase: "passphrase for the timeline".into(),
        node_passphrase_signature: None,
        content_hash: hash(n + 1),
    }
}

impl Fixture {
    async fn make_photos_volume(&self) {
        query("UPDATE volumes SET type = 2 WHERE id = ?")
            .bind(self.volume.as_str())
            .execute(&self.store.pool)
            .await
            .unwrap();
    }

    async fn timeline_len(&self) -> usize {
        self.store
            .timeline(
                &self.volume,
                &TimelineQuery {
                    descending: true,
                    limit: 100,
                    after: None,
                    min_capture_time: None,
                    tag: None,
                },
            )
            .await
            .unwrap()
            .len()
    }

    /// The photos that live in `album` itself, main photos first.
    async fn album_children(&self, album: &LinkId) -> Vec<Link> {
        let ids: Vec<String> =
            query_scalar("SELECT id FROM links WHERE parent_id = ? ORDER BY seq")
                .bind(album.as_str())
                .fetch_all(&self.store.pool)
                .await
                .unwrap();
        let ids: Vec<LinkId> = ids.into_iter().map(LinkId::new).collect();
        self.store.links(&self.volume, &ids).await.unwrap()
    }
}

#[tokio::test]
async fn a_photo_copied_into_an_album_lives_there_until_moved_to_the_timeline() {
    let f = fixture().await;
    f.make_photos_volume().await;
    let album = f.album(1).await;
    let main = f.photo_at(2, 100, None).await;
    let video = f.photo_at(3, 100, Some(&main)).await;
    let copy = LinkId::generate();

    // The related photos go with their main photo.
    let alone = f
        .store
        .copy_link(
            &f.volume,
            &f.volume,
            &photo_copy(&main, &album, &[]),
            &copy,
            T1,
        )
        .await;
    match alone {
        Err(Error::MissingRelatedPhotos(missing)) => {
            assert_eq!(missing, std::slice::from_ref(&video))
        }
        other => panic!("expected missing related photos, got {other:?}"),
    }
    f.store
        .copy_link(
            &f.volume,
            &f.volume,
            &photo_copy(&main, &album, &[&video]),
            &copy,
            T1,
        )
        .await
        .unwrap();

    let (photos, _) = f
        .store
        .album_photos(&f.volume, &album, &by_capture(10))
        .await
        .unwrap();
    assert_eq!(photos.len(), 1);
    assert_eq!(photos[0].link_id, copy);
    assert!(photos[0].child_of_album);
    assert_eq!(photos[0].related.len(), 1);
    let children = f.album_children(&album).await;
    assert_eq!(children.len(), 2);
    let copied_video = children[1].id.clone();
    let photo = children[1].file.clone().unwrap().photo.unwrap();
    assert_eq!(photo.main_photo_link_id.as_ref(), Some(&copy));
    assert_eq!(photo.content_hash, hash(220));
    // Only the originals are on the timeline.
    assert_eq!(f.timeline_len().await, 1);

    // Deleting the album would lose the copy, so it is refused.
    match f.store.delete_album(&f.volume, &album, false, T1).await {
        Err(Error::AlbumHoldsOwnPhotos(photos)) => assert_eq!(photos, std::slice::from_ref(&copy)),
        other => panic!("expected the album to hold its own photos, got {other:?}"),
    }

    // Moving the copy into the timeline: stale hashes and a main photo
    // without its related photos fail their own outcomes.
    let stale = f
        .store
        .transfer_photos(
            &f.volume,
            &f.root,
            &[transfer(&copy, hash(99), 230)],
            "alice@example.test",
            None,
            T1,
        )
        .await
        .unwrap();
    assert!(matches!(stale[0].1, Err(Error::StaleState(_))));
    let alone = f
        .store
        .transfer_photos(
            &f.volume,
            &f.root,
            &[transfer(&copy, hash(200), 230)],
            "alice@example.test",
            None,
            T1,
        )
        .await
        .unwrap();
    assert!(matches!(alone[0].1, Err(Error::MissingRelatedPhotos(_))));
    let moved = f
        .store
        .transfer_photos(
            &f.volume,
            &f.root,
            &[
                transfer(&copy, hash(200), 230),
                transfer(&copied_video, hash(210), 232),
            ],
            "alice@example.test",
            None,
            T1,
        )
        .await
        .unwrap();
    assert!(moved.iter().all(|(_, o)| o.is_ok()), "{moved:?}");
    assert_eq!(f.timeline_len().await, 2);
    let moved = f.file(&copy).await;
    assert_eq!(moved.parent_id.as_ref(), Some(&f.root));
    assert_eq!(moved.name_hash, Some(hash(230)));
    assert_eq!(moved.file.unwrap().photo.unwrap().content_hash, hash(231));

    // Still in the album, but no longer its own.
    let (photos, _) = f
        .store
        .album_photos(&f.volume, &album, &by_capture(10))
        .await
        .unwrap();
    assert!(!photos[0].child_of_album);
    f.store
        .delete_album(&f.volume, &album, false, T1)
        .await
        .unwrap();
    assert_eq!(f.timeline_len().await, 2);
}

#[tokio::test]
async fn deleting_an_album_with_its_photos_deletes_the_copies_in_it() {
    let f = fixture().await;
    f.make_photos_volume().await;
    let album = f.album(1).await;
    let photo = f.photo_at(2, 100, None).await;
    let copy = LinkId::generate();
    f.store
        .copy_link(
            &f.volume,
            &f.volume,
            &photo_copy(&photo, &album, &[]),
            &copy,
            T1,
        )
        .await
        .unwrap();
    f.store
        .delete_album(&f.volume, &album, true, T1)
        .await
        .unwrap();
    assert!(f.store.links(&f.volume, &[copy]).await.unwrap().is_empty());
    assert_eq!(f.timeline_len().await, 1);
}

#[tokio::test]
async fn photos_are_copied_only_onto_a_photos_volume() {
    let f = fixture().await;
    let album = f.album(1).await;
    let photo = f.photo_at(2, 100, None).await;
    let refused = f
        .store
        .copy_link(
            &f.volume,
            &f.volume,
            &photo_copy(&photo, &album, &[]),
            &LinkId::generate(),
            T1,
        )
        .await;
    assert!(matches!(refused, Err(Error::IncompatibleState(_))));
}

#[tokio::test]
async fn a_photo_names_the_active_albums_that_hold_it() {
    let f = fixture().await;
    let first = f.album(1).await;
    let second = f.album(2).await;
    let photo = f.photo_at(3, 100, None).await;
    for album in [&first, &second] {
        f.store
            .add_to_album(&f.volume, album, &[entry(&photo, 3)], T1)
            .await
            .unwrap();
    }
    let inclusions = f.store.album_inclusions(&f.volume, &photo).await.unwrap();
    let albums: Vec<&LinkId> = inclusions.iter().map(|(album, _)| album).collect();
    assert_eq!(albums, [&first, &second]);
    assert_eq!(inclusions[0].1.name_hash, hash(53));
    assert_eq!(inclusions[0].1.node_passphrase, "passphrase for the album");

    f.store.trash_link(&f.volume, &first, T1).await.unwrap();
    let inclusions = f.store.album_inclusions(&f.volume, &photo).await.unwrap();
    assert_eq!(inclusions.len(), 1);
    assert_eq!(inclusions[0].0, second);
}

mod hidden;
