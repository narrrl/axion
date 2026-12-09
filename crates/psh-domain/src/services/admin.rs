//! Operator actions: provisioning and managing accounts and invites.
//! Exposed through the `psh` CLI and the operator dashboard, never over the
//! client API.
//!
//! Every change is recorded in the audit log with the acting surface
//! ([`AdminService::acting_as`]), the account or invite it touched, and
//! whether it worked. The log never holds secrets or file names.

use std::sync::Arc;
use std::time::Duration;

use zeroize::Zeroizing;

use crate::ids::{InviteId, SessionUid, UserId};
use crate::model::drive::{Volume, VolumeType};
use crate::model::{Address, AuditEntry, Invite, NewAccount, Session, User, UserKey};
use crate::ports::{DriveStore, Store};
use crate::services::drive::{VolumeRequest, create_volume};
use crate::services::signup::SignupService;
use crate::time::Clock;
use crate::{Error, Result, totp};

/// Most audit entries returned at once.
pub const MAX_AUDIT_PAGE: u32 = 500;

#[derive(Debug, Clone)]
pub struct AdminService {
    store: Arc<dyn Store>,
    drive: Arc<dyn DriveStore>,
    clock: Arc<dyn Clock>,
    actor: Arc<str>,
    signup: Option<SignupService>,
}

/// A freshly enabled second factor.
#[derive(Debug)]
pub struct TotpEnrollment {
    pub secret: Vec<u8>,
    pub uri: String,
}

impl AdminService {
    pub fn new(store: Arc<dyn Store>, drive: Arc<dyn DriveStore>, clock: Arc<dyn Clock>) -> Self {
        Self {
            store,
            drive,
            clock,
            actor: Arc::from("cli"),
            signup: None,
        }
    }

    /// The same service, recording its actions as done by `actor`.
    pub fn acting_as(&self, actor: &str) -> Self {
        Self {
            actor: Arc::from(actor),
            ..self.clone()
        }
    }

    /// Manage invites through `signup`.
    pub fn with_signup(mut self, signup: SignupService) -> Self {
        self.signup = Some(signup);
        self
    }

    /// Record `result` of `action` on `target`, then pass it on. A failed
    /// audit write is logged and does not undo the action.
    async fn audited<T>(&self, action: &str, target: Option<&str>, result: Result<T>) -> Result<T> {
        let outcome = match &result {
            Ok(_) => "ok",
            Err(Error::NotFound(_)) => "not found",
            Err(Error::InvalidValue(_)) => "invalid",
            Err(Error::AlreadyExists(_)) => "exists",
            Err(_) => "failed",
        };
        self.record(action, target, outcome).await;
        result
    }

    /// Record an action done outside this service, such as a plugin
    /// install, under this service's actor. A failed write is logged.
    pub async fn record(&self, action: &str, target: Option<&str>, outcome: &str) {
        let entry = AuditEntry {
            id: 0,
            at: self.clock.now(),
            actor: self.actor.to_string(),
            action: action.to_owned(),
            target: target.map(str::to_owned),
            outcome: outcome.to_owned(),
        };
        if let Err(error) = self.store.append_audit(&entry).await {
            tracing::warn!(%error, action, "writing the audit log failed");
        }
    }

    /// Replace the runtime settings overrides.
    pub async fn update_settings(
        &self,
        settings: &crate::services::settings::SettingsService,
        overrides: crate::services::settings::SettingOverrides,
    ) -> Result<crate::services::settings::EffectiveSettings> {
        let result = settings.replace(overrides).await;
        self.audited("settings.update", None, result).await
    }

    pub async fn create_account(&self, account: NewAccount) -> Result<User> {
        let username = account.user.username.clone();
        let result = async {
            validate(&account)?;
            self.store.create_account(&account).await?;
            tracing::info!(user = %account.user.id, username = %account.user.username, "account created");
            Ok(account.user)
        }
        .await;
        self.audited("account.create", Some(&username), result)
            .await
    }

    /// Give `user` a photos volume made by the provisioning tool, which
    /// holds the account's keys while it runs. Clients cannot make one:
    /// the SDK only reads photos volumes. `AlreadyExists` when the user has
    /// one.
    pub async fn create_photos_volume(
        &self,
        user: &UserId,
        request: VolumeRequest,
    ) -> Result<Volume> {
        let volume = create_volume(
            self.store.as_ref(),
            self.drive.as_ref(),
            user,
            VolumeType::Photos,
            request,
            self.clock.now(),
        )
        .await?;
        tracing::info!(user = %user, volume = %volume.id, "photos volume created");
        Ok(volume)
    }

    /// A user's locked keys and addresses, for provisioning tools that
    /// unlock them with the user's password.
    pub async fn locked_keys(&self, user: &UserId) -> Result<(Vec<UserKey>, Vec<Address>)> {
        Ok((
            self.store.user_keys(user).await?,
            self.store.addresses(user).await?,
        ))
    }

    pub async fn users(&self) -> Result<Vec<User>> {
        self.store.users().await
    }

    pub async fn find(&self, username: &str) -> Result<User> {
        self.store
            .user_by_login(&username.trim().to_lowercase())
            .await?
            .ok_or(Error::NotFound("user"))
    }

    pub async fn delete(&self, username: &str) -> Result<()> {
        let result = async {
            let user = self.find(username).await?;
            self.store.delete_user_sessions(&user.id).await?;
            self.store.delete_user(&user.id).await?;
            tracing::info!(user = %user.id, "account deleted");
            Ok(())
        }
        .await;
        self.audited("account.delete", Some(username), result).await
    }

    pub async fn set_quota(&self, username: &str, bytes: i64) -> Result<()> {
        let result = async {
            if bytes < 0 {
                return Err(Error::invalid("quota cannot be negative"));
            }
            let user = self.find(username).await?;
            if !self.store.set_quota(&user.id, bytes).await? {
                return Err(Error::NotFound("user"));
            }
            Ok(())
        }
        .await;
        self.audited("account.quota", Some(username), result).await
    }

    /// Disabling also signs the user out everywhere.
    pub async fn set_disabled(&self, username: &str, disabled: bool) -> Result<()> {
        let result = async {
            let user = self.find(username).await?;
            self.store.set_disabled(&user.id, disabled).await?;
            if disabled {
                self.store.delete_user_sessions(&user.id).await?;
            }
            Ok(())
        }
        .await;
        let action = if disabled {
            "account.disable"
        } else {
            "account.enable"
        };
        self.audited(action, Some(username), result).await
    }

    pub async fn enable_totp(&self, username: &str, issuer: &str) -> Result<TotpEnrollment> {
        let result = async {
            let user = self.find(username).await?;
            let secret = crate::ids::random_bytes(totp::SECRET_LEN);
            self.store
                .set_totp_secret(&user.id, Some(&secret), &[])
                .await?;
            Ok(TotpEnrollment {
                uri: totp::provisioning_uri(issuer, &user.email, &secret),
                secret,
            })
        }
        .await;
        self.audited("account.totp.enable", Some(username), result)
            .await
    }

    /// Remove the second factor, so the user signs in with the password
    /// alone.
    pub async fn disable_totp(&self, username: &str) -> Result<()> {
        let result = async {
            let user = self.find(username).await?;
            self.store.set_totp_secret(&user.id, None, &[]).await
        }
        .await;
        self.audited("account.totp.disable", Some(username), result)
            .await
    }

    /// Sign a user out of every session.
    pub async fn revoke_sessions(&self, username: &str) -> Result<u64> {
        let result = async {
            let user = self.find(username).await?;
            self.store.delete_user_sessions(&user.id).await
        }
        .await;
        self.audited("account.sign_out", Some(username), result)
            .await
    }

    /// The user's signed-in sessions, most recently used first.
    pub async fn sessions(&self, username: &str) -> Result<Vec<Session>> {
        let user = self.find(username).await?;
        self.store.user_sessions(&user.id, self.clock.now()).await
    }

    /// End one of the user's sessions. `NotFound` unless the session
    /// belongs to that user.
    pub async fn revoke_session(&self, username: &str, uid: &SessionUid) -> Result<()> {
        let result = async {
            let user = self.find(username).await?;
            match self.store.session(uid).await? {
                Some(session) if session.user_id == user.id => self.store.delete_session(uid).await,
                _ => Err(Error::NotFound("session")),
            }
        }
        .await;
        self.audited("account.session.revoke", Some(username), result)
            .await
    }

    fn signup(&self) -> Result<&SignupService> {
        self.signup
            .as_ref()
            .ok_or_else(|| Error::IncompatibleState("invites are not available here".into()))
    }

    /// A new invite; see [`SignupService::create_invite`]. The token is
    /// returned once and never logged.
    pub async fn create_invite(
        &self,
        max_space: i64,
        ttl: Duration,
    ) -> Result<(Invite, Zeroizing<String>)> {
        let result = async { self.signup()?.create_invite(max_space, ttl).await }.await;
        let target = result
            .as_ref()
            .ok()
            .map(|(invite, _)| invite.id.to_string());
        self.audited("invite.create", target.as_deref(), result)
            .await
    }

    pub async fn invites(&self) -> Result<Vec<Invite>> {
        self.signup()?.invites().await
    }

    pub async fn revoke_invite(&self, id: &InviteId) -> Result<()> {
        let result = async { self.signup()?.revoke(id).await }.await;
        self.audited("invite.revoke", Some(id.as_str()), result)
            .await
    }

    /// Audit entries older than entry `before`, newest first.
    pub async fn audit(&self, before: Option<i64>, limit: u32) -> Result<Vec<AuditEntry>> {
        self.store
            .audit(before, limit.clamp(1, MAX_AUDIT_PAGE))
            .await
    }

    /// Delete audit entries older than `keep`.
    pub async fn prune_audit(&self, keep: Duration) -> Result<u64> {
        let now = self.clock.now();
        self.store.prune_audit(now.minus(keep)).await
    }
}

/// Usernames: 1–40 of `a-z 0-9 . _ -`, starting with a letter or digit.
pub fn validate_username(username: &str) -> Result<()> {
    let valid = (1..=40).contains(&username.len())
        && username
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"._-".contains(&b))
        && username.as_bytes()[0].is_ascii_alphanumeric();
    if valid {
        Ok(())
    } else {
        Err(Error::invalid(
            "username must be 1-40 characters of a-z, 0-9, '.', '_' or '-', starting with a letter or digit",
        ))
    }
}

fn validate(account: &NewAccount) -> Result<()> {
    validate_username(&account.user.username)?;
    let srp = &account.user.srp;
    if srp.salt.len() != psh_srp::SALT_LENGTH || srp.verifier.len() != psh_srp::BYTE_LENGTH {
        return Err(Error::invalid("malformed SRP credential"));
    }
    if !account.keys.iter().any(|k| k.primary && k.active) {
        return Err(Error::invalid("account needs an active primary user key"));
    }
    if account.keys.iter().any(|k| k.key_salt.len() != 16) {
        return Err(Error::invalid("key salts must be 16 bytes"));
    }
    if account.addresses.is_empty() {
        return Err(Error::invalid("account needs an address"));
    }
    for address in &account.addresses {
        if !address.email.contains('@') || address.email != address.email.to_lowercase() {
            return Err(Error::invalid(format!("invalid address {}", address.email)));
        }
        if !address.keys.iter().any(|k| k.primary && k.active) {
            return Err(Error::invalid(format!(
                "address {} needs an active primary key",
                address.email
            )));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usernames() {
        for ok in ["alice", "a", "bob.smith", "x_1-2"] {
            validate_username(ok).unwrap();
        }
        for bad in ["", "Alice", "-x", "a b", "ä", &"a".repeat(41)] {
            assert!(validate_username(bad).is_err(), "{bad}");
        }
    }
}
