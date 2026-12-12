//! Sign-up through one-time invites.
//!
//! The operator makes an invite (`psh invite create`) and hands out its
//! link. The person who opens it chooses a username and password, and their
//! client generates everything secret: the user key locked with a
//! passphrase derived from the password, the address key and its token, and
//! the SRP verifier. The server receives only locked keys and the verifier,
//! as with `psh user create`, and never sees the password. Creating the
//! account and using up the invite is one transaction.

use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

use psh_srp::{AUTH_VERSION, BYTE_LENGTH, Moduli, SALT_LENGTH};
use zeroize::Zeroizing;

use crate::events::{Events, InstanceEvent};
use crate::ids::{AddressId, AddressKeyId, InviteId, UserId, UserKeyId};
use crate::model::{
    Address, AddressKey, AuditEntry, Invite, NewAccount, SrpCredential, User, UserKey,
};
use crate::ports::Store;
use crate::secret::{TokenHash, new_token};
use crate::services::admin::validate_username;
use crate::throttle::Throttle;
use crate::time::{Clock, UnixTime};
use crate::{Error, Result};

/// Longest armored key accepted at sign-up.
const MAX_ARMORED_KEY: usize = 64 * 1024;
/// Longest display name, in characters, as for `axion/v1/account/profile`.
const MAX_DISPLAY_NAME: usize = 80;
/// Throttle target shared by every invite token: guessing tokens is
/// braked per address and overall.
const THROTTLE_TARGET: &str = "invite";

/// What an invite link offers, shown before the person signs up.
#[derive(Debug, Clone)]
pub struct InviteOffer {
    /// Addresses are `{username}@{domain}`.
    pub domain: String,
    pub max_space: i64,
    pub expires_at: UnixTime,
}

/// A new account as the client prepared it.
#[derive(Debug)]
pub struct Signup {
    pub username: String,
    pub display_name: String,
    pub user_key: SignupUserKey,
    pub address_key: SignupAddressKey,
    pub srp: SrpCredential,
}

#[derive(Debug)]
pub struct SignupUserKey {
    /// Locked with the passphrase derived from the password and `key_salt`.
    pub armored: String,
    pub fingerprint: String,
    /// 16 bytes.
    pub key_salt: Vec<u8>,
}

#[derive(Debug)]
pub struct SignupAddressKey {
    /// Locked with a random passphrase.
    pub armored_private: String,
    pub armored_public: String,
    pub fingerprint: String,
    /// The passphrase encrypted to the user key.
    pub token: String,
    /// The user key's detached signature over the passphrase.
    pub signature: String,
}

#[derive(Debug, Clone)]
pub struct SignupService {
    store: Arc<dyn Store>,
    clock: Arc<dyn Clock>,
    moduli: Moduli,
    domain: String,
    throttle: Throttle,
    events: Events,
}

impl SignupService {
    pub fn new(
        store: Arc<dyn Store>,
        clock: Arc<dyn Clock>,
        moduli: Moduli,
        domain: impl Into<String>,
        throttle: Throttle,
    ) -> Self {
        Self {
            store,
            clock,
            moduli,
            domain: domain.into().trim().to_lowercase(),
            throttle,
            events: Events::default(),
        }
    }

    /// Report new accounts to `events`.
    pub fn with_events(mut self, events: Events) -> Self {
        self.events = events;
        self
    }

    /// A new invite for an account with `max_space` bytes, valid for `ttl`.
    /// The token is returned once; only its hash is stored.
    pub async fn create_invite(
        &self,
        max_space: i64,
        ttl: Duration,
    ) -> Result<(Invite, Zeroizing<String>)> {
        if max_space < 0 {
            return Err(Error::invalid("quota must not be negative"));
        }
        if ttl.is_zero() {
            return Err(Error::invalid("an invite must stay valid for some time"));
        }
        let now = self.clock.now();
        let token = new_token();
        let invite = Invite {
            id: InviteId::generate(),
            token_hash: TokenHash::of(&token),
            max_space,
            created_at: now,
            expires_at: now.plus(ttl),
            used_at: None,
            used_by: None,
        };
        self.store.create_invite(&invite).await?;
        tracing::info!(invite = %invite.id, "invite created");
        Ok((invite, token))
    }

    pub async fn invites(&self) -> Result<Vec<Invite>> {
        self.store.invites().await
    }

    pub async fn revoke(&self, id: &InviteId) -> Result<()> {
        if !self.store.delete_invite(id).await? {
            return Err(Error::NotFound("invite"));
        }
        tracing::info!(invite = %id, "invite revoked");
        Ok(())
    }

    /// `axion/v1/signup/check`: what an open invite offers. Unknown, used and
    /// expired tokens fail alike and count toward the throttle.
    pub async fn check(&self, token: &str, address: Option<IpAddr>) -> Result<InviteOffer> {
        self.throttle.check(THROTTLE_TARGET, address)?;
        let invite = self.open_invite(token, address).await?;
        Ok(InviteOffer {
            domain: self.domain.clone(),
            max_space: invite.max_space,
            expires_at: invite.expires_at,
        })
    }

    async fn open_invite(&self, token: &str, address: Option<IpAddr>) -> Result<Invite> {
        let now = self.clock.now();
        match self.store.invite(&TokenHash::of(token)).await? {
            Some(invite) if invite.open(now) => Ok(invite),
            _ => {
                self.throttle.failed(THROTTLE_TARGET, address);
                Err(Error::NotFound("invite"))
            }
        }
    }

    /// `axion/v1/signup`: create the account and use up the invite.
    pub async fn sign_up(
        &self,
        token: &str,
        signup: Signup,
        address: Option<IpAddr>,
    ) -> Result<User> {
        self.throttle.check(THROTTLE_TARGET, address)?;
        let invite = self.open_invite(token, address).await?;
        let account = self.account(signup, invite.max_space)?;
        let now = self.clock.now();
        if !self
            .store
            .redeem_invite(&invite.token_hash, now, &account)
            .await?
        {
            // Used or expired between the two reads.
            return Err(Error::NotFound("invite"));
        }
        tracing::info!(
            user = %account.user.id, invite = %invite.id, "account created from invite"
        );
        // Operators see sign-ups next to the invites that allowed them. A
        // failed audit write does not undo the sign-up.
        let entry = AuditEntry {
            id: 0,
            at: now,
            actor: "invite".to_owned(),
            action: "account.signup".to_owned(),
            target: Some(account.user.username.clone()),
            outcome: "ok".to_owned(),
        };
        if let Err(error) = self.store.append_audit(&entry).await {
            tracing::warn!(%error, "writing the audit log failed");
        }
        self.events.emit(
            now,
            InstanceEvent::UserCreated {
                user: account.user.id.to_string(),
                username: account.user.username.clone(),
            },
        );
        Ok(account.user)
    }

    fn account(&self, signup: Signup, max_space: i64) -> Result<NewAccount> {
        let username = signup.username.trim().to_lowercase();
        validate_username(&username)?;
        let display_name = signup.display_name.trim().to_owned();
        if display_name.chars().count() > MAX_DISPLAY_NAME
            || display_name.chars().any(char::is_control)
        {
            return Err(Error::invalid(
                "DisplayName must be up to 80 characters without control characters",
            ));
        }
        let srp = &signup.srp;
        if srp.version != AUTH_VERSION
            || srp.salt.len() != SALT_LENGTH
            || srp.verifier.len() != BYTE_LENGTH
        {
            return Err(Error::invalid("Auth is not a valid SRP verifier"));
        }
        if self.moduli.get(&srp.modulus_id).is_none() {
            return Err(Error::invalid(
                "Auth.ModulusID is not a modulus of this instance",
            ));
        }
        let user_key = &signup.user_key;
        let address_key = &signup.address_key;
        if user_key.key_salt.len() != 16 {
            return Err(Error::invalid("UserKey.KeySalt must be 16 bytes"));
        }
        let armored = [
            (&user_key.armored, "PRIVATE"),
            (&address_key.armored_private, "PRIVATE"),
            (&address_key.armored_public, "PUBLIC"),
        ];
        if armored.iter().any(|(key, kind)| {
            key.len() > MAX_ARMORED_KEY
                || !key
                    .trim_start()
                    .starts_with(&format!("-----BEGIN PGP {kind} KEY BLOCK-----"))
        }) {
            return Err(Error::invalid("keys must be armored OpenPGP keys"));
        }
        let fingerprint = |value: &str| {
            (value.len() == 40 || value.len() == 64) && value.bytes().all(|b| b.is_ascii_hexdigit())
        };
        if !fingerprint(&user_key.fingerprint) || !fingerprint(&address_key.fingerprint) {
            return Err(Error::invalid("fingerprints must be hexadecimal"));
        }
        if !address_key.token.contains("-----BEGIN PGP MESSAGE-----")
            || !address_key
                .signature
                .contains("-----BEGIN PGP SIGNATURE-----")
            || address_key.token.len() > MAX_ARMORED_KEY
            || address_key.signature.len() > MAX_ARMORED_KEY
        {
            return Err(Error::invalid(
                "AddressKey.Token and Signature must be armored",
            ));
        }

        let email = format!("{username}@{}", self.domain);
        let user_id = UserId::generate();
        let address_id = AddressId::generate();
        let display_name = if display_name.is_empty() {
            username.clone()
        } else {
            display_name
        };
        Ok(NewAccount {
            user: User {
                id: user_id.clone(),
                username,
                display_name: display_name.clone(),
                email: email.clone(),
                created_at: self.clock.now(),
                max_space,
                used_space: 0,
                srp: signup.srp,
                totp_secret: None,
                disabled: false,
            },
            keys: vec![UserKey {
                id: UserKeyId::generate(),
                user_id: user_id.clone(),
                armored_private_key: signup.user_key.armored,
                fingerprint: signup.user_key.fingerprint.to_lowercase(),
                key_salt: signup.user_key.key_salt,
                primary: true,
                active: true,
            }],
            addresses: vec![Address {
                id: address_id.clone(),
                user_id,
                email,
                display_name,
                order: 1,
                enabled: true,
                keys: vec![AddressKey {
                    id: AddressKeyId::generate(),
                    address_id,
                    armored_private_key: signup.address_key.armored_private,
                    armored_public_key: signup.address_key.armored_public,
                    fingerprint: signup.address_key.fingerprint.to_lowercase(),
                    token: Some(signup.address_key.token),
                    signature: Some(signup.address_key.signature),
                    primary: true,
                    active: true,
                }],
            }],
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::MemoryStore;
    use crate::throttle::ThrottleConfig;
    use crate::time::ManualClock;

    fn service() -> (SignupService, ManualClock) {
        let clock = ManualClock::at(UnixTime(1_700_000_000));
        let clock_arc: Arc<dyn Clock> = Arc::new(clock.clone());
        let service = SignupService::new(
            Arc::new(MemoryStore::default()),
            clock_arc.clone(),
            Moduli::default(),
            "Example.Test",
            Throttle::new(ThrottleConfig::default(), clock_arc),
        );
        (service, clock)
    }

    fn signup(username: &str) -> Signup {
        Signup {
            username: username.into(),
            display_name: String::new(),
            user_key: SignupUserKey {
                armored: "-----BEGIN PGP PRIVATE KEY BLOCK-----\nu".into(),
                fingerprint: "a".repeat(40),
                key_salt: vec![1; 16],
            },
            address_key: SignupAddressKey {
                armored_private: "-----BEGIN PGP PRIVATE KEY BLOCK-----\na".into(),
                armored_public: "-----BEGIN PGP PUBLIC KEY BLOCK-----\na".into(),
                fingerprint: "b".repeat(40),
                token: "-----BEGIN PGP MESSAGE-----\nt".into(),
                signature: "-----BEGIN PGP SIGNATURE-----\ns".into(),
            },
            srp: SrpCredential {
                version: AUTH_VERSION,
                salt: vec![2; SALT_LENGTH],
                verifier: vec![3; BYTE_LENGTH],
                modulus_id: psh_srp::MODULUS_ID.to_owned(),
            },
        }
    }

    #[tokio::test]
    async fn an_invite_makes_one_account() {
        let (service, _) = service();
        let (_, token) = service
            .create_invite(1 << 30, Duration::from_secs(3600))
            .await
            .unwrap();
        let offer = service.check(&token, None).await.unwrap();
        assert_eq!(offer.domain, "example.test");
        assert_eq!(offer.max_space, 1 << 30);

        let user = service
            .sign_up(&token, signup("Carol"), None)
            .await
            .unwrap();
        assert_eq!(user.username, "carol");
        assert_eq!(user.email, "carol@example.test");
        assert_eq!(user.max_space, 1 << 30);

        assert!(matches!(
            service.sign_up(&token, signup("dave"), None).await,
            Err(Error::NotFound("invite"))
        ));
        let invites = service.invites().await.unwrap();
        assert_eq!(invites[0].used_by.as_ref(), Some(&user.id));
    }

    #[tokio::test]
    async fn a_taken_username_leaves_the_invite_open() {
        let (service, _) = service();
        let (_, first) = service
            .create_invite(0, Duration::from_secs(60))
            .await
            .unwrap();
        let (_, second) = service
            .create_invite(0, Duration::from_secs(60))
            .await
            .unwrap();
        service.sign_up(&first, signup("erin"), None).await.unwrap();
        assert!(matches!(
            service.sign_up(&second, signup("erin"), None).await,
            Err(Error::AlreadyExists(_))
        ));
        service.check(&second, None).await.unwrap();
    }

    #[tokio::test]
    async fn expired_revoked_and_malformed_are_refused() {
        let (service, clock) = service();
        let (invite, token) = service
            .create_invite(0, Duration::from_secs(60))
            .await
            .unwrap();
        let mut bad = signup("frank");
        bad.user_key.key_salt.clear();
        assert!(matches!(
            service.sign_up(&token, bad, None).await,
            Err(Error::InvalidValue(_))
        ));
        let mut bad = signup("frank");
        bad.address_key.armored_public = "not a key".into();
        assert!(service.sign_up(&token, bad, None).await.is_err());

        clock.advance(Duration::from_secs(61));
        assert!(service.check(&token, None).await.is_err());
        service.revoke(&invite.id).await.unwrap();
        assert!(service.invites().await.unwrap().is_empty());
        assert!(service.check("made up", None).await.is_err());
    }
}
