use psh_domain::Error;
use psh_domain::ids::BlockId;
use psh_domain::model::extensions::SearchIndexWrite;
use psh_domain::ports::{AccountStore, FileStore, SearchIndexStore};
use psh_domain::time::UnixTime;

use crate::files::tests::{T0, fixture};

const T1: UnixTime = UnixTime(1_700_000_100);

fn write(name: &str, expected_revision: i64) -> SearchIndexWrite {
    SearchIndexWrite {
        name: name.into(),
        expected_revision,
        blob_id: BlockId::generate(),
        size: 42,
        max_count: 2,
    }
}

#[tokio::test]
async fn writes_need_the_revision_they_read() {
    let f = fixture().await;
    let first = write("names", 0);
    let created = f.store.put_search_index(&f.user, &first, T0).await.unwrap();
    assert_eq!(created.revision, 1);
    assert_eq!(created.blob_id, first.blob_id);

    // Creating it again, or writing over a revision it has left, is stale.
    assert!(matches!(
        f.store
            .put_search_index(&f.user, &write("names", 0), T1)
            .await,
        Err(Error::StaleState(_))
    ));
    let second = write("names", 1);
    let updated = f
        .store
        .put_search_index(&f.user, &second, T1)
        .await
        .unwrap();
    assert_eq!(updated.revision, 2);
    assert_eq!(updated.modify_time, T1);
    assert!(matches!(
        f.store
            .put_search_index(&f.user, &write("names", 1), T1)
            .await,
        Err(Error::StaleState(_))
    ));

    // The replaced blob waits for the orphan sweep; the current one does not.
    let orphans = f.store.orphan_blobs(10).await.unwrap();
    assert_eq!(orphans, vec![first.blob_id]);

    let listed = f.store.search_indexes(&f.user).await.unwrap();
    assert_eq!(listed, vec![updated.clone()]);
    assert_eq!(
        f.store.search_index(&f.user, "names").await.unwrap(),
        Some(updated)
    );
    assert_eq!(f.store.search_index(&f.user, "other").await.unwrap(), None);
}

#[tokio::test]
async fn a_user_keeps_a_bounded_number_of_indexes() {
    let f = fixture().await;
    f.store
        .put_search_index(&f.user, &write("a", 0), T0)
        .await
        .unwrap();
    f.store
        .put_search_index(&f.user, &write("b", 0), T0)
        .await
        .unwrap();
    assert!(matches!(
        f.store.put_search_index(&f.user, &write("c", 0), T0).await,
        Err(Error::IncompatibleState(_))
    ));
    // Rewriting an existing one is not a new index.
    f.store
        .put_search_index(&f.user, &write("a", 1), T1)
        .await
        .unwrap();
}

#[tokio::test]
async fn deleting_an_index_or_its_user_frees_the_blob() {
    let f = fixture().await;
    let kept = write("kept", 0);
    let dropped = write("dropped", 0);
    f.store.put_search_index(&f.user, &kept, T0).await.unwrap();
    f.store
        .put_search_index(&f.user, &dropped, T0)
        .await
        .unwrap();

    assert!(matches!(
        f.store
            .delete_search_index(&f.user, "dropped", Some(7))
            .await,
        Err(Error::StaleState(_))
    ));
    f.store
        .delete_search_index(&f.user, "dropped", Some(1))
        .await
        .unwrap();
    assert!(matches!(
        f.store.delete_search_index(&f.user, "dropped", None).await,
        Err(Error::NotFound(_))
    ));
    assert_eq!(
        f.store.orphan_blobs(10).await.unwrap(),
        vec![dropped.blob_id]
    );

    assert!(f.store.delete_user(&f.user).await.unwrap());
    let mut orphans = f.store.orphan_blobs(10).await.unwrap();
    orphans.retain(|id| *id == kept.blob_id);
    assert_eq!(orphans, vec![kept.blob_id]);
}
