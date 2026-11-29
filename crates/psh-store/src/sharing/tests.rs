use psh_domain::Error;
use psh_domain::ids::{InvitationId, LinkId, MemberId, ShareId, UserId};
use psh_domain::model::drive::{LinkType, NewFolder};
use psh_domain::model::sharing::{Invitation, NewShare, Role, ShareKeyPackets};
use psh_domain::ports::{AccountStore, DriveStore, SharingStore, TrashStore};
use psh_domain::testing::test_account;
use psh_domain::time::UnixTime;

use crate::files::tests::{Fixture, T0, fixture, hash};

const T1: UnixTime = UnixTime(T0.0 + 10);

impl Fixture {
    async fn new_folder(&self, parent: &LinkId, n: u8) -> LinkId {
        let id = LinkId::generate();
        self.store
            .create_folder(
                &self.volume,
                &id,
                &NewFolder {
                    parent_id: parent.clone(),
                    name: "name".into(),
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

    async fn share(&self, link: &LinkId) -> ShareId {
        let user = self.store.addresses(&self.user).await.unwrap();
        let address = &user[0];
        let id = ShareId::generate();
        self.store
            .create_share(
                &NewShare {
                    id: id.clone(),
                    volume_id: self.volume.clone(),
                    root_link_id: link.clone(),
                    address_id: address.id.clone(),
                    address_key_id: address.keys[0].id.clone(),
                    creator_email: address.email.clone(),
                    armored_key: "share key".into(),
                    passphrase: "share passphrase".into(),
                    passphrase_signature: "signature".into(),
                    key_packets: ShareKeyPackets {
                        passphrase: "passphrase packet".into(),
                        name: "name packet".into(),
                    },
                },
                T0,
            )
            .await
            .unwrap();
        id
    }

    async fn bob(&self) -> UserId {
        let account = test_account("bob", b"pw");
        self.store.create_account(&account).await.unwrap();
        account.user.id
    }

    async fn invite(&self, share: &ShareId, link: &LinkId, user: &UserId) -> InvitationId {
        let address = self.store.addresses(user).await.unwrap().remove(0);
        let id = InvitationId::generate();
        self.store
            .create_invitation(&Invitation {
                id: id.clone(),
                share_id: share.clone(),
                volume_id: self.volume.clone(),
                root_link_id: link.clone(),
                root_link_type: LinkType::Folder,
                inviter_email: "alice@example.test".into(),
                invitee_email: address.email,
                invitee_user_id: user.clone(),
                invitee_address_id: address.id,
                role: Role::Editor,
                key_packet: "key packet".into(),
                key_packet_signature: "packet signature".into(),
                created_at: T0,
            })
            .await
            .unwrap();
        id
    }
}

#[tokio::test]
async fn a_node_has_one_share_and_loses_it_with_the_node() {
    let f = fixture().await;
    let folder = f.new_folder(&f.root, 1).await;
    let share = f.share(&folder).await;
    let again = f
        .store
        .create_share(
            &NewShare {
                id: ShareId::generate(),
                ..sample_share(&f, &folder).await
            },
            T0,
        )
        .await;
    assert!(matches!(again, Err(Error::AlreadyExists(_))));
    let on = f
        .store
        .shares_on(&f.volume, &[folder.clone(), f.root.clone()])
        .await
        .unwrap();
    assert_eq!(on.len(), 1);
    assert_eq!(on[0].share_id, share);
    assert_eq!(
        f.store.key_packets(&share).await.unwrap().unwrap().name,
        "name packet"
    );

    let root_share = f
        .store
        .create_share(&sample_share(&f, &f.root).await, T0)
        .await;
    assert!(matches!(root_share, Err(Error::IncompatibleState(_))));

    f.store.trash_link(&f.volume, &folder, T1).await.unwrap();
    f.store
        .delete_trashed(&f.volume, &folder, T1)
        .await
        .unwrap();
    assert!(f.store.share(&share).await.unwrap().is_none());
    assert!(f.store.key_packets(&share).await.unwrap().is_none());
}

async fn sample_share(f: &Fixture, link: &LinkId) -> NewShare {
    let address = f.store.addresses(&f.user).await.unwrap().remove(0);
    NewShare {
        id: ShareId::generate(),
        volume_id: f.volume.clone(),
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
    }
}

#[tokio::test]
async fn accepting_an_invitation_makes_a_member() {
    let f = fixture().await;
    let folder = f.new_folder(&f.root, 1).await;
    let inner = f.new_folder(&folder, 2).await;
    let share = f.share(&folder).await;
    let bob = f.bob().await;
    let invitation = f.invite(&share, &folder, &bob).await;

    let twice = f
        .store
        .create_invitation(&Invitation {
            id: InvitationId::generate(),
            ..f.store.invitation(&invitation).await.unwrap().unwrap()
        })
        .await;
    assert!(matches!(twice, Err(Error::AlreadyExists(_))));
    assert_eq!(f.store.incoming_invitations(&bob).await.unwrap().len(), 1);
    let (by_me, _) = f.store.shared_by_me(&f.volume, None, 10).await.unwrap();
    assert_eq!(by_me.len(), 1);

    let member = f
        .store
        .accept_invitation(&invitation, &MemberId::generate(), "accepted", T1)
        .await
        .unwrap();
    assert_eq!(member.user_id, bob);
    assert_eq!(member.role, Role::Editor);
    assert_eq!(member.invited_at, T0);
    assert!(f.store.invitation(&invitation).await.unwrap().is_none());
    assert_eq!(
        f.store.members(&share).await.unwrap(),
        std::slice::from_ref(&member)
    );
    assert_eq!(
        f.store.memberships(&bob, &f.volume).await.unwrap(),
        std::slice::from_ref(&member)
    );
    let (with_me, more) = f.store.shared_with_me(&bob, None, 10).await.unwrap();
    assert!(!more);
    assert_eq!(with_me[0].root_link_id, folder);

    assert_eq!(
        f.store.ancestors(&f.volume, &inner).await.unwrap(),
        [inner.clone(), folder.clone(), f.root.clone()]
    );

    f.store
        .update_member(&share, &member.id, Role::Viewer)
        .await
        .unwrap();
    assert_eq!(f.store.members(&share).await.unwrap()[0].role, Role::Viewer);

    // A trashed shared node leaves the shared-with-me listing.
    f.store.trash_link(&f.volume, &folder, T1).await.unwrap();
    assert!(
        f.store
            .shared_with_me(&bob, None, 10)
            .await
            .unwrap()
            .0
            .is_empty()
    );
    f.store.restore_link(&f.volume, &folder, T1).await.unwrap();

    f.store.delete_member(&share, &member.id).await.unwrap();
    assert!(matches!(
        f.store.delete_member(&share, &member.id).await,
        Err(Error::NotFound(_))
    ));
    assert!(
        f.store
            .shared_by_me(&f.volume, None, 10)
            .await
            .unwrap()
            .0
            .is_empty()
    );
}
