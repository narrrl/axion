use std::time::Duration;

use psh_domain::Error;
use psh_domain::ids::{HandshakeId, SessionUid};
use psh_domain::model::{AuditEntry, Handshake, Invite, PasswordChange, Session, SrpCredential};
use psh_domain::ports::{AccountStore, AuditStore, SessionStore};
use psh_domain::secret::TokenHash;
use psh_domain::testing::test_account;
use psh_domain::time::UnixTime;

use crate::SqlStore;

async fn store() -> SqlStore {
    crate::testing::store().await
}

fn session(user: &psh_domain::ids::UserId, now: UnixTime) -> Session {
    Session {
        uid: SessionUid::generate(),
        user_id: user.clone(),
        access_hash: TokenHash::of("access"),
        refresh_hash: TokenHash::of("refresh"),
        access_expires_at: now.plus(Duration::from_secs(60)),
        refresh_expires_at: now.plus(Duration::from_secs(600)),
        password_scope_until: now.plus(Duration::from_secs(30)),
        awaiting_second_factor: true,
        created_at: now,
        last_seen_at: now,
        app_version: "external-drive-test@1.0.0".into(),
        user_agent: Some("tests".into()),
    }
}

#[tokio::test]
async fn accounts_round_trip() {
    let store = store().await;
    let account = test_account("alice", b"pw");
    store.create_account(&account).await.unwrap();

    let by_name = store.user_by_login("alice").await.unwrap().unwrap();
    let by_email = store
        .user_by_login("alice@example.test")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(by_name.id, account.user.id);
    assert_eq!(by_email.id, account.user.id);
    assert_eq!(by_name.srp.verifier, account.user.srp.verifier);
    assert!(store.user_by_login("bob").await.unwrap().is_none());

    let keys = store.user_keys(&account.user.id).await.unwrap();
    assert_eq!(keys.len(), 1);
    assert_eq!(keys[0].key_salt, account.keys[0].key_salt);
    assert!(keys[0].primary && keys[0].active);

    let addresses = store.addresses(&account.user.id).await.unwrap();
    assert_eq!(addresses.len(), 1);
    assert_eq!(addresses[0].keys[0].token.as_deref(), Some("token"));
    let public = store
        .address_keys_by_email("alice@example.test")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(public[0].armored_public_key, "address public key");
    assert!(store.address_keys_by_email("x@y").await.unwrap().is_none());
    let address = store
        .address_by_email("Alice@Example.Test")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(address.id, addresses[0].id);
    assert_eq!(address.user_id, account.user.id);
    assert_eq!(address.keys.len(), 1);
    assert!(store.address_by_email("x@y").await.unwrap().is_none());

    assert_eq!(store.users().await.unwrap().len(), 1);
}

#[tokio::test]
async fn duplicate_usernames_are_rejected() {
    let store = store().await;
    store
        .create_account(&test_account("alice", b"pw"))
        .await
        .unwrap();
    let err = store
        .create_account(&test_account("alice", b"pw"))
        .await
        .unwrap_err();
    assert!(matches!(err, Error::AlreadyExists(_)), "{err:?}");
    // The failed insert left nothing half-written.
    assert_eq!(store.users().await.unwrap().len(), 1);
}

#[tokio::test]
async fn totp_steps_only_move_forward() {
    let store = store().await;
    let account = test_account("alice", b"pw");
    store.create_account(&account).await.unwrap();
    let id = &account.user.id;

    let codes = [TokenHash::of("aaaa-1111"), TokenHash::of("bbbb-2222")];
    store
        .set_totp_secret(id, Some(&[1, 2, 3]), &codes)
        .await
        .unwrap();
    assert_eq!(store.recovery_codes_left(id).await.unwrap(), 2);
    assert!(store.consume_recovery_code(id, &codes[0]).await.unwrap());
    assert!(!store.consume_recovery_code(id, &codes[0]).await.unwrap());
    assert_eq!(store.recovery_codes_left(id).await.unwrap(), 1);
    assert_eq!(
        store.user(id).await.unwrap().unwrap().totp_secret,
        Some(vec![1, 2, 3])
    );
    assert!(store.consume_totp_step(id, 10).await.unwrap());
    assert!(!store.consume_totp_step(id, 10).await.unwrap());
    assert!(!store.consume_totp_step(id, 9).await.unwrap());
    assert!(store.consume_totp_step(id, 11).await.unwrap());

    store.set_totp_secret(id, None, &[]).await.unwrap();
    assert!(store.user(id).await.unwrap().unwrap().totp_secret.is_none());
    assert_eq!(store.recovery_codes_left(id).await.unwrap(), 0);
}

#[tokio::test]
async fn password_change_replaces_keys_and_verifier_and_ends_other_sessions() {
    let store = store().await;
    let account = test_account("alice", b"pw");
    store.create_account(&account).await.unwrap();
    let id = &account.user.id;
    let now = UnixTime(1_000);
    let kept = session(id, now);
    let other = session(id, now);
    store.insert_session(&kept).await.unwrap();
    store.insert_session(&other).await.unwrap();
    let keys: Vec<_> = account
        .keys
        .iter()
        .map(|key| (key.id.clone(), "relocked".to_owned()))
        .collect();
    let srp = SrpCredential {
        version: 4,
        salt: vec![3; 10],
        verifier: vec![4; 256],
        modulus_id: "other-modulus".into(),
    };
    let change = |keys: Vec<_>| PasswordChange {
        user_id: id.clone(),
        srp: srp.clone(),
        key_salt: vec![5; 16],
        keys,
        keep_session: kept.uid.clone(),
    };

    // A key list that is not exactly the user's writes nothing.
    assert!(!store.change_password(&change(Vec::new())).await.unwrap());
    let mut extra = keys.clone();
    extra.push((psh_domain::ids::UserKeyId::generate(), "x".into()));
    assert!(!store.change_password(&change(extra)).await.unwrap());
    assert!(store.session(&other.uid).await.unwrap().is_some());
    assert_eq!(
        store.user(id).await.unwrap().unwrap().srp.verifier,
        account.user.srp.verifier
    );

    assert!(store.change_password(&change(keys)).await.unwrap());
    let user = store.user(id).await.unwrap().unwrap();
    assert_eq!(user.srp.verifier, vec![4; 256]);
    assert_eq!(user.srp.modulus_id, "other-modulus");
    let stored = store.user_keys(id).await.unwrap();
    assert!(
        stored
            .iter()
            .all(|key| key.armored_private_key == "relocked" && key.key_salt == vec![5; 16])
    );
    assert!(store.session(&kept.uid).await.unwrap().is_some());
    assert!(store.session(&other.uid).await.unwrap().is_none());
}

#[tokio::test]
async fn an_invite_is_redeemed_once_and_only_with_the_account() {
    let store = store().await;
    let taken = test_account("alice", b"pw");
    store.create_account(&taken).await.unwrap();
    let invite = Invite {
        id: psh_domain::ids::InviteId::generate(),
        token_hash: TokenHash::of("invite token"),
        max_space: 7,
        created_at: UnixTime(10),
        expires_at: UnixTime(100),
        used_at: None,
        used_by: None,
    };
    store.create_invite(&invite).await.unwrap();
    let hash = &invite.token_hash;

    // A taken username rolls back and leaves the invite open.
    assert!(matches!(
        store.redeem_invite(hash, UnixTime(20), &taken).await,
        Err(Error::AlreadyExists(_))
    ));
    assert!(
        store
            .invite(hash)
            .await
            .unwrap()
            .unwrap()
            .open(UnixTime(20))
    );

    // An expired invite creates nothing.
    let late = test_account("late", b"pw");
    assert!(
        !store
            .redeem_invite(hash, UnixTime(100), &late)
            .await
            .unwrap()
    );
    assert!(store.user(&late.user.id).await.unwrap().is_none());

    let bob = test_account("bob", b"pw");
    assert!(store.redeem_invite(hash, UnixTime(30), &bob).await.unwrap());
    let used = store.invite(hash).await.unwrap().unwrap();
    assert_eq!(used.used_at, Some(UnixTime(30)));
    assert_eq!(used.used_by.as_ref(), Some(&bob.user.id));
    let carol = test_account("carol", b"pw");
    assert!(
        !store
            .redeem_invite(hash, UnixTime(31), &carol)
            .await
            .unwrap()
    );
    assert!(store.user(&carol.user.id).await.unwrap().is_none());

    // Deleting the user keeps the record of the used invite.
    store.delete_user(&bob.user.id).await.unwrap();
    let listed = store.invites().await.unwrap();
    assert_eq!(listed.len(), 1);
    assert!(listed[0].used_by.is_none());
    assert!(store.delete_invite(&invite.id).await.unwrap());
    assert!(store.invites().await.unwrap().is_empty());
}

#[tokio::test]
async fn handshakes_are_taken_once() {
    let store = store().await;
    let handshake = Handshake {
        id: HandshakeId::generate(),
        username: "ghost".into(),
        user_id: None,
        secret: vec![1; 256],
        server_ephemeral: vec![2; 256],
        expires_at: UnixTime(100),
    };
    store.put_handshake(&handshake).await.unwrap();
    let taken = store.take_handshake(&handshake.id).await.unwrap().unwrap();
    assert_eq!(taken.secret, handshake.secret);
    assert!(taken.user_id.is_none());
    assert!(store.take_handshake(&handshake.id).await.unwrap().is_none());
}

#[tokio::test]
async fn sessions_round_trip_and_refresh_is_compare_and_swap() {
    let store = store().await;
    let account = test_account("alice", b"pw");
    store.create_account(&account).await.unwrap();
    let now = UnixTime(1_000);
    let mut s = session(&account.user.id, now);
    store.insert_session(&s).await.unwrap();

    let loaded = store.session(&s.uid).await.unwrap().unwrap();
    assert!(loaded.access_hash.matches("access"));
    assert!(loaded.awaiting_second_factor);
    assert_eq!(loaded.user_agent.as_deref(), Some("tests"));

    s.awaiting_second_factor = false;
    store.update_session(&s).await.unwrap();
    assert!(
        !store
            .session(&s.uid)
            .await
            .unwrap()
            .unwrap()
            .awaiting_second_factor
    );

    let old = s.refresh_hash.clone();
    s.refresh_hash = TokenHash::of("refresh-2");
    assert!(store.replace_refreshed(&s, &old).await.unwrap());
    // A second refresh with the spent token loses.
    assert!(!store.replace_refreshed(&s, &old).await.unwrap());

    store.delete_session(&s.uid).await.unwrap();
    assert!(store.session(&s.uid).await.unwrap().is_none());
}

#[tokio::test]
async fn deleting_a_user_cascades() {
    let store = store().await;
    let account = test_account("alice", b"pw");
    store.create_account(&account).await.unwrap();
    let s = session(&account.user.id, UnixTime(1));
    store.insert_session(&s).await.unwrap();

    assert!(store.delete_user(&account.user.id).await.unwrap());
    assert!(store.session(&s.uid).await.unwrap().is_none());
    assert!(store.user_keys(&account.user.id).await.unwrap().is_empty());
    assert!(
        store
            .address_keys_by_email("alice@example.test")
            .await
            .unwrap()
            .is_none()
    );
    assert!(!store.delete_user(&account.user.id).await.unwrap());
}

#[tokio::test]
async fn purge_drops_only_expired_rows() {
    let store = store().await;
    let account = test_account("alice", b"pw");
    store.create_account(&account).await.unwrap();
    let fresh = session(&account.user.id, UnixTime(10_000));
    let stale = session(&account.user.id, UnixTime(0));
    store.insert_session(&fresh).await.unwrap();
    store.insert_session(&stale).await.unwrap();

    assert_eq!(store.purge_expired(UnixTime(5_000)).await.unwrap(), 1);
    assert!(store.session(&fresh.uid).await.unwrap().is_some());
    assert!(store.session(&stale.uid).await.unwrap().is_none());
    assert_eq!(
        store.delete_user_sessions(&account.user.id).await.unwrap(),
        1
    );
}

#[tokio::test]
async fn instance_secrets_are_created_once() {
    let store = store().await;
    let first = store.instance_secret("k", || vec![1]).await.unwrap();
    let second = store.instance_secret("k", || vec![2]).await.unwrap();
    assert_eq!(first, vec![1]);
    assert_eq!(second, vec![1]);
}

#[tokio::test]
async fn audit_entries_page_newest_first_and_prune_by_age() {
    let store = store().await;
    for (at, action) in [
        (10, "account.create"),
        (20, "account.quota"),
        (30, "invite.create"),
    ] {
        store
            .append_audit(&AuditEntry {
                id: 0,
                at: UnixTime(at),
                actor: "cli".into(),
                action: action.into(),
                target: Some("alice".into()),
                outcome: "ok".into(),
            })
            .await
            .unwrap();
    }
    let all = store.audit(None, 10).await.unwrap();
    let actions: Vec<&str> = all.iter().map(|entry| entry.action.as_str()).collect();
    assert_eq!(
        actions,
        ["invite.create", "account.quota", "account.create"]
    );
    let older = store.audit(Some(all[0].id), 1).await.unwrap();
    assert_eq!(older.len(), 1);
    assert_eq!(older[0].action, "account.quota");
    assert_eq!(store.prune_audit(UnixTime(20)).await.unwrap(), 1);
    assert_eq!(store.audit(None, 10).await.unwrap().len(), 2);
}

#[tokio::test]
async fn user_sessions_lists_live_sessions_most_recent_first() {
    let store = store().await;
    let account = test_account("alice", b"pw");
    store.create_account(&account).await.unwrap();
    let user = &account.user.id;
    let now = UnixTime(1_000);
    let mut older = session(user, now);
    older.last_seen_at = UnixTime(900);
    let newer = session(user, now);
    let mut expired = session(user, now);
    expired.refresh_expires_at = UnixTime(999);
    for s in [&older, &newer, &expired] {
        store.insert_session(s).await.unwrap();
    }
    let live = store.user_sessions(user, now).await.unwrap();
    let uids: Vec<_> = live.iter().map(|s| s.uid.clone()).collect();
    assert_eq!(uids, [newer.uid, older.uid]);
}

#[tokio::test]
async fn sessions_end_one_at_a_time_or_all_but_one() {
    let store = store().await;
    let alice = test_account("alice", b"pw");
    let bob = test_account("bob", b"pw");
    store.create_account(&alice).await.unwrap();
    store.create_account(&bob).await.unwrap();
    let now = UnixTime(1_000);
    let [a1, a2, a3] = [(); 3].map(|()| session(&alice.user.id, now));
    let b1 = session(&bob.user.id, now);
    for s in [&a1, &a2, &a3, &b1] {
        store.insert_session(s).await.unwrap();
    }
    // Another user's session is not alice's to end.
    assert!(
        !store
            .delete_user_session(&alice.user.id, &b1.uid)
            .await
            .unwrap()
    );
    assert!(
        store
            .delete_user_session(&alice.user.id, &a2.uid)
            .await
            .unwrap()
    );
    assert_eq!(
        store
            .delete_other_sessions(&alice.user.id, &a1.uid)
            .await
            .unwrap(),
        1
    );
    let left = store.user_sessions(&alice.user.id, now).await.unwrap();
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].uid, a1.uid);
    assert!(store.session(&b1.uid).await.unwrap().is_some());
}

#[tokio::test]
async fn settings_are_set_and_cleared_together() {
    use psh_domain::ports::SettingsStore;
    let store = store().await;
    assert!(store.settings().await.unwrap().is_empty());
    store
        .put_settings(&[
            ("name".into(), Some("Ours".into())),
            ("announcement".into(), Some("Maintenance at 9".into())),
        ])
        .await
        .unwrap();
    store
        .put_settings(&[
            ("name".into(), Some("Theirs".into())),
            ("announcement".into(), None),
        ])
        .await
        .unwrap();
    assert_eq!(
        store.settings().await.unwrap(),
        [("name".to_owned(), "Theirs".to_owned())]
    );
}

#[tokio::test]
async fn plugins_and_repositories_round_trip() {
    use psh_domain::model::plugins::{InstalledPlugin, PluginRepository};
    use psh_domain::ports::PluginStore;
    let store = store().await;
    let repository = PluginRepository {
        url: "https://plugins.example/".into(),
        public_key: "key".into(),
        added_at: UnixTime(5),
    };
    store.put_plugin_repository(&repository).await.unwrap();
    store
        .put_plugin_repository(&PluginRepository {
            public_key: "rotated".into(),
            ..repository.clone()
        })
        .await
        .unwrap();
    let listed = store.plugin_repositories().await.unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].public_key, "rotated");
    assert_eq!(listed[0].added_at, UnixTime(5));

    let mut plugin = InstalledPlugin {
        id: "markdown".into(),
        version: "0.1.0".into(),
        repository: repository.url.clone(),
        enabled: true,
        manifest: "{}".into(),
        permissions: "[]".into(),
        config: "{}".into(),
        installed_at: UnixTime(7),
    };
    store.put_plugin(&plugin).await.unwrap();
    plugin.version = "0.2.0".into();
    plugin.enabled = false;
    store.put_plugin(&plugin).await.unwrap();
    assert_eq!(store.plugins().await.unwrap(), [plugin]);

    store
        .plugin_kv_put("markdown", "a", Some("1"), 2)
        .await
        .unwrap();
    store
        .plugin_kv_put("markdown", "a", Some("2"), 2)
        .await
        .unwrap();
    store
        .plugin_kv_put("markdown", "b", Some("3"), 2)
        .await
        .unwrap();
    assert!(matches!(
        store.plugin_kv_put("markdown", "c", Some("4"), 2).await,
        Err(Error::QuotaExceeded)
    ));
    assert_eq!(
        store
            .plugin_kv_get("markdown", "a")
            .await
            .unwrap()
            .as_deref(),
        Some("2")
    );
    store.plugin_kv_put("markdown", "b", None, 2).await.unwrap();
    assert_eq!(store.plugin_kv_get("markdown", "b").await.unwrap(), None);
    assert_eq!(store.plugin_kv_get("other", "a").await.unwrap(), None);

    store.delete_plugin("markdown").await.unwrap();
    assert_eq!(store.plugin_kv_get("markdown", "a").await.unwrap(), None);
    assert!(matches!(
        store.delete_plugin("markdown").await,
        Err(Error::NotFound(_))
    ));
    store
        .delete_plugin_repository(&repository.url)
        .await
        .unwrap();
    assert!(store.plugin_repositories().await.unwrap().is_empty());
}
