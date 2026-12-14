//! SQLite persistence for support inboxes, agents, contacts and tickets.

use serde_json::{json, Value};
use sqlx::FromRow;

use crate::channels::error::ChannelsError;
use crate::channels::models::{ChannelEvent, ChannelKind, ChannelMessage, SenderKind};
use crate::channels::store::{self, MessageScope, NewChannel, NewMessage};
use crate::channels::threads::{self, NewThread, ThreadUpdate};
use crate::channels::support::models::{
    Agent, Case, Inbox, InboxCreateRequest, InboxUpdateRequest,
};
use crate::database::DbPool;

fn public_key() -> String {
    // Capability URL for the widget; 64 hex chars is plenty of entropy.
    format!("{}{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple())
}

#[derive(Debug, FromRow)]
struct InboxRow {
    channel_id: String,
    name: Option<String>,
    topic: Option<String>,
    archived: i64,
    public_key: String,
    auto_reply: String,
    greeting: Option<String>,
    offline_message: Option<String>,
    default_locale: String,
    assignment: String,
    faq_threshold: f64,
    created_at: String,
    updated_at: String,
}

impl From<InboxRow> for Inbox {
    fn from(row: InboxRow) -> Self {
        Self {
            channel_id: row.channel_id,
            name: row.name,
            topic: row.topic,
            archived: row.archived != 0,
            public_key: row.public_key,
            auto_reply: row.auto_reply,
            greeting: row.greeting,
            offline_message: row.offline_message,
            default_locale: row.default_locale,
            assignment: row.assignment,
            faq_threshold: row.faq_threshold,
            created_at: store::parse_ts(&row.created_at),
            updated_at: store::parse_ts(&row.updated_at),
        }
    }
}

#[derive(Debug, FromRow)]
struct CaseRow {
    thread_id: String,
    inbox_channel_id: String,
    connector_id: Option<String>,
    contact_id: String,
    contact_name: String,
    subject: Option<String>,
    status: String,
    priority: String,
    assignee_identity_id: Option<String>,
    tags: String,
    mode: String,
    message_count: i64,
    last_message_id: Option<String>,
    archived: i64,
    locked: i64,
    first_response_at: Option<String>,
    resolved_at: Option<String>,
    closed_at: Option<String>,
    created_at: String,
    updated_at: String,
}

impl From<CaseRow> for Case {
    fn from(row: CaseRow) -> Self {
        Self {
            thread_id: row.thread_id,
            inbox_channel_id: row.inbox_channel_id,
            connector_id: row.connector_id,
            contact_id: row.contact_id,
            contact_name: row.contact_name,
            subject: row.subject,
            status: row.status,
            priority: row.priority,
            assignee_identity_id: row.assignee_identity_id,
            tags: serde_json::from_str(&row.tags).unwrap_or_else(|_| json!([])),
            mode: row.mode,
            message_count: row.message_count,
            last_message_id: row.last_message_id,
            archived: row.archived != 0,
            locked: row.locked != 0,
            first_response_at: store::parse_ts_opt(row.first_response_at.as_deref()),
            resolved_at: store::parse_ts_opt(row.resolved_at.as_deref()),
            closed_at: store::parse_ts_opt(row.closed_at.as_deref()),
            created_at: store::parse_ts(&row.created_at),
            updated_at: store::parse_ts(&row.updated_at),
        }
    }
}

const INBOX_SELECT: &str = r#"
    SELECT c.id AS channel_id, c.name, c.topic, c.archived, i.public_key, i.auto_reply,
           i.greeting, i.offline_message, i.default_locale, i.assignment, i.faq_threshold,
           i.created_at, i.updated_at
    FROM channels c
    JOIN support_inboxes i ON i.channel_id = c.id
"#;

const CASE_SELECT: &str = r#"
    SELECT s.thread_id, s.inbox_channel_id, s.connector_id, s.contact_id,
           ct.display_name AS contact_name, s.subject, s.status, s.priority,
           s.assignee_identity_id, s.tags, s.mode, t.message_count, t.last_message_id,
           t.archived, t.locked, s.first_response_at, s.resolved_at, s.closed_at,
           s.created_at, s.updated_at
    FROM support_cases s
    JOIN threads t ON t.id = s.thread_id
    JOIN support_contacts ct ON ct.id = s.contact_id
"#;

pub async fn fetch_inbox(pool: &DbPool, channel_id: &str) -> Result<Option<Inbox>, ChannelsError> {
    let row = sqlx::query_as::<_, InboxRow>(&format!("{INBOX_SELECT} WHERE c.id = ?"))
        .bind(channel_id)
        .fetch_optional(pool)
        .await?;
    Ok(row.map(Inbox::from))
}

pub async fn list_inboxes(pool: &DbPool) -> Result<Vec<Inbox>, ChannelsError> {
    let rows = sqlx::query_as::<_, InboxRow>(&format!(
        "{INBOX_SELECT} WHERE c.kind = 'support' ORDER BY c.position ASC, c.id ASC"
    ))
    .fetch_all(pool)
    .await?;
    Ok(rows.into_iter().map(Inbox::from).collect())
}

pub async fn create_inbox(
    pool: &DbPool,
    owner_identity_id: &str,
    request: &InboxCreateRequest,
) -> Result<(Inbox, ChannelEvent), ChannelsError> {
    let name = request.name.trim();
    if name.is_empty() {
        return Err(ChannelsError::bad_request("invalid_name", "inbox name is required"));
    }
    validate_auto_reply(request.auto_reply.as_deref())?;
    validate_assignment(request.assignment.as_deref())?;

    // The channel is the inbox container; the side row carries support settings.
    let (channel, event) = store::create_channel(
        pool,
        NewChannel {
            owner_identity_id,
            kind: ChannelKind::Support,
            name: Some(name),
            topic: request.topic.as_deref(),
            position: 0,
            recipients: &[],
            settings: &json!({}),
        },
    )
    .await?;

    let now = store::now_iso();
    let inserted = sqlx::query(
        r#"
        INSERT INTO support_inboxes
            (channel_id, public_key, auto_reply, greeting, offline_message, business_hours,
             default_locale, assignment, faq_threshold, created_at, updated_at)
        VALUES (?, ?, ?, ?, ?, '{}', ?, ?, ?, ?, ?)
        "#,
    )
    .bind(&channel.id)
    .bind(public_key())
    .bind(request.auto_reply.as_deref().unwrap_or("faq_only"))
    .bind(request.greeting.as_deref())
    .bind(request.offline_message.as_deref())
    .bind(request.default_locale.as_deref().unwrap_or("zh-CN"))
    .bind(request.assignment.as_deref().unwrap_or("manual"))
    .bind(request.faq_threshold.unwrap_or(0.35))
    .bind(&now)
    .bind(&now)
    .execute(pool)
    .await;

    if let Err(error) = inserted {
        // Keep the workspace free of a half-created inbox.
        let _ = store::delete_channel(pool, &channel.id).await;
        return Err(error.into());
    }

    let inbox = fetch_inbox(pool, &channel.id)
        .await?
        .ok_or_else(|| ChannelsError::internal("created inbox disappeared"))?;
    Ok((inbox, event))
}

pub async fn update_inbox(
    pool: &DbPool,
    channel_id: &str,
    request: &InboxUpdateRequest,
) -> Result<Option<(Inbox, ChannelEvent)>, ChannelsError> {
    if request.auto_reply.is_some() {
        validate_auto_reply(request.auto_reply.as_deref())?;
    }
    if request.assignment.is_some() {
        validate_assignment(request.assignment.as_deref())?;
    }
    if request.faq_threshold.is_some_and(|value| !(0.0..=1.0).contains(&value)) {
        return Err(ChannelsError::bad_request(
            "invalid_faq_threshold",
            "faq_threshold must be between 0 and 1",
        ));
    }

    let current = fetch_inbox(pool, channel_id)
        .await?
        .ok_or(ChannelsError::NotFound("inbox"))?;

    sqlx::query(
        r#"
        UPDATE support_inboxes SET
            auto_reply = COALESCE(?, auto_reply),
            greeting = COALESCE(?, greeting),
            offline_message = COALESCE(?, offline_message),
            default_locale = COALESCE(?, default_locale),
            assignment = COALESCE(?, assignment),
            faq_threshold = COALESCE(?, faq_threshold),
            updated_at = ?
        WHERE channel_id = ?
        "#,
    )
    .bind(request.auto_reply.as_deref())
    .bind(request.greeting.as_deref())
    .bind(request.offline_message.as_deref())
    .bind(request.default_locale.as_deref())
    .bind(request.assignment.as_deref())
    .bind(request.faq_threshold)
    .bind(store::now_iso())
    .bind(channel_id)
    .execute(pool)
    .await?;

    let updated = store::update_channel(
        pool,
        channel_id,
        store::ChannelUpdate {
            name: request.name.as_deref(),
            topic: request.topic.as_deref(),
            position: None,
            archived: request.archived,
            settings: None,
        },
    )
    .await?
    .ok_or(ChannelsError::NotFound("inbox"))?;

    let inbox = fetch_inbox(pool, channel_id)
        .await?
        .ok_or_else(|| ChannelsError::internal("updated inbox disappeared"))?;
    let _ = current;
    Ok(Some((inbox, updated.1)))
}

pub async fn delete_inbox(
    pool: &DbPool,
    channel_id: &str,
) -> Result<Option<ChannelEvent>, ChannelsError> {
    store::delete_channel(pool, channel_id).await
}

// ---------------------------------------------------------------------------
// Agents
// ---------------------------------------------------------------------------

pub async fn list_agents(pool: &DbPool, inbox_channel_id: &str) -> Result<Vec<Agent>, ChannelsError> {
    let rows: Vec<(String, Option<String>, String, String)> = sqlx::query_as(
        r#"
        SELECT a.identity_id, u.display_name, a.role, a.created_at
        FROM support_agents a
        LEFT JOIN user_identities ui ON ui.id = a.identity_id
        LEFT JOIN users u ON u.id = ui.user_id
        WHERE a.inbox_channel_id = ?
        ORDER BY a.created_at ASC
        "#,
    )
    .bind(inbox_channel_id)
    .fetch_all(pool)
    .await?;

    Ok(rows
        .into_iter()
        .map(|(identity_id, display_name, role, created_at)| Agent {
            display_name: display_name
                .filter(|name| !name.trim().is_empty())
                .unwrap_or_else(|| identity_id.clone()),
            identity_id,
            role,
            created_at: store::parse_ts(&created_at),
        })
        .collect())
}

pub async fn upsert_agent(
    pool: &DbPool,
    inbox_channel_id: &str,
    identity_id: &str,
    role: &str,
) -> Result<(), ChannelsError> {
    sqlx::query(
        r#"
        INSERT INTO support_agents (inbox_channel_id, identity_id, role, created_at)
        VALUES (?, ?, ?, ?)
        ON CONFLICT(inbox_channel_id, identity_id) DO UPDATE SET role = excluded.role
        "#,
    )
    .bind(inbox_channel_id)
    .bind(identity_id)
    .bind(role)
    .bind(store::now_iso())
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn remove_agent(
    pool: &DbPool,
    inbox_channel_id: &str,
    identity_id: &str,
) -> Result<(), ChannelsError> {
    sqlx::query("DELETE FROM support_agents WHERE inbox_channel_id = ? AND identity_id = ?")
        .bind(inbox_channel_id)
        .bind(identity_id)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn is_agent(
    pool: &DbPool,
    inbox_channel_id: &str,
    identity_id: &str,
) -> Result<bool, ChannelsError> {
    let row: Option<(i64,)> = sqlx::query_as(
        "SELECT 1 FROM support_agents WHERE inbox_channel_id = ? AND identity_id = ?",
    )
    .bind(inbox_channel_id)
    .bind(identity_id)
    .fetch_optional(pool)
    .await?;
    Ok(row.is_some())
}

pub async fn agent_inboxes(
    pool: &DbPool,
    identity_id: &str,
) -> Result<Vec<String>, ChannelsError> {
    let rows: Vec<(String,)> =
        sqlx::query_as("SELECT inbox_channel_id FROM support_agents WHERE identity_id = ?")
            .bind(identity_id)
            .fetch_all(pool)
            .await?;
    Ok(rows.into_iter().map(|(id,)| id).collect())
}

// ---------------------------------------------------------------------------
// Contacts
// ---------------------------------------------------------------------------

pub async fn upsert_contact(
    pool: &DbPool,
    inbox_channel_id: &str,
    external_key: &str,
    display_name: &str,
) -> Result<String, ChannelsError> {
    let now = store::now_iso();
    sqlx::query(
        r#"
        INSERT INTO support_contacts
            (id, inbox_channel_id, external_key, display_name, first_seen_at, last_seen_at)
        VALUES (?, ?, ?, ?, ?, ?)
        ON CONFLICT(inbox_channel_id, external_key) DO UPDATE SET
            display_name = CASE
                WHEN excluded.display_name <> '' THEN excluded.display_name
                ELSE support_contacts.display_name
            END,
            last_seen_at = excluded.last_seen_at
        "#,
    )
    .bind(uuid::Uuid::new_v4().to_string())
    .bind(inbox_channel_id)
    .bind(external_key)
    .bind(display_name)
    .bind(&now)
    .bind(&now)
    .execute(pool)
    .await?;

    let row: (String,) = sqlx::query_as(
        "SELECT id FROM support_contacts WHERE inbox_channel_id = ? AND external_key = ?",
    )
    .bind(inbox_channel_id)
    .bind(external_key)
    .fetch_one(pool)
    .await?;
    Ok(row.0)
}

// ---------------------------------------------------------------------------
// Cases (threads + side table)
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
    inbox_channel_id: &str,
    status: Option<&str>,
    assignee: Option<&str>,
    before: Option<&str>,
    limit: u32,
) -> Result<Vec<Case>, ChannelsError> {
    let limit = limit.clamp(1, 100) as i64;
    let mut sql = format!("{CASE_SELECT} WHERE s.inbox_channel_id = ?");
    if status.is_some() {
        sql.push_str(" AND s.status = ?");
    }
    if assignee.is_some() {
        sql.push_str(" AND s.assignee_identity_id = ?");
    }
    if before.is_some() {
        sql.push_str(" AND s.updated_at < ?");
    }
    sql.push_str(" ORDER BY s.updated_at DESC LIMIT ?");

    let mut query = sqlx::query_as::<_, CaseRow>(&sql).bind(inbox_channel_id);
    if let Some(status) = status {
        query = query.bind(status);
    }
    if let Some(assignee) = assignee {
        query = query.bind(assignee);
    }
    if let Some(before) = before {
        query = query.bind(before);
    }
    let rows = query.bind(limit).fetch_all(pool).await?;
    Ok(rows.into_iter().map(Case::from).collect())
}

pub struct NewCase<'a> {
    pub inbox_channel_id: &'a str,
    pub owner_identity_id: &'a str,
    pub external_key: Option<&'a str>,
    pub contact_name: Option<&'a str>,
    pub subject: Option<&'a str>,
    pub priority: Option<&'a str>,
    pub assignee_identity_id: Option<&'a str>,
    pub tags: Option<Value>,
}

pub async fn create_case(
    pool: &DbPool,
    new: NewCase<'_>,
) -> Result<(Case, ChannelEvent), ChannelsError> {
    if let Some(priority) = new.priority {
        validate_priority(priority)?;
    }

    let external_key = new
        .external_key
        .map(str::to_string)
        .unwrap_or_else(|| format!("manual:{}", uuid::Uuid::new_v4()));
    let contact_id = upsert_contact(
        pool,
        new.inbox_channel_id,
        &external_key,
        new.contact_name.unwrap_or(""),
    )
    .await?;

    // A ticket is a thread under the inbox; the thread's name is the subject.
    let (thread, thread_event) = threads::create_thread(
        pool,
        NewThread {
            channel_id: new.inbox_channel_id,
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
            (thread_id, inbox_channel_id, contact_id, subject, status, priority,
             assignee_identity_id, tags, mode, created_at, updated_at)
        VALUES (?, ?, ?, ?, 'open', ?, ?, ?, 'ai', ?, ?)
        "#,
    )
    .bind(&thread.id)
    .bind(new.inbox_channel_id)
    .bind(&contact_id)
    .bind(new.subject)
    .bind(new.priority.unwrap_or("normal"))
    .bind(new.assignee_identity_id)
    .bind(serde_json::to_string(&new.tags.unwrap_or_else(|| json!([]))).unwrap())
    .bind(&now)
    .bind(&now)
    .execute(pool)
    .await;

    if let Err(error) = inserted {
        let _ = threads::delete_thread(pool, &thread.id).await;
        return Err(error.into());
    }

    let case = fetch_case(pool, &thread.id)
        .await?
        .ok_or_else(|| ChannelsError::internal("created case disappeared"))?;
    Ok((case, thread_event))
}

pub struct CasePatch<'a> {
    pub subject: Option<&'a str>,
    pub status: Option<&'a str>,
    pub priority: Option<&'a str>,
    pub assignee_identity_id: Option<&'a str>,
    pub tags: Option<Value>,
    pub mode: Option<&'a str>,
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
            return Err(ChannelsError::bad_request("invalid_status", "unknown case status"));
        }
    }
    if let Some(priority) = patch.priority {
        validate_priority(priority)?;
    }
    if let Some(mode) = patch.mode {
        if !crate::channels::support::models::CASE_MODES.contains(&mode) {
            return Err(ChannelsError::bad_request("invalid_mode", "unknown case mode"));
        }
    }

    let now = chrono::Utc::now();
    let resolved_at = match patch.status {
        Some("resolved") => Some(store::now_iso()),
        Some("open") | Some("pending") => None,
        _ => current.resolved_at.map(|value| value.to_rfc3339()),
    };
    let closed_at = match patch.status {
        Some("closed") => Some(store::now_iso()),
        Some("open") | Some("pending") | Some("resolved") => None,
        _ => current.closed_at.map(|value| value.to_rfc3339()),
    };

    sqlx::query(
        r#"
        UPDATE support_cases SET
            subject = COALESCE(?, subject),
            status = COALESCE(?, status),
            priority = COALESCE(?, priority),
            assignee_identity_id = COALESCE(?, assignee_identity_id),
            tags = COALESCE(?, tags),
            mode = COALESCE(?, mode),
            resolved_at = ?,
            closed_at = ?,
            updated_at = ?
        WHERE thread_id = ?
        "#,
    )
    .bind(patch.subject)
    .bind(patch.status)
    .bind(patch.priority)
    .bind(patch.assignee_identity_id)
    .bind(
        patch
            .tags
            .as_ref()
            .map(|tags| serde_json::to_string(tags).unwrap_or_else(|_| "[]".into())),
    )
    .bind(patch.mode)
    .bind(resolved_at)
    .bind(closed_at)
    .bind(now.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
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
// Case messages
// ---------------------------------------------------------------------------

pub struct CaseReply<'a> {
    pub content: &'a str,
    pub sender_id: &'a str,
    pub sender_name: &'a str,
    pub client_msg_id: Option<&'a str>,
}

/// Write an outbound reply. Enqueues a delivery only when the case is bound to a
/// connector (manual cases have nowhere to deliver to).
pub async fn send_case_message(
    pool: &DbPool,
    case: &Case,
    reply: CaseReply<'_>,
) -> Result<(ChannelMessage, Option<ChannelEvent>), ChannelsError> {
    let (message, event) = store::create_message(
        pool,
        NewMessage {
            channel_id: &case.inbox_channel_id,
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

    if let Some(connector_id) = case.connector_id.as_deref() {
        // TODO(connectors): fold this into the message transaction once the
        // outbox worker lands; today the window is a single INSERT.
        let now = store::now_iso();
        sqlx::query(
            r#"
            INSERT INTO support_outbox
                (id, connector_id, thread_id, message_id, idempotency_key, payload, state,
                 attempts, next_attempt_at, created_at)
            VALUES (?, ?, ?, ?, ?, '{}', 'pending', 0, ?, ?)
            "#,
        )
        .bind(uuid::Uuid::new_v4().to_string())
        .bind(connector_id)
        .bind(&case.thread_id)
        .bind(&message.id)
        .bind(format!("{}:{}", connector_id, message.id))
        .bind(&now)
        .bind(&now)
        .execute(pool)
        .await?;
    }

    if case.first_response_at.is_none() {
        sqlx::query(
            "UPDATE support_cases SET first_response_at = ? WHERE thread_id = ? AND first_response_at IS NULL",
        )
        .bind(store::now_iso())
        .bind(&case.thread_id)
        .execute(pool)
        .await?;
    }

    Ok((message, event))
}

/// Internal note: visible to agents only, never delivered to the contact.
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
            channel_id: &case.inbox_channel_id,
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
    inbox_channel_id: &str,
) -> Result<serde_json::Value, ChannelsError> {
    let rows: Vec<(String, i64)> = sqlx::query_as(
        "SELECT status, COUNT(*) FROM support_cases WHERE inbox_channel_id = ? GROUP BY status",
    )
    .bind(inbox_channel_id)
    .fetch_all(pool)
    .await?;

    let mut stats = json!({ "total": 0, "open": 0, "pending": 0, "resolved": 0, "closed": 0 });
    let mut total = 0;
    for (status, count) in rows {
        total += count;
        if let Some(object) = stats.as_object_mut() {
            object.insert(status, json!(count));
        }
    }
    if let Some(object) = stats.as_object_mut() {
        object.insert("total".to_string(), json!(total));
    }
    Ok(stats)
}

// ---------------------------------------------------------------------------
// Validation
// ---------------------------------------------------------------------------

fn validate_auto_reply(value: Option<&str>) -> Result<(), ChannelsError> {
    if let Some(value) = value {
        if !crate::channels::support::models::AUTO_REPLY_POLICIES.contains(&value) {
            return Err(ChannelsError::bad_request(
                "invalid_auto_reply",
                "auto_reply must be off / faq_only / all",
            ));
        }
    }
    Ok(())
}

fn validate_assignment(value: Option<&str>) -> Result<(), ChannelsError> {
    if let Some(value) = value {
        if !matches!(value, "manual" | "round_robin") {
            return Err(ChannelsError::bad_request(
                "invalid_assignment",
                "assignment must be manual or round_robin",
            ));
        }
    }
    Ok(())
}

fn validate_priority(value: &str) -> Result<(), ChannelsError> {
    if !crate::channels::support::models::CASE_PRIORITIES.contains(&value) {
        return Err(ChannelsError::bad_request(
            "invalid_priority",
            "unknown case priority",
        ));
    }
    Ok(())
}
