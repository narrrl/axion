//! Who may read a volume's links: its owner, and members of standard
//! shares on it, below the shared nodes.
//!
//! A member reaches the shared node and everything under it, and nothing
//! else of the volume. Links out of reach are reported as missing, as for
//! any other user's volume.
//!
//! Shared nodes also read differently: their node passphrase and name carry
//! one more key packet, for the share key, so that a member who holds only
//! the share key can open them; and for a member the shared node has no
//! parent, since the member cannot read it.

use std::collections::HashMap;

use crate::ids::{LinkId, SessionUid, ShareId, VolumeId};
use crate::model::drive::{AlbumEntry, Event, Link, Share, Volume, VolumeState};
use crate::model::sharing::{Member, OwnShare, Role, ShareKeyPackets};
use crate::pgp;
use crate::ports::{DriveStore, SharingStore};
use crate::services::auth::AuthContext;
use crate::{Error, Result};

/// How the caller reaches a volume.
#[derive(Debug, Clone)]
pub(crate) struct VolumeAccess {
    pub volume: Volume,
    /// The caller's memberships of shares on the volume; empty for the
    /// owner.
    memberships: Vec<Member>,
    /// For a public link's visitor, the shared node; they read below it.
    visitor_root: Option<LinkId>,
    /// Whether that visitor's link lets them change what is below it.
    visitor_writes: bool,
    /// That visitor's session, recorded on what they make.
    visitor_session: Option<SessionUid>,
}

impl VolumeAccess {
    /// The volume as the caller reaches it. `NotFound` if they neither own
    /// it nor belong to a share on it.
    pub async fn resolve(
        drive: &dyn DriveStore,
        sharing: &dyn SharingStore,
        ctx: &AuthContext,
        id: &VolumeId,
    ) -> Result<Self> {
        let volume = drive.volume(id).await?.ok_or(Error::NotFound("volume"))?;
        if &volume.user_id == ctx.user_id() {
            return Ok(Self {
                volume,
                memberships: Vec::new(),
                visitor_root: None,
                visitor_writes: false,
                visitor_session: None,
            });
        }
        let memberships = sharing.memberships(ctx.user_id(), id).await?;
        if memberships.is_empty() {
            return Err(Error::NotFound("volume"));
        }
        Ok(Self {
            volume,
            memberships,
            visitor_root: None,
            visitor_writes: false,
            visitor_session: None,
        })
    }

    /// The volume as a public link's visitor reaches it: `root` and below,
    /// to change only if the link's `role` writes.
    pub fn visitor(volume: Volume, root: LinkId, role: Role, session: SessionUid) -> Self {
        Self {
            volume,
            memberships: Vec::new(),
            visitor_root: Some(root),
            visitor_writes: role.can_write(),
            visitor_session: Some(session),
        }
    }

    /// The visitor session making a change, recorded on what it makes.
    pub fn visitor_session(&self) -> Option<&SessionUid> {
        self.visitor_session.as_ref()
    }

    pub fn is_owner(&self) -> bool {
        self.memberships.is_empty() && self.visitor_root.is_none()
    }

    /// The caller's membership of `share`, if they are a member.
    pub fn membership(&self, share: &ShareId) -> Option<&Member> {
        self.memberships.iter().find(|m| &m.share_id == share)
    }

    /// The memberships that reach `link`, nearest shared node first. Empty
    /// for the owner and for a visitor; `NotFound` for a member or visitor
    /// out of reach.
    pub async fn reach(&self, sharing: &dyn SharingStore, link: &LinkId) -> Result<Vec<&Member>> {
        self.reach_detail(sharing, link).await.map(|r| r.members)
    }

    /// How the caller reaches `link`: below a node shared with them, or,
    /// for a photo, through a shared album that holds it.
    async fn reach_detail(&self, sharing: &dyn SharingStore, link: &LinkId) -> Result<Reach<'_>> {
        if self.is_owner() {
            return Ok(Reach::default());
        }
        let ancestors = sharing.ancestors(&self.volume.id, link).await?;
        if let Some(members) = self.reaching(&ancestors) {
            return Ok(Reach {
                members,
                album: None,
            });
        }
        if ancestors.is_empty() {
            return Err(Error::NotFound("link"));
        }
        for (album, entry) in sharing.album_inclusions(&self.volume.id, link).await? {
            let ancestors = sharing.ancestors(&self.volume.id, &album).await?;
            if let Some(members) = self.reaching(&ancestors) {
                return Ok(Reach {
                    members,
                    album: Some((album, entry)),
                });
            }
        }
        Err(Error::NotFound("link"))
    }

    /// The memberships whose shared node is among `ancestors`, or `None`
    /// when nothing the caller holds is. Always some, possibly empty, for a
    /// visitor whose root is among them.
    fn reaching(&self, ancestors: &[LinkId]) -> Option<Vec<&Member>> {
        if let Some(root) = &self.visitor_root {
            return ancestors.contains(root).then(Vec::new);
        }
        let reaching: Vec<&Member> = ancestors
            .iter()
            .filter_map(|id| self.memberships.iter().find(|m| &m.root_link_id == id))
            .collect();
        (!reaching.is_empty()).then_some(reaching)
    }

    /// Fail with `NotFound` unless the caller may read `link`.
    pub async fn check(&self, sharing: &dyn SharingStore, link: &LinkId) -> Result<()> {
        self.reach(sharing, link).await.map(drop)
    }

    /// The volume as the caller reaches it, if it accepts changes.
    pub async fn resolve_writable(
        drive: &dyn DriveStore,
        sharing: &dyn SharingStore,
        ctx: &AuthContext,
        id: &VolumeId,
    ) -> Result<Self> {
        let access = Self::resolve(drive, sharing, ctx, id).await?;
        if access.volume.state != VolumeState::Active {
            return Err(Error::IncompatibleState("the volume is locked".into()));
        }
        Ok(access)
    }

    /// Fail unless the caller may change `link` or add below it: the owner
    /// may, and a member may if a share reaching the link gives them a role
    /// that writes. `NotFound` out of reach, `PermissionDenied` for viewers
    /// and visitors.
    ///
    /// A photo reached only through a shared album is read-only: the album
    /// lends it, but it lives in the owner's timeline.
    pub async fn check_write(&self, sharing: &dyn SharingStore, link: &LinkId) -> Result<()> {
        let reach = self.reach_detail(sharing, link).await?;
        if self.is_owner()
            || (self.visitor_writes && reach.album.is_none())
            || (reach.album.is_none() && reach.members.iter().any(|m| m.role.can_write()))
        {
            Ok(())
        } else {
            Err(Error::PermissionDenied(
                "viewers of a share cannot change it".into(),
            ))
        }
    }

    /// As [`Self::check_write`], and a member may not rename, move or trash
    /// a shared node they were given: only its owner can.
    pub async fn check_change(&self, sharing: &dyn SharingStore, link: &LinkId) -> Result<()> {
        self.check_write(sharing, link).await?;
        if self.memberships.iter().any(|m| &m.root_link_id == link)
            || self.visitor_root.as_ref() == Some(link)
        {
            return Err(Error::PermissionDenied(
                "only the owner can rename, move or trash a shared node".into(),
            ));
        }
        Ok(())
    }

    /// The events of `events` a member should see, in order: changes to
    /// links they reach now, and changes to links since deleted that were
    /// below a node they reach. A shared node they were given has no parent
    /// for them.
    ///
    /// Reach is judged on the tree as it is now, so a link moved out of
    /// the member's reach is not reported to them.
    pub async fn visible_events(
        &self,
        sharing: &dyn SharingStore,
        events: Vec<Event>,
    ) -> Result<Vec<Event>> {
        if self.is_owner() {
            return Ok(events);
        }
        let mut visible = Vec::with_capacity(events.len());
        let mut gone = HashMap::new();
        for mut event in events {
            let reached = if self.reaches(sharing, &event.link_id).await? {
                true
            } else {
                let deleted = match gone.get(&event.link_id) {
                    Some(&deleted) => deleted,
                    None => {
                        let deleted = sharing
                            .ancestors(&self.volume.id, &event.link_id)
                            .await?
                            .is_empty();
                        gone.insert(event.link_id.clone(), deleted);
                        deleted
                    }
                };
                match (&event.parent_id, deleted) {
                    (Some(parent), true) => self.reaches(sharing, parent).await?,
                    _ => false,
                }
            };
            if !reached {
                continue;
            }
            if self
                .memberships
                .iter()
                .any(|m| m.root_link_id == event.link_id)
            {
                event.parent_id = None;
            }
            visible.push(event);
        }
        Ok(visible)
    }

    async fn reaches(&self, sharing: &dyn SharingStore, link: &LinkId) -> Result<bool> {
        match self.check(sharing, link).await {
            Ok(()) => Ok(true),
            Err(Error::NotFound(_)) => Ok(false),
            Err(error) => Err(error),
        }
    }

    /// The links of `links` the caller may read, in order, shaped for them,
    /// with the standard share on each shared node and the membership
    /// behind each shared node a member reaches.
    pub async fn present(
        &self,
        sharing: &dyn SharingStore,
        links: Vec<Link>,
    ) -> Result<PresentedLinks> {
        let mut visible = Vec::with_capacity(links.len());
        for mut link in links {
            if self.is_owner() {
                visible.push(link);
                continue;
            }
            let Ok(reach) = self.reach_detail(sharing, &link.id).await else {
                continue;
            };
            if let Some((album, entry)) = reach.album {
                through_album(&mut link, album, entry);
            }
            visible.push(link);
        }
        let ids: Vec<LinkId> = visible.iter().map(|l| l.id.clone()).collect();
        let mut shares = HashMap::new();
        for share in sharing.shares_on(&self.volume.id, &ids).await? {
            if let Some(packets) = sharing.key_packets(&share.share_id).await? {
                shares.insert(share.root_link_id.clone(), (share, packets));
            }
        }
        let mut memberships = HashMap::new();
        for link in &mut visible {
            if let Some((_, packets)) = shares.get(&link.id) {
                open_to_share_key(link, packets);
            }
            if self.visitor_root.as_ref() == Some(&link.id) {
                link.parent_id = None;
            }
            if let Some(member) = self.memberships.iter().find(|m| m.root_link_id == link.id) {
                link.parent_id = None;
                memberships.insert(link.id.clone(), member.clone());
            }
        }
        Ok(PresentedLinks {
            links: visible,
            shares: shares
                .into_iter()
                .map(|(link, (share, _))| (link, share))
                .collect(),
            memberships,
        })
    }
}

/// How a caller reaches a link they do not own.
#[derive(Debug, Default)]
struct Reach<'a> {
    /// The memberships that reach it, nearest shared node first.
    members: Vec<&'a Member>,
    /// For a photo reached through a shared album: the album, and the
    /// photo's entry in it.
    album: Option<(LinkId, AlbumEntry)>,
}

/// A photo as a member of a shared album reads it: a child of the album,
/// named and opened with the album's key.
fn through_album(link: &mut Link, album: LinkId, entry: AlbumEntry) {
    link.parent_id = Some(album);
    link.name = entry.name;
    link.name_hash = Some(entry.name_hash);
    link.name_signature_email = Some(entry.name_signature_email);
    link.node_passphrase = entry.node_passphrase;
    if let Some(signature) = entry.node_passphrase_signature {
        link.node_passphrase_signature = signature;
        link.signature_email = entry.signature_email;
    }
    if let Some(photo) = link.file.as_mut().and_then(|f| f.photo.as_mut()) {
        photo.content_hash = entry.content_hash;
    }
}

/// Links as one caller sees them.
#[derive(Debug, Clone, Default)]
pub struct PresentedLinks {
    pub links: Vec<Link>,
    /// The standard share on each shared node among the links.
    pub shares: HashMap<LinkId, OwnShare>,
    /// The caller's membership behind each shared node they reach as a
    /// member.
    pub memberships: HashMap<LinkId, Member>,
}

/// Add the share key's packets to a shared node's passphrase and name. The
/// original packets stay first: clients that rewrap a message read only its
/// first key packet. A message that does not parse is left as it is.
pub(crate) fn open_to_share_key(link: &mut Link, packets: &ShareKeyPackets) {
    if let Some(passphrase) = with_packet(&link.node_passphrase, &packets.passphrase) {
        link.node_passphrase = passphrase;
    }
    if let Some(name) = with_packet(&link.name, &packets.name) {
        link.name = name;
    }
}

fn with_packet(armored: &str, packet: &str) -> Option<String> {
    let packet = pgp::key_packet(packet).ok()?;
    match pgp::with_key_packets(armored, &[&packet]) {
        Ok(message) => Some(message),
        Err(error) => {
            tracing::warn!(%error, "a shared node's message could not be extended");
            None
        }
    }
}

/// `share` as `member` reads it: locked to the member's address, its
/// passphrase readable with the member's key packet. The first key packet
/// (the one for the shared node's key) stays first, so an admin member can
/// still recover the session key from it.
pub(crate) fn share_for_member(
    share: &Share,
    member: &Member,
    address_key: crate::ids::AddressKeyId,
) -> Result<Share> {
    let message = pgp::Message::from_armored(&share.passphrase)
        .map_err(|_| Error::internal(format!("share {} has a malformed passphrase", share.id)))?;
    let key_packet = pgp::key_packet(&member.key_packet)
        .map_err(|_| Error::internal(format!("member {} has a malformed key packet", member.id)))?;
    let mut packets: Vec<&[u8]> = message
        .key_packets
        .first()
        .map(Vec::as_slice)
        .into_iter()
        .collect();
    packets.push(&key_packet);
    Ok(Share {
        address_id: member.address_id.clone(),
        address_key_id: address_key,
        passphrase: message.armored_with(&packets),
        ..share.clone()
    })
}
