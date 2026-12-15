//! Wire models for support inboxes and tickets.
//!
//! An inbox is a `channels` row with `kind = 'support'`; its settings live in
//! `channels.settings` (`kinds::SupportSettings`). A ticket is a `threads` row
//! under the inbox with a 1:1 `support_cases` side row.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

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
    pub thread_silence_minutes: i64,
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
    pub default_locale: Option<String>,
    pub thread_silence_minutes: Option<i64>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct InboxUpdateRequest {
    pub name: Option<String>,
    pub topic: Option<String>,
    pub archived: Option<bool>,
    pub auto_reply: Option<String>,
    pub greeting: Option<String>,
    pub offline_message: Option<String>,
    pub default_locale: Option<String>,
    pub thread_silence_minutes: Option<i64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Case {
    pub thread_id: String,
    pub channel_id: String,
    pub connector_id: Option<String>,
    pub contact_id: String,
    pub contact_name: String,
    pub contact_email: Option<String>,
    pub subject: Option<String>,
    /// Derived: `open` when `closed_at` is null, otherwise `closed`.
    pub status: String,
    pub last_activity_at: DateTime<Utc>,
    pub closed_at: Option<DateTime<Utc>>,
    pub close_reason: Option<String>,
    pub message_count: i64,
    pub last_message_id: Option<String>,
    pub archived: bool,
    pub locked: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CaseCreateRequest {
    /// Stable provider-scoped identity (e.g. `email:foo@bar.com`). Defaults to
    /// a random key for manually created tickets.
    pub contact_external_key: Option<String>,
    pub contact_name: Option<String>,
    pub contact_email: Option<String>,
    pub subject: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CaseUpdateRequest {
    pub subject: Option<String>,
    /// `open` reopens the ticket (clears `closed_at`), `closed` closes it.
    pub status: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CaseListQuery {
    pub status: Option<String>,
    pub before: Option<String>,
    pub limit: Option<u32>,
}

pub const CASE_STATUSES: &[&str] = &["open", "closed"];
pub const AUTO_REPLY_POLICIES: &[&str] = &["off", "all"];
