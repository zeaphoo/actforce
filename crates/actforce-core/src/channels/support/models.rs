//! Wire models for support inboxes, tickets and agents.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Serialize)]
pub struct Inbox {
    pub channel_id: String,
    pub name: Option<String>,
    pub topic: Option<String>,
    pub archived: bool,
    pub public_key: String,
    pub auto_reply: String,
    pub greeting: Option<String>,
    pub offline_message: Option<String>,
    pub default_locale: String,
    pub assignment: String,
    pub faq_threshold: f64,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct InboxCreateRequest {
    pub name: String,
    pub topic: Option<String>,
    pub auto_reply: Option<String>,
    pub greeting: Option<String>,
    pub offline_message: Option<String>,
    pub assignment: Option<String>,
    pub faq_threshold: Option<f64>,
    pub default_locale: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct InboxUpdateRequest {
    pub name: Option<String>,
    pub topic: Option<String>,
    pub archived: Option<bool>,
    pub auto_reply: Option<String>,
    pub greeting: Option<String>,
    pub offline_message: Option<String>,
    pub assignment: Option<String>,
    pub faq_threshold: Option<f64>,
    pub default_locale: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Agent {
    pub identity_id: String,
    pub display_name: String,
    pub role: String,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct AgentUpsertRequest {
    pub role: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Case {
    pub thread_id: String,
    pub inbox_channel_id: String,
    pub connector_id: Option<String>,
    pub contact_id: String,
    pub contact_name: String,
    pub subject: Option<String>,
    pub status: String,
    pub priority: String,
    pub assignee_identity_id: Option<String>,
    pub tags: Value,
    pub mode: String,
    pub message_count: i64,
    pub last_message_id: Option<String>,
    pub archived: bool,
    pub locked: bool,
    pub first_response_at: Option<DateTime<Utc>>,
    pub resolved_at: Option<DateTime<Utc>>,
    pub closed_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CaseCreateRequest {
    /// Stable provider-scoped identity (e.g. `email:foo@bar`). Defaults to a
    /// random key for manually created tickets.
    pub contact_external_key: Option<String>,
    pub contact_name: Option<String>,
    pub subject: Option<String>,
    pub priority: Option<String>,
    pub assignee_identity_id: Option<String>,
    pub tags: Option<Value>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CaseUpdateRequest {
    pub subject: Option<String>,
    pub status: Option<String>,
    pub priority: Option<String>,
    pub assignee_identity_id: Option<String>,
    pub tags: Option<Value>,
    pub mode: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CaseListQuery {
    pub status: Option<String>,
    pub assignee: Option<String>,
    pub before: Option<String>,
    pub limit: Option<u32>,
}

pub const CASE_STATUSES: &[&str] = &["open", "pending", "resolved", "closed"];
pub const CASE_PRIORITIES: &[&str] = &["low", "normal", "high", "urgent"];
pub const CASE_MODES: &[&str] = &["ai", "draft", "human"];
pub const AUTO_REPLY_POLICIES: &[&str] = &["off", "faq_only", "all"];
pub const AGENT_ROLES: &[&str] = &["agent", "viewer"];
