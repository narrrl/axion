//! Files: drafts, revisions, block uploads and downloads.
//!
//! An upload is a conversation of several requests:
//!
//! 1. `create_file` (or `create_revision`) opens a draft revision.
//! 2. `verification` hands out the code clients fold into each block's
//!    verifier token.
//! 3. `prepare_blocks` records each encrypted block's size, hash and token
//!    and returns a storage grant per block.
//! 4. The client sends each payload to the storage endpoint with its grant;
//!    `upload` checks the payload against what was prepared.
//! 5. `seal` makes the revision active once every payload is stored.
//!
//! Downloads list the blocks with fresh grants (`revision`) and fetch each
//! payload from the storage endpoint (`download`).
//!
//! The server cannot decrypt anything here. What it checks is integrity:
//! payloads match the declared size and SHA-256, and each content block's
//! first bytes match its verifier token, which proves the client encrypted
//! it with the file's content key session.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use bytes::Bytes;
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

use crate::events::{Events, InstanceEvent};
use crate::ids::{AddressId, BlockId, LinkId, RevisionId, VolumeId};
use crate::model::Scope;
use crate::model::drive::{
    Block, Copy, LinkType, NewBlock, NewFile, NewRevision, NewThumbnail, PhotoAttributes, Revision,
    RevisionState, Seal, SealedContent, Volume,
};
use crate::ports::{AccountStore, BlobStore, DriveStore, FileStore, SharingStore};
use crate::services::access::VolumeAccess;
use crate::services::auth::AuthContext;
use crate::services::drive::{armored, batch_size, content_hash, email, name_hash};
use crate::services::photos::checked_attributes;
use crate::storage_token::{StorageOp, StorageTokens, TokenRejection};
use crate::time::Clock;
use crate::{Error, Result};

/// How long a storage grant stays valid. Clients fetch fresh grants when
/// one expires.
pub const STORAGE_GRANT_TTL: Duration = Duration::from_secs(60 * 60);
/// Largest encrypted block accepted: 4 MiB of content plus OpenPGP overhead.
pub const MAX_BLOCK_SIZE: i64 = 4 * 1024 * 1024 + 512 * 1024;
/// Largest encrypted thumbnail accepted.
pub const MAX_THUMBNAIL_SIZE: i64 = 2 * 1024 * 1024;
/// Most blocks listed per revision page.
pub const MAX_BLOCK_PAGE_SIZE: usize = 150;
/// Most thumbnails resolved per request (SDK `MAX_THUMBNAIL_IDS_PER_REQUEST`).
pub const MAX_THUMBNAILS_PER_REQUEST: usize = 30;
/// Revisions one request for their thumbnails may name, as many as clients send.
pub const MAX_REVISIONS_PER_REQUEST: usize = 150;
/// The verification code is the last bytes of the content key packet. The
/// small-upload path of the SDK derives it the same way on its own, so both
/// paths agree.
const VERIFICATION_CODE_LEN: usize = 32;
const MAX_MEDIA_TYPE_LEN: usize = 255;
/// Most payload bytes in one small upload (SDK `SMALL_UPLOAD_SIZE_LIMIT`).
pub const MAX_SMALL_UPLOAD: usize = 128 * 1024;
/// Orphaned payloads deleted per sweep step.
const SWEEP_BATCH: usize = 100;

#[derive(Debug, Clone)]
pub struct FileService {
    accounts: Arc<dyn AccountStore>,
    drive: Arc<dyn DriveStore>,
    sharing: Arc<dyn SharingStore>,
    files: Arc<dyn FileStore>,
    blobs: Arc<dyn BlobStore>,
    tokens: StorageTokens,
    clock: Arc<dyn Clock>,
    events: Events,
}

/// Permission to transfer one payload: send `token` as `pm-storage-token`
/// to the storage URL of `block`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StorageGrant {
    pub block: BlockId,
    pub token: String,
}

/// A content block in a `POST blocks` request.
#[derive(Debug, Clone)]
pub struct BlockRequest {
    pub index: u32,
    pub size: i64,
    /// Base64 SHA-256 of the payload.
    pub hash: String,
    pub enc_signature: String,
    /// Base64 verifier token.
    pub verifier_token: String,
}

/// A thumbnail in a `POST blocks` request.
#[derive(Debug, Clone)]
pub struct ThumbnailRequest {
    pub kind: u8,
    pub size: i64,
    pub hash: String,
}

/// `POST blocks`.
#[derive(Debug, Clone)]
pub struct UploadRequest {
    /// `None` for a public link's visitor.
    pub address_id: Option<AddressId>,
    pub volume_id: VolumeId,
    pub link_id: LinkId,
    pub revision_id: RevisionId,
    pub blocks: Vec<BlockRequest>,
    pub thumbnails: Vec<ThumbnailRequest>,
}

/// Grants for the payloads of an [`UploadRequest`], in request order.
#[derive(Debug, Clone)]
pub struct UploadTargets {
    pub blocks: Vec<(u32, StorageGrant)>,
    pub thumbnails: Vec<(u8, StorageGrant)>,
}

/// A page of a revision's blocks.
#[derive(Debug, Clone)]
pub struct RevisionView {
    pub revision: Revision,
    /// Each block with a download grant, unless grants were not asked for.
    pub blocks: Vec<(Block, Option<StorageGrant>)>,
}

/// A whole revision in one request: `files/small` and `revisions/small`.
#[derive(Debug, Clone)]
pub struct SmallUpload {
    pub manifest_signature: String,
    pub signature_email: String,
    pub xattr: String,
    /// `None` for an empty file.
    pub block: Option<SmallBlock>,
    pub thumbnails: Vec<(u8, Bytes)>,
    pub photo: Option<PhotoAttributes>,
}

/// The single content block of a small upload.
#[derive(Debug, Clone)]
pub struct SmallBlock {
    pub data: Bytes,
    pub enc_signature: String,
    /// Base64 verifier token.
    pub verifier_token: String,
}

/// Which blocks of a revision to list.
#[derive(Debug, Clone, Copy)]
pub struct BlockPage {
    /// 1-based index of the first block.
    pub from_index: u32,
    pub size: usize,
    /// Whether to grant downloads of the blocks.
    pub with_grants: bool,
}

/// What a client folds into its verifier tokens.
#[derive(Debug, Clone)]
pub struct Verification {
    pub code: Vec<u8>,
    /// Base64, as stored; clients check it opens with their node key.
    pub content_key_packet: String,
}

impl FileService {
    pub fn new(
        accounts: Arc<dyn AccountStore>,
        drive: Arc<dyn DriveStore>,
        sharing: Arc<dyn SharingStore>,
        files: Arc<dyn FileStore>,
        blobs: Arc<dyn BlobStore>,
        tokens: StorageTokens,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            accounts,
            drive,
            sharing,
            files,
            blobs,
            tokens,
            clock,
            events: Events::default(),
        }
    }

    /// Delete up to `batch` old versions of files, of every user, beyond
    /// the `keep` newest of each file or made longer than `retention` ago.
    /// The current version stays. Returns how many went.
    pub async fn prune_versions(
        &self,
        keep: Option<u32>,
        retention: Option<std::time::Duration>,
        batch: u32,
    ) -> Result<u64> {
        let before = retention.map(|retention| self.clock.now().minus(retention));
        self.files.prune_revisions(keep, before, batch).await
    }

    /// Report storage crossing quota thresholds to `events`.
    pub fn with_events(mut self, events: Events) -> Self {
        self.events = events;
        self
    }

    /// `POST v2/volumes/{id}/files`: a draft file with a draft revision.
    pub async fn create_file(
        &self,
        ctx: &AuthContext,
        volume: &VolumeId,
        file: NewFile,
    ) -> Result<(LinkId, RevisionId)> {
        ctx.require(Scope::Full)?;
        email("SignatureAddress", &file.signature_email)?;
        let access = self.writable_access(ctx, volume).await?;
        self.create_file_in(&access, file).await
    }

    /// Create a draft file as `access` reaches the volume. The signer was
    /// checked by the caller.
    pub(crate) async fn create_file_in(
        &self,
        access: &VolumeAccess,
        mut file: NewFile,
    ) -> Result<(LinkId, RevisionId)> {
        file.name_hash = name_hash(&file.name_hash)?;
        armored("Name", &file.name)?;
        armored("NodeKey", &file.node_key)?;
        armored("NodePassphrase", &file.node_passphrase)?;
        armored("NodePassphraseSignature", &file.node_passphrase_signature)?;
        armored(
            "ContentKeyPacketSignature",
            &file.content_key_packet_signature,
        )?;
        content_key_packet(&file.content_key_packet)?;
        if file.media_type.is_empty() || file.media_type.len() > MAX_MEDIA_TYPE_LEN {
            return Err(Error::invalid("MIMEType is missing or too long"));
        }
        intended_size(file.intended_size)?;
        file.visitor_session = access.visitor_session().cloned();

        access
            .check_write(self.sharing.as_ref(), &file.parent_id)
            .await?;
        let link = LinkId::generate();
        let revision = RevisionId::generate();
        self.files
            .create_file(&access.volume.id, &link, &revision, &file, self.clock.now())
            .await?;
        Ok((link, revision))
    }

    /// `POST v2/volumes/{id}/files/small`: create a file and seal its only
    /// revision in one request.
    pub async fn small_file(
        &self,
        ctx: &AuthContext,
        volume: &VolumeId,
        mut file: NewFile,
        upload: SmallUpload,
    ) -> Result<(LinkId, RevisionId)> {
        ctx.require(Scope::Full)?;
        file.name_hash = name_hash(&file.name_hash)?;
        armored("Name", &file.name)?;
        armored("NodeKey", &file.node_key)?;
        armored("NodePassphrase", &file.node_passphrase)?;
        armored("NodePassphraseSignature", &file.node_passphrase_signature)?;
        armored(
            "ContentKeyPacketSignature",
            &file.content_key_packet_signature,
        )?;
        email("SignatureEmail", &file.signature_email)?;
        content_key_packet(&file.content_key_packet)?;
        if file.media_type.is_empty() || file.media_type.len() > MAX_MEDIA_TYPE_LEN {
            return Err(Error::invalid("MIMEType is missing or too long"));
        }
        let volume = self.writable_at(ctx, volume, &file.parent_id).await?;
        let (content, payloads) = small_content(&volume, &file.content_key_packet, upload)?;
        let link = LinkId::generate();
        let revision = RevisionId::generate();
        self.store_payloads(&payloads).await?;
        let created = self
            .files
            .create_sealed_file(
                &volume.id,
                &link,
                &revision,
                &file,
                &content,
                self.clock.now(),
            )
            .await;
        self.keep_payloads_if(created, &payloads).await?;
        Ok((link, revision))
    }

    /// `POST v2/volumes/{id}/files/{id}/revisions/small`: add and seal a
    /// revision in one request.
    pub async fn small_revision(
        &self,
        ctx: &AuthContext,
        volume: &VolumeId,
        link: &LinkId,
        current: &RevisionId,
        upload: SmallUpload,
    ) -> Result<RevisionId> {
        ctx.require(Scope::Full)?;
        let volume = self.writable_at(ctx, volume, link).await?;
        let file = self
            .drive
            .links(&volume.id, std::slice::from_ref(link))
            .await?
            .pop()
            .and_then(|link| link.file)
            .ok_or(Error::NotFound("file"))?;
        let (content, payloads) = small_content(&volume, &file.content_key_packet, upload)?;
        let revision = RevisionId::generate();
        self.store_payloads(&payloads).await?;
        let created = self
            .files
            .create_sealed_revision(
                &volume.id,
                link,
                &revision,
                current,
                &content,
                self.clock.now(),
            )
            .await;
        self.keep_payloads_if(created, &payloads).await?;
        Ok(revision)
    }

    async fn store_payloads(&self, payloads: &[(BlockId, Bytes)]) -> Result<()> {
        for (id, data) in payloads {
            if let Err(error) = self.blobs.put(id, data.clone()).await {
                self.drop_payloads(payloads).await;
                return Err(error);
            }
        }
        Ok(())
    }

    /// Pass `outcome` through, deleting the payloads written for it if it
    /// failed.
    async fn keep_payloads_if(
        &self,
        outcome: Result<()>,
        payloads: &[(BlockId, Bytes)],
    ) -> Result<()> {
        if outcome.is_err() {
            self.drop_payloads(payloads).await;
        }
        outcome
    }

    async fn drop_payloads(&self, payloads: &[(BlockId, Bytes)]) {
        for (id, _) in payloads {
            if let Err(error) = self.blobs.delete(id).await {
                tracing::warn!(%error, "could not delete the payload of a failed upload");
            }
        }
    }

    /// `POST v2/volumes/{id}/files/{id}/revisions`
    pub async fn create_revision(
        &self,
        ctx: &AuthContext,
        volume: &VolumeId,
        link: &LinkId,
        current: &RevisionId,
        client_uid: Option<&str>,
        intended: Option<i64>,
    ) -> Result<RevisionId> {
        ctx.require(Scope::Full)?;
        let access = self.writable_access(ctx, volume).await?;
        self.create_revision_in(&access, link, current, client_uid, intended)
            .await
    }

    /// Open a draft revision as `access` reaches the volume.
    pub(crate) async fn create_revision_in(
        &self,
        access: &VolumeAccess,
        link: &LinkId,
        current: &RevisionId,
        client_uid: Option<&str>,
        intended: Option<i64>,
    ) -> Result<RevisionId> {
        intended_size(intended)?;
        access.check_write(self.sharing.as_ref(), link).await?;
        let revision = RevisionId::generate();
        let new = NewRevision {
            id: revision.clone(),
            current: current.clone(),
            client_uid: client_uid.map(str::to_owned),
            intended_size: intended,
            visitor_session: access.visitor_session().cloned(),
        };
        self.files
            .create_revision(&access.volume.id, link, &new, self.clock.now())
            .await?;
        Ok(revision)
    }

    /// `GET v2/volumes/{id}/links/{id}/revisions/{id}/verification`
    pub async fn verification(
        &self,
        ctx: &AuthContext,
        volume: &VolumeId,
        link: &LinkId,
        revision: &RevisionId,
    ) -> Result<Verification> {
        ctx.require(Scope::Full)?;
        let access =
            VolumeAccess::resolve(self.drive.as_ref(), self.sharing.as_ref(), ctx, volume).await?;
        self.verification_in(&access, link, revision).await
    }

    /// The verification input of a revision as `access` reaches it.
    pub(crate) async fn verification_in(
        &self,
        access: &VolumeAccess,
        link: &LinkId,
        revision: &RevisionId,
    ) -> Result<Verification> {
        access.check(self.sharing.as_ref(), link).await?;
        let volume = &access.volume;
        self.files
            .revision(&volume.id, link, revision)
            .await?
            .ok_or(Error::NotFound("revision"))?;
        let file = self
            .drive
            .links(&volume.id, std::slice::from_ref(link))
            .await?
            .pop()
            .and_then(|link| link.file)
            .ok_or(Error::NotFound("file"))?;
        Ok(Verification {
            code: verification_code(&file.content_key_packet)?,
            content_key_packet: file.content_key_packet,
        })
    }

    /// `POST blocks`: record blocks about to be uploaded and grant their
    /// uploads.
    pub async fn prepare_blocks(
        &self,
        ctx: &AuthContext,
        request: UploadRequest,
    ) -> Result<UploadTargets> {
        ctx.require(Scope::Full)?;
        let addresses = self.accounts.addresses(ctx.user_id()).await?;
        if !addresses
            .iter()
            .any(|a| Some(&a.id) == request.address_id.as_ref())
        {
            return Err(Error::NotFound("address"));
        }
        let access = self.writable_access(ctx, &request.volume_id).await?;
        self.prepare_blocks_in(&access, request).await
    }

    /// Record blocks and grant their uploads as `access` reaches the
    /// volume. The address was checked by the caller.
    pub(crate) async fn prepare_blocks_in(
        &self,
        access: &VolumeAccess,
        request: UploadRequest,
    ) -> Result<UploadTargets> {
        batch_size(request.blocks.len() + request.thumbnails.len())?;

        let mut blocks = Vec::with_capacity(request.blocks.len());
        for block in &request.blocks {
            if block.index == 0 {
                return Err(Error::invalid("block indices start at 1"));
            }
            if blocks.iter().any(|b: &NewBlock| b.index == block.index) {
                return Err(Error::invalid("a block index is given twice"));
            }
            payload_size("Size", block.size, MAX_BLOCK_SIZE)?;
            digest(&block.hash)?;
            armored("EncSignature", &block.enc_signature)?;
            let token = BASE64
                .decode(block.verifier_token.trim())
                .map_err(|_| Error::invalid("Verifier.Token must be base64"))?;
            if token.len() != VERIFICATION_CODE_LEN {
                return Err(Error::invalid("Verifier.Token has the wrong length"));
            }
            blocks.push(NewBlock {
                id: BlockId::generate(),
                index: block.index,
                size: block.size,
                hash: block.hash.trim().to_owned(),
                enc_signature: block.enc_signature.clone(),
                verifier_token: token,
            });
        }
        let mut thumbnails = Vec::with_capacity(request.thumbnails.len());
        for thumbnail in &request.thumbnails {
            if !(1..=3).contains(&thumbnail.kind) {
                return Err(Error::invalid("unknown thumbnail Type"));
            }
            if thumbnails
                .iter()
                .any(|t: &NewThumbnail| t.kind == thumbnail.kind)
            {
                return Err(Error::invalid("a thumbnail Type is given twice"));
            }
            payload_size("Size", thumbnail.size, MAX_THUMBNAIL_SIZE)?;
            digest(&thumbnail.hash)?;
            thumbnails.push(NewThumbnail {
                id: BlockId::generate(),
                kind: thumbnail.kind,
                size: thumbnail.size,
                hash: thumbnail.hash.trim().to_owned(),
            });
        }

        if access.volume.id != request.volume_id {
            return Err(Error::NotFound("volume"));
        }
        access
            .check_write(self.sharing.as_ref(), &request.link_id)
            .await?;
        let (block_ids, thumbnail_ids) = self
            .files
            .prepare_blocks(
                &access.volume.id,
                &request.link_id,
                &request.revision_id,
                &blocks,
                &thumbnails,
            )
            .await?;
        Ok(UploadTargets {
            blocks: blocks
                .iter()
                .zip(block_ids)
                .map(|(b, id)| (b.index, self.grant(StorageOp::Upload, id)))
                .collect(),
            thumbnails: thumbnails
                .iter()
                .zip(thumbnail_ids)
                .map(|(t, id)| (t.kind, self.grant(StorageOp::Upload, id)))
                .collect(),
        })
    }

    /// The storage endpoint's upload: check the grant and the payload, then
    /// store it.
    pub async fn upload(&self, block: &BlockId, token: &str, data: Bytes) -> Result<()> {
        self.check_grant(token, StorageOp::Upload, block)?;
        let expected = self
            .files
            .block_upload(block)
            .await?
            .ok_or(Error::NotFound("block"))?;
        if expected.revision_state != RevisionState::Draft {
            return Err(Error::IncompatibleState(
                "the revision is sealed; it takes no more blocks".into(),
            ));
        }
        if i64::try_from(data.len()).ok() != Some(expected.size) {
            return Err(Error::invalid("the block is not the size declared for it"));
        }
        if BASE64.encode(Sha256::digest(&data)) != expected.hash {
            return Err(Error::invalid(
                "the block does not match the hash declared for it",
            ));
        }
        if let Some(token) = &expected.verifier_token {
            let code = verification_code(&expected.content_key_packet)?;
            if !verifies(&code, &data, token) {
                return Err(Error::invalid("block verification failed"));
            }
        }

        self.blobs.put(&expected.blob_id, data).await?;
        if !self.files.mark_stored(block).await? {
            // The revision went away while the payload was written.
            self.blobs.delete(&expected.blob_id).await?;
            return Err(Error::NotFound("block"));
        }
        Ok(())
    }

    /// The storage endpoint's download. Download grants name the blob, so
    /// this needs no database lookup.
    pub async fn download(&self, blob: &BlockId, token: &str) -> Result<Bytes> {
        self.check_grant(token, StorageOp::Download, blob)?;
        self.blobs.get(blob).await?.ok_or(Error::NotFound("block"))
    }

    /// `PUT v2/volumes/{id}/files/{id}/revisions/{id}`
    pub async fn seal(
        &self,
        ctx: &AuthContext,
        volume: &VolumeId,
        link: &LinkId,
        revision: &RevisionId,
        seal: Seal,
    ) -> Result<()> {
        ctx.require(Scope::Full)?;
        email("SignatureAddress", &seal.signature_email)?;
        let access = self.writable_access(ctx, volume).await?;
        self.seal_in(&access, link, revision, seal).await
    }

    /// Seal a draft revision as `access` reaches the volume. The signer
    /// was checked by the caller.
    pub(crate) async fn seal_in(
        &self,
        access: &VolumeAccess,
        link: &LinkId,
        revision: &RevisionId,
        mut seal: Seal,
    ) -> Result<()> {
        armored("ManifestSignature", &seal.manifest_signature)?;
        if let Some(xattr) = &seal.xattr {
            armored("XAttr", xattr)?;
        }
        access.check_write(self.sharing.as_ref(), link).await?;
        seal.photo = checked_attributes(&access.volume, seal.photo)?;
        let owner = &access.volume.user_id;
        let before = self
            .events
            .is_on()
            .then_some(self.accounts.user(owner).await?);
        self.files
            .seal_revision(&access.volume.id, link, revision, &seal, self.clock.now())
            .await?;
        if let Some(Some(before)) = before
            && let Some(after) = self.accounts.user(owner).await?
            && let Some(percent) =
                crossed_threshold(before.used_space, after.used_space, after.max_space)
        {
            self.events.emit(
                self.clock.now(),
                InstanceEvent::QuotaThreshold {
                    user: after.id.to_string(),
                    username: after.username,
                    percent,
                },
            );
        }
        Ok(())
    }

    /// `GET v2/volumes/{id}/files/{id}/revisions/{id}`: the revision and a
    /// page of its blocks, with download grants when `with_grants`.
    pub async fn revision(
        &self,
        ctx: &AuthContext,
        volume: &VolumeId,
        link: &LinkId,
        revision: &RevisionId,
        page: BlockPage,
    ) -> Result<RevisionView> {
        ctx.require(Scope::Full)?;
        let access =
            VolumeAccess::resolve(self.drive.as_ref(), self.sharing.as_ref(), ctx, volume).await?;
        self.revision_in(&access, link, revision, page).await
    }

    /// A revision and a page of its blocks as `access` reaches them.
    pub(crate) async fn revision_in(
        &self,
        access: &VolumeAccess,
        link: &LinkId,
        revision: &RevisionId,
        page: BlockPage,
    ) -> Result<RevisionView> {
        access.check(self.sharing.as_ref(), link).await?;
        let revision = self
            .files
            .revision(&access.volume.id, link, revision)
            .await?
            .ok_or(Error::NotFound("revision"))?;
        let blocks = self
            .files
            .blocks(
                &revision.id,
                page.from_index.max(1),
                page.size.clamp(1, MAX_BLOCK_PAGE_SIZE),
            )
            .await?
            .into_iter()
            .map(|block| {
                let grant = (page.with_grants && block.stored)
                    .then(|| self.grant(StorageOp::Download, block.blob_id.clone()));
                (block, grant)
            })
            .collect();
        Ok(RevisionView { revision, blocks })
    }

    /// `GET v2/volumes/{id}/files/{id}/revisions`, newest first.
    pub async fn revisions(
        &self,
        ctx: &AuthContext,
        volume: &VolumeId,
        link: &LinkId,
    ) -> Result<Vec<Revision>> {
        ctx.require(Scope::Full)?;
        let volume = self.readable(ctx, volume, link).await?;
        let file = self
            .drive
            .links(&volume.id, std::slice::from_ref(link))
            .await?
            .pop()
            .filter(|l| l.kind == LinkType::File)
            .ok_or(Error::NotFound("file"))?;
        self.files.revisions(&volume.id, &file.id).await
    }

    /// `DELETE v2/volumes/{id}/files/{id}/revisions/{id}`
    pub async fn delete_revision(
        &self,
        ctx: &AuthContext,
        volume: &VolumeId,
        link: &LinkId,
        revision: &RevisionId,
    ) -> Result<()> {
        ctx.require(Scope::Full)?;
        let access = self.writable_access(ctx, volume).await?;
        self.delete_revision_in(&access, link, revision).await
    }

    /// Delete a revision as `access` reaches the volume.
    pub(crate) async fn delete_revision_in(
        &self,
        access: &VolumeAccess,
        link: &LinkId,
        revision: &RevisionId,
    ) -> Result<()> {
        access.check_write(self.sharing.as_ref(), link).await?;
        self.files
            .delete_revision(&access.volume.id, link, revision)
            .await
    }

    /// `POST v2/volumes/{id}/files/{id}/revisions/{id}/restore`
    pub async fn restore_revision(
        &self,
        ctx: &AuthContext,
        volume: &VolumeId,
        link: &LinkId,
        revision: &RevisionId,
    ) -> Result<()> {
        ctx.require(Scope::Full)?;
        let volume = self.writable_at(ctx, volume, link).await?;
        self.files
            .restore_revision(&volume.id, link, revision, self.clock.now())
            .await
    }

    /// `POST v2/volumes/{id}/delete_multiple`: delete draft files. Each
    /// link succeeds or fails on its own.
    pub async fn delete_drafts(
        &self,
        ctx: &AuthContext,
        volume: &VolumeId,
        links: Vec<LinkId>,
    ) -> Result<Vec<(LinkId, Result<()>)>> {
        ctx.require(Scope::Full)?;
        let access = self.writable_access(ctx, volume).await?;
        self.delete_drafts_in(&access, links).await
    }

    /// Delete draft files as `access` reaches the volume.
    pub(crate) async fn delete_drafts_in(
        &self,
        access: &VolumeAccess,
        links: Vec<LinkId>,
    ) -> Result<Vec<(LinkId, Result<()>)>> {
        batch_size(links.len())?;
        let mut outcomes = Vec::with_capacity(links.len());
        for link in links {
            let outcome = match access.check_write(self.sharing.as_ref(), &link).await {
                Ok(()) => self.files.delete_draft(&access.volume.id, &link).await,
                Err(error) => Err(error),
            };
            outcomes.push((link, outcome));
        }
        Ok(outcomes)
    }

    /// `POST volumes/{id}/thumbnails`: a download grant per thumbnail ID
    /// found, and the IDs that were not.
    pub async fn thumbnails(
        &self,
        ctx: &AuthContext,
        volume: &VolumeId,
        ids: &[BlockId],
    ) -> Result<(Vec<(BlockId, StorageGrant)>, Vec<BlockId>)> {
        ctx.require(Scope::Full)?;
        let access =
            VolumeAccess::resolve(self.drive.as_ref(), self.sharing.as_ref(), ctx, volume).await?;
        self.thumbnails_in(&access, ids).await
    }

    /// Download grants for the thumbnails `access` reaches, and the IDs it
    /// does not.
    pub(crate) async fn thumbnails_in(
        &self,
        access: &VolumeAccess,
        ids: &[BlockId],
    ) -> Result<(Vec<(BlockId, StorageGrant)>, Vec<BlockId>)> {
        if ids.is_empty() || ids.len() > MAX_THUMBNAILS_PER_REQUEST {
            return Err(Error::invalid(format!(
                "between 1 and {MAX_THUMBNAILS_PER_REQUEST} ThumbnailIDs per request"
            )));
        }
        let mut found = self.files.thumbnails(&access.volume.id, ids).await?;
        if !access.is_owner() {
            let mut reachable = Vec::with_capacity(found.len());
            for thumbnail in found {
                if access
                    .check(self.sharing.as_ref(), &thumbnail.link_id)
                    .await
                    .is_ok()
                {
                    reachable.push(thumbnail);
                }
            }
            found = reachable;
        }
        let mut grants = Vec::with_capacity(found.len());
        let mut missing = Vec::new();
        for id in ids {
            match found.iter().find(|t| &t.id == id) {
                Some(thumbnail) if thumbnail.stored => {
                    grants.push((
                        id.clone(),
                        self.grant(StorageOp::Download, thumbnail.blob_id.clone()),
                    ));
                }
                _ => missing.push(id.clone()),
            }
        }
        Ok((grants, missing))
    }

    /// `POST volumes/{id}/revisions/thumbnails`: a download grant for the
    /// thumbnail of `kind` of each revision that has one, and the revisions
    /// that do not exist for the caller. One without such a thumbnail is in
    /// neither list.
    pub async fn revision_thumbnails(
        &self,
        ctx: &AuthContext,
        volume: &VolumeId,
        revisions: &[RevisionId],
        kind: u8,
    ) -> Result<(Vec<(RevisionId, StorageGrant)>, Vec<RevisionId>)> {
        ctx.require(Scope::Full)?;
        let access =
            VolumeAccess::resolve(self.drive.as_ref(), self.sharing.as_ref(), ctx, volume).await?;
        if revisions.is_empty() || revisions.len() > MAX_REVISIONS_PER_REQUEST {
            return Err(Error::invalid(format!(
                "between 1 and {MAX_REVISIONS_PER_REQUEST} RevisionIDs per request"
            )));
        }
        let found = self
            .files
            .revision_thumbnails(&access.volume.id, revisions, kind)
            .await?;
        let mut grants = Vec::with_capacity(found.len());
        let mut known = HashSet::with_capacity(found.len());
        for (revision, link, thumbnail) in found {
            if !access.is_owner() && access.check(self.sharing.as_ref(), &link).await.is_err() {
                continue;
            }
            if let Some(thumbnail) = thumbnail.filter(|thumbnail| thumbnail.stored) {
                let grant = self.grant(StorageOp::Download, thumbnail.blob_id);
                grants.push((revision.clone(), grant));
            }
            known.insert(revision);
        }
        let missing = revisions.iter().filter(|id| !known.contains(id));
        Ok((grants, missing.cloned().collect()))
    }

    /// `POST volumes/{id}/links/{id}/copy`: copy a node, with its content
    /// or subtree, under a folder of the same or another of the caller's
    /// volumes.
    pub async fn copy(
        &self,
        ctx: &AuthContext,
        volume: &VolumeId,
        target_volume: &VolumeId,
        change: Copy,
    ) -> Result<LinkId> {
        ctx.require(Scope::Full)?;
        let change = validated_copy(change)?;
        let source = self.readable(ctx, volume, &change.link_id).await?;
        let target = self
            .writable_at(ctx, target_volume, &change.target_parent_id)
            .await?;
        let id = LinkId::generate();
        self.files
            .copy_link(&source.id, &target.id, &change, &id, self.clock.now())
            .await?;
        Ok(id)
    }

    /// `GET volumes/{id}/folders/{id}/calculate-descendents-size`: the
    /// encrypted size of the active content below a folder, and how many
    /// active nodes are below it.
    pub async fn folder_size(
        &self,
        ctx: &AuthContext,
        volume: &VolumeId,
        folder: &LinkId,
    ) -> Result<(i64, i64)> {
        ctx.require(Scope::Full)?;
        let volume = self.readable(ctx, volume, folder).await?;
        self.drive
            .links(&volume.id, std::slice::from_ref(folder))
            .await?
            .pop()
            .filter(|l| l.kind == LinkType::Folder)
            .ok_or(Error::NotFound("folder"))?;
        self.files.descendants_size(&volume.id, folder).await
    }

    /// Delete payloads whose metadata is gone. Returns how many were
    /// deleted; call until it returns 0 to drain the queue.
    pub async fn sweep_orphans(&self) -> Result<usize> {
        let orphans = self.files.orphan_blobs(SWEEP_BATCH).await?;
        for id in &orphans {
            self.blobs.delete(id).await?;
        }
        self.files.forget_orphans(&orphans).await?;
        Ok(orphans.len())
    }

    fn grant(&self, op: StorageOp, block: BlockId) -> StorageGrant {
        let expires = self.clock.now().plus(STORAGE_GRANT_TTL);
        StorageGrant {
            token: self.tokens.issue(op, &block, expires),
            block,
        }
    }

    fn check_grant(&self, token: &str, op: StorageOp, block: &BlockId) -> Result<()> {
        match self.tokens.check(token, op, block, self.clock.now()) {
            Ok(()) => Ok(()),
            // Clients ask for a fresh grant when a block is "not found".
            Err(TokenRejection::Expired) => Err(Error::NotFound("block")),
            Err(TokenRejection::Malformed | TokenRejection::Invalid) => Err(
                Error::PermissionDenied("the storage token is not valid for this block".into()),
            ),
        }
    }

    /// The volume of `link`, if the caller may read the link.
    async fn readable(&self, ctx: &AuthContext, id: &VolumeId, link: &LinkId) -> Result<Volume> {
        let access =
            VolumeAccess::resolve(self.drive.as_ref(), self.sharing.as_ref(), ctx, id).await?;
        access.check(self.sharing.as_ref(), link).await?;
        Ok(access.volume)
    }

    /// The volume of `link`, if it accepts changes and the caller may
    /// change the link or add below it.
    async fn writable_access(&self, ctx: &AuthContext, id: &VolumeId) -> Result<VolumeAccess> {
        VolumeAccess::resolve_writable(self.drive.as_ref(), self.sharing.as_ref(), ctx, id).await
    }

    async fn writable_at(&self, ctx: &AuthContext, id: &VolumeId, link: &LinkId) -> Result<Volume> {
        let access =
            VolumeAccess::resolve_writable(self.drive.as_ref(), self.sharing.as_ref(), ctx, id)
                .await?;
        access.check_write(self.sharing.as_ref(), link).await?;
        Ok(access.volume)
    }
}

/// Check a small upload and turn it into sealed content plus the payloads
/// to store.
fn small_content(
    volume: &Volume,
    content_key_packet: &str,
    upload: SmallUpload,
) -> Result<(SealedContent, Vec<(BlockId, Bytes)>)> {
    let photo = checked_attributes(volume, upload.photo)?;
    armored("ManifestSignature", &upload.manifest_signature)?;
    email("SignatureEmail", &upload.signature_email)?;
    armored("XAttr", &upload.xattr)?;
    let total: usize = upload.block.iter().map(|b| b.data.len()).sum::<usize>()
        + upload
            .thumbnails
            .iter()
            .map(|(_, t)| t.len())
            .sum::<usize>();
    if total > MAX_SMALL_UPLOAD {
        return Err(Error::invalid(format!(
            "a small upload carries at most {MAX_SMALL_UPLOAD} bytes"
        )));
    }

    let mut payloads = Vec::new();
    let mut blocks = Vec::new();
    if let Some(block) = upload.block {
        if block.data.is_empty() {
            return Err(Error::invalid("ContentBlock is empty"));
        }
        armored("ContentBlockEncSignature", &block.enc_signature)?;
        let token = BASE64
            .decode(block.verifier_token.trim())
            .map_err(|_| Error::invalid("ContentBlockVerificationToken must be base64"))?;
        let code = verification_code(content_key_packet)?;
        if !verifies(&code, &block.data, &token) {
            return Err(Error::invalid("block verification failed"));
        }
        let id = BlockId::generate();
        blocks.push(NewBlock {
            id: id.clone(),
            index: 1,
            size: payload_len(&block.data),
            hash: BASE64.encode(Sha256::digest(&block.data)),
            enc_signature: block.enc_signature,
            verifier_token: token,
        });
        payloads.push((id, block.data));
    }
    let mut thumbnails: Vec<NewThumbnail> = Vec::new();
    for (kind, data) in upload.thumbnails {
        if !(1..=3).contains(&kind) || thumbnails.iter().any(|t| t.kind == kind) {
            return Err(Error::invalid("thumbnail types must be distinct and known"));
        }
        if data.is_empty() {
            return Err(Error::invalid("a thumbnail is empty"));
        }
        let id = BlockId::generate();
        thumbnails.push(NewThumbnail {
            id: id.clone(),
            kind,
            size: payload_len(&data),
            hash: BASE64.encode(Sha256::digest(&data)),
        });
        payloads.push((id, data));
    }
    Ok((
        SealedContent {
            blocks,
            thumbnails,
            seal: Seal {
                manifest_signature: upload.manifest_signature,
                signature_email: upload.signature_email,
                xattr: Some(upload.xattr),
                photo,
            },
        },
        payloads,
    ))
}

fn payload_len(data: &[u8]) -> i64 {
    i64::try_from(data.len()).unwrap_or(i64::MAX)
}

/// Whether `token` is `code XOR` the first bytes of `data`.
fn verifies(code: &[u8], data: &[u8], token: &[u8]) -> bool {
    let derived: Vec<u8> = code
        .iter()
        .enumerate()
        .map(|(i, c)| c ^ data.get(i).copied().unwrap_or(0))
        .collect();
    bool::from(derived.ct_eq(token))
}

/// The code clients XOR with each block's first bytes.
fn verification_code(content_key_packet: &str) -> Result<Vec<u8>> {
    let packet = BASE64
        .decode(content_key_packet.trim())
        .map_err(|_| Error::internal("a stored content key packet is not base64"))?;
    let start = packet.len().saturating_sub(VERIFICATION_CODE_LEN);
    Ok(packet[start..].to_vec())
}

fn content_key_packet(value: &str) -> Result<()> {
    let packet = BASE64
        .decode(value.trim())
        .map_err(|_| Error::invalid("ContentKeyPacket must be base64"))?;
    if packet.len() < VERIFICATION_CODE_LEN || packet.len() > 4096 {
        return Err(Error::invalid("ContentKeyPacket has an implausible size"));
    }
    Ok(())
}

fn digest(value: &str) -> Result<()> {
    match BASE64.decode(value.trim()) {
        Ok(bytes) if bytes.len() == 32 => Ok(()),
        _ => Err(Error::invalid("Hash must be a base64 SHA-256 digest")),
    }
}

fn payload_size(field: &str, size: i64, max: i64) -> Result<()> {
    if size <= 0 || size > max {
        return Err(Error::invalid(format!(
            "{field} must be between 1 and {max}"
        )));
    }
    Ok(())
}

fn intended_size(size: Option<i64>) -> Result<()> {
    match size {
        Some(size) if size < 0 => Err(Error::invalid("IntendedUploadSize is negative")),
        _ => Ok(()),
    }
}

/// Check a copy request's fields and normalise its hashes.
fn validated_copy(mut change: Copy) -> Result<Copy> {
    change.name_hash = name_hash(&change.name_hash)?;
    armored("Name", &change.name)?;
    armored("NodePassphrase", &change.node_passphrase)?;
    email("NameSignatureEmail", &change.name_signature_email)?;
    if let Some(signature) = &change.node_passphrase_signature {
        armored("NodePassphraseSignature", signature)?;
    }
    if let Some(address) = &change.signature_email {
        email("SignatureEmail", address)?;
    }
    if change.node_passphrase_signature.is_some() != change.signature_email.is_some() {
        return Err(Error::invalid(
            "NodePassphraseSignature and SignatureEmail go together",
        ));
    }
    if let Some(photo) = change.photo.as_mut() {
        // Most photos stand alone, so an empty related list is the norm;
        // only the upper bound applies.
        if !photo.related.is_empty() {
            batch_size(photo.related.len())?;
        }
        photo.content_hash = content_hash(&photo.content_hash)?;
        for related in &mut photo.related {
            related.name_hash = name_hash(&related.name_hash)?;
            related.content_hash = content_hash(&related.content_hash)?;
            armored("Name", &related.name)?;
            armored("NodePassphrase", &related.node_passphrase)?;
        }
    }
    Ok(change)
}

/// Quota shares worth telling about, in percent.
const QUOTA_THRESHOLDS: [u8; 3] = [80, 90, 100];

/// The highest threshold that use going from `before` to `after` bytes of
/// `max` crossed upwards, if any.
fn crossed_threshold(before: i64, after: i64, max: i64) -> Option<u8> {
    if max <= 0 || after <= before {
        return None;
    }
    QUOTA_THRESHOLDS.into_iter().rev().find(|&percent| {
        let line = max as i128 * i128::from(percent) / 100;
        (before as i128) < line && after as i128 >= line
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn quota_thresholds_count_once_upwards() {
        use super::crossed_threshold;
        assert_eq!(crossed_threshold(70, 85, 100), Some(80));
        assert_eq!(crossed_threshold(70, 100, 100), Some(100));
        assert_eq!(crossed_threshold(85, 89, 100), None);
        assert_eq!(crossed_threshold(95, 80, 100), None);
        assert_eq!(crossed_threshold(0, 10, 0), None);
    }

    use super::*;
    use crate::model::drive::{PhotoCopy, RelatedPhotoCopy};
    use crate::services::drive::MAX_LINKS_PER_REQUEST;

    #[test]
    fn the_verification_code_is_the_packet_tail() {
        let packet: Vec<u8> = (0..40).collect();
        let code = verification_code(&BASE64.encode(&packet)).unwrap();
        assert_eq!(code, (8..40).collect::<Vec<u8>>());
    }

    #[test]
    fn a_photo_copies_with_or_without_related_photos() {
        const ARMORED: &str = "-----BEGIN PGP MESSAGE-----";
        let related = || RelatedPhotoCopy {
            link_id: LinkId::generate(),
            name: ARMORED.into(),
            name_hash: "CD".repeat(32),
            node_passphrase: ARMORED.into(),
            content_hash: "EF".repeat(32),
        };
        let copy = |related: Vec<RelatedPhotoCopy>| Copy {
            link_id: LinkId::generate(),
            target_parent_id: LinkId::generate(),
            name: ARMORED.into(),
            name_hash: "AB".repeat(32),
            node_passphrase: ARMORED.into(),
            node_passphrase_signature: None,
            signature_email: None,
            name_signature_email: "bob@example.test".into(),
            photo: Some(PhotoCopy {
                content_hash: "01".repeat(32),
                related,
            }),
        };

        // A photo that stands alone sends an empty list.
        assert!(validated_copy(copy(Vec::new())).is_ok());

        let checked = validated_copy(copy(vec![related()])).unwrap();
        let photo = checked.photo.unwrap();
        assert_eq!(photo.related[0].name_hash, "cd".repeat(32));
        assert_eq!(photo.related[0].content_hash, "ef".repeat(32));

        let too_many = (0..=MAX_LINKS_PER_REQUEST).map(|_| related()).collect();
        assert!(validated_copy(copy(too_many)).is_err());
    }

    #[test]
    fn digests_are_32_bytes_of_base64() {
        assert!(digest(&BASE64.encode([0u8; 32])).is_ok());
        assert!(digest(&BASE64.encode([0u8; 20])).is_err());
        assert!(digest("not base64!").is_err());
    }
}
