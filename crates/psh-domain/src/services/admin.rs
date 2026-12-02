//! Operator actions: provisioning and managing accounts. Exposed through the
//! `psh` CLI, never over the client API.

use std::sync::Arc;

use crate::ids::UserId;
use crate::model::drive::{Volume, VolumeType};
use crate::model::{Address, NewAccount, User, UserKey};
use crate::ports::{DriveStore, Store};
use crate::services::drive::{VolumeRequest, create_volume};
use crate::time::Clock;
use crate::{Error, Result, totp};

#[derive(Debug, Clone)]
pub struct AdminService {
    store: Arc<dyn Store>,
    drive: Arc<dyn DriveStore>,
    clock: Arc<dyn Clock>,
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
        }
    }

    pub async fn create_account(&self, account: NewAccount) -> Result<User> {
        validate(&account)?;
        self.store.create_account(&account).await?;
        tracing::info!(user = %account.user.id, username = %account.user.username, "account created");
        Ok(account.user)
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
        let user = self.find(username).await?;
        self.store.delete_user_sessions(&user.id).await?;
        self.store.delete_user(&user.id).await?;
        tracing::info!(user = %user.id, "account deleted");
        Ok(())
    }

    pub async fn set_quota(&self, username: &str, bytes: i64) -> Result<()> {
        if bytes < 0 {
            return Err(Error::invalid("quota cannot be negative"));
        }
        let user = self.find(username).await?;
        if !self.store.set_quota(&user.id, bytes).await? {
            return Err(Error::NotFound("user"));
        }
        Ok(())
    }

    /// Disabling also signs the user out everywhere.
    pub async fn set_disabled(&self, username: &str, disabled: bool) -> Result<()> {
        let user = self.find(username).await?;
        self.store.set_disabled(&user.id, disabled).await?;
        if disabled {
            self.store.delete_user_sessions(&user.id).await?;
        }
        Ok(())
    }

    pub async fn enable_totp(&self, username: &str, issuer: &str) -> Result<TotpEnrollment> {
        let user = self.find(username).await?;
        let secret = crate::ids::random_bytes(totp::SECRET_LEN);
        self.store.set_totp_secret(&user.id, Some(&secret)).await?;
        Ok(TotpEnrollment {
            uri: totp::provisioning_uri(issuer, &user.email, &secret),
            secret,
        })
    }

    pub async fn disable_totp(&self, username: &str) -> Result<()> {
        let user = self.find(username).await?;
        self.store.set_totp_secret(&user.id, None).await
    }

    /// Sign a user out of every session.
    pub async fn revoke_sessions(&self, username: &str) -> Result<u64> {
        let user = self.find(username).await?;
        self.store.delete_user_sessions(&user.id).await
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
