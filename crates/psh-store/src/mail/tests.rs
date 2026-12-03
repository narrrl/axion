use psh_domain::Error;
use psh_domain::ids::{BlockId, MailId};
use psh_domain::model::mail::{MailMessage, MailUpdate, Mailbox};
use psh_domain::ports::{AccountStore, FileStore, MailStore};
use psh_domain::time::UnixTime;

use crate::files::tests::{T0, fixture};

fn message(address: &psh_domain::ids::AddressId, at: i64, size: i64) -> MailMessage {
    MailMessage {
        id: MailId::generate(),
        address_id: address.clone(),
        mailbox: Mailbox::Inbox,
        seen: false,
        flagged: false,
        received_at: UnixTime(T0.0 + at),
        size,
        blob_id: BlockId::generate(),
        header: "-----BEGIN PGP MESSAGE-----".into(),
    }
}

#[tokio::test]
async fn mail_is_filed_paged_and_counted() {
    let f = fixture().await;
    let address = f.store.addresses(&f.user).await.unwrap()[0].id.clone();
    let used = f.store.user(&f.user).await.unwrap().unwrap().used_space;

    let first = message(&address, 1, 100);
    let second = message(&address, 2, 200);
    let third = message(&address, 3, 300);
    for m in [&first, &second, &third] {
        f.store.insert_mail(&f.user, m).await.unwrap();
    }
    assert_eq!(
        f.store.user(&f.user).await.unwrap().unwrap().used_space,
        used + 600
    );

    // Newest first, paged.
    let page = f
        .store
        .mail_messages(&f.user, Mailbox::Inbox, 0, 2)
        .await
        .unwrap();
    assert_eq!(page, vec![third.clone(), second.clone()]);
    let page = f
        .store
        .mail_messages(&f.user, Mailbox::Inbox, 1, 2)
        .await
        .unwrap();
    assert_eq!(page, vec![first.clone()]);

    let moved = f
        .store
        .update_mail(
            &f.user,
            &second.id,
            &MailUpdate {
                mailbox: Some(Mailbox::Archive),
                seen: Some(true),
                flagged: None,
            },
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(moved.mailbox, Mailbox::Archive);
    assert!(moved.seen && !moved.flagged);
    assert_eq!(
        f.store.mail_message(&f.user, &second.id).await.unwrap(),
        Some(moved)
    );

    let counts = f.store.mail_counts(&f.user).await.unwrap();
    let count = |mailbox| {
        let c = counts.iter().find(|c| c.mailbox == mailbox).unwrap();
        (c.total, c.unread)
    };
    assert_eq!(count(Mailbox::Inbox), (2, 2));
    assert_eq!(count(Mailbox::Archive), (1, 0));
    assert_eq!(count(Mailbox::Trash), (0, 0));

    // Deleting gives the space back and queues the body for the sweep.
    assert!(f.store.delete_mail(&f.user, &third.id).await.unwrap());
    assert!(!f.store.delete_mail(&f.user, &third.id).await.unwrap());
    assert_eq!(
        f.store.user(&f.user).await.unwrap().unwrap().used_space,
        used + 300
    );
    assert!(
        f.store
            .orphan_blobs(100)
            .await
            .unwrap()
            .contains(&third.blob_id)
    );
}

#[tokio::test]
async fn mail_is_private_and_bounded_by_the_quota() {
    let f = fixture().await;
    let address = f.store.addresses(&f.user).await.unwrap()[0].id.clone();
    let user = f.store.user(&f.user).await.unwrap().unwrap();
    let room = user.max_space - user.used_space;

    let mine = message(&address, 1, 10);
    f.store.insert_mail(&f.user, &mine).await.unwrap();
    assert!(matches!(
        f.store
            .insert_mail(&f.user, &message(&address, 2, room))
            .await,
        Err(Error::QuotaExceeded)
    ));

    let other = psh_domain::testing::test_account("bob", b"pw");
    f.store.create_account(&other).await.unwrap();
    let bob = &other.user.id;
    assert_eq!(f.store.mail_message(bob, &mine.id).await.unwrap(), None);
    assert_eq!(
        f.store
            .update_mail(bob, &mine.id, &MailUpdate::default())
            .await
            .unwrap(),
        None
    );
    assert!(!f.store.delete_mail(bob, &mine.id).await.unwrap());

    // Deleting the account takes its mail, and the bodies go to the sweep.
    assert!(f.store.delete_user(&f.user).await.unwrap());
    assert!(
        f.store
            .orphan_blobs(100)
            .await
            .unwrap()
            .contains(&mine.blob_id)
    );
}
