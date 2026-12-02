//! Signing in, second factor, refresh, logout, and checking a request's
//! credentials.

use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

use hmac::{Hmac, Mac};
use psh_srp::{AUTH_VERSION, Challenge, Moduli, Modulus, SALT_LENGTH};
use sha2::Sha256;
use zeroize::Zeroizing;

use crate::ids::{HandshakeId, SessionUid, UserId};
use crate::model::{Handshake, Scope, Session, User};
use crate::ports::Store;
use crate::secret::{TokenHash, new_token};
use crate::throttle::{Throttle, ThrottleConfig};
use crate::time::{Clock, UnixTime};
use crate::{Error, Result, totp};

#[derive(Debug, Clone)]
pub struct AuthConfig {
    pub access_token_ttl: Duration,
    pub refresh_token_ttl: Duration,
    /// How long `auth/v4/info` waits for `auth/v4`.
    pub handshake_ttl: Duration,
    /// How long after a password sign-in the `locked` scope lasts.
    pub password_scope_ttl: Duration,
    /// Keys the decoy salts handed out for unknown usernames, so they are
    /// stable per name and do not reveal that the user does not exist.
    pub decoy_key: [u8; 32],
}

impl AuthConfig {
    pub fn with_decoy_key(decoy_key: [u8; 32]) -> Self {
        Self {
            access_token_ttl: Duration::from_secs(60 * 60),
            refresh_token_ttl: Duration::from_secs(180 * 24 * 60 * 60),
            handshake_ttl: Duration::from_secs(5 * 60),
            password_scope_ttl: Duration::from_secs(10 * 60),
            decoy_key,
        }
    }
}

/// Who a client is, as the `auth/v4/*` and `x-pm-*` headers prove.
#[derive(Debug, Clone)]
pub struct ClientInfo {
    pub app_version: String,
    pub user_agent: Option<String>,
    /// For throttling; never stored.
    pub address: Option<IpAddr>,
}

/// The first half of a sign-in.
#[derive(Debug)]
pub struct InfoOutcome {
    pub version: u8,
    /// The clear-signed modulus the user's verifier is over.
    pub modulus: String,
    pub salt: Vec<u8>,
    pub server_ephemeral: Vec<u8>,
    pub handshake: HandshakeId,
}

/// The client's half of the handshake.
#[derive(Debug)]
pub struct AuthAttempt {
    pub username: String,
    pub client_ephemeral: Vec<u8>,
    pub client_proof: Vec<u8>,
    pub handshake: HandshakeId,
}

/// Tokens to hand the client once.
#[derive(Debug)]
pub struct IssuedTokens {
    pub access_token: Zeroizing<String>,
    pub refresh_token: Zeroizing<String>,
    pub expires_in: Duration,
}

#[derive(Debug)]
pub struct LoginOutcome {
    pub uid: SessionUid,
    pub user_id: UserId,
    pub server_proof: Vec<u8>,
    pub tokens: IssuedTokens,
    pub scopes: Vec<String>,
    pub totp_enabled: bool,
}

#[derive(Debug)]
pub struct RefreshOutcome {
    pub uid: SessionUid,
    pub tokens: IssuedTokens,
    pub scopes: Vec<String>,
}

/// An authenticated request.
#[derive(Debug, Clone)]
pub struct AuthContext {
    pub session: Session,
    now: UnixTime,
}

impl AuthContext {
    pub fn user_id(&self) -> &UserId {
        &self.session.user_id
    }

    pub fn uid(&self) -> &SessionUid {
        &self.session.uid
    }

    pub fn require(&self, scope: Scope) -> Result<()> {
        if self.session.has(scope, self.now) {
            Ok(())
        } else {
            Err(Error::InsufficientScope(scope.name()))
        }
    }

    pub fn scope_names(&self) -> Vec<String> {
        self.session.scope_names(self.now)
    }
}

/// How often `last_seen_at` is written back; reads would otherwise all
/// become writes.
const LAST_SEEN_GRANULARITY: i64 = 60;

#[derive(Debug, Clone)]
pub struct AuthService {
    store: Arc<dyn Store>,
    clock: Arc<dyn Clock>,
    moduli: Moduli,
    config: AuthConfig,
    throttle: Throttle,
}

impl AuthService {
    pub fn new(store: Arc<dyn Store>, clock: Arc<dyn Clock>, config: AuthConfig) -> Self {
        Self {
            throttle: Throttle::new(ThrottleConfig::default(), clock.clone()),
            store,
            clock,
            moduli: Moduli::default(),
            config,
        }
    }

    /// Count failed sign-ins with this throttle, which public links may
    /// share, instead of a default one of its own.
    pub fn with_throttle(mut self, throttle: Throttle) -> Self {
        self.throttle = throttle;
        self
    }

    /// Serve these moduli instead of Proton's only.
    pub fn with_moduli(mut self, moduli: Moduli) -> Self {
        self.moduli = moduli;
        self
    }

    /// `auth/v4/modulus`: the modulus new verifiers are made over.
    pub fn current_modulus(&self) -> &Modulus {
        self.moduli.current()
    }

    /// The modulus a stored verifier is over. Missing only if the instance's
    /// own modulus was removed from the configuration after verifiers were
    /// made over it.
    fn modulus(&self, id: &str) -> Result<&Modulus> {
        self.moduli.get(id).ok_or_else(|| {
            Error::internal(format!(
                "a verifier is over modulus {id}, which is not configured"
            ))
        })
    }

    /// `auth/v4/info`: open a handshake.
    ///
    /// An unknown or disabled user gets a decoy handshake with a stable fake
    /// salt; it fails at [`authenticate`](Self::authenticate) exactly like a
    /// wrong password.
    pub async fn info(&self, username: &str, address: Option<IpAddr>) -> Result<InfoOutcome> {
        self.throttle.handshake(address)?;
        let login = normalize_login(username)?;
        let user = self
            .store
            .user_by_login(&login)
            .await?
            .filter(|user| !user.disabled);

        let (salt, modulus, challenge, user_id) = match &user {
            Some(user) => {
                let modulus = self.modulus(&user.srp.modulus_id)?;
                (
                    user.srp.salt.clone(),
                    modulus,
                    modulus
                        .group()
                        .challenge(&user.srp.verifier)
                        .map_err(Error::internal)?,
                    Some(user.id.clone()),
                )
            }
            None => {
                let modulus = self.moduli.current();
                (
                    self.decoy_salt(&login),
                    modulus,
                    modulus.group().decoy_challenge().map_err(Error::internal)?,
                    None,
                )
            }
        };

        let handshake = Handshake {
            id: HandshakeId::generate(),
            username: login,
            user_id,
            secret: challenge.secret().to_vec(),
            server_ephemeral: challenge.server_ephemeral.clone(),
            expires_at: self.clock.now().plus(self.config.handshake_ttl),
        };
        self.store.put_handshake(&handshake).await?;

        Ok(InfoOutcome {
            version: user.map_or(AUTH_VERSION, |u| u.srp.version),
            modulus: modulus.signed().to_owned(),
            salt,
            server_ephemeral: challenge.server_ephemeral,
            handshake: handshake.id,
        })
    }

    /// `auth/v4`: finish the handshake and create a session. Refused with
    /// `TooManyAttempts` while the account or the client's address has
    /// failed too often.
    pub async fn authenticate(
        &self,
        attempt: AuthAttempt,
        client: ClientInfo,
    ) -> Result<LoginOutcome> {
        let target = throttle_target(&normalize_login(&attempt.username)?);
        let address = client.address;
        self.throttle.check(&target, address)?;
        let outcome = self.verify_and_open(attempt, client).await;
        match &outcome {
            Ok(_) => self.throttle.succeeded(&target, address),
            Err(Error::InvalidCredentials) => self.throttle.failed(&target, address),
            Err(_) => {}
        }
        outcome
    }

    async fn verify_and_open(
        &self,
        attempt: AuthAttempt,
        client: ClientInfo,
    ) -> Result<LoginOutcome> {
        let now = self.clock.now();
        let handshake = self
            .store
            .take_handshake(&attempt.handshake)
            .await?
            .filter(|h| h.expires_at > now)
            .ok_or(Error::InvalidCredentials)?;
        if normalize_login(&attempt.username)? != handshake.username {
            return Err(Error::InvalidCredentials);
        }
        let Some(user_id) = &handshake.user_id else {
            return Err(Error::InvalidCredentials);
        };
        let user = self.active_user(user_id).await?;

        let challenge = Challenge::from_parts(handshake.secret, handshake.server_ephemeral)
            .map_err(Error::internal)?;
        let server_proof = self
            .modulus(&user.srp.modulus_id)?
            .group()
            .verify(
                &user.srp.verifier,
                &challenge,
                &attempt.client_ephemeral,
                &attempt.client_proof,
            )
            .map_err(|error| {
                tracing::info!(user = %user.id, %error, "sign-in rejected");
                Error::InvalidCredentials
            })?;

        let access = new_token();
        let refresh = new_token();
        let session = Session {
            uid: SessionUid::generate(),
            user_id: user.id.clone(),
            access_hash: TokenHash::of(&access),
            refresh_hash: TokenHash::of(&refresh),
            access_expires_at: now.plus(self.config.access_token_ttl),
            refresh_expires_at: now.plus(self.config.refresh_token_ttl),
            password_scope_until: now.plus(self.config.password_scope_ttl),
            awaiting_second_factor: user.has_totp(),
            created_at: now,
            last_seen_at: now,
            app_version: client.app_version,
            user_agent: client.user_agent,
        };
        self.store.insert_session(&session).await?;
        tracing::info!(user = %user.id, uid = %session.uid, app = %session.app_version, "signed in");

        Ok(LoginOutcome {
            scopes: session.scope_names(now),
            uid: session.uid,
            user_id: user.id.clone(),
            server_proof,
            tokens: IssuedTokens {
                access_token: access,
                refresh_token: refresh,
                expires_in: self.config.access_token_ttl,
            },
            totp_enabled: user.has_totp(),
        })
    }

    /// `auth/v4/2fa`. A wrong code ends the half-made session: the client
    /// starts over, which also caps guessing at one code per password proof.
    pub async fn second_factor(
        &self,
        ctx: &AuthContext,
        code: &str,
        address: Option<IpAddr>,
    ) -> Result<Vec<String>> {
        let now = self.clock.now();
        let mut session = ctx.session.clone();
        if !session.awaiting_second_factor {
            return Ok(session.scope_names(now));
        }
        let user = self.active_user(&session.user_id).await?;
        let target = throttle_target(&user.username);
        self.throttle.check(&target, address)?;
        let secret = user
            .totp_secret
            .as_deref()
            .ok_or(Error::InvalidCredentials)?;

        let step = totp::matching_step(secret, code, now);
        let accepted = match step {
            Some(step) => self.store.consume_totp_step(&user.id, step).await?,
            None => false,
        };
        if !accepted {
            self.throttle.failed(&target, address);
            self.store.delete_session(&session.uid).await?;
            tracing::info!(user = %user.id, "second factor rejected");
            return Err(Error::InvalidCredentials);
        }

        session.awaiting_second_factor = false;
        // The password scope counts from the completed sign-in.
        session.password_scope_until = now.plus(self.config.password_scope_ttl);
        self.store.update_session(&session).await?;
        Ok(session.scope_names(now))
    }

    /// `auth/v4/refresh`: rotate both tokens. The password scope ends.
    pub async fn refresh(&self, uid: &SessionUid, refresh_token: &str) -> Result<RefreshOutcome> {
        let now = self.clock.now();
        let session = self
            .store
            .session(uid)
            .await?
            .filter(|s| s.refresh_expires_at > now && s.refresh_hash.matches(refresh_token))
            .ok_or(Error::InvalidRefreshToken)?;
        self.active_user(&session.user_id).await?;

        let access = new_token();
        let refresh = new_token();
        let expected = session.refresh_hash.clone();
        let mut next = session;
        next.access_hash = TokenHash::of(&access);
        next.refresh_hash = TokenHash::of(&refresh);
        next.access_expires_at = now.plus(self.config.access_token_ttl);
        next.refresh_expires_at = now.plus(self.config.refresh_token_ttl);
        next.password_scope_until = UnixTime::EPOCH;
        next.last_seen_at = now;
        if !self.store.replace_refreshed(&next, &expected).await? {
            return Err(Error::InvalidRefreshToken);
        }

        Ok(RefreshOutcome {
            scopes: next.scope_names(now),
            uid: next.uid,
            tokens: IssuedTokens {
                access_token: access,
                refresh_token: refresh,
                expires_in: self.config.access_token_ttl,
            },
        })
    }

    /// Check `x-pm-uid` and the bearer token of a request.
    pub async fn authenticate_request(&self, uid: &str, access_token: &str) -> Result<AuthContext> {
        let now = self.clock.now();
        let uid = SessionUid::new(uid);
        let mut session = self
            .store
            .session(&uid)
            .await?
            .filter(|s| s.access_expires_at > now && s.access_hash.matches(access_token))
            .ok_or(Error::Unauthorized)?;

        if now.0 - session.last_seen_at.0 >= LAST_SEEN_GRANULARITY {
            session.last_seen_at = now;
            self.store.update_session(&session).await?;
        }
        Ok(AuthContext { session, now })
    }

    /// `DELETE auth/v4`.
    pub async fn logout(&self, ctx: &AuthContext) -> Result<()> {
        self.store.delete_session(ctx.uid()).await
    }

    /// Remove expired sessions and handshakes.
    pub async fn purge_expired(&self) -> Result<u64> {
        self.store.purge_expired(self.clock.now()).await
    }

    async fn active_user(&self, id: &UserId) -> Result<User> {
        let user = self
            .store
            .user(id)
            .await?
            .ok_or(Error::InvalidCredentials)?;
        if user.disabled {
            return Err(Error::AccountDisabled);
        }
        Ok(user)
    }

    fn decoy_salt(&self, login: &str) -> Vec<u8> {
        let mut mac =
            Hmac::<Sha256>::new_from_slice(&self.config.decoy_key).expect("any key length");
        mac.update(login.as_bytes());
        mac.finalize().into_bytes()[..SALT_LENGTH].to_vec()
    }
}

/// The throttle counter of an account, by its normalized login.
fn throttle_target(login: &str) -> String {
    format!("account:{login}")
}

/// Usernames compare case-insensitively and without surrounding space.
pub fn normalize_login(login: &str) -> Result<String> {
    let login = login.trim().to_lowercase();
    if login.is_empty() || login.len() > 254 {
        return Err(Error::invalid("username is empty or too long"));
    }
    Ok(login)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{MemoryStore, client_proofs, test_account};
    use crate::time::ManualClock;

    struct Fixture {
        auth: AuthService,
        store: Arc<MemoryStore>,
        clock: ManualClock,
    }

    fn fixture() -> Fixture {
        let store = Arc::new(MemoryStore::default());
        let clock = ManualClock::at(UnixTime(1_700_000_000));
        let auth = AuthService::new(
            store.clone(),
            Arc::new(clock.clone()),
            AuthConfig::with_decoy_key([9; 32]),
        );
        Fixture { auth, store, clock }
    }

    fn client() -> ClientInfo {
        ClientInfo {
            app_version: "external-drive-test@1.0.0".into(),
            user_agent: None,
            address: Some(std::net::IpAddr::from([192, 0, 2, 1])),
        }
    }

    /// Complete the SRP exchange the way a client would.
    async fn sign_in(f: &Fixture, username: &str, password: &[u8]) -> Result<LoginOutcome> {
        let info = f.auth.info(username, None).await?;
        let proofs = client_proofs(password, &info.salt, &info.server_ephemeral);
        f.auth
            .authenticate(
                AuthAttempt {
                    username: username.into(),
                    client_ephemeral: proofs.0,
                    client_proof: proofs.1,
                    handshake: info.handshake,
                },
                client(),
            )
            .await
    }

    #[tokio::test]
    async fn password_sign_in_grants_locked_scope_until_refresh() {
        let f = fixture();
        f.store.add(test_account("alice", b"pw"));
        let login = sign_in(&f, "Alice", b"pw").await.unwrap();
        assert!(login.scopes.contains(&"locked".to_string()));

        let ctx = f
            .auth
            .authenticate_request(login.uid.as_str(), &login.tokens.access_token)
            .await
            .unwrap();
        ctx.require(Scope::Locked).unwrap();

        let refreshed = f
            .auth
            .refresh(&login.uid, &login.tokens.refresh_token)
            .await
            .unwrap();
        assert!(!refreshed.scopes.contains(&"locked".to_string()));
        let ctx = f
            .auth
            .authenticate_request(login.uid.as_str(), &refreshed.tokens.access_token)
            .await
            .unwrap();
        assert!(matches!(
            ctx.require(Scope::Locked),
            Err(Error::InsufficientScope(_))
        ));

        // The old tokens are spent.
        assert!(matches!(
            f.auth
                .refresh(&login.uid, &login.tokens.refresh_token)
                .await,
            Err(Error::InvalidRefreshToken)
        ));
        assert!(matches!(
            f.auth
                .authenticate_request(login.uid.as_str(), &login.tokens.access_token)
                .await,
            Err(Error::Unauthorized)
        ));
    }

    #[tokio::test]
    async fn wrong_password_and_unknown_user_fail_alike() {
        let f = fixture();
        f.store.add(test_account("alice", b"pw"));
        assert!(matches!(
            sign_in(&f, "alice", b"nope").await,
            Err(Error::InvalidCredentials)
        ));
        assert!(matches!(
            sign_in(&f, "mallory", b"pw").await,
            Err(Error::InvalidCredentials)
        ));
        // Decoy salts are stable, so repeated probes look like a real user.
        let a = f.auth.info("mallory", None).await.unwrap();
        let b = f.auth.info("mallory", None).await.unwrap();
        assert_eq!(a.salt, b.salt);
    }

    #[tokio::test]
    async fn handshakes_are_single_use_and_expire() {
        let f = fixture();
        f.store.add(test_account("alice", b"pw"));
        let info = f.auth.info("alice", None).await.unwrap();
        let (a, m1) = client_proofs(b"pw", &info.salt, &info.server_ephemeral);
        let attempt = |handshake: HandshakeId| AuthAttempt {
            username: "alice".into(),
            client_ephemeral: a.clone(),
            client_proof: m1.clone(),
            handshake,
        };
        f.auth
            .authenticate(attempt(info.handshake.clone()), client())
            .await
            .unwrap();
        assert!(matches!(
            f.auth.authenticate(attempt(info.handshake), client()).await,
            Err(Error::InvalidCredentials)
        ));

        let info = f.auth.info("alice", None).await.unwrap();
        f.clock.advance(Duration::from_secs(301));
        let (a, m1) = client_proofs(b"pw", &info.salt, &info.server_ephemeral);
        let late = AuthAttempt {
            username: "alice".into(),
            client_ephemeral: a,
            client_proof: m1,
            handshake: info.handshake,
        };
        assert!(matches!(
            f.auth.authenticate(late, client()).await,
            Err(Error::InvalidCredentials)
        ));
    }

    #[tokio::test]
    async fn totp_gates_the_session_and_rejects_replays() {
        let f = fixture();
        let mut account = test_account("alice", b"pw");
        let secret = vec![3u8; totp::SECRET_LEN];
        account.user.totp_secret = Some(secret.clone());
        f.store.add(account);

        let login = sign_in(&f, "alice", b"pw").await.unwrap();
        assert!(login.totp_enabled);
        assert_eq!(login.scopes, vec!["twofactor".to_string()]);
        let ctx = f
            .auth
            .authenticate_request(login.uid.as_str(), &login.tokens.access_token)
            .await
            .unwrap();
        assert!(ctx.require(Scope::Full).is_err());

        let code = totp::code_at_step(&secret, totp::step_of(f.clock.now()));
        let scopes = f.auth.second_factor(&ctx, &code, None).await.unwrap();
        assert!(scopes.contains(&"full".to_string()));

        // Same code again on a new sign-in is a replay.
        let login = sign_in(&f, "alice", b"pw").await.unwrap();
        let ctx = f
            .auth
            .authenticate_request(login.uid.as_str(), &login.tokens.access_token)
            .await
            .unwrap();
        assert!(matches!(
            f.auth.second_factor(&ctx, &code, None).await,
            Err(Error::InvalidCredentials)
        ));
        // And the half-made session is gone.
        assert!(matches!(
            f.auth
                .authenticate_request(login.uid.as_str(), &login.tokens.access_token)
                .await,
            Err(Error::Unauthorized)
        ));
    }

    #[tokio::test]
    async fn access_tokens_expire() {
        let f = fixture();
        f.store.add(test_account("alice", b"pw"));
        let login = sign_in(&f, "alice", b"pw").await.unwrap();
        f.clock.advance(Duration::from_secs(60 * 60 + 1));
        assert!(matches!(
            f.auth
                .authenticate_request(login.uid.as_str(), &login.tokens.access_token)
                .await,
            Err(Error::Unauthorized)
        ));
        f.auth
            .refresh(&login.uid, &login.tokens.refresh_token)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn disabled_accounts_cannot_sign_in() {
        let f = fixture();
        let mut account = test_account("alice", b"pw");
        account.user.disabled = true;
        f.store.add(account);
        assert!(matches!(
            sign_in(&f, "alice", b"pw").await,
            Err(Error::InvalidCredentials)
        ));
    }

    #[tokio::test]
    async fn repeated_wrong_passwords_are_throttled_until_the_window_ends() {
        let f = fixture();
        f.store.add(test_account("alice", b"pw"));
        let limit = ThrottleConfig::default().per_target_address;
        for _ in 0..limit.attempts {
            assert!(matches!(
                sign_in(&f, "alice", b"nope").await,
                Err(Error::InvalidCredentials)
            ));
        }
        // Even the right password waits: the attempt is not checked.
        assert!(matches!(
            sign_in(&f, "alice", b"pw").await,
            Err(Error::TooManyAttempts { retry_after }) if retry_after == limit.window
        ));
        // Unknown accounts count the same, so throttling reveals nothing.
        for _ in 0..limit.attempts {
            let _ = sign_in(&f, "mallory", b"pw").await;
        }
        assert!(matches!(
            sign_in(&f, "mallory", b"pw").await,
            Err(Error::TooManyAttempts { .. })
        ));
        f.clock.advance(limit.window);
        sign_in(&f, "alice", b"pw").await.unwrap();
    }
}
