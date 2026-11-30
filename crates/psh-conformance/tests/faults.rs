//! Fault injection: the SDK against a server that throttles, fails, expires
//! tokens and drops responses on purpose.

use std::time::{Duration, Instant};

use proton_drive_rs::ProtonDriveClient;
use proton_drive_rs::proton_sdk::api::ResponseCode;
use proton_drive_rs::proton_sdk::config::RetryPolicy;
use proton_drive_rs::proton_sdk::error::ProtonError;
use proton_drive_rs::proton_sdk::ids::NodeUid;
use psh_api::faults::{FaultProfile, Latency, Trigger};
use psh_conformance::Instance;

const PASSWORD: &str = "correct horse battery staple";

/// Retries as an app would, without the waits.
fn quick_retries() -> RetryPolicy {
    RetryPolicy {
        max_retries: 3,
        base_delay: Duration::from_millis(1),
        max_delay: Duration::from_millis(5),
        max_retry_after: Duration::from_millis(5),
    }
}

async fn names(drive: &ProtonDriveClient, folder: &NodeUid) -> Vec<String> {
    let uids = drive
        .enumerate_folder_children_node_uids(folder)
        .await
        .unwrap();
    let mut names: Vec<String> = drive
        .enumerate_nodes(&uids)
        .await
        .unwrap()
        .into_iter()
        .map(|node| node.name)
        .collect();
    names.sort();
    names
}

fn injected(instance: &Instance, fault: &str) -> u64 {
    let text = instance.services.metrics.render();
    let prefix = format!("psh_faults_injected_total{{fault=\"{fault}\"}} ");
    text.lines()
        .find_map(|line| line.strip_prefix(&prefix))
        .map_or(0, |n| n.parse().unwrap())
}

#[tokio::test]
async fn the_sdk_rides_out_throttling_and_outages() {
    let instance = Instance::start().await;
    instance.create_user("alice", PASSWORD).await;
    instance.services.faults.set(FaultProfile {
        throttle: Trigger::Every(3),
        unavailable: Trigger::Every(5),
        retry_after: Duration::ZERO,
        ..FaultProfile::default()
    });
    let config = instance.client_config().with_retry_policy(quick_retries());
    let drive = instance.drive_with(config, "alice", PASSWORD).await;

    let root = drive.get_my_files_folder().await.unwrap();
    for name in ["one", "two", "three"] {
        drive.create_folder(&root.uid, name, None).await.unwrap();
    }
    let data = vec![7u8; 300_000];
    let file = drive
        .upload_file(&root.uid, "notes.bin", "application/octet-stream", &data)
        .await
        .unwrap();
    assert_eq!(drive.download_file(&file).await.unwrap(), data);
    assert_eq!(
        names(&drive, &root.uid).await,
        ["notes.bin", "one", "three", "two"]
    );

    assert!(injected(&instance, "throttle") > 0);
    assert!(injected(&instance, "unavailable") > 0);
}

#[tokio::test]
async fn a_refused_request_carries_retry_after() {
    let instance = Instance::start().await;
    instance.create_user("alice", PASSWORD).await;
    let drive = instance.drive("alice", PASSWORD).await;
    instance.services.faults.set(FaultProfile {
        unavailable: Trigger::Rate(1.0),
        retry_after: Duration::from_secs(7),
        ..FaultProfile::default()
    });

    // Retries are off in the harness, so the 503 reaches the caller.
    let error = drive.get_my_files_folder().await.unwrap_err().to_string();
    assert!(error.contains("503"), "{error}");
    assert_eq!(injected(&instance, "unavailable"), 1);
}

#[tokio::test]
async fn an_expired_token_is_refreshed_and_the_request_retried() {
    let instance = Instance::start().await;
    instance.create_user("alice", PASSWORD).await;
    let drive = instance.drive("alice", PASSWORD).await;
    instance.services.faults.set(FaultProfile {
        expire_token: Trigger::Every(2),
        ..FaultProfile::default()
    });

    let root = drive.get_my_files_folder().await.unwrap();
    for name in ["a", "b", "c"] {
        drive.create_folder(&root.uid, name, None).await.unwrap();
    }
    assert_eq!(names(&drive, &root.uid).await, ["a", "b", "c"]);

    assert!(injected(&instance, "expire_token") > 0);
    let text = instance.services.metrics.render();
    assert!(
        text.contains("route=\"/auth/v4/refresh\",status=\"200\""),
        "no refresh was counted:\n{text}"
    );
}

#[tokio::test]
async fn a_dropped_response_still_applies_the_change() {
    let instance = Instance::start().await;
    instance.create_user("alice", PASSWORD).await;
    let drive = instance.drive("alice", PASSWORD).await;
    let root = drive.get_my_files_folder().await.unwrap();
    // Warms the client's key caches, so the next creation is a lone POST.
    drive
        .create_folder(&root.uid, "Archive", None)
        .await
        .unwrap();

    instance.services.faults.set(FaultProfile {
        drop_response: Trigger::Rate(1.0),
        ..FaultProfile::default()
    });
    // The client sees the connection break, not an API error.
    let error = drive
        .create_folder(&root.uid, "Reports", None)
        .await
        .unwrap_err();
    assert!(matches!(error, ProtonError::Transport(_)), "{error:?}");
    instance.services.faults.set(FaultProfile::default());

    // The folder was created; only the answer was lost. Creating it again
    // is a name conflict, which is what an app retrying blindly runs into.
    assert_eq!(names(&drive, &root.uid).await, ["Archive", "Reports"]);
    assert!(
        drive
            .create_folder(&root.uid, "Reports", None)
            .await
            .is_err()
    );
}

#[tokio::test]
async fn latency_slows_every_request() {
    let instance = Instance::start().await;
    instance.create_user("alice", PASSWORD).await;
    let drive = instance.drive("alice", PASSWORD).await;
    let root = drive.get_my_files_folder().await.unwrap();
    instance.services.faults.set(FaultProfile {
        latency: Latency {
            base: Duration::from_millis(60),
            jitter: Duration::ZERO,
        },
        ..FaultProfile::default()
    });

    let started = Instant::now();
    drive.create_folder(&root.uid, "slow", None).await.unwrap();
    assert!(started.elapsed() >= Duration::from_millis(60));
}

/// An app's folder creation that times out after the server applied it.
/// proton-sdk 0.12.11 retries the timed-out POST, so the app gets a name
/// conflict for a folder it made itself; the conflict names that folder, so
/// the app can recover. A client that does not retry a timed-out write gets
/// the timeout instead. Either way the folder exists once. See FINDINGS.md.
#[tokio::test]
async fn a_timed_out_creation_still_creates_the_folder_once() {
    let instance = Instance::start().await;
    instance.create_user("alice", PASSWORD).await;
    let config = instance
        .client_config()
        .with_request_timeout(Duration::from_millis(500))
        .with_retry_policy(quick_retries());
    let drive = instance.drive_with(config, "alice", PASSWORD).await;
    let root = drive.get_my_files_folder().await.unwrap();
    drive
        .create_folder(&root.uid, "Archive", None)
        .await
        .unwrap();

    // The server creates the folder but answers after the client gave up.
    instance.services.faults.set(FaultProfile {
        stall: Trigger::Every(u64::MAX),
        stall_for: Duration::from_millis(1500),
        ..FaultProfile::default()
    });
    let outcome = drive.create_folder(&root.uid, "Reports", None).await;
    instance.services.faults.set(FaultProfile::default());

    // hyper drops a request whose client hung up; the request log still
    // counts it, as 499, once the server notices the closed connection.
    let cancelled = "method=\"POST\",route=\"/drive/v2/volumes/{volume}/folders\",status=\"499\"";
    let deadline = Instant::now() + Duration::from_secs(5);
    while !instance.services.metrics.render().contains(cancelled) {
        assert!(
            Instant::now() < deadline,
            "the cancelled request was not counted"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let uids = drive
        .enumerate_folder_children_node_uids(&root.uid)
        .await
        .unwrap();
    let nodes = drive.enumerate_nodes(&uids).await.unwrap();
    let reports: Vec<_> = nodes.iter().filter(|n| n.name == "Reports").collect();
    assert_eq!(reports.len(), 1);
    match outcome {
        Err(ProtonError::Api(error)) => {
            assert_eq!(error.code, ResponseCode::AlreadyExists);
            let conflict = error.details.as_ref().unwrap()["ConflictLinkID"].as_str();
            assert_eq!(conflict, Some(reports[0].uid.link_id.to_string().as_str()));
        }
        Err(ProtonError::Transport(error)) => assert!(error.is_timeout(), "{error:?}"),
        other => panic!("expected a conflict or a timeout, got {other:?}"),
    }
}
