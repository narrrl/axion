//! Hidden albums: which links are hidden, and where a photo belongs.
//!
//! A link is hidden when it is a hidden album or its parent is one. A photo
//! in a hidden album lives in it: its parent is the album, with the name and
//! node passphrase its album entry holds, encrypted to the album key. That
//! is upstream's album-only photo, so official clients open it like one.
//! Its timeline entry waits in `timeline_entries` until it is shown again.
//! [`settle`] keeps a photo where its albums say it belongs.

use psh_domain::Error;
use psh_domain::Result;
use psh_domain::ids::{LinkId, VolumeId};
use psh_domain::model::drive::{EventType, LinkState, ShareType};
use psh_domain::time::UnixTime;
use sqlx::Row;

use crate::albums::touch;
use crate::db_error;
use crate::drive::{Tx, ensure_name_free, link_in, record_event};
use crate::sql::{query, query_scalar};

/// Why a hidden photo cannot be moved: only taking it out of its hidden
/// albums shows it, so it never lands half hidden.
pub(crate) const STAYS: &str = "the photo is hidden; remove it from its hidden albums to show it";

/// SQL condition: the link `alias` is hidden, a hidden album or in one.
pub(crate) fn hidden_link(alias: &str) -> String {
    format!(
        "EXISTS (SELECT 1 FROM albums AS hidden_album WHERE hidden_album.hidden = 1 \
         AND hidden_album.link_id IN ({alias}.id, {alias}.parent_id))"
    )
}

/// Whether `link` is hidden now.
pub(crate) async fn is_hidden(tx: &mut Tx, link: &LinkId) -> Result<bool> {
    let hidden: Option<i64> = query_scalar(&format!(
        "SELECT CAST(CASE WHEN {} THEN 1 ELSE 0 END AS BIGINT) FROM links WHERE id = ?",
        hidden_link("links")
    ))
    .bind(link.as_str())
    .fetch_optional(&mut **tx)
    .await
    .map_err(db_error)?;
    Ok(hidden == Some(1))
}

/// Whether `link` is the root of a standard share.
pub(crate) async fn is_shared(tx: &mut Tx, link: &LinkId) -> Result<bool> {
    let shared: Option<i64> =
        query_scalar("SELECT 1 FROM shares WHERE root_link_id = ? AND type = ?")
            .bind(link.as_str())
            .bind(ShareType::Standard as i64)
            .fetch_optional(&mut **tx)
            .await
            .map_err(db_error)?;
    Ok(shared.is_some())
}

/// A photo's name, passphrase and hashes under one parent: an album entry,
/// or a kept timeline entry.
struct Placement {
    parent: LinkId,
    name: String,
    name_hash: String,
    name_signature_email: Option<String>,
    node_passphrase: String,
    node_passphrase_signature: Option<String>,
    signature_email: Option<String>,
    content_hash: String,
}

impl Placement {
    fn from_row(parent: LinkId, row: &sqlx::any::AnyRow) -> Self {
        Self {
            parent,
            name: row.get("name"),
            name_hash: row.get("name_hash"),
            name_signature_email: row.get("name_signature_email"),
            node_passphrase: row.get("node_passphrase"),
            node_passphrase_signature: row.get("node_passphrase_signature"),
            signature_email: row.get("signature_email"),
            content_hash: row.get("content_hash"),
        }
    }
}

/// Put `photo` where its albums say it belongs, and record an event when it
/// moved or its visibility changed from `was_hidden`.
///
/// - In a hidden album: it lives in one (the first it joined, unless it
///   already lives in one of them). Leaving the timeline keeps its timeline
///   entry. It is taken out of every album that is not hidden.
/// - In none: a photo with a kept timeline entry goes back to the timeline,
///   unless a photo there took its name meanwhile; then it stays in the
///   album it lives in, which shows it.
///
/// Only active and trashed photos move; a trashed one moves with its name,
/// which only active links hold among siblings.
pub(crate) async fn settle(
    tx: &mut Tx,
    volume: &VolumeId,
    photo: &LinkId,
    was_hidden: bool,
    now: UnixTime,
) -> Result<()> {
    let Some(link) = link_in(tx, volume, photo).await? else {
        return Ok(());
    };
    if !matches!(link.state, LinkState::Active | LinkState::Trashed) {
        return Ok(());
    }
    let root = LinkId::new(
        query_scalar::<String>("SELECT root_link_id FROM volumes WHERE id = ?")
            .bind(volume.as_str())
            .fetch_one(&mut **tx)
            .await
            .map_err(db_error)?,
    );
    let active = link.state == LinkState::Active;

    let homes: Vec<Placement> = query(
        "SELECT album_photos.album_id, album_photos.name, album_photos.name_hash, \
         album_photos.name_signature_email, album_photos.node_passphrase, \
         album_photos.node_passphrase_signature, album_photos.signature_email, \
         album_photos.content_hash FROM album_photos \
         JOIN albums ON albums.link_id = album_photos.album_id \
         JOIN links ON links.id = albums.link_id \
         WHERE album_photos.photo_id = ? AND albums.hidden = 1 AND links.state = 1 \
         ORDER BY album_photos.seq",
    )
    .bind(photo.as_str())
    .fetch_all(&mut **tx)
    .await
    .map_err(db_error)?
    .iter()
    .map(|row| Placement::from_row(LinkId::new(row.get::<String, _>("album_id")), row))
    .collect();

    let mut moved = false;
    if let Some(home) = homes.first() {
        let lives_in_one = homes
            .iter()
            .any(|h| link.parent_id.as_ref() == Some(&h.parent));
        if !lives_in_one {
            if link.parent_id.as_ref() == Some(&root) {
                keep_timeline_entry(tx, photo).await?;
            }
            if active {
                ensure_name_free(tx, &home.parent, &home.name_hash, Some(photo)).await?;
            }
            place(tx, photo, home).await?;
            moved = true;
        }
        leave_visible_albums(tx, volume, photo, now).await?;
    } else if link.parent_id.as_ref() != Some(&root) {
        let entry = query(
            "SELECT name, name_hash, name_signature_email, node_passphrase, \
             node_passphrase_signature, signature_email, content_hash \
             FROM timeline_entries WHERE photo_id = ?",
        )
        .bind(photo.as_str())
        .fetch_optional(&mut **tx)
        .await
        .map_err(db_error)?
        .map(|row| Placement::from_row(root.clone(), &row));
        if let Some(entry) = entry {
            let free = if active {
                match ensure_name_free(tx, &root, &entry.name_hash, Some(photo)).await {
                    Ok(()) => true,
                    Err(Error::NameConflict(_)) => false,
                    Err(error) => return Err(error),
                }
            } else {
                true
            };
            if free {
                place(tx, photo, &entry).await?;
                query("DELETE FROM timeline_entries WHERE photo_id = ?")
                    .bind(photo.as_str())
                    .execute(&mut **tx)
                    .await
                    .map_err(db_error)?;
                moved = true;
            }
        }
    }

    let hidden = is_hidden(tx, photo).await?;
    if moved || hidden != was_hidden {
        // Clients that never saw a hidden photo learn of it as new.
        let kind = if was_hidden && !hidden {
            EventType::Create
        } else {
            EventType::Update
        };
        record_event(tx, volume, kind, photo, now).await?;
    }
    Ok(())
}

/// Keep `photo`'s timeline entry, the one it has now, for unhiding.
async fn keep_timeline_entry(tx: &mut Tx, photo: &LinkId) -> Result<()> {
    let kept = query(
        "INSERT INTO timeline_entries (photo_id, volume_id, name, name_hash, \
         name_signature_email, node_passphrase, node_passphrase_signature, signature_email, \
         content_hash) \
         SELECT links.id, links.volume_id, links.name, links.name_hash, \
         links.name_signature_email, links.node_passphrase, links.node_passphrase_signature, \
         links.signature_email, photos.content_hash FROM links \
         JOIN photos ON photos.link_id = links.id \
         WHERE links.id = ? AND links.name_hash IS NOT NULL \
         ON CONFLICT (photo_id) DO NOTHING",
    )
    .bind(photo.as_str())
    .execute(&mut **tx)
    .await
    .map_err(db_error)?
    .rows_affected();
    if kept == 0 {
        let already: Option<i64> =
            query_scalar("SELECT 1 FROM timeline_entries WHERE photo_id = ?")
                .bind(photo.as_str())
                .fetch_optional(&mut **tx)
                .await
                .map_err(db_error)?;
        if already.is_none() {
            return Err(Error::IncompatibleState(
                "the photo has no name hash in the timeline and cannot be hidden".into(),
            ));
        }
    }
    Ok(())
}

/// Make `placement.parent` the parent of `photo`, under the name and
/// passphrase `placement` holds for it.
async fn place(tx: &mut Tx, photo: &LinkId, placement: &Placement) -> Result<()> {
    query(
        "UPDATE links SET parent_id = ?, name = ?, name_hash = ?, \
         name_signature_email = COALESCE(?, name_signature_email), node_passphrase = ?, \
         node_passphrase_signature = COALESCE(?, node_passphrase_signature), \
         signature_email = COALESCE(?, signature_email) WHERE id = ?",
    )
    .bind(placement.parent.as_str())
    .bind(&placement.name)
    .bind(&placement.name_hash)
    .bind(&placement.name_signature_email)
    .bind(&placement.node_passphrase)
    .bind(&placement.node_passphrase_signature)
    .bind(&placement.signature_email)
    .bind(photo.as_str())
    .execute(&mut **tx)
    .await
    .map_err(db_error)?;
    query("UPDATE photos SET content_hash = ? WHERE link_id = ?")
        .bind(&placement.content_hash)
        .bind(photo.as_str())
        .execute(&mut **tx)
        .await
        .map_err(db_error)?;
    Ok(())
}

/// Take `photo` out of every album that is not hidden: a hidden photo is
/// shown nowhere.
async fn leave_visible_albums(
    tx: &mut Tx,
    volume: &VolumeId,
    photo: &LinkId,
    now: UnixTime,
) -> Result<()> {
    let albums: Vec<String> = query_scalar(
        "SELECT album_photos.album_id FROM album_photos \
         JOIN albums ON albums.link_id = album_photos.album_id \
         WHERE album_photos.photo_id = ? AND albums.hidden = 0 ORDER BY album_photos.seq",
    )
    .bind(photo.as_str())
    .fetch_all(&mut **tx)
    .await
    .map_err(db_error)?;
    for album in albums {
        query("DELETE FROM album_photos WHERE album_id = ? AND photo_id = ?")
            .bind(&album)
            .bind(photo.as_str())
            .execute(&mut **tx)
            .await
            .map_err(db_error)?;
        query("UPDATE albums SET cover_link_id = NULL WHERE link_id = ? AND cover_link_id = ?")
            .bind(&album)
            .bind(photo.as_str())
            .execute(&mut **tx)
            .await
            .map_err(db_error)?;
        touch(tx, volume, &LinkId::new(album), now).await?;
    }
    Ok(())
}
