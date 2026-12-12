//! [`AlbumStore`] over SQL.

use std::collections::{HashMap, HashSet};

use async_trait::async_trait;
use psh_domain::ids::{LinkId, VolumeId};
use psh_domain::model::drive::{
    AlbumEntry, AlbumMembership, AlbumPhoto, AlbumProperties, AlbumQuery, AlbumSort, AlbumSummary,
    AlbumUpdate, EventType, FolderProperties, HideBlock, Link, LinkState, LinkType, NewAlbum,
    PhotoTag, RelatedPhoto, SkippedPhoto, VolumeType,
};
use psh_domain::ports::AlbumStore;
use psh_domain::time::UnixTime;
use psh_domain::{Error, Result};
use sqlx::any::AnyRow;
use sqlx::{AnyPool, Row};

use crate::drive::{Tx, corrupt, insert_link, link_in, placeholders, record_event, target_folder};
use crate::hidden::{is_hidden, is_shared, settle};
use crate::sql::{query, query_as, query_scalar};
use crate::trash::delete_subtree;
use crate::{SqlStore, db_error, flag, flag_of};

/// Count of an album's active photos, as a correlated subquery on
/// `albums.link_id`.
const PHOTO_COUNT: &str = "(SELECT COUNT(*) FROM album_photos \
     JOIN links AS member ON member.id = album_photos.photo_id \
     WHERE album_photos.album_id = albums.link_id AND member.state = 1)";

fn properties_from_row(row: &AnyRow) -> AlbumProperties {
    AlbumProperties {
        locked: flag_of(row, "locked"),
        hidden: flag_of(row, "hidden"),
        cover_link_id: row
            .get::<Option<String>, _>("cover_link_id")
            .map(LinkId::new),
        last_activity_at: UnixTime(row.get("last_activity_at")),
        photo_count: row.get("photo_count"),
    }
}

/// The active album `album` of `volume`.
async fn active_album(tx: &mut Tx, volume: &VolumeId, album: &LinkId) -> Result<Link> {
    let link = link_in(tx, volume, album)
        .await?
        .filter(|l| l.kind == LinkType::Album)
        .ok_or(Error::NotFound("album"))?;
    if link.state != LinkState::Active {
        return Err(Error::IncompatibleState("the album is not active".into()));
    }
    Ok(link)
}

/// Whether `photo` lives in `album` itself rather than in the timeline.
async fn lives_in(tx: &mut Tx, photo: &LinkId, album: &LinkId) -> Result<bool> {
    let parent: Option<String> = query_scalar("SELECT parent_id FROM links WHERE id = ?")
        .bind(photo.as_str())
        .fetch_one(&mut **tx)
        .await
        .map_err(db_error)?;
    Ok(parent.as_deref() == Some(album.as_str()))
}

/// Take `photo` out of `album`, and off its cover.
async fn leave_album(tx: &mut Tx, album: &LinkId, photo: &LinkId) -> Result<()> {
    query("DELETE FROM album_photos WHERE album_id = ? AND photo_id = ?")
        .bind(album.as_str())
        .bind(photo.as_str())
        .execute(&mut **tx)
        .await
        .map_err(db_error)?;
    query("UPDATE albums SET cover_link_id = NULL WHERE link_id = ? AND cover_link_id = ?")
        .bind(album.as_str())
        .bind(photo.as_str())
        .execute(&mut **tx)
        .await
        .map_err(db_error)?;
    Ok(())
}

/// Run a savepoint statement; SQLite and PostgreSQL spell them alike.
async fn savepoint(tx: &mut Tx, statement: &'static str) -> Result<()> {
    query(statement)
        .execute(&mut **tx)
        .await
        .map_err(db_error)?;
    Ok(())
}

pub(crate) async fn touch(
    tx: &mut Tx,
    volume: &VolumeId,
    album: &LinkId,
    now: UnixTime,
) -> Result<()> {
    query("UPDATE albums SET last_activity_at = ? WHERE link_id = ?")
        .bind(now.0)
        .bind(album.as_str())
        .execute(&mut **tx)
        .await
        .map_err(db_error)?;
    record_event(tx, volume, EventType::UpdateMetadata, album, now).await
}

/// Check that `parent` of `volume` can take a copied photo: an active
/// folder of a photos volume, or an unlocked active album. Whether it is
/// an album.
pub(crate) async fn photo_target(tx: &mut Tx, volume: &VolumeId, parent: &LinkId) -> Result<bool> {
    let kind: Option<i64> = query_scalar("SELECT type FROM volumes WHERE id = ?")
        .bind(volume.as_str())
        .fetch_optional(&mut **tx)
        .await
        .map_err(db_error)?;
    if kind != Some(VolumeType::Photos as i64) {
        return Err(Error::IncompatibleState(
            "photos are copied onto a photos volume".into(),
        ));
    }
    let link = link_in(tx, volume, parent)
        .await?
        .ok_or(Error::NotFound("parent folder"))?;
    match link.kind {
        LinkType::Album => {
            unlocked_album(tx, volume, parent).await?;
            Ok(true)
        }
        _ => {
            target_folder(tx, volume, parent).await?;
            Ok(false)
        }
    }
}

/// The active album `album` of `volume`, if it takes new photos.
async fn unlocked_album(tx: &mut Tx, volume: &VolumeId, album: &LinkId) -> Result<()> {
    active_album(tx, volume, album).await?;
    let locked: i64 = query_scalar("SELECT locked FROM albums WHERE link_id = ?")
        .bind(album.as_str())
        .fetch_one(&mut **tx)
        .await
        .map_err(db_error)?;
    if locked != 0 {
        return Err(Error::IncompatibleState(
            "the album is locked and takes no new photos".into(),
        ));
    }
    Ok(())
}

/// Record `entry` as a photo of `album`.
pub(crate) async fn insert_entry(
    tx: &mut Tx,
    album: &LinkId,
    entry: &AlbumEntry,
    now: UnixTime,
) -> Result<()> {
    query(
        "INSERT INTO album_photos (album_id, photo_id, name, name_hash, \
         name_signature_email, node_passphrase, node_passphrase_signature, \
         signature_email, content_hash, added_at) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(album.as_str())
    .bind(entry.link_id.as_str())
    .bind(&entry.name)
    .bind(&entry.name_hash)
    .bind(&entry.name_signature_email)
    .bind(&entry.node_passphrase)
    .bind(&entry.node_passphrase_signature)
    .bind(&entry.signature_email)
    .bind(&entry.content_hash)
    .bind(now.0)
    .execute(&mut **tx)
    .await
    .map_err(db_error)?;
    Ok(())
}

/// Fill in album properties of the albums among `links`, and album
/// memberships of the photos among them.
pub(crate) async fn attach_album_state(pool: &AnyPool, links: &mut [Link]) -> Result<()> {
    let albums: Vec<&str> = links
        .iter()
        .filter(|l| l.kind == LinkType::Album)
        .map(|l| l.id.as_str())
        .collect();
    let mut properties: HashMap<String, AlbumProperties> = HashMap::new();
    if !albums.is_empty() {
        let sql = format!(
            "SELECT link_id, locked, hidden, cover_link_id, last_activity_at, \
             {PHOTO_COUNT} AS photo_count FROM albums WHERE link_id IN ({})",
            placeholders(albums.len())
        );
        let mut query = query(&sql);
        for id in &albums {
            query = query.bind(*id);
        }
        for row in query.fetch_all(pool).await.map_err(db_error)? {
            properties.insert(row.get("link_id"), properties_from_row(&row));
        }
    }

    let photos: Vec<&str> = links
        .iter()
        .filter(|l| l.file.as_ref().is_some_and(|f| f.photo.is_some()))
        .map(|l| l.id.as_str())
        .collect();
    let mut memberships: HashMap<String, Vec<AlbumMembership>> = HashMap::new();
    if !photos.is_empty() {
        let sql = format!(
            "SELECT album_photos.photo_id, album_photos.album_id, album_photos.name_hash, \
             album_photos.content_hash, album_photos.added_at FROM album_photos \
             JOIN links ON links.id = album_photos.album_id \
             WHERE links.state = 1 AND album_photos.photo_id IN ({}) ORDER BY album_photos.seq",
            placeholders(photos.len())
        );
        let mut query = query(&sql);
        for id in &photos {
            query = query.bind(*id);
        }
        for row in query.fetch_all(pool).await.map_err(db_error)? {
            memberships
                .entry(row.get("photo_id"))
                .or_default()
                .push(AlbumMembership {
                    album_id: LinkId::new(row.get::<String, _>("album_id")),
                    name_hash: row.get("name_hash"),
                    content_hash: row.get("content_hash"),
                    added_at: UnixTime(row.get("added_at")),
                });
        }
    }

    for link in links.iter_mut() {
        if let Some(folder) = link.folder.as_mut() {
            folder.album = properties.remove(link.id.as_str());
        }
        if let Some(photo) = link.file.as_mut().and_then(|f| f.photo.as_mut()) {
            photo.albums = memberships.remove(link.id.as_str()).unwrap_or_default();
        }
    }
    Ok(())
}

/// The photos of `ids` that are in `album`.
async fn members(tx: &mut Tx, album: &LinkId, ids: &[&str]) -> Result<HashSet<String>> {
    if ids.is_empty() {
        return Ok(HashSet::new());
    }
    let sql = format!(
        "SELECT photo_id FROM album_photos WHERE album_id = ? AND photo_id IN ({})",
        placeholders(ids.len())
    );
    let mut query = query_scalar(&sql).bind(album.as_str());
    for id in ids {
        query = query.bind(*id);
    }
    let found: Vec<String> = query.fetch_all(&mut **tx).await.map_err(db_error)?;
    Ok(found.into_iter().collect())
}

/// Whether `photo` is an active photo of `volume`, and its main photo.
async fn photo_row(
    tx: &mut Tx,
    volume: &VolumeId,
    photo: &LinkId,
) -> Result<Option<Option<String>>> {
    let row = query(
        "SELECT photos.main_photo_link_id FROM photos JOIN links ON links.id = photos.link_id \
         WHERE photos.link_id = ? AND photos.volume_id = ? AND links.state = 1",
    )
    .bind(photo.as_str())
    .bind(volume.as_str())
    .fetch_optional(&mut **tx)
    .await
    .map_err(db_error)?;
    Ok(row.map(|row| row.get("main_photo_link_id")))
}

#[async_trait]
impl AlbumStore for SqlStore {
    async fn create_album(
        &self,
        volume: &VolumeId,
        id: &LinkId,
        album: &NewAlbum,
        now: UnixTime,
    ) -> Result<()> {
        let mut tx = self.write_volumes(&[volume]).await?;
        let root: String = query_scalar("SELECT root_link_id FROM volumes WHERE id = ?")
            .bind(volume.as_str())
            .fetch_optional(&mut *tx)
            .await
            .map_err(db_error)?
            .ok_or(Error::NotFound("volume"))?;
        let link = Link {
            id: id.clone(),
            volume_id: volume.clone(),
            parent_id: Some(LinkId::new(root)),
            kind: LinkType::Album,
            state: LinkState::Active,
            created_at: now,
            modified_at: now,
            trashed_at: None,
            name: album.name.clone(),
            name_hash: Some(album.name_hash.clone()),
            node_key: album.node_key.clone(),
            node_passphrase: album.node_passphrase.clone(),
            node_passphrase_signature: album.node_passphrase_signature.clone(),
            signature_email: Some(album.signature_email.clone()),
            name_signature_email: Some(album.signature_email.clone()),
            folder: Some(FolderProperties {
                node_hash_key: album.node_hash_key.clone(),
                xattr: album.xattr.clone(),
                album: None,
            }),
            file: None,
        };
        insert_link(&mut tx, &link).await?;
        query(
            "INSERT INTO albums (link_id, volume_id, locked, last_activity_at) VALUES (?, ?, ?, ?)",
        )
        .bind(id.as_str())
        .bind(volume.as_str())
        .bind(flag(album.locked))
        .bind(now.0)
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
        record_event(&mut tx, volume, EventType::Create, id, now).await?;
        tx.commit().await.map_err(db_error)
    }

    async fn albums(
        &self,
        volume: &VolumeId,
        anchor: Option<&LinkId>,
        limit: usize,
        hidden: bool,
    ) -> Result<(Vec<AlbumSummary>, bool)> {
        let after: i64 = match anchor {
            None => 0,
            Some(anchor) => query_scalar("SELECT seq FROM links WHERE id = ? AND volume_id = ?")
                .bind(anchor.as_str())
                .bind(volume.as_str())
                .fetch_optional(&self.pool)
                .await
                .map_err(db_error)?
                .ok_or(Error::NotFound("album"))?,
        };
        let rows = query(&format!(
            "SELECT albums.link_id, albums.locked, albums.hidden, albums.cover_link_id, \
             albums.last_activity_at, {PHOTO_COUNT} AS photo_count FROM albums \
             JOIN links ON links.id = albums.link_id \
             WHERE albums.volume_id = ? AND links.state = 1 AND albums.hidden = ? \
             AND links.seq > ? ORDER BY links.seq LIMIT ?"
        ))
        .bind(volume.as_str())
        .bind(flag(hidden))
        .bind(after)
        .bind(i64::try_from(limit + 1).unwrap_or(i64::MAX))
        .fetch_all(&self.pool)
        .await
        .map_err(db_error)?;
        let more = rows.len() > limit;
        Ok((
            rows.iter()
                .take(limit)
                .map(|row| AlbumSummary {
                    link_id: LinkId::new(row.get::<String, _>("link_id")),
                    properties: properties_from_row(row),
                })
                .collect(),
            more,
        ))
    }

    async fn update_album(
        &self,
        volume: &VolumeId,
        album: &LinkId,
        update: &AlbumUpdate,
        now: UnixTime,
    ) -> Result<()> {
        let mut tx = self.write_volumes(&[volume]).await?;
        let link = active_album(&mut tx, volume, album).await?;
        if let Some(cover) = &update.cover_link_id {
            if members(&mut tx, album, &[cover.as_str()]).await?.is_empty() {
                return Err(Error::NotFound("photo in the album"));
            }
            query("UPDATE albums SET cover_link_id = ? WHERE link_id = ?")
                .bind(cover.as_str())
                .bind(album.as_str())
                .execute(&mut *tx)
                .await
                .map_err(db_error)?;
        }
        if let Some(rename) = &update.rename {
            if let Some(original) = &rename.original_hash
                && link.name_hash.as_deref() != Some(original.as_str())
            {
                return Err(Error::StaleState(
                    "the album changed since it was read; fetch it again".into(),
                ));
            }
            query(
                "UPDATE links SET name = ?, name_hash = ?, name_signature_email = ? WHERE id = ?",
            )
            .bind(&rename.name)
            .bind(&rename.name_hash)
            .bind(&rename.name_signature_email)
            .bind(album.as_str())
            .execute(&mut *tx)
            .await
            .map_err(db_error)?;
        }
        if let Some(xattr) = &update.xattr {
            query("UPDATE links SET xattr = ? WHERE id = ?")
                .bind(xattr)
                .bind(album.as_str())
                .execute(&mut *tx)
                .await
                .map_err(db_error)?;
        }
        record_event(&mut tx, volume, EventType::UpdateMetadata, album, now).await?;
        tx.commit().await.map_err(db_error)
    }

    async fn set_album_hidden(
        &self,
        volume: &VolumeId,
        album: &LinkId,
        hidden: bool,
        skip_blocked: bool,
        now: UnixTime,
    ) -> Result<Vec<SkippedPhoto>> {
        let mut tx = self.write_volumes(&[volume]).await?;
        active_album(&mut tx, volume, album).await?;
        let current: i64 = query_scalar("SELECT hidden FROM albums WHERE link_id = ?")
            .bind(album.as_str())
            .fetch_one(&mut *tx)
            .await
            .map_err(db_error)?;
        if (current != 0) == hidden {
            return Ok(Vec::new());
        }
        // Its photos: those added to it, and those that live in it.
        let photos: Vec<String> = query_scalar(
            "SELECT album_photos.photo_id FROM album_photos \
             JOIN links ON links.id = album_photos.photo_id \
             WHERE album_photos.album_id = ? AND links.state IN (1, 2) \
             UNION SELECT id FROM links WHERE parent_id = ? AND state IN (1, 2)",
        )
        .bind(album.as_str())
        .bind(album.as_str())
        .fetch_all(&mut *tx)
        .await
        .map_err(db_error)?;
        let mut photos: Vec<LinkId> = photos.into_iter().map(LinkId::new).collect();
        let mut skipped = Vec::new();
        if hidden {
            if is_shared(&mut tx, album).await? {
                return Err(Error::IncompatibleState(
                    "a shared album cannot be hidden; stop sharing it first".into(),
                ));
            }
            let mut kept = Vec::with_capacity(photos.len());
            for photo in photos {
                if !is_shared(&mut tx, &photo).await? {
                    kept.push(photo);
                } else if skip_blocked && !lives_in(&mut tx, &photo, album).await? {
                    leave_album(&mut tx, album, &photo).await?;
                    skipped.push(SkippedPhoto {
                        link_id: photo,
                        reason: HideBlock::Shared,
                    });
                } else {
                    return Err(Error::IncompatibleState(
                        "a photo of the album is shared; stop sharing it first".into(),
                    ));
                }
            }
            photos = kept;
        }
        let mut was = Vec::with_capacity(photos.len());
        for photo in &photos {
            was.push(is_hidden(&mut tx, photo).await?);
        }
        query("UPDATE albums SET hidden = ? WHERE link_id = ?")
            .bind(flag(hidden))
            .bind(album.as_str())
            .execute(&mut *tx)
            .await
            .map_err(db_error)?;
        for (photo, was_hidden) in photos.iter().zip(was) {
            if !(hidden && skip_blocked) || lives_in(&mut tx, photo, album).await? {
                settle(&mut tx, volume, photo, was_hidden, now).await?;
                continue;
            }
            // Undo a photo that cannot move, and only that photo.
            savepoint(&mut tx, "SAVEPOINT hide_photo").await?;
            let reason = match settle(&mut tx, volume, photo, was_hidden, now).await {
                Ok(()) => None,
                Err(Error::NameConflict(_)) => Some(HideBlock::NameConflict),
                Err(Error::IncompatibleState(_)) => Some(HideBlock::NoTimelineName),
                Err(error) => return Err(error),
            };
            if let Some(reason) = reason {
                savepoint(&mut tx, "ROLLBACK TO SAVEPOINT hide_photo").await?;
                leave_album(&mut tx, album, photo).await?;
                skipped.push(SkippedPhoto {
                    link_id: photo.clone(),
                    reason,
                });
            }
            savepoint(&mut tx, "RELEASE SAVEPOINT hide_photo").await?;
        }
        if !skipped.is_empty() {
            touch(&mut tx, volume, album, now).await?;
        }
        // Clients that never saw a hidden album learn of it as new.
        let kind = if hidden {
            EventType::Update
        } else {
            EventType::Create
        };
        record_event(&mut tx, volume, kind, album, now).await?;
        tx.commit().await.map_err(db_error)?;
        Ok(skipped)
    }

    async fn delete_album(
        &self,
        volume: &VolumeId,
        album: &LinkId,
        delete_photos: bool,
        now: UnixTime,
    ) -> Result<()> {
        let mut tx = self.write_volumes(&[volume]).await?;
        link_in(&mut tx, volume, album)
            .await?
            .filter(|l| l.kind == LinkType::Album)
            .ok_or(Error::NotFound("album"))?;
        // A hidden album's photos live in it, and kept their timeline
        // entries: they go back to the timeline, or to another hidden
        // album that holds them, as if each was taken out of this one.
        let hidden: Option<i64> = query_scalar("SELECT hidden FROM albums WHERE link_id = ?")
            .bind(album.as_str())
            .fetch_optional(&mut *tx)
            .await
            .map_err(db_error)?;
        if hidden == Some(1) && !delete_photos {
            let photos: Vec<String> = query_scalar(
                "SELECT album_photos.photo_id FROM album_photos \
                 JOIN links ON links.id = album_photos.photo_id \
                 WHERE album_photos.album_id = ? AND links.state IN (1, 2) \
                 UNION SELECT id FROM links WHERE parent_id = ? AND state IN (1, 2)",
            )
            .bind(album.as_str())
            .bind(album.as_str())
            .fetch_all(&mut *tx)
            .await
            .map_err(db_error)?;
            query("DELETE FROM album_photos WHERE album_id = ?")
                .bind(album.as_str())
                .execute(&mut *tx)
                .await
                .map_err(db_error)?;
            for photo in photos {
                settle(&mut tx, volume, &LinkId::new(photo), true, now).await?;
            }
        }
        // Photos copied into the album live in it; deleting the album
        // would lose the active ones. The refusal names the main photos:
        // their related photos travel with them.
        let children: Vec<(String, i64, Option<String>)> = query_as(
            "SELECT links.id, links.state, photos.main_photo_link_id FROM links \
             LEFT JOIN photos ON photos.link_id = links.id \
             WHERE links.parent_id = ? ORDER BY links.seq",
        )
        .bind(album.as_str())
        .fetch_all(&mut *tx)
        .await
        .map_err(db_error)?;
        let active: Vec<LinkId> = children
            .iter()
            .filter(|(_, state, main)| *state == LinkState::Active as i64 && main.is_none())
            .map(|(id, _, _)| LinkId::new(id))
            .collect();
        if !active.is_empty() && !delete_photos {
            return Err(Error::AlbumHoldsOwnPhotos(active));
        }
        for (child, _, _) in &children {
            delete_subtree(&mut tx, volume, &LinkId::new(child), now).await?;
        }
        // The event reads the link, so it goes first.
        record_event(&mut tx, volume, EventType::Delete, album, now).await?;
        query("DELETE FROM links WHERE id = ? AND volume_id = ?")
            .bind(album.as_str())
            .bind(volume.as_str())
            .execute(&mut *tx)
            .await
            .map_err(db_error)?;
        tx.commit().await.map_err(db_error)
    }

    async fn add_to_album(
        &self,
        volume: &VolumeId,
        album: &LinkId,
        entries: &[AlbumEntry],
        now: UnixTime,
    ) -> Result<Vec<(LinkId, Result<()>)>> {
        let mut tx = self.write().await?;
        unlocked_album(&mut tx, volume, album).await?;
        let album_hidden = is_hidden(&mut tx, album).await?;

        let requested: HashSet<&str> = entries.iter().map(|e| e.link_id.as_str()).collect();
        let ids: Vec<&str> = requested.iter().copied().collect();
        let already = members(&mut tx, album, &ids).await?;

        // Check every entry before writing, so a main photo that fails takes
        // its related photos in the request down with it.
        let mut checks: Vec<Result<()>> = Vec::with_capacity(entries.len());
        let mut mains: HashMap<&str, Option<String>> = HashMap::new();
        for entry in entries {
            let check = match photo_row(&mut tx, volume, &entry.link_id).await? {
                None => Err(Error::NotFound("photo")),
                Some(_) if already.contains(entry.link_id.as_str()) => {
                    Err(Error::AlreadyExists("the photo in this album".into()))
                }
                Some(_) if !album_hidden && is_hidden(&mut tx, &entry.link_id).await? => {
                    Err(Error::IncompatibleState(
                        "a hidden photo can only be added to hidden albums".into(),
                    ))
                }
                Some(_) if album_hidden && is_shared(&mut tx, &entry.link_id).await? => {
                    Err(Error::IncompatibleState(
                        "a shared photo cannot be hidden; stop sharing it first".into(),
                    ))
                }
                Some(main) => {
                    mains.insert(entry.link_id.as_str(), main);
                    Ok(())
                }
            };
            checks.push(check);
        }
        for (entry, check) in entries.iter().zip(checks.iter_mut()) {
            if check.is_err() || mains.get(entry.link_id.as_str()) != Some(&None) {
                continue;
            }
            let related: Vec<String> = query_scalar(
                "SELECT photos.link_id FROM photos JOIN links ON links.id = photos.link_id \
                 WHERE photos.main_photo_link_id = ? AND links.state = 1 \
                 AND photos.link_id NOT IN \
                   (SELECT photo_id FROM album_photos WHERE album_id = ?) \
                 ORDER BY links.seq",
            )
            .bind(entry.link_id.as_str())
            .bind(album.as_str())
            .fetch_all(&mut *tx)
            .await
            .map_err(db_error)?;
            let missing: Vec<LinkId> = related
                .into_iter()
                .filter(|id| !requested.contains(id.as_str()))
                .map(LinkId::new)
                .collect();
            if !missing.is_empty() {
                *check = Err(Error::MissingRelatedPhotos(missing));
            }
        }
        let failed_mains: HashSet<&str> = entries
            .iter()
            .zip(&checks)
            .filter(|(e, c)| c.is_err() && mains.get(e.link_id.as_str()) == Some(&None))
            .map(|(e, _)| e.link_id.as_str())
            .collect();

        let mut outcomes = Vec::with_capacity(entries.len());
        let mut added = false;
        for (entry, check) in entries.iter().zip(checks) {
            let main = mains.get(entry.link_id.as_str()).cloned().flatten();
            let outcome = match check {
                Ok(()) if main.as_deref().is_some_and(|m| failed_mains.contains(m)) => Err(
                    Error::IncompatibleState("its main photo could not be added".into()),
                ),
                Ok(()) => {
                    let was_hidden = is_hidden(&mut tx, &entry.link_id).await?;
                    insert_entry(&mut tx, album, entry, now).await?;
                    if album_hidden {
                        settle(&mut tx, volume, &entry.link_id, was_hidden, now).await?;
                    }
                    added = true;
                    Ok(())
                }
                Err(error) => Err(error),
            };
            outcomes.push((entry.link_id.clone(), outcome));
        }
        if added {
            touch(&mut tx, volume, album, now).await?;
        }
        tx.commit().await.map_err(db_error)?;
        Ok(outcomes)
    }

    async fn remove_from_album(
        &self,
        volume: &VolumeId,
        album: &LinkId,
        photos: &[LinkId],
        now: UnixTime,
    ) -> Result<Vec<(LinkId, Result<()>)>> {
        let mut tx = self.write_volumes(&[volume]).await?;
        active_album(&mut tx, volume, album).await?;
        let mut outcomes = Vec::with_capacity(photos.len());
        let mut removed = false;
        for photo in photos {
            let was_hidden = is_hidden(&mut tx, photo).await?;
            let gone = query("DELETE FROM album_photos WHERE album_id = ? AND photo_id = ?")
                .bind(album.as_str())
                .bind(photo.as_str())
                .execute(&mut *tx)
                .await
                .map_err(db_error)?
                .rows_affected();
            outcomes.push((
                photo.clone(),
                if gone == 0 {
                    Err(Error::NotFound("photo in the album"))
                } else {
                    removed = true;
                    settle(&mut tx, volume, photo, was_hidden, now).await?;
                    Ok(())
                },
            ));
        }
        if removed {
            query(
                "UPDATE albums SET cover_link_id = NULL WHERE link_id = ? AND cover_link_id \
                 NOT IN (SELECT photo_id FROM album_photos WHERE album_id = ?)",
            )
            .bind(album.as_str())
            .bind(album.as_str())
            .execute(&mut *tx)
            .await
            .map_err(db_error)?;
            touch(&mut tx, volume, album, now).await?;
        }
        tx.commit().await.map_err(db_error)?;
        Ok(outcomes)
    }

    async fn album_photos(
        &self,
        volume: &VolumeId,
        album: &LinkId,
        query: &AlbumQuery,
    ) -> Result<(Vec<AlbumPhoto>, bool)> {
        let exists: Option<i64> = query_scalar(
            "SELECT 1 FROM albums JOIN links ON links.id = albums.link_id \
             WHERE albums.link_id = ? AND albums.volume_id = ? AND links.state = 1",
        )
        .bind(album.as_str())
        .bind(volume.as_str())
        .fetch_optional(&self.pool)
        .await
        .map_err(db_error)?;
        if exists.is_none() {
            return Err(Error::NotFound("album"));
        }

        let key = match query.sort {
            AlbumSort::Captured => "photos.capture_time",
            AlbumSort::Added => "album_photos.added_at",
        };
        let anchor = match &query.after {
            None => None,
            Some(after) => {
                let row = crate::sql::query(&format!(
                    "SELECT {key} AS key, album_photos.seq FROM album_photos \
                     JOIN photos ON photos.link_id = album_photos.photo_id \
                     WHERE album_photos.album_id = ? AND album_photos.photo_id = ?"
                ))
                .bind(album.as_str())
                .bind(after.as_str())
                .fetch_optional(&self.pool)
                .await
                .map_err(db_error)?
                .ok_or(Error::NotFound("photo in the album"))?;
                Some((row.get::<i64, _>("key"), row.get::<i64, _>("seq")))
            }
        };
        let (order, compare) = if query.descending {
            ("DESC", "<")
        } else {
            ("ASC", ">")
        };
        // A related photo is listed with its main photo when that is in the
        // album too, and on its own otherwise.
        let mut sql = String::from(
            "SELECT album_photos.photo_id, album_photos.name_hash, album_photos.content_hash, \
             album_photos.added_at, photos.capture_time, \
             CASE WHEN links.parent_id = album_photos.album_id THEN 1 ELSE 0 END AS child_of_album FROM album_photos \
             JOIN photos ON photos.link_id = album_photos.photo_id \
             JOIN links ON links.id = album_photos.photo_id \
             WHERE album_photos.album_id = ? AND links.state = 1 \
             AND (photos.main_photo_link_id IS NULL OR photos.main_photo_link_id NOT IN \
               (SELECT photo_id FROM album_photos AS m WHERE m.album_id = album_photos.album_id))",
        );
        if query.tag.is_some() {
            sql.push_str(
                " AND EXISTS (SELECT 1 FROM photo_tags \
                 WHERE photo_tags.link_id = album_photos.photo_id AND photo_tags.tag = ?)",
            );
        }
        if anchor.is_some() {
            sql.push_str(&format!(" AND ({key}, album_photos.seq) {compare} (?, ?)"));
        }
        sql.push_str(&format!(
            " ORDER BY {key} {order}, album_photos.seq {order} LIMIT ?"
        ));
        let mut q = crate::sql::query(&sql).bind(album.as_str());
        if let Some(tag) = query.tag {
            q = q.bind(i64::from(tag.get()));
        }
        if let Some((key, seq)) = anchor {
            q = q.bind(key).bind(seq);
        }
        let rows = q
            .bind(i64::try_from(query.limit + 1).unwrap_or(i64::MAX))
            .fetch_all(&self.pool)
            .await
            .map_err(db_error)?;
        let more = rows.len() > query.limit;
        let rows = &rows[..rows.len().min(query.limit)];

        let ids: Vec<&str> = rows.iter().map(|row| row.get("photo_id")).collect();
        let mut tags = album_tags(&self.pool, &ids).await?;
        let mut related = album_related(&self.pool, album, &ids).await?;
        Ok((
            rows.iter()
                .map(|row| {
                    let id: String = row.get("photo_id");
                    AlbumPhoto {
                        capture_time: UnixTime(row.get("capture_time")),
                        name_hash: row.get("name_hash"),
                        content_hash: row.get("content_hash"),
                        added_at: UnixTime(row.get("added_at")),
                        tags: tags.remove(&id).unwrap_or_default(),
                        related: related.remove(&id).unwrap_or_default(),
                        child_of_album: flag_of(row, "child_of_album"),
                        link_id: LinkId::new(id),
                    }
                })
                .collect(),
            more,
        ))
    }
}

async fn album_tags(pool: &AnyPool, ids: &[&str]) -> Result<HashMap<String, Vec<PhotoTag>>> {
    let mut tags: HashMap<String, Vec<PhotoTag>> = HashMap::new();
    if ids.is_empty() {
        return Ok(tags);
    }
    let sql = format!(
        "SELECT link_id, tag FROM photo_tags WHERE link_id IN ({}) ORDER BY link_id, tag",
        placeholders(ids.len())
    );
    let mut query = query(&sql);
    for id in ids {
        query = query.bind(*id);
    }
    for row in query.fetch_all(pool).await.map_err(db_error)? {
        let raw: i64 = row.get("tag");
        tags.entry(row.get("link_id"))
            .or_default()
            .push(PhotoTag::new(raw).ok_or_else(|| corrupt("photo tag", raw))?);
    }
    Ok(tags)
}

/// Related photos in `album` of each of `mains`, hashed under the album key.
async fn album_related(
    pool: &AnyPool,
    album: &LinkId,
    mains: &[&str],
) -> Result<HashMap<String, Vec<RelatedPhoto>>> {
    let mut related: HashMap<String, Vec<RelatedPhoto>> = HashMap::new();
    if mains.is_empty() {
        return Ok(related);
    }
    let sql = format!(
        "SELECT album_photos.photo_id, photos.main_photo_link_id, photos.capture_time, \
         album_photos.name_hash, album_photos.content_hash FROM album_photos \
         JOIN photos ON photos.link_id = album_photos.photo_id \
         JOIN links ON links.id = album_photos.photo_id \
         WHERE album_photos.album_id = ? AND links.state = 1 \
         AND photos.main_photo_link_id IN ({}) ORDER BY album_photos.seq",
        placeholders(mains.len())
    );
    let mut query = query(&sql).bind(album.as_str());
    for id in mains {
        query = query.bind(*id);
    }
    for row in query.fetch_all(pool).await.map_err(db_error)? {
        related
            .entry(row.get("main_photo_link_id"))
            .or_default()
            .push(RelatedPhoto {
                link_id: LinkId::new(row.get::<String, _>("photo_id")),
                capture_time: UnixTime(row.get("capture_time")),
                name_hash: row.get("name_hash"),
                content_hash: row.get("content_hash"),
            });
    }
    Ok(related)
}

#[cfg(test)]
mod tests;
