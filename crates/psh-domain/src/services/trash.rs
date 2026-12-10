//! The trash: trashing, restoring and deleting nodes for good.

use std::sync::Arc;

use crate::ids::{LinkId, VolumeId};
use crate::model::Scope;
use crate::model::drive::TrashedLink;
use crate::ports::{DriveStore, SharingStore, TrashStore};
use crate::services::access::VolumeAccess;
use crate::services::auth::AuthContext;
use crate::services::drive::{batch_size, own_volume, writable_volume};
use crate::time::Clock;
use crate::{Error, Result};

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
    sharing: Arc<dyn SharingStore>,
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
        sharing: Arc<dyn SharingStore>,
        trash: Arc<dyn TrashStore>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            drive,
            sharing,
            trash,
            clock,
        }
    }

    /// Delete for good what has been in any trash for longer than
    /// `retention`, up to `limit` items. Returns how many went.
    pub async fn purge_older_than(
        &self,
        retention: std::time::Duration,
        limit: usize,
    ) -> Result<u64> {
        let now = self.clock.now();
        let age = i64::try_from(retention.as_secs()).unwrap_or(i64::MAX);
        let cutoff = crate::time::UnixTime(now.0.saturating_sub(age));
        let mut purged = 0;
        for (volume, link) in self.trash.expired_trash(cutoff, limit).await? {
            match self.trash.delete_trashed(&volume, &link, now).await {
                Ok(()) => purged += 1,
                // Restored or deleted meanwhile.
                Err(Error::NotFound(_) | Error::IncompatibleState(_)) => {}
                Err(error) => return Err(error),
            }
        }
        Ok(purged)
    }

    /// `POST v2/volumes/{id}/trash_multiple`. Editors and admins of a share
    /// may trash what is below its shared node; it goes to the owner's
    /// trash, which only the owner sees, restores and empties.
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

    /// `GET volumes/{id}/trash`. Trashed photos of hidden albums are left
    /// out.
    pub async fn listing(
        &self,
        ctx: &AuthContext,
        volume: &VolumeId,
        page: usize,
        page_size: Option<usize>,
    ) -> Result<Vec<TrashedLink>> {
        self.page(ctx, volume, page, page_size, false).await
    }

    /// `GET axion/v1/volumes/{id}/trash/hidden`: the trashed photos of
    /// hidden albums, which the Proton listing leaves out.
    pub async fn hidden_listing(
        &self,
        ctx: &AuthContext,
        volume: &VolumeId,
        page: usize,
        page_size: Option<usize>,
    ) -> Result<Vec<TrashedLink>> {
        self.page(ctx, volume, page, page_size, true).await
    }

    async fn page(
        &self,
        ctx: &AuthContext,
        volume: &VolumeId,
        page: usize,
        page_size: Option<usize>,
        hidden: bool,
    ) -> Result<Vec<TrashedLink>> {
        ctx.require(Scope::Full)?;
        let volume = own_volume(self.drive.as_ref(), ctx, volume).await?;
        let page_size = page_size
            .unwrap_or(TRASH_PAGE_SIZE)
            .clamp(1, MAX_TRASH_PAGE_SIZE);
        self.trash
            .trashed(&volume.id, page, page_size, hidden)
            .await
    }

    /// `DELETE volumes/{id}/trash`. Done before answering, unlike Proton,
    /// which answers 202 and empties in the background. Trashed photos of
    /// hidden albums stay; delete them by ID.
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
        let access =
            VolumeAccess::resolve_writable(self.drive.as_ref(), self.sharing.as_ref(), ctx, volume)
                .await?;
        if !access.is_owner() && !matches!(action, Action::Trash) {
            return Err(Error::NotFound("volume"));
        }
        let volume = &access.volume.id;
        let now = self.clock.now();
        let mut outcomes = Vec::with_capacity(ids.len());
        for id in ids {
            let outcome = match action {
                Action::Trash => match access.check_change(self.sharing.as_ref(), id).await {
                    Ok(()) => self.trash.trash_link(volume, id, now).await,
                    Err(error) => Err(error),
                },
                Action::Restore => self.trash.restore_link(volume, id, now).await,
                Action::Delete => self.trash.delete_trashed(volume, id, now).await,
            };
            outcomes.push((id.clone(), outcome));
        }
        Ok(outcomes)
    }
}
