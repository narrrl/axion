//! Blocks as objects in an S3-compatible bucket.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use futures_util::TryStreamExt;
use object_store::aws::AmazonS3Builder;
use object_store::path::Path;
use object_store::{
    BackoffConfig, ClientOptions, ObjectStore, ObjectStoreExt, PutPayload, RetryConfig,
};
use psh_domain::ids::BlockId;
use psh_domain::ports::BlobStore;
use psh_domain::{Error, Result};

use crate::blob_name;

/// Where and how to reach an S3-compatible bucket. Anything left unset
/// falls back to the standard `AWS_*` environment variables
/// (`AWS_ACCESS_KEY_ID`, `AWS_SECRET_ACCESS_KEY`, `AWS_REGION`,
/// `AWS_ENDPOINT`, …), then to instance credentials on AWS.
#[derive(Clone, Default)]
pub struct S3Settings {
    pub bucket: String,
    /// For MinIO, Garage and other non-AWS stores, e.g.
    /// `http://127.0.0.1:9000`. Requests use path-style URLs.
    pub endpoint: Option<String>,
    pub region: Option<String>,
    /// Objects go under this prefix (`<prefix>/<aa>/<hash>`).
    pub prefix: String,
    pub access_key_id: Option<String>,
    pub secret_access_key: Option<String>,
    /// Allow a plain `http://` endpoint. Block payloads are encrypted by
    /// clients, but the request signatures and the bucket's contents are
    /// still exposed on the network.
    pub allow_http: bool,
    /// Per request; a block is at most a few MiB.
    pub timeout: Duration,
}

impl std::fmt::Debug for S3Settings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("S3Settings")
            .field("bucket", &self.bucket)
            .field("endpoint", &self.endpoint)
            .field("region", &self.region)
            .field("prefix", &self.prefix)
            .field("access_key_id", &self.access_key_id.as_ref().map(|_| "…"))
            .field(
                "secret_access_key",
                &self.secret_access_key.as_ref().map(|_| "…"),
            )
            .field("allow_http", &self.allow_http)
            .field("timeout", &self.timeout)
            .finish()
    }
}

/// What a store holds: objects and their bytes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Usage {
    pub objects: u64,
    pub bytes: u64,
}

/// Blocks as objects: `<prefix>/<aa>/<sha256(id) in hex>`, over any
/// [`ObjectStore`]. A `PUT` replaces an object whole, so a failed or
/// interrupted upload never leaves a partial block under its name.
#[derive(Debug, Clone)]
pub struct ObjectBlobs {
    store: Arc<dyn ObjectStore>,
    prefix: Path,
}

impl ObjectBlobs {
    pub fn new(store: Arc<dyn ObjectStore>, prefix: &str) -> Self {
        Self {
            store,
            prefix: Path::from(prefix),
        }
    }

    /// An S3 bucket. Retries transient failures (5xx, timeouts, broken
    /// connections) with backoff for up to a minute per operation.
    pub fn s3(settings: &S3Settings) -> Result<Self> {
        // `allow_http` lives in the client options, so it is set on them:
        // `with_allow_http` before `with_client_options` would be undone.
        let mut builder = AmazonS3Builder::from_env()
            .with_bucket_name(&settings.bucket)
            .with_client_options(
                ClientOptions::new()
                    .with_timeout(settings.timeout)
                    .with_connect_timeout(Duration::from_secs(10))
                    .with_allow_http(settings.allow_http),
            )
            .with_retry(RetryConfig {
                backoff: BackoffConfig::default(),
                max_retries: 5,
                retry_timeout: Duration::from_secs(60),
            });
        if let Some(endpoint) = &settings.endpoint {
            builder = builder
                .with_endpoint(endpoint)
                .with_virtual_hosted_style_request(false);
        }
        if let Some(region) = &settings.region {
            builder = builder.with_region(region);
        }
        if let Some(key) = &settings.access_key_id {
            builder = builder.with_access_key_id(key);
        }
        if let Some(secret) = &settings.secret_access_key {
            builder = builder.with_secret_access_key(secret);
        }
        let store = builder.build().map_err(Error::internal)?;
        Ok(Self::new(Arc::new(store), &settings.prefix))
    }

    /// Fail early if the bucket cannot be listed: wrong endpoint, bucket or
    /// credentials. Meant for startup, so a misconfigured server does not
    /// come up and then fail its first upload.
    pub async fn check(&self) -> Result<()> {
        self.store
            .list_with_delimiter(Some(&self.prefix))
            .await
            .map(|_| ())
            .map_err(Error::internal)
    }

    /// Count the objects under the prefix and their bytes. Lists the whole
    /// prefix, so it is for diagnostics, not for request paths.
    pub async fn usage(&self) -> Result<Usage> {
        self.store
            .list(Some(&self.prefix))
            .try_fold(Usage::default(), |usage, meta| async move {
                Ok(Usage {
                    objects: usage.objects + 1,
                    bytes: usage.bytes + meta.size,
                })
            })
            .await
            .map_err(Error::internal)
    }

    fn key(&self, id: &BlockId) -> Path {
        let name = blob_name(id);
        self.prefix.clone().join(&name[..2]).join(name)
    }
}

#[async_trait]
impl BlobStore for ObjectBlobs {
    async fn put(&self, id: &BlockId, data: Bytes) -> Result<()> {
        self.store
            .put(&self.key(id), PutPayload::from_bytes(data))
            .await
            .map(|_| ())
            .map_err(Error::internal)
    }

    async fn get(&self, id: &BlockId) -> Result<Option<Bytes>> {
        let result = match self.store.get(&self.key(id)).await {
            Ok(result) => result,
            Err(object_store::Error::NotFound { .. }) => return Ok(None),
            Err(error) => return Err(Error::internal(error)),
        };
        result.bytes().await.map(Some).map_err(Error::internal)
    }

    /// S3 deletes are idempotent and do not say whether the object existed,
    /// so this asks first. A concurrent delete in between is harmless.
    async fn delete(&self, id: &BlockId) -> Result<bool> {
        let key = self.key(id);
        match self.store.head(&key).await {
            Ok(_) => {}
            Err(object_store::Error::NotFound { .. }) => return Ok(false),
            Err(error) => return Err(Error::internal(error)),
        }
        match self.store.delete(&key).await {
            Ok(()) | Err(object_store::Error::NotFound { .. }) => Ok(true),
            Err(error) => Err(Error::internal(error)),
        }
    }
}

#[cfg(test)]
mod tests {
    use object_store::memory::InMemory;

    use super::*;
    use crate::tests::round_trip;

    #[tokio::test]
    async fn objects_round_trip() {
        round_trip(&ObjectBlobs::new(Arc::new(InMemory::new()), "blocks")).await;
    }

    #[tokio::test]
    async fn object_names_hide_block_ids_and_usage_counts_them() {
        let store = Arc::new(InMemory::new());
        let blobs = ObjectBlobs::new(store.clone(), "psh/blocks");
        let id = BlockId::generate();
        blobs.put(&id, Bytes::from_static(b"data")).await.unwrap();
        blobs
            .put(&BlockId::generate(), Bytes::from_static(b"more"))
            .await
            .unwrap();

        let names: Vec<String> = store
            .list(None)
            .map_ok(|meta| meta.location.to_string())
            .try_collect()
            .await
            .unwrap();
        assert_eq!(names.len(), 2);
        assert!(names.iter().all(|n| n.starts_with("psh/blocks/")));
        assert!(names.iter().all(|n| !n.contains(id.as_str())));
        assert_eq!(
            blobs.usage().await.unwrap(),
            Usage {
                objects: 2,
                bytes: 8
            }
        );
        blobs.check().await.unwrap();
    }

    #[test]
    fn settings_never_print_credentials() {
        let settings = S3Settings {
            bucket: "b".into(),
            access_key_id: Some("AKIAEXAMPLE".into()),
            secret_access_key: Some("very-secret".into()),
            ..S3Settings::default()
        };
        let printed = format!("{settings:?}");
        assert!(!printed.contains("very-secret"));
        assert!(!printed.contains("AKIAEXAMPLE"));
    }

    /// Against a real bucket: set `PSH_TEST_S3_BUCKET`, plus
    /// `PSH_TEST_S3_ENDPOINT` for MinIO and the like, and `AWS_*`
    /// credentials.
    #[tokio::test]
    #[ignore = "needs an S3 bucket; see the doc comment"]
    async fn a_real_bucket_round_trips() {
        let settings = S3Settings {
            bucket: std::env::var("PSH_TEST_S3_BUCKET").unwrap(),
            endpoint: std::env::var("PSH_TEST_S3_ENDPOINT").ok(),
            allow_http: true,
            prefix: format!("psh-test-{}", hex::encode(psh_domain::ids::random_bytes(4))),
            timeout: Duration::from_secs(30),
            ..S3Settings::default()
        };
        let blobs = ObjectBlobs::s3(&settings).unwrap();
        blobs.check().await.unwrap();
        round_trip(&blobs).await;
        assert_eq!(blobs.usage().await.unwrap(), Usage::default());
    }
}
