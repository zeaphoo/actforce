//! IMAP polling: TLS only, `UIDVALIDITY` + `last_uid` cursor, `BODY.PEEK[]`.

use std::sync::Arc;

use async_imap::Client;
use futures::TryStreamExt;
use serde_json::{json, Value};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;

use crate::channels::support::connectors::email::config::{EmailConfig, EmailSecrets, TlsMode};
use crate::channels::support::connectors::ConnectorError;

/// Per-connector IMAP cursor, persisted in `connectors.config.cursor`.
#[derive(Debug, Clone, Copy, Default)]
pub struct ImapCursor {
    pub uid_validity: Option<u32>,
    pub last_uid: u32,
}

impl ImapCursor {
    pub fn from_value(value: &Value) -> Self {
        Self {
            uid_validity: value
                .get("uid_validity")
                .and_then(Value::as_u64)
                .map(|value| value as u32),
            last_uid: value.get("last_uid").and_then(Value::as_u64).unwrap_or(0) as u32,
        }
    }

    pub fn to_value(self) -> Value {
        json!({
            "uid_validity": self.uid_validity,
            "last_uid": self.last_uid,
        })
    }
}

#[derive(Debug, Clone)]
pub struct FetchedMail {
    pub uid: u32,
    pub raw: Vec<u8>,
}

const MAX_PER_ROUND: usize = 50;
const RESCAN_ON_RESET: u32 = 200;

pub(crate) fn install_provider() {
    use std::sync::Once;
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let _ = rustls::crypto::ring::default_provider().install_default();
    });
}

fn tls_connector() -> Result<TlsConnector, ConnectorError> {
    install_provider();
    let mut roots = rustls::RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let config = rustls::ClientConfig::builder()
        .with_root_certificates(roots)
        .with_no_client_auth();
    Ok(TlsConnector::from(Arc::new(config)))
}

async fn tls_stream(
    host: &str,
    port: u16,
    stream: TcpStream,
) -> Result<tokio_rustls::client::TlsStream<TcpStream>, ConnectorError> {
    let connector = tls_connector()?;
    let server_name = rustls::pki_types::ServerName::try_from(host.to_string())
        .map_err(|_| ConnectorError::Config(format!("invalid IMAP host name: {host}")))?;
    let stream = connector
        .connect(server_name, stream)
        .await
        .map_err(|error| ConnectorError::Network(format!("IMAP TLS handshake failed: {error}")))?;
    Ok(stream)
}

async fn connect(
    config: &EmailConfig,
) -> Result<Client<tokio_rustls::client::TlsStream<TcpStream>>, ConnectorError> {
    let port = config.imap_port();
    let stream = TcpStream::connect((config.imap_host.as_str(), port))
        .await
        .map_err(|error| {
            ConnectorError::Network(format!("cannot connect to {}:{port}: {error}", config.imap_host))
        })?;
    match config.imap_tls() {
        TlsMode::Implicit => Ok(Client::new(tls_stream(&config.imap_host, port, stream).await?)),
        TlsMode::StartTls => {
            let mut plain = Client::new(stream);
            plain
                .run_command_and_check_ok("STARTTLS", None)
                .await
                .map_err(|error| ConnectorError::Network(format!("IMAP STARTTLS failed: {error}")))?;
            let stream = plain.into_inner();
            Ok(Client::new(tls_stream(&config.imap_host, port, stream).await?))
        }
    }
}

/// Probe the mailbox by connecting, logging in and selecting the mailbox.
/// Does not fetch or modify messages.
pub async fn test_connection(
    config: &EmailConfig,
    secrets: &EmailSecrets,
) -> Result<(), ConnectorError> {
    let password = secrets.imap_password()?;
    let client = connect(config).await?;
    let mut session = client
        .login(config.username.trim(), password)
        .await
        .map_err(|(error, _)| ConnectorError::Auth(format!("IMAP login failed: {error}")))?;
    session
        .select(config.mailbox())
        .await
        .map_err(|error| ConnectorError::Network(format!("IMAP SELECT failed: {error}")))?;
    let _ = session.logout().await;
    Ok(())
}

/// Fetch messages newer than `cursor.last_uid`. Updates the cursor in place.
pub async fn fetch_new(
    config: &EmailConfig,
    secrets: &EmailSecrets,
    cursor: &mut ImapCursor,
) -> Result<Vec<FetchedMail>, ConnectorError> {
    let password = secrets.imap_password()?;
    let client = connect(config).await?;
    let mut session = client
        .login(config.username.trim(), password)
        .await
        .map_err(|(error, _)| ConnectorError::Auth(format!("IMAP login failed: {error}")))?;

    let mailbox = session
        .select(config.mailbox())
        .await
        .map_err(|error| ConnectorError::Network(format!("IMAP SELECT failed: {error}")))?;

    if mailbox.uid_validity != cursor.uid_validity {
        // Server reset UIDs: rescan only the most recent window and rely on
        // `channel_messages.external_id` idempotency for the overlap.
        cursor.uid_validity = mailbox.uid_validity;
        let uid_next = mailbox.uid_next.unwrap_or(1);
        cursor.last_uid = uid_next.saturating_sub(RESCAN_ON_RESET + 1);
    }

    let start = cursor.last_uid.saturating_add(1);
    let range = format!("{start}:*");
    let mut messages = Vec::new();
    {
        let mut stream = session
            .uid_fetch(&range, "(UID BODY.PEEK[])")
            .await
            .map_err(|error| ConnectorError::Network(format!("IMAP FETCH failed: {error}")))?;
        while let Some(fetch) = stream
            .try_next()
            .await
            .map_err(|error| ConnectorError::Network(format!("IMAP FETCH stream: {error}")))?
        {
            if messages.len() >= MAX_PER_ROUND {
                break;
            }
            let Some(uid) = fetch.uid else { continue };
            let Some(body) = fetch.body() else { continue };
            messages.push(FetchedMail {
                uid,
                raw: body.to_vec(),
            });
        }
    }
    let _ = session.logout().await;

    if let Some(last) = messages.last() {
        cursor.last_uid = cursor.last_uid.max(last.uid);
    }
    Ok(messages)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursor_round_trips() {
        let cursor = ImapCursor {
            uid_validity: Some(42),
            last_uid: 7,
        };
        let value = cursor.to_value();
        let parsed = ImapCursor::from_value(&value);
        assert_eq!(parsed.uid_validity, Some(42));
        assert_eq!(parsed.last_uid, 7);
        assert_eq!(ImapCursor::from_value(&json!({})).last_uid, 0);
    }
}
