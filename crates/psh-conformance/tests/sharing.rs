//! Sharing between two users of the instance, through the published
//! `proton-drive-rs` over HTTP: one shares a folder, the other accepts and
//! reads it with only their own keys.

use proton_drive_rs::proton_sdk::api::ResponseCode;
use proton_drive_rs::proton_sdk::error::ProtonError;
use proton_drive_rs::{DriveEvent, MemberRole, ProtonDriveClient};
use psh_conformance::Instance;

const PASSWORD: &str = "correct horse battery staple";
const BOB: &str = "bob@conformance.test";

async fn alice_and_bob() -> (Instance, ProtonDriveClient, ProtonDriveClient) {
    let instance = Instance::start().await;
    instance.create_user("alice", PASSWORD).await;
    instance.create_user("bob", PASSWORD).await;
    let alice = instance.drive("alice", PASSWORD).await;
    let bob = instance.drive("bob", PASSWORD).await;
    // Bob needs a My Files volume for his own address.
    bob.get_my_files_folder().await.unwrap();
    (instance, alice, bob)
}

fn api_code<T: std::fmt::Debug>(result: &Result<T, ProtonError>) -> Option<ResponseCode> {
    match result {
        Ok(_) => None,
        Err(ProtonError::Api(error)) => Some(error.code),
        Err(other) => panic!("expected an API error, got {other:?}"),
    }
}

#[tokio::test]
async fn a_shared_folder_opens_for_the_invitee() {
    let (_instance, alice, bob) = alice_and_bob().await;
    let root = alice.get_my_files_folder().await.unwrap();
    let folder = alice
        .create_folder(&root.uid, "Holiday", None)
        .await
        .unwrap();
    let file = alice
        .upload_file(&folder, "beach.txt", "text/plain", b"sand and sea")
        .await
        .unwrap();
    let private = alice
        .upload_file(&root.uid, "diary.txt", "text/plain", b"secret")
        .await
        .unwrap();

    let invitations = alice
        .share_node(&folder, &[(BOB.to_owned(), MemberRole::Editor)], None)
        .await
        .unwrap();
    assert_eq!(invitations.len(), 1);
    assert_eq!(invitations[0].invitee_email, BOB);
    let shared = alice.get_node(&folder).await.unwrap().unwrap();
    assert!(shared.is_shared);
    assert_eq!(
        alice.enumerate_shared_by_me_node_uids().await.unwrap(),
        std::slice::from_ref(&folder)
    );
    let pending = alice.list_share_invitations(&folder).await.unwrap();
    assert_eq!(pending.len(), 1);

    // Bob sees the invitation with the folder's name before accepting.
    let incoming = bob.list_incoming_invitations().await.unwrap();
    assert_eq!(incoming.len(), 1);
    assert_eq!(incoming[0].node_uid, folder);
    assert_eq!(incoming[0].node_name.as_deref(), Some("Holiday"));
    assert!(incoming[0].is_folder);
    assert_eq!(incoming[0].role, MemberRole::Editor);

    // `v2/user-link-access`: the folder's invitation covers the folder and
    // the file inside it, and names the folder; Alice's other file is not
    // covered.
    for covered in [&folder, &file] {
        let for_node = bob.list_incoming_invitations_for(covered).await.unwrap();
        assert_eq!(for_node.len(), 1, "{covered}");
        assert_eq!(for_node[0].invitation_id, incoming[0].invitation_id);
        assert_eq!(for_node[0].node_uid, folder);
    }
    assert!(
        bob.list_incoming_invitations_for(&private)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        bob.enumerate_shared_with_me_node_uids()
            .await
            .unwrap()
            .is_empty()
    );

    bob.accept_invitation(&incoming[0].invitation_id)
        .await
        .unwrap();
    assert!(bob.list_incoming_invitations().await.unwrap().is_empty());
    let with_me = bob.enumerate_shared_with_me().await.unwrap();
    assert_eq!(with_me.len(), 1);
    assert_eq!(with_me[0].uid, folder);

    // Bob decrypts the folder, its children and the file's content.
    let node = bob.get_node(&folder).await.unwrap().unwrap();
    assert_eq!(node.name, "Holiday");
    let children = bob
        .enumerate_folder_children_node_uids(&folder)
        .await
        .unwrap();
    assert_eq!(children, std::slice::from_ref(&file));
    let child = bob.get_node(&file).await.unwrap().unwrap();
    assert_eq!(child.name, "beach.txt");
    assert_eq!(bob.download_file(&file).await.unwrap(), b"sand and sea");

    // Nothing outside the shared folder is reachable.
    assert!(bob.get_node(&private).await.unwrap_or(None).is_none());
    assert!(bob.download_file(&private).await.is_err());

    let members = alice.list_share_members(&folder).await.unwrap();
    assert_eq!(members.len(), 1);
    assert_eq!(members[0].email, BOB);
    assert_eq!(members[0].role, MemberRole::Editor);
    assert!(
        alice
            .list_share_invitations(&folder)
            .await
            .unwrap()
            .is_empty()
    );

    alice
        .update_member_role(&members[0], MemberRole::Viewer)
        .await
        .unwrap();
    let members = alice.list_share_members(&folder).await.unwrap();
    assert_eq!(members[0].role, MemberRole::Viewer);
}

#[tokio::test]
async fn members_leave_and_invitations_are_rejected_or_withdrawn() {
    let (instance, alice, bob) = alice_and_bob().await;
    instance.create_user("carol", PASSWORD).await;
    let carol = instance.drive("carol", PASSWORD).await;
    carol.get_my_files_folder().await.unwrap();
    let root = alice.get_my_files_folder().await.unwrap();
    let folder = alice.create_folder(&root.uid, "Team", None).await.unwrap();

    let invitations = alice
        .share_node(
            &folder,
            &[
                (BOB.to_owned(), MemberRole::Viewer),
                ("carol@conformance.test".to_owned(), MemberRole::Admin),
            ],
            None,
        )
        .await
        .unwrap();
    assert_eq!(invitations.len(), 2);

    // Inviting the same people again is skipped by the SDK.
    let again = alice
        .share_node(&folder, &[(BOB.to_owned(), MemberRole::Viewer)], None)
        .await
        .unwrap();
    assert!(again.is_empty());

    let carols = carol.list_incoming_invitations().await.unwrap();
    carol
        .reject_invitation(&carols[0].invitation_id)
        .await
        .unwrap();
    assert!(
        carol
            .enumerate_shared_with_me_node_uids()
            .await
            .unwrap()
            .is_empty()
    );

    let bobs = bob.list_incoming_invitations().await.unwrap();
    bob.accept_invitation(&bobs[0].invitation_id).await.unwrap();
    bob.leave_shared_node(&folder).await.unwrap();
    assert!(
        bob.enumerate_shared_with_me_node_uids()
            .await
            .unwrap()
            .is_empty()
    );
    assert!(alice.list_share_members(&folder).await.unwrap().is_empty());

    // A withdrawn invitation disappears for the invitee.
    let invitations = alice
        .share_node(&folder, &[(BOB.to_owned(), MemberRole::Viewer)], None)
        .await
        .unwrap();
    alice.delete_invitation(&invitations[0]).await.unwrap();
    assert!(bob.list_incoming_invitations().await.unwrap().is_empty());
    assert!(
        alice
            .enumerate_shared_by_me_node_uids()
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn non_admins_cannot_manage_a_share() {
    let (instance, alice, bob) = alice_and_bob().await;
    instance.create_user("carol", PASSWORD).await;
    let root = alice.get_my_files_folder().await.unwrap();
    let folder = alice.create_folder(&root.uid, "Docs", None).await.unwrap();
    alice
        .share_node(&folder, &[(BOB.to_owned(), MemberRole::Editor)], None)
        .await
        .unwrap();
    let bobs = bob.list_incoming_invitations().await.unwrap();
    bob.accept_invitation(&bobs[0].invitation_id).await.unwrap();

    let refused = bob
        .share_node(
            &folder,
            &[("carol@conformance.test".to_owned(), MemberRole::Viewer)],
            None,
        )
        .await;
    assert_eq!(api_code(&refused), Some(ResponseCode::NotEnoughPermissions));
}

/// A rename or move must encrypt the new name under the name's existing
/// session key, or the share's `NameKeyPacket` no longer opens it and members
/// lose the name. proton-drive-rs 0.12.11 used a fresh key; 0.13 keeps it.
/// The server cannot repair this. See FINDINGS.md.
#[tokio::test]
async fn members_read_a_shared_folder_renamed_by_its_owner() {
    let (_instance, alice, bob) = alice_and_bob().await;
    let root = alice.get_my_files_folder().await.unwrap();
    let folder = alice.create_folder(&root.uid, "Old", None).await.unwrap();
    alice
        .share_node(&folder, &[(BOB.to_owned(), MemberRole::Viewer)], None)
        .await
        .unwrap();
    let bobs = bob.list_incoming_invitations().await.unwrap();
    bob.accept_invitation(&bobs[0].invitation_id).await.unwrap();
    alice.rename_node(&folder, "New", None).await.unwrap();
    assert_eq!(alice.get_node(&folder).await.unwrap().unwrap().name, "New");
    assert_eq!(bob.get_node(&folder).await.unwrap().unwrap().name, "New");

    // Moving it re-encrypts the name to the new parent, under the same key.
    let archive = alice
        .create_folder(&root.uid, "Archive", None)
        .await
        .unwrap();
    alice.move_node(&folder, &archive).await.unwrap();
    assert_eq!(bob.get_node(&folder).await.unwrap().unwrap().name, "New");
}

#[tokio::test]
async fn editors_change_what_is_below_a_shared_folder() {
    let (_instance, alice, bob) = alice_and_bob().await;
    let root = alice.get_my_files_folder().await.unwrap();
    let folder = alice
        .create_folder(&root.uid, "Project", None)
        .await
        .unwrap();
    let elsewhere = alice
        .create_folder(&root.uid, "Private", None)
        .await
        .unwrap();
    alice
        .share_node(&folder, &[(BOB.to_owned(), MemberRole::Editor)], None)
        .await
        .unwrap();
    let bobs = bob.list_incoming_invitations().await.unwrap();
    bob.accept_invitation(&bobs[0].invitation_id).await.unwrap();

    // Bob adds a folder and a file, and changes the file.
    let drafts = bob.create_folder(&folder, "Drafts", None).await.unwrap();
    let file = bob
        .upload_file(&folder, "plan.txt", "text/plain", b"first")
        .await
        .unwrap();
    bob.upload_new_revision(&file, b"second").await.unwrap();
    bob.rename_node(&file, "plan-v2.txt", None).await.unwrap();
    bob.move_node(&file, &drafts).await.unwrap();

    // Alice reads all of it with her own keys.
    let children = alice
        .enumerate_folder_children_node_uids(&drafts)
        .await
        .unwrap();
    assert_eq!(children, std::slice::from_ref(&file));
    assert_eq!(
        alice.get_node(&file).await.unwrap().unwrap().name,
        "plan-v2.txt"
    );
    assert_eq!(alice.download_file(&file).await.unwrap(), b"second");
    assert_eq!(
        alice.get_node(&drafts).await.unwrap().unwrap().name,
        "Drafts"
    );

    // Nothing leaves the shared folder, and the shared folder itself stays
    // the owner's to rename, move or trash.
    assert!(bob.move_node(&file, &elsewhere).await.is_err());
    // The SDK itself refuses to rename a node without a parent.
    assert!(bob.rename_node(&folder, "Mine", None).await.is_err());
    let refused = bob
        .trash_nodes(std::slice::from_ref(&folder))
        .await
        .unwrap();
    assert_eq!(
        api_code(&refused[0].1),
        Some(ResponseCode::NotEnoughPermissions)
    );

    // Bob's trashing lands in Alice's trash.
    let trashed = bob
        .trash_nodes(std::slice::from_ref(&drafts))
        .await
        .unwrap();
    assert!(trashed[0].1.is_ok());
    assert!(
        alice
            .enumerate_folder_children_node_uids(&folder)
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn viewers_cannot_change_a_shared_folder() {
    let (_instance, alice, bob) = alice_and_bob().await;
    let root = alice.get_my_files_folder().await.unwrap();
    let folder = alice
        .create_folder(&root.uid, "Read only", None)
        .await
        .unwrap();
    let file = alice
        .upload_file(&folder, "notes.txt", "text/plain", b"notes")
        .await
        .unwrap();
    alice
        .share_node(&folder, &[(BOB.to_owned(), MemberRole::Viewer)], None)
        .await
        .unwrap();
    let bobs = bob.list_incoming_invitations().await.unwrap();
    bob.accept_invitation(&bobs[0].invitation_id).await.unwrap();

    let refused = bob.create_folder(&folder, "Mine", None).await;
    assert_eq!(api_code(&refused), Some(ResponseCode::NotEnoughPermissions));
    let refused = bob
        .upload_file(&folder, "mine.txt", "text/plain", b"mine")
        .await;
    assert_eq!(api_code(&refused), Some(ResponseCode::NotEnoughPermissions));
    let refused = bob.rename_node(&file, "renamed.txt", None).await;
    assert_eq!(api_code(&refused), Some(ResponseCode::NotEnoughPermissions));
    let refused = bob.trash_nodes(std::slice::from_ref(&file)).await.unwrap();
    assert_eq!(
        api_code(&refused[0].1),
        Some(ResponseCode::NotEnoughPermissions)
    );
    assert_eq!(alice.download_file(&file).await.unwrap(), b"notes");
}

#[tokio::test]
async fn members_follow_changes_below_a_shared_folder() {
    let (instance, alice, bob) = alice_and_bob().await;
    instance.create_user("carol", PASSWORD).await;
    let carol = instance.drive("carol", PASSWORD).await;
    let root = alice.get_my_files_folder().await.unwrap();
    let folder = alice.create_folder(&root.uid, "Team", None).await.unwrap();
    alice
        .share_node(&folder, &[(BOB.to_owned(), MemberRole::Viewer)], None)
        .await
        .unwrap();
    let bobs = bob.list_incoming_invitations().await.unwrap();
    bob.accept_invitation(&bobs[0].invitation_id).await.unwrap();

    // Bob follows the events of Alice's volume from the shared folder.
    let scope = bob
        .get_node(&folder)
        .await
        .unwrap()
        .unwrap()
        .tree_event_scope_id();
    let seeded = bob.enumerate_events(&scope, None).await.unwrap();
    let [DriveEvent::CursorAdvanced { id: cursor }] = seeded.as_slice() else {
        panic!("seeding yields one cursor, got {seeded:?}");
    };
    // Someone without a share on the volume cannot.
    assert!(carol.enumerate_events(&scope, None).await.is_err());

    let notes = alice
        .upload_file(&folder, "notes.txt", "text/plain", b"agenda")
        .await
        .unwrap();
    let private = alice
        .upload_file(&root.uid, "diary.txt", "text/plain", b"secret")
        .await
        .unwrap();
    alice.rename_node(&folder, "Team 2026", None).await.unwrap();
    alice
        .trash_nodes(std::slice::from_ref(&notes))
        .await
        .unwrap();
    alice.empty_trash().await.unwrap();

    let events = bob.enumerate_events(&scope, Some(cursor)).await.unwrap();
    let mut updated = Vec::new();
    let mut deleted = Vec::new();
    for event in &events {
        match event {
            DriveEvent::NodeUpdated {
                node_uid,
                parent_node_uid,
                ..
            } => {
                // The shared folder's parent is not Bob's to see.
                let expected = (node_uid != &folder).then_some(&folder);
                assert_eq!(parent_node_uid.as_ref(), expected, "{node_uid:?}");
                updated.push(node_uid.clone());
            }
            DriveEvent::NodeDeleted {
                node_uid,
                parent_node_uid,
                ..
            } => {
                assert_eq!(parent_node_uid.as_ref(), Some(&folder));
                deleted.push(node_uid.clone());
            }
            other => panic!("unexpected event {other:?}"),
        }
    }
    assert!(updated.contains(&notes), "{events:?}");
    assert!(updated.contains(&folder), "{events:?}");
    assert_eq!(deleted, std::slice::from_ref(&notes));
    assert!(!updated.contains(&private) && !updated.contains(&root.uid));

    // Bob's cursor moved past Alice's private changes too.
    let last = events.last().unwrap().id();
    assert!(
        bob.enumerate_events(&scope, Some(last))
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn unsharing_a_node_removes_members_invitations_and_its_link() {
    let (instance, alice, bob) = alice_and_bob().await;
    instance.create_user("carol", PASSWORD).await;
    let root = alice.get_my_files_folder().await.unwrap();
    let folder = alice.create_folder(&root.uid, "Trip", None).await.unwrap();
    alice
        .share_node(&folder, &[(BOB.to_owned(), MemberRole::Editor)], None)
        .await
        .unwrap();
    let bobs = bob.list_incoming_invitations().await.unwrap();
    bob.accept_invitation(&bobs[0].invitation_id).await.unwrap();
    alice
        .share_node(
            &folder,
            &[("carol@conformance.test".to_owned(), MemberRole::Viewer)],
            None,
        )
        .await
        .unwrap();
    let url = alice
        .create_public_link(&folder, MemberRole::Viewer, None, None)
        .await
        .unwrap()
        .url
        .unwrap();

    // Only the owner or an admin may stop sharing.
    assert_eq!(
        api_code(&bob.unshare_node(&folder).await),
        Some(ResponseCode::NotEnoughPermissions)
    );
    alice.unshare_node(&folder).await.unwrap();

    assert!(!alice.get_node(&folder).await.unwrap().unwrap().is_shared);
    assert!(alice.list_share_members(&folder).await.unwrap().is_empty());
    assert!(
        alice
            .enumerate_shared_by_me_node_uids()
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        bob.enumerate_shared_with_me_node_uids()
            .await
            .unwrap()
            .is_empty()
    );
    assert!(bob.get_node(&folder).await.unwrap_or(None).is_none());
    let carol = instance.drive("carol", PASSWORD).await;
    assert!(carol.list_incoming_invitations().await.unwrap().is_empty());
    assert!(
        proton_drive_rs::ProtonDrivePublicLinkClient::open(instance.client_config(), &url, None)
            .await
            .is_err()
    );

    // A node that is not shared has nothing to unshare; it can be shared
    // again.
    alice.unshare_node(&folder).await.unwrap();
    alice
        .share_node(&folder, &[(BOB.to_owned(), MemberRole::Viewer)], None)
        .await
        .unwrap();
    assert!(alice.get_node(&folder).await.unwrap().unwrap().is_shared);
}

#[tokio::test]
async fn editors_share_on_when_the_share_lets_them() {
    let (instance, alice, bob) = alice_and_bob().await;
    instance.create_user("carol", PASSWORD).await;
    let carol = instance.drive("carol", PASSWORD).await;
    carol.get_my_files_folder().await.unwrap();
    let root = alice.get_my_files_folder().await.unwrap();
    let folder = alice.create_folder(&root.uid, "Band", None).await.unwrap();
    alice
        .share_node(&folder, &[(BOB.to_owned(), MemberRole::Editor)], None)
        .await
        .unwrap();
    let bobs = bob.list_incoming_invitations().await.unwrap();
    bob.accept_invitation(&bobs[0].invitation_id).await.unwrap();
    let carol_email = "carol@conformance.test".to_owned();

    assert_eq!(alice.editors_can_share(&folder).await.unwrap(), Some(false));
    let refused = bob
        .share_node(&folder, &[(carol_email.clone(), MemberRole::Viewer)], None)
        .await;
    assert_eq!(api_code(&refused), Some(ResponseCode::NotEnoughPermissions));
    // Only the owner or an admin may change the setting.
    assert_eq!(
        api_code(&bob.set_editors_can_share(&folder, true).await),
        Some(ResponseCode::NotEnoughPermissions)
    );

    alice.set_editors_can_share(&folder, true).await.unwrap();
    assert_eq!(bob.editors_can_share(&folder).await.unwrap(), Some(true));
    // Bob may now invite, but grant no more than he has.
    let refused = bob
        .share_node(&folder, &[(carol_email.clone(), MemberRole::Admin)], None)
        .await;
    assert_eq!(api_code(&refused), Some(ResponseCode::NotEnoughPermissions));
    bob.share_node(&folder, &[(carol_email, MemberRole::Editor)], None)
        .await
        .unwrap();
    let carols = carol.list_incoming_invitations().await.unwrap();
    carol
        .accept_invitation(&carols[0].invitation_id)
        .await
        .unwrap();
    assert_eq!(carol.get_node(&folder).await.unwrap().unwrap().name, "Band");
    // And make a public link.
    bob.create_public_link(&folder, MemberRole::Viewer, None, None)
        .await
        .unwrap();

    // Turned off again, he can no longer.
    alice.set_editors_can_share(&folder, false).await.unwrap();
    let link = bob.get_public_link(&folder).await.unwrap().unwrap();
    assert_eq!(
        api_code(&bob.remove_public_link(&link).await),
        Some(ResponseCode::NotEnoughPermissions)
    );
}
