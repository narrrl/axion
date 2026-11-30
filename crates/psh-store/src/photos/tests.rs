use psh_domain::Error;
use psh_domain::ids::LinkId;
use psh_domain::model::drive::{
    LinkState, PhotoAttributes, PhotoTag, Seal, TimelinePhoto, TimelineQuery,
};
use psh_domain::ports::{FileStore, PhotoStore, TrashStore};
use psh_domain::time::UnixTime;

use crate::files::tests::{Fixture, T0, fixture, hash, seal};

fn photo(capture_time: i64, n: u8, tags: &[u8]) -> PhotoAttributes {
    PhotoAttributes {
        capture_time: UnixTime(capture_time),
        content_hash: hash(n + 100),
        main_photo_link_id: None,
        tags: tags
            .iter()
            .map(|t| PhotoTag::new(i64::from(*t)).unwrap())
            .collect(),
    }
}

fn photo_seal(photo: PhotoAttributes) -> Seal {
    Seal {
        photo: Some(photo),
        ..seal()
    }
}

impl Fixture {
    /// Upload photo `n` with `attributes`.
    async fn photo(&self, n: u8, attributes: PhotoAttributes) -> LinkId {
        let (link, revision) = self.draft(n).await;
        self.upload_sealed(&link, &revision, &[10], &photo_seal(attributes))
            .await
            .unwrap();
        link
    }

    async fn timeline(&self, query: TimelineQuery) -> Vec<TimelinePhoto> {
        self.store.timeline(&self.volume, &query).await.unwrap()
    }
}

fn newest_first(limit: usize) -> TimelineQuery {
    TimelineQuery {
        descending: true,
        limit,
        after: None,
        min_capture_time: None,
        tag: None,
    }
}

fn ids(photos: &[TimelinePhoto]) -> Vec<LinkId> {
    photos.iter().map(|p| p.link_id.clone()).collect()
}

#[tokio::test]
async fn the_timeline_pages_by_capture_time_then_upload_order() {
    let f = fixture().await;
    let a = f.photo(1, photo(300, 1, &[])).await;
    let b = f.photo(2, photo(100, 2, &[])).await;
    let c = f.photo(3, photo(300, 3, &[])).await;
    let d = f.photo(4, photo(200, 4, &[])).await;
    // A file without photo attributes is not on the timeline.
    let (plain, revision) = f.draft(5).await;
    f.upload(&plain, &revision, &[10]).await;

    let first = f.timeline(newest_first(2)).await;
    assert_eq!(ids(&first), [c.clone(), a.clone()]);
    assert_eq!(first[0].capture_time, UnixTime(300));
    assert_eq!(first[0].name_hash, hash(3));
    assert_eq!(first[0].content_hash, hash(103));

    let second = f
        .timeline(TimelineQuery {
            after: Some(a.clone()),
            ..newest_first(2)
        })
        .await;
    assert_eq!(ids(&second), [d.clone(), b.clone()]);
    let last = f
        .timeline(TimelineQuery {
            after: Some(b.clone()),
            ..newest_first(2)
        })
        .await;
    assert!(last.is_empty());

    let oldest = f
        .timeline(TimelineQuery {
            descending: false,
            ..newest_first(10)
        })
        .await;
    assert_eq!(ids(&oldest), [b, d.clone(), a.clone(), c.clone()]);

    let recent = f
        .timeline(TimelineQuery {
            min_capture_time: Some(UnixTime(200)),
            ..newest_first(10)
        })
        .await;
    assert_eq!(ids(&recent), [c, a, d]);
}

#[tokio::test]
async fn trashed_photos_leave_the_timeline_but_still_anchor_a_page() {
    let f = fixture().await;
    let a = f.photo(1, photo(300, 1, &[])).await;
    let b = f.photo(2, photo(200, 2, &[])).await;
    f.store.trash_link(&f.volume, &a, T0).await.unwrap();

    assert_eq!(
        ids(&f.timeline(newest_first(10)).await),
        std::slice::from_ref(&b)
    );
    let after_trashed = f
        .timeline(TimelineQuery {
            after: Some(a),
            ..newest_first(10)
        })
        .await;
    assert_eq!(ids(&after_trashed), [b]);

    let unknown = f
        .store
        .timeline(
            &f.volume,
            &TimelineQuery {
                after: Some(LinkId::generate()),
                ..newest_first(10)
            },
        )
        .await;
    assert!(matches!(unknown, Err(Error::NotFound(_))));
}

#[tokio::test]
async fn tags_add_up_across_revisions_and_filter_the_timeline() {
    let f = fixture().await;
    let a = f.photo(1, photo(300, 1, &[2])).await;
    let b = f.photo(2, photo(200, 2, &[0, 5])).await;

    let favorites = f
        .timeline(TimelineQuery {
            tag: Some(PhotoTag::FAVORITE),
            ..newest_first(10)
        })
        .await;
    assert_eq!(ids(&favorites), std::slice::from_ref(&b));
    assert_eq!(
        favorites[0].tags,
        [PhotoTag::new(0).unwrap(), PhotoTag::new(5).unwrap()]
    );

    // A new revision moves the capture time and adds its tags.
    let file = f.file(&a).await;
    let current = file.file.unwrap().active_revision.unwrap().id;
    let revision = psh_domain::ids::RevisionId::generate();
    f.store
        .create_revision(
            &f.volume,
            &a,
            &psh_domain::model::drive::NewRevision {
                visitor_session: None,
                id: revision.clone(),
                current,
                client_uid: None,
                intended_size: None,
            },
            T0,
        )
        .await
        .unwrap();
    f.upload_sealed(&a, &revision, &[10], &photo_seal(photo(100, 1, &[0])))
        .await
        .unwrap();

    let all = f.timeline(newest_first(10)).await;
    assert_eq!(ids(&all), [b, a.clone()]);
    let details = f.file(&a).await.file.unwrap().photo.unwrap();
    assert_eq!(details.capture_time, UnixTime(100));
    assert_eq!(
        details.tags,
        [PhotoTag::new(0).unwrap(), PhotoTag::new(2).unwrap()]
    );
}

#[tokio::test]
async fn related_photos_hang_off_their_main_photo() {
    let f = fixture().await;
    let main = f.photo(1, photo(300, 1, &[3])).await;
    let video = f
        .photo(
            2,
            PhotoAttributes {
                main_photo_link_id: Some(main.clone()),
                ..photo(300, 2, &[2])
            },
        )
        .await;

    let timeline = f.timeline(newest_first(10)).await;
    assert_eq!(ids(&timeline), std::slice::from_ref(&main));
    assert_eq!(timeline[0].related.len(), 1);
    assert_eq!(timeline[0].related[0].link_id, video);
    assert_eq!(timeline[0].related[0].name_hash, hash(2));

    let details = f.file(&main).await.file.unwrap().photo.unwrap();
    assert_eq!(details.related_photo_link_ids, std::slice::from_ref(&video));
    let details = f.file(&video).await.file.unwrap().photo.unwrap();
    assert_eq!(details.main_photo_link_id, Some(main.clone()));

    // No chains: neither a related photo nor a main photo with related
    // photos can be on the other side.
    let (third, revision) = f.draft(3).await;
    let chained = PhotoAttributes {
        main_photo_link_id: Some(video.clone()),
        ..photo(300, 3, &[])
    };
    let refused = f
        .upload_sealed(&third, &revision, &[10], &photo_seal(chained))
        .await;
    assert!(matches!(refused, Err(Error::IncompatibleState(_))));

    let (fourth, revision) = f.draft(4).await;
    let unknown = PhotoAttributes {
        main_photo_link_id: Some(LinkId::generate()),
        ..photo(300, 4, &[])
    };
    let refused = f
        .upload_sealed(&fourth, &revision, &[10], &photo_seal(unknown))
        .await;
    assert!(matches!(refused, Err(Error::NotFound(_))));
}

#[tokio::test]
async fn duplicates_report_drafts_and_active_photos_by_name_hash() {
    let f = fixture().await;
    let active = f.photo(1, photo(300, 1, &[])).await;
    let (draft, draft_revision) = f.draft(2).await;
    let trashed = f.photo(3, photo(300, 3, &[])).await;
    f.store.trash_link(&f.volume, &trashed, T0).await.unwrap();

    let found = f
        .store
        .duplicates(&f.volume, &[hash(1), hash(2), hash(3), hash(9)])
        .await
        .unwrap();
    assert_eq!(found.len(), 2);
    assert_eq!(found[0].link_id, active);
    assert_eq!(found[0].state, LinkState::Active);
    assert_eq!(found[0].content_hash.as_deref(), Some(hash(101).as_str()));
    assert!(found[0].revision_id.is_some());
    assert_eq!(found[0].client_uid, None);

    assert_eq!(found[1].link_id, draft);
    assert_eq!(found[1].state, LinkState::Draft);
    assert_eq!(found[1].content_hash, None);
    assert_eq!(found[1].revision_id, Some(draft_revision));
    assert!(found[1].client_uid.is_some());
}
