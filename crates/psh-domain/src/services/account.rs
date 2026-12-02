//! The signed-in user's account: profile, keys, addresses.

use std::sync::Arc;

use crate::ids::{AddressId, UserKeyId};
use crate::model::{Address, AddressKey, Scope, User, UserKey};
use crate::ports::Store;
use crate::services::auth::AuthContext;
use crate::{Error, Result};

#[derive(Debug, Clone)]
pub struct AccountService {
    store: Arc<dyn Store>,
}

impl AccountService {
    pub fn new(store: Arc<dyn Store>) -> Self {
        Self { store }
    }

    /// `core/v4/users`
    pub async fn user(&self, ctx: &AuthContext) -> Result<(User, Vec<UserKey>)> {
        ctx.require(Scope::Full)?;
        let user = self
            .store
            .user(ctx.user_id())
            .await?
            .ok_or(Error::Unauthorized)?;
        let keys = self.store.user_keys(ctx.user_id()).await?;
        Ok((user, keys))
    }

    /// Update the display name for this session's account.
    pub async fn set_display_name(&self, ctx: &AuthContext, name: &str) -> Result<String> {
        ctx.require(Scope::Full)?;
        if name.chars().any(char::is_control) || name.trim().chars().count() > 80 {
            return Err(Error::invalid(
                "DisplayName must be at most 80 characters without control characters",
            ));
        }
        let name = name.trim();
        if !self.store.set_display_name(ctx.user_id(), name).await? {
            return Err(Error::Unauthorized);
        }
        Ok(name.to_owned())
    }

    /// `core/v4/addresses`
    pub async fn addresses(&self, ctx: &AuthContext) -> Result<Vec<Address>> {
        ctx.require(Scope::Full)?;
        let mut addresses = self.store.addresses(ctx.user_id()).await?;
        addresses.sort_by_key(|a| a.order);
        Ok(addresses)
    }

    /// `core/v4/addresses/{id}`
    pub async fn address(&self, ctx: &AuthContext, id: &AddressId) -> Result<Address> {
        self.addresses(ctx)
            .await?
            .into_iter()
            .find(|a| &a.id == id)
            .ok_or(Error::NotFound("address"))
    }

    /// `core/v4/keys/salts`: only with the `locked` scope of a fresh
    /// password sign-in.
    pub async fn key_salts(&self, ctx: &AuthContext) -> Result<Vec<(UserKeyId, Vec<u8>)>> {
        ctx.require(Scope::Locked)?;
        Ok(self
            .store
            .user_keys(ctx.user_id())
            .await?
            .into_iter()
            .map(|key| (key.id, key.key_salt))
            .collect())
    }

    /// `core/v4/keys/all?Email=`: public keys of an address on this
    /// instance, for verifying signatures.
    pub async fn public_keys(&self, ctx: &AuthContext, email: &str) -> Result<Vec<AddressKey>> {
        ctx.require(Scope::Full)?;
        self.store
            .address_keys_by_email(&email.trim().to_lowercase())
            .await?
            .ok_or(Error::NotFound("address"))
    }
}
