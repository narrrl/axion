//! [`DriveStore`] over SQL.
//!
//! Writes run in [`SqlStore::write`] transactions: the write lock is taken
//! up front, so a check (does the name exist? is the parent a folder?) and the
//! write that depends on it cannot interleave with another writer.

use async_trait::async_trait;
use psh_domain::ids::RevisionId;
use psh_domain::ids::{AddressId, AddressKeyId, EventId, LinkId, ShareId, UserId, VolumeId};
use psh_domain::model::drive::{
    Conflict, Event, EventType, FileProperties, FolderProperties, HashAvailability, Link,
    LinkState, LinkType, Move, NewFolder, NewVolume, PendingHash, Rename, Share, ShareType, Volume,
    VolumeState, VolumeType,
};
use psh_domain::ports::DriveStore;
use psh_domain::time::UnixTime;
use psh_domain::{Error, Result};
use sqlx::any::AnyRow;
use sqlx::{Any, Row, Transaction};

use crate::sql::{query, query_scalar};
use crate::{SqlStore, db_error, flag_of};

pub(crate) type Tx = Transaction<'static, Any>;

const VOLUME_COLUMNS: &str =
    "id, user_id, type, state, created_at, modified_at, used_space, share_id, root_link_id";

const SHARE_COLUMNS: &str = "id, volume_id, type, root_link_id, creator_email, address_id, \
     address_key_id, key, passphrase, passphrase_signature, created_at, modified_at";

const LINK_COLUMNS: &str = "id, volume_id, parent_id, type, state, created_at, modified_at, \
     trashed_at, name, name_hash, node_key, node_passphrase, node_passphrase_signature, \
     signature_email, name_signature_email, node_hash_key, xattr, media_type, \
     content_key_packet, content_key_packet_signature";

const EVENT_COLUMNS: &str =
    "id, type, link_id, parent_id, is_trashed, is_shared, is_hidden, created_at";

pub(crate) fn corrupt(what: &str, value: i64) -> Error {
    Error::internal(format!("stored {what} {value} is not known"))
}

fn volume_type(raw: i64) -> Result<VolumeType> {
    match raw {
        1 => Ok(VolumeType::Regular),
        2 => Ok(VolumeType::Photos),
        _ => Err(corrupt("volume type", raw)),
    }
}

fn volume_state(raw: i64) -> Result<VolumeState> {
    match raw {
        1 => Ok(VolumeState::Active),
        3 => Ok(VolumeState::Locked),
        _ => Err(corrupt("volume state", raw)),
    }
}

fn share_type(raw: i64) -> Result<ShareType> {
    match raw {
        1 => Ok(ShareType::Main),
        2 => Ok(ShareType::Standard),
        3 => Ok(ShareType::Device),
        4 => Ok(ShareType::Photos),
        _ => Err(corrupt("share type", raw)),
    }
}

pub(crate) fn link_type(raw: i64) -> Result<LinkType> {
    match raw {
        1 => Ok(LinkType::Folder),
        2 => Ok(LinkType::File),
        3 => Ok(LinkType::Album),
        _ => Err(corrupt("link type", raw)),
    }
}

pub(crate) fn link_state(raw: i64) -> Result<LinkState> {
    match raw {
        0 => Ok(LinkState::Draft),
        1 => Ok(LinkState::Active),
        2 => Ok(LinkState::Trashed),
        _ => Err(corrupt("link state", raw)),
    }
}

fn event_type(raw: i64) -> Result<EventType> {
    match raw {
        0 => Ok(EventType::Delete),
        1 => Ok(EventType::Create),
        2 => Ok(EventType::Update),
        3 => Ok(EventType::UpdateMetadata),
        _ => Err(corrupt("event type", raw)),
    }
}

fn volume_from_row(row: &AnyRow) -> Result<Volume> {
    Ok(Volume {
        id: VolumeId::new(row.get::<String, _>("id")),
        user_id: UserId::new(row.get::<String, _>("user_id")),
        kind: volume_type(row.get("type"))?,
        state: volume_state(row.get("state"))?,
        created_at: UnixTime(row.get("created_at")),
        modified_at: UnixTime(row.get("modified_at")),
        used_space: row.get("used_space"),
        share_id: ShareId::new(row.get::<String, _>("share_id")),
        root_link_id: LinkId::new(row.get::<String, _>("root_link_id")),
    })
}

fn share_from_row(row: &AnyRow) -> Result<Share> {
    Ok(Share {
        id: ShareId::new(row.get::<String, _>("id")),
        volume_id: VolumeId::new(row.get::<String, _>("volume_id")),
        kind: share_type(row.get("type"))?,
        root_link_id: LinkId::new(row.get::<String, _>("root_link_id")),
        creator_email: row.get("creator_email"),
        address_id: AddressId::new(row.get::<String, _>("address_id")),
        address_key_id: AddressKeyId::new(row.get::<String, _>("address_key_id")),
        armored_key: row.get("key"),
        passphrase: row.get("passphrase"),
        passphrase_signature: row.get("passphrase_signature"),
        created_at: UnixTime(row.get("created_at")),
        modified_at: UnixTime(row.get("modified_at")),
    })
}

fn link_from_row(row: &AnyRow) -> Result<Link> {
    let kind = link_type(row.get("type"))?;
    let folder = match kind {
        LinkType::Folder | LinkType::Album => Some(FolderProperties {
            node_hash_key: row
                .get::<Option<String>, _>("node_hash_key")
                .ok_or_else(|| Error::internal("a stored folder has no hash key"))?,
            xattr: row.get("xattr"),
            // Filled in by `albums::attach_album_state` where needed.
            album: None,
        }),
        LinkType::File => None,
    };
    let file = match kind {
        LinkType::File => Some(FileProperties {
            media_type: row
                .get::<Option<String>, _>("media_type")
                .unwrap_or_default(),
            content_key_packet: row
                .get::<Option<String>, _>("content_key_packet")
                .ok_or_else(|| Error::internal("a stored file has no content key packet"))?,
            content_key_packet_signature: row
                .get::<Option<String>, _>("content_key_packet_signature")
                .unwrap_or_default(),
            // Filled in by `files::attach_file_state` where needed.
            active_revision: None,
            total_encrypted_size: 0,
            // Filled in by `photos::attach_photo_state` where needed.
            photo: None,
        }),
        LinkType::Folder | LinkType::Album => None,
    };
    Ok(Link {
        id: LinkId::new(row.get::<String, _>("id")),
        volume_id: VolumeId::new(row.get::<String, _>("volume_id")),
        parent_id: row.get::<Option<String>, _>("parent_id").map(LinkId::new),
        kind,
        state: link_state(row.get("state"))?,
        created_at: UnixTime(row.get("created_at")),
        modified_at: UnixTime(row.get("modified_at")),
        trashed_at: row.get::<Option<i64>, _>("trashed_at").map(UnixTime),
        name: row.get("name"),
        name_hash: row.get("name_hash"),
        node_key: row.get("node_key"),
        node_passphrase: row.get("node_passphrase"),
        node_passphrase_signature: row.get("node_passphrase_signature"),
        signature_email: row.get("signature_email"),
        name_signature_email: row.get("name_signature_email"),
        folder,
        file,
    })
}

fn event_from_row(row: &AnyRow) -> Result<Event> {
    Ok(Event {
        id: EventId::new(row.get::<String, _>("id")),
        kind: event_type(row.get("type"))?,
        link_id: LinkId::new(row.get::<String, _>("link_id")),
        parent_id: row.get::<Option<String>, _>("parent_id").map(LinkId::new),
        is_trashed: flag_of(row, "is_trashed"),
        is_shared: flag_of(row, "is_shared"),
        is_hidden: flag_of(row, "is_hidden"),
        created_at: UnixTime(row.get("created_at")),
    })
}

/// `?, ?, …` for `n` values.
pub(crate) fn placeholders(n: usize) -> String {
    vec!["?"; n].join(", ")
}

pub(crate) async fn insert_link(tx: &mut Tx, link: &Link) -> Result<()> {
    let folder = link.folder.as_ref();
    let file = link.file.as_ref();
    query(&format!(
        "INSERT INTO links ({LINK_COLUMNS}) VALUES ({})",
        placeholders(20)
    ))
    .bind(link.id.as_str())
    .bind(link.volume_id.as_str())
    .bind(link.parent_id.as_ref().map(LinkId::as_str))
    .bind(link.kind as i64)
    .bind(link.state as i64)
    .bind(link.created_at.0)
    .bind(link.modified_at.0)
    .bind(link.trashed_at.map(|t| t.0))
    .bind(&link.name)
    .bind(&link.name_hash)
    .bind(&link.node_key)
    .bind(&link.node_passphrase)
    .bind(&link.node_passphrase_signature)
    .bind(&link.signature_email)
    .bind(&link.name_signature_email)
    .bind(folder.map(|f| f.node_hash_key.as_str()))
    .bind(folder.and_then(|f| f.xattr.as_deref()))
    .bind(file.map(|f| f.media_type.as_str()))
    .bind(file.map(|f| f.content_key_packet.as_str()))
    .bind(file.map(|f| f.content_key_packet_signature.as_str()))
    .execute(&mut **tx)
    .await
    .map_err(db_error)?;
    Ok(())
}

pub(crate) async fn insert_share(tx: &mut Tx, share: &Share) -> Result<()> {
    query(&format!(
        "INSERT INTO shares ({SHARE_COLUMNS}) VALUES ({})",
        placeholders(12)
    ))
    .bind(share.id.as_str())
    .bind(share.volume_id.as_str())
    .bind(share.kind as i64)
    .bind(share.root_link_id.as_str())
    .bind(&share.creator_email)
    .bind(share.address_id.as_str())
    .bind(share.address_key_id.as_str())
    .bind(&share.armored_key)
    .bind(&share.passphrase)
    .bind(&share.passphrase_signature)
    .bind(share.created_at.0)
    .bind(share.modified_at.0)
    .execute(&mut **tx)
    .await
    .map_err(db_error)?;
    Ok(())
}

pub(crate) async fn link_in(tx: &mut Tx, volume: &VolumeId, id: &LinkId) -> Result<Option<Link>> {
    query(&format!(
        "SELECT {LINK_COLUMNS} FROM links WHERE id = ? AND volume_id = ?"
    ))
    .bind(id.as_str())
    .bind(volume.as_str())
    .fetch_optional(&mut **tx)
    .await
    .map_err(db_error)?
    .as_ref()
    .map(link_from_row)
    .transpose()
}

/// The parent a link is about to be placed under: an active folder of the
/// volume.
pub(crate) async fn target_folder(tx: &mut Tx, volume: &VolumeId, id: &LinkId) -> Result<Link> {
    let parent = link_in(tx, volume, id)
        .await?
        .ok_or(Error::NotFound("parent folder"))?;
    if parent.kind != LinkType::Folder {
        return Err(Error::IncompatibleState(
            "the parent is not a folder".into(),
        ));
    }
    if parent.state != LinkState::Active {
        return Err(Error::IncompatibleState(
            "the parent folder is not active".into(),
        ));
    }
    Ok(parent)
}

/// What stands in `link`'s way: the link and, for a file, its active and
/// draft revisions.
pub(crate) async fn conflict_with(tx: &mut Tx, link: LinkId) -> Result<Conflict> {
    let rows =
        query("SELECT id, state, client_uid FROM revisions WHERE link_id = ? AND state IN (0, 1)")
            .bind(link.as_str())
            .fetch_all(&mut **tx)
            .await
            .map_err(db_error)?;
    let mut conflict = Conflict::link(link);
    for row in rows {
        let id = RevisionId::new(row.get::<String, _>("id"));
        if row.get::<i64, _>("state") == 0 {
            conflict.draft_revision = Some(id);
            conflict.draft_client_uid = row.get("client_uid");
        } else {
            conflict.active_revision = Some(id);
        }
    }
    Ok(conflict)
}

/// Fail with [`Error::NameConflict`] if a link other than `except` holds
/// `name_hash` in `parent`.
pub(crate) async fn ensure_name_free(
    tx: &mut Tx,
    parent: &LinkId,
    name_hash: &str,
    except: Option<&LinkId>,
) -> Result<()> {
    let existing: Option<String> = query_scalar(
        "SELECT id FROM links WHERE parent_id = ? AND name_hash = ? AND state IN (0, 1) \
         AND type IN (1, 2) AND id IS DISTINCT FROM ?",
    )
    .bind(parent.as_str())
    .bind(name_hash)
    .bind(except.map(LinkId::as_str))
    .fetch_optional(&mut **tx)
    .await
    .map_err(db_error)?;
    match existing {
        Some(id) => Err(Error::NameConflict(Box::new(
            conflict_with(tx, LinkId::new(id)).await?,
        ))),
        None => Ok(()),
    }
}

/// Append an event describing `link` as it is now.
pub(crate) async fn record_event(
    tx: &mut Tx,
    volume: &VolumeId,
    kind: EventType,
    link: &LinkId,
    now: UnixTime,
) -> Result<()> {
    query(&format!(
        "INSERT INTO volume_events \
         (id, volume_id, type, link_id, parent_id, is_trashed, is_shared, is_hidden, created_at) \
         SELECT ?, volume_id, ?, id, parent_id, CASE WHEN state = 2 THEN 1 ELSE 0 END, 0, \
         CASE WHEN {} THEN 1 ELSE 0 END, ? FROM links WHERE id = ? AND volume_id = ?",
        crate::hidden::hidden_link("links")
    ))
    .bind(EventId::generate().as_str())
    .bind(kind as i64)
    .bind(now.0)
    .bind(link.as_str())
    .bind(volume.as_str())
    .execute(&mut **tx)
    .await
    .map_err(db_error)?;
    Ok(())
}

/// Reject a change to `link` made against a name hash it no longer has.
fn check_original_hash(link: &Link, original: Option<&str>) -> Result<()> {
    match original {
        Some(original) if link.name_hash.as_deref() != Some(original) => Err(Error::StaleState(
            "the node changed since it was read; fetch it again".into(),
        )),
        _ => Ok(()),
    }
}

#[async_trait]
impl DriveStore for SqlStore {
    async fn create_volume(&self, new: &NewVolume) -> Result<()> {
        let mut tx = self.write().await?;
        let volume = &new.volume;
        query(&format!(
            "INSERT INTO volumes ({VOLUME_COLUMNS}) VALUES ({})",
            placeholders(9)
        ))
        .bind(volume.id.as_str())
        .bind(volume.user_id.as_str())
        .bind(volume.kind as i64)
        .bind(volume.state as i64)
        .bind(volume.created_at.0)
        .bind(volume.modified_at.0)
        .bind(volume.used_space)
        .bind(volume.share_id.as_str())
        .bind(volume.root_link_id.as_str())
        .execute(&mut *tx)
        .await
        .map_err(|error| match db_error(error) {
            Error::AlreadyExists(_) => Error::AlreadyExists("an active volume".into()),
            other => other,
        })?;

        insert_share(&mut tx, &new.share).await?;
        insert_link(&mut tx, &new.root).await?;
        record_event(
            &mut tx,
            &volume.id,
            EventType::Create,
            &new.root.id,
            volume.created_at,
        )
        .await?;
        tx.commit().await.map_err(db_error)
    }

    async fn volume(&self, id: &VolumeId) -> Result<Option<Volume>> {
        query(&format!(
            "SELECT {VOLUME_COLUMNS} FROM volumes WHERE id = ?"
        ))
        .bind(id.as_str())
        .fetch_optional(&self.pool)
        .await
        .map_err(db_error)?
        .as_ref()
        .map(volume_from_row)
        .transpose()
    }

    async fn volumes(&self, user: &UserId) -> Result<Vec<Volume>> {
        query(&format!(
            "SELECT {VOLUME_COLUMNS} FROM volumes WHERE user_id = ? ORDER BY created_at, rowid"
        ))
        .bind(user.as_str())
        .fetch_all(&self.pool)
        .await
        .map_err(db_error)?
        .iter()
        .map(volume_from_row)
        .collect()
    }

    async fn share(&self, id: &ShareId) -> Result<Option<Share>> {
        query(&format!("SELECT {SHARE_COLUMNS} FROM shares WHERE id = ?"))
            .bind(id.as_str())
            .fetch_optional(&self.pool)
            .await
            .map_err(db_error)?
            .as_ref()
            .map(share_from_row)
            .transpose()
    }

    async fn share_of(&self, volume: &VolumeId, link: &LinkId) -> Result<Option<ShareId>> {
        let id: Option<String> = query_scalar(
            "WITH RECURSIVE up(id, parent_id) AS ( \
               SELECT id, parent_id FROM links WHERE id = ? AND volume_id = ? \
               UNION ALL \
               SELECT links.id, links.parent_id FROM links JOIN up ON links.id = up.parent_id \
             ) SELECT shares.id FROM up JOIN shares ON shares.root_link_id = up.id \
             WHERE up.parent_id IS NULL AND shares.volume_id = ?",
        )
        .bind(link.as_str())
        .bind(volume.as_str())
        .bind(volume.as_str())
        .fetch_optional(&self.pool)
        .await
        .map_err(db_error)?;
        Ok(id.map(ShareId::new))
    }

    async fn links(&self, volume: &VolumeId, ids: &[LinkId]) -> Result<Vec<Link>> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let sql = format!(
            "SELECT {LINK_COLUMNS} FROM links WHERE volume_id = ? AND id IN ({})",
            placeholders(ids.len())
        );
        let mut query = query(&sql).bind(volume.as_str());
        for id in ids {
            query = query.bind(id.as_str());
        }
        let mut found = query
            .fetch_all(&self.pool)
            .await
            .map_err(db_error)?
            .iter()
            .map(link_from_row)
            .collect::<Result<Vec<_>>>()?;

        // Request order, each link once.
        let mut ordered = Vec::with_capacity(found.len());
        for id in ids {
            if let Some(index) = found.iter().position(|link| &link.id == id) {
                ordered.push(found.swap_remove(index));
            }
        }
        crate::files::attach_file_state(&self.pool, &mut ordered).await?;
        crate::photos::attach_photo_state(&self.pool, &mut ordered).await?;
        crate::albums::attach_album_state(&self.pool, &mut ordered).await?;
        Ok(ordered)
    }

    async fn children(
        &self,
        volume: &VolumeId,
        parent: &LinkId,
        anchor: Option<&LinkId>,
        limit: usize,
    ) -> Result<(Vec<LinkId>, bool)> {
        let after: i64 = match anchor {
            None => 0,
            Some(anchor) => query_scalar(
                "SELECT seq FROM links WHERE id = ? AND parent_id = ? AND volume_id = ?",
            )
            .bind(anchor.as_str())
            .bind(parent.as_str())
            .bind(volume.as_str())
            .fetch_optional(&self.pool)
            .await
            .map_err(db_error)?
            .ok_or_else(|| Error::invalid("AnchorID is not a child of this folder"))?,
        };
        let mut ids: Vec<String> = query_scalar(
            // A hidden album is left out; the photos in it are its
            // children, not the folder's.
            "SELECT id FROM links WHERE parent_id = ? AND volume_id = ? AND state = 1 \
             AND seq > ? AND NOT EXISTS (SELECT 1 FROM albums \
               WHERE albums.link_id = links.id AND albums.hidden = 1) \
             ORDER BY seq LIMIT ?",
        )
        .bind(parent.as_str())
        .bind(volume.as_str())
        .bind(after)
        .bind(i64::try_from(limit + 1).unwrap_or(i64::MAX))
        .fetch_all(&self.pool)
        .await
        .map_err(db_error)?;
        let more = ids.len() > limit;
        ids.truncate(limit);
        Ok((ids.into_iter().map(LinkId::new).collect(), more))
    }

    async fn hash_availability(
        &self,
        volume: &VolumeId,
        parent: &LinkId,
        hashes: &[String],
    ) -> Result<HashAvailability> {
        if hashes.is_empty() {
            return Ok(HashAvailability::default());
        }
        let sql = format!(
            "SELECT links.id, links.name_hash, links.state, revisions.id AS revision_id, \
             revisions.client_uid FROM links \
             LEFT JOIN revisions ON revisions.link_id = links.id AND revisions.state = 0 \
             WHERE links.parent_id = ? AND links.volume_id = ? \
             AND links.state IN (0, 1) AND links.type IN (1, 2) AND links.name_hash IN ({})",
            placeholders(hashes.len())
        );
        let mut query = query(&sql).bind(parent.as_str()).bind(volume.as_str());
        for hash in hashes {
            query = query.bind(hash);
        }
        let taken = query.fetch_all(&self.pool).await.map_err(db_error)?;

        let mut result = HashAvailability::default();
        for hash in hashes {
            if result.available.contains(hash)
                || result.pending.iter().any(|p| &p.name_hash == hash)
            {
                continue;
            }
            match taken
                .iter()
                .find(|row| row.get::<String, _>("name_hash") == *hash)
            {
                None => result.available.push(hash.clone()),
                Some(row) if row.get::<i64, _>("state") == LinkState::Draft as i64 => {
                    result.pending.push(PendingHash {
                        name_hash: hash.clone(),
                        link_id: LinkId::new(row.get::<String, _>("id")),
                        revision_id: row
                            .get::<Option<String>, _>("revision_id")
                            .map(RevisionId::new),
                        client_uid: row.get("client_uid"),
                    });
                }
                Some(_) => {}
            }
        }
        Ok(result)
    }

    async fn create_folder(
        &self,
        volume: &VolumeId,
        id: &LinkId,
        folder: &NewFolder,
        now: UnixTime,
    ) -> Result<()> {
        let mut tx = self.write_volumes(&[volume]).await?;
        target_folder(&mut tx, volume, &folder.parent_id).await?;
        ensure_name_free(&mut tx, &folder.parent_id, &folder.name_hash, None).await?;
        let link = Link {
            id: id.clone(),
            volume_id: volume.clone(),
            parent_id: Some(folder.parent_id.clone()),
            kind: LinkType::Folder,
            state: LinkState::Active,
            created_at: now,
            modified_at: now,
            trashed_at: None,
            name: folder.name.clone(),
            name_hash: Some(folder.name_hash.clone()),
            node_key: folder.node_key.clone(),
            node_passphrase: folder.node_passphrase.clone(),
            node_passphrase_signature: folder.node_passphrase_signature.clone(),
            signature_email: crate::files::signer(&folder.signature_email),
            name_signature_email: crate::files::signer(&folder.signature_email),
            folder: Some(FolderProperties {
                node_hash_key: folder.node_hash_key.clone(),
                xattr: folder.xattr.clone(),
                album: None,
            }),
            file: None,
        };
        insert_link(&mut tx, &link).await?;
        crate::files::mark_visitor_link(&mut tx, id, folder.visitor_session.as_ref()).await?;
        record_event(&mut tx, volume, EventType::Create, id, now).await?;
        tx.commit().await.map_err(db_error)
    }

    async fn rename(
        &self,
        volume: &VolumeId,
        id: &LinkId,
        rename: &Rename,
        now: UnixTime,
    ) -> Result<()> {
        let mut tx = self.write_volumes(&[volume]).await?;
        let link = link_in(&mut tx, volume, id)
            .await?
            .ok_or(Error::NotFound("link"))?;
        if !link.state.holds_name() {
            return Err(Error::IncompatibleState(
                "a trashed node cannot be renamed".into(),
            ));
        }
        // A share's root has no siblings, so no name hash: devices are
        // renamed this way.
        let name_hash = match &link.parent_id {
            Some(parent) => {
                if rename.name_hash.is_empty() {
                    return Err(Error::invalid("Hash is required"));
                }
                check_original_hash(&link, rename.original_hash.as_deref())?;
                ensure_name_free(&mut tx, parent, &rename.name_hash, Some(id)).await?;
                Some(rename.name_hash.as_str())
            }
            None if rename.name_hash.is_empty() => None,
            None => {
                return Err(Error::IncompatibleState(
                    "the root folder of a share has no name hash; send an empty Hash".into(),
                ));
            }
        };
        query(
            "UPDATE links SET name = ?, name_hash = ?, \
             name_signature_email = CASE WHEN ?3 = '' THEN NULL \
             ELSE COALESCE(?3, name_signature_email) END WHERE id = ?4",
        )
        .bind(&rename.name)
        .bind(name_hash)
        .bind(&rename.name_signature_email)
        .bind(id.as_str())
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
        record_event(&mut tx, volume, EventType::UpdateMetadata, id, now).await?;
        tx.commit().await.map_err(db_error)
    }

    async fn move_link(&self, volume: &VolumeId, change: &Move, now: UnixTime) -> Result<()> {
        let mut tx = self.write_volumes(&[volume]).await?;
        let link = link_in(&mut tx, volume, &change.link_id)
            .await?
            .ok_or(Error::NotFound("link"))?;
        if link.kind == LinkType::Album {
            return Err(Error::IncompatibleState("an album cannot be moved".into()));
        }
        if link.parent_id.is_none() {
            return Err(Error::IncompatibleState(
                "the root folder of a share cannot be moved".into(),
            ));
        }
        if !link.state.holds_name() {
            return Err(Error::IncompatibleState(
                "a trashed node cannot be moved".into(),
            ));
        }
        check_original_hash(&link, change.original_hash.as_deref())?;
        if crate::hidden::is_hidden(&mut tx, &link.id).await? {
            return Err(Error::IncompatibleState(crate::hidden::STAYS.into()));
        }
        target_folder(&mut tx, volume, &change.new_parent_id).await?;

        // The new parent must not be the link or below it.
        let cycle: Option<i64> = query_scalar(
            "WITH RECURSIVE up(id, parent_id) AS ( \
               SELECT id, parent_id FROM links WHERE id = ? \
               UNION ALL \
               SELECT links.id, links.parent_id FROM links JOIN up ON links.id = up.parent_id \
             ) SELECT 1 FROM up WHERE id = ? LIMIT 1",
        )
        .bind(change.new_parent_id.as_str())
        .bind(change.link_id.as_str())
        .fetch_optional(&mut *tx)
        .await
        .map_err(db_error)?;
        if cycle.is_some() {
            return Err(Error::IncompatibleState(
                "a folder cannot be moved into itself or its own subfolders".into(),
            ));
        }

        ensure_name_free(
            &mut tx,
            &change.new_parent_id,
            &change.name_hash,
            Some(&change.link_id),
        )
        .await?;
        query(
            "UPDATE links SET parent_id = ?, name = ?, name_hash = ?, node_passphrase = ?, \
             node_passphrase_signature = COALESCE(?, node_passphrase_signature), \
             signature_email = COALESCE(?, signature_email), \
             name_signature_email = COALESCE(?, name_signature_email) WHERE id = ?",
        )
        .bind(change.new_parent_id.as_str())
        .bind(&change.name)
        .bind(&change.name_hash)
        .bind(&change.node_passphrase)
        .bind(&change.node_passphrase_signature)
        .bind(&change.signature_email)
        .bind(&change.name_signature_email)
        .bind(change.link_id.as_str())
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
        record_event(&mut tx, volume, EventType::Update, &change.link_id, now).await?;
        tx.commit().await.map_err(db_error)
    }

    async fn latest_event(&self, volume: &VolumeId) -> Result<Option<EventId>> {
        let id: Option<String> = query_scalar(
            "SELECT id FROM volume_events WHERE volume_id = ? ORDER BY seq DESC LIMIT 1",
        )
        .bind(volume.as_str())
        .fetch_optional(&self.pool)
        .await
        .map_err(db_error)?;
        Ok(id.map(EventId::new))
    }

    async fn events_after(
        &self,
        volume: &VolumeId,
        cursor: &EventId,
        limit: usize,
    ) -> Result<Option<(Vec<Event>, bool)>> {
        let mut tx = self.write_volumes(&[volume]).await?;
        let Some(after): Option<i64> =
            query_scalar("SELECT seq FROM volume_events WHERE id = ? AND volume_id = ?")
                .bind(cursor.as_str())
                .bind(volume.as_str())
                .fetch_optional(&mut *tx)
                .await
                .map_err(db_error)?
        else {
            return Ok(None);
        };
        let mut events = query(&format!(
            "SELECT {EVENT_COLUMNS} FROM volume_events WHERE volume_id = ? AND seq > ? \
             ORDER BY seq LIMIT ?"
        ))
        .bind(volume.as_str())
        .bind(after)
        .bind(i64::try_from(limit + 1).unwrap_or(i64::MAX))
        .fetch_all(&mut *tx)
        .await
        .map_err(db_error)?
        .iter()
        .map(event_from_row)
        .collect::<Result<Vec<_>>>()?;
        tx.commit().await.map_err(db_error)?;
        let more = events.len() > limit;
        events.truncate(limit);
        Ok(Some((events, more)))
    }

    async fn prune_events(&self, before: UnixTime, limit: usize) -> Result<u64> {
        let mut tx = self.write().await?;
        let deleted = query(
            "DELETE FROM volume_events WHERE seq IN ( \
                 SELECT e.seq FROM volume_events e \
                 WHERE e.created_at < ? AND e.seq < ( \
                     SELECT MAX(l.seq) FROM volume_events l WHERE l.volume_id = e.volume_id) \
                 ORDER BY e.seq LIMIT ?)",
        )
        .bind(before.0)
        .bind(i64::try_from(limit).unwrap_or(i64::MAX))
        .execute(&mut *tx)
        .await
        .map_err(db_error)?
        .rows_affected();
        tx.commit().await.map_err(db_error)?;
        Ok(deleted)
    }
}

#[cfg(test)]
mod tests;
