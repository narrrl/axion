//! [`DeviceStore`] over SQLite.

use async_trait::async_trait;
use psh_domain::ids::{DeviceId, LinkId, ShareId, UserId, VolumeId};
use psh_domain::model::drive::{Device, DeviceUpdate, EventType, NewDevice};
use psh_domain::ports::DeviceStore;
use psh_domain::time::UnixTime;
use psh_domain::{Error, Result};
use sqlx::Row;
use sqlx::sqlite::SqliteRow;

use crate::drive::{corrupt, insert_link, insert_share, record_event};
use crate::trash::delete_subtree;
use crate::{SqliteStore, db_error};

const DEVICE_COLUMNS: &str = "devices.id, devices.volume_id, devices.share_id, \
     shares.root_link_id, devices.type, devices.sync_state, devices.created_at, \
     devices.last_sync_time";

fn device_from_row(row: &SqliteRow) -> Result<Device> {
    let kind: i64 = row.get("type");
    Ok(Device {
        id: DeviceId::new(row.get::<String, _>("id")),
        volume_id: VolumeId::new(row.get::<String, _>("volume_id")),
        share_id: ShareId::new(row.get::<String, _>("share_id")),
        root_link_id: LinkId::new(row.get::<String, _>("root_link_id")),
        kind: u8::try_from(kind).map_err(|_| corrupt("device type", kind))?,
        sync_state: row.get("sync_state"),
        created_at: UnixTime(row.get("created_at")),
        last_sync_time: row.get::<Option<i64>, _>("last_sync_time").map(UnixTime),
    })
}

#[async_trait]
impl DeviceStore for SqliteStore {
    async fn create_device(&self, new: &NewDevice) -> Result<()> {
        let mut tx = self.write().await?;
        insert_share(&mut tx, &new.share).await?;
        insert_link(&mut tx, &new.root).await?;
        let device = &new.device;
        sqlx::query(
            "INSERT INTO devices \
             (id, volume_id, share_id, type, sync_state, created_at, last_sync_time) \
             VALUES (?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(device.id.as_str())
        .bind(device.volume_id.as_str())
        .bind(device.share_id.as_str())
        .bind(i64::from(device.kind))
        .bind(device.sync_state)
        .bind(device.created_at.0)
        .bind(device.last_sync_time.map(|t| t.0))
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
        record_event(
            &mut tx,
            &device.volume_id,
            EventType::Create,
            &new.root.id,
            device.created_at,
        )
        .await?;
        tx.commit().await.map_err(db_error)
    }

    async fn devices(&self, user: &UserId) -> Result<Vec<Device>> {
        sqlx::query(&format!(
            "SELECT {DEVICE_COLUMNS} FROM devices \
             JOIN shares ON shares.id = devices.share_id \
             JOIN volumes ON volumes.id = devices.volume_id \
             WHERE volumes.user_id = ? ORDER BY devices.created_at, devices.rowid"
        ))
        .bind(user.as_str())
        .fetch_all(&self.pool)
        .await
        .map_err(db_error)?
        .iter()
        .map(device_from_row)
        .collect()
    }

    async fn device(&self, id: &DeviceId) -> Result<Option<Device>> {
        sqlx::query(&format!(
            "SELECT {DEVICE_COLUMNS} FROM devices \
             JOIN shares ON shares.id = devices.share_id WHERE devices.id = ?"
        ))
        .bind(id.as_str())
        .fetch_optional(&self.pool)
        .await
        .map_err(db_error)?
        .as_ref()
        .map(device_from_row)
        .transpose()
    }

    async fn update_device(&self, id: &DeviceId, update: &DeviceUpdate) -> Result<()> {
        let done = sqlx::query(
            "UPDATE devices SET sync_state = COALESCE(?, sync_state), \
             last_sync_time = COALESCE(?, last_sync_time) WHERE id = ?",
        )
        .bind(update.sync_state)
        .bind(update.last_sync_time.map(|t| t.0))
        .bind(id.as_str())
        .execute(&self.pool)
        .await
        .map_err(db_error)?;
        if done.rows_affected() == 0 {
            return Err(Error::NotFound("device"));
        }
        Ok(())
    }

    async fn delete_device(&self, id: &DeviceId, now: UnixTime) -> Result<()> {
        let mut tx = self.write().await?;
        let Some(row) = sqlx::query(
            "SELECT devices.volume_id, devices.share_id, shares.root_link_id FROM devices \
             JOIN shares ON shares.id = devices.share_id WHERE devices.id = ?",
        )
        .bind(id.as_str())
        .fetch_optional(&mut *tx)
        .await
        .map_err(db_error)?
        else {
            return Err(Error::NotFound("device"));
        };
        let volume = VolumeId::new(row.get::<String, _>("volume_id"));
        let root = LinkId::new(row.get::<String, _>("root_link_id"));
        delete_subtree(&mut tx, &volume, &root, now).await?;
        // The device row goes with its share.
        sqlx::query("DELETE FROM shares WHERE id = ?")
            .bind(row.get::<String, _>("share_id"))
            .execute(&mut *tx)
            .await
            .map_err(db_error)?;
        tx.commit().await.map_err(db_error)
    }
}
