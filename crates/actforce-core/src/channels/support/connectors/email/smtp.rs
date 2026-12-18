//! SMTP delivery with the thread headers that keep mail clients threading.

use lettre::message::header::{HeaderName, HeaderValue};
use lettre::message::{Mailbox, Message};
use lettre::transport::smtp::authentication::Credentials;
use lettre::{AsyncSmtpTransport, AsyncTransport, Tokio1Executor};

use crate::channels::support::connectors::email::config::{EmailConfig, EmailSecrets, TlsMode};
use crate::channels::support::connectors::email::imap::install_provider;
use crate::channels::support::connectors::{ConnectorError, Outbound, Receipt};

fn header(name: &'static str, value: String) -> HeaderValue {
    HeaderValue::new(HeaderName::new_from_ascii_str(name), value)
}

fn reply_subject(subject: Option<&str>) -> String {
    let subject = subject.map(str::trim).unwrap_or("").to_string();
    if subject.is_empty() {
        return "Re: (no subject)".to_string();
    }
    let lower = subject.to_ascii_lowercase();
    if lower.starts_with("re:") || subject.starts_with("回复:") || subject.starts_with("答复:") {
        subject
    } else {
        format!("Re: {subject}")
    }
}

fn angle(id: &str) -> String {
    let trimmed = id.trim();
    if trimmed.starts_with('<') {
        trimmed.to_string()
    } else {
        format!("<{trimmed}>")
    }
}

fn transport(
    config: &EmailConfig,
    secrets: &EmailSecrets,
) -> Result<AsyncSmtpTransport<Tokio1Executor>, ConnectorError> {
    let password = secrets.smtp_password()?;
    let credentials = Credentials::new(config.username.trim().to_string(), password.to_string());
    let builder = match config.smtp_tls() {
        TlsMode::Implicit => AsyncSmtpTransport::<Tokio1Executor>::relay(&config.smtp_host),
        TlsMode::StartTls => AsyncSmtpTransport::<Tokio1Executor>::starttls_relay(&config.smtp_host),
    }
    .map_err(|error| ConnectorError::Network(format!("SMTP relay config: {error}")))?
    .port(config.smtp_port())
    .credentials(credentials);
    Ok(builder.build())
}

/// Probe SMTP connectivity and authentication without sending a message.
pub async fn test_connection(
    config: &EmailConfig,
    secrets: &EmailSecrets,
) -> Result<(), ConnectorError> {
    install_provider();
    let transport = transport(config, secrets)?;
    let connected = transport
        .test_connection()
        .await
        .map_err(|error| ConnectorError::Network(format!("SMTP connection failed: {error}")))?;
    if connected {
        Ok(())
    } else {
        Err(ConnectorError::Network("SMTP connection was closed".to_string()))
    }
}

/// Send one message. `From` must be the connector's verified sender address.
pub async fn send(
    config: &EmailConfig,
    secrets: &EmailSecrets,
    out: &Outbound,
) -> Result<Receipt, ConnectorError> {
    install_provider();
    if !out.attachments.is_empty() {
        return Err(ConnectorError::Fatal(
            "outbound attachments are not implemented yet".to_string(),
        ));
    }

    let from: Mailbox = config
        .from_address
        .trim()
        .parse()
        .map_err(|_| ConnectorError::Config("invalid_from_address".to_string()))?;
    let to: Mailbox = out
        .to
        .trim()
        .parse()
        .map_err(|_| ConnectorError::Config("invalid recipient address".to_string()))?;

    let mut builder = Message::builder()
        .from(from)
        .to(to)
        .subject(reply_subject(out.subject.as_deref()));

    if let Some(message_id) = out.message_id.as_deref() {
        builder = builder.message_id(Some(angle(message_id)));
    }
    if let Some(in_reply_to) = out.in_reply_to.as_deref() {
        builder = builder.in_reply_to(angle(in_reply_to));
    }
    if !out.references.is_empty() {
        let references = out
            .references
            .iter()
            .map(|id| angle(id))
            .collect::<Vec<_>>()
            .join(" ");
        builder = builder.references(references);
    }
    if let Some(case_id) = out.case_id.as_deref() {
        builder = builder.raw_header(header("X-ActForce-Case", case_id.to_string()));
    }
    if out.auto_reply {
        builder = builder.raw_header(header("Auto-Submitted", "auto-replied".to_string()));
    }

    let message = builder
        .body(out.body.clone())
        .map_err(|error| ConnectorError::Fatal(format!("cannot build message: {error}")))?;

    transport(config, secrets)?
        .send(message)
        .await
        .map_err(|error| ConnectorError::Network(format!("SMTP send failed: {error}")))?;

    Ok(Receipt {
        external_id: out.message_id.clone(),
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn reply_subject_does_not_stack_prefixes() {
        use super::reply_subject;
        assert_eq!(reply_subject(Some("订单问题")), "Re: 订单问题");
        assert_eq!(reply_subject(Some("Re: 订单问题")), "Re: 订单问题");
        assert_eq!(reply_subject(Some("re: x")), "re: x");
        assert_eq!(reply_subject(Some("回复: x")), "回复: x");
        assert_eq!(reply_subject(None), "Re: (no subject)");
    }
}
