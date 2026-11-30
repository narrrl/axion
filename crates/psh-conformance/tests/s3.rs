//! Block payloads in an S3-compatible bucket: the SDK uploads, downloads and
//! deletes files exactly as with the filesystem store.
//!
//! Needs a bucket, so it is ignored by default. Set `PSH_TEST_S3_BUCKET`,
//! `PSH_TEST_S3_ENDPOINT` for MinIO, Garage, SeaweedFS and the like, and
//! `AWS_ACCESS_KEY_ID` / `AWS_SECRET_ACCESS_KEY` / `AWS_REGION`, then run
//! `cargo test -p psh-conformance --test s3 -- --ignored`.

use std::time::Duration;

use psh_conformance::Instance;
use psh_server::config::{Config, S3Config};

const PASSWORD: &str = "correct horse battery staple";

#[tokio::test]
#[ignore = "needs an S3 bucket; see the module comment"]
async fn files_round_trip_through_a_bucket() {
    let mut config = Config::default();
    config.storage.s3 = Some(S3Config {
        bucket: std::env::var("PSH_TEST_S3_BUCKET").unwrap(),
        endpoint: std::env::var("PSH_TEST_S3_ENDPOINT").ok(),
        region: None,
        prefix: psh_domain::ids::random_bytes(4)
            .iter()
            .fold("psh-conformance-".to_owned(), |name, b| {
                format!("{name}{b:02x}")
            }),
        access_key_id: None,
        secret_access_key: None,
        allow_http: true,
        timeout: Duration::from_secs(30),
    });
    let instance = Instance::start_with(config).await;
    instance.create_user("alice", PASSWORD).await;
    let drive = instance.drive("alice", PASSWORD).await;
    let root = drive.get_my_files_folder().await.unwrap();

    // Several blocks, so block upload and download both run.
    let data: Vec<u8> = (0..9_000_000u32).map(|i| (i % 251) as u8).collect();
    let file = drive
        .upload_file(&root.uid, "video.bin", "application/octet-stream", &data)
        .await
        .unwrap();
    assert_eq!(drive.download_file(&file).await.unwrap(), data);

    for (_, outcome) in drive
        .trash_nodes(std::slice::from_ref(&file))
        .await
        .unwrap()
    {
        outcome.unwrap();
    }
    drive.empty_trash().await.unwrap();
    // The sweeper deletes the payloads from the bucket.
    let mut swept = 0;
    while let Ok(n) = instance.services.files.sweep_orphans().await {
        if n == 0 {
            break;
        }
        swept += n;
    }
    assert!(swept >= 3, "swept {swept} payloads");
}
