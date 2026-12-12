//! Mail: delivery of received messages and `axion/v1/mail`.
//!
//! A mail transfer agent in front of the server hands each message over
//! (LMTP, see `psh-mail`), and [`MailService::deliver`] encrypts it to the
//! recipient address's primary key before storing anything. From then on the
//! server holds ciphertext only, as for Drive: the body in the blob store,
//! and an encrypted summary of the headers next to the mailbox, flags,
//! arrival time and size it needs to file and count messages.
//!
//! The plain text passes through memory once, on arrival. Nothing about it
//! is logged.

use std::sync::Arc;

use bytes::Bytes;

use crate::events::{Events, InstanceEvent};
use crate::ids::{BlockId, MailId};
use crate::model::mail::{MailMessage, MailUpdate, Mailbox, MailboxCount};
use crate::model::{Address, Scope};
use crate::ports::{BlobStore, MailSealer, MailStore, Store};
use crate::services::auth::AuthContext;
use crate::time::Clock;
use crate::{Error, Result};

/// Largest message accepted by default, in bytes as received.
pub const DEFAULT_MAX_MAIL_SIZE: usize = 32 * 1024 * 1024;
/// Most messages per page of `axion/v1/mail/messages`.
pub const MAX_PAGE_SIZE: u32 = 150;

#[derive(Debug, Clone)]
pub struct MailService {
    accounts: Arc<dyn Store>,
    store: Arc<dyn MailStore>,
    blobs: Arc<dyn BlobStore>,
    sealer: Arc<dyn MailSealer>,
    clock: Arc<dyn Clock>,
    max_size: usize,
    events: Events,
}

impl MailService {
    pub fn new(
        accounts: Arc<dyn Store>,
        store: Arc<dyn MailStore>,
        blobs: Arc<dyn BlobStore>,
        sealer: Arc<dyn MailSealer>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            accounts,
            store,
            blobs,
            sealer,
            clock,
            max_size: DEFAULT_MAX_MAIL_SIZE,
            events: Events::default(),
        }
    }

    /// Accept messages up to `bytes` as received.
    pub fn with_max_size(mut self, bytes: usize) -> Self {
        self.max_size = bytes;
        self
    }

    pub fn max_size(&self) -> usize {
        self.max_size
    }

    /// Whether mail for `email` can be delivered: the address exists, is
    /// enabled, has a key to encrypt to, and its account is not disabled.
    /// Lets the transfer agent refuse unknown recipients before the data.
    pub async fn accepts(&self, email: &str) -> Result<bool> {
        Ok(self.recipient(email).await?.is_some())
    }

    async fn recipient(&self, email: &str) -> Result<Option<(Address, String)>> {
        let email = email.trim().to_lowercase();
        let Some(address) = self.accounts.address_by_email(&email).await? else {
            return Ok(None);
        };
        if !address.enabled {
            return Ok(None);
        }
        let key = address
            .keys
            .iter()
            .filter(|key| key.active)
            .max_by_key(|key| key.primary)
            .map(|key| key.armored_public_key.clone());
        let Some(key) = key else {
            return Ok(None);
        };
        match self.accounts.user(&address.user_id).await? {
            Some(user) if !user.disabled => Ok(Some((address, key))),
            _ => Ok(None),
        }
    }

    /// Report delivered messages to `events`.
    pub fn with_events(mut self, events: Events) -> Self {
        self.events = events;
        self
    }

    /// Encrypt and store a message for `recipient`, an address on this
    /// instance, in its inbox.
    ///
    /// Fails with `NotFound` for a recipient [`accepts`](Self::accepts)
    /// refuses, `InvalidValue` for an empty or oversized message, and
    /// `QuotaExceeded` when the encrypted message does not fit the quota.
    pub async fn deliver(&self, recipient: &str, raw: Bytes) -> Result<MailId> {
        if raw.is_empty() {
            return Err(Error::invalid("the message is empty"));
        }
        if raw.len() > self.max_size {
            return Err(Error::invalid(format!(
                "a message holds at most {} bytes",
                self.max_size
            )));
        }
        let (address, key) = self
            .recipient(recipient)
            .await?
            .ok_or(Error::NotFound("recipient"))?;
        let sealed = self.sealer.seal(&key, raw).await?;

        let blob_id = BlockId::generate();
        let size = i64::try_from(sealed.body.len()).map_err(Error::internal)?;
        self.blobs.put(&blob_id, Bytes::from(sealed.body)).await?;
        let message = MailMessage {
            id: MailId::generate(),
            address_id: address.id,
            mailbox: Mailbox::Inbox,
            seen: false,
            flagged: false,
            received_at: self.clock.now(),
            size,
            blob_id: blob_id.clone(),
            header: sealed.header,
        };
        // The body went in first under a fresh key, so the row never points
        // at a missing blob. A refused row deletes it again.
        if let Err(error) = self.store.insert_mail(&address.user_id, &message).await {
            if let Err(cleanup) = self.blobs.delete(&blob_id).await {
                tracing::warn!(error = %cleanup, "could not delete a refused mail body");
            }
            return Err(error);
        }
        self.events.emit(
            message.received_at,
            InstanceEvent::MailReceived {
                user: address.user_id.to_string(),
            },
        );
        Ok(message.id)
    }

    /// `GET axion/v1/mail/mailboxes`
    pub async fn counts(&self, ctx: &AuthContext) -> Result<Vec<MailboxCount>> {
        ctx.require(Scope::Full)?;
        self.store.mail_counts(ctx.user_id()).await
    }

    /// `GET axion/v1/mail/messages`: one page of a mailbox, newest first.
    pub async fn list(
        &self,
        ctx: &AuthContext,
        mailbox: Mailbox,
        page: u32,
        page_size: u32,
    ) -> Result<Vec<MailMessage>> {
        ctx.require(Scope::Full)?;
        if !(1..=MAX_PAGE_SIZE).contains(&page_size) {
            return Err(Error::invalid(format!(
                "PageSize must be 1 to {MAX_PAGE_SIZE}"
            )));
        }
        self.store
            .mail_messages(ctx.user_id(), mailbox, page, page_size)
            .await
    }

    /// `GET axion/v1/mail/messages/{id}`
    pub async fn get(&self, ctx: &AuthContext, id: &MailId) -> Result<MailMessage> {
        ctx.require(Scope::Full)?;
        self.store
            .mail_message(ctx.user_id(), id)
            .await?
            .ok_or(Error::NotFound("message"))
    }

    /// `GET axion/v1/mail/messages/{id}/body`: the encrypted message.
    pub async fn body(&self, ctx: &AuthContext, id: &MailId) -> Result<Bytes> {
        let message = self.get(ctx, id).await?;
        self.blobs
            .get(&message.blob_id)
            .await?
            .ok_or_else(|| Error::internal("a message lost its body"))
    }

    /// `PUT axion/v1/mail/messages/{id}`
    pub async fn update(
        &self,
        ctx: &AuthContext,
        id: &MailId,
        update: &MailUpdate,
    ) -> Result<MailMessage> {
        ctx.require(Scope::Full)?;
        self.store
            .update_mail(ctx.user_id(), id, update)
            .await?
            .ok_or(Error::NotFound("message"))
    }

    /// `DELETE axion/v1/mail/messages/{id}`: delete for good.
    pub async fn delete(&self, ctx: &AuthContext, id: &MailId) -> Result<()> {
        ctx.require(Scope::Full)?;
        if self.store.delete_mail(ctx.user_id(), id).await? {
            Ok(())
        } else {
            Err(Error::NotFound("message"))
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use async_trait::async_trait;

    use super::*;
    use crate::ids::UserId;
    use crate::model::mail::SealedMail;
    use crate::testing::{MemoryStore, test_account};
    use crate::time::{ManualClock, UnixTime};

    #[derive(Default)]
    struct Mails(Mutex<Vec<(UserId, MailMessage)>>);

    #[async_trait]
    impl MailStore for Mails {
        async fn insert_mail(&self, user: &UserId, message: &MailMessage) -> Result<()> {
            if message.size > 1000 {
                return Err(Error::QuotaExceeded);
            }
            self.0.lock().unwrap().push((user.clone(), message.clone()));
            Ok(())
        }
        async fn mail_messages(
            &self,
            _: &UserId,
            _: Mailbox,
            _: u32,
            _: u32,
        ) -> Result<Vec<MailMessage>> {
            unimplemented!()
        }
        async fn mail_message(&self, _: &UserId, _: &MailId) -> Result<Option<MailMessage>> {
            unimplemented!()
        }
        async fn update_mail(
            &self,
            _: &UserId,
            _: &MailId,
            _: &MailUpdate,
        ) -> Result<Option<MailMessage>> {
            unimplemented!()
        }
        async fn delete_mail(&self, _: &UserId, _: &MailId) -> Result<bool> {
            unimplemented!()
        }
        async fn mail_counts(&self, _: &UserId) -> Result<Vec<MailboxCount>> {
            unimplemented!()
        }
    }

    #[derive(Default)]
    struct Blobs(Mutex<Vec<BlockId>>);

    #[async_trait]
    impl BlobStore for Blobs {
        async fn put(&self, id: &BlockId, _: Bytes) -> Result<()> {
            self.0.lock().unwrap().push(id.clone());
            Ok(())
        }
        async fn get(&self, _: &BlockId) -> Result<Option<Bytes>> {
            Ok(None)
        }
        async fn delete(&self, id: &BlockId) -> Result<bool> {
            let mut ids = self.0.lock().unwrap();
            let before = ids.len();
            ids.retain(|kept| kept != id);
            Ok(ids.len() < before)
        }
    }

    /// "Encrypts" by recording the key it was given.
    struct Sealer;

    #[async_trait]
    impl MailSealer for Sealer {
        async fn seal(&self, public_key: &str, raw: Bytes) -> Result<SealedMail> {
            Ok(SealedMail {
                header: public_key.to_owned(),
                body: raw.to_vec(),
            })
        }
    }

    fn service() -> (MailService, Arc<Mails>, Arc<Blobs>, UserId) {
        let accounts = MemoryStore::default();
        let account = test_account("alice", b"pw");
        let user = account.user.id.clone();
        accounts.add(account);
        let mails = Arc::new(Mails::default());
        let blobs = Arc::new(Blobs::default());
        let service = MailService::new(
            Arc::new(accounts),
            mails.clone(),
            blobs.clone(),
            Arc::new(Sealer),
            Arc::new(ManualClock::at(UnixTime(1_700_000_000))),
        );
        (service, mails, blobs, user)
    }

    #[tokio::test]
    async fn delivers_to_the_primary_key_of_a_known_address() {
        let (service, mails, blobs, user) = service();
        let email = "Alice@Example.Test";
        assert!(service.accepts(email).await.unwrap());
        assert!(!service.accepts("bob@example.test").await.unwrap());

        let id = service
            .deliver(email, Bytes::from_static(b"Subject: hi\r\n\r\nhello"))
            .await
            .unwrap();
        let stored = mails.0.lock().unwrap();
        let (owner, message) = &stored[0];
        assert_eq!(owner, &user);
        assert_eq!(message.id, id);
        assert_eq!(message.mailbox, Mailbox::Inbox);
        assert!(!message.seen);
        assert_eq!(message.size, 20);
        assert_eq!(message.header, "address public key");
        assert_eq!(
            blobs.0.lock().unwrap().as_slice(),
            std::slice::from_ref(&message.blob_id)
        );
    }

    #[tokio::test]
    async fn refuses_unknown_empty_oversized_and_over_quota_mail() {
        let (service, mails, blobs, _) = service();
        let service = service.with_max_size(2000);
        let email = "alice@example.test";
        assert!(matches!(
            service
                .deliver("nobody@example.test", Bytes::from_static(b"x"))
                .await,
            Err(Error::NotFound(_))
        ));
        assert!(matches!(
            service.deliver(email, Bytes::new()).await,
            Err(Error::InvalidValue(_))
        ));
        assert!(matches!(
            service.deliver(email, Bytes::from(vec![b'x'; 2001])).await,
            Err(Error::InvalidValue(_))
        ));
        // Over the fake store's quota: the body is deleted again.
        assert!(matches!(
            service.deliver(email, Bytes::from(vec![b'x'; 1500])).await,
            Err(Error::QuotaExceeded)
        ));
        assert!(mails.0.lock().unwrap().is_empty());
        assert!(blobs.0.lock().unwrap().is_empty());
    }
}
