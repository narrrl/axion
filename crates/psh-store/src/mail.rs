//! [`MailStore`] over SQL.

use async_trait::async_trait;
use psh_domain::ids::{AddressId, BlockId, MailId, UserId};
use psh_domain::model::mail::{MailMessage, MailUpdate, Mailbox, MailboxCount};
use psh_domain::ports::MailStore;
use psh_domain::time::UnixTime;
use psh_domain::{Error, Result};
use sqlx::Row;
use sqlx::any::AnyRow;

use crate::drive::Tx;
use crate::sql::{query, query_scalar};
use crate::{SqlStore, db_error, flag, flag_of};

const COLUMNS: &str = "id, address_id, mailbox, seen, flagged, received_at, size, blob_id, header";

fn message_from_row(row: &AnyRow) -> Result<MailMessage> {
    Ok(MailMessage {
        id: MailId::new(row.get::<String, _>("id")),
        address_id: AddressId::new(row.get::<String, _>("address_id")),
        mailbox: Mailbox::from_code(row.get("mailbox"))?,
        seen: flag_of(row, "seen"),
        flagged: flag_of(row, "flagged"),
        received_at: UnixTime(row.get("received_at")),
        size: row.get("size"),
        blob_id: BlockId::new(row.get::<String, _>("blob_id")),
        header: row.get("header"),
    })
}

async fn message_tx(tx: &mut Tx, user: &UserId, id: &MailId) -> Result<Option<MailMessage>> {
    query(&format!(
        "SELECT {COLUMNS} FROM mail_messages WHERE user_id = ? AND id = ?"
    ))
    .bind(user.as_str())
    .bind(id.as_str())
    .fetch_optional(&mut **tx)
    .await
    .map_err(db_error)?
    .as_ref()
    .map(message_from_row)
    .transpose()
}

#[async_trait]
impl MailStore for SqlStore {
    async fn insert_mail(&self, user: &UserId, message: &MailMessage) -> Result<()> {
        let mut tx = self.write_account(user.as_str()).await?;
        let row = query("SELECT max_space, used_space FROM users WHERE id = ?")
            .bind(user.as_str())
            .fetch_optional(&mut *tx)
            .await
            .map_err(db_error)?
            .ok_or(Error::NotFound("user"))?;
        let (max, used): (i64, i64) = (row.get("max_space"), row.get("used_space"));
        if used.saturating_add(message.size) > max {
            return Err(Error::QuotaExceeded);
        }
        query(
            "INSERT INTO mail_messages (id, user_id, address_id, mailbox, seen, flagged, \
             received_at, size, blob_id, header) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(message.id.as_str())
        .bind(user.as_str())
        .bind(message.address_id.as_str())
        .bind(i64::from(message.mailbox.code()))
        .bind(flag(message.seen))
        .bind(flag(message.flagged))
        .bind(message.received_at.0)
        .bind(message.size)
        .bind(message.blob_id.as_str())
        .bind(&message.header)
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
        query("UPDATE users SET used_space = used_space + ? WHERE id = ?")
            .bind(message.size)
            .bind(user.as_str())
            .execute(&mut *tx)
            .await
            .map_err(db_error)?;
        tx.commit().await.map_err(db_error)
    }

    async fn mail_messages(
        &self,
        user: &UserId,
        mailbox: Mailbox,
        page: u32,
        page_size: u32,
    ) -> Result<Vec<MailMessage>> {
        let rows = query(&format!(
            "SELECT {COLUMNS} FROM mail_messages WHERE user_id = ? AND mailbox = ? \
             ORDER BY received_at DESC, id DESC LIMIT ? OFFSET ?"
        ))
        .bind(user.as_str())
        .bind(i64::from(mailbox.code()))
        .bind(i64::from(page_size))
        .bind(i64::from(page) * i64::from(page_size))
        .fetch_all(&self.pool)
        .await
        .map_err(db_error)?;
        rows.iter().map(message_from_row).collect()
    }

    async fn mail_message(&self, user: &UserId, id: &MailId) -> Result<Option<MailMessage>> {
        query(&format!(
            "SELECT {COLUMNS} FROM mail_messages WHERE user_id = ? AND id = ?"
        ))
        .bind(user.as_str())
        .bind(id.as_str())
        .fetch_optional(&self.pool)
        .await
        .map_err(db_error)?
        .as_ref()
        .map(message_from_row)
        .transpose()
    }

    async fn update_mail(
        &self,
        user: &UserId,
        id: &MailId,
        update: &MailUpdate,
    ) -> Result<Option<MailMessage>> {
        let mut tx = self.write_account(user.as_str()).await?;
        let Some(mut message) = message_tx(&mut tx, user, id).await? else {
            return Ok(None);
        };
        message.mailbox = update.mailbox.unwrap_or(message.mailbox);
        message.seen = update.seen.unwrap_or(message.seen);
        message.flagged = update.flagged.unwrap_or(message.flagged);
        query(
            "UPDATE mail_messages SET mailbox = ?, seen = ?, flagged = ? \
             WHERE user_id = ? AND id = ?",
        )
        .bind(i64::from(message.mailbox.code()))
        .bind(flag(message.seen))
        .bind(flag(message.flagged))
        .bind(user.as_str())
        .bind(id.as_str())
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
        tx.commit().await.map_err(db_error)?;
        Ok(Some(message))
    }

    async fn delete_mail(&self, user: &UserId, id: &MailId) -> Result<bool> {
        let mut tx = self.write_account(user.as_str()).await?;
        let size: Option<i64> =
            query_scalar("SELECT size FROM mail_messages WHERE user_id = ? AND id = ?")
                .bind(user.as_str())
                .bind(id.as_str())
                .fetch_optional(&mut *tx)
                .await
                .map_err(db_error)?;
        let Some(size) = size else {
            return Ok(false);
        };
        query("DELETE FROM mail_messages WHERE user_id = ? AND id = ?")
            .bind(user.as_str())
            .bind(id.as_str())
            .execute(&mut *tx)
            .await
            .map_err(db_error)?;
        query("UPDATE users SET used_space = used_space - ? WHERE id = ?")
            .bind(size)
            .bind(user.as_str())
            .execute(&mut *tx)
            .await
            .map_err(db_error)?;
        tx.commit().await.map_err(db_error)?;
        Ok(true)
    }

    async fn mail_counts(&self, user: &UserId) -> Result<Vec<MailboxCount>> {
        let rows = query(
            "SELECT mailbox, COUNT(*) AS total, \
             COALESCE(CAST(SUM(1 - seen) AS BIGINT), 0) AS unread \
             FROM mail_messages WHERE user_id = ? GROUP BY mailbox",
        )
        .bind(user.as_str())
        .fetch_all(&self.pool)
        .await
        .map_err(db_error)?;
        let mut counts: Vec<MailboxCount> = Mailbox::ALL
            .iter()
            .map(|&mailbox| MailboxCount {
                mailbox,
                total: 0,
                unread: 0,
            })
            .collect();
        for row in &rows {
            let mailbox = Mailbox::from_code(row.get("mailbox"))?;
            if let Some(count) = counts.iter_mut().find(|c| c.mailbox == mailbox) {
                count.total = row.get("total");
                count.unread = row.get("unread");
            }
        }
        Ok(counts)
    }
}

#[cfg(test)]
mod tests;
