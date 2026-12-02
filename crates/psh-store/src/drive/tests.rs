use psh_domain::Error;
use psh_domain::ids::{EventId, LinkId, ShareId, UserId, VolumeId};
use psh_domain::model::drive::{
    EventType, FolderProperties, Link, LinkState, LinkType, Move, NewFolder, NewVolume, Rename,
    Share, ShareType, Volume, VolumeState, VolumeType,
};
use psh_domain::ports::{AccountStore, DriveStore};
use psh_domain::testing::test_account;
use psh_domain::time::UnixTime;

use crate::SqlStore;

const T0: UnixTime = UnixTime(1_700_000_000);

struct Fixture {
    store: SqlStore,
    user: UserId,
    volume: VolumeId,
    root: LinkId,
}

fn hash(n: u8) -> String {
    format!("{n:02x}").repeat(32)
}

fn new_volume(user: &UserId, address: &psh_domain::model::Address) -> NewVolume {
    let volume_id = VolumeId::generate();
    let share_id = ShareId::generate();
    let root_id = LinkId::generate();
    NewVolume {
        volume: Volume {
            id: volume_id.clone(),
            user_id: user.clone(),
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
            id: root_id,
            volume_id,
            parent_id: None,
            kind: LinkType::Folder,
            state: LinkState::Active,
            created_at: T0,
            modified_at: T0,
            trashed_at: None,
            name: "root name".into(),
            name_hash: None,
            node_key: "root key".into(),
            node_passphrase: "root passphrase".into(),
            node_passphrase_signature: "root signature".into(),
            signature_email: Some(address.email.clone()),
            name_signature_email: Some(address.email.clone()),
            folder: Some(FolderProperties {
                node_hash_key: "root hash key".into(),
                xattr: None,
                album: None,
            }),
            file: None,
        },
    }
}

async fn fixture() -> Fixture {
    let store = crate::testing::store().await;
    let account = test_account("alice", b"pw");
    store.create_account(&account).await.unwrap();
    let new = new_volume(&account.user.id, &account.addresses[0]);
    store.create_volume(&new).await.unwrap();
    Fixture {
        store,
        user: account.user.id,
        volume: new.volume.id,
        root: new.root.id,
    }
}

fn folder(parent: &LinkId, name_hash: String) -> NewFolder {
    NewFolder {
        visitor_session: None,
        parent_id: parent.clone(),
        name: "name".into(),
        name_hash,
        node_key: "key".into(),
        node_passphrase: "passphrase".into(),
        node_passphrase_signature: "signature".into(),
        signature_email: "alice@example.test".into(),
        node_hash_key: "hash key".into(),
        xattr: None,
    }
}

impl Fixture {
    async fn mkdir(&self, parent: &LinkId, n: u8) -> LinkId {
        let id = LinkId::generate();
        self.store
            .create_folder(&self.volume, &id, &folder(parent, hash(n)), T0)
            .await
            .unwrap();
        id
    }

    async fn link(&self, id: &LinkId) -> Link {
        self.store
            .links(&self.volume, std::slice::from_ref(id))
            .await
            .unwrap()
            .pop()
            .unwrap()
    }

    fn move_to(&self, link: &LinkId, parent: &LinkId, n: u8) -> Move {
        Move {
            link_id: link.clone(),
            new_parent_id: parent.clone(),
            name: "moved name".into(),
            name_hash: hash(n),
            original_hash: None,
            node_passphrase: "rewrapped".into(),
            node_passphrase_signature: None,
            signature_email: None,
            name_signature_email: Some("alice@example.test".into()),
        }
    }
}

#[tokio::test]
async fn a_volume_comes_with_its_share_root_and_first_event() {
    let f = fixture().await;
    let volumes = f.store.volumes(&f.user).await.unwrap();
    assert_eq!(volumes.len(), 1);
    let volume = &volumes[0];
    assert_eq!(volume.root_link_id, f.root);

    let share = f.store.share(&volume.share_id).await.unwrap().unwrap();
    assert_eq!(share.kind, ShareType::Main);
    assert_eq!(share.root_link_id, f.root);

    let root = f.link(&f.root).await;
    assert!(root.parent_id.is_none());
    assert_eq!(root.folder.unwrap().node_hash_key, "root hash key");
    assert!(f.store.latest_event(&f.volume).await.unwrap().is_some());
}

#[tokio::test]
async fn only_one_active_volume_per_type() {
    let f = fixture().await;
    let address = f.store.addresses(&f.user).await.unwrap().remove(0);
    let second = new_volume(&f.user, &address);
    assert!(matches!(
        f.store.create_volume(&second).await,
        Err(Error::AlreadyExists(_))
    ));
}

#[tokio::test]
async fn sibling_names_are_unique() {
    let f = fixture().await;
    let first = f.mkdir(&f.root, 1).await;
    let clash = f
        .store
        .create_folder(
            &f.volume,
            &LinkId::generate(),
            &folder(&f.root, hash(1)),
            T0,
        )
        .await;
    assert!(matches!(clash, Err(Error::NameConflict(c)) if c.link_id == first));

    // The same name is fine in another folder.
    f.mkdir(&first, 1).await;
}

#[tokio::test]
async fn folders_need_an_existing_folder_parent() {
    let f = fixture().await;
    let missing = f
        .store
        .create_folder(
            &f.volume,
            &LinkId::generate(),
            &folder(&LinkId::generate(), hash(1)),
            T0,
        )
        .await;
    assert!(matches!(missing, Err(Error::NotFound(_))));
}

#[tokio::test]
async fn children_page_through_an_anchor() {
    let f = fixture().await;
    let mut made = Vec::new();
    for n in 0..5 {
        made.push(f.mkdir(&f.root, n).await);
    }
    let (first, more) = f.store.children(&f.volume, &f.root, None, 2).await.unwrap();
    assert_eq!(first, made[..2]);
    assert!(more);
    let (rest, more) = f
        .store
        .children(&f.volume, &f.root, first.last(), 10)
        .await
        .unwrap();
    assert_eq!(rest, made[2..]);
    assert!(!more);

    let stranger = LinkId::generate();
    assert!(matches!(
        f.store
            .children(&f.volume, &f.root, Some(&stranger), 10)
            .await,
        Err(Error::InvalidValue(_))
    ));
}

#[tokio::test]
async fn hash_availability_reports_free_names() {
    let f = fixture().await;
    f.mkdir(&f.root, 1).await;
    let result = f
        .store
        .hash_availability(&f.volume, &f.root, &[hash(1), hash(2), hash(2)])
        .await
        .unwrap();
    assert_eq!(result.available, vec![hash(2)]);
    assert!(result.pending.is_empty());
}

#[tokio::test]
async fn rename_checks_the_original_hash_and_conflicts() {
    let f = fixture().await;
    let a = f.mkdir(&f.root, 1).await;
    f.mkdir(&f.root, 2).await;
    let rename = |name_hash: String, original: Option<String>| Rename {
        name: "new name".into(),
        name_hash,
        name_signature_email: None,
        original_hash: original,
    };

    let stale = f
        .store
        .rename(&f.volume, &a, &rename(hash(3), Some(hash(9))), T0)
        .await;
    assert!(matches!(stale, Err(Error::StaleState(_))));

    let clash = f
        .store
        .rename(&f.volume, &a, &rename(hash(2), Some(hash(1))), T0)
        .await;
    assert!(matches!(clash, Err(Error::NameConflict(_))));

    f.store
        .rename(&f.volume, &a, &rename(hash(3), Some(hash(1))), T0)
        .await
        .unwrap();
    let renamed = f.link(&a).await;
    assert_eq!(renamed.name, "new name");
    assert_eq!(renamed.name_hash.as_deref(), Some(hash(3).as_str()));

    let root = f
        .store
        .rename(&f.volume, &f.root, &rename(hash(4), None), T0)
        .await;
    assert!(matches!(root, Err(Error::IncompatibleState(_))));
}

#[tokio::test]
async fn moves_keep_the_tree_acyclic() {
    let f = fixture().await;
    let a = f.mkdir(&f.root, 1).await;
    let b = f.mkdir(&a, 2).await;
    let c = f.mkdir(&b, 3).await;

    let into_descendant = f
        .store
        .move_link(&f.volume, &f.move_to(&a, &c, 1), T0)
        .await;
    assert!(matches!(into_descendant, Err(Error::IncompatibleState(_))));

    f.store
        .move_link(&f.volume, &f.move_to(&c, &f.root, 3), T0)
        .await
        .unwrap();
    let moved = f.link(&c).await;
    assert_eq!(moved.parent_id.as_ref(), Some(&f.root));
    assert_eq!(moved.node_passphrase, "rewrapped");
    assert_eq!(moved.node_passphrase_signature, "signature", "kept");

    let clash = f
        .store
        .move_link(&f.volume, &f.move_to(&b, &f.root, 3), T0)
        .await;
    assert!(matches!(clash, Err(Error::NameConflict(conflict)) if conflict.link_id == c));
}

#[tokio::test]
async fn every_change_is_an_event() {
    let f = fixture().await;
    let start = f.store.latest_event(&f.volume).await.unwrap().unwrap();
    let a = f.mkdir(&f.root, 1).await;
    let b = f.mkdir(&f.root, 2).await;
    f.store
        .move_link(&f.volume, &f.move_to(&b, &a, 2), T0)
        .await
        .unwrap();

    let (events, more) = f
        .store
        .events_after(&f.volume, &start, 10)
        .await
        .unwrap()
        .unwrap();
    assert!(!more);
    let summary: Vec<_> = events
        .iter()
        .map(|e| (e.kind, e.link_id.clone(), e.parent_id.clone()))
        .collect();
    assert_eq!(
        summary,
        vec![
            (EventType::Create, a.clone(), Some(f.root.clone())),
            (EventType::Create, b.clone(), Some(f.root.clone())),
            (EventType::Update, b.clone(), Some(a.clone())),
        ]
    );
    assert_eq!(
        f.store.latest_event(&f.volume).await.unwrap().as_ref(),
        Some(&events[2].id)
    );

    let (page, more) = f
        .store
        .events_after(&f.volume, &start, 2)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(page.len(), 2);
    assert!(more);

    assert!(
        f.store
            .events_after(&f.volume, &EventId::generate(), 10)
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn deleting_a_user_deletes_its_volumes() {
    let f = fixture().await;
    f.mkdir(&f.root, 1).await;
    assert!(f.store.delete_user(&f.user).await.unwrap());
    assert!(f.store.volume(&f.volume).await.unwrap().is_none());
    assert!(
        f.store
            .links(&f.volume, std::slice::from_ref(&f.root))
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn pruning_deletes_old_events_but_each_volumes_newest() {
    let f = fixture().await;
    let start = f.store.latest_event(&f.volume).await.unwrap().unwrap();
    f.mkdir(&f.root, 1).await;
    f.mkdir(&f.root, 2).await;
    let later = UnixTime(T0.0 + 100);
    f.store
        .create_folder(
            &f.volume,
            &LinkId::generate(),
            &folder(&f.root, hash(3)),
            later,
        )
        .await
        .unwrap();
    let newest = f.store.latest_event(&f.volume).await.unwrap().unwrap();

    // The volume's first event and the two folders at T0, in batches.
    let before = UnixTime(T0.0 + 50);
    assert_eq!(f.store.prune_events(before, 2).await.unwrap(), 2);
    assert_eq!(f.store.prune_events(before, 2).await.unwrap(), 1);
    assert_eq!(f.store.prune_events(before, 2).await.unwrap(), 0);
    assert!(
        f.store
            .events_after(&f.volume, &start, 10)
            .await
            .unwrap()
            .is_none(),
        "a pruned cursor asks for a refresh"
    );

    // The newest event survives any cutoff.
    assert_eq!(
        f.store
            .prune_events(UnixTime(T0.0 + 1_000), 10)
            .await
            .unwrap(),
        0
    );
    assert_eq!(
        f.store.latest_event(&f.volume).await.unwrap(),
        Some(newest.clone())
    );
    let (events, _) = f
        .store
        .events_after(&f.volume, &newest, 10)
        .await
        .unwrap()
        .unwrap();
    assert!(events.is_empty());
}
