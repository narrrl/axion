//! [`TrashStore`] over SQL.
//!
//! Trashing marks one link; its descendants keep their state and simply sit
//! under a trashed folder. Deleting removes the link row and lets foreign
//! keys cascade through the subtree, its revisions and blocks; the
//! `blocks_orphan` trigger queues the payloads.

use async_trait::async_trait;
use psh_domain::ids::{LinkId, SessionUid, ShareId, VolumeId};
use psh_domain::model::drive::{EventType, LinkState, LinkType, TrashedLink};
use psh_domain::ports::TrashStore;
use psh_domain::time::UnixTime;
use psh_domain::{Error, Result};
use sqlx::Row;

use crate::drive::{Tx, ensure_name_free, link_in, placeholders, record_event, target_folder};
use crate::files::add_used_space;
use crate::hidden::hidden_link;
use crate::sql::{query, query_scalar};
use crate::{SqlStore, db_error};

/// Delete `link` and everything under it, giving back the space their
/// sealed revisions took and recording a delete event.
pub(crate) async fn delete_subtree(
    tx: &mut Tx,
    volume: &VolumeId,
    link: &LinkId,
    now: UnixTime,
) -> Result<()> {
    let size: i64 = query_scalar(
        "WITH RECURSIVE sub(id) AS ( \
           SELECT id FROM links WHERE id = ? AND volume_id = ? \
           UNION ALL \
           SELECT links.id FROM links JOIN sub ON links.parent_id = sub.id \
         ) SELECT COALESCE(CAST(SUM(revisions.size) AS BIGINT), 0) FROM revisions \
         JOIN sub ON revisions.link_id = sub.id WHERE revisions.state IN (1, 2)",
    )
    .bind(link.as_str())
    .bind(volume.as_str())
    .fetch_one(&mut **tx)
    .await
    .map_err(db_error)?;
    // The event reads the link, so it goes first.
    record_event(tx, volume, EventType::Delete, link, now).await?;
    query("DELETE FROM links WHERE id = ? AND volume_id = ?")
        .bind(link.as_str())
        .bind(volume.as_str())
        .execute(&mut **tx)
        .await
        .map_err(db_error)?;
    add_used_space(tx, volume, -size).await
}

/// Whether `session` may remove `link` (see
/// [`TrashStore::remove_visitor_links`]).
async fn visitor_may_remove(
    tx: &mut Tx,
    volume: &VolumeId,
    link: &LinkId,
    session: &SessionUid,
    since: UnixTime,
) -> Result<()> {
    let row =
        query("SELECT type, visitor_session, created_at FROM links WHERE id = ? AND volume_id = ?")
            .bind(link.as_str())
            .bind(volume.as_str())
            .fetch_optional(&mut **tx)
            .await
            .map_err(db_error)?
            .ok_or(Error::NotFound("link"))?;
    if row.get::<Option<String>, _>("visitor_session").as_deref() != Some(session.as_str()) {
        return Err(Error::PermissionDenied(
            "only nodes made in this session can be removed".into(),
        ));
    }
    if row.get::<i64, _>("created_at") < since.0 {
        return Err(Error::PermissionDenied(
            "nodes can be removed only within an hour of being made".into(),
        ));
    }
    // 1 folder, 2 file.
    let blocking: i64 = if row.get::<i64, _>("type") == 1 {
        query_scalar("SELECT COUNT(*) FROM links WHERE parent_id = ?")
            .bind(link.as_str())
            .fetch_one(&mut **tx)
            .await
            .map_err(db_error)?
    } else {
        query_scalar(
            "SELECT COUNT(*) FROM revisions WHERE link_id = ? \
             AND (visitor_session IS NULL OR visitor_session != ?)",
        )
        .bind(link.as_str())
        .bind(session.as_str())
        .fetch_one(&mut **tx)
        .await
        .map_err(db_error)?
    };
    if blocking > 0 {
        return Err(Error::IncompatibleState(
            "only an empty folder, or a file with only this session's revisions, can be removed"
                .into(),
        ));
    }
    Ok(())
}

async fn trashed_link(tx: &mut Tx, volume: &VolumeId, id: &LinkId) -> Result<()> {
    let link = link_in(tx, volume, id)
        .await?
        .ok_or(Error::NotFound("link"))?;
    if link.state != LinkState::Trashed {
        return Err(Error::IncompatibleState(
            "the node is not in the trash".into(),
        ));
    }
    Ok(())
}

#[async_trait]
impl TrashStore for SqlStore {
    async fn remove_visitor_links(
        &self,
        volume: &VolumeId,
        links: &[LinkId],
        session: &SessionUid,
        since: UnixTime,
        now: UnixTime,
    ) -> Result<Vec<(LinkId, Result<()>)>> {
        let mut tx = self.write_volumes(&[volume]).await?;
        let mut outcomes = Vec::with_capacity(links.len());
        for link in links {
            let outcome = match visitor_may_remove(&mut tx, volume, link, session, since).await {
                Ok(()) => delete_subtree(&mut tx, volume, link, now).await,
                Err(error) => Err(error),
            };
            if let Err(Error::Internal(_)) = &outcome {
                return outcome.map(|()| Vec::new());
            }
            outcomes.push((link.clone(), outcome));
        }
        tx.commit().await.map_err(db_error)?;
        Ok(outcomes)
    }

    async fn trash_link(&self, volume: &VolumeId, id: &LinkId, now: UnixTime) -> Result<()> {
        let mut tx = self.write_volumes(&[volume]).await?;
        let link = link_in(&mut tx, volume, id)
            .await?
            .ok_or(Error::NotFound("link"))?;
        if link.parent_id.is_none() {
            return Err(Error::IncompatibleState(
                "the root folder of a share cannot be trashed".into(),
            ));
        }
        if link.state != LinkState::Active {
            return Err(Error::IncompatibleState(
                "only an active node can be trashed".into(),
            ));
        }
        query("UPDATE links SET state = 2, trashed_at = ? WHERE id = ?")
            .bind(now.0)
            .bind(id.as_str())
            .execute(&mut *tx)
            .await
            .map_err(db_error)?;
        record_event(&mut tx, volume, EventType::Update, id, now).await?;
        tx.commit().await.map_err(db_error)
    }

    async fn restore_link(&self, volume: &VolumeId, id: &LinkId, now: UnixTime) -> Result<()> {
        let mut tx = self.write_volumes(&[volume]).await?;
        let link = link_in(&mut tx, volume, id)
            .await?
            .ok_or(Error::NotFound("link"))?;
        if link.state != LinkState::Trashed {
            return Err(Error::IncompatibleState(
                "the node is not in the trash".into(),
            ));
        }
        let parent = link
            .parent_id
            .as_ref()
            .ok_or_else(|| Error::internal("a trashed link has no parent"))?;
        // A photo that lives in an album goes back into it.
        let in_album = link_in(&mut tx, volume, parent)
            .await?
            .is_some_and(|p| p.kind == LinkType::Album && p.state == LinkState::Active);
        if !in_album {
            target_folder(&mut tx, volume, parent).await?;
        }
        let name_hash = link
            .name_hash
            .as_deref()
            .ok_or_else(|| Error::internal("a trashed link has no name hash"))?;
        ensure_name_free(&mut tx, parent, name_hash, Some(id)).await?;
        query("UPDATE links SET state = 1, trashed_at = NULL WHERE id = ?")
            .bind(id.as_str())
            .execute(&mut *tx)
            .await
            .map_err(db_error)?;
        record_event(&mut tx, volume, EventType::Update, id, now).await?;
        tx.commit().await.map_err(db_error)
    }

    async fn delete_trashed(&self, volume: &VolumeId, id: &LinkId, now: UnixTime) -> Result<()> {
        let mut tx = self.write_volumes(&[volume]).await?;
        trashed_link(&mut tx, volume, id).await?;
        delete_subtree(&mut tx, volume, id, now).await?;
        tx.commit().await.map_err(db_error)
    }

    async fn expired_trash(
        &self,
        before: UnixTime,
        limit: usize,
    ) -> Result<Vec<(VolumeId, LinkId)>> {
        let rows = query(
            "SELECT volume_id, id FROM links WHERE state = 2 AND trashed_at < ? \
             ORDER BY trashed_at LIMIT ?",
        )
        .bind(before.0)
        .bind(i64::try_from(limit).unwrap_or(i64::MAX))
        .fetch_all(&self.pool)
        .await
        .map_err(db_error)?;
        Ok(rows
            .iter()
            .map(|row| {
                (
                    VolumeId::new(row.get::<String, _>("volume_id")),
                    LinkId::new(row.get::<String, _>("id")),
                )
            })
            .collect())
    }

    async fn trashed(
        &self,
        volume: &VolumeId,
        page: usize,
        page_size: usize,
        hidden: bool,
    ) -> Result<Vec<TrashedLink>> {
        let rows = query(&format!(
            "SELECT id, parent_id FROM links WHERE volume_id = ? AND state = 2 \
             AND {}({}) ORDER BY trashed_at DESC, seq DESC LIMIT ? OFFSET ?",
            if hidden { "" } else { "NOT " },
            hidden_link("links")
        ))
        .bind(volume.as_str())
        .bind(i64::try_from(page_size).unwrap_or(i64::MAX))
        .bind(i64::try_from(page.saturating_mul(page_size)).unwrap_or(i64::MAX))
        .fetch_all(&self.pool)
        .await
        .map_err(db_error)?;
        if rows.is_empty() {
            return Ok(Vec::new());
        }

        // The share of each: walk up from every trashed link to its root.
        let sql = format!(
            "WITH RECURSIVE up(start, id, parent_id) AS ( \
               SELECT id, id, parent_id FROM links WHERE id IN ({}) \
               UNION ALL \
               SELECT up.start, links.id, links.parent_id FROM links \
               JOIN up ON links.id = up.parent_id \
             ) SELECT up.start, shares.id AS share_id FROM up \
             JOIN shares ON shares.root_link_id = up.id \
             WHERE up.parent_id IS NULL AND shares.volume_id = ?",
            placeholders(rows.len())
        );
        let mut query = query(&sql);
        for row in &rows {
            query = query.bind(row.get::<String, _>("id"));
        }
        let shares = query
            .bind(volume.as_str())
            .fetch_all(&self.pool)
            .await
            .map_err(db_error)?;

        rows.iter()
            .map(|row| {
                let id: String = row.get("id");
                let share = shares
                    .iter()
                    .find(|s| s.get::<String, _>("start") == id)
                    .ok_or_else(|| Error::internal("a trashed link is under no share"))?;
                Ok(TrashedLink {
                    share_id: ShareId::new(share.get::<String, _>("share_id")),
                    parent_id: row.get::<Option<String>, _>("parent_id").map(LinkId::new),
                    link_id: LinkId::new(id),
                })
            })
            .collect()
    }

    async fn empty_trash(&self, volume: &VolumeId, now: UnixTime) -> Result<usize> {
        let mut tx = self.write_volumes(&[volume]).await?;
        let ids: Vec<String> =
            // Hidden ones stay: emptying the trash must not reveal or touch
            // what the caller's listing does not show.
            query_scalar(&format!(
                "SELECT id FROM links WHERE volume_id = ? AND state = 2 AND NOT ({}) ORDER BY seq",
                hidden_link("links")
            ))
                .bind(volume.as_str())
                .fetch_all(&mut *tx)
                .await
                .map_err(db_error)?;
        let count = ids.len();
        for id in ids {
            let id = LinkId::new(id);
            // A trashed link inside a trashed folder may be gone already.
            if link_in(&mut tx, volume, &id).await?.is_some() {
                delete_subtree(&mut tx, volume, &id, now).await?;
            }
        }
        tx.commit().await.map_err(db_error)?;
        Ok(count)
    }
}

#[cfg(test)]
mod tests;
