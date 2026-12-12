//! [`PhotoStore`] over SQL, and the photo half of sealing.

use std::collections::{HashMap, HashSet};

use async_trait::async_trait;
use psh_domain::ids::{LinkId, RevisionId, VolumeId};
use psh_domain::model::drive::{
    AlbumEntry, Copy, EventType, Link, LinkState, LinkType, PhotoAttributes, PhotoCopy,
    PhotoDuplicate, PhotoProperties, PhotoTag, PhotoTransfer, RelatedPhoto, TimelinePhoto,
    TimelineQuery,
};
use psh_domain::ports::PhotoStore;
use psh_domain::time::UnixTime;
use psh_domain::{Error, Result};
use sqlx::{AnyPool, Row};

use crate::drive::{
    Tx, corrupt, ensure_name_free, link_in, link_state, placeholders, record_event, target_folder,
};
use crate::files::{copy_active_revision, insert_link_copy};
use crate::sql::{query, query_scalar};
use crate::{SqlStore, db_error};

fn tag(raw: i64) -> Result<PhotoTag> {
    PhotoTag::new(raw).ok_or_else(|| corrupt("photo tag", raw))
}

/// Record a photo's attributes as part of sealing one of its revisions.
pub(crate) async fn record_photo(
    tx: &mut Tx,
    volume: &VolumeId,
    link: &LinkId,
    photo: &PhotoAttributes,
) -> Result<()> {
    if let Some(main) = &photo.main_photo_link_id {
        if main == link {
            return Err(Error::invalid("a photo cannot be its own main photo"));
        }
        let main_link = link_in(tx, volume, main)
            .await?
            .filter(|l| l.kind == LinkType::File)
            .ok_or(Error::NotFound("main photo"))?;
        let main_of_main: Option<Option<String>> =
            query_scalar("SELECT main_photo_link_id FROM photos WHERE link_id = ?")
                .bind(main_link.id.as_str())
                .fetch_optional(&mut **tx)
                .await
                .map_err(db_error)?;
        match main_of_main {
            None => return Err(Error::NotFound("main photo")),
            Some(Some(_)) => {
                return Err(Error::IncompatibleState(
                    "the main photo is itself a related photo".into(),
                ));
            }
            Some(None) => {}
        }
        let has_related: Option<i64> =
            query_scalar("SELECT 1 FROM photos WHERE main_photo_link_id = ? LIMIT 1")
                .bind(link.as_str())
                .fetch_optional(&mut **tx)
                .await
                .map_err(db_error)?;
        if has_related.is_some() {
            return Err(Error::IncompatibleState(
                "a photo with related photos cannot become a related photo".into(),
            ));
        }
    }

    query(
        "INSERT INTO photos (link_id, volume_id, capture_time, content_hash, main_photo_link_id) \
         VALUES (?, ?, ?, ?, ?) ON CONFLICT (link_id) DO UPDATE SET \
         capture_time = excluded.capture_time, content_hash = excluded.content_hash, \
         main_photo_link_id = excluded.main_photo_link_id",
    )
    .bind(link.as_str())
    .bind(volume.as_str())
    .bind(photo.capture_time.0)
    .bind(&photo.content_hash)
    .bind(photo.main_photo_link_id.as_ref().map(LinkId::as_str))
    .execute(&mut **tx)
    .await
    .map_err(db_error)?;
    for tag in &photo.tags {
        query("INSERT INTO photo_tags (link_id, tag) VALUES (?, ?) ON CONFLICT DO NOTHING")
            .bind(link.as_str())
            .bind(i64::from(tag.get()))
            .execute(&mut **tx)
            .await
            .map_err(db_error)?;
    }
    Ok(())
}

/// Active related photos of `main`, in upload order.
async fn related_ids(tx: &mut Tx, main: &str) -> Result<Vec<String>> {
    query_scalar(
        "SELECT photos.link_id FROM photos JOIN links ON links.id = photos.link_id \
         WHERE photos.main_photo_link_id = ? AND links.state = 1 ORDER BY links.seq",
    )
    .bind(main)
    .fetch_all(&mut **tx)
    .await
    .map_err(db_error)
}

/// Insert the photo row of `copy`, a copy of photo `from`, with its tags
/// but for the favorite: that one belongs to whoever set it.
async fn copy_photo_row(
    tx: &mut Tx,
    from: &LinkId,
    copy: &LinkId,
    volume: &VolumeId,
    content_hash: &str,
    main: Option<&LinkId>,
) -> Result<()> {
    query(
        "INSERT INTO photos (link_id, volume_id, capture_time, content_hash, main_photo_link_id) \
         SELECT ?, ?, capture_time, ?, ? FROM photos WHERE link_id = ?",
    )
    .bind(copy.as_str())
    .bind(volume.as_str())
    .bind(content_hash)
    .bind(main.map(LinkId::as_str))
    .bind(from.as_str())
    .execute(&mut **tx)
    .await
    .map_err(db_error)?;
    query(
        "INSERT INTO photo_tags (link_id, tag) SELECT ?, tag FROM photo_tags \
         WHERE link_id = ? AND tag != ?",
    )
    .bind(copy.as_str())
    .bind(from.as_str())
    .bind(i64::from(PhotoTag::FAVORITE.get()))
    .execute(&mut **tx)
    .await
    .map_err(db_error)?;
    Ok(())
}

/// Copy the main photo `original` of `volumes.0` as `new_id` under
/// `change.target_parent_id` of `volumes.1`, with its related photos, and
/// into `album` when that is the parent. The caller has checked the parent
/// and the main photo's name. Returns the space the copies take.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn copy_photo(
    tx: &mut Tx,
    original: &Link,
    (source, target): (&VolumeId, &VolumeId),
    change: &Copy,
    photo: &PhotoCopy,
    new_id: &LinkId,
    album: Option<&LinkId>,
    now: UnixTime,
) -> Result<i64> {
    let main: Option<Option<String>> =
        query_scalar("SELECT main_photo_link_id FROM photos WHERE link_id = ?")
            .bind(original.id.as_str())
            .fetch_optional(&mut **tx)
            .await
            .map_err(db_error)?;
    match main {
        None => {
            return Err(Error::IncompatibleState(
                "only a photo is copied as one".into(),
            ));
        }
        Some(Some(_)) => {
            return Err(Error::IncompatibleState(
                "a related photo is copied with its main photo".into(),
            ));
        }
        Some(None) => {}
    }
    let related = related_ids(tx, original.id.as_str()).await?;
    let sent: HashSet<&str> = photo.related.iter().map(|r| r.link_id.as_str()).collect();
    let missing: Vec<LinkId> = related
        .iter()
        .filter(|id| !sent.contains(id.as_str()))
        .map(LinkId::new)
        .collect();
    if !missing.is_empty() {
        return Err(Error::MissingRelatedPhotos(missing));
    }
    if sent.len() != photo.related.len() || sent.iter().any(|id| !related.iter().any(|r| r == id)) {
        return Err(Error::invalid(
            "RelatedPhotos must list the photo's related photos once each",
        ));
    }

    let parent = &change.target_parent_id;
    insert_link_copy(tx, original, new_id, target, parent, Some(change), now).await?;
    let mut size = copy_active_revision(tx, &original.id, new_id, now).await?;
    copy_photo_row(tx, &original.id, new_id, target, &photo.content_hash, None).await?;
    let entry = |link_id: &LinkId, naming: &Copy, content_hash: &str| AlbumEntry {
        link_id: link_id.clone(),
        name: naming.name.clone(),
        name_hash: naming.name_hash.clone(),
        name_signature_email: naming.name_signature_email.clone(),
        node_passphrase: naming.node_passphrase.clone(),
        node_passphrase_signature: naming.node_passphrase_signature.clone(),
        signature_email: naming.signature_email.clone(),
        content_hash: content_hash.to_owned(),
    };
    if let Some(album) = album {
        crate::albums::insert_entry(tx, album, &entry(new_id, change, &photo.content_hash), now)
            .await?;
    }

    for item in &photo.related {
        let link = link_in(tx, source, &item.link_id)
            .await?
            .ok_or_else(|| Error::internal("a related photo left the volume"))?;
        ensure_name_free(tx, parent, &item.name_hash, None).await?;
        let naming = Copy {
            link_id: item.link_id.clone(),
            target_parent_id: parent.clone(),
            name: item.name.clone(),
            name_hash: item.name_hash.clone(),
            node_passphrase: item.node_passphrase.clone(),
            node_passphrase_signature: None,
            signature_email: None,
            name_signature_email: change.name_signature_email.clone(),
            photo: None,
        };
        let id = LinkId::generate();
        insert_link_copy(tx, &link, &id, target, parent, Some(&naming), now).await?;
        size += copy_active_revision(tx, &link.id, &id, now).await?;
        copy_photo_row(tx, &link.id, &id, target, &item.content_hash, Some(new_id)).await?;
        if let Some(album) = album {
            crate::albums::insert_entry(tx, album, &entry(&id, &naming, &item.content_hash), now)
                .await?;
        }
        record_event(tx, target, EventType::Create, &id, now).await?;
    }
    Ok(size)
}

/// An active photo of `volume`: a file with photo attributes.
pub(crate) async fn active_photo(tx: &mut Tx, volume: &VolumeId, photo: &LinkId) -> Result<()> {
    let found: Option<i64> = query_scalar(
        "SELECT links.state FROM links JOIN photos ON photos.link_id = links.id \
         WHERE links.id = ? AND links.volume_id = ?",
    )
    .bind(photo.as_str())
    .bind(volume.as_str())
    .fetch_optional(&mut **tx)
    .await
    .map_err(db_error)?;
    match found {
        None => Err(Error::NotFound("photo")),
        Some(state) if state == LinkState::Active as i64 => Ok(()),
        Some(_) => Err(Error::IncompatibleState("the photo is not active".into())),
    }
}

/// Tags of each of `ids`, ascending.
async fn tags_of(pool: &AnyPool, ids: &[&str]) -> Result<HashMap<String, Vec<PhotoTag>>> {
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
        tags.entry(row.get("link_id"))
            .or_default()
            .push(tag(row.get("tag"))?);
    }
    Ok(tags)
}

/// Active related photos of each of `mains`, in upload order.
async fn related_of(pool: &AnyPool, mains: &[&str]) -> Result<HashMap<String, Vec<RelatedPhoto>>> {
    let mut related: HashMap<String, Vec<RelatedPhoto>> = HashMap::new();
    if mains.is_empty() {
        return Ok(related);
    }
    let sql = format!(
        "SELECT photos.link_id, photos.main_photo_link_id, photos.capture_time, \
         photos.content_hash, links.name_hash FROM photos \
         JOIN links ON links.id = photos.link_id \
         WHERE links.state = 1 AND photos.main_photo_link_id IN ({}) ORDER BY links.seq",
        placeholders(mains.len())
    );
    let mut query = query(&sql);
    for id in mains {
        query = query.bind(*id);
    }
    for row in query.fetch_all(pool).await.map_err(db_error)? {
        related
            .entry(row.get("main_photo_link_id"))
            .or_default()
            .push(RelatedPhoto {
                link_id: LinkId::new(row.get::<String, _>("link_id")),
                capture_time: UnixTime(row.get("capture_time")),
                name_hash: row
                    .get::<Option<String>, _>("name_hash")
                    .unwrap_or_default(),
                content_hash: row.get("content_hash"),
            });
    }
    Ok(related)
}

/// Fill in the photo properties of the files among `links`.
pub(crate) async fn attach_photo_state(pool: &AnyPool, links: &mut [Link]) -> Result<()> {
    let files: Vec<&str> = links
        .iter()
        .filter(|link| link.kind == LinkType::File)
        .map(|link| link.id.as_str())
        .collect();
    if files.is_empty() {
        return Ok(());
    }
    let sql = format!(
        "SELECT link_id, capture_time, content_hash, main_photo_link_id FROM photos \
         WHERE link_id IN ({})",
        placeholders(files.len())
    );
    let mut query = query(&sql);
    for id in &files {
        query = query.bind(*id);
    }
    let rows = query.fetch_all(pool).await.map_err(db_error)?;
    if rows.is_empty() {
        return Ok(());
    }
    let photo_ids: Vec<&str> = rows.iter().map(|row| row.get("link_id")).collect();
    let mut tags = tags_of(pool, &photo_ids).await?;
    let mut related = related_of(pool, &photo_ids).await?;

    let mut photos: HashMap<String, PhotoProperties> = HashMap::new();
    for row in &rows {
        let id: String = row.get("link_id");
        let properties = PhotoProperties {
            capture_time: UnixTime(row.get("capture_time")),
            content_hash: row.get("content_hash"),
            main_photo_link_id: row
                .get::<Option<String>, _>("main_photo_link_id")
                .map(LinkId::new),
            related_photo_link_ids: related
                .remove(&id)
                .unwrap_or_default()
                .into_iter()
                .map(|r| r.link_id)
                .collect(),
            tags: tags.remove(&id).unwrap_or_default(),
            // Filled in by `albums::attach_album_state`.
            albums: Vec::new(),
        };
        photos.insert(id, properties);
    }
    for link in links.iter_mut() {
        if let Some(file) = link.file.as_mut() {
            file.photo = photos.remove(link.id.as_str());
        }
    }
    Ok(())
}

#[async_trait]
impl PhotoStore for SqlStore {
    async fn timeline(
        &self,
        volume: &VolumeId,
        query: &TimelineQuery,
    ) -> Result<Vec<TimelinePhoto>> {
        // Position of the anchor: (capture time, upload order). Trashed
        // photos keep their row, so an anchor trashed between two pages
        // still works.
        let anchor = match &query.after {
            None => None,
            Some(after) => {
                let row = crate::sql::query(
                    "SELECT photos.capture_time, links.seq FROM photos \
                     JOIN links ON links.id = photos.link_id \
                     WHERE photos.link_id = ? AND photos.volume_id = ?",
                )
                .bind(after.as_str())
                .bind(volume.as_str())
                .fetch_optional(&self.pool)
                .await
                .map_err(db_error)?
                .ok_or(Error::NotFound("photo"))?;
                Some((row.get::<i64, _>("capture_time"), row.get::<i64, _>("seq")))
            }
        };

        let (order, compare) = if query.descending {
            ("DESC", "<")
        } else {
            ("ASC", ">")
        };
        let mut sql = String::from(
            "SELECT photos.link_id, photos.capture_time, photos.content_hash, links.name_hash \
             FROM photos JOIN links ON links.id = photos.link_id \
             WHERE photos.volume_id = ? AND links.state = 1 \
             AND photos.main_photo_link_id IS NULL \
             AND links.parent_id = (SELECT root_link_id FROM volumes WHERE id = photos.volume_id)",
        );
        if query.min_capture_time.is_some() {
            sql.push_str(" AND photos.capture_time >= ?");
        }
        if query.tag.is_some() {
            sql.push_str(
                " AND EXISTS (SELECT 1 FROM photo_tags \
                 WHERE photo_tags.link_id = photos.link_id AND photo_tags.tag = ?)",
            );
        }
        if anchor.is_some() {
            sql.push_str(&format!(
                " AND (photos.capture_time, links.seq) {compare} (?, ?)"
            ));
        }
        sql.push_str(&format!(
            " ORDER BY photos.capture_time {order}, links.seq {order} LIMIT ?"
        ));

        let mut q = crate::sql::query(&sql).bind(volume.as_str());
        if let Some(min) = query.min_capture_time {
            q = q.bind(min.0);
        }
        if let Some(tag) = query.tag {
            q = q.bind(i64::from(tag.get()));
        }
        if let Some((time, seq)) = anchor {
            q = q.bind(time).bind(seq);
        }
        let rows = q
            .bind(i64::try_from(query.limit).unwrap_or(i64::MAX))
            .fetch_all(&self.pool)
            .await
            .map_err(db_error)?;

        let ids: Vec<&str> = rows.iter().map(|row| row.get("link_id")).collect();
        let mut tags = tags_of(&self.pool, &ids).await?;
        let mut related = related_of(&self.pool, &ids).await?;
        Ok(rows
            .iter()
            .map(|row| {
                let id: String = row.get("link_id");
                TimelinePhoto {
                    capture_time: UnixTime(row.get("capture_time")),
                    name_hash: row
                        .get::<Option<String>, _>("name_hash")
                        .unwrap_or_default(),
                    content_hash: row.get("content_hash"),
                    tags: tags.remove(&id).unwrap_or_default(),
                    related: related.remove(&id).unwrap_or_default(),
                    link_id: LinkId::new(id),
                }
            })
            .collect())
    }

    async fn add_tags(
        &self,
        volume: &VolumeId,
        photo: &LinkId,
        tags: &[PhotoTag],
        now: UnixTime,
    ) -> Result<()> {
        let mut tx = self.write_volumes(&[volume]).await?;
        active_photo(&mut tx, volume, photo).await?;
        for tag in tags {
            let added =
                query("INSERT INTO photo_tags (link_id, tag) VALUES (?, ?) ON CONFLICT DO NOTHING")
                    .bind(photo.as_str())
                    .bind(i64::from(tag.get()))
                    .execute(&mut *tx)
                    .await
                    .map_err(db_error)?
                    .rows_affected();
            if added == 0 {
                return Err(Error::AlreadyExists(format!("tag {}", tag.get())));
            }
        }
        record_event(&mut tx, volume, EventType::UpdateMetadata, photo, now).await?;
        tx.commit().await.map_err(db_error)
    }

    async fn set_capture_time(
        &self,
        volume: &VolumeId,
        photo: &LinkId,
        capture_time: UnixTime,
        now: UnixTime,
    ) -> Result<()> {
        let mut tx = self.write_volumes(&[volume]).await?;
        active_photo(&mut tx, volume, photo).await?;
        query("UPDATE photos SET capture_time = ? WHERE link_id = ?")
            .bind(capture_time.0)
            .bind(photo.as_str())
            .execute(&mut *tx)
            .await
            .map_err(db_error)?;
        record_event(&mut tx, volume, EventType::UpdateMetadata, photo, now).await?;
        tx.commit().await.map_err(db_error)
    }

    async fn remove_tags(
        &self,
        volume: &VolumeId,
        photo: &LinkId,
        tags: &[PhotoTag],
        now: UnixTime,
    ) -> Result<()> {
        let mut tx = self.write_volumes(&[volume]).await?;
        active_photo(&mut tx, volume, photo).await?;
        for tag in tags {
            query("DELETE FROM photo_tags WHERE link_id = ? AND tag = ?")
                .bind(photo.as_str())
                .bind(i64::from(tag.get()))
                .execute(&mut *tx)
                .await
                .map_err(db_error)?;
        }
        record_event(&mut tx, volume, EventType::UpdateMetadata, photo, now).await?;
        tx.commit().await.map_err(db_error)
    }

    async fn favorite(
        &self,
        volume: &VolumeId,
        photo: &LinkId,
        now: UnixTime,
    ) -> Result<Vec<LinkId>> {
        let mut tx = self.write_volumes(&[volume]).await?;
        active_photo(&mut tx, volume, photo).await?;
        let main: Option<String> =
            query_scalar("SELECT main_photo_link_id FROM photos WHERE link_id = ?")
                .bind(photo.as_str())
                .fetch_one(&mut *tx)
                .await
                .map_err(db_error)?;
        if main.is_some() {
            return Err(Error::IncompatibleState(
                "favorite the main photo, not a related one".into(),
            ));
        }
        let related: Vec<String> = query_scalar(
            "SELECT photos.link_id FROM photos JOIN links ON links.id = photos.link_id \
             WHERE photos.main_photo_link_id = ? AND links.state = 1 ORDER BY links.seq",
        )
        .bind(photo.as_str())
        .fetch_all(&mut *tx)
        .await
        .map_err(db_error)?;
        let related: Vec<LinkId> = related.into_iter().map(LinkId::new).collect();
        for id in std::iter::once(photo).chain(&related) {
            query("INSERT INTO photo_tags (link_id, tag) VALUES (?, ?) ON CONFLICT DO NOTHING")
                .bind(id.as_str())
                .bind(i64::from(PhotoTag::FAVORITE.get()))
                .execute(&mut *tx)
                .await
                .map_err(db_error)?;
            record_event(&mut tx, volume, EventType::UpdateMetadata, id, now).await?;
        }
        tx.commit().await.map_err(db_error)?;
        Ok(related)
    }

    async fn duplicates(
        &self,
        volume: &VolumeId,
        name_hashes: &[String],
    ) -> Result<Vec<PhotoDuplicate>> {
        if name_hashes.is_empty() {
            return Ok(Vec::new());
        }
        // Photos live in the volume's root folder, where names are unique
        // among drafts and active links: at most one match each. A photo
        // moved into a hidden album still matches under its kept timeline
        // entry, so a backup does not upload it into the timeline again.
        let revisions = "(SELECT id FROM revisions WHERE link_id = links.id AND state = 0) \
             AS draft_id, \
             (SELECT client_uid FROM revisions WHERE link_id = links.id AND state = 0) \
             AS draft_client_uid, \
             (SELECT id FROM revisions WHERE link_id = links.id AND state = 1) AS active_id";
        let hashes = placeholders(name_hashes.len());
        let sql = format!(
            "SELECT links.id, links.name_hash, links.state, photos.content_hash, links.seq, \
             {revisions} FROM links LEFT JOIN photos ON photos.link_id = links.id \
             WHERE links.parent_id = (SELECT root_link_id FROM volumes WHERE id = ?) \
             AND links.state IN (0, 1) AND links.type = 2 AND links.name_hash IN ({hashes}) \
             UNION ALL \
             SELECT links.id, timeline_entries.name_hash, links.state, \
             timeline_entries.content_hash, links.seq, {revisions} FROM timeline_entries \
             JOIN links ON links.id = timeline_entries.photo_id \
             WHERE timeline_entries.volume_id = ? AND links.state IN (0, 1) \
             AND timeline_entries.name_hash IN ({hashes}) \
             ORDER BY seq"
        );
        let mut query = query(&sql).bind(volume.as_str());
        for hash in name_hashes {
            query = query.bind(hash);
        }
        query = query.bind(volume.as_str());
        for hash in name_hashes {
            query = query.bind(hash);
        }
        query
            .fetch_all(&self.pool)
            .await
            .map_err(db_error)?
            .iter()
            .map(|row| {
                let draft: Option<String> = row.get("draft_id");
                let active: Option<String> = row.get("active_id");
                Ok(PhotoDuplicate {
                    link_id: LinkId::new(row.get::<String, _>("id")),
                    name_hash: row
                        .get::<Option<String>, _>("name_hash")
                        .unwrap_or_default(),
                    content_hash: row.get("content_hash"),
                    state: link_state(row.get("state"))?,
                    client_uid: if draft.is_some() {
                        row.get("draft_client_uid")
                    } else {
                        None
                    },
                    revision_id: draft.or(active).map(RevisionId::new),
                })
            })
            .collect()
    }

    async fn transfer_photos(
        &self,
        volume: &VolumeId,
        parent: &LinkId,
        photos: &[PhotoTransfer],
        name_signature_email: &str,
        signature_email: Option<&str>,
        now: UnixTime,
    ) -> Result<Vec<(LinkId, Result<()>)>> {
        let mut tx = self.write().await?;
        target_folder(&mut tx, volume, parent).await?;
        let requested: HashSet<&str> = photos.iter().map(|p| p.link_id.as_str()).collect();

        // Check every photo before moving any, so a main photo that fails
        // takes its related photos in the request down with it.
        let mut checks: Vec<Result<()>> = Vec::with_capacity(photos.len());
        let mut mains: HashMap<&str, Option<String>> = HashMap::new();
        for photo in photos {
            let check = match transferable(&mut tx, volume, parent, photo).await? {
                Ok(main) => {
                    mains.insert(photo.link_id.as_str(), main);
                    Ok(())
                }
                Err(error) => Err(error),
            };
            checks.push(check);
        }
        for (photo, check) in photos.iter().zip(checks.iter_mut()) {
            if check.is_err() || mains.get(photo.link_id.as_str()) != Some(&None) {
                continue;
            }
            let missing: Vec<LinkId> = query_scalar::<String>(
                "SELECT photos.link_id FROM photos JOIN links ON links.id = photos.link_id \
                 WHERE photos.main_photo_link_id = ? AND links.state = 1 \
                 AND links.parent_id IS DISTINCT FROM ? ORDER BY links.seq",
            )
            .bind(photo.link_id.as_str())
            .bind(parent.as_str())
            .fetch_all(&mut *tx)
            .await
            .map_err(db_error)?
            .into_iter()
            .filter(|id| !requested.contains(id.as_str()))
            .map(LinkId::new)
            .collect();
            if !missing.is_empty() {
                *check = Err(Error::MissingRelatedPhotos(missing));
            }
        }
        let failed_mains: HashSet<&str> = photos
            .iter()
            .zip(&checks)
            .filter(|(p, c)| c.is_err() && mains.get(p.link_id.as_str()) == Some(&None))
            .map(|(p, _)| p.link_id.as_str())
            .collect();

        let mut outcomes = Vec::with_capacity(photos.len());
        for (photo, check) in photos.iter().zip(checks) {
            let main = mains.get(photo.link_id.as_str()).cloned().flatten();
            let outcome = match check {
                Ok(()) if main.as_deref().is_some_and(|m| failed_mains.contains(m)) => Err(
                    Error::IncompatibleState("its main photo could not be moved".into()),
                ),
                Ok(()) => {
                    match ensure_name_free(&mut tx, parent, &photo.name_hash, Some(&photo.link_id))
                        .await
                    {
                        Ok(()) => {
                            move_photo(
                                &mut tx,
                                parent,
                                photo,
                                name_signature_email,
                                signature_email,
                                now,
                            )
                            .await?;
                            record_event(&mut tx, volume, EventType::Update, &photo.link_id, now)
                                .await?;
                            Ok(())
                        }
                        Err(error) => Err(error),
                    }
                }
                Err(error) => Err(error),
            };
            outcomes.push((photo.link_id.clone(), outcome));
        }
        tx.commit().await.map_err(db_error)?;
        Ok(outcomes)
    }
}

#[cfg(test)]
mod tests;

/// Whether `photo` can move under `parent`: the outer error is the store
/// failing, the inner one this photo's outcome. Gives its main photo.
async fn transferable(
    tx: &mut Tx,
    volume: &VolumeId,
    parent: &LinkId,
    photo: &PhotoTransfer,
) -> Result<Result<Option<String>>> {
    let Some(link) = link_in(tx, volume, &photo.link_id).await? else {
        return Ok(Err(Error::NotFound("photo")));
    };
    let main: Option<Option<String>> =
        query_scalar("SELECT main_photo_link_id FROM photos WHERE link_id = ?")
            .bind(photo.link_id.as_str())
            .fetch_optional(&mut **tx)
            .await
            .map_err(db_error)?;
    let Some(main) = main else {
        return Ok(Err(Error::NotFound("photo")));
    };
    if link.state != LinkState::Active {
        return Ok(Err(Error::IncompatibleState(
            "the photo is not active".into(),
        )));
    }
    if crate::hidden::is_hidden(tx, &photo.link_id).await? {
        return Ok(Err(Error::IncompatibleState(crate::hidden::STAYS.into())));
    }
    if link.parent_id.as_ref() == Some(parent) {
        return Ok(Err(Error::IncompatibleState(
            "the photo is already there".into(),
        )));
    }
    if link.name_hash.as_deref() != Some(photo.original_hash.as_str()) {
        return Ok(Err(Error::StaleState(
            "the photo changed since it was read; fetch it again".into(),
        )));
    }
    Ok(Ok(main))
}

/// Put `photo` under `parent` with its new name, passphrase and hashes.
async fn move_photo(
    tx: &mut Tx,
    parent: &LinkId,
    photo: &PhotoTransfer,
    name_signature_email: &str,
    signature_email: Option<&str>,
    now: UnixTime,
) -> Result<()> {
    query(
        "UPDATE links SET parent_id = ?, name = ?, name_hash = ?, name_signature_email = ?, \
         node_passphrase = ?, \
         node_passphrase_signature = COALESCE(?, node_passphrase_signature), \
         signature_email = CASE WHEN ? IS NULL THEN signature_email ELSE ? END, \
         modified_at = ? WHERE id = ?",
    )
    .bind(parent.as_str())
    .bind(&photo.name)
    .bind(&photo.name_hash)
    .bind(name_signature_email)
    .bind(&photo.node_passphrase)
    .bind(&photo.node_passphrase_signature)
    .bind(&photo.node_passphrase_signature)
    .bind(signature_email)
    .bind(now.0)
    .bind(photo.link_id.as_str())
    .execute(&mut **tx)
    .await
    .map_err(db_error)?;
    query("UPDATE photos SET content_hash = ? WHERE link_id = ?")
        .bind(&photo.content_hash)
        .bind(photo.link_id.as_str())
        .execute(&mut **tx)
        .await
        .map_err(db_error)?;
    Ok(())
}
