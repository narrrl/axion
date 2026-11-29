//! Photos: the timeline and duplicate detection on a user's photos volume.
//!
//! A photo is a file in the photos volume's root folder. What makes it a
//! photo is what its client records when sealing a revision (capture time,
//! content hash, tags, main photo); see [`checked_attributes`]. Volume
//! creation and link details are shared with the drive service.

use std::sync::Arc;

use crate::ids::VolumeId;
use crate::model::Scope;
use crate::model::drive::{
    PhotoAttributes, PhotoDuplicate, TimelinePhoto, TimelineQuery, Volume, VolumeType,
};
use crate::ports::{DriveStore, PhotoStore};
use crate::services::auth::AuthContext;
use crate::services::drive::{batch_size, name_hash, own_volume};
use crate::{Error, Result};

/// Photos per timeline page, and the most a client may ask for.
pub const TIMELINE_PAGE_SIZE: usize = 500;

#[derive(Debug, Clone)]
pub struct PhotoService {
    drive: Arc<dyn DriveStore>,
    photos: Arc<dyn PhotoStore>,
}

impl PhotoService {
    pub fn new(drive: Arc<dyn DriveStore>, photos: Arc<dyn PhotoStore>) -> Self {
        Self { drive, photos }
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

    async fn photos_volume(&self, ctx: &AuthContext, id: &VolumeId) -> Result<Volume> {
        let volume = own_volume(self.drive.as_ref(), ctx, id).await?;
        if volume.kind != VolumeType::Photos {
            return Err(Error::IncompatibleState("not a photos volume".into()));
        }
        Ok(volume)
    }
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
    photo.content_hash = name_hash(&photo.content_hash)
        .map_err(|_| Error::invalid("ContentHash must be 64 hexadecimal digits"))?;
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
