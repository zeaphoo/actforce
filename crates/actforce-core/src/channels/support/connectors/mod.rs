//! External channel connectors: trait, registry and provider implementations.
//!
//! A connector is one external account (a mailbox, a bot, a widget) whose
//! credentials are stored globally and bound to one or more channels through
//! `channel_connectors`. It can receive (`poll`, `handle_hook`) and send
//! (`send`); the registry validates at registration and create time that both
//! directions are supported — a one-way "connector" is just an event sink and
//! would leave customers without answers.

pub mod crypto;
pub mod email;
pub mod models;
pub mod routes;
pub mod store;

#[cfg(test)]
pub mod mock;
#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use axum::routing::{get, post};
use axum::Router;
use serde::Serialize;
use serde_json::Value;

use crate::channels::ChannelsState;

use crate::channels::models::Attachment;
use crate::channels::support::inbound::Inbound;
use crate::channels::support::connectors::models::ConnectorDirection;

/// What a connector can do. `inbound && outbound` is enforced on registration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Capabilities {
    pub inbound: bool,
    pub outbound: bool,
    pub attachments: bool,
}

/// Decrypted connector credentials handed to a provider implementation.
#[derive(Debug, Clone)]
pub struct ConnectorAuth {
    pub connector_id: String,
    pub direction: ConnectorDirection,
    pub config: Value,
    pub secrets: Value,
}

/// Provider-specific polling cursor (persisted in `connectors.config`).
#[derive(Debug, Clone, Default)]
pub struct Cursor(pub Value);

#[derive(Debug, Clone, Default)]
pub struct Outbound {
    pub to: String,
    pub subject: Option<String>,
    pub body: String,
    /// Message id without angle brackets (written as `<id>`).
    pub message_id: Option<String>,
    pub in_reply_to: Option<String>,
    pub references: Vec<String>,
    pub attachments: Vec<Attachment>,
    pub auto_reply: bool,
    /// Ticket id, emitted as `X-ActForce-Case` for traceability.
    pub case_id: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct Receipt {
    /// Provider message id assigned on send (e.g. generated `Message-ID`).
    pub external_id: Option<String>,
}

/// One probe result, e.g. `{"ok":true}` or `{"ok":false,"error":"auth failed"}`.
#[derive(Debug, Clone, Serialize)]
pub struct Probe {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl Probe {
    pub fn ok() -> Self {
        Self {
            ok: true,
            error: None,
        }
    }

    pub fn failed(error: impl Into<String>) -> Self {
        Self {
            ok: false,
            error: Some(error.into()),
        }
    }
}

/// `{"imap": {...}, "smtp": {...}}` for email; provider-defined keys otherwise.
pub type TestReport = BTreeMap<String, Probe>;

#[derive(Debug, thiserror::Error)]
pub enum ConnectorError {
    #[error("invalid config: {0}")]
    Config(String),
    #[error("auth failed: {0}")]
    Auth(String),
    #[error("network error: {0}")]
    Network(String),
    #[error("not implemented")]
    NotImplemented,
    #[error("{0}")]
    Fatal(String),
}

impl ConnectorError {
    /// Stable error code for the REST layer.
    pub fn code(&self) -> &'static str {
        match self {
            Self::Config(_) => "invalid_config",
            Self::Auth(_) => "auth_failed",
            Self::Network(_) => "network_error",
            Self::NotImplemented => "not_implemented",
            Self::Fatal(_) => "connector_error",
        }
    }

    /// Message safe to show to an operator (no secrets).
    pub fn safe_message(&self) -> String {
        match self {
            Self::Config(message) | Self::Auth(message) | Self::Network(message) => {
                message.clone()
            }
            Self::NotImplemented => "not implemented yet".to_string(),
            Self::Fatal(message) => message.clone(),
        }
    }
}

#[async_trait]
pub trait Connector: Send + Sync {
    fn provider(&self) -> &'static str;

    fn capabilities(&self) -> Capabilities;

    /// Validate the stored config/secrets before they are saved. Providers may
    /// also derive the account key (e.g. `email:support@example.com`).
    fn validate_config(
        &self,
        direction: ConnectorDirection,
        config: &Value,
        secrets: &Value,
    ) -> Result<Option<String>, ConnectorError>;

    /// Probe connectivity/credentials. MUST NOT send real messages.
    async fn test(&self, auth: &ConnectorAuth) -> TestReport;

    /// Fetch new inbound messages since the cursor, updating it in place.
    async fn poll(
        &self,
        auth: &ConnectorAuth,
        cursor: &mut Cursor,
    ) -> Result<Vec<Inbound>, ConnectorError>;

    /// Deliver one outbound message.
    async fn send(
        &self,
        auth: &ConnectorAuth,
        out: &Outbound,
    ) -> Result<Receipt, ConnectorError>;
}

/// Provider registry. Built once at startup; tests can build their own.
#[derive(Default)]
pub struct Registry {
    connectors: BTreeMap<&'static str, Arc<dyn Connector>>,
}

impl Registry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(mut self, connector: Arc<dyn Connector>) -> Self {
        self.connectors.insert(connector.provider(), connector);
        self
    }

    pub fn get(&self, provider: &str) -> Option<Arc<dyn Connector>> {
        self.connectors.get(provider).cloned()
    }

    pub fn providers(&self) -> Vec<&'static str> {
        self.connectors.keys().copied().collect()
    }
}

/// Built-in providers shipped in this build.
pub fn builtin() -> Registry {
    Registry::new().register(Arc::new(email::EmailConnector::new()))
}

/// Mounted at `/api/connectors`: global credentials, independent of channels.
/// Channel bindings live under `/api/channels/{id}/connectors`.
pub fn router() -> Router<ChannelsState> {
    Router::new()
        .route(
            "/",
            get(routes::list_connectors).post(routes::create_connector),
        )
        .route(
            "/{connector_id}",
            get(routes::get_connector)
                .patch(routes::update_connector)
                .delete(routes::delete_connector),
        )
        .route("/{connector_id}/test", post(routes::test_connector))
        .route(
            "/{connector_id}/rotate-secret",
            post(routes::rotate_connector_secret),
        )
}
