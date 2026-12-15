//! SQLite persistence for support inboxes and tickets.
//!
//! An inbox is a `channels` row (`kind = 'support'`) whose settings live in
//! `channels.settings`. A ticket is a `threads` row under the inbox with a 1:1
//! `support_cases` side row pointing at an `external_contacts` row.

use serde_json::{json, Value};
use sqlx::FromRow;

use crate::channels::error::ChannelsError;
use crate::channels::kinds::{self, SupportSettings, DEFAULT_THREAD_SILENCE_MINUTES};
use crate::channels::models::{
    Channel, ChannelEvent, ChannelKind, ChannelMessage, SenderKind,
};
use crate::channels::store::{self, MessageScope, NewChannel, NewMessage};
use crate::channels::threads::{self, NewThread, ThreadUpdate};
use crate::channels::support::models::{
    Case, Inbox, InboxCreateRequest, InboxUpdateRequest,
};
use crate::database::DbPool;

fn public_key() -> String {
    // Capability URL for the widget; 64 hex chars is plenty of entropy.
    format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    )
}

fn settings_of(channel: &Channel) -> SupportSettings {
    serde_json::from_value(channel.settings.clone()).unwrap_or_default()
}

fn inbox_from_channel(channel: Channel) -> Inbox {
    let settings = settings_of(&channel);
    Inbox {
        channel_id: channel.id,
        name: channel.name,
        topic: channel.topic,
        archived: channel.archived,
        public_key: settings.public_key.unwrap_or_default(),
        auto_reply: settings.auto_reply.unwrap_or_else(|| "all".to_string()),
        greeting: settings.greeting,
        offline_message: settings.offline_message,
        default_locale: settings
            .default_locale
            .unwrap_or_else(|| "zh-CN".to_string()),
        thread_silence_minutes: settings
            .thread_silence_minutes
            .unwrap_or(DEFAULT_THREAD_SILENCE_MINUTES),
        created_at: channel.created_at,
        updated_at: channel.updated_at,
    }
}

#[derive(Debug, FromRow)]
struct CaseRow {
    thread_id: String,
    channel_id: String,
    connector_id: Option<String>,
    contact_id: String,
    contact_name: String,
    contact_email: Option<String>,
    subject: Option<String>,
    last_activity_at: String,
    closed_at: Option<String>,
    close_reason: Option<String>,
    message_count: i64,
    last_message_id: Option<String>,
    archived: i64,
    locked: i64,
    created_at: String,
    updated_at: String,
}

impl From<CaseRow> for Case {
    fn from(row: CaseRow) -> Self {
        let status = if row.closed_at.is_some() { "closed" } else { "open" };
        Self {
            thread_id: row.thread_id,
            channel_id: row.channel_id,
            connector_id: row.connector_id,
            contact_id: row.contact_id,
            contact_name: row.contact_name,
            contact_email: row.contact_email,
            subject: row.subject,
            status: status.to_string(),
            last_activity_at: store::parse_ts(&row.last_activity_at),
            closed_at: store::parse_ts_opt(row.closed_at.as_deref()),
            close_reason: row.close_reason,
            message_count: row.message_count,
            last_message_id: row.last_message_id,
            archived: row.archived != 0,
            locked: row.locked != 0,
            created_at: store::parse_ts(&row.created_at),
            updated_at: store::parse_ts(&row.updated_at),
        }
    }
}

const CASE_SELECT: &str = r#"
    SELECT s.thread_id, s.channel_id, s.connector_id, s.contact_id,
           ct.display_name AS contact_name, ct.email AS contact_email,
           COALESCE(s.subject, t.name) AS subject,
           s.last_activity_at, s.closed_at, s.close_reason,
           t.message_count, t.last_message_id, t.archived, t.locked,
           s.created_at, s.updated_at
    FROM support_cases s
    JOIN threads t ON t.id = s.thread_id
    JOIN external_contacts ct ON ct.id = s.contact_id
"#;

// ---------------------------------------------------------------------------
// Inboxes (support channels + channels.settings)
// ---------------------------------------------------------------------------

pub async fn fetch_inbox(pool: &DbPool, channel_id: &str) -> Result<Option<Inbox>, ChannelsError> {
    let Some(channel) = store::get_channel(pool, channel_id).await? else {
        return Ok(None);
    };
    if channel.kind != ChannelKind::Support {
        return Ok(None);
    }
    Ok(Some(inbox_from_channel(channel)))
}

pub async fn list_inboxes(pool: &DbPool) -> Result<Vec<Inbox>, ChannelsError> {
    let rows: Vec<(String,)> = sqlx::query_as(
        "SELECT id FROM channels WHERE kind = 'support' ORDER BY position ASC, id ASC",
    )
    .fetch_all(pool)
    .await?;

    let mut inboxes = Vec::with_capacity(rows.len());
    for (id,) in rows {
        if let Some(inbox) = fetch_inbox(pool, &id).await? {
            inboxes.push(inbox);
        }
    }
    Ok(inboxes)
}

pub async fn create_inbox(
    pool: &DbPool,
    owner_identity_id: &str,
    request: &InboxCreateRequest,
) -> Result<(Inbox, ChannelEvent), ChannelsError> {
    let name = request.name.trim();
    if name.is_empty() {
        return Err(ChannelsError::bad_request(
            "invalid_name",
            "inbox name is required",
        ));
    }

    let settings = SupportSettings {
        public_key: Some(public_key()),
        auto_reply: Some(
            request
                .auto_reply
                .clone()
                .unwrap_or_else(|| "all".to_string()),
        ),
        greeting: request.greeting.clone(),
        offline_message: request.offline_message.clone(),
        default_locale: Some(
            request
                .default_locale
                .clone()
                .unwrap_or_else(|| "zh-CN".to_string()),
        ),
        thread_silence_minutes: Some(
            request
                .thread_silence_minutes
                .unwrap_or(DEFAULT_THREAD_SILENCE_MINUTES),
        ),
    };
    let value = serde_json::to_value(&settings).unwrap_or_else(|_| json!({}));
    kinds::validate_settings(ChannelKind::Support, &value)
        .map_err(|reason| ChannelsError::bad_request("invalid_settings", reason))?;

    let (channel, event) = store::create_channel(
        pool,
        NewChannel {
            owner_identity_id,
            kind: ChannelKind::Support,
            name: Some(name),
            topic: request.topic.as_deref(),
            position: 0,
            recipients: &[],
            settings: &value,
        },
    )
    .await?;

    let inbox = inbox_from_channel(channel);
    Ok((inbox, event))
}

pub async fn update_inbox(
    pool: &DbPool,
    channel_id: &str,
    request: &InboxUpdateRequest,
) -> Result<Option<(Inbox, ChannelEvent)>, ChannelsError> {
    let Some(channel) = store::get_channel(pool, channel_id).await? else {
        return Ok(None);
    };
    if channel.kind != ChannelKind::Support {
        return Ok(None);
    }

    let mut settings = settings_of(&channel);
    if let Some(auto_reply) = request.auto_reply.clone() {
        settings.auto_reply = Some(auto_reply);
    }
    if let Some(greeting) = request.greeting.clone() {
        settings.greeting = Some(greeting);
    }
    if let Some(offline_message) = request.offline_message.clone() {
        settings.offline_message = Some(offline_message);
    }
    if let Some(default_locale) = request.default_locale.clone() {
        settings.default_locale = Some(default_locale);
    }
    if let Some(minutes) = request.thread_silence_minutes {
        settings.thread_silence_minutes = Some(minutes);
    }
    if settings.public_key.is_none() {
        settings.public_key = Some(public_key());
    }

    let value = serde_json::to_value(&settings).unwrap_or_else(|_| json!({}));
    kinds::validate_settings(ChannelKind::Support, &value)
        .map_err(|reason| ChannelsError::bad_request("invalid_settings", reason))?;

    let updated = store::update_channel(
        pool,
        channel_id,
        store::ChannelUpdate {
            name: request.name.as_deref(),
            topic: request.topic.as_deref(),
            position: None,
            archived: request.archived,
            settings: Some(value),
        },
    )
    .await?
    .ok_or(ChannelsError::NotFound("inbox"))?;

    Ok(Some((inbox_from_channel(updated.0), updated.1)))
}

pub async fn delete_inbox(
    pool: &DbPool,
    channel_id: &str,
) -> Result<Option<ChannelEvent>, ChannelsError> {
    store::delete_channel(pool, channel_id).await
}

// ---------------------------------------------------------------------------
// External contacts
// ---------------------------------------------------------------------------

/// Upsert the external person for `(channel, external_key)` and return its id.
pub async fn upsert_contact(
    pool: &DbPool,
    channel_id: &str,
    external_key: &str,
    display_name: &str,
    email: Option<&str>,
    reply_to: Option<&str>,
) -> Result<String, ChannelsError> {
    let now = store::now_iso();
    sqlx::query(
        r#"
        INSERT INTO external_contacts
            (id, channel_id, external_key, display_name, email, reply_to,
             first_seen_at, last_seen_at)
        VALUES (?, ?, ?, ?, ?, ?, ?, ?)
        ON CONFLICT(channel_id, external_key) DO UPDATE SET
            display_name = CASE
                WHEN excluded.display_name <> '' THEN excluded.display_name
                ELSE external_contacts.display_name
            END,
            email = COALESCE(excluded.email, external_contacts.email),
            reply_to = COALESCE(excluded.reply_to, external_contacts.reply_to),
            last_seen_at = excluded.last_seen_at
        "#,
    )
    .bind(uuid::Uuid::new_v4().to_string())
    .bind(channel_id)
    .bind(external_key)
    .bind(display_name)
    .bind(email)
    .bind(reply_to)
    .bind(&now)
    .bind(&now)
    .execute(pool)
    .await?;

    let row: (String,) = sqlx::query_as(
        "SELECT id FROM external_contacts WHERE channel_id = ? AND external_key = ?",
    )
    .bind(channel_id)
    .bind(external_key)
    .fetch_one(pool)
    .await?;
    Ok(row.0)
}

// ---------------------------------------------------------------------------
// Tickets (threads + support_cases)
// ---------------------------------------------------------------------------

pub async fn fetch_case(pool: &DbPool, thread_id: &str) -> Result<Option<Case>, ChannelsError> {
    let row = sqlx::query_as::<_, CaseRow>(&format!("{CASE_SELECT} WHERE s.thread_id = ?"))
        .bind(thread_id)
        .fetch_optional(pool)
        .await?;
    Ok(row.map(Case::from))
}

pub async fn list_cases(
    pool: &DbPool,
    channel_id: &str,
    status: Option<&str>,
    before: Option<&str>,
    limit: u32,
) -> Result<Vec<Case>, ChannelsError> {
    if let Some(status) = status {
        if !crate::channels::support::models::CASE_STATUSES.contains(&status) {
            return Err(ChannelsError::bad_request(
                "invalid_status",
                "status must be open or closed",
            ));
        }
    }
    let limit = limit.clamp(1, 100) as i64;
    let mut sql = format!("{CASE_SELECT} WHERE s.channel_id = ?");
    match status {
        Some("open") => sql.push_str(" AND s.closed_at IS NULL"),
        Some("closed") => sql.push_str(" AND s.closed_at IS NOT NULL"),
        _ => {}
    }
    if before.is_some() {
        sql.push_str(" AND s.last_activity_at < ?");
    }
    sql.push_str(" ORDER BY s.last_activity_at DESC, s.thread_id DESC LIMIT ?");

    let mut query = sqlx::query_as::<_, CaseRow>(&sql).bind(channel_id);
    if let Some(before) = before {
        query = query.bind(before);
    }
    let rows = query.bind(limit).fetch_all(pool).await?;
    Ok(rows.into_iter().map(Case::from).collect())
}

pub struct NewCase<'a> {
    pub channel_id: &'a str,
    pub owner_identity_id: &'a str,
    pub external_key: Option<&'a str>,
    pub contact_name: Option<&'a str>,
    pub contact_email: Option<&'a str>,
    pub subject: Option<&'a str>,
}

pub async fn create_case(
    pool: &DbPool,
    new: NewCase<'_>,
) -> Result<(Case, ChannelEvent), ChannelsError> {
    let external_key = new
        .external_key
        .map(str::to_string)
        .unwrap_or_else(|| format!("manual:{}", uuid::Uuid::new_v4()));
    let contact_id = upsert_contact(
        pool,
        new.channel_id,
        &external_key,
        new.contact_name.unwrap_or(""),
        new.contact_email,
        None,
    )
    .await?;

    // A ticket is a thread under the inbox; the thread's name is the subject.
    let (thread, thread_event) = threads::create_thread(
        pool,
        NewThread {
            channel_id: new.channel_id,
            root_message_id: None,
            owner_identity_id: new.owner_identity_id,
            name: new.subject,
            is_private: false,
            auto_archive_duration: 10080,
            settings: json!({}),
        },
    )
    .await?;

    let now = store::now_iso();
    let inserted = sqlx::query(
        r#"
        INSERT INTO support_cases
            (thread_id, channel_id, contact_id, subject, last_activity_at, created_at, updated_at)
        VALUES (?, ?, ?, ?, ?, ?, ?)
        "#,
    )
    .bind(&thread.id)
    .bind(new.channel_id)
    .bind(&contact_id)
    .bind(new.subject)
    .bind(&now)
    .bind(&now)
    .bind(&now)
    .execute(pool)
    .await;

    match inserted {
        Ok(_) => {}
        Err(error) if store::is_unique_violation(&error) => {
            // `ux_support_cases_open_contact`: this contact already has an open
            // ticket in this inbox.
            let _ = threads::delete_thread(pool, &thread.id).await;
            return Err(ChannelsError::conflict(
                "open_case_exists",
                "this contact already has an open ticket in this inbox",
            ));
        }
        Err(error) => {
            let _ = threads::delete_thread(pool, &thread.id).await;
            return Err(error.into());
        }
    }

    let case = fetch_case(pool, &thread.id)
        .await?
        .ok_or_else(|| ChannelsError::internal("created case disappeared"))?;
    Ok((case, thread_event))
}

pub struct CasePatch<'a> {
    pub subject: Option<&'a str>,
    pub status: Option<&'a str>,
}

pub async fn update_case(
    pool: &DbPool,
    thread_id: &str,
    patch: CasePatch<'_>,
) -> Result<Option<Case>, ChannelsError> {
    let Some(current) = fetch_case(pool, thread_id).await? else {
        return Ok(None);
    };
    if let Some(status) = patch.status {
        if !crate::channels::support::models::CASE_STATUSES.contains(&status) {
            return Err(ChannelsError::bad_request(
                "invalid_status",
                "status must be open or closed",
            ));
        }
    }

    let now = store::now_iso();
    let (closed_at, close_reason) = match patch.status {
        Some("closed") => (Some(now.clone()), Some("manual".to_string())),
        Some("open") => (None, None),
        _ => (
            current.closed_at.map(|value| value.to_rfc3339()),
            current.close_reason.clone(),
        ),
    };

    sqlx::query(
        r#"
        UPDATE support_cases SET
            subject = COALESCE(?, subject),
            closed_at = ?,
            close_reason = ?,
            updated_at = ?
        WHERE thread_id = ?
        "#,
    )
    .bind(patch.subject)
    .bind(closed_at)
    .bind(close_reason)
    .bind(&now)
    .bind(thread_id)
    .execute(pool)
    .await?;

    if let Some(subject) = patch.subject {
        let _ = threads::update_thread(
            pool,
            thread_id,
            ThreadUpdate {
                name: Some(subject),
                ..Default::default()
            },
        )
        .await;
    }

    fetch_case(pool, thread_id).await
}

// ---------------------------------------------------------------------------
// Ticket messages
// ---------------------------------------------------------------------------

pub struct CaseReply<'a> {
    pub content: &'a str,
    pub sender_id: &'a str,
    pub sender_name: &'a str,
    pub client_msg_id: Option<&'a str>,
}

/// Write an outbound reply. Enqueues a delivery only when the ticket is bound to
/// a connector (manual tickets have nowhere to deliver to).
pub async fn send_case_message(
    pool: &DbPool,
    case: &Case,
    reply: CaseReply<'_>,
) -> Result<(ChannelMessage, Option<ChannelEvent>), ChannelsError> {
    let (message, event) = store::create_message(
        pool,
        NewMessage {
            channel_id: &case.channel_id,
            thread_id: Some(&case.thread_id),
            sender_id: reply.sender_id,
            sender_kind: SenderKind::User,
            sender_name: reply.sender_name,
            content: reply.content,
            embeds: &[],
            attachments: &[],
            mentions: &[],
            reference_id: None,
            client_msg_id: reply.client_msg_id,
        },
    )
    .await?;

    let now = store::now_iso();
    sqlx::query(
        "UPDATE support_cases SET last_activity_at = ?, updated_at = ? WHERE thread_id = ?",
    )
    .bind(&now)
    .bind(&now)
    .bind(&case.thread_id)
    .execute(pool)
    .await?;

    if let Some(connector_id) = case.connector_id.as_deref() {
        // TODO(email-connector): fold the enqueue into the message transaction.
        sqlx::query(
            r#"
            INSERT INTO outbox
                (message_id, connector_id, thread_id, state, attempts, next_attempt_at, created_at)
            VALUES (?, ?, ?, 'pending', 0, ?, ?)
            "#,
        )
        .bind(&message.id)
        .bind(connector_id)
        .bind(&case.thread_id)
        .bind(&now)
        .bind(&now)
        .execute(pool)
        .await?;
    }

    Ok((message, event))
}

/// Internal note: visible in the workspace only, never delivered to the contact.
pub async fn create_case_note(
    pool: &DbPool,
    case: &Case,
    identity_id: &str,
    sender_name: &str,
    content: &str,
) -> Result<(ChannelMessage, Option<ChannelEvent>), ChannelsError> {
    store::create_message(
        pool,
        NewMessage {
            channel_id: &case.channel_id,
            thread_id: Some(&case.thread_id),
            sender_id: identity_id,
            sender_kind: SenderKind::System,
            sender_name,
            content,
            embeds: &[],
            attachments: &[],
            mentions: &[],
            reference_id: None,
            client_msg_id: None,
        },
    )
    .await
}

pub async fn case_messages(
    pool: &DbPool,
    thread_id: &str,
    before: Option<&str>,
    after: Option<&str>,
    limit: u32,
) -> Result<Vec<ChannelMessage>, ChannelsError> {
    store::list_messages(pool, MessageScope::Thread(thread_id), before, after, limit).await
}

// ---------------------------------------------------------------------------
// Stats
// ---------------------------------------------------------------------------

pub async fn inbox_stats(
    pool: &DbPool,
    channel_id: &str,
) -> Result<Value, ChannelsError> {
    let row: (i64, i64) = sqlx::query_as(
        r#"
        SELECT COUNT(*),
               COALESCE(SUM(CASE WHEN closed_at IS NULL THEN 1 ELSE 0 END), 0)
        FROM support_cases WHERE channel_id = ?
        "#,
    )
    .bind(channel_id)
    .fetch_one(pool)
    .await?;
    let (total, open) = row;
    Ok(json!({
        "total": total,
        "open": open,
        "closed": total - open,
    }))
}
