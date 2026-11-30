//! [`PublicLinkStore`] over SQLite.

use async_trait::async_trait;
use psh_domain::ids::{
    AddressId, AddressKeyId, HandshakeId, LinkId, SessionUid, ShareId, ShareUrlId, UserId, VolumeId,
};
use psh_domain::model::drive::EventType;
use psh_domain::model::public_links::{
    Bookmark, PublicHandshake, PublicSession, ShareUrl, ShareUrlSettings,
};
use psh_domain::model::sharing::Role;
use psh_domain::ports::PublicLinkStore;
use psh_domain::secret::TokenHash;
use psh_domain::time::UnixTime;
use psh_domain::{Error, Result};
use sqlx::Row;
use sqlx::sqlite::SqliteRow;

use crate::drive::{corrupt, record_event};
use crate::{SqliteStore, db_error};

const URL_COLUMNS: &str = "share_urls.id, share_urls.token, share_urls.share_id, \
     shares.volume_id, shares.root_link_id, share_urls.creator_email, share_urls.permissions, \
     share_urls.flags, share_urls.share_password_salt, share_urls.share_passphrase_key_packet, \
     share_urls.password, share_urls.srp_salt, share_urls.srp_verifier, share_urls.srp_modulus_id, \
     share_urls.expires_at, \
     share_urls.max_accesses, share_urls.num_accesses, share_urls.created_at";

fn url_from_row(row: &SqliteRow) -> Result<ShareUrl> {
    let permissions: i64 = row.get("permissions");
    Ok(ShareUrl {
        id: ShareUrlId::new(row.get::<String, _>("id")),
        token: row.get("token"),
        share_id: ShareId::new(row.get::<String, _>("share_id")),
        volume_id: VolumeId::new(row.get::<String, _>("volume_id")),
        root_link_id: LinkId::new(row.get::<String, _>("root_link_id")),
        creator_email: row.get("creator_email"),
        settings: ShareUrlSettings {
            role: Role::from_permissions(permissions)
                .ok_or_else(|| corrupt("public link permissions", permissions))?,
            flags: row.get("flags"),
            share_password_salt: row.get("share_password_salt"),
            share_passphrase_key_packet: row.get("share_passphrase_key_packet"),
            password: row.get("password"),
            srp_salt: row.get("srp_salt"),
            srp_verifier: row.get("srp_verifier"),
            srp_modulus_id: row.get("srp_modulus_id"),
            expires_at: row.get::<Option<i64>, _>("expires_at").map(UnixTime),
            max_accesses: row.get("max_accesses"),
        },
        num_accesses: row.get("num_accesses"),
        created_at: UnixTime(row.get("created_at")),
    })
}

impl SqliteStore {
    async fn url_where(&self, condition: &str, value: &str) -> Result<Option<ShareUrl>> {
        let sql = format!(
            "SELECT {URL_COLUMNS} FROM share_urls JOIN shares ON shares.id = share_urls.share_id \
             WHERE {condition}"
        );
        sqlx::query(&sql)
            .bind(value)
            .fetch_optional(&self.pool)
            .await
            .map_err(db_error)?
            .as_ref()
            .map(url_from_row)
            .transpose()
    }
}

#[async_trait]
impl PublicLinkStore for SqliteStore {
    async fn create_share_url(&self, url: &ShareUrl) -> Result<()> {
        let mut tx = self.pool.begin().await.map_err(db_error)?;
        let existing: Option<String> =
            sqlx::query_scalar("SELECT id FROM share_urls WHERE share_id = ?")
                .bind(url.share_id.as_str())
                .fetch_optional(&mut *tx)
                .await
                .map_err(db_error)?;
        if existing.is_some() {
            return Err(Error::AlreadyExists("a public link on this share".into()));
        }
        let s = &url.settings;
        sqlx::query(
            "INSERT INTO share_urls (id, token, share_id, creator_email, permissions, flags, \
             share_password_salt, share_passphrase_key_packet, password, srp_salt, srp_verifier, \
             srp_modulus_id, expires_at, max_accesses, created_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(url.id.as_str())
        .bind(&url.token)
        .bind(url.share_id.as_str())
        .bind(&url.creator_email)
        .bind(i64::from(s.role.permissions()))
        .bind(s.flags)
        .bind(&s.share_password_salt)
        .bind(&s.share_passphrase_key_packet)
        .bind(&s.password)
        .bind(&s.srp_salt)
        .bind(&s.srp_verifier)
        .bind(&s.srp_modulus_id)
        .bind(s.expires_at.map(|t| t.0))
        .bind(s.max_accesses)
        .bind(url.created_at.0)
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
        record_event(
            &mut tx,
            &url.volume_id,
            EventType::UpdateMetadata,
            &url.root_link_id,
            url.created_at,
        )
        .await?;
        tx.commit().await.map_err(db_error)
    }

    async fn share_urls(&self, share: &ShareId) -> Result<Vec<ShareUrl>> {
        let sql = format!(
            "SELECT {URL_COLUMNS} FROM share_urls JOIN shares ON shares.id = share_urls.share_id \
             WHERE share_urls.share_id = ? ORDER BY share_urls.seq"
        );
        sqlx::query(&sql)
            .bind(share.as_str())
            .fetch_all(&self.pool)
            .await
            .map_err(db_error)?
            .iter()
            .map(url_from_row)
            .collect()
    }

    async fn share_url(&self, id: &ShareUrlId) -> Result<Option<ShareUrl>> {
        self.url_where("share_urls.id = ?", id.as_str()).await
    }

    async fn share_url_by_token(&self, token: &str) -> Result<Option<ShareUrl>> {
        self.url_where("share_urls.token = ?", token).await
    }

    async fn update_share_url(
        &self,
        share: &ShareId,
        id: &ShareUrlId,
        settings: &ShareUrlSettings,
    ) -> Result<()> {
        let mut tx = self.pool.begin().await.map_err(db_error)?;
        let updated = sqlx::query(
            "UPDATE share_urls SET permissions = ?, flags = ?, share_password_salt = ?, \
             share_passphrase_key_packet = ?, password = ?, srp_salt = ?, srp_verifier = ?, \
             srp_modulus_id = ?, expires_at = ?, max_accesses = ? WHERE id = ? AND share_id = ?",
        )
        .bind(i64::from(settings.role.permissions()))
        .bind(settings.flags)
        .bind(&settings.share_password_salt)
        .bind(&settings.share_passphrase_key_packet)
        .bind(&settings.password)
        .bind(&settings.srp_salt)
        .bind(&settings.srp_verifier)
        .bind(&settings.srp_modulus_id)
        .bind(settings.expires_at.map(|t| t.0))
        .bind(settings.max_accesses)
        .bind(id.as_str())
        .bind(share.as_str())
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
        if updated.rows_affected() == 0 {
            return Err(Error::NotFound("public link"));
        }
        for table in ["public_sessions", "public_handshakes"] {
            sqlx::query(&format!("DELETE FROM {table} WHERE url_id = ?"))
                .bind(id.as_str())
                .execute(&mut *tx)
                .await
                .map_err(db_error)?;
        }
        tx.commit().await.map_err(db_error)
    }

    async fn delete_share_url(
        &self,
        share: &ShareId,
        id: &ShareUrlId,
        now: UnixTime,
    ) -> Result<()> {
        let mut tx = self.pool.begin().await.map_err(db_error)?;
        let row = sqlx::query(
            "SELECT shares.volume_id, shares.root_link_id FROM share_urls \
             JOIN shares ON shares.id = share_urls.share_id \
             WHERE share_urls.id = ? AND share_urls.share_id = ?",
        )
        .bind(id.as_str())
        .bind(share.as_str())
        .fetch_optional(&mut *tx)
        .await
        .map_err(db_error)?
        .ok_or(Error::NotFound("public link"))?;
        sqlx::query("DELETE FROM share_urls WHERE id = ?")
            .bind(id.as_str())
            .execute(&mut *tx)
            .await
            .map_err(db_error)?;
        record_event(
            &mut tx,
            &VolumeId::new(row.get::<String, _>("volume_id")),
            EventType::UpdateMetadata,
            &LinkId::new(row.get::<String, _>("root_link_id")),
            now,
        )
        .await?;
        tx.commit().await.map_err(db_error)
    }

    async fn put_public_handshake(&self, handshake: &PublicHandshake) -> Result<()> {
        sqlx::query(
            "INSERT INTO public_handshakes (id, url_id, secret, server_ephemeral, expires_at) \
             VALUES (?, ?, ?, ?, ?)",
        )
        .bind(handshake.id.as_str())
        .bind(handshake.url_id.as_str())
        .bind(&handshake.secret)
        .bind(&handshake.server_ephemeral)
        .bind(handshake.expires_at.0)
        .execute(&self.pool)
        .await
        .map_err(db_error)?;
        Ok(())
    }

    async fn take_public_handshake(&self, id: &HandshakeId) -> Result<Option<PublicHandshake>> {
        let row = sqlx::query(
            "DELETE FROM public_handshakes WHERE id = ? \
             RETURNING id, url_id, secret, server_ephemeral, expires_at",
        )
        .bind(id.as_str())
        .fetch_optional(&self.pool)
        .await
        .map_err(db_error)?;
        Ok(row.map(|row| PublicHandshake {
            id: HandshakeId::new(row.get::<String, _>("id")),
            url_id: ShareUrlId::new(row.get::<String, _>("url_id")),
            secret: row.get("secret"),
            server_ephemeral: row.get("server_ephemeral"),
            expires_at: UnixTime(row.get("expires_at")),
        }))
    }

    async fn insert_public_session(&self, session: &PublicSession) -> Result<()> {
        let mut tx = self.pool.begin().await.map_err(db_error)?;
        let counted =
            sqlx::query("UPDATE share_urls SET num_accesses = num_accesses + 1 WHERE id = ?")
                .bind(session.url_id.as_str())
                .execute(&mut *tx)
                .await
                .map_err(db_error)?;
        if counted.rows_affected() == 0 {
            return Err(Error::NotFound("public link"));
        }
        sqlx::query(
            "INSERT INTO public_sessions (uid, url_id, access_hash, expires_at, created_at) \
             VALUES (?, ?, ?, ?, ?)",
        )
        .bind(session.uid.as_str())
        .bind(session.url_id.as_str())
        .bind(session.access_hash.0.as_slice())
        .bind(session.expires_at.0)
        .bind(session.created_at.0)
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
        tx.commit().await.map_err(db_error)
    }

    async fn public_session(&self, uid: &SessionUid) -> Result<Option<PublicSession>> {
        let row = sqlx::query(
            "SELECT uid, url_id, access_hash, expires_at, created_at FROM public_sessions \
             WHERE uid = ?",
        )
        .bind(uid.as_str())
        .fetch_optional(&self.pool)
        .await
        .map_err(db_error)?;
        Ok(row.map(|row| {
            let hash: Vec<u8> = row.get("access_hash");
            PublicSession {
                uid: SessionUid::new(row.get::<String, _>("uid")),
                url_id: ShareUrlId::new(row.get::<String, _>("url_id")),
                access_hash: TokenHash(hash.try_into().unwrap_or([0; 32])),
                expires_at: UnixTime(row.get("expires_at")),
                created_at: UnixTime(row.get("created_at")),
            }
        }))
    }

    async fn purge_public(&self, now: UnixTime) -> Result<u64> {
        let mut purged = 0;
        for table in ["public_sessions", "public_handshakes"] {
            purged += sqlx::query(&format!("DELETE FROM {table} WHERE expires_at <= ?"))
                .bind(now.0)
                .execute(&self.pool)
                .await
                .map_err(db_error)?
                .rows_affected();
        }
        Ok(purged)
    }

    async fn put_bookmark(&self, bookmark: &Bookmark) -> Result<()> {
        sqlx::query(
            "INSERT INTO bookmarks (user_id, url_id, encrypted_url_password, address_id, \
             address_key_id, created_at) VALUES (?, ?, ?, ?, ?, ?) \
             ON CONFLICT (user_id, url_id) DO UPDATE SET \
             encrypted_url_password = excluded.encrypted_url_password, \
             address_id = excluded.address_id, address_key_id = excluded.address_key_id",
        )
        .bind(bookmark.user_id.as_str())
        .bind(bookmark.url_id.as_str())
        .bind(&bookmark.encrypted_url_password)
        .bind(bookmark.address_id.as_str())
        .bind(bookmark.address_key_id.as_str())
        .bind(bookmark.created_at.0)
        .execute(&self.pool)
        .await
        .map_err(db_error)?;
        Ok(())
    }

    async fn bookmarks(&self, user: &UserId) -> Result<Vec<(Bookmark, ShareUrl)>> {
        let sql = format!(
            "SELECT {URL_COLUMNS}, bookmarks.user_id, bookmarks.encrypted_url_password, \
             bookmarks.address_id, bookmarks.address_key_id, \
             bookmarks.created_at AS bookmarked_at \
             FROM bookmarks JOIN share_urls ON share_urls.id = bookmarks.url_id \
             JOIN shares ON shares.id = share_urls.share_id \
             WHERE bookmarks.user_id = ? ORDER BY bookmarks.seq"
        );
        sqlx::query(&sql)
            .bind(user.as_str())
            .fetch_all(&self.pool)
            .await
            .map_err(db_error)?
            .iter()
            .map(|row| {
                let url = url_from_row(row)?;
                let bookmark = Bookmark {
                    user_id: UserId::new(row.get::<String, _>("user_id")),
                    url_id: url.id.clone(),
                    encrypted_url_password: row.get("encrypted_url_password"),
                    address_id: AddressId::new(row.get::<String, _>("address_id")),
                    address_key_id: AddressKeyId::new(row.get::<String, _>("address_key_id")),
                    created_at: UnixTime(row.get("bookmarked_at")),
                };
                Ok((bookmark, url))
            })
            .collect()
    }

    async fn delete_bookmark(&self, user: &UserId, url: &ShareUrlId) -> Result<()> {
        let deleted = sqlx::query("DELETE FROM bookmarks WHERE user_id = ? AND url_id = ?")
            .bind(user.as_str())
            .bind(url.as_str())
            .execute(&self.pool)
            .await
            .map_err(db_error)?;
        if deleted.rows_affected() == 0 {
            return Err(Error::NotFound("bookmark"));
        }
        Ok(())
    }
}
