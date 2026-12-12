//! Photos: the timeline, duplicate detection, tags and albums on a user's
//! photos volume.
//!
//! A photo is a file in the photos volume's root folder. What makes it a
//! photo is what its client records when sealing a revision (capture time,
//! content hash, tags, main photo); see [`checked_attributes`]. An album is
//! a folder-shaped link in the same root; photos are added to it, not moved
//! into it. The exception is a photo copied into an album from another
//! volume: that one lives in the album until it is moved into the timeline
//! (`transfer-multiple`). Members of a shared album read its photos through
//! it. Volume creation and link details are shared with the drive service.

use std::sync::Arc;

use crate::ids::{LinkId, VolumeId};
use crate::model::Scope;
use crate::model::drive::{
    AlbumEntry, AlbumPhoto, AlbumQuery, AlbumSummary, AlbumUpdate, NewAlbum, PhotoAttributes,
    PhotoDuplicate, PhotoTag, PhotoTransfer, SkippedPhoto, TimelinePhoto, TimelineQuery, Volume,
    VolumeType,
};
use crate::ports::{AlbumStore, DriveStore, PhotoStore, SharingStore};
use crate::services::access::VolumeAccess;
use crate::services::auth::AuthContext;
use crate::services::drive::{
    armored, batch_size, content_hash, email, name_hash, own_volume, writable_volume,
};
use crate::time::{Clock, UnixTime};
use crate::{Error, Result};

/// Photos per timeline page, and the most a client may ask for.
pub const TIMELINE_PAGE_SIZE: usize = 500;
/// Albums per page of the album listing.
pub const ALBUMS_PAGE_SIZE: usize = 150;
/// Photos per page of an album listing.
pub const ALBUM_PHOTOS_PAGE_SIZE: usize = 500;

#[derive(Debug, Clone)]
pub struct PhotoService {
    drive: Arc<dyn DriveStore>,
    sharing: Arc<dyn SharingStore>,
    photos: Arc<dyn PhotoStore>,
    albums: Arc<dyn AlbumStore>,
    clock: Arc<dyn Clock>,
}

/// One page of the album listing.
#[derive(Debug, Clone)]
pub struct AlbumPage {
    pub albums: Vec<AlbumSummary>,
    /// Pass back as the anchor for the next page.
    pub anchor: Option<LinkId>,
    pub more: bool,
}

/// One page of an album's photos.
#[derive(Debug, Clone)]
pub struct AlbumPhotoPage {
    pub photos: Vec<AlbumPhoto>,
    pub anchor: Option<LinkId>,
    pub more: bool,
}

impl PhotoService {
    pub fn new(
        drive: Arc<dyn DriveStore>,
        sharing: Arc<dyn SharingStore>,
        photos: Arc<dyn PhotoStore>,
        albums: Arc<dyn AlbumStore>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            drive,
            sharing,
            photos,
            albums,
            clock,
        }
    }

    /// `GET volumes/{id}/photos`. `query.limit` 0 means a full page.
    pub async fn timeline(
        &self,
        ctx: &AuthContext,
        volume: &VolumeId,
        mut query: TimelineQuery,
    ) -> Result<Vec<TimelinePhoto>> {
        ctx.require(Scope::Full)?;
        let volume = self.photos_volume(ctx, volume).await?;
        query.limit = match query.limit {
            0 => TIMELINE_PAGE_SIZE,
            n => n.min(TIMELINE_PAGE_SIZE),
        };
        self.photos.timeline(&volume.id, &query).await
    }

    /// `POST volumes/{id}/photos/duplicates`: which of `name_hashes` photos
    /// already hold.
    pub async fn duplicates(
        &self,
        ctx: &AuthContext,
        volume: &VolumeId,
        name_hashes: &[String],
    ) -> Result<Vec<PhotoDuplicate>> {
        ctx.require(Scope::Full)?;
        batch_size(name_hashes.len())?;
        let hashes = name_hashes
            .iter()
            .map(|hash| name_hash(hash))
            .collect::<Result<Vec<_>>>()?;
        let volume = self.photos_volume(ctx, volume).await?;
        self.photos.duplicates(&volume.id, &hashes).await
    }

    /// `POST photos/volumes/{id}/links/{id}/tags`. Favorites have their
    /// own endpoint.
    pub async fn add_tags(
        &self,
        ctx: &AuthContext,
        volume: &VolumeId,
        photo: &LinkId,
        tags: &[PhotoTag],
    ) -> Result<()> {
        ctx.require(Scope::Full)?;
        if tags.is_empty() {
            return Err(Error::invalid("Tags is empty"));
        }
        if tags.contains(&PhotoTag::FAVORITE) {
            return Err(Error::invalid(
                "favorite a photo with the favorite endpoint, not as a tag",
            ));
        }
        let volume = self.writable_photos_volume(ctx, volume).await?;
        self.photos
            .add_tags(&volume.id, photo, &dedup(tags), self.clock.now())
            .await
    }

    /// `PUT photos/volumes/{id}/links/{id}/capture-time`: move a photo of
    /// the caller's own volume to another place in the timeline. Only the
    /// clear-text time changes; the encrypted metadata stays as uploaded.
    pub async fn set_capture_time(
        &self,
        ctx: &AuthContext,
        volume: &VolumeId,
        photo: &LinkId,
        capture_time: i64,
    ) -> Result<()> {
        ctx.require(Scope::Full)?;
        if capture_time < 0 {
            return Err(Error::invalid("CaptureTime must not be negative"));
        }
        let volume = self.writable_photos_volume(ctx, volume).await?;
        self.photos
            .set_capture_time(&volume.id, photo, UnixTime(capture_time), self.clock.now())
            .await
    }

    /// `DELETE photos/volumes/{id}/links/{id}/tags`, favorites included.
    pub async fn remove_tags(
        &self,
        ctx: &AuthContext,
        volume: &VolumeId,
        photo: &LinkId,
        tags: &[PhotoTag],
    ) -> Result<()> {
        ctx.require(Scope::Full)?;
        let volume = self.writable_photos_volume(ctx, volume).await?;
        self.photos
            .remove_tags(&volume.id, photo, &dedup(tags), self.clock.now())
            .await
    }

    /// `POST photos/volumes/{id}/links/{id}/favorite` for a photo on the
    /// caller's own volume. Returns the related photos favorited with it.
    pub async fn favorite(
        &self,
        ctx: &AuthContext,
        volume: &VolumeId,
        photo: &LinkId,
    ) -> Result<Vec<LinkId>> {
        ctx.require(Scope::Full)?;
        let volume = self.writable_photos_volume(ctx, volume).await?;
        self.photos
            .favorite(&volume.id, photo, self.clock.now())
            .await
    }

    /// `POST photos/volumes/{id}/albums`
    pub async fn create_album(
        &self,
        ctx: &AuthContext,
        volume: &VolumeId,
        mut album: NewAlbum,
    ) -> Result<LinkId> {
        ctx.require(Scope::Full)?;
        album.name_hash = name_hash(&album.name_hash)?;
        for (field, value) in [
            ("Name", &album.name),
            ("NodeKey", &album.node_key),
            ("NodePassphrase", &album.node_passphrase),
            ("NodePassphraseSignature", &album.node_passphrase_signature),
            ("NodeHashKey", &album.node_hash_key),
        ] {
            armored(field, value)?;
        }
        if let Some(xattr) = &album.xattr {
            armored("XAttr", xattr)?;
        }
        email("SignatureEmail", &album.signature_email)?;
        let volume = self.writable_photos_volume(ctx, volume).await?;
        let id = LinkId::generate();
        self.albums
            .create_album(&volume.id, &id, &album, self.clock.now())
            .await?;
        Ok(id)
    }

    /// `GET photos/volumes/{id}/albums`
    pub async fn albums(
        &self,
        ctx: &AuthContext,
        volume: &VolumeId,
        anchor: Option<&LinkId>,
    ) -> Result<AlbumPage> {
        ctx.require(Scope::Full)?;
        self.album_page(ctx, volume, anchor, false).await
    }

    /// `GET axion/v1/photos/volumes/{id}/albums/hidden`: the hidden albums,
    /// which the Proton listing leaves out. In the Proton listing's shape.
    pub async fn hidden_albums(
        &self,
        ctx: &AuthContext,
        volume: &VolumeId,
        anchor: Option<&LinkId>,
    ) -> Result<AlbumPage> {
        ctx.require(Scope::Full)?;
        self.album_page(ctx, volume, anchor, true).await
    }

    /// `PUT axion/v1/photos/volumes/{id}/albums/{id}/hidden`: hide an album
    /// of the caller's own volume, or show it again. Its photos move with
    /// it (see [`AlbumStore::set_album_hidden`]). A shared album, or one
    /// with a shared photo, cannot be hidden, unless `skip_blocked` asks to
    /// leave such photos in the timeline; those come back in the result.
    pub async fn set_album_hidden(
        &self,
        ctx: &AuthContext,
        volume: &VolumeId,
        album: &LinkId,
        hidden: bool,
        skip_blocked: bool,
    ) -> Result<Vec<SkippedPhoto>> {
        ctx.require(Scope::Full)?;
        let volume = self.writable_photos_volume(ctx, volume).await?;
        let skipped = self
            .albums
            .set_album_hidden(&volume.id, album, hidden, skip_blocked, self.clock.now())
            .await?;
        tracing::info!(hidden, skipped = skipped.len(), "album visibility changed");
        Ok(skipped)
    }

    async fn album_page(
        &self,
        ctx: &AuthContext,
        volume: &VolumeId,
        anchor: Option<&LinkId>,
        hidden: bool,
    ) -> Result<AlbumPage> {
        let volume = self.photos_volume(ctx, volume).await?;
        let (albums, more) = self
            .albums
            .albums(&volume.id, anchor, ALBUMS_PAGE_SIZE, hidden)
            .await?;
        Ok(AlbumPage {
            anchor: more
                .then(|| albums.last().map(|a| a.link_id.clone()))
                .flatten(),
            albums,
            more,
        })
    }

    /// `PUT photos/volumes/{id}/albums/{id}`
    pub async fn update_album(
        &self,
        ctx: &AuthContext,
        volume: &VolumeId,
        album: &LinkId,
        mut update: AlbumUpdate,
    ) -> Result<()> {
        ctx.require(Scope::Full)?;
        if let Some(rename) = update.rename.as_mut() {
            rename.name_hash = name_hash(&rename.name_hash)?;
            rename.original_hash = rename.original_hash.as_deref().map(name_hash).transpose()?;
            armored("Name", &rename.name)?;
            email("NameSignatureEmail", &rename.name_signature_email)?;
        }
        if let Some(xattr) = &update.xattr {
            armored("XAttr", xattr)?;
        }
        let volume = self.writable_photos_volume(ctx, volume).await?;
        self.albums
            .update_album(&volume.id, album, &update, self.clock.now())
            .await
    }

    /// `DELETE photos/volumes/{id}/albums/{id}`. Photos that live only in
    /// the album refuse the delete with [`Error::AlbumHoldsOwnPhotos`],
    /// unless `delete_photos` deletes them with it.
    pub async fn delete_album(
        &self,
        ctx: &AuthContext,
        volume: &VolumeId,
        album: &LinkId,
        delete_photos: bool,
    ) -> Result<()> {
        ctx.require(Scope::Full)?;
        let volume = self.writable_photos_volume(ctx, volume).await?;
        self.albums
            .delete_album(&volume.id, album, delete_photos, self.clock.now())
            .await
    }

    /// `PUT photos/volumes/{id}/links/transfer-multiple`: move photos of
    /// the volume, with their related photos, under `parent`, typically
    /// from an album into the timeline. One outcome per photo.
    pub async fn transfer(
        &self,
        ctx: &AuthContext,
        volume: &VolumeId,
        parent: &LinkId,
        mut photos: Vec<PhotoTransfer>,
        name_signature_email: &str,
        signature_email: Option<&str>,
    ) -> Result<Vec<(LinkId, Result<()>)>> {
        ctx.require(Scope::Full)?;
        batch_size(photos.len())?;
        email("NameSignatureEmail", name_signature_email)?;
        if let Some(address) = signature_email {
            email("SignatureEmail", address)?;
        }
        for photo in &mut photos {
            photo.name_hash = name_hash(&photo.name_hash)?;
            photo.original_hash = name_hash(&photo.original_hash)?;
            photo.content_hash = content_hash(&photo.content_hash)?;
            armored("Name", &photo.name)?;
            armored("NodePassphrase", &photo.node_passphrase)?;
            if let Some(signature) = &photo.node_passphrase_signature {
                if signature_email.is_none() {
                    return Err(Error::invalid(
                        "NodePassphraseSignature needs SignatureEmail",
                    ));
                }
                armored("NodePassphraseSignature", signature)?;
            }
        }
        let volume = self.writable_photos_volume(ctx, volume).await?;
        self.photos
            .transfer_photos(
                &volume.id,
                parent,
                &photos,
                name_signature_email,
                signature_email,
                self.clock.now(),
            )
            .await
    }

    /// `POST photos/volumes/{id}/albums/{id}/add-multiple`
    pub async fn add_to_album(
        &self,
        ctx: &AuthContext,
        volume: &VolumeId,
        album: &LinkId,
        mut entries: Vec<AlbumEntry>,
    ) -> Result<Vec<(LinkId, Result<()>)>> {
        ctx.require(Scope::Full)?;
        batch_size(entries.len())?;
        for entry in &mut entries {
            entry.name_hash = name_hash(&entry.name_hash)?;
            entry.content_hash = content_hash(&entry.content_hash)?;
            armored("Name", &entry.name)?;
            armored("NodePassphrase", &entry.node_passphrase)?;
            email("NameSignatureEmail", &entry.name_signature_email)?;
            if let Some(signature) = &entry.node_passphrase_signature {
                armored("NodePassphraseSignature", signature)?;
            }
            if let Some(address) = &entry.signature_email {
                email("SignatureEmail", address)?;
            }
        }
        let volume = self.writable_photos_volume(ctx, volume).await?;
        self.albums
            .add_to_album(&volume.id, album, &entries, self.clock.now())
            .await
    }

    /// `POST photos/volumes/{id}/albums/{id}/remove-multiple`
    pub async fn remove_from_album(
        &self,
        ctx: &AuthContext,
        volume: &VolumeId,
        album: &LinkId,
        photos: &[LinkId],
    ) -> Result<Vec<(LinkId, Result<()>)>> {
        ctx.require(Scope::Full)?;
        batch_size(photos.len())?;
        let volume = self.writable_photos_volume(ctx, volume).await?;
        self.albums
            .remove_from_album(&volume.id, album, photos, self.clock.now())
            .await
    }

    /// `GET photos/volumes/{id}/albums/{id}/children`. `query.limit` 0
    /// means a full page.
    pub async fn album_photos(
        &self,
        ctx: &AuthContext,
        volume: &VolumeId,
        album: &LinkId,
        mut query: AlbumQuery,
    ) -> Result<AlbumPhotoPage> {
        ctx.require(Scope::Full)?;
        // Members of a share on the album read it too.
        let access =
            VolumeAccess::resolve(self.drive.as_ref(), self.sharing.as_ref(), ctx, volume).await?;
        let volume = photos_only(access.volume.clone())?;
        access.check(self.sharing.as_ref(), album).await?;
        query.limit = match query.limit {
            0 => ALBUM_PHOTOS_PAGE_SIZE,
            n => n.min(ALBUM_PHOTOS_PAGE_SIZE),
        };
        let (photos, more) = self.albums.album_photos(&volume.id, album, &query).await?;
        Ok(AlbumPhotoPage {
            anchor: more
                .then(|| photos.last().map(|p| p.link_id.clone()))
                .flatten(),
            photos,
            more,
        })
    }

    async fn photos_volume(&self, ctx: &AuthContext, id: &VolumeId) -> Result<Volume> {
        photos_only(own_volume(self.drive.as_ref(), ctx, id).await?)
    }

    async fn writable_photos_volume(&self, ctx: &AuthContext, id: &VolumeId) -> Result<Volume> {
        photos_only(writable_volume(self.drive.as_ref(), ctx, id).await?)
    }
}

fn photos_only(volume: Volume) -> Result<Volume> {
    if volume.kind != VolumeType::Photos {
        return Err(Error::IncompatibleState("not a photos volume".into()));
    }
    Ok(volume)
}

fn dedup(tags: &[PhotoTag]) -> Vec<PhotoTag> {
    let mut tags = tags.to_vec();
    tags.sort_unstable();
    tags.dedup();
    tags
}

/// The photo attributes of a seal on `volume`, checked. Attributes sent for
/// a file on a regular volume are dropped: Proton ignores them there too.
pub(crate) fn checked_attributes(
    volume: &Volume,
    photo: Option<PhotoAttributes>,
) -> Result<Option<PhotoAttributes>> {
    let Some(mut photo) = photo else {
        return Ok(None);
    };
    if volume.kind != VolumeType::Photos {
        return Ok(None);
    }
    if photo.capture_time.0 < 0 {
        return Err(Error::invalid("CaptureTime must not be negative"));
    }
    photo.content_hash = content_hash(&photo.content_hash)?;
    photo.tags.sort_unstable();
    photo.tags.dedup();
    Ok(Some(photo))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::{LinkId, ShareId, UserId};
    use crate::model::drive::{PhotoTag, VolumeState};
    use crate::time::UnixTime;

    fn volume(kind: VolumeType) -> Volume {
        Volume {
            id: VolumeId::generate(),
            user_id: UserId::generate(),
            kind,
            state: VolumeState::Active,
            created_at: UnixTime(0),
            modified_at: UnixTime(0),
            used_space: 0,
            share_id: ShareId::generate(),
            root_link_id: LinkId::generate(),
        }
    }

    fn attributes(content_hash: &str) -> PhotoAttributes {
        PhotoAttributes {
            capture_time: UnixTime(1_700_000_000),
            content_hash: content_hash.into(),
            main_photo_link_id: None,
            tags: vec![
                PhotoTag::new(3).unwrap(),
                PhotoTag::FAVORITE,
                PhotoTag::FAVORITE,
            ],
        }
    }

    #[test]
    fn photo_attributes_only_count_on_a_photos_volume() {
        let photos = volume(VolumeType::Photos);
        let checked = checked_attributes(&photos, Some(attributes(&"AB".repeat(32))))
            .unwrap()
            .unwrap();
        assert_eq!(checked.content_hash, "ab".repeat(32));
        assert_eq!(
            checked.tags,
            [PhotoTag::FAVORITE, PhotoTag::new(3).unwrap()]
        );

        assert!(checked_attributes(&photos, Some(attributes("not hex"))).is_err());
        let regular = volume(VolumeType::Regular);
        assert_eq!(
            checked_attributes(&regular, Some(attributes("not hex"))).unwrap(),
            None
        );
    }
}
