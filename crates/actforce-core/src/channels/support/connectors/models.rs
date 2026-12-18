//! Wire models for connector management.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Direction of an external connector.
///
/// Email connectors are split into inbound (IMAP receive) and outbound (SMTP
/// send). `Both` is kept for older combined email connectors created before
/// the split; new connectors should use `inbound` or `outbound`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ConnectorDirection {
    Inbound,
    Outbound,
    #[default]
    Both,
}

impl ConnectorDirection {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Inbound => "inbound",
            Self::Outbound => "outbound",
            Self::Both => "both",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim() {
            "inbound" => Some(Self::Inbound),
            "outbound" => Some(Self::Outbound),
            "both" => Some(Self::Both),
            _ => None,
        }
    }

    pub fn supports_inbound(self) -> bool {
        matches!(self, Self::Inbound | Self::Both)
    }

    pub fn supports_outbound(self) -> bool {
        matches!(self, Self::Outbound | Self::Both)
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Connector {
    pub id: String,
    pub provider: String,
    pub direction: ConnectorDirection,
    pub account_key: Option<String>,
    pub display_name: String,
    pub enabled: bool,
    /// Provider config (IMAP/SMTP hosts, cursor, ...). No secrets inside.
    pub config: Value,
    /// Always redacted: only shows which keys are configured.
    pub secrets: Value,
    pub status: String,
    pub last_inbound_at: Option<DateTime<Utc>>,
    pub last_outbound_at: Option<DateTime<Utc>>,
    pub last_error: Option<String>,
    pub consecutive_failures: i64,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ConnectorCreateRequest {
    pub provider: String,
    /// `inbound` (receive) or `outbound` (send). Optional for legacy combined
    /// connectors; when omitted for email it is inferred from the config.
    pub direction: Option<ConnectorDirection>,
    pub account_key: Option<String>,
    pub display_name: Option<String>,
    pub enabled: Option<bool>,
    pub config: Option<Value>,
    pub secrets: Option<Value>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ConnectorUpdateRequest {
    pub display_name: Option<String>,
    pub enabled: Option<bool>,
    pub config: Option<Value>,
    /// Field-level patch: `{"smtp_password": "..."}`, `null` removes a key.
    pub secrets: Option<Value>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ConnectorBindRequest {
    pub connector_id: String,
    /// Atomically replace the channel's current outbound mailbox. Support
    /// channels must always have exactly one outbound mailbox, so replacing
    /// the sender uses this flag instead of leaving an invalid intermediate
    /// state.
    #[serde(default)]
    pub replace: bool,
}
