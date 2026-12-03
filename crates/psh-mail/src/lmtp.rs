//! An LMTP listener (RFC 2033) for the mail transfer agent in front of the
//! server.
//!
//! LMTP is SMTP without queueing: the agent hands over a message and gets
//! one reply per recipient, so a refused or failed delivery stays the
//! agent's to retry or bounce. The listener refuses recipients the server
//! does not host at `RCPT TO`, before any data is sent.
//!
//! It speaks plain LMTP and authenticates no one: bind it to loopback or a
//! private network that only the transfer agent reaches.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use psh_domain::Error;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;

/// Most recipients per message.
const MAX_RECIPIENTS: usize = 100;
/// Longest command line, in bytes (RFC 5321 allows 512; leave room for
/// parameters).
const MAX_LINE: usize = 4096;
/// How long a connection may sit idle between commands.
const IDLE_TIMEOUT: Duration = Duration::from_secs(300);

/// Where accepted mail goes: the domain's mail service, behind a trait so
/// the protocol can be tested on its own.
#[async_trait]
pub trait Delivery: Send + Sync + 'static {
    /// Whether `recipient` is hosted here.
    async fn accepts(&self, recipient: &str) -> psh_domain::Result<bool>;
    /// Deliver `raw` to `recipient`.
    async fn deliver(&self, recipient: &str, raw: Bytes) -> psh_domain::Result<()>;
    /// Largest message accepted, in bytes.
    fn max_size(&self) -> usize;
}

#[async_trait]
impl Delivery for psh_domain::services::mail::MailService {
    async fn accepts(&self, recipient: &str) -> psh_domain::Result<bool> {
        psh_domain::services::mail::MailService::accepts(self, recipient).await
    }
    async fn deliver(&self, recipient: &str, raw: Bytes) -> psh_domain::Result<()> {
        psh_domain::services::mail::MailService::deliver(self, recipient, raw)
            .await
            .map(drop)
    }
    fn max_size(&self) -> usize {
        psh_domain::services::mail::MailService::max_size(self)
    }
}

/// The listener.
#[derive(Debug)]
pub struct Lmtp<D> {
    delivery: Arc<D>,
    /// Name in the greeting.
    hostname: Arc<str>,
}

impl<D> Clone for Lmtp<D> {
    fn clone(&self) -> Self {
        Self {
            delivery: self.delivery.clone(),
            hostname: self.hostname.clone(),
        }
    }
}

impl<D: Delivery> Lmtp<D> {
    pub fn new(delivery: D, hostname: impl Into<Arc<str>>) -> Self {
        Self {
            delivery: Arc::new(delivery),
            hostname: hostname.into(),
        }
    }

    /// Accept connections until `stopped` changes.
    pub async fn serve(
        self,
        listener: TcpListener,
        mut stopped: tokio::sync::watch::Receiver<bool>,
    ) -> std::io::Result<()> {
        loop {
            tokio::select! {
                accepted = listener.accept() => {
                    let (stream, peer) = match accepted {
                        Ok(accepted) => accepted,
                        Err(error) => {
                            tracing::warn!(%error, "lmtp accept failed");
                            continue;
                        }
                    };
                    let server = self.clone();
                    tokio::spawn(async move {
                        if let Err(error) = server.session(stream, peer).await {
                            tracing::debug!(%error, "lmtp session ended");
                        }
                    });
                }
                _ = stopped.changed() => return Ok(()),
            }
        }
    }

    /// One connection.
    pub async fn session<S: AsyncRead + AsyncWrite + Unpin>(
        &self,
        stream: S,
        _peer: SocketAddr,
    ) -> std::io::Result<()> {
        let (read, mut write) = tokio::io::split(stream);
        let mut read = BufReader::new(read);
        reply(&mut write, &format!("220 {} LMTP ready", self.hostname)).await?;
        let mut greeted = false;
        let mut from: Option<String> = None;
        let mut recipients: Vec<String> = Vec::new();
        loop {
            let Some(line) = read_line(&mut read).await? else {
                return Ok(());
            };
            let upper = line.to_ascii_uppercase();
            let verb = upper.split_whitespace().next().unwrap_or("");
            match verb {
                "LHLO" => {
                    greeted = true;
                    from = None;
                    recipients.clear();
                    let size = self.delivery.max_size();
                    reply(
                        &mut write,
                        &format!(
                            "250-{}\r\n250-PIPELINING\r\n250-8BITMIME\r\n250-ENHANCEDSTATUSCODES\r\n250 SIZE {size}",
                            self.hostname
                        ),
                    )
                    .await?;
                }
                "HELO" | "EHLO" => {
                    reply(&mut write, "500 5.5.1 This is LMTP: use LHLO").await?;
                }
                "MAIL" if !greeted => {
                    reply(&mut write, "503 5.5.1 Send LHLO first").await?;
                }
                "MAIL" => {
                    let Some(path) = path_after(&line, "MAIL FROM:") else {
                        reply(&mut write, "501 5.5.4 Syntax: MAIL FROM:<address>").await?;
                        continue;
                    };
                    if from.is_some() {
                        reply(&mut write, "503 5.5.1 Nested MAIL command").await?;
                        continue;
                    }
                    if let Some(size) = size_parameter(&line)
                        && size > self.delivery.max_size()
                    {
                        reply(&mut write, "552 5.3.4 Message too big").await?;
                        continue;
                    }
                    from = Some(path);
                    recipients.clear();
                    reply(&mut write, "250 2.1.0 OK").await?;
                }
                "RCPT" => {
                    if from.is_none() {
                        reply(&mut write, "503 5.5.1 Send MAIL first").await?;
                        continue;
                    }
                    let Some(path) = path_after(&line, "RCPT TO:") else {
                        reply(&mut write, "501 5.5.4 Syntax: RCPT TO:<address>").await?;
                        continue;
                    };
                    if recipients.len() >= MAX_RECIPIENTS {
                        reply(&mut write, "452 4.5.3 Too many recipients").await?;
                        continue;
                    }
                    match self.delivery.accepts(&path).await {
                        Ok(true) => {
                            recipients.push(path);
                            reply(&mut write, "250 2.1.5 OK").await?;
                        }
                        Ok(false) => {
                            reply(&mut write, "550 5.1.1 No such user here").await?;
                        }
                        Err(error) => {
                            tracing::warn!(%error, "lmtp recipient check failed");
                            reply(&mut write, "451 4.3.0 Temporary failure").await?;
                        }
                    }
                }
                "DATA" => {
                    if recipients.is_empty() {
                        reply(&mut write, "503 5.5.1 No valid recipients").await?;
                        continue;
                    }
                    reply(&mut write, "354 Send the message, end with <CRLF>.<CRLF>").await?;
                    let data = read_data(&mut read, self.delivery.max_size()).await?;
                    from = None;
                    let recipients = std::mem::take(&mut recipients);
                    let Some(data) = data else {
                        for _ in &recipients {
                            reply(&mut write, "552 5.3.4 Message too big").await?;
                        }
                        continue;
                    };
                    let data = Bytes::from(data);
                    // One reply per accepted recipient, in order.
                    for recipient in &recipients {
                        let status = match self.delivery.deliver(recipient, data.clone()).await {
                            Ok(()) => "250 2.0.0 Delivered",
                            Err(Error::QuotaExceeded) => "552 5.2.2 Mailbox full",
                            Err(Error::NotFound(_)) => "550 5.1.1 No such user here",
                            Err(Error::InvalidValue(_)) => "554 5.6.0 Message refused",
                            Err(error) => {
                                tracing::warn!(%error, "lmtp delivery failed");
                                "451 4.3.0 Temporary failure"
                            }
                        };
                        reply(&mut write, status).await?;
                    }
                }
                "RSET" => {
                    from = None;
                    recipients.clear();
                    reply(&mut write, "250 2.0.0 OK").await?;
                }
                "NOOP" => reply(&mut write, "250 2.0.0 OK").await?,
                "QUIT" => {
                    reply(&mut write, "221 2.0.0 Bye").await?;
                    return Ok(());
                }
                "VRFY" => reply(&mut write, "252 2.1.5 Send some mail").await?,
                _ => reply(&mut write, "500 5.5.2 Command not recognized").await?,
            }
        }
    }
}

async fn reply<W: AsyncWrite + Unpin>(write: &mut W, text: &str) -> std::io::Result<()> {
    write.write_all(text.as_bytes()).await?;
    write.write_all(b"\r\n").await?;
    write.flush().await
}

/// One command line without its line ending, `None` at the end of the
/// stream. An idle or overlong line ends the session.
async fn read_line<R: AsyncBufReadExt + Unpin>(read: &mut R) -> std::io::Result<Option<String>> {
    let mut line = Vec::new();
    let mut limited = AsyncReadExt::take(&mut *read, MAX_LINE as u64 + 2);
    let n = tokio::time::timeout(IDLE_TIMEOUT, limited.read_until(b'\n', &mut line))
        .await
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::TimedOut, "idle"))??;
    if n == 0 {
        return Ok(None);
    }
    if !line.ends_with(b"\n") {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "command line too long",
        ));
    }
    while line.last().is_some_and(|b| *b == b'\n' || *b == b'\r') {
        line.pop();
    }
    Ok(Some(String::from_utf8_lossy(&line).into_owned()))
}

/// The message up to `<CRLF>.<CRLF>`, with dot-stuffing removed and line
/// endings kept. `None` when it was longer than `max` (the rest is read
/// and dropped, so the session stays in step).
async fn read_data<R: AsyncBufReadExt + Unpin>(
    read: &mut R,
    max: usize,
) -> std::io::Result<Option<Vec<u8>>> {
    let mut data = Vec::new();
    let mut too_big = false;
    let mut line = Vec::new();
    loop {
        line.clear();
        let n = tokio::time::timeout(IDLE_TIMEOUT, read.read_until(b'\n', &mut line))
            .await
            .map_err(|_| std::io::Error::new(std::io::ErrorKind::TimedOut, "idle"))??;
        if n == 0 {
            return Err(std::io::ErrorKind::UnexpectedEof.into());
        }
        if line == b".\r\n" || line == b".\n" {
            break;
        }
        let content = if line.starts_with(b".") {
            &line[1..]
        } else {
            &line[..]
        };
        if too_big || data.len() + content.len() > max {
            too_big = true;
            data.clear();
            continue;
        }
        data.extend_from_slice(content);
    }
    Ok((!too_big).then_some(data))
}

/// The address in `MAIL FROM:<a>` or `RCPT TO:<a>`, `prefix` matched
/// without case. The null path `<>` is an empty string.
fn path_after(line: &str, prefix: &str) -> Option<String> {
    let head = line.get(..prefix.len())?;
    if !head.eq_ignore_ascii_case(prefix) {
        return None;
    }
    let rest = line[prefix.len()..].trim_start();
    let rest = rest.strip_prefix('<')?;
    let end = rest.find('>')?;
    Some(rest[..end].trim().to_owned())
}

/// The `SIZE=` parameter of `MAIL FROM`.
fn size_parameter(line: &str) -> Option<usize> {
    line.split_whitespace().skip(2).find_map(|param| {
        let (key, value) = param.split_once('=')?;
        key.eq_ignore_ascii_case("SIZE")
            .then(|| value.parse().ok())?
    })
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;

    #[derive(Default)]
    struct Recorder(Mutex<Vec<(String, Vec<u8>)>>);

    #[async_trait]
    impl Delivery for Arc<Recorder> {
        async fn accepts(&self, recipient: &str) -> psh_domain::Result<bool> {
            Ok(recipient.ends_with("@example.test"))
        }
        async fn deliver(&self, recipient: &str, raw: Bytes) -> psh_domain::Result<()> {
            if recipient.to_lowercase().starts_with("full") {
                return Err(Error::QuotaExceeded);
            }
            self.0
                .lock()
                .unwrap()
                .push((recipient.to_owned(), raw.to_vec()));
            Ok(())
        }
        fn max_size(&self) -> usize {
            64
        }
    }

    async fn talk(script: &str) -> (String, Arc<Recorder>) {
        let recorder = Arc::new(Recorder::default());
        let lmtp = Lmtp::new(recorder.clone(), "mx.example.test");
        let (client, server) = tokio::io::duplex(1 << 16);
        let task =
            tokio::spawn(async move { lmtp.session(server, "127.0.0.1:1".parse().unwrap()).await });
        let (mut read, mut write) = tokio::io::split(client);
        write.write_all(script.as_bytes()).await.unwrap();
        let mut out = String::new();
        read.read_to_string(&mut out).await.unwrap();
        task.await.unwrap().unwrap();
        (out, recorder)
    }

    #[tokio::test]
    async fn delivers_to_each_recipient_with_one_reply_each() {
        let (out, recorder) = talk(
            "LHLO mta\r\nMAIL FROM:<a@example.org> SIZE=20\r\n\
             RCPT TO:<carol@example.test>\r\nRCPT TO:<x@elsewhere.org>\r\n\
             RCPT TO:<Full@example.test>\r\nDATA\r\n\
             Subject: hi\r\n\r\n..dot\r\n.\r\nQUIT\r\n",
        )
        .await;
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(lines[0], "220 mx.example.test LMTP ready");
        assert!(lines.contains(&"250 SIZE 64"));
        assert!(lines.contains(&"550 5.1.1 No such user here"));
        let data = lines.iter().position(|l| l.starts_with("354")).unwrap();
        assert_eq!(lines[data + 1], "250 2.0.0 Delivered");
        assert_eq!(lines[data + 2], "552 5.2.2 Mailbox full");
        assert_eq!(lines[data + 3], "221 2.0.0 Bye");
        let delivered = recorder.0.lock().unwrap();
        assert_eq!(delivered.len(), 1);
        assert_eq!(delivered[0].0, "carol@example.test");
        assert_eq!(delivered[0].1, b"Subject: hi\r\n\r\n.dot\r\n");
    }

    #[tokio::test]
    async fn refuses_out_of_order_and_oversized_mail() {
        let big = "x".repeat(100);
        let (out, recorder) = talk(&format!(
            "MAIL FROM:<>\r\nLHLO mta\r\nRCPT TO:<c@example.test>\r\n\
             MAIL FROM:<> SIZE=1000\r\nMAIL FROM:<>\r\nDATA\r\n\
             RCPT TO:<c@example.test>\r\nDATA\r\n{big}\r\n.\r\nNOOP\r\nQUIT\r\n"
        ))
        .await;
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(lines[1], "503 5.5.1 Send LHLO first");
        assert_eq!(lines[7], "503 5.5.1 Send MAIL first");
        assert_eq!(lines[8], "552 5.3.4 Message too big");
        assert_eq!(lines[9], "250 2.1.0 OK");
        assert_eq!(lines[10], "503 5.5.1 No valid recipients");
        assert_eq!(lines[11], "250 2.1.5 OK");
        assert!(lines[12].starts_with("354"));
        assert_eq!(lines[13], "552 5.3.4 Message too big");
        assert_eq!(lines[14], "250 2.0.0 OK");
        assert!(recorder.0.lock().unwrap().is_empty());
    }

    #[test]
    fn parses_paths_and_sizes() {
        assert_eq!(
            path_after("mail from:<a@b>", "MAIL FROM:").as_deref(),
            Some("a@b")
        );
        assert_eq!(
            path_after("MAIL FROM: <>", "MAIL FROM:").as_deref(),
            Some("")
        );
        assert_eq!(path_after("MAIL FROM:a@b", "MAIL FROM:"), None);
        assert_eq!(
            size_parameter("MAIL FROM:<a> BODY=8BITMIME SIZE=42"),
            Some(42)
        );
        assert_eq!(size_parameter("MAIL FROM:<a>"), None);
    }
}
