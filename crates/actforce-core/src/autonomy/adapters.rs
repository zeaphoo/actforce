//! Input/output adapter interfaces for external autonomy channels.
//!
//! Adapters only translate between an external wire format and the neutral
//! [`AutonomyInput`] / [`OutboundMessage`] shapes. They never inject messages
//! directly into thinking/execution sessions: the controller routes normalized
//! input to the interaction role and sends outward messages through an
//! [`OutputAdapter`] after an interaction turn settles.

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Normalized external input accepted by the controller.
///
/// `message_id` is required for idempotent delivery; the remaining fields are
/// optional and never interpreted by the controller as control commands.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AutonomyInput {
    pub message_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conversation_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sender: Option<String>,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub payload: Value,
    #[serde(default)]
    pub metadata: Value,
}

impl AutonomyInput {
    pub fn new(message_id: impl Into<String>, text: impl Into<String>) -> Self {
        Self {
            message_id: message_id.into(),
            conversation_id: None,
            sender: None,
            text: text.into(),
            payload: Value::Null,
            metadata: Value::Null,
        }
    }

    pub fn with_conversation_id(mut self, conversation_id: impl Into<String>) -> Self {
        self.conversation_id = Some(conversation_id.into());
        self
    }

    pub fn with_sender(mut self, sender: impl Into<String>) -> Self {
        self.sender = Some(sender.into());
        self
    }

    pub fn with_payload(mut self, payload: Value) -> Self {
        self.payload = payload;
        self
    }

    pub fn with_metadata(mut self, metadata: Value) -> Self {
        self.metadata = metadata;
        self
    }
}

/// Trait used to normalize raw external payloads into [`AutonomyInput`].
#[async_trait]
pub trait AutonomyInputAdapter: Send + Sync {
    async fn normalize(&self, raw: Value) -> Result<AutonomyInput, String>;
}

/// Alias matching the shorter name used in the design docs.
pub use AutonomyInputAdapter as InputAdapter;

/// Kind of outward message emitted by the interaction role.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OutboundKind {
    Reply,
    Notification,
}

impl OutboundKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Reply => "reply",
            Self::Notification => "notification",
        }
    }
}

/// One outward message handed to an [`OutputAdapter`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OutboundMessage {
    pub message_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub in_reply_to: Option<String>,
    pub kind: OutboundKind,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conversation_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sender: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payload: Option<Value>,
}

impl OutboundMessage {
    pub fn reply(
        message_id: impl Into<String>,
        in_reply_to: impl Into<String>,
        text: impl Into<String>,
    ) -> Self {
        Self {
            message_id: message_id.into(),
            in_reply_to: Some(in_reply_to.into()),
            kind: OutboundKind::Reply,
            text: text.into(),
            event_id: None,
            conversation_id: None,
            sender: None,
            agent_id: None,
            payload: None,
        }
    }

    pub fn notification(message_id: impl Into<String>, text: impl Into<String>) -> Self {
        Self {
            message_id: message_id.into(),
            in_reply_to: None,
            kind: OutboundKind::Notification,
            text: text.into(),
            event_id: None,
            conversation_id: None,
            sender: None,
            agent_id: None,
            payload: None,
        }
    }

    pub fn with_in_reply_to(mut self, in_reply_to: impl Into<String>) -> Self {
        self.in_reply_to = Some(in_reply_to.into());
        self
    }

    pub fn with_event_id(mut self, event_id: impl Into<String>) -> Self {
        self.event_id = Some(event_id.into());
        self
    }

    pub fn with_conversation_id(mut self, conversation_id: impl Into<String>) -> Self {
        self.conversation_id = Some(conversation_id.into());
        self
    }

    pub fn with_sender(mut self, sender: impl Into<String>) -> Self {
        self.sender = Some(sender.into());
        self
    }

    pub fn with_agent_id(mut self, agent_id: impl Into<String>) -> Self {
        self.agent_id = Some(agent_id.into());
        self
    }

    pub fn with_payload(mut self, payload: Value) -> Self {
        self.payload = Some(payload);
        self
    }
}

/// Trait used to deliver outward replies/notifications to an external channel.
#[async_trait]
pub trait OutputAdapter: Send + Sync {
    async fn send(&self, message: OutboundMessage) -> Result<(), String>;
}
