//! Email connector: IMAP polling in, SMTP sending out.
//!
//! This step provides the configuration contract and connectivity probe;
//! `poll`/`send` land with the mail protocol implementation.

pub mod config;
pub mod imap;
pub mod parse;
pub mod smtp;

use std::time::Duration;

use async_trait::async_trait;
use serde_json::Value;

use crate::channels::support::connectors::email::config::{
    account_key, EmailConfig, EmailSecrets,
};
use crate::channels::support::connectors::models::ConnectorDirection;
use crate::channels::support::connectors::email::imap::ImapCursor;
use crate::channels::support::connectors::email::parse::{parse, ParseOutcome};
use crate::channels::support::inbound::{
    email_external_key, Inbound, InboundContact, PendingAttachment,
};
use crate::channels::support::connectors::{
    Capabilities, Connector, ConnectorAuth, ConnectorError, Cursor, Outbound, Probe, Receipt,
    TestReport,
};

const PROBE_TIMEOUT: Duration = Duration::from_secs(5);

pub struct EmailConnector;

impl EmailConnector {
    pub fn new() -> Self {
        Self
    }
}

impl Default for EmailConnector {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl Connector for EmailConnector {
    fn provider(&self) -> &'static str {
        "email"
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            inbound: true,
            outbound: true,
            attachments: true,
        }
    }

    fn validate_config(
        &self,
        direction: ConnectorDirection,
        config: &Value,
        secrets: &Value,
    ) -> Result<Option<String>, ConnectorError> {
        let parsed = EmailConfig::parse(config)?;
        parsed.validate_for(direction)?;
        let secrets = EmailSecrets::parse(secrets)?;
        secrets.validate_for(direction)?;
        Ok(Some(account_key(&parsed)))
    }

    async fn test(&self, auth: &ConnectorAuth) -> TestReport {
        let mut report = TestReport::new();
        let parsed = match EmailConfig::parse(&auth.config) {
            Ok(parsed) => parsed,
            Err(error) => {
                let message = error.safe_message();
                if auth.direction.supports_inbound() {
                    report.insert("imap".to_string(), Probe::failed(message.clone()));
                }
                if auth.direction.supports_outbound() {
                    report.insert("smtp".to_string(), Probe::failed(message));
                }
                return report;
            }
        };
        let secrets = match EmailSecrets::parse(&auth.secrets) {
            Ok(secrets) => secrets,
            Err(error) => {
                let message = error.safe_message();
                if auth.direction.supports_inbound() {
                    report.insert("imap".to_string(), Probe::failed(message.clone()));
                }
                if auth.direction.supports_outbound() {
                    report.insert("smtp".to_string(), Probe::failed(message));
                }
                return report;
            }
        };

        if auth.direction.supports_inbound() {
            let probe = match tokio::time::timeout(
                PROBE_TIMEOUT,
                imap::test_connection(&parsed, &secrets),
            )
            .await
            {
                Ok(Ok(())) => Probe::ok(),
                Ok(Err(error)) => Probe::failed(error.safe_message()),
                Err(_) => Probe::failed("timed out testing IMAP connection".to_string()),
            };
            report.insert("imap".to_string(), probe);
        }
        if auth.direction.supports_outbound() {
            let probe = match tokio::time::timeout(
                PROBE_TIMEOUT,
                smtp::test_connection(&parsed, &secrets),
            )
            .await
            {
                Ok(Ok(())) => Probe::ok(),
                Ok(Err(error)) => Probe::failed(error.safe_message()),
                Err(_) => Probe::failed("timed out testing SMTP connection".to_string()),
            };
            report.insert("smtp".to_string(), probe);
        }
        report
    }

    async fn poll(
        &self,
        auth: &ConnectorAuth,
        cursor: &mut Cursor,
    ) -> Result<Vec<Inbound>, ConnectorError> {
        if !auth.direction.supports_inbound() {
            return Err(ConnectorError::NotImplemented);
        }
        let config = EmailConfig::parse(&auth.config)?;
        config.validate_for(ConnectorDirection::Inbound)?;
        let secrets = EmailSecrets::parse(&auth.secrets)?;
        secrets.validate_for(ConnectorDirection::Inbound)?;

        let mut imap_cursor = ImapCursor::from_value(&cursor.0);
        let fetched = imap::fetch_new(&config, &secrets, &mut imap_cursor).await?;
        cursor.0 = imap_cursor.to_value();

        let self_addresses = vec![config.address().trim().to_lowercase()];
        let mut messages = Vec::new();
        for mail in fetched {
            match parse(&mail.raw, &self_addresses) {
                ParseOutcome::Ignored(_reason) => continue,
                ParseOutcome::Mail(parsed) => {
                    let Some(external_key) = email_external_key(&parsed.from_address) else {
                        continue;
                    };
                    let display_name = if parsed.from_name.trim().is_empty() {
                        parsed
                            .from_address
                            .split('@')
                            .next()
                            .unwrap_or(&parsed.from_address)
                            .to_string()
                    } else {
                        parsed.from_name.clone()
                    };
                    let attachments = parsed
                        .attachments
                        .into_iter()
                        .map(|attachment| PendingAttachment {
                            filename: attachment.filename,
                            content_type: attachment.content_type,
                            content_id: attachment.content_id,
                            data: attachment.data,
                        })
                        .collect();
                    messages.push(Inbound {
                        connector_id: auth.connector_id.clone(),
                        external_message_id: parsed.external_message_id,
                        contact: InboundContact {
                            external_key,
                            display_name,
                            email: Some(parsed.from_address.to_ascii_lowercase()),
                            reply_to: parsed.reply_to,
                        },
                        content: parsed.content,
                        attachments,
                        subject: parsed.subject,
                        references: parsed.references,
                        raw_meta: serde_json::Value::Null,
                    });
                }
            }
        }
        Ok(messages)
    }

    async fn send(
        &self,
        auth: &ConnectorAuth,
        out: &Outbound,
    ) -> Result<Receipt, ConnectorError> {
        if !auth.direction.supports_outbound() {
            return Err(ConnectorError::NotImplemented);
        }
        let config = EmailConfig::parse(&auth.config)?;
        config.validate_for(ConnectorDirection::Outbound)?;
        let secrets = EmailSecrets::parse(&auth.secrets)?;
        secrets.validate_for(ConnectorDirection::Outbound)?;
        smtp::send(&config, &secrets, out).await
    }
}
