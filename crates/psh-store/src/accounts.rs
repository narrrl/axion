use async_trait::async_trait;
use psh_domain::Result;
use psh_domain::ids::{AddressId, AddressKeyId, InviteId, UserId, UserKeyId};
use psh_domain::model::{
    Address, AddressKey, Invite, NewAccount, PasswordChange, SrpCredential, User, UserKey,
};
use psh_domain::ports::AccountStore;
use psh_domain::secret::TokenHash;
use psh_domain::time::UnixTime;
use sqlx::Row;
use sqlx::any::AnyRow;

use crate::drive::Tx;
use crate::sql::{query, query_scalar};
use crate::{SqlStore, db_error, flag, flag_of};

const USER_COLUMNS: &str = "id, username, display_name, email, created_at, max_space, used_space, \
     srp_version, srp_salt, srp_verifier, srp_modulus_id, totp_secret, disabled";

fn user_from_row(row: &AnyRow) -> User {
    User {
        id: UserId::new(row.get::<String, _>("id")),
        username: row.get("username"),
        display_name: row.get("display_name"),
        email: row.get("email"),
        created_at: UnixTime(row.get("created_at")),
        max_space: row.get("max_space"),
        used_space: row.get("used_space"),
        srp: SrpCredential {
            version: row.get::<i64, _>("srp_version") as u8,
            salt: row.get("srp_salt"),
            verifier: row.get("srp_verifier"),
            modulus_id: row.get("srp_modulus_id"),
        },
        totp_secret: row.get("totp_secret"),
        disabled: flag_of(row, "disabled"),
    }
}

fn address_key_from_row(row: &AnyRow) -> AddressKey {
    AddressKey {
        id: AddressKeyId::new(row.get::<String, _>("id")),
        address_id: AddressId::new(row.get::<String, _>("address_id")),
        armored_private_key: row.get("private_key"),
        armored_public_key: row.get("public_key"),
        fingerprint: row.get("fingerprint"),
        token: row.get("token"),
        signature: row.get("signature"),
        primary: flag_of(row, "is_primary"),
        active: flag_of(row, "active"),
    }
}

impl SqlStore {
    async fn keys_of_address(&self, address: &AddressId) -> Result<Vec<AddressKey>> {
        let rows = query(
            "SELECT id, address_id, private_key, public_key, fingerprint, token, signature, \
             is_primary, active FROM address_keys WHERE address_id = ? \
             ORDER BY is_primary DESC, rowid",
        )
        .bind(address.as_str())
        .fetch_all(&self.pool)
        .await
        .map_err(db_error)?;
        Ok(rows.iter().map(address_key_from_row).collect())
    }
}

#[async_trait]
impl AccountStore for SqlStore {
    async fn create_account(&self, account: &NewAccount) -> Result<()> {
        let mut tx = self.write().await?;
        insert_account(&mut tx, account).await?;
        tx.commit().await.map_err(db_error)
    }

    async fn create_invite(&self, invite: &Invite) -> Result<()> {
        query(
            "INSERT INTO invites (id, token_hash, max_space, created_at, expires_at) \
             VALUES (?, ?, ?, ?, ?)",
        )
        .bind(invite.id.as_str())
        .bind(&invite.token_hash.0[..])
        .bind(invite.max_space)
        .bind(invite.created_at.0)
        .bind(invite.expires_at.0)
        .execute(&self.pool)
        .await
        .map_err(db_error)?;
        Ok(())
    }

    async fn invites(&self) -> Result<Vec<Invite>> {
        let rows = query(&format!(
            "SELECT {INVITE_COLUMNS} FROM invites ORDER BY created_at DESC, id"
        ))
        .fetch_all(&self.pool)
        .await
        .map_err(db_error)?;
        Ok(rows.iter().map(invite_from_row).collect())
    }

    async fn invite(&self, token: &TokenHash) -> Result<Option<Invite>> {
        let row = query(&format!(
            "SELECT {INVITE_COLUMNS} FROM invites WHERE token_hash = ?"
        ))
        .bind(&token.0[..])
        .fetch_optional(&self.pool)
        .await
        .map_err(db_error)?;
        Ok(row.as_ref().map(invite_from_row))
    }

    async fn delete_invite(&self, id: &InviteId) -> Result<bool> {
        let result = query("DELETE FROM invites WHERE id = ?")
            .bind(id.as_str())
            .execute(&self.pool)
            .await
            .map_err(db_error)?;
        Ok(result.rows_affected() == 1)
    }

    async fn redeem_invite(
        &self,
        token: &TokenHash,
        now: UnixTime,
        account: &NewAccount,
    ) -> Result<bool> {
        let mut tx = self.write().await?;
        // The user row must exist before the invite can point at it, so the
        // account goes in first; any failure rolls both back.
        insert_account(&mut tx, account).await?;
        let claimed = query(
            "UPDATE invites SET used_at = ?, used_by = ? \
             WHERE token_hash = ? AND used_at IS NULL AND expires_at > ?",
        )
        .bind(now.0)
        .bind(account.user.id.as_str())
        .bind(&token.0[..])
        .bind(now.0)
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
        if claimed.rows_affected() != 1 {
            return Ok(false);
        }
        tx.commit().await.map_err(db_error)?;
        Ok(true)
    }

    async fn user_by_login(&self, login: &str) -> Result<Option<User>> {
        let row = query(&format!(
            "SELECT {USER_COLUMNS} FROM users WHERE username = ?1 \
             OR id = (SELECT user_id FROM addresses WHERE email = ?1)"
        ))
        .bind(login)
        .fetch_optional(&self.pool)
        .await
        .map_err(db_error)?;
        Ok(row.as_ref().map(user_from_row))
    }

    async fn user(&self, id: &UserId) -> Result<Option<User>> {
        let row = query(&format!("SELECT {USER_COLUMNS} FROM users WHERE id = ?"))
            .bind(id.as_str())
            .fetch_optional(&self.pool)
            .await
            .map_err(db_error)?;
        Ok(row.as_ref().map(user_from_row))
    }

    async fn users(&self) -> Result<Vec<User>> {
        let rows = query(&format!(
            "SELECT {USER_COLUMNS} FROM users ORDER BY username"
        ))
        .fetch_all(&self.pool)
        .await
        .map_err(db_error)?;
        Ok(rows.iter().map(user_from_row).collect())
    }

    async fn delete_user(&self, id: &UserId) -> Result<bool> {
        let result = query("DELETE FROM users WHERE id = ?")
            .bind(id.as_str())
            .execute(&self.pool)
            .await
            .map_err(db_error)?;
        Ok(result.rows_affected() > 0)
    }

    async fn set_display_name(&self, id: &UserId, name: &str) -> Result<bool> {
        let result = query("UPDATE users SET display_name = ? WHERE id = ? AND disabled = 0")
            .bind(name)
            .bind(id.as_str())
            .execute(&self.pool)
            .await
            .map_err(db_error)?;
        Ok(result.rows_affected() == 1)
    }

    async fn set_quota(&self, id: &UserId, bytes: i64) -> Result<bool> {
        let mut tx = self.write().await?;
        let result = query("UPDATE users SET max_space = ? WHERE id = ?")
            .bind(bytes)
            .bind(id.as_str())
            .execute(&mut *tx)
            .await
            .map_err(db_error)?;
        tx.commit().await.map_err(db_error)?;
        Ok(result.rows_affected() == 1)
    }

    async fn set_disabled(&self, id: &UserId, disabled: bool) -> Result<()> {
        query("UPDATE users SET disabled = ? WHERE id = ?")
            .bind(flag(disabled))
            .bind(id.as_str())
            .execute(&self.pool)
            .await
            .map_err(db_error)?;
        Ok(())
    }

    async fn set_totp_secret(
        &self,
        id: &UserId,
        secret: Option<&[u8]>,
        recovery: &[TokenHash],
    ) -> Result<()> {
        let mut tx = self.write().await?;
        query("UPDATE users SET totp_secret = ?, totp_last_step = NULL WHERE id = ?")
            .bind(secret)
            .bind(id.as_str())
            .execute(&mut *tx)
            .await
            .map_err(db_error)?;
        query("DELETE FROM totp_recovery_codes WHERE user_id = ?")
            .bind(id.as_str())
            .execute(&mut *tx)
            .await
            .map_err(db_error)?;
        for code in recovery {
            query("INSERT INTO totp_recovery_codes (user_id, code_hash) VALUES (?, ?)")
                .bind(id.as_str())
                .bind(&code.0[..])
                .execute(&mut *tx)
                .await
                .map_err(db_error)?;
        }
        tx.commit().await.map_err(db_error)?;
        Ok(())
    }

    async fn consume_recovery_code(&self, id: &UserId, code: &TokenHash) -> Result<bool> {
        let result = query("DELETE FROM totp_recovery_codes WHERE user_id = ? AND code_hash = ?")
            .bind(id.as_str())
            .bind(&code.0[..])
            .execute(&self.pool)
            .await
            .map_err(db_error)?;
        Ok(result.rows_affected() == 1)
    }

    async fn recovery_codes_left(&self, id: &UserId) -> Result<u32> {
        let count: i64 = query_scalar("SELECT COUNT(*) FROM totp_recovery_codes WHERE user_id = ?")
            .bind(id.as_str())
            .fetch_one(&self.pool)
            .await
            .map_err(db_error)?;
        Ok(u32::try_from(count).unwrap_or(0))
    }

    async fn consume_totp_step(&self, id: &UserId, step: i64) -> Result<bool> {
        let result = query(
            "UPDATE users SET totp_last_step = ?1 \
             WHERE id = ?2 AND (totp_last_step IS NULL OR totp_last_step < ?1)",
        )
        .bind(step)
        .bind(id.as_str())
        .execute(&self.pool)
        .await
        .map_err(db_error)?;
        Ok(result.rows_affected() == 1)
    }

    async fn change_password(&self, change: &PasswordChange) -> Result<bool> {
        let user = change.user_id.as_str();
        let mut tx = self.write().await?;
        let mut stored: Vec<String> = query_scalar("SELECT id FROM user_keys WHERE user_id = ?")
            .bind(user)
            .fetch_all(&mut *tx)
            .await
            .map_err(db_error)?;
        let mut given: Vec<&str> = change.keys.iter().map(|(id, _)| id.as_str()).collect();
        stored.sort_unstable();
        given.sort_unstable();
        if stored.is_empty() || !stored.iter().map(String::as_str).eq(given.iter().copied()) {
            return Ok(false);
        }
        let updated = query(
            "UPDATE users SET srp_version = ?, srp_salt = ?, srp_verifier = ?, \
             srp_modulus_id = ? WHERE id = ?",
        )
        .bind(i64::from(change.srp.version))
        .bind(change.srp.salt.as_slice())
        .bind(change.srp.verifier.as_slice())
        .bind(change.srp.modulus_id.as_str())
        .bind(user)
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
        if updated.rows_affected() != 1 {
            return Ok(false);
        }
        for (id, armored) in &change.keys {
            query(
                "UPDATE user_keys SET private_key = ?, key_salt = ? WHERE id = ? AND user_id = ?",
            )
            .bind(armored.as_str())
            .bind(change.key_salt.as_slice())
            .bind(id.as_str())
            .bind(user)
            .execute(&mut *tx)
            .await
            .map_err(db_error)?;
        }
        query("DELETE FROM sessions WHERE user_id = ? AND uid <> ?")
            .bind(user)
            .bind(change.keep_session.as_str())
            .execute(&mut *tx)
            .await
            .map_err(db_error)?;
        tx.commit().await.map_err(db_error)?;
        Ok(true)
    }

    async fn user_keys(&self, id: &UserId) -> Result<Vec<UserKey>> {
        let rows = query(
            "SELECT id, user_id, private_key, fingerprint, key_salt, is_primary, active \
             FROM user_keys WHERE user_id = ? ORDER BY is_primary DESC, rowid",
        )
        .bind(id.as_str())
        .fetch_all(&self.pool)
        .await
        .map_err(db_error)?;
        Ok(rows
            .iter()
            .map(|row| UserKey {
                id: UserKeyId::new(row.get::<String, _>("id")),
                user_id: UserId::new(row.get::<String, _>("user_id")),
                armored_private_key: row.get("private_key"),
                fingerprint: row.get("fingerprint"),
                key_salt: row.get("key_salt"),
                primary: flag_of(row, "is_primary"),
                active: flag_of(row, "active"),
            })
            .collect())
    }

    async fn addresses(&self, id: &UserId) -> Result<Vec<Address>> {
        let rows = query(
            "SELECT id, user_id, email, display_name, sort_order, enabled \
             FROM addresses WHERE user_id = ? ORDER BY sort_order",
        )
        .bind(id.as_str())
        .fetch_all(&self.pool)
        .await
        .map_err(db_error)?;
        let mut addresses = Vec::with_capacity(rows.len());
        for row in &rows {
            let address_id = AddressId::new(row.get::<String, _>("id"));
            addresses.push(Address {
                keys: self.keys_of_address(&address_id).await?,
                id: address_id,
                user_id: UserId::new(row.get::<String, _>("user_id")),
                email: row.get("email"),
                display_name: row.get("display_name"),
                order: row.get::<i64, _>("sort_order") as u32,
                enabled: flag_of(row, "enabled"),
            });
        }
        Ok(addresses)
    }

    async fn address_keys_by_email(&self, email: &str) -> Result<Option<Vec<AddressKey>>> {
        let id: Option<String> = query_scalar("SELECT id FROM addresses WHERE email = ?")
            .bind(email)
            .fetch_optional(&self.pool)
            .await
            .map_err(db_error)?;
        match id {
            Some(id) => Ok(Some(self.keys_of_address(&AddressId::new(id)).await?)),
            None => Ok(None),
        }
    }

    async fn address_by_email(&self, email: &str) -> Result<Option<Address>> {
        let row = query(
            "SELECT id, user_id, email, display_name, sort_order, enabled \
             FROM addresses WHERE email = ?",
        )
        .bind(email.to_lowercase())
        .fetch_optional(&self.pool)
        .await
        .map_err(db_error)?;
        let Some(row) = row else {
            return Ok(None);
        };
        let id = AddressId::new(row.get::<String, _>("id"));
        Ok(Some(Address {
            keys: self.keys_of_address(&id).await?,
            id,
            user_id: UserId::new(row.get::<String, _>("user_id")),
            email: row.get("email"),
            display_name: row.get("display_name"),
            order: row.get::<i64, _>("sort_order") as u32,
            enabled: flag_of(&row, "enabled"),
        }))
    }
}

const INVITE_COLUMNS: &str = "id, token_hash, max_space, created_at, expires_at, used_at, used_by";

fn invite_from_row(row: &AnyRow) -> Invite {
    let hash: Vec<u8> = row.get("token_hash");
    Invite {
        id: InviteId::new(row.get::<String, _>("id")),
        token_hash: TokenHash(hash.try_into().unwrap_or([0; 32])),
        max_space: row.get("max_space"),
        created_at: UnixTime(row.get("created_at")),
        expires_at: UnixTime(row.get("expires_at")),
        used_at: row.get::<Option<i64>, _>("used_at").map(UnixTime),
        used_by: row.get::<Option<String>, _>("used_by").map(UserId::new),
    }
}

/// Inserts a new account's rows inside `tx`.
async fn insert_account(tx: &mut Tx, account: &NewAccount) -> Result<()> {
    let user = &account.user;
    query(
        "INSERT INTO users (id, username, display_name, email, created_at, max_space, \
             used_space, srp_version, srp_salt, srp_verifier, srp_modulus_id, totp_secret, \
             disabled) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(user.id.as_str())
    .bind(&user.username)
    .bind(&user.display_name)
    .bind(&user.email)
    .bind(user.created_at.0)
    .bind(user.max_space)
    .bind(user.used_space)
    .bind(i64::from(user.srp.version))
    .bind(&user.srp.salt)
    .bind(&user.srp.verifier)
    .bind(&user.srp.modulus_id)
    .bind(&user.totp_secret)
    .bind(flag(user.disabled))
    .execute(&mut **tx)
    .await
    .map_err(db_error)?;

    for key in &account.keys {
        query(
            "INSERT INTO user_keys (id, user_id, private_key, fingerprint, key_salt, \
                 is_primary, active) VALUES (?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(key.id.as_str())
        .bind(user.id.as_str())
        .bind(&key.armored_private_key)
        .bind(&key.fingerprint)
        .bind(&key.key_salt)
        .bind(flag(key.primary))
        .bind(flag(key.active))
        .execute(&mut **tx)
        .await
        .map_err(db_error)?;
    }

    for address in &account.addresses {
        query(
            "INSERT INTO addresses (id, user_id, email, display_name, sort_order, enabled) \
                 VALUES (?, ?, ?, ?, ?, ?)",
        )
        .bind(address.id.as_str())
        .bind(user.id.as_str())
        .bind(&address.email)
        .bind(&address.display_name)
        .bind(i64::from(address.order))
        .bind(flag(address.enabled))
        .execute(&mut **tx)
        .await
        .map_err(db_error)?;

        for key in &address.keys {
            query(
                "INSERT INTO address_keys (id, address_id, private_key, public_key, \
                     fingerprint, token, signature, is_primary, active) \
                     VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(key.id.as_str())
            .bind(address.id.as_str())
            .bind(&key.armored_private_key)
            .bind(&key.armored_public_key)
            .bind(&key.fingerprint)
            .bind(&key.token)
            .bind(&key.signature)
            .bind(flag(key.primary))
            .bind(flag(key.active))
            .execute(&mut **tx)
            .await
            .map_err(db_error)?;
        }
    }
    Ok(())
}
