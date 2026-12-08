//! Mail: a transfer agent delivers over LMTP, the server encrypts each
//! message to its recipient, and the recipient reads it through `axion/v1/mail`
//! with the address key the SDK unlocks.

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use proton_drive_rs::proton_sdk::api::ResponseCode;
use proton_drive_rs::proton_sdk::error::ProtonError;
use psh_conformance::Instance;
use psh_server::server;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;

const PASSWORD: &str = "correct horse battery staple";

const MESSAGE: &str = "From: Erin <erin@example.org>\r\n\
To: alice@conformance.test\r\n\
Subject: Lunch\r\n\
Message-ID: <lunch@example.org>\r\n\
\r\n\
Noon at the usual place?\r\n\
..and bring the map.\r\n";

/// Send one message over LMTP; the replies after `DATA`, one per recipient.
async fn deliver(addr: std::net::SocketAddr, recipients: &[&str]) -> Vec<String> {
    let stream = TcpStream::connect(addr).await.unwrap();
    let (read, mut write) = stream.into_split();
    let mut lines = BufReader::new(read).lines();
    let mut next = async || lines.next_line().await.unwrap().unwrap();
    assert!(next().await.starts_with("220 "));
    write.write_all(b"LHLO mta.test\r\n").await.unwrap();
    while next().await.starts_with("250-") {}
    write
        .write_all(b"MAIL FROM:<erin@example.org>\r\n")
        .await
        .unwrap();
    assert!(next().await.starts_with("250"));
    let mut accepted = 0;
    for recipient in recipients {
        write
            .write_all(format!("RCPT TO:<{recipient}>\r\n").as_bytes())
            .await
            .unwrap();
        if next().await.starts_with("250") {
            accepted += 1;
        }
    }
    write.write_all(b"DATA\r\n").await.unwrap();
    let mut replies = Vec::new();
    if !next().await.starts_with("354") {
        return replies;
    }
    let stuffed = MESSAGE.replace("\r\n.", "\r\n..");
    write.write_all(stuffed.as_bytes()).await.unwrap();
    write.write_all(b".\r\n").await.unwrap();
    for _ in 0..accepted {
        replies.push(next().await);
    }
    write.write_all(b"QUIT\r\n").await.unwrap();
    replies
}

fn api_code<T>(result: &Result<T, ProtonError>) -> Option<ResponseCode> {
    match result {
        Err(ProtonError::Api(error)) => Some(error.code),
        _ => None,
    }
}

#[tokio::test]
async fn delivered_mail_is_encrypted_to_the_recipient() {
    let instance = Instance::start().await;
    instance.create_user("alice", PASSWORD).await;
    instance.create_user("bob", PASSWORD).await;
    let lmtp = server::spawn_lmtp(
        &instance.services,
        "127.0.0.1:0".parse().unwrap(),
        "mx.test",
    )
    .await
    .unwrap();

    let replies = deliver(
        lmtp.addr,
        &["Alice@conformance.test", "nobody@conformance.test"],
    )
    .await;
    assert_eq!(replies, vec!["250 2.0.0 Delivered".to_owned()]);

    // What the server stored holds none of the plain text.
    let unlocked = instance.sign_in("alice", PASSWORD).await;
    let session = &unlocked.session;
    let capabilities: Value = session.http().get("axion/v1/capabilities").await.unwrap();
    assert!(
        capabilities["Features"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f == "x.mail")
    );

    let boxes: Value = session.http().get("axion/v1/mail/mailboxes").await.unwrap();
    assert_eq!(
        boxes["Mailboxes"][0],
        json!({"Mailbox": 0, "Total": 1, "Unread": 1})
    );
    let listed: Value = session
        .http()
        .get("axion/v1/mail/messages?Mailbox=0&PageSize=10")
        .await
        .unwrap();
    let message = &listed["Messages"][0];
    let id = message["ID"].as_str().unwrap().to_owned();
    let header = message["Header"].as_str().unwrap();
    assert!(!header.contains("Lunch"));
    let body: Value = session
        .http()
        .get(&format!("axion/v1/mail/messages/{id}/body"))
        .await
        .unwrap();
    let body = BASE64.decode(body["Data"].as_str().unwrap()).unwrap();
    assert!(!body.windows(4).any(|w| w == b"Noon"));

    // The address key the SDK unlocks opens both.
    let account = proton_sdk::account::AccountClient::with_key_passphrases(
        session,
        unlocked.key_passphrases.clone(),
    );
    let address = account.default_address().await.unwrap();
    assert_eq!(message["AddressID"], address.id.as_str());
    let keys = account.address_private_keys(&address.id).await.unwrap();
    let summary: Value =
        serde_json::from_slice(&keys[0].decrypt_armored_message(header).unwrap()).unwrap();
    assert_eq!(summary["Subject"], "Lunch");
    assert_eq!(summary["From"][0]["Address"], "erin@example.org");
    assert_eq!(summary["MessageID"], "lunch@example.org");
    assert_eq!(
        keys[0].decrypt_binary_message(&body).unwrap(),
        MESSAGE.as_bytes()
    );

    // Read and archived, then deleted.
    let updated: Value = session
        .http()
        .put(
            &format!("axion/v1/mail/messages/{id}"),
            &json!({"Mailbox": 1, "Seen": true}),
        )
        .await
        .unwrap();
    assert_eq!(updated["Message"]["Mailbox"], 1);
    assert_eq!(updated["Message"]["Seen"], true);
    let boxes: Value = session.http().get("axion/v1/mail/mailboxes").await.unwrap();
    assert_eq!(
        boxes["Mailboxes"][1],
        json!({"Mailbox": 1, "Total": 1, "Unread": 0})
    );

    // Bob sees none of it.
    let bob = instance.sign_in("bob", PASSWORD).await.session;
    let probe: Result<Value, _> = bob
        .http()
        .get(&format!("axion/v1/mail/messages/{id}"))
        .await;
    assert_eq!(api_code(&probe), Some(ResponseCode::DoesNotExist));

    let _: Value = session
        .http()
        .delete(&format!("axion/v1/mail/messages/{id}"))
        .await
        .unwrap();
    let gone: Result<Value, _> = session
        .http()
        .get(&format!("axion/v1/mail/messages/{id}"))
        .await;
    assert_eq!(api_code(&gone), Some(ResponseCode::DoesNotExist));
    lmtp.stop().await.unwrap();
}

#[tokio::test]
async fn mail_counts_against_the_quota() {
    let instance = Instance::start().await;
    instance.create_user_with_quota("alice", PASSWORD, 1).await;
    let lmtp = server::spawn_lmtp(
        &instance.services,
        "127.0.0.1:0".parse().unwrap(),
        "mx.test",
    )
    .await
    .unwrap();
    let replies = deliver(lmtp.addr, &["alice@conformance.test"]).await;
    assert_eq!(replies, vec!["552 5.2.2 Mailbox full".to_owned()]);
    lmtp.stop().await.unwrap();
}
