//! SQLite persistence for channels, messages and the durable event log.
//!
//! No trait: ActForce ships SQLite only, and a single implementation behind a
//! trait would just add indirection. Writes that must stay consistent (message,
//! `last_message_id`, event) run inside one transaction, and callers broadcast
//! only after the transaction commits.

use chrono::{DateTime, Duration, NaiveDateTime, SecondsFormat, Utc};
use serde::de::DeserializeOwned;
use serde_json::{json, Value};
use sqlx::{FromRow, SqliteConnection};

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
    topic: Option<String>,
    position: i64,
    owner_identity_id: String,
    last_message_id: Option<String>,
    recipients: String,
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
    root_id: Option<String>,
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

fn now_iso() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn parse_ts(value: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(value)
        .map(|parsed| parsed.with_timezone(&Utc))
        .or_else(|_| {
            NaiveDateTime::parse_from_str(value, "%Y-%m-%d %H:%M:%S")
                .map(|naive| naive.and_utc())
        })
        .unwrap_or_else(|_| Utc::now())
}

fn parse_ts_opt(value: Option<&str>) -> Option<DateTime<Utc>> {
    value.map(parse_ts)
}

fn parse_json<T: DeserializeOwned + Default>(value: &str) -> T {
    serde_json::from_str(value).unwrap_or_default()
}

impl From<ChannelRow> for Channel {
    fn from(row: ChannelRow) -> Self {
        Self {
            id: row.id,
            kind: ChannelKind::parse(&row.kind).unwrap_or_default(),
            name: row.name,
            topic: row.topic,
            position: row.position as i32,
            owner_identity_id: row.owner_identity_id,
            last_message_id: row.last_message_id,
            recipients: parse_json(&row.recipients),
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
            root_id: row.root_id,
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

async fn append_event(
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

fn to_value<T: serde::Serialize>(value: &T) -> Result<Value, ChannelsError> {
    serde_json::to_value(value).map_err(|error| ChannelsError::internal(error.to_string()))
}

fn is_unique_violation(error: &sqlx::Error) -> bool {
    error
        .as_database_error()
        .map(|database| database.is_unique_violation())
        .unwrap_or(false)
}

// ---------------------------------------------------------------------------
// Channels
// ---------------------------------------------------------------------------

pub async fn create_channel(
    pool: &DbPool,
    owner_identity_id: &str,
    kind: ChannelKind,
    name: Option<&str>,
    topic: Option<&str>,
    position: i32,
    recipients: &[String],
) -> Result<(Channel, ChannelEvent), ChannelsError> {
    let (id, _) = snowflake::next();
    let now = now_iso();
    let recipients_json = serde_json::to_string(recipients).unwrap_or_else(|_| "[]".into());

    let mut tx = pool.begin().await?;
    sqlx::query(
        r#"
        INSERT INTO channels
            (id, kind, name, topic, position, owner_identity_id, last_message_id, recipients, archived, created_at, updated_at)
        VALUES (?, ?, ?, ?, ?, ?, NULL, ?, 0, ?, ?)
        "#,
    )
    .bind(&id)
    .bind(kind.as_str())
    .bind(name)
    .bind(topic)
    .bind(position)
    .bind(owner_identity_id)
    .bind(&recipients_json)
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
    pub topic: Option<&'a str>,
    pub position: Option<i32>,
    pub archived: Option<bool>,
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
    let topic = update.topic.or(current.topic.as_deref());
    let position = update.position.unwrap_or(current.position);
    let archived = update.archived.unwrap_or(current.archived);
    let now = now_iso();

    sqlx::query(
        "UPDATE channels SET name = ?, topic = ?, position = ?, archived = ?, updated_at = ? WHERE id = ?",
    )
    .bind(name)
    .bind(topic)
    .bind(position)
    .bind(archived as i64)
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
}

async fn find_message_by_client_id(
    pool: &DbPool,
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
    .fetch_optional(pool)
    .await?;
    Ok(row.map(ChannelMessage::from))
}

/// Insert a message, bump `last_message_id` and append the event, all in one
/// transaction. Returns `None` for the event when an idempotent retry hit an
/// existing message (nothing new was written).
pub async fn create_message(
    pool: &DbPool,
    new: NewMessage<'_>,
) -> Result<(ChannelMessage, Option<ChannelEvent>), ChannelsError> {
    if let Some(client_msg_id) = new.client_msg_id {
        if let Some(existing) =
            find_message_by_client_id(pool, new.channel_id, new.sender_id, client_msg_id).await?
        {
            return Ok((existing, None));
        }
    }

    let (id, sort_key) = snowflake::next();
    let now = now_iso();
    let message_type: i64 = if new.reference_id.is_some() { 19 } else { 0 };
    let embeds = serde_json::to_string(new.embeds).unwrap_or_else(|_| "[]".into());
    let attachments = serde_json::to_string(new.attachments).unwrap_or_else(|_| "[]".into());
    let mentions = serde_json::to_string(new.mentions).unwrap_or_else(|_| "[]".into());

    let mut tx = pool.begin().await?;
    let insert = sqlx::query(
        r#"
        INSERT INTO channel_messages
            (id, channel_id, sort_key, client_msg_id, sender_id, sender_kind, sender_name,
             content, embeds, attachments, mentions, pinned, message_type, reference_id,
             root_id, edited_at, created_at)
        VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 0, ?, ?, NULL, NULL, ?)
        "#,
    )
    .bind(&id)
    .bind(new.channel_id)
    .bind(sort_key)
    .bind(new.client_msg_id)
    .bind(new.sender_id)
    .bind(new.sender_kind.as_str())
    .bind(new.sender_name)
    .bind(new.content)
    .bind(&embeds)
    .bind(&attachments)
    .bind(&mentions)
    .bind(message_type)
    .bind(new.reference_id)
    .bind(&now)
    .execute(&mut *tx)
    .await;

    match insert {
        Ok(_) => {}
        Err(error) if is_unique_violation(&error) => {
            // Lost a race on the same client_msg_id: return the winner.
            tx.rollback().await?;
            if let Some(client_msg_id) = new.client_msg_id {
                if let Some(existing) = find_message_by_client_id(
                    pool,
                    new.channel_id,
                    new.sender_id,
                    client_msg_id,
                )
                .await?
                {
                    return Ok((existing, None));
                }
            }
            return Err(error.into());
        }
        Err(error) => return Err(error.into()),
    }

    sqlx::query("UPDATE channels SET last_message_id = ?, updated_at = ? WHERE id = ?")
        .bind(&id)
        .bind(&now)
        .bind(new.channel_id)
        .execute(&mut *tx)
        .await?;

    let message = fetch_message(&mut tx, new.channel_id, &id)
        .await?
        .ok_or_else(|| ChannelsError::internal("created message disappeared"))?;
    let event = append_event(
        &mut tx,
        "message.create",
        Some(new.channel_id),
        to_value(&message)?,
    )
    .await?;
    tx.commit().await?;

    Ok((message, Some(event)))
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

async fn cursor_sort_key(
    pool: &DbPool,
    channel_id: &str,
    message_id: &str,
) -> Result<Option<i64>, ChannelsError> {
    let row: Option<(i64,)> = sqlx::query_as(
        "SELECT sort_key FROM channel_messages WHERE channel_id = ? AND id = ?",
    )
    .bind(channel_id)
    .bind(message_id)
    .fetch_optional(pool)
    .await?;
    Ok(row.map(|(key,)| key))
}

pub async fn list_messages(
    pool: &DbPool,
    channel_id: &str,
    before: Option<&str>,
    after: Option<&str>,
    limit: u32,
) -> Result<Vec<ChannelMessage>, ChannelsError> {
    let limit = limit.clamp(1, 100) as i64;

    let rows = if let Some(before) = before {
        let Some(key) = cursor_sort_key(pool, channel_id, before).await? else {
            return Err(ChannelsError::bad_request(
                "invalid_cursor",
                "before does not reference a message in this channel",
            ));
        };
        let mut rows = sqlx::query_as::<_, MessageRow>(
            r#"
            SELECT * FROM channel_messages
            WHERE channel_id = ? AND (sort_key < ? OR (sort_key = ? AND id < ?))
            ORDER BY sort_key DESC, id DESC
            LIMIT ?
            "#,
        )
        .bind(channel_id)
        .bind(key)
        .bind(key)
        .bind(before)
        .bind(limit)
        .fetch_all(pool)
        .await?;
        rows.reverse();
        rows
    } else if let Some(after) = after {
        let Some(key) = cursor_sort_key(pool, channel_id, after).await? else {
            return Err(ChannelsError::bad_request(
                "invalid_cursor",
                "after does not reference a message in this channel",
            ));
        };
        sqlx::query_as::<_, MessageRow>(
            r#"
            SELECT * FROM channel_messages
            WHERE channel_id = ? AND (sort_key > ? OR (sort_key = ? AND id > ?))
            ORDER BY sort_key ASC, id ASC
            LIMIT ?
            "#,
        )
        .bind(channel_id)
        .bind(key)
        .bind(key)
        .bind(after)
        .bind(limit)
        .fetch_all(pool)
        .await?
    } else {
        let mut rows = sqlx::query_as::<_, MessageRow>(
            r#"
            SELECT * FROM channel_messages
            WHERE channel_id = ?
            ORDER BY sort_key DESC, id DESC
            LIMIT ?
            "#,
        )
        .bind(channel_id)
        .bind(limit)
        .fetch_all(pool)
        .await?;
        rows.reverse();
        rows
    };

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
    if fetch_message(&mut tx, channel_id, id).await?.is_none() {
        tx.rollback().await?;
        return Ok(None);
    }

    sqlx::query("DELETE FROM channel_messages WHERE channel_id = ? AND id = ?")
        .bind(channel_id)
        .bind(id)
        .execute(&mut *tx)
        .await?;
    let event = append_event(
        &mut tx,
        "message.delete",
        Some(channel_id),
        json!({ "id": id, "channel_id": channel_id }),
    )
    .await?;
    tx.commit().await?;

    Ok(Some(event))
}

// ---------------------------------------------------------------------------
// Event log
// ---------------------------------------------------------------------------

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
        create_channel(pool, "ui_owner", ChannelKind::Text, Some(name), None, 0, &[])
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
        }
    }

    #[tokio::test]
    async fn channel_crud_writes_events_and_cascades() {
        let pool = migrated_pool().await;
        let created = make_channel(&pool, "general").await;
        assert_eq!(created.kind, ChannelKind::Text);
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
        assert!(list_messages(&pool, &created.id, None, None, 50)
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

        let latest = list_messages(&pool, &channel.id, None, None, 3).await.unwrap();
        assert_eq!(latest.len(), 3);
        assert_eq!(latest[2].content, "message 4");

        let older = list_messages(&pool, &channel.id, Some(&latest[0].id), None, 10)
            .await
            .unwrap();
        assert_eq!(
            older.iter().map(|message| message.content.as_str()).collect::<Vec<_>>(),
            vec!["message 0", "message 1"]
        );

        let newer = list_messages(&pool, &channel.id, None, Some(&latest[2].id), 10)
            .await
            .unwrap();
        assert!(newer.is_empty());

        let newer = list_messages(&pool, &channel.id, None, Some(&latest[0].id), 10)
            .await
            .unwrap();
        assert_eq!(newer.len(), 2);

        let missing = list_messages(&pool, &channel.id, Some("nope"), None, 10).await;
        assert!(matches!(
            missing,
            Err(ChannelsError::BadRequest {
                code: "invalid_cursor",
                ..
            })
        ));

        // Messages from another channel must not leak into the page.
        let other = make_channel(&pool, "other").await;
        assert!(list_messages(&pool, &other.id, None, None, 50)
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

