//! Wire models for support tickets.
//!
//! A `support` channel is a normal `channels` row; a ticket is a `threads` row
//! under it with a 1:1 `support_cases` side row.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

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
