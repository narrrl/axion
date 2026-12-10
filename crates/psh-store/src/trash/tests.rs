use psh_domain::Error;
use psh_domain::ids::{AddressId, AddressKeyId, DeviceId, LinkId, ShareId};
use psh_domain::model::drive::{
    Device, DeviceUpdate, EventType, FolderProperties, Link, LinkState, LinkType, NewDevice,
    NewFolder, Rename, Share, ShareType,
};
use psh_domain::ports::{AccountStore, DeviceStore, DriveStore, FileStore, TrashStore};
use psh_domain::time::UnixTime;

use crate::files::tests::{Fixture, T0, fixture, hash, new_file};

const T1: UnixTime = UnixTime(1_700_000_100);

impl Fixture {
    async fn folder(&self, parent: &LinkId, n: u8) -> LinkId {
        let id = LinkId::generate();
        self.store
            .create_folder(
                &self.volume,
                &id,
                &NewFolder {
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
                },
                T0,
            )
            .await
            .unwrap();
        id
    }

    /// A sealed file of `size` bytes under `parent`.
    async fn file_in(&self, parent: &LinkId, n: u8, size: i64) -> LinkId {
        let link = LinkId::generate();
        let revision = psh_domain::ids::RevisionId::generate();
        self.store
            .create_file(
                &self.volume,
                &link,
                &revision,
                &new_file(parent, n, "c1"),
                T0,
            )
            .await
            .unwrap();
        self.upload(&link, &revision, &[size]).await;
        link
    }

    async fn children_of(&self, folder: &LinkId) -> Vec<LinkId> {
        self.store
            .children(&self.volume, folder, None, 100)
            .await
            .unwrap()
            .0
    }
}

#[tokio::test]
async fn trashing_frees_the_name_and_restoring_needs_it_back() {
    let f = fixture().await;
    let folder = f.folder(&f.root, 1).await;
    let file = f.file_in(&folder, 2, 100).await;

    f.store.trash_link(&f.volume, &folder, T1).await.unwrap();
    assert!(f.children_of(&f.root).await.is_empty());
    let trashed = f.file(&folder).await;
    assert_eq!(trashed.state, LinkState::Trashed);
    assert_eq!(trashed.trashed_at, Some(T1));
    // The subtree keeps its own state.
    assert_eq!(f.children_of(&folder).await, std::slice::from_ref(&file));
    assert_eq!(f.used_space().await, (100, 100), "trash still counts");

    let listing = f.store.trashed(&f.volume, 0, 10, false).await.unwrap();
    assert_eq!(listing.len(), 1);
    assert_eq!(listing[0].link_id, folder);
    assert_eq!(listing[0].parent_id.as_ref(), Some(&f.root));

    let again = f.store.trash_link(&f.volume, &folder, T1).await;
    assert!(matches!(again, Err(Error::IncompatibleState(_))));
    let root = f.store.trash_link(&f.volume, &f.root, T1).await;
    assert!(matches!(root, Err(Error::IncompatibleState(_))));

    // Another folder takes the name meanwhile.
    let taker = f.folder(&f.root, 1).await;
    let blocked = f.store.restore_link(&f.volume, &folder, T1).await;
    let Err(Error::NameConflict(conflict)) = blocked else {
        panic!("expected a name conflict, got {blocked:?}");
    };
    assert_eq!(conflict.link_id, taker);

    f.store.trash_link(&f.volume, &taker, T1).await.unwrap();
    f.store.restore_link(&f.volume, &folder, T1).await.unwrap();
    assert_eq!(f.file(&folder).await.state, LinkState::Active);
    assert_eq!(f.file(&folder).await.trashed_at, None);
    assert_eq!(
        f.store
            .trashed(&f.volume, 0, 10, false)
            .await
            .unwrap()
            .len(),
        1
    );
}

#[tokio::test]
async fn deleting_from_the_trash_frees_space_and_payloads() {
    let f = fixture().await;
    let folder = f.folder(&f.root, 1).await;
    let nested = f.folder(&folder, 2).await;
    f.file_in(&nested, 3, 100).await;
    let kept = f.file_in(&f.root, 4, 50).await;
    assert_eq!(f.used_space().await, (150, 150));

    let active = f.store.delete_trashed(&f.volume, &folder, T1).await;
    assert!(
        matches!(active, Err(Error::IncompatibleState(_))),
        "only trashed nodes are deleted"
    );

    f.store.trash_link(&f.volume, &folder, T1).await.unwrap();
    let before = f.store.latest_event(&f.volume).await.unwrap().unwrap();
    f.store
        .delete_trashed(&f.volume, &folder, T1)
        .await
        .unwrap();
    assert_eq!(f.used_space().await, (50, 50));
    assert!(
        f.store
            .links(&f.volume, std::slice::from_ref(&nested))
            .await
            .unwrap()
            .is_empty(),
        "the subtree went too"
    );
    assert_eq!(f.store.orphan_blobs(10).await.unwrap().len(), 1);
    let (events, _) = f
        .store
        .events_after(&f.volume, &before, 10)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].kind, EventType::Delete);
    assert_eq!(events[0].link_id, folder);
    assert_eq!(f.children_of(&f.root).await, [kept]);
}

#[tokio::test]
async fn emptying_the_trash_deletes_nested_trash_once() {
    let f = fixture().await;
    let folder = f.folder(&f.root, 1).await;
    let inner = f.file_in(&folder, 2, 30).await;
    let loose = f.file_in(&f.root, 3, 20).await;
    f.store.trash_link(&f.volume, &inner, T0).await.unwrap();
    f.store.trash_link(&f.volume, &folder, T1).await.unwrap();
    f.store.trash_link(&f.volume, &loose, T1).await.unwrap();

    let page = f.store.trashed(&f.volume, 0, 2, false).await.unwrap();
    assert_eq!(page.len(), 2);
    assert_eq!(page[1].link_id, folder, "newest first, then by creation");
    let rest = f.store.trashed(&f.volume, 1, 2, false).await.unwrap();
    assert_eq!(rest.len(), 1);
    assert_eq!(rest[0].link_id, inner);

    assert_eq!(f.store.empty_trash(&f.volume, T1).await.unwrap(), 3);
    assert!(
        f.store
            .trashed(&f.volume, 0, 10, false)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(f.used_space().await, (0, 0));
    assert_eq!(f.store.orphan_blobs(10).await.unwrap().len(), 2);
}

async fn device(f: &Fixture) -> Device {
    let account = f.store.user(&f.user).await.unwrap().unwrap();
    let address = &f.store.addresses(&account.id).await.unwrap()[0];
    let share_id = ShareId::generate();
    let root = LinkId::generate();
    let device = Device {
        id: DeviceId::generate(),
        volume_id: f.volume.clone(),
        share_id: share_id.clone(),
        root_link_id: root.clone(),
        kind: 3,
        sync_state: 0,
        created_at: T0,
        last_sync_time: None,
    };
    let new = NewDevice {
        device: device.clone(),
        share: Share {
            id: share_id,
            volume_id: f.volume.clone(),
            kind: ShareType::Device,
            root_link_id: root.clone(),
            creator_email: address.email.clone(),
            address_id: AddressId::new(address.id.as_str()),
            address_key_id: AddressKeyId::new(address.keys[0].id.as_str()),
            armored_key: "device share key".into(),
            passphrase: "passphrase".into(),
            passphrase_signature: "signature".into(),
            created_at: T0,
            modified_at: T0,
        },
        root: Link {
            id: root,
            volume_id: f.volume.clone(),
            parent_id: None,
            kind: LinkType::Folder,
            state: LinkState::Active,
            created_at: T0,
            modified_at: T0,
            trashed_at: None,
            name: "device name".into(),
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
    f.store.create_device(&new).await.unwrap();
    device
}

#[tokio::test]
async fn devices_have_their_own_share_and_tree() {
    let f = fixture().await;
    let device = device(&f).await;
    assert_eq!(
        f.store.devices(&f.user).await.unwrap(),
        std::slice::from_ref(&device)
    );
    assert_eq!(
        f.store.device(&device.id).await.unwrap().as_ref(),
        Some(&device)
    );

    let folder = f.folder(&device.root_link_id, 1).await;
    let file = f.file_in(&folder, 2, 70).await;
    assert_eq!(
        f.store.share_of(&f.volume, &file).await.unwrap(),
        Some(device.share_id.clone())
    );
    let my_files = f.file_in(&f.root, 3, 5).await;
    let main_share = f.store.volume(&f.volume).await.unwrap().unwrap().share_id;
    assert_eq!(
        f.store.share_of(&f.volume, &my_files).await.unwrap(),
        Some(main_share)
    );

    // A device's root is renamed without a name hash.
    f.store
        .rename(
            &f.volume,
            &device.root_link_id,
            &Rename {
                name: "new device name".into(),
                name_hash: String::new(),
                name_signature_email: None,
                original_hash: None,
            },
            T1,
        )
        .await
        .unwrap();
    assert_eq!(f.file(&device.root_link_id).await.name, "new device name");

    // Trashed device content lists under the device's share.
    f.store.trash_link(&f.volume, &file, T1).await.unwrap();
    let listing = f.store.trashed(&f.volume, 0, 10, false).await.unwrap();
    assert_eq!(listing[0].share_id, device.share_id);

    f.store
        .update_device(
            &device.id,
            &DeviceUpdate {
                sync_state: Some(1),
                last_sync_time: Some(T1),
            },
        )
        .await
        .unwrap();
    let updated = f.store.device(&device.id).await.unwrap().unwrap();
    assert_eq!((updated.sync_state, updated.last_sync_time), (1, Some(T1)));

    assert_eq!(f.used_space().await, (75, 75));
    f.store.delete_device(&device.id, T1).await.unwrap();
    assert!(f.store.devices(&f.user).await.unwrap().is_empty());
    assert!(f.store.share(&device.share_id).await.unwrap().is_none());
    assert_eq!(f.used_space().await, (5, 5));
    assert_eq!(f.store.orphan_blobs(10).await.unwrap().len(), 1);
    assert!(matches!(
        f.store.delete_device(&device.id, T1).await,
        Err(Error::NotFound(_))
    ));
}
