//! [`SharingStore`] over SQLite.

use async_trait::async_trait;
use psh_domain::ids::{
    AddressId, ExternalInvitationId, InvitationId, LinkId, MemberId, ShareId, ShareUrlId, UserId,
    VolumeId,
};
use psh_domain::model::drive::{AlbumEntry, EventType, LinkState, LinkType, Share, ShareType};
use psh_domain::model::sharing::{
    ExternalInvitation, Invitation, Member, NewShare, OwnShare, Role, ShareKeyPackets,
};
use psh_domain::ports::SharingStore;
use psh_domain::time::UnixTime;
use psh_domain::{Error, Result};
use sqlx::Row;
use sqlx::sqlite::SqliteRow;

use crate::drive::{Tx, corrupt, insert_share, link_in, link_type, placeholders, record_event};
use crate::{SqliteStore, db_error};

const MEMBER_COLUMNS: &str = "share_members.id, share_members.share_id, shares.volume_id, \
     shares.root_link_id, root.type AS root_link_type, share_members.user_id, share_members.address_id, share_members.email, \
     share_members.inviter_email, share_members.permissions, share_members.key_packet, \
     share_members.key_packet_signature, share_members.session_key_signature, \
     share_members.invited_at, share_members.created_at";

const INVITATION_COLUMNS: &str = "share_invitations.id, share_invitations.share_id, \
     shares.volume_id, shares.root_link_id, root.type AS root_link_type, \
     share_invitations.inviter_email, \
     share_invitations.invitee_email, share_invitations.invitee_user_id, \
     share_invitations.invitee_address_id, share_invitations.permissions, \
     share_invitations.key_packet, share_invitations.key_packet_signature, \
     share_invitations.created_at";

fn role(raw: i64) -> Result<Role> {
    Role::from_permissions(raw).ok_or_else(|| corrupt("share permissions", raw))
}

fn member_from_row(row: &SqliteRow) -> Result<Member> {
    Ok(Member {
        id: MemberId::new(row.get::<String, _>("id")),
        share_id: ShareId::new(row.get::<String, _>("share_id")),
        volume_id: VolumeId::new(row.get::<String, _>("volume_id")),
        root_link_id: LinkId::new(row.get::<String, _>("root_link_id")),
        root_link_type: link_type(row.get("root_link_type"))?,
        user_id: UserId::new(row.get::<String, _>("user_id")),
        address_id: AddressId::new(row.get::<String, _>("address_id")),
        email: row.get("email"),
        inviter_email: row.get("inviter_email"),
        role: role(row.get("permissions"))?,
        key_packet: row.get("key_packet"),
        key_packet_signature: row.get("key_packet_signature"),
        session_key_signature: row.get("session_key_signature"),
        invited_at: UnixTime(row.get("invited_at")),
        created_at: UnixTime(row.get("created_at")),
    })
}

fn invitation_from_row(row: &SqliteRow) -> Result<Invitation> {
    Ok(Invitation {
        id: InvitationId::new(row.get::<String, _>("id")),
        share_id: ShareId::new(row.get::<String, _>("share_id")),
        volume_id: VolumeId::new(row.get::<String, _>("volume_id")),
        root_link_id: LinkId::new(row.get::<String, _>("root_link_id")),
        root_link_type: link_type(row.get("root_link_type"))?,
        inviter_email: row.get("inviter_email"),
        invitee_email: row.get("invitee_email"),
        invitee_user_id: UserId::new(row.get::<String, _>("invitee_user_id")),
        invitee_address_id: AddressId::new(row.get::<String, _>("invitee_address_id")),
        role: role(row.get("permissions"))?,
        key_packet: row.get("key_packet"),
        key_packet_signature: row.get("key_packet_signature"),
        created_at: UnixTime(row.get("created_at")),
    })
}

fn external_from_row(row: &SqliteRow) -> Result<ExternalInvitation> {
    Ok(ExternalInvitation {
        id: ExternalInvitationId::new(row.get::<String, _>("id")),
        share_id: ShareId::new(row.get::<String, _>("share_id")),
        inviter_address_id: AddressId::new(row.get::<String, _>("inviter_address_id")),
        inviter_email: row.get("inviter_email"),
        invitee_email: row.get("invitee_email"),
        role: role(row.get("permissions"))?,
        signature: row.get("signature"),
        created_at: UnixTime(row.get("created_at")),
    })
}

fn own_share_from_row(row: &SqliteRow) -> OwnShare {
    OwnShare {
        share_id: ShareId::new(row.get::<String, _>("id")),
        root_link_id: LinkId::new(row.get::<String, _>("root_link_id")),
        url_id: row.get::<Option<String>, _>("url_id").map(ShareUrlId::new),
    }
}

fn limit_plus_one(limit: usize) -> i64 {
    i64::try_from(limit + 1).unwrap_or(i64::MAX)
}

/// Whether `user` is a member of `share` or invited to it.
async fn already_in(tx: &mut Tx, share: &ShareId, user: &UserId) -> Result<bool> {
    let found: Option<i64> = sqlx::query_scalar(
        "SELECT 1 FROM share_members WHERE share_id = ?1 AND user_id = ?2 \
         UNION ALL SELECT 1 FROM share_invitations WHERE share_id = ?1 AND invitee_user_id = ?2 \
         LIMIT 1",
    )
    .bind(share.as_str())
    .bind(user.as_str())
    .fetch_optional(&mut **tx)
    .await
    .map_err(db_error)?;
    Ok(found.is_some())
}

fn affected(rows: u64, what: &'static str) -> Result<()> {
    if rows == 0 {
        Err(Error::NotFound(what))
    } else {
        Ok(())
    }
}

#[async_trait]
impl SharingStore for SqliteStore {
    async fn create_share(&self, new: &NewShare, now: UnixTime) -> Result<()> {
        let mut tx = self.write().await?;
        let link = link_in(&mut tx, &new.volume_id, &new.root_link_id)
            .await?
            .ok_or(Error::NotFound("link"))?;
        if link.state != LinkState::Active {
            return Err(Error::IncompatibleState(
                "only an active node can be shared".into(),
            ));
        }
        if link.parent_id.is_none() {
            return Err(Error::IncompatibleState(
                "the root folder of a volume cannot be shared".into(),
            ));
        }
        let existing: Option<String> =
            sqlx::query_scalar("SELECT id FROM shares WHERE root_link_id = ? AND type = ?")
                .bind(new.root_link_id.as_str())
                .bind(ShareType::Standard as i64)
                .fetch_optional(&mut *tx)
                .await
                .map_err(db_error)?;
        if existing.is_some() {
            return Err(Error::AlreadyExists("a share on this node".into()));
        }
        insert_share(
            &mut tx,
            &Share {
                id: new.id.clone(),
                volume_id: new.volume_id.clone(),
                kind: ShareType::Standard,
                root_link_id: new.root_link_id.clone(),
                creator_email: new.creator_email.clone(),
                address_id: new.address_id.clone(),
                address_key_id: new.address_key_id.clone(),
                armored_key: new.armored_key.clone(),
                passphrase: new.passphrase.clone(),
                passphrase_signature: new.passphrase_signature.clone(),
                created_at: now,
                modified_at: now,
            },
        )
        .await?;
        sqlx::query(
            "INSERT INTO standard_shares (share_id, passphrase_key_packet, name_key_packet) \
             VALUES (?, ?, ?)",
        )
        .bind(new.id.as_str())
        .bind(&new.key_packets.passphrase)
        .bind(&new.key_packets.name)
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
        record_event(
            &mut tx,
            &new.volume_id,
            EventType::UpdateMetadata,
            &new.root_link_id,
            now,
        )
        .await?;
        tx.commit().await.map_err(db_error)
    }

    async fn key_packets(&self, share: &ShareId) -> Result<Option<ShareKeyPackets>> {
        let row = sqlx::query(
            "SELECT passphrase_key_packet, name_key_packet FROM standard_shares WHERE share_id = ?",
        )
        .bind(share.as_str())
        .fetch_optional(&self.pool)
        .await
        .map_err(db_error)?;
        Ok(row.map(|row| ShareKeyPackets {
            passphrase: row.get("passphrase_key_packet"),
            name: row.get("name_key_packet"),
        }))
    }

    async fn delete_share(&self, share: &ShareId, force: bool, now: UnixTime) -> Result<()> {
        let mut tx = self.write().await?;
        let row =
            sqlx::query("SELECT volume_id, root_link_id FROM shares WHERE id = ? AND type = ?")
                .bind(share.as_str())
                .bind(ShareType::Standard as i64)
                .fetch_optional(&mut *tx)
                .await
                .map_err(db_error)?
                .ok_or(Error::NotFound("share"))?;
        if !force {
            let attached: i64 = sqlx::query_scalar(
                "SELECT (SELECT COUNT(*) FROM share_members WHERE share_id = ?1) \
                 + (SELECT COUNT(*) FROM share_invitations WHERE share_id = ?1) \
                 + (SELECT COUNT(*) FROM share_external_invitations WHERE share_id = ?1) \
                 + (SELECT COUNT(*) FROM share_urls WHERE share_id = ?1)",
            )
            .bind(share.as_str())
            .fetch_one(&mut *tx)
            .await
            .map_err(db_error)?;
            if attached > 0 {
                return Err(Error::ShareNotEmpty(
                    "the share still has members, invitations or public links".into(),
                ));
            }
        }
        // Members, invitations and public links go with it by cascade.
        sqlx::query("DELETE FROM shares WHERE id = ?")
            .bind(share.as_str())
            .execute(&mut *tx)
            .await
            .map_err(db_error)?;
        record_event(
            &mut tx,
            &VolumeId::new(row.get::<String, _>("volume_id")),
            EventType::UpdateMetadata,
            &LinkId::new(row.get::<String, _>("root_link_id")),
            now,
        )
        .await?;
        tx.commit().await.map_err(db_error)
    }

    async fn editors_can_share(&self, share: &ShareId) -> Result<bool> {
        let value: Option<i64> =
            sqlx::query_scalar("SELECT editors_can_share FROM standard_shares WHERE share_id = ?")
                .bind(share.as_str())
                .fetch_optional(&self.pool)
                .await
                .map_err(db_error)?;
        Ok(value == Some(1))
    }

    async fn set_editors_can_share(&self, share: &ShareId, value: bool) -> Result<()> {
        let rows =
            sqlx::query("UPDATE standard_shares SET editors_can_share = ? WHERE share_id = ?")
                .bind(i64::from(value))
                .bind(share.as_str())
                .execute(&self.pool)
                .await
                .map_err(db_error)?
                .rows_affected();
        affected(rows, "share")
    }

    async fn shares_on(&self, volume: &VolumeId, links: &[LinkId]) -> Result<Vec<OwnShare>> {
        if links.is_empty() {
            return Ok(Vec::new());
        }
        let sql = format!(
            "SELECT shares.id, shares.root_link_id, share_urls.id AS url_id FROM shares \
             LEFT JOIN share_urls ON share_urls.share_id = shares.id \
             WHERE shares.volume_id = ? AND shares.type = ? AND shares.root_link_id IN ({})",
            placeholders(links.len())
        );
        let mut query = sqlx::query(&sql)
            .bind(volume.as_str())
            .bind(ShareType::Standard as i64);
        for link in links {
            query = query.bind(link.as_str());
        }
        let rows = query.fetch_all(&self.pool).await.map_err(db_error)?;
        Ok(rows.iter().map(own_share_from_row).collect())
    }

    async fn ancestors(&self, volume: &VolumeId, link: &LinkId) -> Result<Vec<LinkId>> {
        let ids: Vec<String> = sqlx::query_scalar(
            "WITH RECURSIVE up(id, parent_id, depth) AS ( \
               SELECT id, parent_id, 0 FROM links WHERE id = ? AND volume_id = ? \
               UNION ALL \
               SELECT links.id, links.parent_id, up.depth + 1 FROM links \
               JOIN up ON links.id = up.parent_id \
             ) SELECT id FROM up ORDER BY depth",
        )
        .bind(link.as_str())
        .bind(volume.as_str())
        .fetch_all(&self.pool)
        .await
        .map_err(db_error)?;
        Ok(ids.into_iter().map(LinkId::new).collect())
    }

    async fn album_inclusions(
        &self,
        volume: &VolumeId,
        photo: &LinkId,
    ) -> Result<Vec<(LinkId, AlbumEntry)>> {
        let rows = sqlx::query(
            "SELECT album_photos.album_id, album_photos.name, album_photos.name_hash, \
             album_photos.name_signature_email, album_photos.node_passphrase, \
             album_photos.node_passphrase_signature, album_photos.signature_email, \
             album_photos.content_hash FROM album_photos \
             JOIN links AS album ON album.id = album_photos.album_id \
             WHERE album_photos.photo_id = ? AND album.volume_id = ? AND album.state = ? \
             ORDER BY album_photos.seq",
        )
        .bind(photo.as_str())
        .bind(volume.as_str())
        .bind(LinkState::Active as i64)
        .fetch_all(&self.pool)
        .await
        .map_err(db_error)?;
        Ok(rows
            .iter()
            .map(|row| {
                (
                    LinkId::new(row.get::<String, _>("album_id")),
                    AlbumEntry {
                        link_id: photo.clone(),
                        name: row.get("name"),
                        name_hash: row.get("name_hash"),
                        name_signature_email: row.get("name_signature_email"),
                        node_passphrase: row.get("node_passphrase"),
                        node_passphrase_signature: row.get("node_passphrase_signature"),
                        signature_email: row.get("signature_email"),
                        content_hash: row.get("content_hash"),
                    },
                )
            })
            .collect())
    }

    async fn memberships(&self, user: &UserId, volume: &VolumeId) -> Result<Vec<Member>> {
        let rows = sqlx::query(&format!(
            "SELECT {MEMBER_COLUMNS} FROM share_members \
             JOIN shares ON shares.id = share_members.share_id \
             JOIN links AS root ON root.id = shares.root_link_id \
             WHERE share_members.user_id = ? AND shares.volume_id = ? ORDER BY share_members.seq"
        ))
        .bind(user.as_str())
        .bind(volume.as_str())
        .fetch_all(&self.pool)
        .await
        .map_err(db_error)?;
        rows.iter().map(member_from_row).collect()
    }

    async fn members(&self, share: &ShareId) -> Result<Vec<Member>> {
        let rows = sqlx::query(&format!(
            "SELECT {MEMBER_COLUMNS} FROM share_members \
             JOIN shares ON shares.id = share_members.share_id \
             JOIN links AS root ON root.id = shares.root_link_id \
             WHERE share_members.share_id = ? ORDER BY share_members.seq"
        ))
        .bind(share.as_str())
        .fetch_all(&self.pool)
        .await
        .map_err(db_error)?;
        rows.iter().map(member_from_row).collect()
    }

    async fn update_member(&self, share: &ShareId, id: &MemberId, role: Role) -> Result<()> {
        let rows =
            sqlx::query("UPDATE share_members SET permissions = ? WHERE share_id = ? AND id = ?")
                .bind(i64::from(role.permissions()))
                .bind(share.as_str())
                .bind(id.as_str())
                .execute(&self.pool)
                .await
                .map_err(db_error)?
                .rows_affected();
        affected(rows, "member")
    }

    async fn delete_member(&self, share: &ShareId, id: &MemberId) -> Result<()> {
        let rows = sqlx::query("DELETE FROM share_members WHERE share_id = ? AND id = ?")
            .bind(share.as_str())
            .bind(id.as_str())
            .execute(&self.pool)
            .await
            .map_err(db_error)?
            .rows_affected();
        affected(rows, "member")
    }

    async fn create_invitation(&self, invitation: &Invitation) -> Result<()> {
        let mut tx = self.write().await?;
        if already_in(&mut tx, &invitation.share_id, &invitation.invitee_user_id).await? {
            return Err(Error::AlreadyExists(
                "a membership or invitation for this user".into(),
            ));
        }
        sqlx::query(
            "INSERT INTO share_invitations (id, share_id, inviter_email, invitee_email, \
             invitee_user_id, invitee_address_id, permissions, key_packet, key_packet_signature, \
             created_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(invitation.id.as_str())
        .bind(invitation.share_id.as_str())
        .bind(&invitation.inviter_email)
        .bind(&invitation.invitee_email)
        .bind(invitation.invitee_user_id.as_str())
        .bind(invitation.invitee_address_id.as_str())
        .bind(i64::from(invitation.role.permissions()))
        .bind(&invitation.key_packet)
        .bind(&invitation.key_packet_signature)
        .bind(invitation.created_at.0)
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
        tx.commit().await.map_err(db_error)
    }

    async fn invitations(&self, share: &ShareId) -> Result<Vec<Invitation>> {
        let rows = sqlx::query(&format!(
            "SELECT {INVITATION_COLUMNS} FROM share_invitations \
             JOIN shares ON shares.id = share_invitations.share_id \
             JOIN links AS root ON root.id = shares.root_link_id \
             WHERE share_invitations.share_id = ? ORDER BY share_invitations.seq"
        ))
        .bind(share.as_str())
        .fetch_all(&self.pool)
        .await
        .map_err(db_error)?;
        rows.iter().map(invitation_from_row).collect()
    }

    async fn invitation(&self, id: &InvitationId) -> Result<Option<Invitation>> {
        let row = sqlx::query(&format!(
            "SELECT {INVITATION_COLUMNS} FROM share_invitations \
             JOIN shares ON shares.id = share_invitations.share_id \
             JOIN links AS root ON root.id = shares.root_link_id \
             WHERE share_invitations.id = ?"
        ))
        .bind(id.as_str())
        .fetch_optional(&self.pool)
        .await
        .map_err(db_error)?;
        row.as_ref().map(invitation_from_row).transpose()
    }

    async fn update_invitation(
        &self,
        share: &ShareId,
        id: &InvitationId,
        role: Role,
    ) -> Result<()> {
        let rows = sqlx::query(
            "UPDATE share_invitations SET permissions = ? WHERE share_id = ? AND id = ?",
        )
        .bind(i64::from(role.permissions()))
        .bind(share.as_str())
        .bind(id.as_str())
        .execute(&self.pool)
        .await
        .map_err(db_error)?
        .rows_affected();
        affected(rows, "invitation")
    }

    async fn delete_invitation(&self, share: &ShareId, id: &InvitationId) -> Result<()> {
        let rows = sqlx::query("DELETE FROM share_invitations WHERE share_id = ? AND id = ?")
            .bind(share.as_str())
            .bind(id.as_str())
            .execute(&self.pool)
            .await
            .map_err(db_error)?
            .rows_affected();
        affected(rows, "invitation")
    }

    async fn incoming_invitations(&self, user: &UserId) -> Result<Vec<Invitation>> {
        let rows = sqlx::query(&format!(
            "SELECT {INVITATION_COLUMNS} FROM share_invitations \
             JOIN shares ON shares.id = share_invitations.share_id \
             JOIN links AS root ON root.id = shares.root_link_id \
             WHERE share_invitations.invitee_user_id = ? ORDER BY share_invitations.seq"
        ))
        .bind(user.as_str())
        .fetch_all(&self.pool)
        .await
        .map_err(db_error)?;
        rows.iter().map(invitation_from_row).collect()
    }

    async fn accept_invitation(
        &self,
        id: &InvitationId,
        member: &MemberId,
        session_key_signature: &str,
        now: UnixTime,
    ) -> Result<Member> {
        let mut tx = self.write().await?;
        let row = sqlx::query(&format!(
            "SELECT {INVITATION_COLUMNS} FROM share_invitations \
             JOIN shares ON shares.id = share_invitations.share_id \
             JOIN links AS root ON root.id = shares.root_link_id \
             WHERE share_invitations.id = ?"
        ))
        .bind(id.as_str())
        .fetch_optional(&mut *tx)
        .await
        .map_err(db_error)?
        .ok_or(Error::NotFound("invitation"))?;
        let invitation = invitation_from_row(&row)?;
        sqlx::query("DELETE FROM share_invitations WHERE id = ?")
            .bind(id.as_str())
            .execute(&mut *tx)
            .await
            .map_err(db_error)?;
        let accepted = Member {
            id: member.clone(),
            share_id: invitation.share_id,
            volume_id: invitation.volume_id,
            root_link_id: invitation.root_link_id,
            root_link_type: invitation.root_link_type,
            user_id: invitation.invitee_user_id,
            address_id: invitation.invitee_address_id,
            email: invitation.invitee_email,
            inviter_email: invitation.inviter_email,
            role: invitation.role,
            key_packet: invitation.key_packet,
            key_packet_signature: invitation.key_packet_signature,
            session_key_signature: session_key_signature.to_owned(),
            invited_at: invitation.created_at,
            created_at: now,
        };
        sqlx::query(
            "INSERT INTO share_members (id, share_id, user_id, address_id, email, inviter_email, \
             permissions, key_packet, key_packet_signature, session_key_signature, invited_at, \
             created_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(accepted.id.as_str())
        .bind(accepted.share_id.as_str())
        .bind(accepted.user_id.as_str())
        .bind(accepted.address_id.as_str())
        .bind(&accepted.email)
        .bind(&accepted.inviter_email)
        .bind(i64::from(accepted.role.permissions()))
        .bind(&accepted.key_packet)
        .bind(&accepted.key_packet_signature)
        .bind(&accepted.session_key_signature)
        .bind(accepted.invited_at.0)
        .bind(accepted.created_at.0)
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
        tx.commit().await.map_err(db_error)?;
        Ok(accepted)
    }

    async fn shared_with_me(
        &self,
        user: &UserId,
        kind: Option<LinkType>,
        anchor: Option<&MemberId>,
        limit: usize,
    ) -> Result<(Vec<Member>, bool)> {
        let after: i64 = match anchor {
            None => 0,
            Some(anchor) => {
                sqlx::query_scalar("SELECT seq FROM share_members WHERE id = ? AND user_id = ?")
                    .bind(anchor.as_str())
                    .bind(user.as_str())
                    .fetch_optional(&self.pool)
                    .await
                    .map_err(db_error)?
                    .ok_or(Error::NotFound("anchor"))?
            }
        };
        let rows = sqlx::query(&format!(
            "SELECT {MEMBER_COLUMNS} FROM share_members \
             JOIN shares ON shares.id = share_members.share_id \
             JOIN links AS root ON root.id = shares.root_link_id \
             WHERE share_members.user_id = ? AND share_members.seq > ? AND root.state = ? \
               AND (? IS NULL OR root.type = ?) \
             ORDER BY share_members.seq LIMIT ?"
        ))
        .bind(user.as_str())
        .bind(after)
        .bind(LinkState::Active as i64)
        .bind(kind.map(|k| k as i64))
        .bind(kind.map(|k| k as i64))
        .bind(limit_plus_one(limit))
        .fetch_all(&self.pool)
        .await
        .map_err(db_error)?;
        let more = rows.len() > limit;
        let members = rows
            .iter()
            .take(limit)
            .map(member_from_row)
            .collect::<Result<_>>()?;
        Ok((members, more))
    }

    async fn shared_by_me(
        &self,
        volume: &VolumeId,
        anchor: Option<&ShareId>,
        limit: usize,
    ) -> Result<(Vec<OwnShare>, bool)> {
        let after: i64 = match anchor {
            None => 0,
            Some(anchor) => {
                sqlx::query_scalar("SELECT rowid FROM shares WHERE id = ? AND volume_id = ?")
                    .bind(anchor.as_str())
                    .bind(volume.as_str())
                    .fetch_optional(&self.pool)
                    .await
                    .map_err(db_error)?
                    .ok_or(Error::NotFound("anchor"))?
            }
        };
        let rows = sqlx::query(
            "SELECT shares.id, shares.root_link_id, share_urls.id AS url_id FROM shares \
             LEFT JOIN share_urls ON share_urls.share_id = shares.id \
             WHERE shares.volume_id = ? AND shares.type = ? AND shares.rowid > ? AND ( \
               share_urls.id IS NOT NULL \
               OR EXISTS (SELECT 1 FROM share_members WHERE share_id = shares.id) \
               OR EXISTS (SELECT 1 FROM share_invitations WHERE share_id = shares.id) \
               OR EXISTS (SELECT 1 FROM share_external_invitations WHERE share_id = shares.id)) \
             ORDER BY shares.rowid LIMIT ?",
        )
        .bind(volume.as_str())
        .bind(ShareType::Standard as i64)
        .bind(after)
        .bind(limit_plus_one(limit))
        .fetch_all(&self.pool)
        .await
        .map_err(db_error)?;
        let more = rows.len() > limit;
        Ok((
            rows.iter().take(limit).map(own_share_from_row).collect(),
            more,
        ))
    }

    async fn create_external_invitation(&self, invitation: &ExternalInvitation) -> Result<()> {
        let mut tx = self.write().await?;
        let exists: Option<i64> = sqlx::query_scalar(
            "SELECT 1 FROM share_external_invitations WHERE share_id = ? AND invitee_email = ?",
        )
        .bind(invitation.share_id.as_str())
        .bind(&invitation.invitee_email)
        .fetch_optional(&mut *tx)
        .await
        .map_err(db_error)?;
        if exists.is_some() {
            return Err(Error::AlreadyExists("an invitation for this email".into()));
        }
        sqlx::query(
            "INSERT INTO share_external_invitations (id, share_id, inviter_address_id, \
             inviter_email, invitee_email, permissions, signature, created_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(invitation.id.as_str())
        .bind(invitation.share_id.as_str())
        .bind(invitation.inviter_address_id.as_str())
        .bind(&invitation.inviter_email)
        .bind(&invitation.invitee_email)
        .bind(i64::from(invitation.role.permissions()))
        .bind(&invitation.signature)
        .bind(invitation.created_at.0)
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
        tx.commit().await.map_err(db_error)
    }

    async fn external_invitations(&self, share: &ShareId) -> Result<Vec<ExternalInvitation>> {
        let rows = sqlx::query(
            "SELECT id, share_id, inviter_address_id, inviter_email, invitee_email, permissions, \
             signature, created_at FROM share_external_invitations WHERE share_id = ? ORDER BY seq",
        )
        .bind(share.as_str())
        .fetch_all(&self.pool)
        .await
        .map_err(db_error)?;
        rows.iter().map(external_from_row).collect()
    }

    async fn delete_external_invitation(
        &self,
        share: &ShareId,
        id: &ExternalInvitationId,
    ) -> Result<()> {
        let rows =
            sqlx::query("DELETE FROM share_external_invitations WHERE share_id = ? AND id = ?")
                .bind(share.as_str())
                .bind(id.as_str())
                .execute(&self.pool)
                .await
                .map_err(db_error)?
                .rows_affected();
        affected(rows, "invitation")
    }
}

#[cfg(test)]
mod tests;
