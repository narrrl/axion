//! Signing in, second factor, refresh, logout, and checking a request's
//! credentials.

use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

use hmac::{Hmac, KeyInit, Mac};
use psh_srp::{AUTH_VERSION, BYTE_LENGTH, Challenge, Moduli, Modulus, SALT_LENGTH};
use sha2::Sha256;
use zeroize::Zeroizing;

use crate::events::{Events, InstanceEvent};
use crate::ids::{HandshakeId, SessionUid, UserId, UserKeyId};
use crate::model::{Handshake, PasswordChange, Scope, Session, SrpCredential, User};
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

/// A new password, as a client prepared it: the user keys locked with the
/// passphrase derived from it and `key_salt`, and its SRP verifier.
#[derive(Debug)]
pub struct NewPassword {
    pub key_salt: Vec<u8>,
    pub keys: Vec<(UserKeyId, String)>,
    pub srp: SrpCredential,
}

/// Longest armored user key accepted in a password change.
const MAX_ARMORED_KEY: usize = 64 * 1024;
/// Most user keys one password change may carry.
const MAX_USER_KEYS: usize = 64;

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

/// Recovery codes handed out when an authenticator app is set up.
pub const RECOVERY_CODES: usize = 10;

#[derive(Debug, Clone)]
pub struct AuthService {
    store: Arc<dyn Store>,
    clock: Arc<dyn Clock>,
    moduli: Moduli,
    config: AuthConfig,
    throttle: Throttle,
    events: Events,
}

impl AuthService {
    pub fn new(store: Arc<dyn Store>, clock: Arc<dyn Clock>, config: AuthConfig) -> Self {
        Self {
            throttle: Throttle::new(ThrottleConfig::default(), clock.clone()),
            store,
            clock,
            moduli: Moduli::default(),
            config,
            events: Events::default(),
        }
    }

    /// Report sign-ins and refused ones to `events`.
    pub fn with_events(mut self, events: Events) -> Self {
        self.events = events;
        self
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
        let login = normalize_login(&attempt.username)?;
        let target = throttle_target(&login);
        let address = client.address;
        self.throttle.check(&target, address)?;
        let outcome = self.verify_and_open(attempt, client).await;
        match &outcome {
            Ok(_) => self.throttle.succeeded(&target, address),
            Err(Error::InvalidCredentials) => {
                self.throttle.failed(&target, address);
                self.events.emit(
                    self.clock.now(),
                    InstanceEvent::SignInFailed {
                        username: login,
                        address: address.map(|a| a.to_string()),
                    },
                );
            }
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
        if !session.awaiting_second_factor {
            self.signed_in(&user, client.address, now);
        }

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
        if user.totp_secret.is_none() {
            return Err(Error::InvalidCredentials);
        }
        if !self.check_second_factor(&user, code, now).await? {
            self.throttle.failed(&target, address);
            self.store.delete_session(&session.uid).await?;
            tracing::info!(user = %user.id, "second factor rejected");
            self.events.emit(
                now,
                InstanceEvent::SignInFailed {
                    username: user.username.clone(),
                    address: address.map(|a| a.to_string()),
                },
            );
            return Err(Error::InvalidCredentials);
        }

        session.awaiting_second_factor = false;
        // The password scope counts from the completed sign-in.
        session.password_scope_until = now.plus(self.config.password_scope_ttl);
        self.store.update_session(&session).await?;
        self.signed_in(&user, address, now);
        Ok(session.scope_names(now))
    }

    /// `core/v4/users/password`: prove the password again, after a fresh
    /// `auth/v4/info` for the same user, to hold the `password` scope for
    /// another while. An account with an authenticator app needs its code
    /// too. Failures count toward the sign-in throttle.
    pub async fn unlock_password(
        &self,
        ctx: &AuthContext,
        proof: AuthAttempt,
        code: Option<&str>,
        address: Option<IpAddr>,
    ) -> Result<(Vec<u8>, Vec<String>)> {
        ctx.require(Scope::Full)?;
        let user = self.active_user(ctx.user_id()).await?;
        let target = throttle_target(&user.username);
        self.throttle.check(&target, address)?;
        let outcome = self.verify_unlock(&user, proof, code).await;
        match &outcome {
            Ok(_) => self.throttle.succeeded(&target, address),
            Err(Error::InvalidCredentials) => self.throttle.failed(&target, address),
            Err(_) => {}
        }
        let server_proof = outcome?;

        let now = self.clock.now();
        let mut session = ctx.session.clone();
        session.password_scope_until = now.plus(self.config.password_scope_ttl);
        self.store.update_session(&session).await?;
        tracing::info!(user = %user.id, uid = %session.uid, "password scope unlocked");
        Ok((server_proof, session.scope_names(now)))
    }

    async fn verify_unlock(
        &self,
        user: &User,
        proof: AuthAttempt,
        code: Option<&str>,
    ) -> Result<Vec<u8>> {
        let now = self.clock.now();
        let handshake = self
            .store
            .take_handshake(&proof.handshake)
            .await?
            .filter(|h| h.expires_at > now && h.user_id.as_ref() == Some(&user.id))
            .ok_or(Error::InvalidCredentials)?;
        let challenge = Challenge::from_parts(handshake.secret, handshake.server_ephemeral)
            .map_err(Error::internal)?;
        let server_proof = self
            .modulus(&user.srp.modulus_id)?
            .group()
            .verify(
                &user.srp.verifier,
                &challenge,
                &proof.client_ephemeral,
                &proof.client_proof,
            )
            .map_err(|_| Error::InvalidCredentials)?;
        if user.has_totp() {
            let code =
                code.ok_or_else(|| Error::invalid("TwoFactorCode is required for this account"))?;
            if !self.check_second_factor(user, code, now).await? {
                return Err(Error::InvalidCredentials);
            }
        }
        Ok(server_proof)
    }

    /// Whether `code` is a current authenticator code not used before, or
    /// one of the user's recovery codes, which is then used up.
    async fn check_second_factor(&self, user: &User, code: &str, now: UnixTime) -> Result<bool> {
        let Some(secret) = user.totp_secret.as_deref() else {
            return Ok(false);
        };
        let code = code.trim();
        if code.len() == totp::DIGITS as usize && code.bytes().all(|b| b.is_ascii_digit()) {
            return match totp::matching_step(secret, code, now) {
                Some(step) => self.store.consume_totp_step(&user.id, step).await,
                None => Ok(false),
            };
        }
        let code = totp::normalize_recovery_code(code);
        if code.is_empty() || code.len() > 64 {
            return Ok(false);
        }
        let used = self
            .store
            .consume_recovery_code(&user.id, &TokenHash::of(&code))
            .await?;
        if used {
            tracing::info!(user = %user.id, "recovery code used");
        }
        Ok(used)
    }

    /// Whether the account has an authenticator app, and how many recovery
    /// codes are left.
    pub async fn two_factor(&self, ctx: &AuthContext) -> Result<(bool, u32)> {
        ctx.require(Scope::Full)?;
        let user = self.active_user(ctx.user_id()).await?;
        let left = if user.has_totp() {
            self.store.recovery_codes_left(&user.id).await?
        } else {
            0
        };
        Ok((user.has_totp(), left))
    }

    /// `POST core/v4/settings/2fa/totp`: turn on the authenticator app with
    /// a secret the client made, once it proves the app shows the same
    /// codes. Needs the `password` scope. Returns fresh recovery codes, shown
    /// once and stored hashed.
    pub async fn enable_totp(
        &self,
        ctx: &AuthContext,
        shared_secret: &str,
        confirmation: &str,
    ) -> Result<Vec<String>> {
        ctx.require(Scope::Password)?;
        let user = self.active_user(ctx.user_id()).await?;
        if user.has_totp() {
            return Err(Error::IncompatibleState(
                "an authenticator app is already set up".into(),
            ));
        }
        let secret = totp::from_base32(shared_secret)
            .filter(|s| (10..=64).contains(&s.len()))
            .ok_or_else(|| Error::invalid("TOTPSharedSecret must be base32 of 10 to 64 bytes"))?;
        let now = self.clock.now();
        let step = totp::matching_step(&secret, confirmation, now)
            .ok_or_else(|| Error::invalid("TOTPConfirmation does not match the secret"))?;
        let codes = totp::recovery_codes(RECOVERY_CODES);
        let hashes: Vec<TokenHash> = codes.iter().map(|c| TokenHash::of(c)).collect();
        self.store
            .set_totp_secret(&user.id, Some(&secret), &hashes)
            .await?;
        // The confirming code cannot be replayed to sign in.
        self.store.consume_totp_step(&user.id, step).await?;
        tracing::info!(user = %user.id, uid = %ctx.uid(), "authenticator app enabled");
        Ok(codes)
    }

    /// `PUT core/v4/settings/2fa/totp`: turn the authenticator app off.
    /// Needs the `password` scope, which for such an account took a code.
    pub async fn disable_totp(&self, ctx: &AuthContext) -> Result<()> {
        ctx.require(Scope::Password)?;
        let user = self.active_user(ctx.user_id()).await?;
        if !user.has_totp() {
            return Ok(());
        }
        self.store.set_totp_secret(&user.id, None, &[]).await?;
        tracing::info!(user = %user.id, uid = %ctx.uid(), "authenticator app disabled");
        Ok(())
    }

    /// `GET auth/v4/sessions`: the user's live sessions, most recently
    /// used first.
    pub async fn sessions(&self, ctx: &AuthContext) -> Result<Vec<Session>> {
        ctx.require(Scope::Full)?;
        let now = self.clock.now();
        self.store.user_sessions(ctx.user_id(), now).await
    }

    /// `DELETE auth/v4/sessions/{uid}`: end one of the user's sessions,
    /// this one included.
    pub async fn revoke_session(&self, ctx: &AuthContext, uid: &SessionUid) -> Result<()> {
        ctx.require(Scope::Full)?;
        if !self.store.delete_user_session(ctx.user_id(), uid).await? {
            return Err(Error::NotFound("session"));
        }
        tracing::info!(user = %ctx.user_id(), uid = %ctx.uid(), revoked = %uid, "session revoked");
        Ok(())
    }

    /// `DELETE auth/v4/sessions`: end every session of the user but this
    /// one.
    pub async fn revoke_other_sessions(&self, ctx: &AuthContext) -> Result<u64> {
        ctx.require(Scope::Full)?;
        let ended = self
            .store
            .delete_other_sessions(ctx.user_id(), ctx.uid())
            .await?;
        tracing::info!(user = %ctx.user_id(), uid = %ctx.uid(), ended, "other sessions revoked");
        Ok(ended)
    }

    /// `core/v4/keys/private`: store a new password. Needs the `password`
    /// scope. The user's other sessions end; this one keeps going.
    pub async fn change_password(&self, ctx: &AuthContext, new: NewPassword) -> Result<()> {
        ctx.require(Scope::Password)?;
        let srp = &new.srp;
        if srp.version != AUTH_VERSION {
            return Err(Error::invalid(format!(
                "Auth.Version must be {AUTH_VERSION}"
            )));
        }
        if srp.salt.len() != SALT_LENGTH || srp.verifier.len() != BYTE_LENGTH {
            return Err(Error::invalid(format!(
                "Auth.Salt must be {SALT_LENGTH} bytes and Auth.Verifier {BYTE_LENGTH}"
            )));
        }
        if self.moduli.get(&srp.modulus_id).is_none() {
            return Err(Error::invalid(
                "Auth.ModulusID is not a modulus of this instance",
            ));
        }
        if new.key_salt.len() != 16 {
            return Err(Error::invalid("KeySalt must be 16 bytes"));
        }
        if new.keys.is_empty() || new.keys.len() > MAX_USER_KEYS {
            return Err(Error::invalid("UserKeys must list every user key"));
        }
        if new.keys.iter().any(|(_, armored)| {
            armored.len() > MAX_ARMORED_KEY
                || !armored
                    .trim_start()
                    .starts_with("-----BEGIN PGP PRIVATE KEY BLOCK-----")
        }) {
            return Err(Error::invalid("UserKeys must hold armored private keys"));
        }
        let change = PasswordChange {
            user_id: ctx.user_id().clone(),
            srp: new.srp,
            key_salt: new.key_salt,
            keys: new.keys,
            keep_session: ctx.uid().clone(),
        };
        if !self.store.change_password(&change).await? {
            return Err(Error::invalid("UserKeys must list every user key"));
        }
        tracing::info!(user = %ctx.user_id(), uid = %ctx.uid(), "password changed");
        Ok(())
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

    /// `POST axion/v1/sessions/fork`: a new, independent session for the
    /// same user, made with another session's refresh token, which stays
    /// valid. A browser that keeps its user signed in holds one session it
    /// never calls with and forks a session per tab from it, so tabs never
    /// rotate each other's refresh tokens. Each fork extends the parent's
    /// refresh lifetime. The fork has no password scopes.
    pub async fn fork(
        &self,
        uid: &SessionUid,
        refresh_token: &str,
        client: ClientInfo,
    ) -> Result<RefreshOutcome> {
        let now = self.clock.now();
        let mut parent = self
            .store
            .session(uid)
            .await?
            .filter(|s| {
                s.refresh_expires_at > now
                    && !s.awaiting_second_factor
                    && s.refresh_hash.matches(refresh_token)
            })
            .ok_or(Error::InvalidRefreshToken)?;
        let user = self.active_user(&parent.user_id).await?;

        let access = new_token();
        let refresh = new_token();
        let session = Session {
            uid: SessionUid::generate(),
            user_id: user.id.clone(),
            access_hash: TokenHash::of(&access),
            refresh_hash: TokenHash::of(&refresh),
            access_expires_at: now.plus(self.config.access_token_ttl),
            refresh_expires_at: now.plus(self.config.refresh_token_ttl),
            password_scope_until: UnixTime::EPOCH,
            awaiting_second_factor: false,
            created_at: now,
            last_seen_at: now,
            app_version: client.app_version,
            user_agent: client.user_agent,
        };
        self.store.insert_session(&session).await?;
        parent.refresh_expires_at = now.plus(self.config.refresh_token_ttl);
        parent.last_seen_at = now;
        self.store.update_session(&parent).await?;
        tracing::info!(user = %user.id, uid = %session.uid, parent = %parent.uid, "session forked");

        Ok(RefreshOutcome {
            scopes: session.scope_names(now),
            uid: session.uid,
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

    fn signed_in(&self, user: &User, address: Option<IpAddr>, now: UnixTime) {
        self.events.emit(
            now,
            InstanceEvent::SignedIn {
                user: user.id.to_string(),
                username: user.username.clone(),
                address: address.map(|a| a.to_string()),
            },
        );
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
    use base64::Engine;
    use base64::engine::general_purpose::STANDARD as BASE64;

    use crate::ports::{AccountStore, SessionStore};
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

    async fn new_password(f: &Fixture, user: &UserId, password: &[u8]) -> NewPassword {
        let verifier = proton_sdk::crypto::generate_verifier(
            password,
            psh_srp::SIGNED_MODULUS,
            psh_srp::BIT_LENGTH,
        )
        .unwrap();
        let keys = f
            .store
            .user_keys(user)
            .await
            .unwrap()
            .into_iter()
            .map(|key| {
                (
                    key.id.clone(),
                    "-----BEGIN PGP PRIVATE KEY BLOCK-----\nnew".to_owned(),
                )
            })
            .collect();
        NewPassword {
            key_salt: vec![7; 16],
            keys,
            srp: SrpCredential {
                version: AUTH_VERSION,
                salt: BASE64.decode(verifier.salt).unwrap(),
                verifier: BASE64.decode(verifier.verifier).unwrap(),
                modulus_id: psh_srp::MODULUS_ID.to_owned(),
            },
        }
    }

    async fn unlock(f: &Fixture, ctx: &AuthContext, password: &[u8]) -> Result<Vec<String>> {
        let info = f.auth.info("alice", None).await?;
        let proofs = client_proofs(password, &info.salt, &info.server_ephemeral);
        let proof = AuthAttempt {
            username: String::new(),
            client_ephemeral: proofs.0,
            client_proof: proofs.1,
            handshake: info.handshake,
        };
        Ok(f.auth.unlock_password(ctx, proof, None, None).await?.1)
    }

    #[tokio::test]
    async fn password_change_needs_a_fresh_proof_and_ends_other_sessions() {
        let f = fixture();
        f.store.add(test_account("alice", b"old"));
        let other = sign_in(&f, "alice", b"old").await.unwrap();
        let login = sign_in(&f, "alice", b"old").await.unwrap();
        f.clock.advance(Duration::from_secs(11 * 60));
        let ctx = f
            .auth
            .authenticate_request(login.uid.as_str(), &login.tokens.access_token)
            .await
            .unwrap();
        let change = new_password(&f, &login.user_id, b"new").await;
        assert!(matches!(
            f.auth.change_password(&ctx, change).await,
            Err(Error::InsufficientScope("password"))
        ));

        assert!(matches!(
            unlock(&f, &ctx, b"wrong").await,
            Err(Error::InvalidCredentials)
        ));
        let scopes = unlock(&f, &ctx, b"old").await.unwrap();
        assert!(scopes.contains(&"password".to_string()));
        let ctx = f
            .auth
            .authenticate_request(login.uid.as_str(), &login.tokens.access_token)
            .await
            .unwrap();

        let mut partial = new_password(&f, &login.user_id, b"new").await;
        partial.keys.clear();
        assert!(f.auth.change_password(&ctx, partial).await.is_err());
        f.auth
            .change_password(&ctx, new_password(&f, &login.user_id, b"new").await)
            .await
            .unwrap();

        assert!(matches!(
            f.auth
                .authenticate_request(other.uid.as_str(), &other.tokens.access_token)
                .await,
            Err(Error::Unauthorized)
        ));
        f.auth
            .authenticate_request(login.uid.as_str(), &login.tokens.access_token)
            .await
            .unwrap();
        assert!(sign_in(&f, "alice", b"old").await.is_err());
        sign_in(&f, "alice", b"new").await.unwrap();
        let keys = f.store.user_keys(&login.user_id).await.unwrap();
        assert!(keys.iter().all(|key| key.key_salt == vec![7; 16]));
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
    async fn authenticator_setup_needs_the_password_scope_and_a_matching_code() {
        let f = fixture();
        f.store.add(test_account("alice", b"pw"));
        let login = sign_in(&f, "alice", b"pw").await.unwrap();
        let ctx = f
            .auth
            .authenticate_request(login.uid.as_str(), &login.tokens.access_token)
            .await
            .unwrap();
        let secret = [5u8; totp::SECRET_LEN];
        let encoded = totp::base32(&secret);
        let code = |f: &Fixture| totp::code_at_step(&secret, totp::step_of(f.clock.now()));

        assert!(matches!(
            f.auth.enable_totp(&ctx, &encoded, "000000").await,
            Err(Error::InvalidValue(_))
        ));
        assert!(matches!(
            f.auth.enable_totp(&ctx, "not base32!", &code(&f)).await,
            Err(Error::InvalidValue(_))
        ));
        let codes = f.auth.enable_totp(&ctx, &encoded, &code(&f)).await.unwrap();
        assert_eq!(codes.len(), RECOVERY_CODES);
        assert_eq!(
            f.auth.two_factor(&ctx).await.unwrap(),
            (true, RECOVERY_CODES as u32)
        );
        assert!(matches!(
            f.auth.enable_totp(&ctx, &encoded, &code(&f)).await,
            Err(Error::IncompatibleState(_))
        ));

        // A recovery code stands in for the app, once.
        let login = sign_in(&f, "alice", b"pw").await.unwrap();
        let pending = f
            .auth
            .authenticate_request(login.uid.as_str(), &login.tokens.access_token)
            .await
            .unwrap();
        let typed = codes[3].to_uppercase();
        f.auth.second_factor(&pending, &typed, None).await.unwrap();
        let login = sign_in(&f, "alice", b"pw").await.unwrap();
        let pending = f
            .auth
            .authenticate_request(login.uid.as_str(), &login.tokens.access_token)
            .await
            .unwrap();
        assert!(matches!(
            f.auth.second_factor(&pending, &codes[3], None).await,
            Err(Error::InvalidCredentials)
        ));
    }

    #[tokio::test]
    async fn authenticator_can_be_turned_off_with_the_password_scope() {
        let f = fixture();
        f.store.add(test_account("alice", b"pw"));
        let login = sign_in(&f, "alice", b"pw").await.unwrap();
        let ctx = f
            .auth
            .authenticate_request(login.uid.as_str(), &login.tokens.access_token)
            .await
            .unwrap();
        let secret = [6u8; totp::SECRET_LEN];
        let code = totp::code_at_step(&secret, totp::step_of(f.clock.now()));
        f.auth
            .enable_totp(&ctx, &totp::base32(&secret), &code)
            .await
            .unwrap();
        f.clock.advance(Duration::from_secs(11 * 60));
        let ctx = f
            .auth
            .authenticate_request(login.uid.as_str(), &login.tokens.access_token)
            .await
            .unwrap();
        assert!(matches!(
            f.auth.disable_totp(&ctx).await,
            Err(Error::InsufficientScope("password"))
        ));
        // Unlocking now takes a code as well as the password.
        let info = f.auth.info("alice", None).await.unwrap();
        let proofs = client_proofs(b"pw", &info.salt, &info.server_ephemeral);
        let code = totp::code_at_step(&secret, totp::step_of(f.clock.now()));
        f.auth
            .unlock_password(
                &ctx,
                AuthAttempt {
                    username: String::new(),
                    client_ephemeral: proofs.0,
                    client_proof: proofs.1,
                    handshake: info.handshake,
                },
                Some(&code),
                None,
            )
            .await
            .unwrap();
        let ctx = f
            .auth
            .authenticate_request(login.uid.as_str(), &login.tokens.access_token)
            .await
            .unwrap();
        f.auth.disable_totp(&ctx).await.unwrap();
        assert_eq!(f.auth.two_factor(&ctx).await.unwrap(), (false, 0));
        let again = sign_in(&f, "alice", b"pw").await.unwrap();
        assert!(!again.totp_enabled);
    }

    #[tokio::test]
    async fn a_fork_is_independent_and_leaves_the_parent_valid() {
        let f = fixture();
        f.store.add(test_account("alice", b"pw"));
        let parent = sign_in(&f, "alice", b"pw").await.unwrap();
        let refresh = parent.tokens.refresh_token.as_str();
        f.clock.advance(Duration::from_secs(60 * 60 * 24));

        let first = f.auth.fork(&parent.uid, refresh, client()).await.unwrap();
        let second = f.auth.fork(&parent.uid, refresh, client()).await.unwrap();
        assert_ne!(first.uid, parent.uid);
        assert_ne!(first.uid, second.uid);
        assert!(
            !first
                .scopes
                .iter()
                .any(|s| s == "locked" || s == "password")
        );
        let stored = f.store.session(&parent.uid).await.unwrap().unwrap();
        assert!(
            stored.refresh_hash.matches(refresh),
            "the parent keeps its token"
        );
        assert_eq!(
            stored.refresh_expires_at,
            f.clock
                .now()
                .plus(AuthConfig::with_decoy_key([9; 32]).refresh_token_ttl),
            "a fork extends the parent"
        );

        // Refreshing one fork does not touch the other or the parent.
        f.auth
            .refresh(&first.uid, &first.tokens.refresh_token)
            .await
            .unwrap();
        f.auth
            .refresh(&second.uid, &second.tokens.refresh_token)
            .await
            .unwrap();
        f.auth.fork(&parent.uid, refresh, client()).await.unwrap();

        assert!(matches!(
            f.auth.fork(&parent.uid, "wrong", client()).await,
            Err(Error::InvalidRefreshToken)
        ));
        let ctx = f
            .auth
            .authenticate_request(first.uid.as_str(), &first.tokens.access_token)
            .await;
        assert!(ctx.is_err(), "the first fork's old access token is gone");
    }

    #[tokio::test]
    async fn a_session_awaiting_its_second_factor_cannot_be_forked() {
        let f = fixture();
        let mut account = test_account("alice", b"pw");
        account.user.totp_secret = Some(vec![3u8; totp::SECRET_LEN]);
        f.store.add(account);
        let pending = sign_in(&f, "alice", b"pw").await.unwrap();
        assert!(matches!(
            f.auth
                .fork(&pending.uid, &pending.tokens.refresh_token, client())
                .await,
            Err(Error::InvalidRefreshToken)
        ));
    }

    #[tokio::test]
    async fn sessions_are_listed_and_revoked_by_their_owner() {
        let f = fixture();
        f.store.add(test_account("alice", b"pw"));
        f.store.add(test_account("bob", b"pw"));
        let a1 = sign_in(&f, "alice", b"pw").await.unwrap();
        let a2 = sign_in(&f, "alice", b"pw").await.unwrap();
        let a3 = sign_in(&f, "alice", b"pw").await.unwrap();
        let b1 = sign_in(&f, "bob", b"pw").await.unwrap();
        let ctx = f
            .auth
            .authenticate_request(a1.uid.as_str(), &a1.tokens.access_token)
            .await
            .unwrap();
        assert_eq!(f.auth.sessions(&ctx).await.unwrap().len(), 3);
        assert!(matches!(
            f.auth.revoke_session(&ctx, &b1.uid).await,
            Err(Error::NotFound("session"))
        ));
        f.auth.revoke_session(&ctx, &a2.uid).await.unwrap();
        assert_eq!(f.auth.revoke_other_sessions(&ctx).await.unwrap(), 1);
        let left = f.auth.sessions(&ctx).await.unwrap();
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].uid, a1.uid);
        for gone in [&a2, &a3] {
            assert!(
                f.auth
                    .authenticate_request(gone.uid.as_str(), &gone.tokens.access_token)
                    .await
                    .is_err()
            );
        }
        f.auth
            .authenticate_request(b1.uid.as_str(), &b1.tokens.access_token)
            .await
            .unwrap();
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
