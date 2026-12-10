//! The drive tree: volumes, shares, folders and the volume event stream.
//!
//! Every operation is scoped to the signed-in user. A volume, share or link
//! of another user is reported as missing, never as forbidden, so IDs cannot
//! be probed.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use crate::ids::{AddressId, AddressKeyId, EventId, LinkId, ShareId, UserId, VolumeId};
use crate::model::drive::{
    Event, EventPage, EventType, FolderProperties, HashAvailability, Link, LinkState, LinkType,
    Move, NewFolder, NewVolume, Rename, Share, ShareType, Volume, VolumeState, VolumeType,
};
use crate::model::sharing::{Member, OwnShare};
use crate::model::{Address, Scope};
use crate::ports::{AccountStore, DriveStore, SharingStore};
use crate::services::access::{VolumeAccess, share_for_member};
use crate::services::auth::AuthContext;
use crate::time::{Clock, UnixTime};
use crate::{Error, Result};

/// Most links one request may name (Proton's batch limit).
pub const MAX_LINKS_PER_REQUEST: usize = 150;
/// Children per page of a folder listing.
pub const CHILDREN_PAGE_SIZE: usize = 150;
/// Events per page of the event stream.
pub const EVENTS_PAGE_SIZE: usize = 150;
/// Events deleted per [`DriveService::prune_events`] call.
const PRUNE_BATCH: usize = 5_000;

/// Upper bound for one armored field (keys, names, signatures). Generous:
/// real values are a few KiB at most.
const MAX_ARMORED_LEN: usize = 64 * 1024;
const MAX_EMAIL_LEN: usize = 254;

#[derive(Debug, Clone)]
pub struct DriveService {
    accounts: Arc<dyn AccountStore>,
    drive: Arc<dyn DriveStore>,
    sharing: Arc<dyn SharingStore>,
    clock: Arc<dyn Clock>,
}

/// `POST volumes`: the root share and root folder, all made by the client.
#[derive(Debug, Clone)]
pub struct VolumeRequest {
    pub address_id: AddressId,
    pub address_key_id: Option<AddressKeyId>,
    pub share_key: String,
    pub share_passphrase: String,
    pub share_passphrase_signature: String,
    pub folder_name: String,
    pub folder_key: String,
    pub folder_passphrase: String,
    pub folder_passphrase_signature: String,
    pub folder_hash_key: String,
}

/// A volume's root share with the volume and the share's root link.
#[derive(Debug, Clone)]
pub struct ShareView {
    pub volume: Volume,
    pub share: Share,
    pub root: Link,
    /// For a standard share: whether its editors may share it on.
    pub editors_can_share: bool,
}

/// Links read from one volume, with the address that owns them.
#[derive(Debug, Clone)]
pub struct LinkListing {
    pub owner_email: String,
    pub links: Vec<Link>,
    /// The standard share on each shared node among the links.
    pub shares: HashMap<LinkId, OwnShare>,
    /// The caller's membership behind each shared node they reach as a
    /// member.
    pub memberships: HashMap<LinkId, Member>,
}

/// One page of a folder listing.
#[derive(Debug, Clone)]
pub struct ChildrenPage {
    pub link_ids: Vec<LinkId>,
    /// Pass back as the anchor to get the next page.
    pub anchor: Option<LinkId>,
    pub more: bool,
}

impl DriveService {
    /// The sharing store, for callers that check access themselves.
    pub(crate) fn sharing(&self) -> &dyn SharingStore {
        self.sharing.as_ref()
    }

    pub fn new(
        accounts: Arc<dyn AccountStore>,
        drive: Arc<dyn DriveStore>,
        sharing: Arc<dyn SharingStore>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            accounts,
            drive,
            sharing,
            clock,
        }
    }

    /// `POST volumes`: My Files.
    pub async fn create_volume(&self, ctx: &AuthContext, request: VolumeRequest) -> Result<Volume> {
        self.create_volume_of(ctx, VolumeType::Regular, request)
            .await
    }

    /// `POST photos/volumes`: the photos volume.
    pub async fn create_photos_volume(
        &self,
        ctx: &AuthContext,
        request: VolumeRequest,
    ) -> Result<Volume> {
        self.create_volume_of(ctx, VolumeType::Photos, request)
            .await
    }

    async fn create_volume_of(
        &self,
        ctx: &AuthContext,
        kind: VolumeType,
        request: VolumeRequest,
    ) -> Result<Volume> {
        ctx.require(Scope::Full)?;
        create_volume(
            self.accounts.as_ref(),
            self.drive.as_ref(),
            ctx.user_id(),
            kind,
            request,
            self.clock.now(),
        )
        .await
    }

    /// `GET volumes`
    pub async fn volumes(&self, ctx: &AuthContext) -> Result<Vec<Volume>> {
        ctx.require(Scope::Full)?;
        self.drive.volumes(ctx.user_id()).await
    }

    /// `GET volumes/{id}`
    pub async fn volume(&self, ctx: &AuthContext, id: &VolumeId) -> Result<Volume> {
        ctx.require(Scope::Full)?;
        self.own_volume(ctx, id).await
    }

    /// `GET v2/shares/my-files`: the active regular volume's root share.
    /// `NotFound` for a new account, which tells clients to create one.
    pub async fn my_files(&self, ctx: &AuthContext) -> Result<ShareView> {
        ctx.require(Scope::Full)?;
        let volume = regular_volume(self.drive.as_ref(), ctx).await?;
        self.view(volume).await
    }

    /// `POST recently-accessed-items` and `POST photos/recently-accessed-items`.
    ///
    /// Proton feeds its "recent" views from these reports. Nothing here
    /// lists recent items yet, so a well-formed report is checked and
    /// dropped.
    pub async fn report_recently_accessed(&self, ctx: &AuthContext, items: usize) -> Result<()> {
        ctx.require(Scope::Full)?;
        if items > RECENTLY_ACCESSED_BATCH {
            return Err(Error::invalid(format!(
                "at most {RECENTLY_ACCESSED_BATCH} items per request"
            )));
        }
        Ok(())
    }

    /// `GET v2/shares/photos`: the active photos volume's root share.
    /// `NotFound` when the account has none.
    pub async fn photos(&self, ctx: &AuthContext) -> Result<ShareView> {
        ctx.require(Scope::Full)?;
        let volume = active_volume(self.drive.as_ref(), ctx.user_id(), VolumeType::Photos).await?;
        self.view(volume).await
    }

    /// `GET shares/{id}`. A member reads a standard share locked to their
    /// own address.
    pub async fn share(&self, ctx: &AuthContext, id: &ShareId) -> Result<ShareView> {
        ctx.require(Scope::Full)?;
        let share = self
            .drive
            .share(id)
            .await?
            .ok_or(Error::NotFound("share"))?;
        let access = self
            .access(ctx, &share.volume_id)
            .await
            .map_err(|_| Error::NotFound("share"))?;
        let share = if access.is_owner() {
            share
        } else {
            let member = access.membership(id).ok_or(Error::NotFound("share"))?;
            let (_, key) = address_key(
                self.accounts.as_ref(),
                ctx.user_id(),
                &member.address_id,
                None,
            )
            .await?;
            share_for_member(&share, member, key)?
        };
        let root = self.link(&access.volume.id, &share.root_link_id).await?;
        let root = access
            .present(self.sharing.as_ref(), vec![root])
            .await?
            .links
            .pop()
            .ok_or(Error::NotFound("share"))?;
        let editors_can_share = self.sharing.editors_can_share(id).await?;
        Ok(ShareView {
            editors_can_share,
            volume: access.volume,
            share,
            root,
        })
    }

    /// `POST v2/volumes/{id}/links`: link details. Links that do not exist,
    /// or that the caller cannot reach, are left out rather than failing the
    /// batch.
    pub async fn links(
        &self,
        ctx: &AuthContext,
        volume: &VolumeId,
        ids: &[LinkId],
    ) -> Result<LinkListing> {
        ctx.require(Scope::Full)?;
        batch_size(ids.len())?;
        let access = self.access(ctx, volume).await?;
        self.links_in(&access, ids).await
    }

    /// Link details as `access` reaches them.
    pub(crate) async fn links_in(
        &self,
        access: &VolumeAccess,
        ids: &[LinkId],
    ) -> Result<LinkListing> {
        let share = self.root_share(&access.volume).await?;
        let links = self.drive.links(&access.volume.id, ids).await?;
        let presented = access.present(self.sharing.as_ref(), links).await?;
        Ok(LinkListing {
            owner_email: share.creator_email,
            links: presented.links,
            shares: presented.shares,
            memberships: presented.memberships,
        })
    }

    /// `GET v2/volumes/{id}/folders/{id}/children`
    pub async fn children(
        &self,
        ctx: &AuthContext,
        volume: &VolumeId,
        folder: &LinkId,
        anchor: Option<&LinkId>,
    ) -> Result<ChildrenPage> {
        ctx.require(Scope::Full)?;
        let access = self.access(ctx, volume).await?;
        self.children_in(&access, folder, anchor).await
    }

    /// A page of a folder's children as `access` reaches them.
    pub(crate) async fn children_in(
        &self,
        access: &VolumeAccess,
        folder: &LinkId,
        anchor: Option<&LinkId>,
    ) -> Result<ChildrenPage> {
        access.check(self.sharing.as_ref(), folder).await?;
        let volume = &access.volume;
        self.folder(&volume.id, folder).await?;
        let (link_ids, more) = self
            .drive
            .children(&volume.id, folder, anchor, CHILDREN_PAGE_SIZE)
            .await?;
        Ok(ChildrenPage {
            anchor: link_ids.last().cloned(),
            link_ids,
            more,
        })
    }

    /// `POST v2/volumes/{id}/links/{id}/checkAvailableHashes`
    pub async fn hash_availability(
        &self,
        ctx: &AuthContext,
        volume: &VolumeId,
        folder: &LinkId,
        hashes: &[String],
    ) -> Result<HashAvailability> {
        ctx.require(Scope::Full)?;
        batch_size(hashes.len())?;
        let hashes = hashes
            .iter()
            .map(|h| name_hash(h))
            .collect::<Result<Vec<_>>>()?;
        let access = self.access(ctx, volume).await?;
        access.check(self.sharing.as_ref(), folder).await?;
        let volume = access.volume;
        self.folder(&volume.id, folder).await?;
        self.drive
            .hash_availability(&volume.id, folder, &hashes)
            .await
    }

    /// `GET volumes/{id}/links/{id}/context`: the highest share the link is
    /// reached through: the volume's root share or a device's share for the
    /// owner, the highest shared node above it for a member.
    pub async fn context_share(
        &self,
        ctx: &AuthContext,
        volume: &VolumeId,
        link: &LinkId,
    ) -> Result<ShareId> {
        ctx.require(Scope::Full)?;
        let access = self.access(ctx, volume).await?;
        if !access.is_owner() {
            let reaching = access.reach(self.sharing.as_ref(), link).await?;
            return reaching
                .last()
                .map(|member| member.share_id.clone())
                .ok_or(Error::NotFound("link"));
        }
        let volume = access.volume;
        self.drive
            .share_of(&volume.id, link)
            .await?
            .ok_or(Error::NotFound("link"))
    }

    /// `POST v2/volumes/{id}/folders`
    pub async fn create_folder(
        &self,
        ctx: &AuthContext,
        volume: &VolumeId,
        folder: NewFolder,
    ) -> Result<LinkId> {
        ctx.require(Scope::Full)?;
        email("SignatureEmail", &folder.signature_email)?;
        let access = self.writable_access(ctx, volume).await?;
        self.create_folder_in(&access, folder).await
    }

    /// Create a folder as `access` reaches the volume. The signer was
    /// checked by the caller.
    pub(crate) async fn create_folder_in(
        &self,
        access: &VolumeAccess,
        mut folder: NewFolder,
    ) -> Result<LinkId> {
        folder.name_hash = name_hash(&folder.name_hash)?;
        armored("Name", &folder.name)?;
        armored("NodeKey", &folder.node_key)?;
        armored("NodePassphrase", &folder.node_passphrase)?;
        armored("NodePassphraseSignature", &folder.node_passphrase_signature)?;
        armored("NodeHashKey", &folder.node_hash_key)?;
        if let Some(xattr) = &folder.xattr {
            armored("XAttr", xattr)?;
        }
        folder.visitor_session = access.visitor_session().cloned();
        access
            .check_write(self.sharing.as_ref(), &folder.parent_id)
            .await?;
        let id = LinkId::generate();
        self.drive
            .create_folder(&access.volume.id, &id, &folder, self.clock.now())
            .await?;
        Ok(id)
    }

    /// `PUT v2/volumes/{id}/links/{id}/rename`
    pub async fn rename(
        &self,
        ctx: &AuthContext,
        volume: &VolumeId,
        link: &LinkId,
        rename: Rename,
    ) -> Result<()> {
        ctx.require(Scope::Full)?;
        if let Some(address) = &rename.name_signature_email {
            email("NameSignatureEmail", address)?;
        }
        let access = self.writable_access(ctx, volume).await?;
        self.rename_in(&access, link, rename).await
    }

    /// Rename a link as `access` reaches the volume. The signer was checked
    /// by the caller; an empty one is an anonymous visitor.
    pub(crate) async fn rename_in(
        &self,
        access: &VolumeAccess,
        link: &LinkId,
        mut rename: Rename,
    ) -> Result<()> {
        // A share root (a device's top folder) is renamed with empty hashes.
        if !rename.name_hash.trim().is_empty() {
            rename.name_hash = name_hash(&rename.name_hash)?;
        } else {
            rename.name_hash.clear();
        }
        rename.original_hash = rename
            .original_hash
            .as_deref()
            .filter(|h| !h.trim().is_empty())
            .map(name_hash)
            .transpose()?;
        armored("Name", &rename.name)?;
        access.check_change(self.sharing.as_ref(), link).await?;
        self.drive
            .rename(&access.volume.id, link, &rename, self.clock.now())
            .await
    }

    /// `PUT v2/volumes/{id}/links/{id}/move`
    pub async fn move_link(
        &self,
        ctx: &AuthContext,
        volume: &VolumeId,
        change: Move,
    ) -> Result<()> {
        ctx.require(Scope::Full)?;
        let change = validate_move(change)?;
        let access = self.writable_access(ctx, volume).await?;
        self.move_one(&access, &change, self.clock.now()).await
    }

    /// `PUT volumes/{id}/links/move-multiple`: each move succeeds or fails
    /// on its own.
    pub async fn move_many(
        &self,
        ctx: &AuthContext,
        volume: &VolumeId,
        changes: Vec<Move>,
    ) -> Result<Vec<(LinkId, Result<()>)>> {
        ctx.require(Scope::Full)?;
        batch_size(changes.len())?;
        let access = self.writable_access(ctx, volume).await?;
        let now = self.clock.now();
        let mut outcomes = Vec::with_capacity(changes.len());
        for change in changes {
            let link = change.link_id.clone();
            let outcome = match validate_move(change) {
                Ok(change) => self.move_one(&access, &change, now).await,
                Err(error) => Err(error),
            };
            outcomes.push((link, outcome));
        }
        Ok(outcomes)
    }

    /// `GET volumes/{id}/events/latest`, for the owner and for members of
    /// shares on the volume.
    pub async fn latest_event(&self, ctx: &AuthContext, volume: &VolumeId) -> Result<EventId> {
        ctx.require(Scope::Full)?;
        let access = self.access(ctx, volume).await?;
        self.latest(&access.volume.id).await
    }

    /// `GET v2/volumes/{id}/events/{cursor}`. A member sees only changes
    /// within their reach; the cursor still moves past the rest.
    pub async fn events(
        &self,
        ctx: &AuthContext,
        volume: &VolumeId,
        cursor: &EventId,
    ) -> Result<EventPage> {
        ctx.require(Scope::Full)?;
        let access = self.access(ctx, volume).await?;
        let volume = &access.volume;
        match self
            .drive
            .events_after(&volume.id, cursor, EVENTS_PAGE_SIZE)
            .await?
        {
            Some((events, more)) => Ok(EventPage {
                cursor: events
                    .last()
                    .map_or_else(|| cursor.clone(), |e| e.id.clone()),
                events: hide(access.visible_events(self.sharing.as_ref(), events).await?),
                more,
                refresh: false,
            }),
            None => Ok(EventPage {
                events: Vec::new(),
                cursor: self.latest(&volume.id).await?,
                more: false,
                refresh: true,
            }),
        }
    }

    /// Delete one batch of events older than `retention` (each volume keeps
    /// its newest). The number deleted; call again until it is zero.
    pub async fn prune_events(&self, retention: Duration) -> Result<u64> {
        let before = self.clock.now().minus(retention);
        self.drive.prune_events(before, PRUNE_BATCH).await
    }

    async fn own_volume(&self, ctx: &AuthContext, id: &VolumeId) -> Result<Volume> {
        own_volume(self.drive.as_ref(), ctx, id).await
    }

    async fn access(&self, ctx: &AuthContext, id: &VolumeId) -> Result<VolumeAccess> {
        VolumeAccess::resolve(self.drive.as_ref(), self.sharing.as_ref(), ctx, id).await
    }

    async fn writable_access(&self, ctx: &AuthContext, id: &VolumeId) -> Result<VolumeAccess> {
        VolumeAccess::resolve_writable(self.drive.as_ref(), self.sharing.as_ref(), ctx, id).await
    }

    /// Move a link the caller may change under a folder they may write to.
    /// A member cannot move a node out of their reach.
    async fn move_one(&self, access: &VolumeAccess, change: &Move, now: UnixTime) -> Result<()> {
        access
            .check_change(self.sharing.as_ref(), &change.link_id)
            .await?;
        access
            .check_write(self.sharing.as_ref(), &change.new_parent_id)
            .await?;
        self.drive.move_link(&access.volume.id, change, now).await
    }

    async fn root_share(&self, volume: &Volume) -> Result<Share> {
        self.drive
            .share(&volume.share_id)
            .await?
            .ok_or_else(|| Error::internal(format!("volume {} has no root share", volume.id)))
    }

    async fn view(&self, volume: Volume) -> Result<ShareView> {
        let share = self.root_share(&volume).await?;
        let root = self.link(&volume.id, &share.root_link_id).await?;
        Ok(ShareView {
            volume,
            share,
            root,
            editors_can_share: false,
        })
    }

    async fn link(&self, volume: &VolumeId, id: &LinkId) -> Result<Link> {
        self.drive
            .links(volume, std::slice::from_ref(id))
            .await?
            .pop()
            .ok_or(Error::NotFound("link"))
    }

    async fn folder(&self, volume: &VolumeId, id: &LinkId) -> Result<Link> {
        let link = self.link(volume, id).await?;
        if link.kind != LinkType::Folder {
            return Err(Error::NotFound("folder"));
        }
        Ok(link)
    }

    async fn latest(&self, volume: &VolumeId) -> Result<EventId> {
        self.drive
            .latest_event(volume)
            .await?
            .ok_or_else(|| Error::internal(format!("volume {volume} has no events")))
    }
}

/// The caller's volume `id`; another user's is reported missing.
pub(crate) async fn own_volume(
    drive: &dyn DriveStore,
    ctx: &AuthContext,
    id: &VolumeId,
) -> Result<Volume> {
    drive
        .volume(id)
        .await?
        .filter(|v| &v.user_id == ctx.user_id())
        .ok_or(Error::NotFound("volume"))
}

/// The caller's volume `id`, if it accepts changes.
pub(crate) async fn writable_volume(
    drive: &dyn DriveStore,
    ctx: &AuthContext,
    id: &VolumeId,
) -> Result<Volume> {
    let volume = own_volume(drive, ctx, id).await?;
    if volume.state != VolumeState::Active {
        return Err(Error::IncompatibleState("the volume is locked".into()));
    }
    Ok(volume)
}

/// The caller's active regular volume, which holds My Files and devices.
pub(crate) async fn regular_volume(drive: &dyn DriveStore, ctx: &AuthContext) -> Result<Volume> {
    active_volume(drive, ctx.user_id(), VolumeType::Regular).await
}

/// The user's active volume of type `kind`.
pub(crate) async fn active_volume(
    drive: &dyn DriveStore,
    user: &UserId,
    kind: VolumeType,
) -> Result<Volume> {
    drive
        .volumes(user)
        .await?
        .into_iter()
        .find(|v| v.kind == kind && v.state == VolumeState::Active)
        .ok_or(Error::NotFound("volume"))
}

/// Create `user`'s volume of type `kind` from the keys a client (or the
/// provisioning tool) made. `AlreadyExists` when one is active.
pub(crate) async fn create_volume(
    accounts: &dyn AccountStore,
    drive: &dyn DriveStore,
    user: &UserId,
    kind: VolumeType,
    request: VolumeRequest,
    now: UnixTime,
) -> Result<Volume> {
    for (field, value) in [
        ("ShareKey", &request.share_key),
        ("SharePassphrase", &request.share_passphrase),
        (
            "SharePassphraseSignature",
            &request.share_passphrase_signature,
        ),
        ("FolderName", &request.folder_name),
        ("FolderKey", &request.folder_key),
        ("FolderPassphrase", &request.folder_passphrase),
        (
            "FolderPassphraseSignature",
            &request.folder_passphrase_signature,
        ),
        ("FolderHashKey", &request.folder_hash_key),
    ] {
        armored(field, value)?;
    }

    let (address, key) = address_key(
        accounts,
        user,
        &request.address_id,
        request.address_key_id.as_ref(),
    )
    .await?;

    let volume_id = VolumeId::generate();
    let share_id = ShareId::generate();
    let root_id = LinkId::generate();
    let volume = Volume {
        id: volume_id.clone(),
        user_id: user.clone(),
        kind,
        state: VolumeState::Active,
        created_at: now,
        modified_at: now,
        used_space: 0,
        share_id: share_id.clone(),
        root_link_id: root_id.clone(),
    };
    let new = NewVolume {
        share: Share {
            id: share_id,
            volume_id: volume_id.clone(),
            kind: match kind {
                VolumeType::Regular => ShareType::Main,
                VolumeType::Photos => ShareType::Photos,
            },
            root_link_id: root_id.clone(),
            creator_email: address.email.clone(),
            address_id: address.id.clone(),
            address_key_id: key,
            armored_key: request.share_key,
            passphrase: request.share_passphrase,
            passphrase_signature: request.share_passphrase_signature,
            created_at: now,
            modified_at: now,
        },
        root: Link {
            id: root_id,
            volume_id,
            parent_id: None,
            kind: LinkType::Folder,
            state: LinkState::Active,
            created_at: now,
            modified_at: now,
            trashed_at: None,
            name: request.folder_name,
            name_hash: None,
            node_key: request.folder_key,
            node_passphrase: request.folder_passphrase,
            node_passphrase_signature: request.folder_passphrase_signature,
            signature_email: Some(address.email.clone()),
            name_signature_email: Some(address.email),
            folder: Some(FolderProperties {
                node_hash_key: request.folder_hash_key,
                xattr: None,
                album: None,
            }),
            file: None,
        },
        volume: volume.clone(),
    };
    drive.create_volume(&new).await?;
    Ok(volume)
}

/// One of `user`'s enabled addresses and an active key of it (the primary
/// one unless `key` names another), for locking a new share to.
pub(crate) async fn address_key(
    accounts: &dyn AccountStore,
    user: &UserId,
    address: &AddressId,
    key: Option<&AddressKeyId>,
) -> Result<(Address, AddressKeyId)> {
    let address = accounts
        .addresses(user)
        .await?
        .into_iter()
        .find(|a| &a.id == address && a.enabled)
        .ok_or(Error::NotFound("address"))?;
    let key = match key {
        Some(id) => address.keys.iter().find(|k| &k.id == id && k.active),
        None => address.keys.iter().find(|k| k.primary && k.active),
    }
    .ok_or(Error::NotFound("address key"))?
    .id
    .clone();
    Ok((address, key))
}

fn validate_move(mut change: Move) -> Result<Move> {
    change.name_hash = name_hash(&change.name_hash)?;
    change.original_hash = change.original_hash.as_deref().map(name_hash).transpose()?;
    armored("Name", &change.name)?;
    armored("NodePassphrase", &change.node_passphrase)?;
    if let Some(signature) = &change.node_passphrase_signature {
        armored("NodePassphraseSignature", signature)?;
    }
    for (field, value) in [
        ("SignatureEmail", &change.signature_email),
        ("NameSignatureEmail", &change.name_signature_email),
    ] {
        if let Some(address) = value {
            email(field, address)?;
        }
    }
    if change.node_passphrase_signature.is_some() != change.signature_email.is_some() {
        return Err(Error::invalid(
            "NodePassphraseSignature and SignatureEmail go together",
        ));
    }
    if change.link_id == change.new_parent_id {
        return Err(Error::IncompatibleState(
            "a folder cannot be moved into itself".into(),
        ));
    }
    Ok(change)
}

/// Items per recently-accessed report (upstream
/// `RecentlyAccessedOperations.BatchSize`).
pub const RECENTLY_ACCESSED_BATCH: usize = 50;

/// Events as the Proton API serves them: a change to a hidden link (a
/// hidden album, or a photo in one) reads as its deletion, with no parent,
/// so clients drop it from what they show. Showing it again records a
/// creation.
fn hide(events: Vec<Event>) -> Vec<Event> {
    events
        .into_iter()
        .map(|mut event| {
            if event.is_hidden {
                event.kind = EventType::Delete;
                event.parent_id = None;
                event.is_trashed = false;
            }
            event
        })
        .collect()
}

pub(crate) fn batch_size(len: usize) -> Result<()> {
    if len == 0 {
        return Err(Error::invalid("the batch is empty"));
    }
    if len > MAX_LINKS_PER_REQUEST {
        return Err(Error::invalid(format!(
            "at most {MAX_LINKS_PER_REQUEST} items per request"
        )));
    }
    Ok(())
}

/// A name hash: 64 hex digits, normalised to lowercase.
pub fn name_hash(value: &str) -> Result<String> {
    let value = value.trim();
    if value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit()) {
        Ok(value.to_ascii_lowercase())
    } else {
        Err(Error::invalid("Hash must be 64 hexadecimal digits"))
    }
}

/// A photo's content hash: an HMAC-SHA256 in hex, like a name hash.
pub(crate) fn content_hash(value: &str) -> Result<String> {
    name_hash(value).map_err(|_| Error::invalid("ContentHash must be 64 hexadecimal digits"))
}

/// An ASCII-armored OpenPGP value of reasonable size. The server cannot
/// check more than the shape: the contents are encrypted.
pub(crate) fn armored(field: &str, value: &str) -> Result<()> {
    if !value.trim_start().starts_with("-----BEGIN PGP ") {
        return Err(Error::invalid(format!(
            "{field} must be ASCII-armored OpenPGP"
        )));
    }
    if value.len() > MAX_ARMORED_LEN {
        return Err(Error::invalid(format!("{field} is too large")));
    }
    Ok(())
}

pub(crate) fn email(field: &str, value: &str) -> Result<()> {
    if value.is_empty() || value.len() > MAX_EMAIL_LEN || !value.contains('@') {
        return Err(Error::invalid(format!("{field} is not an email address")));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn name_hashes_are_normalised_hex() {
        let upper = "AB".repeat(32);
        assert_eq!(name_hash(&upper).unwrap(), "ab".repeat(32));
        assert!(name_hash("abc").is_err());
        assert!(name_hash(&"zz".repeat(32)).is_err());
    }

    #[test]
    fn armored_values_are_shape_checked() {
        assert!(armored("Name", "-----BEGIN PGP MESSAGE-----\n...").is_ok());
        assert!(armored("Name", "plaintext").is_err());
        let huge = format!("-----BEGIN PGP MESSAGE-----{}", "a".repeat(MAX_ARMORED_LEN));
        assert!(armored("Name", &huge).is_err());
    }

    #[test]
    fn a_move_into_itself_is_rejected() {
        let id = LinkId::generate();
        let change = Move {
            link_id: id.clone(),
            new_parent_id: id,
            name: "-----BEGIN PGP MESSAGE-----".into(),
            name_hash: "0".repeat(64),
            original_hash: None,
            node_passphrase: "-----BEGIN PGP MESSAGE-----".into(),
            node_passphrase_signature: None,
            signature_email: None,
            name_signature_email: None,
        };
        assert!(matches!(
            validate_move(change),
            Err(Error::IncompatibleState(_))
        ));
    }
}
