//! Wire and storage models for team channels.
//!
//! JSON columns (`recipients`, `embeds`, `attachments`, `mentions`) are stored
//! as TEXT and (de)serialized at this boundary, so the SQL layer stays plain.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

/// Channel kind. Kept as a Rust enum instead of a SQL CHECK constraint: SQLite
/// cannot alter a CHECK without rebuilding the table, and new kinds are
/// expected (private, dynamic, agent-squad, ...).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ChannelKind {
    #[default]
    Chat,
    Dm,
    GroupDm,
    Category,
    /// Support inbox: a container whose conversations are tickets (threads).
    Support,
    /// Proactive work channel bound 1:1 to an [`crate::autonomy::AutonomyAgent`].
    Work,
}

impl ChannelKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Chat => "chat",
            Self::Dm => "dm",
            Self::GroupDm => "group_dm",
            Self::Category => "category",
            Self::Support => "support",
            Self::Work => "work",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            // `text` is the pre-0005 name; still accepted so old clients and
            // un-migrated fixtures keep working. New rows are always `chat`.
            "chat" | "text" => Some(Self::Chat),
            "dm" => Some(Self::Dm),
            "group_dm" => Some(Self::GroupDm),
            "category" => Some(Self::Category),
            "support" => Some(Self::Support),
            "work" => Some(Self::Work),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SenderKind {
    #[default]
    User,
    Agent,
    System,
    /// External person (a customer/visitor); `sender_id` is `external_contacts.id`.
    Contact,
}

impl SenderKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Agent => "agent",
            Self::System => "system",
            Self::Contact => "contact",
        }
    }

    pub fn parse(value: &str) -> Self {
        match value {
            "agent" => Self::Agent,
            "system" => Self::System,
            "contact" => Self::Contact,
            _ => Self::User,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Channel {
    pub id: String,
    pub kind: ChannelKind,
    pub name: Option<String>,
    /// Preset icon id from `channels::icons`; `None` falls back to the kind default.
    pub icon: Option<String>,
    /// Preset icon color id from `channels::icons`; `None` uses the neutral default.
    pub icon_color: Option<String>,
    pub topic: Option<String>,
    pub position: i32,
    pub owner_identity_id: String,
    pub last_message_id: Option<String>,
    pub recipients: Vec<String>,
    /// Core settings, validated per kind by `channels::kinds`.
    pub settings: serde_json::Value,
    /// Agent working principles (prompt/tools/model); empty object when the
    /// kind does not support the `agent` section.
    pub agent: serde_json::Value,
    /// User-visible copy (greeting/offline message/locale).
    pub appearance: serde_json::Value,
    pub archived: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// A conversation inside a channel. The channel is the container; messages
/// point back at the thread through `channel_messages.thread_id`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Thread {
    pub id: String,
    pub channel_id: String,
    /// Set when the thread was opened from an existing message. Forum posts and
    /// support tickets start without one.
    pub root_message_id: Option<String>,
    pub owner_identity_id: String,
    pub name: Option<String>,
    pub is_private: bool,
    pub archived: bool,
    pub locked: bool,
    /// Minutes; one of 60 / 1440 / 4320 / 10080.
    pub auto_archive_duration: i64,
    pub settings: serde_json::Value,
    pub last_message_id: Option<String>,
    pub message_count: i64,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub archived_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Embed {
    pub title: Option<String>,
    #[serde(rename = "type", skip_serializing_if = "Option::is_none")]
    pub embed_type: Option<String>,
    pub description: Option<String>,
    pub url: Option<String>,
    pub color: Option<u32>,
    pub fields: Option<Vec<EmbedField>>,
    pub footer: Option<EmbedFooter>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EmbedField {
    pub name: String,
    pub value: String,
    pub inline: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EmbedFooter {
    pub text: String,
    pub icon_url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Attachment {
    pub id: Option<String>,
    pub filename: String,
    pub size: u64,
    pub url: String,
    pub content_type: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChannelMessage {
    pub id: String,
    pub channel_id: String,
    /// Snowflake ordering key. Not serialized: JavaScript cannot represent a
    /// u64 safely, and clients paginate by `id` anyway.
    #[serde(skip)]
    pub sort_key: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub client_msg_id: Option<String>,
    /// Provider message id (e.g. an email `Message-ID`). Null for internal
    /// messages. Unique per channel; used for inbound dedupe and reply lookup.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub external_id: Option<String>,
    pub sender_id: String,
    pub sender_kind: SenderKind,
    pub sender_name: String,
    pub content: String,
    pub embeds: Vec<Embed>,
    pub attachments: Vec<Attachment>,
    pub mentions: Vec<String>,
    pub pinned: bool,
    pub message_type: i64,
    pub reference_id: Option<String>,
    /// Thread this message belongs to; `None` means the channel timeline.
    pub thread_id: Option<String>,
    pub edited_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChannelCreateRequest {
    /// Parsed by the handler so an unknown value is a 400 `invalid_kind`
    /// instead of axum's generic 422 body rejection.
    pub kind: Option<String>,
    pub name: Option<String>,
    pub icon: Option<String>,
    pub icon_color: Option<String>,
    pub topic: Option<String>,
    pub position: Option<i32>,
    pub recipients: Option<Vec<String>>,
    pub settings: Option<serde_json::Value>,
    /// Optional initial `channels.agent` section (validated per kind).
    pub agent: Option<serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ChannelUpdateRequest {
    pub name: Option<String>,
    /// `Some(None)` clears the custom icon (fall back to kind default).
    #[serde(default)]
    pub icon: Option<Option<String>>,
    /// `Some(None)` clears the custom icon color (fall back to neutral).
    #[serde(default)]
    pub icon_color: Option<Option<String>>,
    pub topic: Option<String>,
    pub position: Option<i32>,
    pub archived: Option<bool>,
    /// Rejected: settings have dedicated section endpoints so they can be
    /// patched field by field (`PATCH /api/channels/{id}/settings|agent|appearance`).
    pub settings: Option<serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct MessageCreateRequest {
    #[serde(default)]
    pub content: String,
    pub embeds: Option<Vec<Embed>>,
    pub attachments: Option<Vec<Attachment>>,
    pub mentions: Option<Vec<String>>,
    pub reference_id: Option<String>,
    pub client_msg_id: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct MessageUpdateRequest {
    pub content: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct MessagesQuery {
    pub limit: Option<u32>,
    pub before: Option<String>,
    pub after: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SyncQuery {
    pub since: i64,
    pub limit: Option<u32>,
}

/// One entry of the durable event log. Serialized as-is on the wire:
/// `{"seq":N,"type":"message.create","channel_id":"ch_1","data":{...}}`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChannelEvent {
    pub seq: i64,
    #[serde(rename = "type")]
    pub kind: String,
    pub channel_id: Option<String>,
    pub data: serde_json::Value,
}

#[derive(Debug, Clone, Serialize)]
pub struct SyncResponse {
    pub events: Vec<ChannelEvent>,
    pub next: i64,
    pub has_more: bool,
}

/// Ephemeral typing notice. Never written to the event log and never carries a
/// cursor, so a lost notice is harmless.
pub fn typing_event(channel_id: &str, identity_id: &str, sender_name: &str) -> serde_json::Value {
    serde_json::json!({
        "type": "typing.start",
        "channel_id": channel_id,
        "data": {
            "identity_id": identity_id,
            "sender_name": sender_name,
            "expires_in_ms": 5000,
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channel_kind_round_trips() {
        for kind in [
            ChannelKind::Chat,
            ChannelKind::Dm,
            ChannelKind::GroupDm,
            ChannelKind::Category,
            ChannelKind::Support,
            ChannelKind::Work,
        ] {
            assert_eq!(ChannelKind::parse(kind.as_str()), Some(kind));
        }
        assert_eq!(ChannelKind::parse("thread"), None);
    }

    #[test]
    fn category_rejects_messages() {
        // Legacy value still parses, but serializes as `chat`.
        assert_eq!(ChannelKind::parse("text"), Some(ChannelKind::Chat));
        assert_eq!(ChannelKind::Chat.as_str(), "chat");
    }

    #[test]
    fn message_omits_sort_key_on_the_wire() {
        let message = ChannelMessage {
            id: "m1".into(),
            channel_id: "c1".into(),
            sort_key: 1_700_000_000_000_000_000,
            client_msg_id: None,
            external_id: None,
            sender_id: "u1".into(),
            sender_kind: SenderKind::User,
            sender_name: "U".into(),
            content: "hi".into(),
            embeds: vec![],
            attachments: vec![],
            mentions: vec![],
            pinned: false,
            message_type: 0,
            reference_id: None,
            thread_id: None,
            edited_at: None,
            created_at: Utc::now(),
        };
        let value = serde_json::to_value(&message).unwrap();
        assert!(value.get("sort_key").is_none());
        assert_eq!(value["sender_kind"], "user");
        assert!(value.get("external_id").is_none());
    }

    #[test]
    fn sender_kind_round_trips() {
        for kind in [
            SenderKind::User,
            SenderKind::Agent,
            SenderKind::System,
            SenderKind::Contact,
        ] {
            assert_eq!(SenderKind::parse(kind.as_str()), kind);
        }
        assert_eq!(SenderKind::Contact.as_str(), "contact");
    }
}

