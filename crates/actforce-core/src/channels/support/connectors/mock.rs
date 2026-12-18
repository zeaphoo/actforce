//! Test double: a connector that needs no network.

use async_trait::async_trait;
use serde_json::Value;

use crate::channels::support::connectors::models::ConnectorDirection;
use crate::channels::support::connectors::{
    Capabilities, Connector, ConnectorAuth, ConnectorError, Cursor, Outbound, Probe, Receipt,
    TestReport,
};
use crate::channels::support::inbound::Inbound;

pub struct MockConnector;

impl MockConnector {
    pub fn new() -> Self {
        Self
    }
}

impl Default for MockConnector {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl Connector for MockConnector {
    fn provider(&self) -> &'static str {
        "mock"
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
        _direction: ConnectorDirection,
        config: &Value,
        _secrets: &Value,
    ) -> Result<Option<String>, ConnectorError> {
        Ok(config
            .get("account_key")
            .and_then(Value::as_str)
            .map(str::to_string))
    }

    async fn test(&self, auth: &ConnectorAuth) -> TestReport {
        let mut report = TestReport::new();
        if auth.direction.supports_inbound() {
            report.insert("imap".to_string(), Probe::ok());
        }
        if auth.direction.supports_outbound() {
            report.insert("smtp".to_string(), Probe::ok());
        }
        report
    }

    async fn poll(
        &self,
        _auth: &ConnectorAuth,
        _cursor: &mut Cursor,
    ) -> Result<Vec<Inbound>, ConnectorError> {
        Ok(Vec::new())
    }

    async fn send(
        &self,
        _auth: &ConnectorAuth,
        _out: &Outbound,
    ) -> Result<Receipt, ConnectorError> {
        Ok(Receipt {
            external_id: Some("mock-external-id".to_string()),
        })
    }
}

/// A connector whose send always fails (outbox retry/dead tests).
pub struct FailingConnector;

impl FailingConnector {
    pub fn new() -> Self {
        Self
    }
}

impl Default for FailingConnector {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl Connector for FailingConnector {
    fn provider(&self) -> &'static str {
        "mock-fail"
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            inbound: true,
            outbound: true,
            attachments: false,
        }
    }

    fn validate_config(
        &self,
        _direction: ConnectorDirection,
        config: &Value,
        _secrets: &Value,
    ) -> Result<Option<String>, ConnectorError> {
        Ok(config
            .get("account_key")
            .and_then(Value::as_str)
            .map(str::to_string))
    }

    async fn test(&self, _auth: &ConnectorAuth) -> TestReport {
        let mut report = TestReport::new();
        report.insert("smtp".to_string(), Probe::failed("mock failure"));
        report
    }

    async fn poll(
        &self,
        _auth: &ConnectorAuth,
        _cursor: &mut Cursor,
    ) -> Result<Vec<Inbound>, ConnectorError> {
        Ok(Vec::new())
    }

    async fn send(
        &self,
        _auth: &ConnectorAuth,
        _out: &Outbound,
    ) -> Result<Receipt, ConnectorError> {
        Err(ConnectorError::Network("mock transport failure".to_string()))
    }
}
