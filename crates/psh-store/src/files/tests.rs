use psh_domain::Error;
use psh_domain::ids::{BlockId, LinkId, RevisionId, ShareId, UserId, VolumeId};
use psh_domain::model::drive::{
    Copy, EventType, FolderProperties, Link, LinkState, LinkType, NewBlock, NewFile, NewFolder,
    NewRevision, NewThumbnail, NewVolume, RevisionState, Seal, Share, ShareType, Volume,
    VolumeState, VolumeType,
};
use psh_domain::ports::{AccountStore, DriveStore, FileStore};
use psh_domain::testing::test_account;
use psh_domain::time::UnixTime;

use crate::SqlStore;

pub(crate) const T0: UnixTime = UnixTime(1_700_000_000);

/// A user with an empty regular volume; shared with the other store tests.
pub(crate) struct Fixture {
    pub(crate) store: SqlStore,
    pub(crate) user: UserId,
    pub(crate) volume: VolumeId,
    pub(crate) root: LinkId,
}

pub(crate) fn hash(n: u8) -> String {
    format!("{n:02x}").repeat(32)
}

pub(crate) async fn fixture() -> Fixture {
    let store = crate::testing::store().await;
    let account = test_account("alice", b"pw");
    store.create_account(&account).await.unwrap();
    let address = &account.addresses[0];
    let volume_id = VolumeId::generate();
    let share_id = ShareId::generate();
    let root_id = LinkId::generate();
    let new = NewVolume {
        volume: Volume {
            id: volume_id.clone(),
            user_id: account.user.id.clone(),
            kind: VolumeType::Regular,
            state: VolumeState::Active,
            created_at: T0,
            modified_at: T0,
            used_space: 0,
            share_id: share_id.clone(),
            root_link_id: root_id.clone(),
        },
        share: Share {
            id: share_id,
            volume_id: volume_id.clone(),
            kind: ShareType::Main,
            root_link_id: root_id.clone(),
            creator_email: address.email.clone(),
            address_id: address.id.clone(),
            address_key_id: address.keys[0].id.clone(),
            armored_key: "share key".into(),
            passphrase: "share passphrase".into(),
            passphrase_signature: "share signature".into(),
            created_at: T0,
            modified_at: T0,
        },
        root: Link {
            id: root_id.clone(),
            volume_id: volume_id.clone(),
            parent_id: None,
            kind: LinkType::Folder,
            state: LinkState::Active,
            created_at: T0,
            modified_at: T0,
            trashed_at: None,
            name: "root".into(),
            name_hash: None,
            node_key: "key".into(),
            node_passphrase: "passphrase".into(),
            node_passphrase_signature: "signature".into(),
            signature_email: Some(address.email.clone()),
            name_signature_email: Some(address.email.clone()),
            folder: Some(FolderProperties {
                node_hash_key: "hash key".into(),
                xattr: None,
                album: None,
            }),
            file: None,
        },
    };
    store.create_volume(&new).await.unwrap();
    Fixture {
        store,
        user: account.user.id,
        volume: volume_id,
        root: root_id,
    }
}

pub(crate) fn new_file(parent: &LinkId, n: u8, client: &str) -> NewFile {
    NewFile {
        visitor_session: None,
        parent_id: parent.clone(),
        name: "name".into(),
        name_hash: hash(n),
        node_key: "key".into(),
        node_passphrase: "passphrase".into(),
        node_passphrase_signature: "signature".into(),
        signature_email: "alice@example.test".into(),
        media_type: "text/plain".into(),
        content_key_packet: "cGFja2V0".into(),
        content_key_packet_signature: "signature".into(),
        client_uid: Some(client.into()),
        intended_size: Some(10),
    }
}

fn block(index: u32, size: i64) -> NewBlock {
    NewBlock {
        id: BlockId::generate(),
        index,
        size,
        hash: format!("hash{index}"),
        enc_signature: "signature".into(),
        verifier_token: vec![index as u8; 32],
    }
}

fn new_revision(id: RevisionId, current: RevisionId, client: Option<&str>) -> NewRevision {
    NewRevision {
        visitor_session: None,
        id,
        current,
        client_uid: client.map(str::to_owned),
        intended_size: None,
    }
}

pub(crate) fn seal() -> Seal {
    Seal {
        manifest_signature: "manifest".into(),
        signature_email: "alice@example.test".into(),
        xattr: Some("xattr".into()),
        photo: None,
    }
}

impl Fixture {
    pub(crate) async fn draft(&self, n: u8) -> (LinkId, RevisionId) {
        let link = LinkId::generate();
        let revision = RevisionId::generate();
        self.store
            .create_file(
                &self.volume,
                &link,
                &revision,
                &new_file(&self.root, n, "c1"),
                T0,
            )
            .await
            .unwrap();
        (link, revision)
    }

    /// Prepare, store and seal blocks of `sizes` on a draft revision.
    pub(crate) async fn upload(&self, link: &LinkId, revision: &RevisionId, sizes: &[i64]) {
        self.upload_sealed(link, revision, sizes, &seal())
            .await
            .unwrap();
    }

    /// As [`upload`](Self::upload), sealing with `seal`.
    pub(crate) async fn upload_sealed(
        &self,
        link: &LinkId,
        revision: &RevisionId,
        sizes: &[i64],
        seal: &Seal,
    ) -> psh_domain::Result<()> {
        let blocks: Vec<_> = sizes
            .iter()
            .enumerate()
            .map(|(i, size)| block(i as u32 + 1, *size))
            .collect();
        let (ids, _) = self
            .store
            .prepare_blocks(&self.volume, link, revision, &blocks, &[])
            .await
            .unwrap();
        for id in &ids {
            assert!(self.store.mark_stored(id).await.unwrap());
        }
        self.store
            .seal_revision(&self.volume, link, revision, seal, T0)
            .await
    }

    pub(crate) async fn used_space(&self) -> (i64, i64) {
        let user = self.store.user(&self.user).await.unwrap().unwrap();
        let volume = self.store.volume(&self.volume).await.unwrap().unwrap();
        (user.used_space, volume.used_space)
    }

    pub(crate) async fn file(&self, link: &LinkId) -> Link {
        self.store
            .links(&self.volume, std::slice::from_ref(link))
            .await
            .unwrap()
            .pop()
            .unwrap()
    }
}

#[tokio::test]
async fn a_draft_is_hidden_until_its_first_revision_is_sealed() {
    let f = fixture().await;
    let start = f.store.latest_event(&f.volume).await.unwrap().unwrap();
    let (link, revision) = f.draft(1).await;

    let (children, _) = f
        .store
        .children(&f.volume, &f.root, None, 10)
        .await
        .unwrap();
    assert!(children.is_empty());
    let draft = f.file(&link).await;
    assert_eq!(draft.state, LinkState::Draft);
    assert!(draft.file.as_ref().unwrap().active_revision.is_none());

    f.upload(&link, &revision, &[100, 50]).await;

    let (children, _) = f
        .store
        .children(&f.volume, &f.root, None, 10)
        .await
        .unwrap();
    assert_eq!(children, std::slice::from_ref(&link));
    let file = f.file(&link).await;
    assert_eq!(file.state, LinkState::Active);
    let properties = file.file.unwrap();
    let active = properties.active_revision.unwrap();
    assert_eq!(active.id, revision);
    assert_eq!(active.size, 150);
    assert_eq!(active.manifest_signature.as_deref(), Some("manifest"));
    assert_eq!(properties.total_encrypted_size, 150);
    assert_eq!(f.used_space().await, (150, 150));

    let (events, _) = f
        .store
        .events_after(&f.volume, &start, 10)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(events.len(), 1, "drafts make no events");
    assert_eq!(events[0].kind, EventType::Create);
    assert_eq!(events[0].link_id, link);
}

#[tokio::test]
async fn a_name_held_by_a_draft_reports_the_draft() {
    let f = fixture().await;
    let (link, revision) = f.draft(1).await;
    let clash = f
        .store
        .create_file(
            &f.volume,
            &LinkId::generate(),
            &RevisionId::generate(),
            &new_file(&f.root, 1, "c2"),
            T0,
        )
        .await;
    let Err(Error::NameConflict(conflict)) = clash else {
        panic!("expected a name conflict, got {clash:?}");
    };
    assert_eq!(conflict.link_id, link);
    assert_eq!(conflict.draft_revision.as_ref(), Some(&revision));
    assert_eq!(conflict.draft_client_uid.as_deref(), Some("c1"));
    assert!(conflict.active_revision.is_none());

    let availability = f
        .store
        .hash_availability(&f.volume, &f.root, &[hash(1)])
        .await
        .unwrap();
    assert_eq!(
        availability.pending[0].revision_id.as_ref(),
        Some(&revision)
    );
    assert_eq!(availability.pending[0].client_uid.as_deref(), Some("c1"));

    f.store.delete_draft(&f.volume, &link).await.unwrap();
    f.draft(1).await;
}

#[tokio::test]
async fn sealing_needs_every_block_stored_and_contiguous() {
    let f = fixture().await;
    let (link, revision) = f.draft(1).await;
    let (ids, _) = f
        .store
        .prepare_blocks(
            &f.volume,
            &link,
            &revision,
            &[block(1, 10), block(3, 10)],
            &[],
        )
        .await
        .unwrap();
    let incomplete = f
        .store
        .seal_revision(&f.volume, &link, &revision, &seal(), T0)
        .await;
    assert!(matches!(incomplete, Err(Error::IncompatibleState(_))));

    for id in &ids {
        f.store.mark_stored(id).await.unwrap();
    }
    let gap = f
        .store
        .seal_revision(&f.volume, &link, &revision, &seal(), T0)
        .await;
    assert!(matches!(gap, Err(Error::IncompatibleState(_))));
}

#[tokio::test]
async fn preparing_a_block_again_keeps_its_id_and_needs_a_new_upload() {
    let f = fixture().await;
    let (link, revision) = f.draft(1).await;
    let (first, _) = f
        .store
        .prepare_blocks(&f.volume, &link, &revision, &[block(1, 10)], &[])
        .await
        .unwrap();
    f.store.mark_stored(&first[0]).await.unwrap();
    let (again, _) = f
        .store
        .prepare_blocks(&f.volume, &link, &revision, &[block(1, 12)], &[])
        .await
        .unwrap();
    assert_eq!(first, again);
    let upload = f.store.block_upload(&again[0]).await.unwrap().unwrap();
    assert_eq!(upload.size, 12);
    assert_eq!(upload.content_key_packet, "cGFja2V0");
    assert_eq!(upload.revision_state, RevisionState::Draft);
    let blocks = f.store.blocks(&revision, 1, 10).await.unwrap();
    assert!(!blocks[0].stored);
}

#[tokio::test]
async fn new_revisions_supersede_and_restore() {
    let f = fixture().await;
    let (link, first) = f.draft(1).await;
    f.upload(&link, &first, &[100]).await;

    let stale = f
        .store
        .create_revision(
            &f.volume,
            &link,
            &new_revision(RevisionId::generate(), RevisionId::generate(), None),
            T0,
        )
        .await;
    assert!(matches!(stale, Err(Error::StaleState(_))));

    let second = RevisionId::generate();
    f.store
        .create_revision(
            &f.volume,
            &link,
            &new_revision(second.clone(), first.clone(), Some("c1")),
            T0,
        )
        .await
        .unwrap();
    let busy = f
        .store
        .create_revision(
            &f.volume,
            &link,
            &new_revision(RevisionId::generate(), first.clone(), Some("c2")),
            T0,
        )
        .await;
    let Err(Error::DraftExists(conflict)) = busy else {
        panic!("expected an open draft, got {busy:?}");
    };
    assert_eq!(conflict.draft_revision.as_ref(), Some(&second));
    assert_eq!(conflict.draft_client_uid.as_deref(), Some("c1"));

    f.upload(&link, &second, &[40]).await;
    assert_eq!(f.used_space().await, (140, 140));
    let revisions = f.store.revisions(&f.volume, &link).await.unwrap();
    let states: Vec<_> = revisions.iter().map(|r| (r.id.clone(), r.state)).collect();
    assert_eq!(
        states,
        [
            (second.clone(), RevisionState::Active),
            (first.clone(), RevisionState::Obsolete)
        ]
    );

    let active = f.store.delete_revision(&f.volume, &link, &second).await;
    assert!(matches!(active, Err(Error::IncompatibleState(_))));

    f.store
        .restore_revision(&f.volume, &link, &first, T0)
        .await
        .unwrap();
    let file = f.file(&link).await;
    assert_eq!(file.file.unwrap().active_revision.unwrap().id, first);

    f.store
        .delete_revision(&f.volume, &link, &second)
        .await
        .unwrap();
    assert_eq!(f.used_space().await, (100, 100));
}

#[tokio::test]
async fn pruning_keeps_the_newest_old_versions_and_the_active_one() {
    let f = fixture().await;
    let (link, first) = f.draft(1).await;
    f.upload(&link, &first, &[100]).await;
    let mut current = first.clone();
    let mut all = vec![first];
    for (n, size) in [(2i64, 10i64), (3, 20), (4, 30)] {
        let next = RevisionId::generate();
        f.store
            .create_revision(
                &f.volume,
                &link,
                &new_revision(next.clone(), current.clone(), None),
                UnixTime(T0.0 + n),
            )
            .await
            .unwrap();
        f.upload(&link, &next, &[size]).await;
        current = next.clone();
        all.push(next);
    }
    assert_eq!(f.used_space().await, (160, 160));

    // Keep one old version: the two oldest go.
    assert_eq!(f.store.prune_revisions(Some(1), None, 10).await.unwrap(), 2);
    let left: Vec<_> = f
        .store
        .revisions(&f.volume, &link)
        .await
        .unwrap()
        .into_iter()
        .map(|r| r.id)
        .collect();
    assert_eq!(left, [all[3].clone(), all[2].clone()]);
    assert_eq!(f.used_space().await, (50, 50));

    // By age: the remaining old version is older than the cutoff; the
    // active one stays whatever its age.
    assert_eq!(
        f.store
            .prune_revisions(None, Some(UnixTime(T0.0 + 100)), 10)
            .await
            .unwrap(),
        1
    );
    assert_eq!(f.used_space().await, (30, 30));
    assert_eq!(f.store.prune_revisions(Some(0), None, 10).await.unwrap(), 0);
}

#[tokio::test]
async fn draft_blocks_count_against_the_quota() {
    let f = fixture().await;
    let max = f.store.user(&f.user).await.unwrap().unwrap().max_space;
    let (link, revision) = f.draft(1).await;
    f.store
        .prepare_blocks(&f.volume, &link, &revision, &[block(1, max)], &[])
        .await
        .unwrap();
    let over = f
        .store
        .prepare_blocks(&f.volume, &link, &revision, &[block(2, 1)], &[])
        .await;
    assert!(matches!(over, Err(Error::QuotaExceeded)));
    // The failed request changed nothing.
    assert_eq!(f.store.blocks(&revision, 1, 10).await.unwrap().len(), 1);
}

#[tokio::test]
async fn thumbnails_are_readable_once_sealed() {
    let f = fixture().await;
    let (link, revision) = f.draft(1).await;
    let thumbnail = NewThumbnail {
        id: BlockId::generate(),
        kind: 1,
        size: 7,
        hash: "thumb".into(),
    };
    let (_, ids) = f
        .store
        .prepare_blocks(&f.volume, &link, &revision, &[], &[thumbnail])
        .await
        .unwrap();
    assert!(
        f.store
            .thumbnails(&f.volume, &ids)
            .await
            .unwrap()
            .is_empty()
    );
    f.store.mark_stored(&ids[0]).await.unwrap();
    f.store
        .seal_revision(&f.volume, &link, &revision, &seal(), T0)
        .await
        .unwrap();

    let found = f.store.thumbnails(&f.volume, &ids).await.unwrap();
    assert_eq!(found[0].kind, 1);
    let file = f.file(&link).await;
    let active = file.file.unwrap().active_revision.unwrap();
    assert_eq!(active.thumbnails[0].id, ids[0]);
    assert_eq!(active.size, 7, "an empty file with a thumbnail");
}

#[tokio::test]
async fn deleted_blocks_queue_their_payloads() {
    let f = fixture().await;
    let (link, revision) = f.draft(1).await;
    let (ids, _) = f
        .store
        .prepare_blocks(
            &f.volume,
            &link,
            &revision,
            &[block(1, 10), block(2, 10)],
            &[],
        )
        .await
        .unwrap();
    f.store.delete_draft(&f.volume, &link).await.unwrap();
    assert!(!f.store.mark_stored(&ids[0]).await.unwrap());

    let mut orphans = f.store.orphan_blobs(10).await.unwrap();
    orphans.sort();
    let mut expected = ids.clone();
    expected.sort();
    assert_eq!(orphans, expected);
    f.store.forget_orphans(&orphans).await.unwrap();
    assert!(f.store.orphan_blobs(10).await.unwrap().is_empty());

    // Deleting the user cascades through links to blocks.
    let (link, revision) = f.draft(2).await;
    f.upload(&link, &revision, &[5]).await;
    f.store.delete_user(&f.user).await.unwrap();
    assert_eq!(f.store.orphan_blobs(10).await.unwrap().len(), 1);
}

#[tokio::test]
async fn folder_size_sums_active_content_below() {
    let f = fixture().await;
    let sub = LinkId::generate();
    f.store
        .create_folder(
            &f.volume,
            &sub,
            &NewFolder {
                visitor_session: None,
                parent_id: f.root.clone(),
                name: "sub".into(),
                name_hash: hash(9),
                node_key: "key".into(),
                node_passphrase: "passphrase".into(),
                node_passphrase_signature: "signature".into(),
                signature_email: "alice@example.test".into(),
                node_hash_key: "hash key".into(),
                xattr: None,
            },
            T0,
        )
        .await
        .unwrap();
    let (a, ra) = f.draft(1).await;
    f.upload(&a, &ra, &[100]).await;
    let nested = LinkId::generate();
    let rn = RevisionId::generate();
    f.store
        .create_file(&f.volume, &nested, &rn, &new_file(&sub, 2, "c1"), T0)
        .await
        .unwrap();
    f.upload(&nested, &rn, &[30, 20]).await;
    // A draft counts for nothing.
    f.draft(3).await;

    assert_eq!(
        f.store.descendants_size(&f.volume, &f.root).await.unwrap(),
        (150, 3)
    );
    assert_eq!(
        f.store.descendants_size(&f.volume, &sub).await.unwrap(),
        (50, 1)
    );
}

fn copy_of(link: &LinkId, parent: &LinkId, n: u8) -> Copy {
    Copy {
        link_id: link.clone(),
        target_parent_id: parent.clone(),
        name: "copy name".into(),
        name_hash: hash(n),
        node_passphrase: "rewrapped".into(),
        node_passphrase_signature: None,
        signature_email: None,
        name_signature_email: "alice@example.test".into(),
        photo: None,
    }
}

#[tokio::test]
async fn copies_share_payloads_until_the_last_one_goes() {
    let f = fixture().await;
    let (link, revision) = f.draft(1).await;
    f.upload(&link, &revision, &[100]).await;
    let copy = LinkId::generate();
    f.store
        .copy_link(&f.volume, &f.volume, &copy_of(&link, &f.root, 2), &copy, T0)
        .await
        .unwrap();

    let copied = f.file(&copy).await;
    assert_eq!(copied.name, "copy name");
    assert_eq!(copied.node_passphrase, "rewrapped");
    assert_eq!(copied.node_key, "key");
    let active = copied.file.unwrap().active_revision.unwrap();
    assert_ne!(active.id, revision);
    assert_eq!(active.size, 100);
    assert_eq!(f.used_space().await, (200, 200));

    let original = f.store.blocks(&revision, 1, 10).await.unwrap();
    let shared = f.store.blocks(&active.id, 1, 10).await.unwrap();
    assert_ne!(original[0].id, shared[0].id);
    assert_eq!(original[0].blob_id, shared[0].blob_id);

    // Deleting one revision leaves the shared blob alone.
    f.store.delete_user(&f.user).await.unwrap();
    assert_eq!(
        f.store.orphan_blobs(10).await.unwrap(),
        [original[0].blob_id.clone()]
    );
}

#[tokio::test]
async fn folders_copy_with_their_active_subtree() {
    let f = fixture().await;
    let folder = LinkId::generate();
    let new_folder = |parent: &LinkId, n: u8| NewFolder {
        visitor_session: None,
        parent_id: parent.clone(),
        name: "folder".into(),
        name_hash: hash(n),
        node_key: "key".into(),
        node_passphrase: "passphrase".into(),
        node_passphrase_signature: "signature".into(),
        signature_email: "alice@example.test".into(),
        node_hash_key: "hash key".into(),
        xattr: None,
    };
    f.store
        .create_folder(&f.volume, &folder, &new_folder(&f.root, 9), T0)
        .await
        .unwrap();
    let nested = LinkId::generate();
    f.store
        .create_folder(&f.volume, &nested, &new_folder(&folder, 8), T0)
        .await
        .unwrap();
    let file = LinkId::generate();
    let revision = RevisionId::generate();
    f.store
        .create_file(&f.volume, &file, &revision, &new_file(&nested, 1, "c1"), T0)
        .await
        .unwrap();
    f.upload(&file, &revision, &[10]).await;
    // A draft is not copied.
    let draft = LinkId::generate();
    f.store
        .create_file(
            &f.volume,
            &draft,
            &RevisionId::generate(),
            &new_file(&folder, 2, "c1"),
            T0,
        )
        .await
        .unwrap();

    let into_itself = f
        .store
        .copy_link(
            &f.volume,
            &f.volume,
            &copy_of(&folder, &nested, 3),
            &LinkId::generate(),
            T0,
        )
        .await;
    assert!(matches!(into_itself, Err(Error::IncompatibleState(_))));

    let copy = LinkId::generate();
    f.store
        .copy_link(
            &f.volume,
            &f.volume,
            &copy_of(&folder, &f.root, 3),
            &copy,
            T0,
        )
        .await
        .unwrap();
    let (children, _) = f.store.children(&f.volume, &copy, None, 10).await.unwrap();
    assert_eq!(children.len(), 1, "the draft stays behind");
    let (grandchildren, _) = f
        .store
        .children(&f.volume, &children[0], None, 10)
        .await
        .unwrap();
    assert_eq!(grandchildren.len(), 1);
    assert_eq!(
        f.store.descendants_size(&f.volume, &copy).await.unwrap(),
        (10, 2)
    );

    let clash = f
        .store
        .copy_link(
            &f.volume,
            &f.volume,
            &copy_of(&folder, &f.root, 3),
            &LinkId::generate(),
            T0,
        )
        .await;
    assert!(matches!(clash, Err(Error::NameConflict(_))));
}
