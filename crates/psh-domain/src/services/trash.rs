//! The trash: trashing, restoring and deleting nodes for good.

use std::sync::Arc;

use crate::Result;
use crate::ids::{LinkId, VolumeId};
use crate::model::Scope;
use crate::model::drive::TrashedLink;
use crate::ports::{DriveStore, TrashStore};
use crate::services::auth::AuthContext;
use crate::services::drive::{batch_size, own_volume, writable_volume};
use crate::time::Clock;

/// Trashed links per page when the client does not say (SDK
/// `TRASH_PAGE_SIZE`).
pub const TRASH_PAGE_SIZE: usize = 500;
/// Most trashed links one listing page may hold.
pub const MAX_TRASH_PAGE_SIZE: usize = 1000;

/// Per-link outcomes of a batch, in request order.
pub type Outcomes = Vec<(LinkId, Result<()>)>;

#[derive(Debug, Clone)]
pub struct TrashService {
    drive: Arc<dyn DriveStore>,
    trash: Arc<dyn TrashStore>,
    clock: Arc<dyn Clock>,
}

#[derive(Debug, Clone, Copy)]
enum Action {
    Trash,
    Restore,
    Delete,
}

impl TrashService {
    pub fn new(
        drive: Arc<dyn DriveStore>,
        trash: Arc<dyn TrashStore>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            drive,
            trash,
            clock,
        }
    }

    /// `POST v2/volumes/{id}/trash_multiple`
    pub async fn trash(
        &self,
        ctx: &AuthContext,
        volume: &VolumeId,
        ids: &[LinkId],
    ) -> Result<Outcomes> {
        self.each(ctx, volume, ids, Action::Trash).await
    }

    /// `PUT v2/volumes/{id}/trash/restore_multiple`
    pub async fn restore(
        &self,
        ctx: &AuthContext,
        volume: &VolumeId,
        ids: &[LinkId],
    ) -> Result<Outcomes> {
        self.each(ctx, volume, ids, Action::Restore).await
    }

    /// `POST v2/volumes/{id}/trash/delete_multiple`: delete trashed nodes
    /// for good.
    pub async fn delete(
        &self,
        ctx: &AuthContext,
        volume: &VolumeId,
        ids: &[LinkId],
    ) -> Result<Outcomes> {
        self.each(ctx, volume, ids, Action::Delete).await
    }

    /// `GET volumes/{id}/trash`
    pub async fn listing(
        &self,
        ctx: &AuthContext,
        volume: &VolumeId,
        page: usize,
        page_size: Option<usize>,
    ) -> Result<Vec<TrashedLink>> {
        ctx.require(Scope::Full)?;
        let volume = own_volume(self.drive.as_ref(), ctx, volume).await?;
        let page_size = page_size
            .unwrap_or(TRASH_PAGE_SIZE)
            .clamp(1, MAX_TRASH_PAGE_SIZE);
        self.trash.trashed(&volume.id, page, page_size).await
    }

    /// `DELETE volumes/{id}/trash`. Done before answering, unlike Proton,
    /// which answers 202 and empties in the background.
    pub async fn empty(&self, ctx: &AuthContext, volume: &VolumeId) -> Result<usize> {
        ctx.require(Scope::Full)?;
        let volume = writable_volume(self.drive.as_ref(), ctx, volume).await?;
        self.trash.empty_trash(&volume.id, self.clock.now()).await
    }

    /// Each link succeeds or fails on its own.
    async fn each(
        &self,
        ctx: &AuthContext,
        volume: &VolumeId,
        ids: &[LinkId],
        action: Action,
    ) -> Result<Outcomes> {
        ctx.require(Scope::Full)?;
        batch_size(ids.len())?;
        let volume = writable_volume(self.drive.as_ref(), ctx, volume).await?;
        let now = self.clock.now();
        let mut outcomes = Vec::with_capacity(ids.len());
        for id in ids {
            let outcome = match action {
                Action::Trash => self.trash.trash_link(&volume.id, id, now).await,
                Action::Restore => self.trash.restore_link(&volume.id, id, now).await,
                Action::Delete => self.trash.delete_trashed(&volume.id, id, now).await,
            };
            outcomes.push((id.clone(), outcome));
        }
        Ok(outcomes)
    }
}
