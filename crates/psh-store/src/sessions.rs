use async_trait::async_trait;
use psh_domain::Result;
use psh_domain::ids::{HandshakeId, SessionUid, UserId};
use psh_domain::model::{Handshake, Session};
use psh_domain::ports::SessionStore;
use psh_domain::secret::TokenHash;
use psh_domain::time::UnixTime;
use sqlx::Row;
use sqlx::any::AnyRow;

use crate::sql::query;
use crate::{SqlStore, db_error, flag, flag_of};

fn hash(row: &AnyRow, column: &str) -> TokenHash {
    let bytes: Vec<u8> = row.get(column);
    TokenHash(bytes.try_into().unwrap_or([0; 32]))
}

fn session_from_row(row: &AnyRow) -> Session {
    Session {
        uid: SessionUid::new(row.get::<String, _>("uid")),
        user_id: UserId::new(row.get::<String, _>("user_id")),
        access_hash: hash(row, "access_hash"),
        refresh_hash: hash(row, "refresh_hash"),
        access_expires_at: UnixTime(row.get("access_expires_at")),
        refresh_expires_at: UnixTime(row.get("refresh_expires_at")),
        password_scope_until: UnixTime(row.get("password_scope_until")),
        awaiting_second_factor: flag_of(row, "awaiting_2fa"),
        created_at: UnixTime(row.get("created_at")),
        last_seen_at: UnixTime(row.get("last_seen_at")),
        app_version: row.get("app_version"),
        user_agent: row.get("user_agent"),
    }
}

#[async_trait]
impl SessionStore for SqlStore {
    async fn put_handshake(&self, handshake: &Handshake) -> Result<()> {
        query(
            "INSERT INTO srp_handshakes (id, username, user_id, secret, server_ephemeral, \
             expires_at) VALUES (?, ?, ?, ?, ?, ?)",
        )
        .bind(handshake.id.as_str())
        .bind(&handshake.username)
        .bind(handshake.user_id.as_ref().map(UserId::as_str))
        .bind(&handshake.secret)
        .bind(&handshake.server_ephemeral)
        .bind(handshake.expires_at.0)
        .execute(&self.pool)
        .await
        .map_err(db_error)?;
        Ok(())
    }

    async fn take_handshake(&self, id: &HandshakeId) -> Result<Option<Handshake>> {
        let row = query(
            "DELETE FROM srp_handshakes WHERE id = ? \
             RETURNING id, username, user_id, secret, server_ephemeral, expires_at",
        )
        .bind(id.as_str())
        .fetch_optional(&self.pool)
        .await
        .map_err(db_error)?;
        Ok(row.map(|row| Handshake {
            id: HandshakeId::new(row.get::<String, _>("id")),
            username: row.get("username"),
            user_id: row.get::<Option<String>, _>("user_id").map(UserId::new),
            secret: row.get("secret"),
            server_ephemeral: row.get("server_ephemeral"),
            expires_at: UnixTime(row.get("expires_at")),
        }))
    }

    async fn insert_session(&self, s: &Session) -> Result<()> {
        query(
            "INSERT INTO sessions (uid, user_id, access_hash, refresh_hash, access_expires_at, \
             refresh_expires_at, password_scope_until, awaiting_2fa, created_at, last_seen_at, \
             app_version, user_agent) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(s.uid.as_str())
        .bind(s.user_id.as_str())
        .bind(&s.access_hash.0[..])
        .bind(&s.refresh_hash.0[..])
        .bind(s.access_expires_at.0)
        .bind(s.refresh_expires_at.0)
        .bind(s.password_scope_until.0)
        .bind(flag(s.awaiting_second_factor))
        .bind(s.created_at.0)
        .bind(s.last_seen_at.0)
        .bind(&s.app_version)
        .bind(&s.user_agent)
        .execute(&self.pool)
        .await
        .map_err(db_error)?;
        Ok(())
    }

    async fn session(&self, uid: &SessionUid) -> Result<Option<Session>> {
        let row = query("SELECT * FROM sessions WHERE uid = ?")
            .bind(uid.as_str())
            .fetch_optional(&self.pool)
            .await
            .map_err(db_error)?;
        Ok(row.as_ref().map(session_from_row))
    }

    async fn update_session(&self, s: &Session) -> Result<()> {
        query(
            "UPDATE sessions SET access_hash = ?, refresh_hash = ?, access_expires_at = ?, \
             refresh_expires_at = ?, password_scope_until = ?, awaiting_2fa = ?, \
             last_seen_at = ? WHERE uid = ?",
        )
        .bind(&s.access_hash.0[..])
        .bind(&s.refresh_hash.0[..])
        .bind(s.access_expires_at.0)
        .bind(s.refresh_expires_at.0)
        .bind(s.password_scope_until.0)
        .bind(flag(s.awaiting_second_factor))
        .bind(s.last_seen_at.0)
        .bind(s.uid.as_str())
        .execute(&self.pool)
        .await
        .map_err(db_error)?;
        Ok(())
    }

    async fn replace_refreshed(&self, s: &Session, expected: &TokenHash) -> Result<bool> {
        let result = query(
            "UPDATE sessions SET access_hash = ?, refresh_hash = ?, access_expires_at = ?, \
             refresh_expires_at = ?, password_scope_until = ?, last_seen_at = ? \
             WHERE uid = ? AND refresh_hash = ?",
        )
        .bind(&s.access_hash.0[..])
        .bind(&s.refresh_hash.0[..])
        .bind(s.access_expires_at.0)
        .bind(s.refresh_expires_at.0)
        .bind(s.password_scope_until.0)
        .bind(s.last_seen_at.0)
        .bind(s.uid.as_str())
        .bind(&expected.0[..])
        .execute(&self.pool)
        .await
        .map_err(db_error)?;
        Ok(result.rows_affected() == 1)
    }

    async fn delete_session(&self, uid: &SessionUid) -> Result<()> {
        query("DELETE FROM sessions WHERE uid = ?")
            .bind(uid.as_str())
            .execute(&self.pool)
            .await
            .map_err(db_error)?;
        Ok(())
    }

    async fn delete_user_sessions(&self, user: &UserId) -> Result<u64> {
        let result = query("DELETE FROM sessions WHERE user_id = ?")
            .bind(user.as_str())
            .execute(&self.pool)
            .await
            .map_err(db_error)?;
        Ok(result.rows_affected())
    }

    async fn delete_user_session(&self, user: &UserId, uid: &SessionUid) -> Result<bool> {
        let result = query("DELETE FROM sessions WHERE user_id = ? AND uid = ?")
            .bind(user.as_str())
            .bind(uid.as_str())
            .execute(&self.pool)
            .await
            .map_err(db_error)?;
        Ok(result.rows_affected() == 1)
    }

    async fn delete_other_sessions(&self, user: &UserId, keep: &SessionUid) -> Result<u64> {
        let result = query("DELETE FROM sessions WHERE user_id = ? AND uid <> ?")
            .bind(user.as_str())
            .bind(keep.as_str())
            .execute(&self.pool)
            .await
            .map_err(db_error)?;
        Ok(result.rows_affected())
    }

    async fn user_sessions(&self, user: &UserId, now: UnixTime) -> Result<Vec<Session>> {
        let rows = query(
            "SELECT * FROM sessions WHERE user_id = ? AND refresh_expires_at > ? \
             ORDER BY last_seen_at DESC",
        )
        .bind(user.as_str())
        .bind(now.0)
        .fetch_all(&self.pool)
        .await
        .map_err(db_error)?;
        Ok(rows.iter().map(session_from_row).collect())
    }

    async fn purge_expired(&self, now: UnixTime) -> Result<u64> {
        let sessions = query("DELETE FROM sessions WHERE refresh_expires_at <= ?")
            .bind(now.0)
            .execute(&self.pool)
            .await
            .map_err(db_error)?;
        let handshakes = query("DELETE FROM srp_handshakes WHERE expires_at <= ?")
            .bind(now.0)
            .execute(&self.pool)
            .await
            .map_err(db_error)?;
        Ok(sessions.rows_affected() + handshakes.rows_affected())
    }
}
