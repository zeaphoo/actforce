//! Wire models for connector management.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Serialize)]
pub struct Connector {
    pub id: String,
    pub provider: String,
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
}
