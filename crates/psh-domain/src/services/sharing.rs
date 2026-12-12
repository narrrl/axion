//! Sharing nodes with other users of the instance: standard shares, their
//! members, and invitations.
//!
//! The owner of a volume shares a node by creating a standard share on it,
//! then invites users by email. Each invitation carries the share
//! passphrase's session key encrypted to the invitee's address key; on
//! accepting, the invitee becomes a member and reads the share through that
//! key packet (see [`crate::services::access`]). Admins manage invitations
//! and members; anyone in the share may list them.

use std::sync::Arc;

use psh_srp::Moduli;

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;

use crate::events::{Events, InstanceEvent};
use crate::ids::{
    AddressId, AddressKeyId, ExternalInvitationId, InvitationId, LinkId, MemberId, ShareId,
    ShareUrlId, VolumeId, url_token,
};
use crate::model::Scope;
use crate::model::drive::{Link, LinkState, LinkType, Share, ShareType, Volume, VolumeState};
use crate::model::public_links::{
    Bookmark, FLAG_CUSTOM_PASSWORD, FLAG_GENERATED_PASSWORD, ShareUrl, ShareUrlSettings,
};
use crate::model::sharing::{
    ExternalInvitation, Invitation, Member, NewShare, OwnShare, Role, ShareKeyPackets,
};
use crate::pgp;
use crate::ports::{AccountStore, DriveStore, PublicLinkStore, SharingStore};
use crate::services::access::{VolumeAccess, open_to_share_key};
use crate::services::auth::AuthContext;
use crate::services::drive::{address_key, armored, email, writable_volume};
use crate::services::public_links::visitor_passphrase;
use crate::time::Clock;
use crate::time::UnixTime;
use crate::{Error, Result};

/// Items per page of the shared-with-me and shared-by-me listings.
pub const SHARED_PAGE_SIZE: usize = 150;

#[derive(Debug, Clone)]
pub struct SharingService {
    accounts: Arc<dyn AccountStore>,
    drive: Arc<dyn DriveStore>,
    sharing: Arc<dyn SharingStore>,
    links: Arc<dyn PublicLinkStore>,
    clock: Arc<dyn Clock>,
    moduli: Moduli,
    events: Events,
}

/// `POST volumes/{id}/shares` (upstream `CreateShareRequestDto`).
#[derive(Debug, Clone)]
pub struct ShareRequest {
    pub root_link_id: LinkId,
    pub address_id: AddressId,
    pub share_key: String,
    pub share_passphrase: String,
    pub share_passphrase_signature: String,
    pub passphrase_key_packet: String,
    pub name_key_packet: String,
}

/// `POST v2/shares/{id}/invitations` (upstream `InviteProtonUserRequestDto`).
#[derive(Debug, Clone)]
pub struct InviteRequest {
    pub inviter_email: String,
    pub invitee_email: String,
    pub role: Role,
    pub key_packet: String,
    pub key_packet_signature: String,
}

/// `POST v2/shares/{id}/external-invitations`.
#[derive(Debug, Clone)]
pub struct ExternalInviteRequest {
    pub inviter_address_id: AddressId,
    pub invitee_email: String,
    pub role: Role,
    pub signature: String,
}

/// An invitation as its invitee reads it before accepting: the share key
/// and passphrase readable with the invitation's key packet, and the
/// shared node with its name readable with the share key.
#[derive(Debug, Clone)]
pub struct InvitationDetails {
    pub invitation: Invitation,
    pub share: Share,
    pub link: Link,
}

/// One page of the shared-with-me listing.
#[derive(Debug, Clone)]
pub struct SharedWithMePage {
    pub members: Vec<Member>,
    pub anchor: Option<MemberId>,
    pub more: bool,
}

/// One page of the shared-by-me listing.
#[derive(Debug, Clone)]
pub struct SharedByMePage {
    pub shares: Vec<OwnShare>,
    pub anchor: Option<ShareId>,
    pub more: bool,
}

/// `POST shares/{id}/urls` and `PUT shares/{id}/urls/{id}`: the settings
/// as sent, before they are checked.
#[derive(Debug, Clone)]
pub struct ShareUrlRequest {
    pub permissions: i64,
    pub flags: i64,
    pub share_password_salt: String,
    pub share_passphrase_key_packet: String,
    pub password: String,
    pub srp_salt: Vec<u8>,
    pub srp_verifier: Vec<u8>,
    pub srp_modulus_id: String,
    pub expiration_time: Option<i64>,
    pub max_accesses: i64,
}

/// `POST v2/urls/{token}/bookmark`.
#[derive(Debug, Clone)]
pub struct BookmarkRequest {
    pub encrypted_url_password: String,
    pub address_id: AddressId,
    pub address_key_id: AddressKeyId,
}

/// A bookmark as its owner lists it: the share key with its passphrase
/// readable with the link password, and the shared node with its name and
/// passphrase readable with the share key.
#[derive(Debug, Clone)]
pub struct BookmarkItem {
    pub bookmark: Bookmark,
    pub url: ShareUrl,
    pub share_key: String,
    pub share_passphrase: String,
    pub link: Link,
}

/// A standard share and the caller's role in it.
struct InShare {
    share: Share,
    volume: Volume,
    role: Role,
    /// The caller's membership; `None` for the owner.
    member: Option<Member>,
}

impl SharingService {
    pub fn new(
        accounts: Arc<dyn AccountStore>,
        drive: Arc<dyn DriveStore>,
        sharing: Arc<dyn SharingStore>,
        links: Arc<dyn PublicLinkStore>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            accounts,
            drive,
            sharing,
            links,
            clock,
            moduli: Moduli::default(),
            events: Events::default(),
        }
    }

    /// Report invitations and new public links to `events`.
    pub fn with_events(mut self, events: Events) -> Self {
        self.events = events;
        self
    }

    /// Accept link passwords over these moduli instead of Proton's only.
    pub fn with_moduli(mut self, moduli: Moduli) -> Self {
        self.moduli = moduli;
        self
    }

    /// `POST volumes/{id}/shares`: share a node of the caller's volume.
    pub async fn create_share(
        &self,
        ctx: &AuthContext,
        volume: &VolumeId,
        request: ShareRequest,
    ) -> Result<ShareId> {
        ctx.require(Scope::Full)?;
        for (field, value) in [
            ("ShareKey", &request.share_key),
            ("SharePassphrase", &request.share_passphrase),
            (
                "SharePassphraseSignature",
                &request.share_passphrase_signature,
            ),
        ] {
            armored(field, value)?;
        }
        pgp::Message::from_armored(&request.share_passphrase)?;
        pgp::key_packet(&request.passphrase_key_packet)?;
        pgp::key_packet(&request.name_key_packet)?;
        let volume = writable_volume(self.drive.as_ref(), ctx, volume).await?;
        let (address, key) = address_key(
            self.accounts.as_ref(),
            ctx.user_id(),
            &request.address_id,
            None,
        )
        .await?;
        let id = ShareId::generate();
        self.sharing
            .create_share(
                &NewShare {
                    id: id.clone(),
                    volume_id: volume.id,
                    root_link_id: request.root_link_id,
                    address_id: address.id,
                    address_key_id: key,
                    creator_email: address.email,
                    armored_key: request.share_key,
                    passphrase: request.share_passphrase,
                    passphrase_signature: request.share_passphrase_signature,
                    key_packets: ShareKeyPackets {
                        passphrase: request.passphrase_key_packet,
                        name: request.name_key_packet,
                    },
                },
                self.clock.now(),
            )
            .await?;
        tracing::info!(share = %id, "share created");
        Ok(id)
    }

    /// `DELETE shares/{id}`: stop sharing a node. Owner and admins only.
    /// Without `force`, a share that still has members, invitations or a
    /// public link is kept (`2005`).
    pub async fn delete_share(
        &self,
        ctx: &AuthContext,
        share: &ShareId,
        force: bool,
    ) -> Result<()> {
        ctx.require(Scope::Full)?;
        let in_share = self.admin(ctx, share).await?;
        writable_volume_state(&in_share.volume)?;
        self.sharing
            .delete_share(&in_share.share.id, force, self.clock.now())
            .await?;
        tracing::info!(share = %share, "share deleted");
        Ok(())
    }

    /// `PUT shares/{id}/editors-can-share`. Owner and admins only.
    pub async fn set_editors_can_share(
        &self,
        ctx: &AuthContext,
        share: &ShareId,
        value: bool,
    ) -> Result<()> {
        ctx.require(Scope::Full)?;
        let in_share = self.admin(ctx, share).await?;
        self.sharing
            .set_editors_can_share(&in_share.share.id, value)
            .await
    }

    /// `GET v2/shares/{id}/invitations`
    pub async fn invitations(&self, ctx: &AuthContext, share: &ShareId) -> Result<Vec<Invitation>> {
        ctx.require(Scope::Full)?;
        self.in_share(ctx, share).await?;
        self.sharing.invitations(share).await
    }

    /// `POST v2/shares/{id}/invitations`: invite a user of the instance.
    pub async fn invite(
        &self,
        ctx: &AuthContext,
        share: &ShareId,
        request: InviteRequest,
    ) -> Result<Invitation> {
        ctx.require(Scope::Full)?;
        email("InviterEmail", &request.inviter_email)?;
        email("InviteeEmail", &request.invitee_email)?;
        pgp::key_packet(&request.key_packet)?;
        signature("KeyPacketSignature", &request.key_packet_signature)?;
        let in_share = self.manager(ctx, share).await?;
        if request.role > in_share.role {
            return Err(Error::PermissionDenied(
                "an invitation cannot grant more than the inviter has".into(),
            ));
        }
        let inviter_email = self.own_email(ctx, &request.inviter_email).await?;

        let invitee_email = request.invitee_email.to_lowercase();
        let invitee = self
            .accounts
            .user_by_login(&invitee_email)
            .await?
            .ok_or(Error::NotFound("user"))?;
        let address = self
            .accounts
            .addresses(&invitee.id)
            .await?
            .into_iter()
            .find(|a| a.email == invitee_email && a.enabled)
            .ok_or(Error::NotFound("address"))?;
        if &invitee.id == ctx.user_id() {
            return Err(Error::invalid("you cannot invite yourself"));
        }
        if invitee.id == in_share.volume.user_id {
            return Err(Error::AlreadyExists("the owner of the share".into()));
        }
        let root = self
            .drive
            .links(
                &in_share.volume.id,
                std::slice::from_ref(&in_share.share.root_link_id),
            )
            .await?
            .pop()
            .ok_or(Error::NotFound("link"))?;
        let invitation = Invitation {
            id: InvitationId::generate(),
            share_id: share.clone(),
            volume_id: in_share.volume.id,
            root_link_id: in_share.share.root_link_id,
            root_link_type: root.kind,
            inviter_email,
            invitee_email: request.invitee_email,
            invitee_user_id: invitee.id,
            invitee_address_id: address.id,
            role: request.role,
            key_packet: request.key_packet,
            key_packet_signature: request.key_packet_signature,
            created_at: self.clock.now(),
        };
        self.sharing.create_invitation(&invitation).await?;
        tracing::info!(share = %share, invitation = %invitation.id, "user invited");
        self.events.emit(
            invitation.created_at,
            InstanceEvent::ShareInvited {
                user: ctx.user_id().to_string(),
                invitee: invitation.invitee_email.clone(),
            },
        );
        Ok(invitation)
    }

    /// `PUT v2/shares/{id}/invitations/{id}`
    pub async fn update_invitation(
        &self,
        ctx: &AuthContext,
        share: &ShareId,
        id: &InvitationId,
        role: Role,
    ) -> Result<()> {
        ctx.require(Scope::Full)?;
        let in_share = self.manager(ctx, share).await?;
        if role > in_share.role {
            return Err(Error::PermissionDenied(
                "an invitation cannot grant more than the inviter has".into(),
            ));
        }
        self.sharing.update_invitation(share, id, role).await
    }

    /// `DELETE v2/shares/{id}/invitations/{id}`
    pub async fn delete_invitation(
        &self,
        ctx: &AuthContext,
        share: &ShareId,
        id: &InvitationId,
    ) -> Result<()> {
        ctx.require(Scope::Full)?;
        self.manager(ctx, share).await?;
        self.sharing.delete_invitation(share, id).await
    }

    /// `GET v2/shares/{id}/members`: members other than the owner.
    pub async fn members(&self, ctx: &AuthContext, share: &ShareId) -> Result<Vec<Member>> {
        ctx.require(Scope::Full)?;
        self.in_share(ctx, share).await?;
        self.sharing.members(share).await
    }

    /// `PUT v2/shares/{id}/members/{id}`
    pub async fn update_member(
        &self,
        ctx: &AuthContext,
        share: &ShareId,
        id: &MemberId,
        role: Role,
    ) -> Result<()> {
        ctx.require(Scope::Full)?;
        let in_share = self.admin(ctx, share).await?;
        if role > in_share.role {
            return Err(Error::PermissionDenied(
                "a member cannot be given more than the caller has".into(),
            ));
        }
        self.sharing.update_member(share, id, role).await
    }

    /// `DELETE v2/shares/{id}/members/{id}`: an admin removes a member, or
    /// a member leaves.
    pub async fn delete_member(
        &self,
        ctx: &AuthContext,
        share: &ShareId,
        id: &MemberId,
    ) -> Result<()> {
        ctx.require(Scope::Full)?;
        let in_share = self.in_share(ctx, share).await?;
        let leaving = in_share.member.as_ref().is_some_and(|m| &m.id == id);
        if !leaving && in_share.role != Role::Admin {
            return Err(Error::PermissionDenied(
                "only an admin can remove other members".into(),
            ));
        }
        self.sharing.delete_member(share, id).await
    }

    /// `GET v2/shares/{id}/external-invitations`
    pub async fn external_invitations(
        &self,
        ctx: &AuthContext,
        share: &ShareId,
    ) -> Result<Vec<ExternalInvitation>> {
        ctx.require(Scope::Full)?;
        self.in_share(ctx, share).await?;
        self.sharing.external_invitations(share).await
    }

    /// `POST v2/shares/{id}/external-invitations`: invite someone without
    /// an account here. Stored for an admin to turn into an invitation once
    /// they have one; this server sends no email.
    pub async fn invite_external(
        &self,
        ctx: &AuthContext,
        share: &ShareId,
        request: ExternalInviteRequest,
    ) -> Result<ExternalInvitation> {
        ctx.require(Scope::Full)?;
        email("InviteeEmail", &request.invitee_email)?;
        signature("ExternalInvitationSignature", &request.signature)?;
        let in_share = self.manager(ctx, share).await?;
        if request.role > in_share.role {
            return Err(Error::PermissionDenied(
                "an invitation cannot grant more than the inviter has".into(),
            ));
        }
        let inviter = self
            .accounts
            .addresses(ctx.user_id())
            .await?
            .into_iter()
            .find(|a| a.id == request.inviter_address_id && a.enabled)
            .ok_or(Error::NotFound("address"))?;
        let invitee_email = request.invitee_email.to_lowercase();
        if self.accounts.user_by_login(&invitee_email).await?.is_some() {
            return Err(Error::invalid(
                "this address has an account here; invite it as a user",
            ));
        }
        let invitation = ExternalInvitation {
            id: ExternalInvitationId::generate(),
            share_id: share.clone(),
            inviter_address_id: inviter.id,
            inviter_email: inviter.email,
            invitee_email,
            role: request.role,
            signature: request.signature,
            created_at: self.clock.now(),
        };
        self.sharing.create_external_invitation(&invitation).await?;
        Ok(invitation)
    }

    /// `DELETE v2/shares/{id}/external-invitations/{id}`
    pub async fn delete_external_invitation(
        &self,
        ctx: &AuthContext,
        share: &ShareId,
        id: &ExternalInvitationId,
    ) -> Result<()> {
        ctx.require(Scope::Full)?;
        self.manager(ctx, share).await?;
        self.sharing.delete_external_invitation(share, id).await
    }

    /// `GET v2/shares/invitations`: invitations waiting for the caller.
    pub async fn incoming(&self, ctx: &AuthContext) -> Result<Vec<Invitation>> {
        ctx.require(Scope::Full)?;
        self.sharing.incoming_invitations(ctx.user_id()).await
    }

    /// `GET v2/user-link-access`: the caller's pending invitations to `link`
    /// or to one of its ancestors, oldest first. Only invitations addressed
    /// to the caller are ever returned, so asking about any link reveals
    /// nothing beyond what `incoming` already lists.
    pub async fn link_access(
        &self,
        ctx: &AuthContext,
        volume: &VolumeId,
        link: &LinkId,
    ) -> Result<Vec<Invitation>> {
        ctx.require(Scope::Full)?;
        let incoming = self.sharing.incoming_invitations(ctx.user_id()).await?;
        if incoming.is_empty() {
            return Ok(incoming);
        }
        let chain = self.sharing.ancestors(volume, link).await?;
        Ok(incoming
            .into_iter()
            .filter(|invitation| {
                &invitation.volume_id == volume && chain.contains(&invitation.root_link_id)
            })
            .collect())
    }

    /// `GET v2/shares/invitations/{id}`
    pub async fn invitation(
        &self,
        ctx: &AuthContext,
        id: &InvitationId,
    ) -> Result<InvitationDetails> {
        ctx.require(Scope::Full)?;
        let invitation = self.own_invitation(ctx, id).await?;
        let share = self
            .drive
            .share(&invitation.share_id)
            .await?
            .ok_or(Error::NotFound("invitation"))?;
        let packets = self
            .sharing
            .key_packets(&share.id)
            .await?
            .ok_or(Error::NotFound("invitation"))?;
        let mut link = self
            .drive
            .links(&share.volume_id, std::slice::from_ref(&share.root_link_id))
            .await?
            .pop()
            .ok_or(Error::NotFound("invitation"))?;
        // The invitee holds neither the shared node's parent key nor the
        // owner's address key: only the invitation's and the share key's
        // packets go in front of the encrypted data.
        let passphrase = pgp::Message::from_armored(&share.passphrase).map_err(|_| {
            Error::internal(format!("share {} has a malformed passphrase", share.id))
        })?;
        let key_packet = pgp::key_packet(&invitation.key_packet)?;
        let share = Share {
            passphrase: passphrase.armored_with(&[&key_packet]),
            ..share
        };
        let name_packet = pgp::key_packet(&packets.name)?;
        match pgp::Message::from_armored(&link.name) {
            Ok(name) => link.name = name.armored_with(&[&name_packet]),
            Err(_) => open_to_share_key(&mut link, &packets),
        }
        link.parent_id = None;
        Ok(InvitationDetails {
            invitation,
            share,
            link,
        })
    }

    /// `POST v2/shares/invitations/{id}/accept`
    pub async fn accept(
        &self,
        ctx: &AuthContext,
        id: &InvitationId,
        session_key_signature: &str,
    ) -> Result<Member> {
        ctx.require(Scope::Full)?;
        signature("SessionKeySignature", session_key_signature)?;
        self.own_invitation(ctx, id).await?;
        let member = self
            .sharing
            .accept_invitation(
                id,
                &MemberId::generate(),
                session_key_signature,
                self.clock.now(),
            )
            .await?;
        tracing::info!(share = %member.share_id, member = %member.id, "invitation accepted");
        Ok(member)
    }

    /// `POST v2/shares/invitations/{id}/reject`
    pub async fn reject(&self, ctx: &AuthContext, id: &InvitationId) -> Result<()> {
        ctx.require(Scope::Full)?;
        let invitation = self.own_invitation(ctx, id).await?;
        self.sharing
            .delete_invitation(&invitation.share_id, id)
            .await
    }

    /// `GET v2/sharedwithme`, or with `kind` `GET photos/albums/shared-with-me`.
    pub async fn shared_with_me(
        &self,
        ctx: &AuthContext,
        kind: Option<LinkType>,
        anchor: Option<&MemberId>,
    ) -> Result<SharedWithMePage> {
        ctx.require(Scope::Full)?;
        let (members, more) = self
            .sharing
            .shared_with_me(ctx.user_id(), kind, anchor, SHARED_PAGE_SIZE)
            .await?;
        Ok(SharedWithMePage {
            anchor: more.then(|| members.last().map(|m| m.id.clone())).flatten(),
            members,
            more,
        })
    }

    /// `GET v2/volumes/{id}/shares`: the caller's shares that someone is in
    /// or invited to.
    pub async fn shared_by_me(
        &self,
        ctx: &AuthContext,
        volume: &VolumeId,
        anchor: Option<&ShareId>,
    ) -> Result<SharedByMePage> {
        ctx.require(Scope::Full)?;
        let volume = crate::services::drive::own_volume(self.drive.as_ref(), ctx, volume).await?;
        let (shares, more) = self
            .sharing
            .shared_by_me(&volume.id, anchor, SHARED_PAGE_SIZE)
            .await?;
        Ok(SharedByMePage {
            anchor: more
                .then(|| shares.last().map(|s| s.share_id.clone()))
                .flatten(),
            shares,
            more,
        })
    }

    /// The standard share `id` and the caller's role in it. `NotFound` for
    /// anyone neither owning nor in it.
    /// `POST shares/{id}/urls`: open the share to anyone with the URL.
    /// Admins only; one link per share.
    pub async fn create_url(
        &self,
        ctx: &AuthContext,
        share: &ShareId,
        creator_email: &str,
        request: ShareUrlRequest,
    ) -> Result<ShareUrl> {
        ctx.require(Scope::Full)?;
        let now = self.clock.now();
        let settings = url_settings(request, &self.moduli, now)?;
        let in_share = self.manager(ctx, share).await?;
        writable_volume_state(&in_share.volume)?;
        let creator_email = self.own_email(ctx, creator_email).await?;
        let url = ShareUrl {
            id: ShareUrlId::generate(),
            token: url_token(),
            share_id: in_share.share.id,
            volume_id: in_share.volume.id,
            root_link_id: in_share.share.root_link_id,
            creator_email,
            settings,
            num_accesses: 0,
            created_at: now,
        };
        self.links.create_share_url(&url).await?;
        tracing::info!(share = %url.share_id, url = %url.id, "public link created");
        self.events.emit(
            now,
            InstanceEvent::PublicLinkCreated {
                user: ctx.user_id().to_string(),
            },
        );
        Ok(url)
    }

    /// `GET shares/{id}/urls`: anyone in the share may list them.
    pub async fn urls(&self, ctx: &AuthContext, share: &ShareId) -> Result<Vec<ShareUrl>> {
        ctx.require(Scope::Full)?;
        let in_share = self.in_share(ctx, share).await?;
        self.links.share_urls(&in_share.share.id).await
    }

    /// `PUT shares/{id}/urls/{id}`: replace a link's role, password and
    /// expiry. Its token stays.
    pub async fn update_url(
        &self,
        ctx: &AuthContext,
        share: &ShareId,
        url: &ShareUrlId,
        request: ShareUrlRequest,
    ) -> Result<()> {
        ctx.require(Scope::Full)?;
        let settings = url_settings(request, &self.moduli, self.clock.now())?;
        let in_share = self.manager(ctx, share).await?;
        self.links
            .update_share_url(&in_share.share.id, url, &settings)
            .await
    }

    /// `DELETE shares/{id}/urls/{id}`
    pub async fn delete_url(
        &self,
        ctx: &AuthContext,
        share: &ShareId,
        url: &ShareUrlId,
    ) -> Result<()> {
        ctx.require(Scope::Full)?;
        let in_share = self.manager(ctx, share).await?;
        self.links
            .delete_share_url(&in_share.share.id, url, self.clock.now())
            .await
    }

    /// `GET v2/shared-bookmarks`. Bookmarks whose shared node is gone or
    /// trashed are left out.
    pub async fn bookmarks(&self, ctx: &AuthContext) -> Result<Vec<BookmarkItem>> {
        ctx.require(Scope::Full)?;
        let mut items = Vec::new();
        for (bookmark, url) in self.links.bookmarks(ctx.user_id()).await? {
            if let Some(item) = self.bookmark_item(bookmark, url).await? {
                items.push(item);
            }
        }
        Ok(items)
    }

    async fn bookmark_item(
        &self,
        bookmark: Bookmark,
        url: ShareUrl,
    ) -> Result<Option<BookmarkItem>> {
        let Some(share) = self.drive.share(&url.share_id).await? else {
            return Ok(None);
        };
        let Some(packets) = self.sharing.key_packets(&share.id).await? else {
            return Ok(None);
        };
        let Some(mut link) = self
            .drive
            .links(&share.volume_id, std::slice::from_ref(&share.root_link_id))
            .await?
            .pop()
            .filter(|l| l.state == LinkState::Active)
        else {
            return Ok(None);
        };
        let name_packet = pgp::key_packet(&packets.name)?;
        let name = pgp::Message::from_armored(&link.name).ok();
        open_to_share_key(&mut link, &packets);
        if let Some(name) = name {
            link.name = name.armored_with(&[&name_packet]);
        }
        link.parent_id = None;
        Ok(Some(BookmarkItem {
            share_passphrase: visitor_passphrase(&share, &url)?,
            share_key: share.armored_key,
            bookmark,
            url,
            link,
        }))
    }

    /// `POST v2/urls/{token}/bookmark`: save a public link, with its
    /// password sealed to one of the caller's keys.
    pub async fn create_bookmark(
        &self,
        ctx: &AuthContext,
        token: &str,
        request: BookmarkRequest,
    ) -> Result<()> {
        ctx.require(Scope::Full)?;
        armored("EncryptedUrlPassword", &request.encrypted_url_password)?;
        let now = self.clock.now();
        let url = self
            .links
            .share_url_by_token(token)
            .await?
            .filter(|u| !u.is_expired(now))
            .ok_or(Error::NotFound("public link"))?;
        let (address, key) = address_key(
            self.accounts.as_ref(),
            ctx.user_id(),
            &request.address_id,
            Some(&request.address_key_id),
        )
        .await?;
        self.links
            .put_bookmark(&Bookmark {
                user_id: ctx.user_id().clone(),
                url_id: url.id,
                encrypted_url_password: request.encrypted_url_password,
                address_id: address.id,
                address_key_id: key,
                created_at: now,
            })
            .await
    }

    /// `DELETE v2/urls/{token}/bookmark`
    pub async fn delete_bookmark(&self, ctx: &AuthContext, token: &str) -> Result<()> {
        ctx.require(Scope::Full)?;
        let url = self
            .links
            .share_url_by_token(token)
            .await?
            .ok_or(Error::NotFound("bookmark"))?;
        self.links.delete_bookmark(ctx.user_id(), &url.id).await
    }

    async fn in_share(&self, ctx: &AuthContext, id: &ShareId) -> Result<InShare> {
        let share = self
            .drive
            .share(id)
            .await?
            .filter(|s| s.kind == ShareType::Standard)
            .ok_or(Error::NotFound("share"))?;
        let access = VolumeAccess::resolve(
            self.drive.as_ref(),
            self.sharing.as_ref(),
            ctx,
            &share.volume_id,
        )
        .await
        .map_err(|_| Error::NotFound("share"))?;
        let (role, member) = if access.is_owner() {
            (Role::Admin, None)
        } else {
            let member = access
                .membership(id)
                .ok_or(Error::NotFound("share"))?
                .clone();
            (member.role, Some(member))
        };
        Ok(InShare {
            share,
            volume: access.volume,
            role,
            member,
        })
    }

    /// The share, if the caller may invite people to it and manage its
    /// public link: an admin, or an editor when the share lets editors
    /// share. Grants stay capped at the caller's own role.
    async fn manager(&self, ctx: &AuthContext, id: &ShareId) -> Result<InShare> {
        let in_share = self.in_share(ctx, id).await?;
        let allowed = match in_share.role {
            Role::Admin => true,
            Role::Editor => self.sharing.editors_can_share(id).await?,
            Role::Viewer => false,
        };
        if !allowed {
            return Err(Error::PermissionDenied(
                "only an admin of the share, or an editor it lets share, can do this".into(),
            ));
        }
        Ok(in_share)
    }

    async fn admin(&self, ctx: &AuthContext, id: &ShareId) -> Result<InShare> {
        let in_share = self.in_share(ctx, id).await?;
        if in_share.role != Role::Admin {
            return Err(Error::PermissionDenied(
                "only an admin of the share can do this".into(),
            ));
        }
        Ok(in_share)
    }

    /// The pending invitation `id`, if it is addressed to the caller.
    async fn own_invitation(&self, ctx: &AuthContext, id: &InvitationId) -> Result<Invitation> {
        self.sharing
            .invitation(id)
            .await?
            .filter(|i| &i.invitee_user_id == ctx.user_id())
            .ok_or(Error::NotFound("invitation"))
    }

    /// `email` if it is one of the caller's enabled addresses.
    async fn own_email(&self, ctx: &AuthContext, email: &str) -> Result<String> {
        let email = email.to_lowercase();
        self.accounts
            .addresses(ctx.user_id())
            .await?
            .into_iter()
            .find(|a| a.email == email && a.enabled)
            .map(|a| a.email)
            .ok_or_else(|| {
                Error::PermissionDenied("the inviter must be one of your addresses".into())
            })
    }
}

/// A base64 signature from a client: not checked cryptographically, only
/// for shape.
fn signature(field: &str, value: &str) -> Result<()> {
    if value.is_empty() || value.len() > 16 * 1024 {
        return Err(Error::invalid(format!("{field} is empty or too long")));
    }
    // Clients send binary signatures base64-encoded; some send armor.
    if value.starts_with("-----BEGIN PGP") {
        return armored(field, value);
    }
    BASE64
        .decode(value)
        .map(drop)
        .map_err(|_| Error::invalid(format!("{field} is not valid base64")))
}

/// Check a public link's settings. Roles are viewer or editor; the SRP
/// verifier must be over a modulus this server knows; an expiry lies ahead.
fn url_settings(
    request: ShareUrlRequest,
    moduli: &Moduli,
    now: UnixTime,
) -> Result<ShareUrlSettings> {
    let role = match Role::from_permissions(request.permissions) {
        Some(role @ (Role::Viewer | Role::Editor)) => role,
        _ => return Err(Error::invalid("Permissions must be 4 or 6")),
    };
    if request.flags != FLAG_GENERATED_PASSWORD
        && request.flags != FLAG_GENERATED_PASSWORD | FLAG_CUSTOM_PASSWORD
    {
        return Err(Error::invalid(
            "Flags must be 2 or 3; legacy links are not supported",
        ));
    }
    let salt = BASE64
        .decode(request.share_password_salt.trim())
        .map_err(|_| Error::invalid("SharePasswordSalt must be base64"))?;
    if salt.len() != 16 {
        return Err(Error::invalid("SharePasswordSalt must be 16 bytes"));
    }
    pgp::password_key_packet(&request.share_passphrase_key_packet)?;
    armored("Password", &request.password)?;
    if moduli.get(&request.srp_modulus_id).is_none() {
        return Err(Error::invalid("SRPModulusID names an unknown modulus"));
    }
    if request.srp_salt.is_empty() || request.srp_salt.len() > 64 {
        return Err(Error::invalid("UrlPasswordSalt is empty or too long"));
    }
    if request.srp_verifier.len() != psh_srp::BYTE_LENGTH {
        return Err(Error::invalid("SRPVerifier has the wrong length"));
    }
    if request.max_accesses < 0 {
        return Err(Error::invalid("MaxAccesses cannot be negative"));
    }
    let expires_at = request.expiration_time.map(UnixTime);
    if expires_at.is_some_and(|at| at <= now) {
        return Err(Error::invalid("ExpirationTime must lie ahead"));
    }
    Ok(ShareUrlSettings {
        role,
        flags: request.flags,
        share_password_salt: request.share_password_salt.trim().to_owned(),
        share_passphrase_key_packet: request.share_passphrase_key_packet.trim().to_owned(),
        password: request.password,
        srp_salt: request.srp_salt,
        srp_verifier: request.srp_verifier,
        srp_modulus_id: request.srp_modulus_id,
        expires_at,
        max_accesses: request.max_accesses,
    })
}

fn writable_volume_state(volume: &Volume) -> Result<()> {
    if volume.state != VolumeState::Active {
        return Err(Error::IncompatibleState("the volume is locked".into()));
    }
    Ok(())
}
