//! Email connector configuration.
//!
//! One mailbox can be configured as two separate global connectors:
//! inbound (IMAP receive) and outbound (SMTP send). Legacy combined
//! connectors (`direction = both`) are still supported.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::channels::support::connectors::models::ConnectorDirection;
use crate::channels::support::connectors::ConnectorError;
use crate::channels::support::inbound::email_external_key;

pub const DEFAULT_IMAP_PORT: u16 = 993;
pub const DEFAULT_SMTP_PORT: u16 = 587;
pub const MIN_POLL_INTERVAL_SECS: u64 = 10;
pub const DEFAULT_POLL_INTERVAL_SECS: u64 = 30;
pub const DEFAULT_MAILBOX: &str = "INBOX";

#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct EmailConfig {
    pub imap_host: String,
    pub imap_port: Option<u16>,
    /// `implicit` (default, port 993) or `starttls`.
    pub imap_tls: Option<String>,
    pub smtp_host: String,
    pub smtp_port: Option<u16>,
    /// `starttls` (default, port 587) or `implicit`.
    pub smtp_tls: Option<String>,
    pub username: String,
    /// Mailbox address. For inbound it identifies this mailbox (and is used to
    /// ignore self-sent messages); for outbound it is the `From` address.
    pub from_address: String,
    pub poll_interval_secs: Option<u64>,
    pub mailbox: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct EmailSecrets {
    pub imap_password: Option<String>,
    pub smtp_password: Option<String>,
    /// Rotated through `POST /api/connectors/{id}/rotate-secret`.
    pub signing_secret: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TlsMode {
    Implicit,
    StartTls,
}

fn parse_tls(value: Option<&str>, default: TlsMode, field: &str) -> Result<TlsMode, ConnectorError> {
    match value.map(str::trim).filter(|value| !value.is_empty()) {
        None => Ok(default),
        Some("implicit") => Ok(TlsMode::Implicit),
        Some("starttls") | Some("start_tls") => Ok(TlsMode::StartTls),
        Some(other) => Err(ConnectorError::Config(format!(
            "{field} must be implicit or starttls (got {other}); plaintext is not allowed"
        ))),
    }
}

fn require_text(value: &str, field: &str) -> Result<(), ConnectorError> {
    if value.trim().is_empty() {
        return Err(ConnectorError::Config(format!("{field} is required")));
    }
    Ok(())
}

impl EmailConfig {
    pub fn parse(config: &Value) -> Result<Self, ConnectorError> {
        serde_json::from_value(config.clone())
            .map_err(|error| ConnectorError::Config(error.to_string()))
    }

    /// Validate only the fields needed by the connector's direction.
    pub fn validate_for(&self, direction: ConnectorDirection) -> Result<(), ConnectorError> {
        require_text(&self.username, "username")?;

        if direction.supports_inbound() {
            require_text(&self.imap_host, "imap_host")?;
            parse_tls(self.imap_tls.as_deref(), TlsMode::Implicit, "imap_tls")?;
            if self.imap_port == Some(0) {
                return Err(ConnectorError::Config("imap_port must be non-zero".to_string()));
            }
            if let Some(interval) = self.poll_interval_secs {
                if interval < MIN_POLL_INTERVAL_SECS {
                    return Err(ConnectorError::Config(format!(
                        "poll_interval_secs must be >= {MIN_POLL_INTERVAL_SECS}"
                    )));
                }
            }
            let address = self.address();
            if email_external_key(address).is_none() {
                return Err(ConnectorError::Config(
                    "from_address (or username) must be a valid email address".to_string(),
                ));
            }
        }

        if direction.supports_outbound() {
            require_text(&self.smtp_host, "smtp_host")?;
            require_text(&self.from_address, "from_address")?;
            if email_external_key(&self.from_address).is_none() {
                return Err(ConnectorError::Config(
                    "from_address must be a valid email address".to_string(),
                ));
            }
            parse_tls(self.smtp_tls.as_deref(), TlsMode::StartTls, "smtp_tls")?;
            if self.smtp_port == Some(0) {
                return Err(ConnectorError::Config("smtp_port must be non-zero".to_string()));
            }
        }

        Ok(())
    }

    /// Legacy validation for combined connectors.
    pub fn validate(&self) -> Result<(), ConnectorError> {
        self.validate_for(ConnectorDirection::Both)
    }

    pub fn imap_port(&self) -> u16 {
        self.imap_port.unwrap_or(DEFAULT_IMAP_PORT)
    }

    pub fn smtp_port(&self) -> u16 {
        self.smtp_port.unwrap_or(DEFAULT_SMTP_PORT)
    }

    pub fn imap_tls(&self) -> TlsMode {
        parse_tls(self.imap_tls.as_deref(), TlsMode::Implicit, "imap_tls")
            .unwrap_or(TlsMode::Implicit)
    }

    pub fn smtp_tls(&self) -> TlsMode {
        parse_tls(self.smtp_tls.as_deref(), TlsMode::StartTls, "smtp_tls")
            .unwrap_or(TlsMode::StartTls)
    }

    pub fn poll_interval_secs(&self) -> u64 {
        self.poll_interval_secs
            .unwrap_or(DEFAULT_POLL_INTERVAL_SECS)
            .max(MIN_POLL_INTERVAL_SECS)
    }

    pub fn mailbox(&self) -> &str {
        self.mailbox
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .unwrap_or(DEFAULT_MAILBOX)
    }

    /// Mailbox address used for identity and self-sent filtering. Inbound-only
    /// connectors may leave `from_address` empty and use the login address.
    pub fn address(&self) -> &str {
        let from = self.from_address.trim();
        if !from.is_empty() {
            from
        } else {
            self.username.trim()
        }
    }
}

impl EmailSecrets {
    pub fn parse(secrets: &Value) -> Result<Self, ConnectorError> {
        serde_json::from_value(secrets.clone())
            .map_err(|error| ConnectorError::Config(error.to_string()))
    }

    /// Validate only the credentials needed by the connector's direction.
    pub fn validate_for(&self, direction: ConnectorDirection) -> Result<(), ConnectorError> {
        if direction.supports_inbound() {
            self.imap_password()?;
        }
        if direction.supports_outbound() {
            self.smtp_password()?;
        }
        Ok(())
    }

    /// Legacy validation for combined connectors.
    pub fn validate(&self) -> Result<(), ConnectorError> {
        self.validate_for(ConnectorDirection::Both)
    }

    pub fn imap_password(&self) -> Result<&str, ConnectorError> {
        self.imap_password
            .as_deref()
            .filter(|value| !value.trim().is_empty())
            .ok_or_else(|| ConnectorError::Config("imap_password is required".to_string()))
    }

    pub fn smtp_password(&self) -> Result<&str, ConnectorError> {
        self.smtp_password
            .as_deref()
            .filter(|value| !value.trim().is_empty())
            .ok_or_else(|| ConnectorError::Config("smtp_password is required".to_string()))
    }
}

/// The stable account identity within a direction: one mailbox can only be
/// configured once per direction (reuse by binding the same connector).
pub fn account_key(config: &EmailConfig) -> String {
    format!("email:{}", config.address().to_lowercase())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn combined_config() -> Value {
        json!({
            "imap_host": "imap.example.com",
            "smtp_host": "smtp.example.com",
            "username": "support@example.com",
            "from_address": "Support@Example.com",
        })
    }

    fn valid_secrets() -> Value {
        json!({ "imap_password": "secret", "smtp_password": "secret" })
    }

    #[test]
    fn defaults_and_account_key() {
        let config = EmailConfig::parse(&combined_config()).unwrap();
        config.validate().unwrap();
        assert_eq!(config.imap_port(), 993);
        assert_eq!(config.smtp_port(), 587);
        assert_eq!(config.imap_tls(), TlsMode::Implicit);
        assert_eq!(config.smtp_tls(), TlsMode::StartTls);
        assert_eq!(config.mailbox(), "INBOX");
        assert_eq!(config.poll_interval_secs(), 30);
        assert_eq!(account_key(&config), "email:support@example.com");
    }

    #[test]
    fn inbound_and_outbound_validate_independently() {
        let mut inbound = EmailConfig::parse(&json!({
            "imap_host": "imap.example.com",
            "username": "support@example.com",
            "from_address": "support@example.com"
        }))
        .unwrap();
        inbound.validate_for(ConnectorDirection::Inbound).unwrap();
        assert!(inbound.validate_for(ConnectorDirection::Outbound).is_err());

        let outbound = EmailConfig::parse(&json!({
            "smtp_host": "smtp.example.com",
            "username": "support@example.com",
            "from_address": "support@example.com"
        }))
        .unwrap();
        outbound.validate_for(ConnectorDirection::Outbound).unwrap();
        assert!(outbound.validate_for(ConnectorDirection::Inbound).is_err());

        let inbound_secrets = EmailSecrets::parse(&json!({ "imap_password": "x" })).unwrap();
        inbound_secrets.validate_for(ConnectorDirection::Inbound).unwrap();
        assert!(inbound_secrets.validate_for(ConnectorDirection::Outbound).is_err());

        let outbound_secrets = EmailSecrets::parse(&json!({ "smtp_password": "x" })).unwrap();
        outbound_secrets.validate_for(ConnectorDirection::Outbound).unwrap();
        assert!(outbound_secrets.validate_for(ConnectorDirection::Inbound).is_err());
    }

    #[test]
    fn rejects_plaintext_and_bad_addresses() {
        let mut value = combined_config();
        value["imap_tls"] = json!("none");
        assert!(EmailConfig::parse(&value).unwrap().validate().is_err());

        let mut value = combined_config();
        value["from_address"] = json!("nope");
        assert!(EmailConfig::parse(&value).unwrap().validate().is_err());

        let mut value = combined_config();
        value["poll_interval_secs"] = json!(1);
        assert!(EmailConfig::parse(&value).unwrap().validate().is_err());

        let mut value = combined_config();
        value["pedantic"] = json!(true);
        assert!(EmailConfig::parse(&value).is_err(), "unknown fields are rejected");
    }

    #[test]
    fn secrets_require_both_passwords_for_combined() {
        let secrets = EmailSecrets::parse(&valid_secrets()).unwrap();
        secrets.validate().unwrap();

        let secrets = EmailSecrets::parse(&json!({ "imap_password": "x" })).unwrap();
        assert!(secrets.validate().is_err());
    }
}
