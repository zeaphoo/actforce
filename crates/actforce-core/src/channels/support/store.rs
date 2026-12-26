//! SQLite persistence for support tickets.
//!
//! A `support` channel is a normal `channels` row; a ticket is a `threads` row
//! under it with a 1:1 `support_cases` side row pointing at an
//! `external_contacts` row.

use serde_json::{json, Value};
use sqlx::FromRow;

use crate::channels::error::ChannelsError;
use crate::channels::models::{ChannelEvent, ChannelMessage, SenderKind};
use crate::channels::store::{self, MessageScope, NewMessage};
use crate::channels::threads::{self, NewThread, ThreadUpdate};
use crate::channels::support::models::Case;
use crate::database::DbPool;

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
    let mut conn = pool.acquire().await?;
    upsert_contact_conn(&mut conn, channel_id, external_key, display_name, email, reply_to).await
}

/// Transaction-scoped variant of [`upsert_contact`].
pub(crate) async fn upsert_contact_conn(
    conn: &mut sqlx::SqliteConnection,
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
    .execute(&mut *conn)
    .await?;

    let row: (String,) = sqlx::query_as(
        "SELECT id FROM external_contacts WHERE channel_id = ? AND external_key = ?",
    )
    .bind(channel_id)
    .bind(external_key)
    .fetch_one(&mut *conn)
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
            locked: false,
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
    let mut tx = pool.begin().await?;
    let (message, event) = store::create_message_conn(
        &mut tx,
        &NewMessage {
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
            external_id: None,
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
    .execute(&mut *tx)
    .await?;

    // Replies always leave through the channel's outbound mailbox. Support
    // channels have exactly one outbound mailbox; inbound connectors are only
    // used for receiving/thread routing.
    let row: Option<(String,)> = sqlx::query_as(
        "SELECT c.id FROM channel_connectors cc \
         JOIN connectors c ON c.id = cc.connector_id \
         WHERE cc.channel_id = ? AND c.direction IN ('outbound', 'both') \
         ORDER BY cc.created_at ASC, c.id ASC LIMIT 1",
    )
    .bind(&case.channel_id)
    .fetch_optional(&mut *tx)
    .await?;
    let connector_id = row.map(|(id,)| id);
    if let Some(connector_id) = connector_id.as_deref() {
        // Same transaction: a reply can never show as sent without a delivery
        // row (and a retry with the same client_msg_id is a no-op).
        sqlx::query(
            r#"
            INSERT INTO outbox
                (message_id, connector_id, thread_id, state, attempts, next_attempt_at, created_at)
            VALUES (?, ?, ?, 'pending', 0, ?, ?)
            ON CONFLICT(message_id) DO NOTHING
            "#,
        )
        .bind(&message.id)
        .bind(connector_id)
        .bind(&case.thread_id)
        .bind(&now)
        .bind(&now)
        .execute(&mut *tx)
        .await?;
    }

    tx.commit().await?;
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
            external_id: None,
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

/// Test helper: create a `support` channel the way the API does.
#[cfg(test)]
pub(crate) async fn create_support_channel_for_test(pool: &DbPool, name: &str) -> String {
    let settings = json!({});
    let (channel, _) = store::create_channel(
        pool,
        crate::channels::store::NewChannel {
            owner_identity_id: "ui_owner",
            kind: crate::channels::models::ChannelKind::Support,
            name: Some(name),
            icon: None,
            icon_color: None,
            topic: None,
            position: 0,
            recipients: &[],
            settings: &settings,
            agent: None,
        },
    )
    .await
    .unwrap();
    channel.id
}

/// Test helper: insert a connector row and bind it to a channel.
#[cfg(test)]
pub(crate) async fn insert_connector_for_test(
    pool: &DbPool,
    id: &str,
    channel_id: &str,
    provider: &str,
    account_key: &str,
) {
    insert_directional_connector_for_test(
        pool,
        id,
        channel_id,
        provider,
        account_key,
        "both",
    )
    .await;
}

/// Test helper: insert a directional connector row and bind it to a channel.
#[cfg(test)]
pub(crate) async fn insert_directional_connector_for_test(
    pool: &DbPool,
    id: &str,
    channel_id: &str,
    provider: &str,
    account_key: &str,
    direction: &str,
) {
    let now = store::now_iso();
    sqlx::query(
        r#"
        INSERT INTO connectors
            (id, provider, direction, account_key, display_name, config, secrets, status,
             created_at, updated_at)
        VALUES (?, ?, ?, ?, '邮箱', '{}', '{}', 'pending', ?, ?)
        "#,
    )
    .bind(id)
    .bind(provider)
    .bind(direction)
    .bind(account_key)
    .bind(&now)
    .bind(&now)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO channel_connectors (channel_id, connector_id, created_at) VALUES (?, ?, ?)",
    )
    .bind(channel_id)
    .bind(id)
    .bind(&now)
    .execute(pool)
    .await
    .unwrap();
}
