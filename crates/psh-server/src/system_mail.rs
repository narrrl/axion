//! Authenticated outbound submission for operator-issued system messages.
use crate::config::{SmtpConfig, SubmissionTls};
use anyhow::{Context, Result, ensure};
use lettre::message::Mailbox;
use lettre::transport::smtp::authentication::Credentials;
use lettre::{Message, SmtpTransport, Transport};
use zeroize::Zeroizing;

pub struct Submission {
    smtp: SmtpTransport,
    from: Mailbox,
    recipient: Mailbox,
}

impl std::fmt::Debug for Submission {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Submission").finish_non_exhaustive()
    }
}

impl Submission {
    pub fn new(config: &SmtpConfig, recipient: &str) -> Result<Self> {
        let from = config.from.parse().context("Invalid smtp.from")?;
        let recipient = recipient.parse().context("Invalid invite recipient")?;
        let password = Zeroizing::new(
            std::fs::read_to_string(&config.password_file)
                .context("Could not read smtp.password_file")?,
        );
        let password = password.trim_end_matches(['\r', '\n']);
        ensure!(!password.is_empty(), "Empty SMTP password file");
        let builder = match config.tls {
            SubmissionTls::Starttls => SmtpTransport::starttls_relay(&config.host)?,
            SubmissionTls::Implicit => SmtpTransport::relay(&config.host)?,
        };
        let builder = if let Some(port) = config.port {
            builder.port(port)
        } else {
            builder
        };
        let smtp = builder
            .credentials(Credentials::new(config.username.clone(), password.into()))
            .build();
        Ok(Self {
            smtp,
            from,
            recipient,
        })
    }

    pub fn send_invite(self, url: &str) -> Result<()> {
        let message = Message::builder().from(self.from).to(self.recipient)
            .subject("Your Drive invitation")
            .body(format!("You have been invited to create a Drive account. Open this one-time link to choose your username and password.\n\n{url}\n"))?;
        self.smtp.send(&message)?;
        Ok(())
    }
}
