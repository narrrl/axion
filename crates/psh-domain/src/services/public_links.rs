//! Visiting a public link: the SRP handshake on the link's password, the
//! visitor session it yields, and reading the shared node and what is
//! below it through `drive/unauth/`.
//!
//! Owners manage links through [`super::sharing::SharingService`].

use std::sync::Arc;
use std::time::Duration;

use psh_srp::{AUTH_VERSION, Challenge, Moduli, Modulus};
use zeroize::Zeroizing;

use crate::ids::{BlockId, HandshakeId, LinkId, RevisionId, SessionUid, VolumeId};
use crate::model::drive::{LinkState, Share};
use crate::model::public_links::{PublicHandshake, PublicSession, ShareUrl};
use crate::model::sharing::Role;
use crate::pgp;
use crate::ports::{DriveStore, PublicLinkStore};
use crate::secret::{TokenHash, new_token};
use crate::services::access::VolumeAccess;
use crate::services::drive::{ChildrenPage, DriveService, LinkListing};
use crate::services::files::{BlockPage, FileService, RevisionView, StorageGrant};
use crate::time::Clock;
use crate::{Error, Result};

#[derive(Debug, Clone)]
pub struct PublicLinkConfig {
    /// How long a visitor session lasts; visitors then run the handshake
    /// again.
    pub session_ttl: Duration,
    /// How long `urls/{token}/info` waits for `urls/{token}/auth`.
    pub handshake_ttl: Duration,
}

impl Default for PublicLinkConfig {
    fn default() -> Self {
        Self {
            session_ttl: Duration::from_secs(60 * 60),
            handshake_ttl: Duration::from_secs(5 * 60),
        }
    }
}

#[derive(Debug, Clone)]
pub struct PublicLinkService {
    drive_store: Arc<dyn DriveStore>,
    links: Arc<dyn PublicLinkStore>,
    drive: DriveService,
    files: FileService,
    clock: Arc<dyn Clock>,
    moduli: Moduli,
    config: PublicLinkConfig,
}

/// `GET urls/{token}/info`: the first half of the handshake.
#[derive(Debug)]
pub struct LinkInfo {
    pub version: u8,
    pub modulus: String,
    pub server_ephemeral: Vec<u8>,
    pub srp_salt: Vec<u8>,
    pub handshake: HandshakeId,
    pub flags: i64,
}

/// The visitor's half of the handshake.
#[derive(Debug)]
pub struct VisitorAttempt {
    pub client_ephemeral: Vec<u8>,
    pub client_proof: Vec<u8>,
    pub handshake: HandshakeId,
}

/// `POST urls/{token}/auth`: the session and the share as the visitor
/// opens it.
#[derive(Debug)]
pub struct VisitorAuth {
    pub server_proof: Vec<u8>,
    pub uid: SessionUid,
    pub access_token: Zeroizing<String>,
    pub expires_in: Duration,
    pub volume_id: VolumeId,
    pub root_link_id: LinkId,
    pub share_password_salt: String,
    pub share_key: String,
    /// The share passphrase, readable with the link password alone.
    pub share_passphrase: String,
    pub role: Role,
}

/// An authenticated visitor request.
#[derive(Debug, Clone)]
pub struct VisitorContext {
    pub session: PublicSession,
    pub url: ShareUrl,
}

impl PublicLinkService {
    pub fn new(
        drive_store: Arc<dyn DriveStore>,
        links: Arc<dyn PublicLinkStore>,
        drive: DriveService,
        files: FileService,
        clock: Arc<dyn Clock>,
        config: PublicLinkConfig,
    ) -> Self {
        Self {
            drive_store,
            links,
            drive,
            files,
            clock,
            moduli: Moduli::default(),
            config,
        }
    }

    /// Accept link passwords over these moduli instead of Proton's only.
    pub fn with_moduli(mut self, moduli: Moduli) -> Self {
        self.moduli = moduli;
        self
    }

    fn modulus(&self, url: &ShareUrl) -> Result<&Modulus> {
        self.moduli
            .get(&url.settings.srp_modulus_id)
            .ok_or_else(|| {
                Error::internal(format!(
                    "a link password is over modulus {}, which is not configured",
                    url.settings.srp_modulus_id
                ))
            })
    }

    /// `GET urls/{token}/info`. `NotFound` for a token that names no live
    /// link.
    pub async fn info(&self, token: &str) -> Result<LinkInfo> {
        let url = self.live_url(token).await?;
        let challenge = self
            .modulus(&url)?
            .group()
            .challenge(&url.settings.srp_verifier)
            .map_err(Error::internal)?;
        let handshake = PublicHandshake {
            id: HandshakeId::generate(),
            url_id: url.id.clone(),
            secret: challenge.secret().to_vec(),
            server_ephemeral: challenge.server_ephemeral.clone(),
            expires_at: self.clock.now().plus(self.config.handshake_ttl),
        };
        self.links.put_public_handshake(&handshake).await?;
        Ok(LinkInfo {
            version: AUTH_VERSION,
            modulus: self.modulus(&url)?.signed().to_owned(),
            server_ephemeral: challenge.server_ephemeral,
            srp_salt: url.settings.srp_salt,
            handshake: handshake.id,
            flags: url.settings.flags,
        })
    }

    /// `POST urls/{token}/auth`: check the proof and open a visitor
    /// session. A wrong password is `InvalidCredentials`.
    pub async fn auth(&self, token: &str, attempt: VisitorAttempt) -> Result<VisitorAuth> {
        let now = self.clock.now();
        let handshake = self
            .links
            .take_public_handshake(&attempt.handshake)
            .await?
            .filter(|h| h.expires_at > now)
            .ok_or(Error::InvalidCredentials)?;
        let url = self.live_url(token).await?;
        if handshake.url_id != url.id {
            return Err(Error::InvalidCredentials);
        }
        let challenge = Challenge::from_parts(handshake.secret, handshake.server_ephemeral)
            .map_err(Error::internal)?;
        let server_proof = self
            .modulus(&url)?
            .group()
            .verify(
                &url.settings.srp_verifier,
                &challenge,
                &attempt.client_ephemeral,
                &attempt.client_proof,
            )
            .map_err(|_| Error::InvalidCredentials)?;

        let share = self.share(&url).await?;
        let share_passphrase = visitor_passphrase(&share, &url)?;
        let access = new_token();
        let session = PublicSession {
            uid: SessionUid::generate(),
            url_id: url.id.clone(),
            access_hash: TokenHash::of(&access),
            expires_at: now.plus(self.config.session_ttl),
            created_at: now,
        };
        self.links.insert_public_session(&session).await?;
        tracing::info!(uid = %session.uid, url = %url.id, "public link opened");
        Ok(VisitorAuth {
            server_proof,
            uid: session.uid,
            access_token: access,
            expires_in: self.config.session_ttl,
            volume_id: url.volume_id,
            root_link_id: url.root_link_id,
            share_password_salt: url.settings.share_password_salt,
            share_key: share.armored_key,
            share_passphrase,
            role: url.settings.role,
        })
    }

    /// Check a visitor's `x-pm-uid` and bearer token. The session ends with
    /// its link, and when the link expires.
    pub async fn authenticate_request(&self, uid: &str, token: &str) -> Result<VisitorContext> {
        let now = self.clock.now();
        let session = self
            .links
            .public_session(&SessionUid::new(uid))
            .await?
            .filter(|s| s.expires_at > now && s.access_hash.matches(token))
            .ok_or(Error::Unauthorized)?;
        let url = self
            .links
            .share_url(&session.url_id)
            .await?
            .filter(|u| !u.is_expired(now))
            .ok_or(Error::Unauthorized)?;
        Ok(VisitorContext { session, url })
    }

    /// `POST unauth/v2/volumes/{id}/links`
    pub async fn links(
        &self,
        visitor: &VisitorContext,
        volume: &VolumeId,
        ids: &[LinkId],
    ) -> Result<LinkListing> {
        crate::services::drive::batch_size(ids.len())?;
        let access = self.access(visitor, volume).await?;
        self.drive.links_in(&access, ids).await
    }

    /// `GET unauth/v2/volumes/{id}/folders/{id}/children`
    pub async fn children(
        &self,
        visitor: &VisitorContext,
        volume: &VolumeId,
        folder: &LinkId,
        anchor: Option<&LinkId>,
    ) -> Result<ChildrenPage> {
        let access = self.access(visitor, volume).await?;
        self.drive.children_in(&access, folder, anchor).await
    }

    /// `GET unauth/v2/volumes/{id}/files/{id}/revisions/{id}`
    pub async fn revision(
        &self,
        visitor: &VisitorContext,
        volume: &VolumeId,
        link: &LinkId,
        revision: &RevisionId,
        page: BlockPage,
    ) -> Result<RevisionView> {
        let access = self.access(visitor, volume).await?;
        self.files.revision_in(&access, link, revision, page).await
    }

    /// `POST unauth/volumes/{id}/thumbnails`
    pub async fn thumbnails(
        &self,
        visitor: &VisitorContext,
        volume: &VolumeId,
        ids: &[BlockId],
    ) -> Result<(Vec<(BlockId, StorageGrant)>, Vec<BlockId>)> {
        let access = self.access(visitor, volume).await?;
        self.files.thumbnails_in(&access, ids).await
    }

    /// Remove expired visitor sessions and handshakes.
    pub async fn purge_expired(&self) -> Result<u64> {
        self.links.purge_public(self.clock.now()).await
    }

    async fn access(&self, visitor: &VisitorContext, volume: &VolumeId) -> Result<VolumeAccess> {
        if volume != &visitor.url.volume_id {
            return Err(Error::NotFound("volume"));
        }
        let volume = self
            .drive_store
            .volume(volume)
            .await?
            .ok_or(Error::NotFound("volume"))?;
        // A trashed shared node closes the link.
        self.drive_store
            .links(&volume.id, std::slice::from_ref(&visitor.url.root_link_id))
            .await?
            .pop()
            .filter(|root| root.state == LinkState::Active)
            .ok_or(Error::NotFound("public link"))?;
        Ok(VolumeAccess::visitor(
            volume,
            visitor.url.root_link_id.clone(),
        ))
    }

    async fn live_url(&self, token: &str) -> Result<ShareUrl> {
        let now = self.clock.now();
        self.links
            .share_url_by_token(token)
            .await?
            .filter(|u| !u.is_expired(now) && !u.is_exhausted())
            .ok_or(Error::NotFound("public link"))
    }

    async fn share(&self, url: &ShareUrl) -> Result<Share> {
        self.drive_store
            .share(&url.share_id)
            .await?
            .ok_or(Error::NotFound("public link"))
    }
}

/// The share passphrase as a link's password opens it: the link's SKESK in
/// place of the share's own key packets.
pub(crate) fn visitor_passphrase(share: &Share, url: &ShareUrl) -> Result<String> {
    let message = pgp::Message::from_armored(&share.passphrase)
        .map_err(|_| Error::internal(format!("share {} has a malformed passphrase", share.id)))?;
    let packet =
        pgp::password_key_packet(&url.settings.share_passphrase_key_packet).map_err(|_| {
            Error::internal(format!("public link {} has a malformed key packet", url.id))
        })?;
    Ok(message.armored_with(&[&packet]))
}
