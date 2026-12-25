//! [`FileStore`] over SQL: files, revisions and block metadata.
//!
//! Block payloads are not here; they live in the blob store under the block
//! ID. Deleting a block row (directly or by cascade) queues its payload in
//! `orphan_blobs` through a trigger, so no deletion path can leak payloads.

use std::collections::HashMap;

use async_trait::async_trait;
use psh_domain::ids::{BlockId, LinkId, RevisionId, SessionUid, VolumeId};
use psh_domain::model::drive::{
    Block, BlockUpload, Copy, EventType, FileProperties, Link, LinkState, LinkType, NewBlock,
    NewFile, NewRevision, NewThumbnail, Revision, RevisionState, Seal, SealedContent, Thumbnail,
};
use psh_domain::ports::FileStore;
use psh_domain::time::UnixTime;
use psh_domain::{Error, Result};
use sqlx::any::AnyRow;
use sqlx::{AnyPool, Row};

use crate::drive::{
    Tx, conflict_with, corrupt, ensure_name_free, insert_link, link_in, placeholders, record_event,
    target_folder,
};
use crate::sql::{query, query_scalar};
use crate::{SqlStore, db_error, flag, flag_of};

const REVISION_COLUMNS: &str = "revisions.id, revisions.link_id, revisions.state, \
     revisions.created_at, revisions.size, revisions.client_uid, revisions.manifest_signature, \
     revisions.signature_email, revisions.xattr";

const THUMBNAIL_COLUMNS: &str = "blocks.id, blocks.blob_id, blocks.revision_id, blocks.thumbnail_type, blocks.size, \
     blocks.hash, blocks.stored, revisions.link_id";

fn revision_state(raw: i64) -> Result<RevisionState> {
    match raw {
        0 => Ok(RevisionState::Draft),
        1 => Ok(RevisionState::Active),
        2 => Ok(RevisionState::Obsolete),
        _ => Err(corrupt("revision state", raw)),
    }
}

fn revision_from_row(row: &AnyRow) -> Result<Revision> {
    Ok(Revision {
        id: RevisionId::new(row.get::<String, _>("id")),
        link_id: LinkId::new(row.get::<String, _>("link_id")),
        state: revision_state(row.get("state"))?,
        created_at: UnixTime(row.get("created_at")),
        size: row.get("size"),
        client_uid: row.get("client_uid"),
        manifest_signature: row.get("manifest_signature"),
        signature_email: row.get("signature_email"),
        xattr: row.get("xattr"),
        thumbnails: Vec::new(),
    })
}

fn thumbnail_from_row(row: &AnyRow) -> Result<Thumbnail> {
    let kind: i64 = row.get("thumbnail_type");
    Ok(Thumbnail {
        id: BlockId::new(row.get::<String, _>("id")),
        blob_id: BlockId::new(row.get::<String, _>("blob_id")),
        link_id: LinkId::new(row.get::<String, _>("link_id")),
        kind: u8::try_from(kind).map_err(|_| corrupt("thumbnail type", kind))?,
        size: row.get("size"),
        hash: row.get("hash"),
        stored: flag_of(row, "stored"),
    })
}

fn block_from_row(row: &AnyRow) -> Result<Block> {
    let index: i64 = row.get("idx");
    Ok(Block {
        id: BlockId::new(row.get::<String, _>("id")),
        blob_id: BlockId::new(row.get::<String, _>("blob_id")),
        index: u32::try_from(index).map_err(|_| corrupt("block index", index))?,
        size: row.get("size"),
        hash: row.get("hash"),
        enc_signature: row.get("enc_signature"),
        stored: flag_of(row, "stored"),
    })
}

/// Attach the thumbnails of each revision in `revisions`.
async fn attach_thumbnails<'e, E>(executor: E, revisions: &mut [Revision]) -> Result<()>
where
    E: sqlx::Executor<'e, Database = sqlx::Any>,
{
    if revisions.is_empty() {
        return Ok(());
    }
    let sql = format!(
        "SELECT {THUMBNAIL_COLUMNS} FROM blocks \
         JOIN revisions ON revisions.id = blocks.revision_id \
         WHERE blocks.thumbnail_type IS NOT NULL \
         AND blocks.revision_id IN ({}) ORDER BY blocks.thumbnail_type",
        placeholders(revisions.len())
    );
    let mut query = query(&sql);
    for revision in revisions.iter() {
        query = query.bind(revision.id.as_str());
    }
    for row in query.fetch_all(executor).await.map_err(db_error)? {
        let revision_id: String = row.get("revision_id");
        let thumbnail = thumbnail_from_row(&row)?;
        if let Some(revision) = revisions.iter_mut().find(|r| r.id.as_str() == revision_id) {
            revision.thumbnails.push(thumbnail);
        }
    }
    Ok(())
}

/// Fill in the active revision and total size of the files among `links`.
pub(crate) async fn attach_file_state(pool: &AnyPool, links: &mut [Link]) -> Result<()> {
    let files: Vec<String> = links
        .iter()
        .filter(|link| link.kind == LinkType::File)
        .map(|link| link.id.as_str().to_owned())
        .collect();
    if files.is_empty() {
        return Ok(());
    }
    let marks = placeholders(files.len());

    let sql = format!(
        "SELECT {REVISION_COLUMNS} FROM revisions WHERE state = 1 AND link_id IN ({marks})"
    );
    let mut query = query(&sql);
    for id in &files {
        query = query.bind(id);
    }
    let mut active = query
        .fetch_all(pool)
        .await
        .map_err(db_error)?
        .iter()
        .map(revision_from_row)
        .collect::<Result<Vec<_>>>()?;
    attach_thumbnails(pool, &mut active).await?;

    let sql = format!(
        "SELECT link_id, CAST(SUM(size) AS BIGINT) AS total FROM revisions WHERE state IN (1, 2) \
         AND link_id IN ({marks}) GROUP BY link_id"
    );
    let mut totals = crate::sql::query(&sql);
    for id in &files {
        totals = totals.bind(id);
    }
    let totals = totals.fetch_all(pool).await.map_err(db_error)?;

    for link in links.iter_mut() {
        let Some(file) = link.file.as_mut() else {
            continue;
        };
        if let Some(index) = active.iter().position(|r| r.link_id == link.id) {
            file.active_revision = Some(active.swap_remove(index));
        }
        file.total_encrypted_size = totals
            .iter()
            .find(|row| row.get::<String, _>("link_id") == link.id.as_str())
            .map(|row| row.get::<i64, _>("total"))
            .unwrap_or(0);
    }
    Ok(())
}

/// The state of `revision` of file `link` in `volume`, and the link.
async fn revision_of(
    tx: &mut Tx,
    volume: &VolumeId,
    link: &LinkId,
    revision: &RevisionId,
) -> Result<(Link, Revision)> {
    let file = link_in(tx, volume, link)
        .await?
        .filter(|l| l.kind == LinkType::File)
        .ok_or(Error::NotFound("file"))?;
    let revision = query(&format!(
        "SELECT {REVISION_COLUMNS} FROM revisions WHERE id = ? AND link_id = ?"
    ))
    .bind(revision.as_str())
    .bind(link.as_str())
    .fetch_optional(&mut **tx)
    .await
    .map_err(db_error)?
    .as_ref()
    .map(revision_from_row)
    .transpose()?
    .ok_or(Error::NotFound("revision"))?;
    Ok((file, revision))
}

async fn insert_revision(
    tx: &mut Tx,
    link: &LinkId,
    revision: &RevisionId,
    client_uid: Option<&str>,
    intended_size: Option<i64>,
    visitor_session: Option<&SessionUid>,
    now: UnixTime,
) -> Result<()> {
    query(
        "INSERT INTO revisions \
         (id, link_id, state, created_at, client_uid, intended_size, visitor_session) \
         VALUES (?, ?, 0, ?, ?, ?, ?)",
    )
    .bind(revision.as_str())
    .bind(link.as_str())
    .bind(now.0)
    .bind(client_uid)
    .bind(intended_size)
    .bind(visitor_session.map(SessionUid::as_str))
    .execute(&mut **tx)
    .await
    .map_err(db_error)?;
    Ok(())
}

/// A signer's email as stored: an anonymous visitor signs with none.
pub(crate) fn signer(email: &str) -> Option<String> {
    (!email.is_empty()).then(|| email.to_owned())
}

/// Record that a public link visitor's session made `link`.
pub(crate) async fn mark_visitor_link(
    tx: &mut Tx,
    link: &LinkId,
    session: Option<&SessionUid>,
) -> Result<()> {
    if let Some(session) = session {
        query("UPDATE links SET visitor_session = ? WHERE id = ?")
            .bind(session.as_str())
            .bind(link.as_str())
            .execute(&mut **tx)
            .await
            .map_err(db_error)?;
    }
    Ok(())
}

/// Add `delta` bytes to the used space of `volume` and its owner.
pub(crate) async fn add_used_space(tx: &mut Tx, volume: &VolumeId, delta: i64) -> Result<()> {
    if delta == 0 {
        return Ok(());
    }
    query("UPDATE volumes SET used_space = used_space + ? WHERE id = ?")
        .bind(delta)
        .bind(volume.as_str())
        .execute(&mut **tx)
        .await
        .map_err(db_error)?;
    query(
        "UPDATE users SET used_space = used_space + ? \
         WHERE id = (SELECT user_id FROM volumes WHERE id = ?)",
    )
    .bind(delta)
    .bind(volume.as_str())
    .execute(&mut **tx)
    .await
    .map_err(db_error)?;
    Ok(())
}

async fn create_file_tx(
    tx: &mut Tx,
    volume: &VolumeId,
    link: &LinkId,
    revision: &RevisionId,
    file: &NewFile,
    now: UnixTime,
) -> Result<()> {
    target_folder(tx, volume, &file.parent_id).await?;
    ensure_name_free(tx, &file.parent_id, &file.name_hash, None).await?;
    let new = Link {
        id: link.clone(),
        volume_id: volume.clone(),
        parent_id: Some(file.parent_id.clone()),
        kind: LinkType::File,
        state: LinkState::Draft,
        created_at: now,
        modified_at: now,
        trashed_at: None,
        name: file.name.clone(),
        name_hash: Some(file.name_hash.clone()),
        node_key: file.node_key.clone(),
        node_passphrase: file.node_passphrase.clone(),
        node_passphrase_signature: file.node_passphrase_signature.clone(),
        signature_email: signer(&file.signature_email),
        name_signature_email: signer(&file.signature_email),
        folder: None,
        file: Some(FileProperties {
            media_type: file.media_type.clone(),
            content_key_packet: file.content_key_packet.clone(),
            content_key_packet_signature: file.content_key_packet_signature.clone(),
            active_revision: None,
            total_encrypted_size: 0,
            photo: None,
        }),
    };
    insert_link(tx, &new).await?;
    insert_revision(
        tx,
        link,
        revision,
        file.client_uid.as_deref(),
        file.intended_size,
        file.visitor_session.as_ref(),
        now,
    )
    .await?;
    mark_visitor_link(tx, link, file.visitor_session.as_ref()).await?;
    // A draft is invisible to listings and events until it is sealed.
    Ok(())
}

async fn create_revision_tx(
    tx: &mut Tx,
    volume: &VolumeId,
    link: &LinkId,
    revision: &NewRevision,
    now: UnixTime,
) -> Result<()> {
    let file = link_in(tx, volume, link)
        .await?
        .filter(|l| l.kind == LinkType::File)
        .ok_or(Error::NotFound("file"))?;
    if file.state != LinkState::Active {
        return Err(Error::IncompatibleState(
            "only an active file gets new revisions".into(),
        ));
    }
    let conflict = conflict_with(tx, link.clone()).await?;
    if conflict.draft_revision.is_some() {
        return Err(Error::DraftExists(Box::new(conflict)));
    }
    if conflict.active_revision.as_ref() != Some(&revision.current) {
        return Err(Error::StaleState(
            "CurrentRevisionID is not the active revision; fetch the file again".into(),
        ));
    }
    insert_revision(
        tx,
        link,
        &revision.id,
        revision.client_uid.as_deref(),
        revision.intended_size,
        revision.visitor_session.as_ref(),
        now,
    )
    .await?;
    Ok(())
}

async fn seal_tx(
    tx: &mut Tx,
    volume: &VolumeId,
    link: &LinkId,
    revision: &RevisionId,
    seal: &Seal,
    now: UnixTime,
) -> Result<()> {
    let (file, current) = revision_of(tx, volume, link, revision).await?;
    if current.state != RevisionState::Draft {
        return Err(not_draft());
    }
    if file.state == LinkState::Trashed {
        return Err(Error::IncompatibleState("the file is in the trash".into()));
    }

    let row = query(
        "SELECT COUNT(idx) AS blocks, COALESCE(MIN(idx), 1) AS first, \
         COALESCE(MAX(idx), 0) AS last, COALESCE(CAST(SUM(CASE WHEN stored = 0 THEN 1 ELSE 0 END) AS BIGINT), 0) AS missing, \
         COALESCE(CAST(SUM(size) AS BIGINT), 0) AS size FROM blocks WHERE revision_id = ?",
    )
    .bind(revision.as_str())
    .fetch_one(&mut **tx)
    .await
    .map_err(db_error)?;
    let (count, first, last, missing, size): (i64, i64, i64, i64, i64) = (
        row.get("blocks"),
        row.get("first"),
        row.get("last"),
        row.get("missing"),
        row.get("size"),
    );
    if missing > 0 {
        return Err(Error::IncompatibleState(
            "not every block of the revision has been uploaded".into(),
        ));
    }
    if first != 1 || last != count {
        return Err(Error::IncompatibleState(
            "the revision's block indices are not contiguous from 1".into(),
        ));
    }

    query("UPDATE revisions SET state = 2 WHERE link_id = ? AND state = 1")
        .bind(link.as_str())
        .execute(&mut **tx)
        .await
        .map_err(db_error)?;
    query(
        "UPDATE revisions SET state = 1, size = ?, manifest_signature = ?, \
         signature_email = NULLIF(?, ''), xattr = ? WHERE id = ?",
    )
    .bind(size)
    .bind(&seal.manifest_signature)
    .bind(&seal.signature_email)
    .bind(&seal.xattr)
    .bind(revision.as_str())
    .execute(&mut **tx)
    .await
    .map_err(db_error)?;
    query("UPDATE links SET state = 1, modified_at = ? WHERE id = ?")
        .bind(now.0)
        .bind(link.as_str())
        .execute(&mut **tx)
        .await
        .map_err(db_error)?;
    add_used_space(tx, volume, size).await?;
    if let Some(photo) = &seal.photo {
        crate::photos::record_photo(tx, volume, link, photo).await?;
    }

    let kind = if file.state == LinkState::Draft {
        EventType::Create
    } else {
        EventType::Update
    };
    record_event(tx, volume, kind, link, now).await?;
    Ok(())
}

/// Insert or replace blocks and thumbnails of a draft revision; IDs in
/// request order.
async fn insert_blocks_tx(
    tx: &mut Tx,
    revision: &RevisionId,
    blocks: &[NewBlock],
    thumbnails: &[NewThumbnail],
    stored: bool,
) -> Result<(Vec<BlockId>, Vec<BlockId>)> {
    let mut block_ids = Vec::with_capacity(blocks.len());
    for block in blocks {
        let id: String = query_scalar(
            "INSERT INTO blocks \
             (id, blob_id, revision_id, idx, size, hash, enc_signature, verifier_token, stored) \
             VALUES (?1, ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8) \
             ON CONFLICT (revision_id, idx) WHERE idx IS NOT NULL DO UPDATE SET \
             size = excluded.size, hash = excluded.hash, \
             enc_signature = excluded.enc_signature, \
             verifier_token = excluded.verifier_token, stored = excluded.stored \
             RETURNING id",
        )
        .bind(block.id.as_str())
        .bind(revision.as_str())
        .bind(i64::from(block.index))
        .bind(block.size)
        .bind(&block.hash)
        .bind(&block.enc_signature)
        .bind(&block.verifier_token)
        .bind(flag(stored))
        .fetch_one(&mut **tx)
        .await
        .map_err(db_error)?;
        block_ids.push(BlockId::new(id));
    }

    let mut thumbnail_ids = Vec::with_capacity(thumbnails.len());
    for thumbnail in thumbnails {
        let id: String = query_scalar(
            "INSERT INTO blocks (id, blob_id, revision_id, thumbnail_type, size, hash, stored) \
             VALUES (?1, ?1, ?2, ?3, ?4, ?5, ?6) \
             ON CONFLICT (revision_id, thumbnail_type) WHERE thumbnail_type IS NOT NULL \
             DO UPDATE SET size = excluded.size, hash = excluded.hash, stored = excluded.stored \
             RETURNING id",
        )
        .bind(thumbnail.id.as_str())
        .bind(revision.as_str())
        .bind(i64::from(thumbnail.kind))
        .bind(thumbnail.size)
        .bind(&thumbnail.hash)
        .bind(flag(stored))
        .fetch_one(&mut **tx)
        .await
        .map_err(db_error)?;
        thumbnail_ids.push(BlockId::new(id));
    }

    Ok((block_ids, thumbnail_ids))
}

/// Fail when the owner's sealed content plus all their draft blocks exceed
/// their quota.
async fn check_quota_tx(tx: &mut Tx, volume: &VolumeId) -> Result<()> {
    // Sealed content plus every draft block of the owner must fit.
    let row = query(
        "SELECT users.max_space, users.used_space, \
         (SELECT COALESCE(CAST(SUM(blocks.size) AS BIGINT), 0) FROM blocks \
          JOIN revisions ON revisions.id = blocks.revision_id \
          JOIN links ON links.id = revisions.link_id \
          JOIN volumes ON volumes.id = links.volume_id \
          WHERE volumes.user_id = users.id AND revisions.state = 0) AS pending \
         FROM users JOIN volumes ON volumes.user_id = users.id WHERE volumes.id = ?",
    )
    .bind(volume.as_str())
    .fetch_one(&mut **tx)
    .await
    .map_err(db_error)?;
    let (max, used, pending): (i64, i64, i64) = (
        row.get("max_space"),
        row.get("used_space"),
        row.get("pending"),
    );
    if used.saturating_add(pending) > max {
        return Err(Error::QuotaExceeded);
    }

    Ok(())
}

/// Copy the active revision of file `from` to file `to`, sharing its block
/// payloads. Returns the revision's size.
pub(crate) async fn copy_active_revision(
    tx: &mut Tx,
    from: &LinkId,
    to: &LinkId,
    now: UnixTime,
) -> Result<i64> {
    let Some(row) = query("SELECT id, size FROM revisions WHERE link_id = ? AND state = 1")
        .bind(from.as_str())
        .fetch_optional(&mut **tx)
        .await
        .map_err(db_error)?
    else {
        return Err(Error::internal("an active file has no active revision"));
    };
    let source: String = row.get("id");
    let size: i64 = row.get("size");
    let revision = RevisionId::generate();
    query(
        "INSERT INTO revisions (id, link_id, state, created_at, size, manifest_signature, \
         signature_email, xattr) \
         SELECT ?, ?, 1, ?, size, manifest_signature, signature_email, xattr \
         FROM revisions WHERE id = ?",
    )
    .bind(revision.as_str())
    .bind(to.as_str())
    .bind(now.0)
    .bind(&source)
    .execute(&mut **tx)
    .await
    .map_err(db_error)?;

    let blocks: Vec<String> = query_scalar("SELECT id FROM blocks WHERE revision_id = ?")
        .bind(&source)
        .fetch_all(&mut **tx)
        .await
        .map_err(db_error)?;
    for block in blocks {
        query(
            "INSERT INTO blocks (id, blob_id, revision_id, idx, thumbnail_type, size, hash, \
             enc_signature, verifier_token, stored) \
             SELECT ?, blob_id, ?, idx, thumbnail_type, size, hash, enc_signature, \
             verifier_token, stored FROM blocks WHERE id = ?",
        )
        .bind(BlockId::generate().as_str())
        .bind(revision.as_str())
        .bind(&block)
        .execute(&mut **tx)
        .await
        .map_err(db_error)?;
    }
    Ok(size)
}

/// Insert a copy of `source` as `id` under `parent`, with `naming` taking
/// the place of its name, hash and passphrase when given.
pub(crate) async fn insert_link_copy(
    tx: &mut Tx,
    source: &Link,
    id: &LinkId,
    volume: &VolumeId,
    parent: &LinkId,
    naming: Option<&Copy>,
    now: UnixTime,
) -> Result<()> {
    let mut copy = source.clone();
    copy.id = id.clone();
    copy.volume_id = volume.clone();
    copy.parent_id = Some(parent.clone());
    copy.created_at = now;
    copy.modified_at = now;
    if let Some(change) = naming {
        copy.name = change.name.clone();
        copy.name_hash = Some(change.name_hash.clone());
        copy.node_passphrase = change.node_passphrase.clone();
        if let Some(signature) = &change.node_passphrase_signature {
            copy.node_passphrase_signature = signature.clone();
        }
        if change.signature_email.is_some() {
            copy.signature_email = change.signature_email.clone();
        }
        copy.name_signature_email = Some(change.name_signature_email.clone());
    }
    insert_link(tx, &copy).await
}

fn not_draft() -> Error {
    Error::IncompatibleState("the revision is not a draft".into())
}

#[async_trait]
impl FileStore for SqlStore {
    async fn create_file(
        &self,
        volume: &VolumeId,
        link: &LinkId,
        revision: &RevisionId,
        file: &NewFile,
        now: UnixTime,
    ) -> Result<()> {
        let mut tx = self.write_volumes(&[volume]).await?;
        create_file_tx(&mut tx, volume, link, revision, file, now).await?;
        tx.commit().await.map_err(db_error)
    }

    async fn create_revision(
        &self,
        volume: &VolumeId,
        link: &LinkId,
        revision: &NewRevision,
        now: UnixTime,
    ) -> Result<()> {
        let mut tx = self.write_volumes(&[volume]).await?;
        create_revision_tx(&mut tx, volume, link, revision, now).await?;
        tx.commit().await.map_err(db_error)
    }

    async fn create_sealed_file(
        &self,
        volume: &VolumeId,
        link: &LinkId,
        revision: &RevisionId,
        file: &NewFile,
        content: &SealedContent,
        now: UnixTime,
    ) -> Result<()> {
        let mut tx = self.write_volumes(&[volume]).await?;
        create_file_tx(&mut tx, volume, link, revision, file, now).await?;
        insert_blocks_tx(
            &mut tx,
            revision,
            &content.blocks,
            &content.thumbnails,
            true,
        )
        .await?;
        check_quota_tx(&mut tx, volume).await?;
        seal_tx(&mut tx, volume, link, revision, &content.seal, now).await?;
        tx.commit().await.map_err(db_error)
    }

    async fn create_sealed_revision(
        &self,
        volume: &VolumeId,
        link: &LinkId,
        revision: &RevisionId,
        current: &RevisionId,
        content: &SealedContent,
        now: UnixTime,
    ) -> Result<()> {
        let mut tx = self.write_volumes(&[volume]).await?;
        let new = NewRevision {
            visitor_session: None,
            id: revision.clone(),
            current: current.clone(),
            client_uid: None,
            intended_size: None,
        };
        create_revision_tx(&mut tx, volume, link, &new, now).await?;
        insert_blocks_tx(
            &mut tx,
            revision,
            &content.blocks,
            &content.thumbnails,
            true,
        )
        .await?;
        check_quota_tx(&mut tx, volume).await?;
        seal_tx(&mut tx, volume, link, revision, &content.seal, now).await?;
        tx.commit().await.map_err(db_error)
    }

    async fn revision(
        &self,
        volume: &VolumeId,
        link: &LinkId,
        revision: &RevisionId,
    ) -> Result<Option<Revision>> {
        let mut found = query(&format!(
            "SELECT {REVISION_COLUMNS} FROM revisions JOIN links ON links.id = revisions.link_id \
             WHERE revisions.id = ? AND revisions.link_id = ? AND links.volume_id = ?"
        ))
        .bind(revision.as_str())
        .bind(link.as_str())
        .bind(volume.as_str())
        .fetch_optional(&self.pool)
        .await
        .map_err(db_error)?
        .as_ref()
        .map(revision_from_row)
        .transpose()?
        .into_iter()
        .collect::<Vec<_>>();
        attach_thumbnails(&self.pool, &mut found).await?;
        Ok(found.pop())
    }

    async fn revisions(&self, volume: &VolumeId, link: &LinkId) -> Result<Vec<Revision>> {
        let mut found = query(&format!(
            "SELECT {REVISION_COLUMNS} FROM revisions JOIN links ON links.id = revisions.link_id \
             WHERE revisions.link_id = ? AND links.volume_id = ? ORDER BY revisions.seq DESC"
        ))
        .bind(link.as_str())
        .bind(volume.as_str())
        .fetch_all(&self.pool)
        .await
        .map_err(db_error)?
        .iter()
        .map(revision_from_row)
        .collect::<Result<Vec<_>>>()?;
        attach_thumbnails(&self.pool, &mut found).await?;
        Ok(found)
    }

    async fn blocks(
        &self,
        revision: &RevisionId,
        from_index: u32,
        limit: usize,
    ) -> Result<Vec<Block>> {
        query(
            "SELECT id, blob_id, idx, size, hash, enc_signature, stored FROM blocks \
             WHERE revision_id = ? AND idx >= ? ORDER BY idx LIMIT ?",
        )
        .bind(revision.as_str())
        .bind(i64::from(from_index))
        .bind(i64::try_from(limit).unwrap_or(i64::MAX))
        .fetch_all(&self.pool)
        .await
        .map_err(db_error)?
        .iter()
        .map(block_from_row)
        .collect()
    }

    async fn prepare_blocks(
        &self,
        volume: &VolumeId,
        link: &LinkId,
        revision: &RevisionId,
        blocks: &[NewBlock],
        thumbnails: &[NewThumbnail],
    ) -> Result<(Vec<BlockId>, Vec<BlockId>)> {
        let mut tx = self.write_volumes(&[volume]).await?;
        let (_, current) = revision_of(&mut tx, volume, link, revision).await?;
        if current.state != RevisionState::Draft {
            return Err(not_draft());
        }

        let (block_ids, thumbnail_ids) =
            insert_blocks_tx(&mut tx, revision, blocks, thumbnails, false).await?;
        check_quota_tx(&mut tx, volume).await?;
        tx.commit().await.map_err(db_error)?;
        Ok((block_ids, thumbnail_ids))
    }

    async fn block_upload(&self, id: &BlockId) -> Result<Option<BlockUpload>> {
        let Some(row) = query(
            "SELECT blocks.blob_id, blocks.size, blocks.hash, blocks.verifier_token, \
             links.content_key_packet, \
             revisions.state FROM blocks \
             JOIN revisions ON revisions.id = blocks.revision_id \
             JOIN links ON links.id = revisions.link_id WHERE blocks.id = ?",
        )
        .bind(id.as_str())
        .fetch_optional(&self.pool)
        .await
        .map_err(db_error)?
        else {
            return Ok(None);
        };
        Ok(Some(BlockUpload {
            blob_id: BlockId::new(row.get::<String, _>("blob_id")),
            size: row.get("size"),
            hash: row.get("hash"),
            verifier_token: row.get("verifier_token"),
            content_key_packet: row
                .get::<Option<String>, _>("content_key_packet")
                .unwrap_or_default(),
            revision_state: revision_state(row.get("state"))?,
        }))
    }

    async fn mark_stored(&self, id: &BlockId) -> Result<bool> {
        let done = query("UPDATE blocks SET stored = 1 WHERE id = ?")
            .bind(id.as_str())
            .execute(&self.pool)
            .await
            .map_err(db_error)?;
        Ok(done.rows_affected() > 0)
    }

    async fn seal_revision(
        &self,
        volume: &VolumeId,
        link: &LinkId,
        revision: &RevisionId,
        seal: &Seal,
        now: UnixTime,
    ) -> Result<()> {
        let mut tx = self.write_volumes(&[volume]).await?;
        seal_tx(&mut tx, volume, link, revision, seal, now).await?;
        tx.commit().await.map_err(db_error)
    }

    async fn delete_revision(
        &self,
        volume: &VolumeId,
        link: &LinkId,
        revision: &RevisionId,
    ) -> Result<()> {
        let mut tx = self.write_volumes(&[volume]).await?;
        let (file, current) = revision_of(&mut tx, volume, link, revision).await?;
        match current.state {
            RevisionState::Active => {
                return Err(Error::IncompatibleState(
                    "the active revision cannot be deleted".into(),
                ));
            }
            RevisionState::Draft if file.state == LinkState::Draft => {
                return Err(Error::IncompatibleState(
                    "this is the only revision of a draft file; delete the draft instead".into(),
                ));
            }
            RevisionState::Draft => {}
            RevisionState::Obsolete => add_used_space(&mut tx, volume, -current.size).await?,
        }
        query("DELETE FROM revisions WHERE id = ?")
            .bind(revision.as_str())
            .execute(&mut *tx)
            .await
            .map_err(db_error)?;
        tx.commit().await.map_err(db_error)
    }

    async fn prune_revisions(
        &self,
        keep: Option<u32>,
        before: Option<UnixTime>,
        limit: u32,
    ) -> Result<u64> {
        let mut rules = Vec::new();
        if before.is_some() {
            rules.push("revisions.created_at < ?");
        }
        if keep.is_some() {
            rules.push(
                "(SELECT COUNT(*) FROM revisions newer WHERE newer.link_id = revisions.link_id \
                 AND newer.state = 2 AND newer.seq > revisions.seq) >= ?",
            );
        }
        if rules.is_empty() {
            return Ok(0);
        }
        let sql = format!(
            "SELECT revisions.id, links.volume_id FROM revisions \
             JOIN links ON links.id = revisions.link_id \
             WHERE revisions.state = 2 AND ({}) ORDER BY revisions.seq LIMIT ?",
            rules.join(" OR ")
        );
        let mut select = query(&sql);
        if let Some(before) = before {
            select = select.bind(before.0);
        }
        if let Some(keep) = keep {
            select = select.bind(i64::from(keep));
        }
        let rows = select
            .bind(i64::from(limit))
            .fetch_all(&self.pool)
            .await
            .map_err(db_error)?;
        let mut by_volume: std::collections::BTreeMap<String, Vec<String>> = Default::default();
        for row in &rows {
            by_volume
                .entry(row.get("volume_id"))
                .or_default()
                .push(row.get("id"));
        }
        let mut pruned = 0;
        for (volume, ids) in by_volume {
            let volume = VolumeId::new(volume);
            let mut tx = self.write_volumes(&[&volume]).await?;
            for id in ids {
                // Restored meanwhile: no longer obsolete, so it stays.
                let size: Option<i64> =
                    query_scalar("SELECT size FROM revisions WHERE id = ? AND state = 2")
                        .bind(&id)
                        .fetch_optional(&mut *tx)
                        .await
                        .map_err(db_error)?;
                let Some(size) = size else { continue };
                query("DELETE FROM revisions WHERE id = ?")
                    .bind(&id)
                    .execute(&mut *tx)
                    .await
                    .map_err(db_error)?;
                add_used_space(&mut tx, &volume, -size).await?;
                pruned += 1;
            }
            tx.commit().await.map_err(db_error)?;
        }
        Ok(pruned)
    }

    async fn restore_revision(
        &self,
        volume: &VolumeId,
        link: &LinkId,
        revision: &RevisionId,
        now: UnixTime,
    ) -> Result<()> {
        let mut tx = self.write_volumes(&[volume]).await?;
        let (file, current) = revision_of(&mut tx, volume, link, revision).await?;
        if current.state != RevisionState::Obsolete {
            return Err(Error::IncompatibleState(
                "only an obsolete revision can be restored".into(),
            ));
        }
        if file.state != LinkState::Active {
            return Err(Error::IncompatibleState("the file is not active".into()));
        }
        // Both revisions are sealed content, so used space does not change.
        query("UPDATE revisions SET state = 2 WHERE link_id = ? AND state = 1")
            .bind(link.as_str())
            .execute(&mut *tx)
            .await
            .map_err(db_error)?;
        query("UPDATE revisions SET state = 1 WHERE id = ?")
            .bind(revision.as_str())
            .execute(&mut *tx)
            .await
            .map_err(db_error)?;
        query("UPDATE links SET modified_at = ? WHERE id = ?")
            .bind(now.0)
            .bind(link.as_str())
            .execute(&mut *tx)
            .await
            .map_err(db_error)?;
        record_event(&mut tx, volume, EventType::Update, link, now).await?;
        tx.commit().await.map_err(db_error)
    }

    async fn copy_link(
        &self,
        source: &VolumeId,
        target: &VolumeId,
        change: &Copy,
        new_id: &LinkId,
        now: UnixTime,
    ) -> Result<()> {
        let mut tx = self.write_volumes(&[source, target]).await?;
        let original = link_in(&mut tx, source, &change.link_id)
            .await?
            .ok_or(Error::NotFound("link"))?;
        if original.state != LinkState::Active {
            return Err(Error::IncompatibleState(
                "only an active node can be copied".into(),
            ));
        }
        if original.parent_id.is_none() {
            return Err(Error::IncompatibleState(
                "the root folder of a share cannot be copied".into(),
            ));
        }
        if original.kind == LinkType::Album {
            return Err(Error::IncompatibleState("an album cannot be copied".into()));
        }
        // A photo may also go into an album, where it then lives.
        let album = match &change.photo {
            Some(_) => crate::albums::photo_target(&mut tx, target, &change.target_parent_id)
                .await?
                .then_some(&change.target_parent_id),
            None => {
                target_folder(&mut tx, target, &change.target_parent_id).await?;
                None
            }
        };

        // The target must not be the copied folder or below it.
        let inside: Option<i64> = query_scalar(
            "WITH RECURSIVE up(id, parent_id) AS ( \
               SELECT id, parent_id FROM links WHERE id = ? \
               UNION ALL \
               SELECT links.id, links.parent_id FROM links JOIN up ON links.id = up.parent_id \
             ) SELECT 1 FROM up WHERE id = ? LIMIT 1",
        )
        .bind(change.target_parent_id.as_str())
        .bind(change.link_id.as_str())
        .fetch_optional(&mut *tx)
        .await
        .map_err(db_error)?;
        if inside.is_some() {
            return Err(Error::IncompatibleState(
                "a folder cannot be copied into itself or its own subfolders".into(),
            ));
        }
        ensure_name_free(&mut tx, &change.target_parent_id, &change.name_hash, None).await?;

        if let Some(photo) = &change.photo {
            let size = crate::photos::copy_photo(
                &mut tx,
                &original,
                (source, target),
                change,
                photo,
                new_id,
                album,
                now,
            )
            .await?;
            add_used_space(&mut tx, target, size).await?;
            check_quota_tx(&mut tx, target).await?;
            record_event(&mut tx, target, EventType::Create, new_id, now).await?;
            if let Some(album) = album {
                crate::albums::touch(&mut tx, target, album, now).await?;
            }
            return tx.commit().await.map_err(db_error);
        }

        // Walk the active subtree; each link is inserted before its children.
        let mut size = 0;
        let mut queue = vec![(original, new_id.clone(), change.target_parent_id.clone())];
        let mut first = true;
        while let Some((link, id, parent)) = queue.pop() {
            let naming = first.then_some(change);
            first = false;
            insert_link_copy(&mut tx, &link, &id, target, &parent, naming, now).await?;
            match link.kind {
                LinkType::File => size += copy_active_revision(&mut tx, &link.id, &id, now).await?,
                // Albums are refused above and never live in a folder.
                LinkType::Folder | LinkType::Album => {
                    let children: Vec<String> = query_scalar(
                        "SELECT id FROM links WHERE parent_id = ? AND state = 1 ORDER BY seq",
                    )
                    .bind(link.id.as_str())
                    .fetch_all(&mut *tx)
                    .await
                    .map_err(db_error)?;
                    for child in children {
                        let child = link_in(&mut tx, source, &LinkId::new(child))
                            .await?
                            .ok_or_else(|| Error::internal("a child left the volume"))?;
                        queue.push((child, LinkId::generate(), id.clone()));
                    }
                }
            }
        }

        add_used_space(&mut tx, target, size).await?;
        check_quota_tx(&mut tx, target).await?;
        record_event(&mut tx, target, EventType::Create, new_id, now).await?;
        tx.commit().await.map_err(db_error)
    }

    async fn delete_draft(&self, volume: &VolumeId, link: &LinkId) -> Result<()> {
        let mut tx = self.write_volumes(&[volume]).await?;
        let file = link_in(&mut tx, volume, link)
            .await?
            .ok_or(Error::NotFound("link"))?;
        if file.kind != LinkType::File || file.state != LinkState::Draft {
            return Err(Error::IncompatibleState("the link is not a draft".into()));
        }
        query("DELETE FROM links WHERE id = ?")
            .bind(link.as_str())
            .execute(&mut *tx)
            .await
            .map_err(db_error)?;
        tx.commit().await.map_err(db_error)
    }

    async fn thumbnails(&self, volume: &VolumeId, ids: &[BlockId]) -> Result<Vec<Thumbnail>> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let sql = format!(
            "SELECT {THUMBNAIL_COLUMNS} FROM blocks \
             JOIN revisions ON revisions.id = blocks.revision_id \
             JOIN links ON links.id = revisions.link_id \
             WHERE links.volume_id = ? AND blocks.thumbnail_type IS NOT NULL \
             AND revisions.state != 0 AND blocks.id IN ({})",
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
            .map(thumbnail_from_row)
            .collect::<Result<Vec<_>>>()?;
        let mut ordered = Vec::with_capacity(found.len());
        for id in ids {
            if let Some(index) = found.iter().position(|t| &t.id == id) {
                ordered.push(found.swap_remove(index));
            }
        }
        Ok(ordered)
    }

    async fn revision_thumbnails(
        &self,
        volume: &VolumeId,
        revisions: &[RevisionId],
        kind: u8,
    ) -> Result<Vec<(RevisionId, LinkId, Option<Thumbnail>)>> {
        if revisions.is_empty() {
            return Ok(Vec::new());
        }
        let ids = placeholders(revisions.len());
        let sealed = format!(
            "SELECT revisions.id AS revision_id, revisions.link_id AS link_id FROM revisions \
             JOIN links ON links.id = revisions.link_id \
             WHERE links.volume_id = ? AND revisions.state != 0 AND revisions.id IN ({ids})"
        );
        let mut sealed = query(&sealed).bind(volume.as_str());
        for id in revisions {
            sealed = sealed.bind(id.as_str());
        }
        let sealed = sealed.fetch_all(&self.pool).await.map_err(db_error)?;
        let pictures = format!(
            "SELECT {THUMBNAIL_COLUMNS} FROM blocks \
             JOIN revisions ON revisions.id = blocks.revision_id \
             WHERE blocks.thumbnail_type = ? AND blocks.revision_id IN ({ids})"
        );
        let mut pictures = query(&pictures).bind(i64::from(kind));
        for id in revisions {
            pictures = pictures.bind(id.as_str());
        }
        let mut found = HashMap::new();
        for row in pictures.fetch_all(&self.pool).await.map_err(db_error)? {
            let revision: String = row.get("revision_id");
            found.insert(revision, thumbnail_from_row(&row)?);
        }
        Ok(sealed
            .iter()
            .map(|row| {
                let revision: String = row.get("revision_id");
                let picture = found.remove(&revision);
                let link = LinkId::new(row.get::<String, _>("link_id"));
                (RevisionId::new(revision), link, picture)
            })
            .collect())
    }

    async fn descendants_size(&self, volume: &VolumeId, folder: &LinkId) -> Result<(i64, i64)> {
        let row = query(
            "WITH RECURSIVE below(id) AS ( \
               SELECT id FROM links WHERE parent_id = ? AND volume_id = ? AND state = 1 \
               UNION ALL \
               SELECT links.id FROM links JOIN below ON links.parent_id = below.id \
               WHERE links.state = 1 \
             ) SELECT COUNT(*) AS count, COALESCE(CAST(SUM( \
               (SELECT size FROM revisions WHERE link_id = below.id AND state = 1)) AS BIGINT), 0) AS size \
             FROM below",
        )
        .bind(folder.as_str())
        .bind(volume.as_str())
        .fetch_one(&self.pool)
        .await
        .map_err(db_error)?;
        Ok((row.get("size"), row.get("count")))
    }

    async fn orphan_blobs(&self, limit: usize) -> Result<Vec<BlockId>> {
        let ids: Vec<String> = query_scalar("SELECT id FROM orphan_blobs LIMIT ?")
            .bind(i64::try_from(limit).unwrap_or(i64::MAX))
            .fetch_all(&self.pool)
            .await
            .map_err(db_error)?;
        Ok(ids.into_iter().map(BlockId::new).collect())
    }

    async fn forget_orphans(&self, ids: &[BlockId]) -> Result<()> {
        if ids.is_empty() {
            return Ok(());
        }
        let sql = format!(
            "DELETE FROM orphan_blobs WHERE id IN ({})",
            placeholders(ids.len())
        );
        let mut query = query(&sql);
        for id in ids {
            query = query.bind(id.as_str());
        }
        query.execute(&self.pool).await.map_err(db_error)?;
        Ok(())
    }
}

#[cfg(test)]
pub(crate) mod tests;
