//! Test support: an in-memory [`Store`](crate::ports::Store), a sample
//! account and the client half of SRP (from the real SDK). Enabled by the
//! `testing` feature for other crates' tests.

use std::sync::Mutex;

use async_trait::async_trait;
use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;

use crate::Result;
use crate::ids::{AddressId, AddressKeyId, HandshakeId, InviteId, SessionUid, UserId, UserKeyId};
use crate::model::{
    Address, AddressKey, AuditEntry, Handshake, Invite, NewAccount, PasswordChange, Session,
    SrpCredential, User, UserKey,
};
use crate::ports::{AccountStore, AuditStore, SessionStore, SettingsStore};
use crate::secret::TokenHash;
use crate::time::UnixTime;

#[derive(Debug, Default)]
struct State {
    accounts: Vec<NewAccount>,
    totp_steps: Vec<(UserId, i64)>,
    recovery: Vec<(UserId, TokenHash)>,
    handshakes: Vec<Handshake>,
    sessions: Vec<Session>,
    invites: Vec<Invite>,
    audit: Vec<AuditEntry>,
    settings: std::collections::BTreeMap<String, String>,
}

#[derive(Debug, Default)]
pub struct MemoryStore(Mutex<State>);

impl MemoryStore {
    pub fn add(&self, account: NewAccount) {
        self.0.lock().unwrap().accounts.push(account);
    }
}

/// An account whose password is `password`, with placeholder key material:
/// services never look inside keys.
pub fn test_account(username: &str, password: &[u8]) -> NewAccount {
    let verifier = proton_sdk::crypto::generate_verifier(
        password,
        psh_srp::SIGNED_MODULUS,
        psh_srp::BIT_LENGTH,
    )
    .unwrap();
    let user_id = UserId::generate();
    let address_id = AddressId::generate();
    let email = format!("{username}@example.test");
    NewAccount {
        user: User {
            id: user_id.clone(),
            username: username.into(),
            display_name: username.into(),
            email: email.clone(),
            created_at: UnixTime(1),
            max_space: 1 << 30,
            used_space: 0,
            srp: SrpCredential {
                version: psh_srp::AUTH_VERSION,
                salt: BASE64.decode(verifier.salt).unwrap(),
                verifier: BASE64.decode(verifier.verifier).unwrap(),
                modulus_id: psh_srp::MODULUS_ID.to_owned(),
            },
            totp_secret: None,
            disabled: false,
        },
        keys: vec![UserKey {
            id: UserKeyId::generate(),
            user_id: user_id.clone(),
            armored_private_key: "user key".into(),
            fingerprint: "00".into(),
            key_salt: vec![1; 16],
            primary: true,
            active: true,
        }],
        addresses: vec![Address {
            id: address_id.clone(),
            user_id,
            email,
            display_name: username.into(),
            order: 1,
            enabled: true,
            keys: vec![AddressKey {
                id: AddressKeyId::generate(),
                address_id,
                armored_private_key: "address key".into(),
                armored_public_key: "address public key".into(),
                fingerprint: "01".into(),
                token: Some("token".into()),
                signature: Some("signature".into()),
                primary: true,
                active: true,
            }],
        }],
    }
}

/// `(A, M1)` from the real client SDK.
pub fn client_proofs(password: &[u8], salt: &[u8], server_ephemeral: &[u8]) -> (Vec<u8>, Vec<u8>) {
    let proofs = proton_sdk::crypto::generate_proofs(
        psh_srp::AUTH_VERSION.into(),
        password,
        salt,
        psh_srp::SIGNED_MODULUS,
        server_ephemeral,
        psh_srp::BIT_LENGTH,
    )
    .unwrap();
    (proofs.client_ephemeral, proofs.client_proof)
}

#[async_trait]
impl AccountStore for MemoryStore {
    async fn create_account(&self, account: &NewAccount) -> Result<()> {
        self.add(account.clone());
        Ok(())
    }

    async fn user_by_login(&self, login: &str) -> Result<Option<User>> {
        let state = self.0.lock().unwrap();
        Ok(state
            .accounts
            .iter()
            .find(|a| a.user.username == login || a.addresses.iter().any(|ad| ad.email == login))
            .map(|a| a.user.clone()))
    }

    async fn user(&self, id: &UserId) -> Result<Option<User>> {
        let state = self.0.lock().unwrap();
        Ok(state
            .accounts
            .iter()
            .find(|a| &a.user.id == id)
            .map(|a| a.user.clone()))
    }

    async fn users(&self) -> Result<Vec<User>> {
        let state = self.0.lock().unwrap();
        Ok(state.accounts.iter().map(|a| a.user.clone()).collect())
    }

    async fn delete_user(&self, id: &UserId) -> Result<bool> {
        let mut state = self.0.lock().unwrap();
        let before = state.accounts.len();
        state.accounts.retain(|a| &a.user.id != id);
        Ok(state.accounts.len() != before)
    }

    async fn set_display_name(&self, id: &UserId, name: &str) -> Result<bool> {
        let mut state = self.0.lock().unwrap();
        let Some(account) = state
            .accounts
            .iter_mut()
            .find(|a| &a.user.id == id && !a.user.disabled)
        else {
            return Ok(false);
        };
        account.user.display_name = name.to_owned();
        Ok(true)
    }

    async fn set_quota(&self, id: &UserId, bytes: i64) -> Result<bool> {
        let mut state = self.0.lock().unwrap();
        let Some(account) = state.accounts.iter_mut().find(|a| &a.user.id == id) else {
            return Ok(false);
        };
        account.user.max_space = bytes;
        Ok(true)
    }

    async fn set_disabled(&self, id: &UserId, disabled: bool) -> Result<()> {
        let mut state = self.0.lock().unwrap();
        for a in state.accounts.iter_mut().filter(|a| &a.user.id == id) {
            a.user.disabled = disabled;
        }
        Ok(())
    }

    async fn set_totp_secret(
        &self,
        id: &UserId,
        secret: Option<&[u8]>,
        recovery: &[TokenHash],
    ) -> Result<()> {
        let mut state = self.0.lock().unwrap();
        for a in state.accounts.iter_mut().filter(|a| &a.user.id == id) {
            a.user.totp_secret = secret.map(<[u8]>::to_vec);
        }
        state.totp_steps.retain(|(u, _)| u != id);
        state.recovery.retain(|(u, _)| u != id);
        state
            .recovery
            .extend(recovery.iter().map(|code| (id.clone(), code.clone())));
        Ok(())
    }

    async fn consume_recovery_code(&self, id: &UserId, code: &TokenHash) -> Result<bool> {
        let mut state = self.0.lock().unwrap();
        let before = state.recovery.len();
        state.recovery.retain(|(u, c)| !(u == id && c == code));
        Ok(state.recovery.len() != before)
    }

    async fn recovery_codes_left(&self, id: &UserId) -> Result<u32> {
        let state = self.0.lock().unwrap();
        Ok(state.recovery.iter().filter(|(u, _)| u == id).count() as u32)
    }

    async fn consume_totp_step(&self, id: &UserId, step: i64) -> Result<bool> {
        let mut state = self.0.lock().unwrap();
        if state.totp_steps.iter().any(|(u, s)| u == id && *s >= step) {
            return Ok(false);
        }
        state.totp_steps.retain(|(u, _)| u != id);
        state.totp_steps.push((id.clone(), step));
        Ok(true)
    }

    async fn create_invite(&self, invite: &Invite) -> Result<()> {
        self.0.lock().unwrap().invites.push(invite.clone());
        Ok(())
    }

    async fn invites(&self) -> Result<Vec<Invite>> {
        let mut invites = self.0.lock().unwrap().invites.clone();
        invites.reverse();
        Ok(invites)
    }

    async fn invite(&self, token: &TokenHash) -> Result<Option<Invite>> {
        let state = self.0.lock().unwrap();
        Ok(state
            .invites
            .iter()
            .find(|i| &i.token_hash == token)
            .cloned())
    }

    async fn delete_invite(&self, id: &InviteId) -> Result<bool> {
        let mut state = self.0.lock().unwrap();
        let before = state.invites.len();
        state.invites.retain(|i| &i.id != id);
        Ok(state.invites.len() != before)
    }

    async fn redeem_invite(
        &self,
        token: &TokenHash,
        now: UnixTime,
        account: &NewAccount,
    ) -> Result<bool> {
        let mut state = self.0.lock().unwrap();
        let taken = state.accounts.iter().any(|a| {
            a.user.username == account.user.username
                || a.addresses
                    .iter()
                    .any(|ad| account.addresses.iter().any(|new| new.email == ad.email))
        });
        let Some(invite) = state
            .invites
            .iter_mut()
            .find(|i| &i.token_hash == token && i.open(now))
        else {
            return Ok(false);
        };
        if taken {
            return Err(crate::Error::AlreadyExists("username".into()));
        }
        invite.used_at = Some(now);
        invite.used_by = Some(account.user.id.clone());
        state.accounts.push(account.clone());
        Ok(true)
    }

    async fn change_password(&self, change: &PasswordChange) -> Result<bool> {
        let mut guard = self.0.lock().unwrap();
        let state = &mut *guard;
        let Some(account) = state
            .accounts
            .iter_mut()
            .find(|a| a.user.id == change.user_id)
        else {
            return Ok(false);
        };
        let mut stored: Vec<&str> = account.keys.iter().map(|k| k.id.as_str()).collect();
        let mut given: Vec<&str> = change.keys.iter().map(|(id, _)| id.as_str()).collect();
        stored.sort_unstable();
        given.sort_unstable();
        if stored.is_empty() || stored != given {
            return Ok(false);
        }
        account.user.srp = change.srp.clone();
        for key in &mut account.keys {
            if let Some((_, armored)) = change.keys.iter().find(|(id, _)| id == &key.id) {
                key.armored_private_key = armored.clone();
                key.key_salt = change.key_salt.clone();
            }
        }
        state
            .sessions
            .retain(|s| s.user_id != change.user_id || s.uid == change.keep_session);
        Ok(true)
    }

    async fn user_keys(&self, id: &UserId) -> Result<Vec<UserKey>> {
        let state = self.0.lock().unwrap();
        Ok(state
            .accounts
            .iter()
            .find(|a| &a.user.id == id)
            .map(|a| a.keys.clone())
            .unwrap_or_default())
    }

    async fn addresses(&self, id: &UserId) -> Result<Vec<Address>> {
        let state = self.0.lock().unwrap();
        Ok(state
            .accounts
            .iter()
            .find(|a| &a.user.id == id)
            .map(|a| a.addresses.clone())
            .unwrap_or_default())
    }

    async fn address_keys_by_email(&self, email: &str) -> Result<Option<Vec<AddressKey>>> {
        let state = self.0.lock().unwrap();
        Ok(state
            .accounts
            .iter()
            .flat_map(|a| &a.addresses)
            .find(|ad| ad.email == email)
            .map(|ad| ad.keys.clone()))
    }

    async fn address_by_email(&self, email: &str) -> Result<Option<Address>> {
        let email = email.to_lowercase();
        let state = self.0.lock().unwrap();
        Ok(state
            .accounts
            .iter()
            .flat_map(|a| &a.addresses)
            .find(|ad| ad.email == email)
            .cloned())
    }
}

#[async_trait]
impl AuditStore for MemoryStore {
    async fn append_audit(&self, entry: &AuditEntry) -> Result<()> {
        let mut state = self.0.lock().unwrap();
        let id = state.audit.last().map_or(1, |last| last.id + 1);
        state.audit.push(AuditEntry {
            id,
            ..entry.clone()
        });
        Ok(())
    }

    async fn audit(&self, before: Option<i64>, limit: u32) -> Result<Vec<AuditEntry>> {
        let state = self.0.lock().unwrap();
        Ok(state
            .audit
            .iter()
            .rev()
            .filter(|entry| before.is_none_or(|before| entry.id < before))
            .take(limit as usize)
            .cloned()
            .collect())
    }

    async fn prune_audit(&self, cutoff: UnixTime) -> Result<u64> {
        let mut state = self.0.lock().unwrap();
        let before = state.audit.len();
        state.audit.retain(|entry| entry.at >= cutoff);
        Ok((before - state.audit.len()) as u64)
    }
}

#[async_trait]
impl SessionStore for MemoryStore {
    async fn put_handshake(&self, handshake: &Handshake) -> Result<()> {
        self.0.lock().unwrap().handshakes.push(handshake.clone());
        Ok(())
    }

    async fn take_handshake(&self, id: &HandshakeId) -> Result<Option<Handshake>> {
        let mut state = self.0.lock().unwrap();
        let index = state.handshakes.iter().position(|h| &h.id == id);
        Ok(index.map(|i| state.handshakes.remove(i)))
    }

    async fn insert_session(&self, session: &Session) -> Result<()> {
        self.0.lock().unwrap().sessions.push(session.clone());
        Ok(())
    }

    async fn session(&self, uid: &SessionUid) -> Result<Option<Session>> {
        let state = self.0.lock().unwrap();
        Ok(state.sessions.iter().find(|s| &s.uid == uid).cloned())
    }

    async fn update_session(&self, session: &Session) -> Result<()> {
        let mut state = self.0.lock().unwrap();
        for s in state.sessions.iter_mut().filter(|s| s.uid == session.uid) {
            *s = session.clone();
        }
        Ok(())
    }

    async fn replace_refreshed(&self, session: &Session, expected: &TokenHash) -> Result<bool> {
        let mut state = self.0.lock().unwrap();
        match state
            .sessions
            .iter_mut()
            .find(|s| s.uid == session.uid && &s.refresh_hash == expected)
        {
            Some(s) => {
                *s = session.clone();
                Ok(true)
            }
            None => Ok(false),
        }
    }

    async fn delete_session(&self, uid: &SessionUid) -> Result<()> {
        self.0.lock().unwrap().sessions.retain(|s| &s.uid != uid);
        Ok(())
    }

    async fn delete_user_sessions(&self, user: &UserId) -> Result<u64> {
        let mut state = self.0.lock().unwrap();
        let before = state.sessions.len();
        state.sessions.retain(|s| &s.user_id != user);
        Ok((before - state.sessions.len()) as u64)
    }

    async fn delete_user_session(&self, user: &UserId, uid: &SessionUid) -> Result<bool> {
        let mut state = self.0.lock().unwrap();
        let before = state.sessions.len();
        state
            .sessions
            .retain(|s| !(&s.user_id == user && &s.uid == uid));
        Ok(state.sessions.len() != before)
    }

    async fn delete_other_sessions(&self, user: &UserId, keep: &SessionUid) -> Result<u64> {
        let mut state = self.0.lock().unwrap();
        let before = state.sessions.len();
        state
            .sessions
            .retain(|s| &s.user_id != user || &s.uid == keep);
        Ok((before - state.sessions.len()) as u64)
    }

    async fn user_sessions(&self, user: &UserId, now: UnixTime) -> Result<Vec<Session>> {
        let state = self.0.lock().unwrap();
        let mut sessions: Vec<Session> = state
            .sessions
            .iter()
            .filter(|s| &s.user_id == user && s.refresh_expires_at > now)
            .cloned()
            .collect();
        sessions.sort_by_key(|s| std::cmp::Reverse(s.last_seen_at));
        Ok(sessions)
    }

    async fn purge_expired(&self, now: UnixTime) -> Result<u64> {
        let mut state = self.0.lock().unwrap();
        let before = state.sessions.len() + state.handshakes.len();
        state.sessions.retain(|s| s.refresh_expires_at > now);
        state.handshakes.retain(|h| h.expires_at > now);
        Ok((before - state.sessions.len() - state.handshakes.len()) as u64)
    }
}

#[async_trait]
impl SettingsStore for MemoryStore {
    async fn settings(&self) -> Result<Vec<(String, String)>> {
        let state = self.0.lock().unwrap();
        Ok(state
            .settings
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect())
    }

    async fn put_settings(&self, changes: &[(String, Option<String>)]) -> Result<()> {
        let mut state = self.0.lock().unwrap();
        for (key, value) in changes {
            match value {
                Some(value) => state.settings.insert(key.clone(), value.clone()),
                None => state.settings.remove(key),
            };
        }
        Ok(())
    }
}
