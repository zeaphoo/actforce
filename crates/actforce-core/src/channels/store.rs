//! SQLite persistence for channels, messages and the durable event log.
//!
//! No trait: ActForce ships SQLite only, and a single implementation behind a
//! trait would just add indirection. Writes that must stay consistent (message,
//! `last_message_id`, event) run inside one transaction, and callers broadcast
//! only after the transaction commits.

use chrono::{DateTime, Duration, NaiveDateTime, SecondsFormat, Utc};
use serde::de::DeserializeOwned;
use serde_json::{json, Value};
use sqlx::{FromRow, QueryBuilder, Sqlite, SqliteConnection};

use crate::channels::error::ChannelsError;
use crate::channels::models::{
    Attachment, Channel, ChannelEvent, ChannelKind, ChannelMessage, Embed, SenderKind,
};
use crate::channels::snowflake;
use crate::database::DbPool;

// ---------------------------------------------------------------------------
// Rows
// ---------------------------------------------------------------------------

#[derive(Debug, FromRow)]
struct ChannelRow {
    id: String,
    kind: String,
    name: Option<String>,
    icon: Option<String>,
    icon_color: Option<String>,
    topic: Option<String>,
    position: i64,
    owner_identity_id: String,
    last_message_id: Option<String>,
    recipients: String,
    settings: String,
    agent: Option<String>,
    appearance: Option<String>,
    archived: i64,
    created_at: String,
    updated_at: String,
}

#[derive(Debug, FromRow)]
struct MessageRow {
    id: String,
    channel_id: String,
    sort_key: i64,
    client_msg_id: Option<String>,
    external_id: Option<String>,
    sender_id: String,
    sender_kind: String,
    sender_name: String,
    content: String,
    embeds: String,
    attachments: String,
    mentions: String,
    pinned: i64,
    message_type: i64,
    reference_id: Option<String>,
    thread_id: Option<String>,
    edited_at: Option<String>,
    created_at: String,
}

#[derive(Debug, FromRow)]
struct EventRow {
    seq: i64,
    #[sqlx(rename = "type")]
    kind: String,
    channel_id: Option<String>,
    payload: String,
}

// ---------------------------------------------------------------------------
// Conversions
// ---------------------------------------------------------------------------

pub(crate) fn now_iso() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}

pub(crate) fn parse_ts(value: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(value)
        .map(|parsed| parsed.with_timezone(&Utc))
        .or_else(|_| {
            NaiveDateTime::parse_from_str(value, "%Y-%m-%d %H:%M:%S")
                .map(|naive| naive.and_utc())
        })
        .unwrap_or_else(|_| Utc::now())
}

pub(crate) fn parse_ts_opt(value: Option<&str>) -> Option<DateTime<Utc>> {
    value.map(parse_ts)
}

pub(crate) fn parse_json<T: DeserializeOwned + Default>(value: &str) -> T {
    serde_json::from_str(value).unwrap_or_default()
}

impl From<ChannelRow> for Channel {
    fn from(row: ChannelRow) -> Self {
        Self {
            id: row.id,
            kind: ChannelKind::parse(&row.kind).unwrap_or_default(),
            name: row.name,
            icon: row.icon,
            icon_color: row.icon_color,
            topic: row.topic,
            position: row.position as i32,
            owner_identity_id: row.owner_identity_id,
            last_message_id: row.last_message_id,
            recipients: parse_json(&row.recipients),
            settings: serde_json::from_str(&row.settings).unwrap_or_else(|_| serde_json::json!({})),
            agent: row
                .agent
                .as_deref()
                .and_then(|value| serde_json::from_str(value).ok())
                .unwrap_or_else(|| json!({})),
            appearance: row
                .appearance
                .as_deref()
                .and_then(|value| serde_json::from_str(value).ok())
                .unwrap_or_else(|| json!({})),
            archived: row.archived != 0,
            created_at: parse_ts(&row.created_at),
            updated_at: parse_ts(&row.updated_at),
        }
    }
}

impl From<MessageRow> for ChannelMessage {
    fn from(row: MessageRow) -> Self {
        Self {
            id: row.id,
            channel_id: row.channel_id,
            sort_key: row.sort_key,
            client_msg_id: row.client_msg_id,
            external_id: row.external_id,
            sender_id: row.sender_id,
            sender_kind: SenderKind::parse(&row.sender_kind),
            sender_name: row.sender_name,
            content: row.content,
            embeds: parse_json(&row.embeds),
            attachments: parse_json(&row.attachments),
            mentions: parse_json(&row.mentions),
            pinned: row.pinned != 0,
            message_type: row.message_type,
            reference_id: row.reference_id,
            thread_id: row.thread_id,
            edited_at: parse_ts_opt(row.edited_at.as_deref()),
            created_at: parse_ts(&row.created_at),
        }
    }
}

fn event_from_row(row: EventRow) -> ChannelEvent {
    ChannelEvent {
        seq: row.seq,
        kind: row.kind,
        channel_id: row.channel_id,
        data: serde_json::from_str(&row.payload).unwrap_or(Value::Null),
    }
}

// ---------------------------------------------------------------------------
// Internal helpers
// ---------------------------------------------------------------------------

async fn fetch_channel(
    conn: &mut SqliteConnection,
    id: &str,
) -> Result<Option<Channel>, sqlx::Error> {
    let row = sqlx::query_as::<_, ChannelRow>("SELECT * FROM channels WHERE id = ?")
        .bind(id)
        .fetch_optional(&mut *conn)
        .await?;
    Ok(row.map(Channel::from))
}

async fn fetch_message(
    conn: &mut SqliteConnection,
    channel_id: &str,
    id: &str,
) -> Result<Option<ChannelMessage>, sqlx::Error> {
    let row = sqlx::query_as::<_, MessageRow>(
        "SELECT * FROM channel_messages WHERE channel_id = ? AND id = ?",
    )
    .bind(channel_id)
    .bind(id)
    .fetch_optional(&mut *conn)
    .await?;
    Ok(row.map(ChannelMessage::from))
}

pub(crate) async fn append_event(
    conn: &mut SqliteConnection,
    kind: &str,
    channel_id: Option<&str>,
    data: Value,
) -> Result<ChannelEvent, sqlx::Error> {
    let payload = serde_json::to_string(&data).unwrap_or_else(|_| "null".to_string());
    let result = sqlx::query(
        "INSERT INTO channel_events (type, channel_id, payload, created_at) VALUES (?, ?, ?, ?)",
    )
    .bind(kind)
    .bind(channel_id)
    .bind(&payload)
    .bind(now_iso())
    .execute(&mut *conn)
    .await?;

    Ok(ChannelEvent {
        seq: result.last_insert_rowid(),
        kind: kind.to_string(),
        channel_id: channel_id.map(str::to_string),
        data,
    })
}

pub(crate) fn to_value<T: serde::Serialize>(value: &T) -> Result<Value, ChannelsError> {
    serde_json::to_value(value).map_err(|error| ChannelsError::internal(error.to_string()))
}

/// Append one durable channel event in its own transaction. Callers broadcast
/// the returned event through the hub after this helper commits.
pub async fn append_channel_event(
    pool: &DbPool,
    kind: &str,
    channel_id: Option<&str>,
    data: Value,
) -> Result<ChannelEvent, ChannelsError> {
    let mut tx = pool.begin().await?;
    let event = append_event(&mut tx, kind, channel_id, data).await?;
    tx.commit().await?;
    Ok(event)
}

pub(crate) fn is_unique_violation(error: &sqlx::Error) -> bool {
    error
        .as_database_error()
        .map(|database| database.is_unique_violation())
        .unwrap_or(false)
}

// ---------------------------------------------------------------------------
// Channels
// ---------------------------------------------------------------------------

pub struct NewChannel<'a> {
    pub owner_identity_id: &'a str,
    pub kind: ChannelKind,
    pub name: Option<&'a str>,
    pub icon: Option<&'a str>,
    pub icon_color: Option<&'a str>,
    pub topic: Option<&'a str>,
    pub position: i32,
    pub recipients: &'a [String],
    pub settings: &'a Value,
    /// Optional initial `channels.agent` section; `None` stores `{}`.
    pub agent: Option<&'a Value>,
}

pub async fn create_channel(
    pool: &DbPool,
    new: NewChannel<'_>,
) -> Result<(Channel, ChannelEvent), ChannelsError> {
    let (id, _) = snowflake::next();
    let now = now_iso();
    let recipients_json = serde_json::to_string(new.recipients).unwrap_or_else(|_| "[]".into());
    let settings_json = serde_json::to_string(new.settings).unwrap_or_else(|_| "{}".into());
    let agent = new.agent.cloned().unwrap_or_else(|| json!({}));
    let agent_json = serde_json::to_string(&agent).unwrap_or_else(|_| "{}".into());

    let mut tx = pool.begin().await?;
    sqlx::query(
        r#"
        INSERT INTO channels
            (id, kind, name, icon, icon_color, topic, position, owner_identity_id, last_message_id, recipients,
             settings, agent, appearance, archived, created_at, updated_at)
        VALUES (?, ?, ?, ?, ?, ?, ?, ?, NULL, ?, ?, ?, '{}', 0, ?, ?)
        "#,
    )
    .bind(&id)
    .bind(new.kind.as_str())
    .bind(new.name)
    .bind(new.icon)
    .bind(new.icon_color)
    .bind(new.topic)
    .bind(new.position)
    .bind(new.owner_identity_id)
    .bind(&recipients_json)
    .bind(&settings_json)
    .bind(&agent_json)
    .bind(&now)
    .bind(&now)
    .execute(&mut *tx)
    .await?;

    let channel = fetch_channel(&mut tx, &id)
        .await?
        .ok_or_else(|| ChannelsError::internal("created channel disappeared"))?;
    let event = append_event(
        &mut tx,
        "channel.create",
        Some(&id),
        to_value(&channel)?,
    )
    .await?;
    tx.commit().await?;

    Ok((channel, event))
}

pub async fn list_channels(
    pool: &DbPool,
    include_archived: bool,
) -> Result<Vec<Channel>, ChannelsError> {
    let rows = if include_archived {
        sqlx::query_as::<_, ChannelRow>(
            "SELECT * FROM channels ORDER BY position ASC, id ASC",
        )
        .fetch_all(pool)
        .await?
    } else {
        sqlx::query_as::<_, ChannelRow>(
            "SELECT * FROM channels WHERE archived = 0 ORDER BY position ASC, id ASC",
        )
        .fetch_all(pool)
        .await?
    };
    Ok(rows.into_iter().map(Channel::from).collect())
}

pub async fn get_channel(
    pool: &DbPool,
    id: &str,
) -> Result<Option<Channel>, ChannelsError> {
    let row = sqlx::query_as::<_, ChannelRow>("SELECT * FROM channels WHERE id = ?")
        .bind(id)
        .fetch_optional(pool)
        .await?;
    Ok(row.map(Channel::from))
}

#[derive(Default)]
pub struct ChannelUpdate<'a> {
    pub name: Option<&'a str>,
    /// Explicit replacement for `channels.recipients` (work-channel members).
    pub recipients: Option<&'a [String]>,
    pub icon: Option<Option<&'a str>>,
    pub icon_color: Option<Option<&'a str>>,
    pub topic: Option<&'a str>,
    pub position: Option<i32>,
    pub archived: Option<bool>,
    pub settings: Option<Value>,
    pub agent: Option<Value>,
    pub appearance: Option<Value>,
}

pub async fn update_channel(
    pool: &DbPool,
    id: &str,
    update: ChannelUpdate<'_>,
) -> Result<Option<(Channel, ChannelEvent)>, ChannelsError> {
    let mut tx = pool.begin().await?;
    let Some(current) = fetch_channel(&mut tx, id).await? else {
        tx.rollback().await?;
        return Ok(None);
    };

    let name = update.name.or(current.name.as_deref());
    let icon = match update.icon {
        Some(value) => value,
        None => current.icon.as_deref(),
    };
    let icon_color = match update.icon_color {
        Some(value) => value,
        None => current.icon_color.as_deref(),
    };
    let topic = update.topic.or(current.topic.as_deref());
    let position = update.position.unwrap_or(current.position);
    let archived = update.archived.unwrap_or(current.archived);
    let settings = update.settings.unwrap_or_else(|| current.settings.clone());
    let agent = update.agent.unwrap_or_else(|| current.agent.clone());
    let appearance = update.appearance.unwrap_or_else(|| current.appearance.clone());
    let recipients = match update.recipients {
        Some(value) => value.to_vec(),
        None => current.recipients.clone(),
    };
    let recipients_json = serde_json::to_string(&recipients).unwrap_or_else(|_| "[]".into());
    let settings_json = serde_json::to_string(&settings).unwrap_or_else(|_| "{}".into());
    let agent_json = serde_json::to_string(&agent).unwrap_or_else(|_| "{}".into());
    let appearance_json = serde_json::to_string(&appearance).unwrap_or_else(|_| "{}".into());
    let now = now_iso();

    sqlx::query(
        "UPDATE channels SET recipients = ?, icon = ?, icon_color = ?, name = ?, topic = ?, position = ?, archived = ?, settings = ?, agent = ?, appearance = ?, updated_at = ? WHERE id = ?",
    )
    .bind(&recipients_json)
    .bind(icon)
    .bind(icon_color)
    .bind(name)
    .bind(topic)
    .bind(position)
    .bind(archived as i64)
    .bind(&settings_json)
    .bind(&agent_json)
    .bind(&appearance_json)
    .bind(&now)
    .bind(id)
    .execute(&mut *tx)
    .await?;

    let channel = fetch_channel(&mut tx, id)
        .await?
        .ok_or_else(|| ChannelsError::internal("updated channel disappeared"))?;
    let event = append_event(
        &mut tx,
        "channel.update",
        Some(id),
        to_value(&channel)?,
    )
    .await?;
    tx.commit().await?;

    Ok(Some((channel, event)))
}

pub async fn delete_channel(
    pool: &DbPool,
    id: &str,
) -> Result<Option<ChannelEvent>, ChannelsError> {
    let mut tx = pool.begin().await?;
    if fetch_channel(&mut tx, id).await?.is_none() {
        tx.rollback().await?;
        return Ok(None);
    }

    let event = append_event(&mut tx, "channel.delete", Some(id), json!({ "id": id })).await?;
    // Delete channel-owned rows explicitly instead of relying solely on
    // `ON DELETE CASCADE`: production connections enable foreign keys, but
    // some embedded/test pools do not, and work-channel execution record
    // threads/messages must never survive their channel.
    sqlx::query(
        "DELETE FROM thread_members WHERE thread_id IN (SELECT id FROM threads WHERE channel_id = ?)",
    )
    .bind(id)
    .execute(&mut *tx)
    .await?;
    sqlx::query("DELETE FROM channel_messages WHERE channel_id = ?")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM threads WHERE channel_id = ?")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM channels WHERE id = ?")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;

    Ok(Some(event))
}

// ---------------------------------------------------------------------------
// Messages
// ---------------------------------------------------------------------------

pub struct NewMessage<'a> {
    pub channel_id: &'a str,
    pub sender_id: &'a str,
    pub sender_kind: SenderKind,
    pub sender_name: &'a str,
    pub content: &'a str,
    pub embeds: &'a [Embed],
    pub attachments: &'a [Attachment],
    pub mentions: &'a [String],
    pub reference_id: Option<&'a str>,
    pub client_msg_id: Option<&'a str>,
    /// Provider message id (external systems); unique per channel.
    pub external_id: Option<&'a str>,
    /// `Some` writes the message into a thread instead of the channel timeline.
    pub thread_id: Option<&'a str>,
}

async fn find_message_by_client_id(
    conn: &mut SqliteConnection,
    channel_id: &str,
    sender_id: &str,
    client_msg_id: &str,
) -> Result<Option<ChannelMessage>, ChannelsError> {
    let row = sqlx::query_as::<_, MessageRow>(
        "SELECT * FROM channel_messages WHERE channel_id = ? AND sender_id = ? AND client_msg_id = ?",
    )
    .bind(channel_id)
    .bind(sender_id)
    .bind(client_msg_id)
    .fetch_optional(&mut *conn)
    .await?;
    Ok(row.map(ChannelMessage::from))
}

async fn find_message_by_external_id(
    conn: &mut SqliteConnection,
    channel_id: &str,
    external_id: &str,
) -> Result<Option<ChannelMessage>, ChannelsError> {
    let row = sqlx::query_as::<_, MessageRow>(
        "SELECT * FROM channel_messages WHERE channel_id = ? AND external_id = ?",
    )
    .bind(channel_id)
    .bind(external_id)
    .fetch_optional(&mut *conn)
    .await?;
    Ok(row.map(ChannelMessage::from))
}

async fn find_idempotent_message(
    pool: &DbPool,
    new: &NewMessage<'_>,
) -> Result<Option<ChannelMessage>, ChannelsError> {
    let mut conn = pool.acquire().await?;
    if let Some(external_id) = new.external_id {
        if let Some(existing) = find_message_by_external_id(&mut conn, new.channel_id, external_id).await? {
            return Ok(Some(existing));
        }
    }
    if let Some(client_msg_id) = new.client_msg_id {
        if let Some(existing) =
            find_message_by_client_id(&mut conn, new.channel_id, new.sender_id, client_msg_id).await?
        {
            return Ok(Some(existing));
        }
    }
    Ok(None)
}

/// Insert a message on a caller-owned transaction. Returns `(existing, None)`
/// when an idempotency key (client_msg_id / external_id) already exists.
pub(crate) async fn create_message_conn(
    conn: &mut SqliteConnection,
    new: &NewMessage<'_>,
) -> Result<(ChannelMessage, Option<ChannelEvent>), ChannelsError> {
    if let Some(client_msg_id) = new.client_msg_id {
        if let Some(existing) =
            find_message_by_client_id(conn, new.channel_id, new.sender_id, client_msg_id).await?
        {
            return Ok((existing, None));
        }
    }
    if let Some(external_id) = new.external_id {
        if let Some(existing) = find_message_by_external_id(conn, new.channel_id, external_id).await? {
            return Ok((existing, None));
        }
    }

    if let Some(thread_id) = new.thread_id {
        let owner: Option<(String,)> =
            sqlx::query_as("SELECT channel_id FROM threads WHERE id = ?")
                .bind(thread_id)
                .fetch_optional(&mut *conn)
                .await?;
        match owner {
            Some((channel_id,)) if channel_id == new.channel_id => {}
            Some(_) => {
                return Err(ChannelsError::bad_request(
                    "invalid_thread",
                    "thread belongs to another channel",
                ))
            }
            None => return Err(ChannelsError::NotFound("thread")),
        }
    }

    let (id, sort_key) = snowflake::next();
    let now = now_iso();
    let message_type: i64 = if new.reference_id.is_some() { 19 } else { 0 };
    let embeds = serde_json::to_string(new.embeds).unwrap_or_else(|_| "[]".into());
    let attachments = serde_json::to_string(new.attachments).unwrap_or_else(|_| "[]".into());
    let mentions = serde_json::to_string(new.mentions).unwrap_or_else(|_| "[]".into());

    let insert = sqlx::query(
        r#"
        INSERT INTO channel_messages
            (id, channel_id, sort_key, client_msg_id, external_id, sender_id, sender_kind, sender_name,
             content, embeds, attachments, mentions, pinned, message_type, reference_id,
             thread_id, edited_at, created_at)
        VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 0, ?, ?, ?, NULL, ?)
        "#,
    )
    .bind(&id)
    .bind(new.channel_id)
    .bind(sort_key)
    .bind(new.client_msg_id)
    .bind(new.external_id)
    .bind(new.sender_id)
    .bind(new.sender_kind.as_str())
    .bind(new.sender_name)
    .bind(new.content)
    .bind(&embeds)
    .bind(&attachments)
    .bind(&mentions)
    .bind(message_type)
    .bind(new.reference_id)
    .bind(new.thread_id)
    .bind(&now)
    .execute(&mut *conn)
    .await;

    match insert {
        Ok(_) => {}
        Err(error) => return Err(error.into()),
    }

    sqlx::query("UPDATE channels SET last_message_id = ?, updated_at = ? WHERE id = ?")
        .bind(&id)
        .bind(&now)
        .bind(new.channel_id)
        .execute(&mut *conn)
        .await?;

    if let Some(thread_id) = new.thread_id {
        // Same transaction: the counter can never drift from the messages.
        crate::channels::threads::bump_thread(conn, thread_id, &id, &now).await?;
    }

    let message = fetch_message(conn, new.channel_id, &id)
        .await?
        .ok_or_else(|| ChannelsError::internal("created message disappeared"))?;
    let event = append_event(
        conn,
        "message.create",
        Some(new.channel_id),
        to_value(&message)?,
    )
    .await?;
    Ok((message, Some(event)))
}

/// Insert a message, bump `last_message_id` and append the event, all in one
/// transaction. Returns `None` for the event when an idempotent retry hit an
/// existing message (nothing new was written).
pub async fn create_message(
    pool: &DbPool,
    new: NewMessage<'_>,
) -> Result<(ChannelMessage, Option<ChannelEvent>), ChannelsError> {
    let mut tx = pool.begin().await?;
    match create_message_conn(&mut tx, &new).await {
        Ok((message, event)) => {
            tx.commit().await?;
            Ok((message, event))
        }
        Err(error) => {
            let _ = tx.rollback().await;
            // Lost a race on client_msg_id / external_id: return the winner.
            if let Some(existing) = find_idempotent_message(pool, &new).await? {
                return Ok((existing, None));
            }
            Err(error)
        }
    }
}

pub async fn get_message(
    pool: &DbPool,
    channel_id: &str,
    id: &str,
) -> Result<Option<ChannelMessage>, ChannelsError> {
    let row = sqlx::query_as::<_, MessageRow>(
        "SELECT * FROM channel_messages WHERE channel_id = ? AND id = ?",
    )
    .bind(channel_id)
    .bind(id)
    .fetch_optional(pool)
    .await?;
    Ok(row.map(ChannelMessage::from))
}

/// Which message list to read: the channel timeline (thread messages excluded)
/// or one thread.
#[derive(Debug, Clone, Copy)]
pub enum MessageScope<'a> {
    Channel(&'a str),
    Thread(&'a str),
}

async fn scope_cursor_key(
    pool: &DbPool,
    scope: MessageScope<'_>,
    message_id: &str,
) -> Result<Option<i64>, ChannelsError> {
    let row: Option<(i64,)> = match scope {
        MessageScope::Channel(channel_id) => sqlx::query_as(
            "SELECT sort_key FROM channel_messages WHERE channel_id = ? AND thread_id IS NULL AND id = ?",
        )
        .bind(channel_id)
        .bind(message_id)
        .fetch_optional(pool)
        .await?,
        MessageScope::Thread(thread_id) => sqlx::query_as(
            "SELECT sort_key FROM channel_messages WHERE thread_id = ? AND id = ?",
        )
        .bind(thread_id)
        .bind(message_id)
        .fetch_optional(pool)
        .await?,
    };
    Ok(row.map(|(key,)| key))
}

pub async fn list_messages(
    pool: &DbPool,
    scope: MessageScope<'_>,
    before: Option<&str>,
    after: Option<&str>,
    limit: u32,
) -> Result<Vec<ChannelMessage>, ChannelsError> {
    let limit = limit.clamp(1, 100) as i64;

    let cursor = match before.or(after) {
        Some(message_id) => Some(
            scope_cursor_key(pool, scope, message_id)
                .await?
                .ok_or_else(|| {
                ChannelsError::bad_request(
                    "invalid_cursor",
                    "cursor does not reference a message in this scope",
                )
            })?,
        ),
        None => None,
    };

    let mut builder = QueryBuilder::<Sqlite>::new("SELECT * FROM channel_messages WHERE ");
    match scope {
        MessageScope::Channel(channel_id) => {
            builder
                .push("channel_id = ")
                .push_bind(channel_id.to_string())
                .push(" AND thread_id IS NULL");
        }
        MessageScope::Thread(thread_id) => {
            builder
                .push("thread_id = ")
                .push_bind(thread_id.to_string());
        }
    }

    match (cursor, before, after) {
        (Some(key), Some(before), _) => {
            builder
                .push(" AND (sort_key < ")
                .push_bind(key)
                .push(" OR (sort_key = ")
                .push_bind(key)
                .push(" AND id < ")
                .push_bind(before.to_string())
                .push(")) ORDER BY sort_key DESC, id DESC LIMIT ")
                .push_bind(limit);
        }
        (Some(key), _, Some(after)) => {
            builder
                .push(" AND (sort_key > ")
                .push_bind(key)
                .push(" OR (sort_key = ")
                .push_bind(key)
                .push(" AND id > ")
                .push_bind(after.to_string())
                .push(")) ORDER BY sort_key ASC, id ASC LIMIT ")
                .push_bind(limit);
        }
        _ => {
            builder
                .push(" ORDER BY sort_key DESC, id DESC LIMIT ")
                .push_bind(limit);
        }
    }

    let mut rows = builder
        .build_query_as::<MessageRow>()
        .fetch_all(pool)
        .await?;
    // `before` and the default page are fetched newest-first; flip them so the
    // wire order is always chronological. `after` is already ascending.
    if after.is_none() {
        rows.reverse();
    }
    Ok(rows.into_iter().map(ChannelMessage::from).collect())
}

/// All main-timeline messages of one channel in deterministic chronological
/// order (used by work-channel replay/sync helpers).
pub async fn list_channel_messages_ascending(
    pool: &DbPool,
    channel_id: &str,
) -> Result<Vec<ChannelMessage>, ChannelsError> {
    let rows = sqlx::query_as::<_, MessageRow>(
        "SELECT * FROM channel_messages WHERE channel_id = ? AND thread_id IS NULL ORDER BY sort_key ASC, id ASC",
    )
    .bind(channel_id)
    .fetch_all(pool)
    .await?;
    Ok(rows.into_iter().map(ChannelMessage::from).collect())
}

pub async fn update_message(
    pool: &DbPool,
    channel_id: &str,
    id: &str,
    content: &str,
) -> Result<Option<(ChannelMessage, ChannelEvent)>, ChannelsError> {
    let mut tx = pool.begin().await?;
    if fetch_message(&mut tx, channel_id, id).await?.is_none() {
        tx.rollback().await?;
        return Ok(None);
    }

    let now = now_iso();
    sqlx::query(
        "UPDATE channel_messages SET content = ?, edited_at = ? WHERE channel_id = ? AND id = ?",
    )
    .bind(content)
    .bind(&now)
    .bind(channel_id)
    .bind(id)
    .execute(&mut *tx)
    .await?;

    let message = fetch_message(&mut tx, channel_id, id)
        .await?
        .ok_or_else(|| ChannelsError::internal("updated message disappeared"))?;
    let event = append_event(
        &mut tx,
        "message.update",
        Some(channel_id),
        to_value(&message)?,
    )
    .await?;
    tx.commit().await?;

    Ok(Some((message, event)))
}

pub async fn delete_message(
    pool: &DbPool,
    channel_id: &str,
    id: &str,
) -> Result<Option<ChannelEvent>, ChannelsError> {
    let mut tx = pool.begin().await?;
    let Some(message) = fetch_message(&mut tx, channel_id, id).await? else {
        tx.rollback().await?;
        return Ok(None);
    };

    sqlx::query("DELETE FROM channel_messages WHERE channel_id = ? AND id = ?")
        .bind(channel_id)
        .bind(id)
        .execute(&mut *tx)
        .await?;

    if let Some(thread_id) = message.thread_id.as_deref() {
        sqlx::query(
            "UPDATE threads SET \
                 message_count = MAX(message_count - 1, 0), \
                 last_message_id = (SELECT id FROM channel_messages WHERE thread_id = ? ORDER BY sort_key DESC, id DESC LIMIT 1) \
             WHERE id = ?",
        )
        .bind(thread_id)
        .bind(thread_id)
        .execute(&mut *tx)
        .await?;
    }

    let event = append_event(
        &mut tx,
        "message.delete",
        Some(channel_id),
        json!({ "id": id, "channel_id": channel_id, "thread_id": message.thread_id }),
    )
    .await?;
    tx.commit().await?;

    Ok(Some(event))
}

// ---------------------------------------------------------------------------
// Event log
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// Read cursors and unread counts
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, serde::Serialize)]
pub struct UnreadCount {
    pub channel_id: String,
    pub thread_id: Option<String>,
    pub count: i64,
}

/// Advance the read cursor for a channel timeline or a thread. Cursors only move
/// forward, so an out-of-order request cannot mark newer messages as read.
pub async fn mark_read(
    pool: &DbPool,
    identity_id: &str,
    scope: MessageScope<'_>,
    last_message_id: Option<&str>,
) -> Result<i64, ChannelsError> {
    let sort_key = match last_message_id {
        Some(message_id) => scope_cursor_key(pool, scope, message_id)
            .await?
            .ok_or_else(|| {
                ChannelsError::bad_request(
                    "invalid_cursor",
                    "last_message_id does not reference a message in this scope",
                )
            })?,
        None => {
            let row: (i64,) = match scope {
                MessageScope::Channel(channel_id) => sqlx::query_as(
                    "SELECT COALESCE(MAX(sort_key), 0) FROM channel_messages WHERE channel_id = ? AND thread_id IS NULL",
                )
                .bind(channel_id)
                .fetch_one(pool)
                .await?,
                MessageScope::Thread(thread_id) => sqlx::query_as(
                    "SELECT COALESCE(MAX(sort_key), 0) FROM channel_messages WHERE thread_id = ?",
                )
                .bind(thread_id)
                .fetch_one(pool)
                .await?,
            };
            row.0
        }
    };

    let (scope_kind, scope_id) = match scope {
        MessageScope::Channel(channel_id) => ("channel", channel_id),
        MessageScope::Thread(thread_id) => ("thread", thread_id),
    };

    sqlx::query(
        r#"
        INSERT INTO channel_reads (identity_id, scope_kind, scope_id, last_sort_key, updated_at)
        VALUES (?, ?, ?, ?, ?)
        ON CONFLICT(identity_id, scope_kind, scope_id) DO UPDATE SET
            last_sort_key = CASE
                WHEN excluded.last_sort_key > channel_reads.last_sort_key
                THEN excluded.last_sort_key
                ELSE channel_reads.last_sort_key
            END,
            updated_at = excluded.updated_at
        "#,
    )
    .bind(identity_id)
    .bind(scope_kind)
    .bind(scope_id)
    .bind(sort_key)
    .bind(now_iso())
    .execute(pool)
    .await?;

    Ok(sort_key)
}

/// Unread messages per channel timeline and per thread, excluding the caller's
/// own messages. Counts are derived, so deletions and replays cannot drift.
pub async fn unread_counts(
    pool: &DbPool,
    identity_id: &str,
) -> Result<Vec<UnreadCount>, ChannelsError> {
    let mut counts = Vec::new();

    let channel_rows: Vec<(String, i64)> = sqlx::query_as(
        r#"
        SELECT m.channel_id, COUNT(*)
        FROM channel_messages m
        LEFT JOIN channel_reads r
               ON r.identity_id = ? AND r.scope_kind = 'channel' AND r.scope_id = m.channel_id
        WHERE m.thread_id IS NULL
          AND m.sender_id <> ?
          AND (r.last_sort_key IS NULL OR m.sort_key > r.last_sort_key)
        GROUP BY m.channel_id
        "#,
    )
    .bind(identity_id)
    .bind(identity_id)
    .fetch_all(pool)
    .await?;

    for (channel_id, count) in channel_rows {
        counts.push(UnreadCount {
            channel_id,
            thread_id: None,
            count,
        });
    }

    let thread_rows: Vec<(String, String, i64)> = sqlx::query_as(
        r#"
        SELECT m.thread_id, m.channel_id, COUNT(*)
        FROM channel_messages m
        LEFT JOIN channel_reads r
               ON r.identity_id = ? AND r.scope_kind = 'thread' AND r.scope_id = m.thread_id
        WHERE m.thread_id IS NOT NULL
          AND m.sender_id <> ?
          AND (r.last_sort_key IS NULL OR m.sort_key > r.last_sort_key)
        GROUP BY m.thread_id
        "#,
    )
    .bind(identity_id)
    .bind(identity_id)
    .fetch_all(pool)
    .await?;

    for (thread_id, channel_id, count) in thread_rows {
        counts.push(UnreadCount {
            channel_id,
            thread_id: Some(thread_id),
            count,
        });
    }

    Ok(counts)
}

pub async fn events_since(
    pool: &DbPool,
    since: i64,
    limit: u32,
) -> Result<Vec<ChannelEvent>, ChannelsError> {
    let rows = sqlx::query_as::<_, EventRow>(
        r#"SELECT seq, "type", channel_id, payload FROM channel_events WHERE seq > ? ORDER BY seq ASC LIMIT ?"#,
    )
    .bind(since)
    .bind(limit as i64)
    .fetch_all(pool)
    .await?;
    Ok(rows.into_iter().map(event_from_row).collect())
}

pub async fn oldest_seq(pool: &DbPool) -> Result<Option<i64>, ChannelsError> {
    let row: (Option<i64>,) = sqlx::query_as("SELECT MIN(seq) FROM channel_events")
        .fetch_one(pool)
        .await?;
    Ok(row.0)
}

pub async fn latest_seq(pool: &DbPool) -> Result<i64, ChannelsError> {
    let row: (Option<i64>,) = sqlx::query_as("SELECT MAX(seq) FROM channel_events")
        .fetch_one(pool)
        .await?;
    Ok(row.0.unwrap_or(0))
}

/// Delete events older than `days`. Returns the number of removed rows.
pub async fn prune_events(pool: &DbPool, days: i64) -> Result<u64, ChannelsError> {
    if days <= 0 {
        return Ok(0);
    }
    let cutoff = (Utc::now() - Duration::days(days)).to_rfc3339_opts(SecondsFormat::Millis, true);
    let result = sqlx::query("DELETE FROM channel_events WHERE created_at < ?")
        .bind(cutoff)
        .execute(pool)
        .await?;
    Ok(result.rows_affected())
}

#[cfg(test)]
mod tests {
    use super::*;
    use sqlx::sqlite::SqlitePoolOptions;

    async fn migrated_pool() -> DbPool {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .expect("in-memory sqlite");
        sqlx::migrate!("./migrations")
            .run(&pool)
            .await
            .expect("migrations run");
        pool
    }

    async fn make_channel(pool: &DbPool, name: &str) -> Channel {
        create_channel(
        pool,
        NewChannel {
            owner_identity_id: "ui_owner",
            kind: ChannelKind::Chat,
            name: Some(name),
            icon: None,
            icon_color: None,
            topic: None,
            position: 0,
            recipients: &[],
            settings: &serde_json::json!({}),
            agent: None,
        },
    )
            .await
            .unwrap()
            .0
    }

    fn new_message<'a>(channel_id: &'a str, content: &'a str) -> NewMessage<'a> {
        NewMessage {
            channel_id,
            sender_id: "ui_1",
            sender_kind: SenderKind::User,
            sender_name: "Alice",
            content,
            embeds: &[],
            attachments: &[],
            mentions: &[],
            reference_id: None,
            client_msg_id: None,
            external_id: None,
            thread_id: None,
        }
    }

    #[tokio::test]
    async fn channel_crud_writes_events_and_cascades() {
        let pool = migrated_pool().await;
        let created = make_channel(&pool, "general").await;
        assert_eq!(created.kind, ChannelKind::Chat);
        assert_eq!(created.owner_identity_id, "ui_owner");

        let listed = list_channels(&pool, false).await.unwrap();
        assert_eq!(listed.len(), 1);

        let updated = update_channel(
            &pool,
            &created.id,
            ChannelUpdate {
                topic: Some("hello"),
                archived: Some(true),
                ..Default::default()
            },
        )
        .await
        .unwrap()
        .unwrap()
        .0;
        assert_eq!(updated.topic.as_deref(), Some("hello"));
        assert!(updated.archived);
        assert!(list_channels(&pool, false).await.unwrap().is_empty());
        assert_eq!(list_channels(&pool, true).await.unwrap().len(), 1);

        let (_, event) = create_message(&pool, new_message(&created.id, "hi")).await.unwrap();
        assert_eq!(event.unwrap().kind, "message.create");

        let deleted = delete_channel(&pool, &created.id).await.unwrap().unwrap();
        assert_eq!(deleted.kind, "channel.delete");
        assert!(get_channel(&pool, &created.id).await.unwrap().is_none());
        assert!(list_messages(&pool, MessageScope::Channel(&created.id), None, None, 50)
            .await
            .unwrap()
            .is_empty());

        // The tombstone must survive the channel row (no FK on channel_id).
        let events = events_since(&pool, 0, 100).await.unwrap();
        let kinds: Vec<_> = events.iter().map(|event| event.kind.as_str()).collect();
        assert_eq!(
            kinds,
            vec![
                "channel.create",
                "channel.update",
                "message.create",
                "channel.delete"
            ]
        );
    }

    #[tokio::test]
    async fn pagination_is_numeric_and_returns_chronological_order() {
        let pool = migrated_pool().await;
        let channel = make_channel(&pool, "ordered").await;

        let mut ids = Vec::new();
        for index in 0..5 {
            let (message, _) = create_message(
                &pool,
                new_message(&channel.id, &format!("message {index}")),
            )
            .await
            .unwrap();
            ids.push(message.id);
        }

        let latest = list_messages(&pool, MessageScope::Channel(&channel.id), None, None, 3).await.unwrap();
        assert_eq!(latest.len(), 3);
        assert_eq!(latest[2].content, "message 4");

        let older = list_messages(&pool, MessageScope::Channel(&channel.id), Some(&latest[0].id), None, 10)
            .await
            .unwrap();
        assert_eq!(
            older.iter().map(|message| message.content.as_str()).collect::<Vec<_>>(),
            vec!["message 0", "message 1"]
        );

        let newer = list_messages(&pool, MessageScope::Channel(&channel.id), None, Some(&latest[2].id), 10)
            .await
            .unwrap();
        assert!(newer.is_empty());

        let newer = list_messages(&pool, MessageScope::Channel(&channel.id), None, Some(&latest[0].id), 10)
            .await
            .unwrap();
        assert_eq!(newer.len(), 2);

        let missing = list_messages(&pool, MessageScope::Channel(&channel.id), Some("nope"), None, 10).await;
        assert!(matches!(
            missing,
            Err(ChannelsError::BadRequest {
                code: "invalid_cursor",
                ..
            })
        ));

        // Messages from another channel must not leak into the page.
        let other = make_channel(&pool, "other").await;
        assert!(list_messages(&pool, MessageScope::Channel(&other.id), None, None, 50)
            .await
            .unwrap()
            .is_empty());
    }

    #[tokio::test]
    async fn client_msg_id_makes_retries_idempotent() {
        let pool = migrated_pool().await;
        let channel = make_channel(&pool, "idempotent").await;

        let mut request = new_message(&channel.id, "once");
        request.client_msg_id = Some("abc");

        let (first, event) = create_message(&pool, request).await.unwrap();
        assert!(event.is_some());

        let mut retry = new_message(&channel.id, "once");
        retry.client_msg_id = Some("abc");
        let (second, event) = create_message(&pool, retry).await.unwrap();
        assert!(event.is_none());
        assert_eq!(first.id, second.id);

        let events = events_since(&pool, 0, 100).await.unwrap();
        assert_eq!(
            events
                .iter()
                .filter(|event| event.kind == "message.create")
                .count(),
            1
        );

        // Same key, different identity: a distinct message.
        let mut other = new_message(&channel.id, "once");
        other.sender_id = "ui_2";
        other.client_msg_id = Some("abc");
        let (third, _) = create_message(&pool, other).await.unwrap();
        assert_ne!(third.id, first.id);
    }

    #[tokio::test]
    async fn edit_and_delete_append_events() {
        let pool = migrated_pool().await;
        let channel = make_channel(&pool, "edits").await;
        let (message, _) = create_message(&pool, new_message(&channel.id, "before"))
            .await
            .unwrap();

        let (edited, event) = update_message(&pool, &channel.id, &message.id, "after")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(edited.content, "after");
        assert!(edited.edited_at.is_some());
        assert_eq!(event.kind, "message.update");

        let event = delete_message(&pool, &channel.id, &message.id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(event.kind, "message.delete");
        assert!(get_message(&pool, &channel.id, &message.id)
            .await
            .unwrap()
            .is_none());
    }

    #[tokio::test]
    async fn event_cursor_reports_oldest_and_advances() {
        let pool = migrated_pool().await;
        assert_eq!(oldest_seq(&pool).await.unwrap(), None);
        assert_eq!(latest_seq(&pool).await.unwrap(), 0);

        let channel = make_channel(&pool, "cursor").await;
        let first = oldest_seq(&pool).await.unwrap().unwrap();
        assert_eq!(latest_seq(&pool).await.unwrap(), first);

        let batch = events_since(&pool, first, 100).await.unwrap();
        assert!(batch.is_empty());

        create_message(&pool, new_message(&channel.id, "next")).await.unwrap();
        let batch = events_since(&pool, first, 1).await.unwrap();
        assert_eq!(batch.len(), 1);
        assert_eq!(batch[0].seq, first + 1);
    }

    #[tokio::test]
    async fn unread_counts_exclude_own_messages_and_reset_on_read() {
        let pool = migrated_pool().await;
        let channel = make_channel(&pool, "chat").await;

        let mut other = new_message(&channel.id, "from someone else");
        other.sender_id = "ui_other";
        create_message(&pool, other).await.unwrap();
        create_message(&pool, new_message(&channel.id, "mine")).await.unwrap();

        let counts = unread_counts(&pool, "ui_1").await.unwrap();
        assert_eq!(counts.len(), 1);
        assert_eq!(counts[0].channel_id, channel.id);
        assert_eq!(counts[0].thread_id, None);
        assert_eq!(counts[0].count, 1, "own messages never count as unread");

        mark_read(&pool, "ui_1", MessageScope::Channel(&channel.id), None)
            .await
            .unwrap();
        assert!(unread_counts(&pool, "ui_1").await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn unread_counts_threads_and_cursor_only_moves_forward() {
        let pool = migrated_pool().await;
        let channel = make_channel(&pool, "chat").await;

        let (root, _) = create_message(&pool, new_message(&channel.id, "root")).await.unwrap();
        let (thread, _) = crate::channels::threads::create_thread(
            &pool,
            crate::channels::threads::NewThread {
                channel_id: &channel.id,
                root_message_id: Some(&root.id),
                owner_identity_id: "ui_1",
                name: Some("t"),
                is_private: false,
                locked: false,
                auto_archive_duration: 1440,
                settings: serde_json::json!({}),
            },
        )
        .await
        .unwrap();

        let mut other = new_message(&channel.id, "thread reply");
        other.sender_id = "ui_other";
        other.thread_id = Some(&thread.id);
        let (reply, _) = create_message(&pool, other).await.unwrap();

        let mut second = new_message(&channel.id, "thread reply 2");
        second.sender_id = "ui_other";
        second.thread_id = Some(&thread.id);
        let (reply2, _) = create_message(&pool, second).await.unwrap();

        let counts = unread_counts(&pool, "ui_1").await.unwrap();
        let thread_count = counts
            .iter()
            .find(|entry| entry.thread_id.as_deref() == Some(thread.id.as_str()))
            .expect("thread count");
        assert_eq!(thread_count.count, 2);

        // Reading up to the newest reply clears it.
        mark_read(
            &pool,
            "ui_1",
            MessageScope::Thread(&thread.id),
            Some(&reply2.id),
        )
        .await
        .unwrap();
        assert!(unread_counts(&pool, "ui_1").await.unwrap().is_empty());

        // Replaying an older cursor must not move the position backwards.
        mark_read(
            &pool,
            "ui_1",
            MessageScope::Thread(&thread.id),
            Some(&reply.id),
        )
        .await
        .unwrap();
        let cursor: (i64,) = sqlx::query_as(
            "SELECT last_sort_key FROM channel_reads WHERE identity_id = 'ui_1' AND scope_kind = 'thread' AND scope_id = ?",
        )
        .bind(&thread.id)
        .fetch_one(&pool)
        .await
        .unwrap();
        let expected: (i64,) =
            sqlx::query_as("SELECT sort_key FROM channel_messages WHERE id = ?")
                .bind(&reply2.id)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(cursor.0, expected.0, "cursor only moves forward");

        // A message from another scope is rejected instead of silently clamping.
        mark_read(
            &pool,
            "ui_1",
            MessageScope::Thread(&thread.id),
            Some(&root.id),
        )
        .await
        .unwrap_err();
    }

    #[tokio::test]
    async fn pruning_removes_only_old_events() {
        let pool = migrated_pool().await;
        let channel = make_channel(&pool, "prune").await;
        create_message(&pool, new_message(&channel.id, "keep")).await.unwrap();

        let old = (Utc::now() - Duration::days(40)).to_rfc3339_opts(SecondsFormat::Millis, true);
        sqlx::query("UPDATE channel_events SET created_at = ? WHERE type = 'channel.create'")
            .bind(old)
            .execute(&pool)
            .await
            .unwrap();

        let removed = prune_events(&pool, 30).await.unwrap();
        assert_eq!(removed, 1);
        let remaining = events_since(&pool, 0, 100).await.unwrap();
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].kind, "message.create");

        assert_eq!(prune_events(&pool, 0).await.unwrap(), 0);
    }

    #[tokio::test]
    async fn concurrent_writes_get_unique_event_seqs() {
        let pool = migrated_pool().await;
        let channel = make_channel(&pool, "concurrent").await;
        let pool = std::sync::Arc::new(pool);

        let mut handles = Vec::new();
        for index in 0..100 {
            let pool = pool.clone();
            let channel_id = channel.id.clone();
            handles.push(tokio::spawn(async move {
                let content = format!("message {index}");
                create_message(&pool, new_message(&channel_id, &content))
                    .await
                    .unwrap();
            }));
        }
        for handle in handles {
            handle.await.unwrap();
        }

        let events = events_since(&pool, 0, 1_000).await.unwrap();
        let mut seqs: Vec<i64> = events.iter().map(|event| event.seq).collect();
        let total = seqs.len();
        seqs.dedup();
        assert_eq!(seqs.len(), total);
        assert_eq!(
            events
                .iter()
                .filter(|event| event.kind == "message.create")
                .count(),
            100
        );
    }
}

