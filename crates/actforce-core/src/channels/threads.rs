//! SQLite persistence for threads and thread membership.
//!
//! A thread is a conversation inside a channel. Messages reference it through
//! `channel_messages.thread_id`; `root_message_id` is optional because forum
//! posts and support tickets are created before their first message.
//!
//! Same rules as `store.rs`: plain SQL against `&DbPool`, writes that must stay
//! consistent run in one transaction, and the event is appended before commit so
//! subscribers never see a row that is not in the log.

use std::sync::Arc;

use chrono::Utc;
use serde_json::{json, Value};
use sqlx::{FromRow, SqliteConnection};

use crate::channels::error::ChannelsError;
use crate::channels::kinds;
use crate::channels::models::{ChannelEvent, Thread};
use crate::channels::snowflake;
use crate::channels::store::{
    append_event, get_channel, is_unique_violation, now_iso, parse_ts, parse_ts_opt, to_value,
};
use crate::database::DbPool;

#[derive(Debug, FromRow)]
struct ThreadRow {
    id: String,
    channel_id: String,
    root_message_id: Option<String>,
    owner_identity_id: String,
    name: Option<String>,
    is_private: i64,
    archived: i64,
    locked: i64,
    auto_archive_duration: i64,
    settings: String,
    last_message_id: Option<String>,
    message_count: i64,
    created_at: String,
    updated_at: String,
    archived_at: Option<String>,
}

impl From<ThreadRow> for Thread {
    fn from(row: ThreadRow) -> Self {
        Self {
            id: row.id,
            channel_id: row.channel_id,
            root_message_id: row.root_message_id,
            owner_identity_id: row.owner_identity_id,
            name: row.name,
            is_private: row.is_private != 0,
            archived: row.archived != 0,
            locked: row.locked != 0,
            auto_archive_duration: row.auto_archive_duration,
            settings: serde_json::from_str(&row.settings).unwrap_or_else(|_| json!({})),
            last_message_id: row.last_message_id,
            message_count: row.message_count,
            created_at: parse_ts(&row.created_at),
            updated_at: parse_ts(&row.updated_at),
            archived_at: parse_ts_opt(row.archived_at.as_deref()),
        }
    }
}

async fn fetch_thread(
    conn: &mut SqliteConnection,
    id: &str,
) -> Result<Option<Thread>, sqlx::Error> {
    let row = sqlx::query_as::<_, ThreadRow>("SELECT * FROM threads WHERE id = ?")
        .bind(id)
        .fetch_optional(&mut *conn)
        .await?;
    Ok(row.map(Thread::from))
}

pub fn validate_auto_archive(value: i64) -> Result<(), ChannelsError> {
    if kinds::AUTO_ARCHIVE_CHOICES.contains(&value) {
        Ok(())
    } else {
        Err(ChannelsError::bad_request(
            "invalid_auto_archive_duration",
            format!(
                "auto_archive_duration must be one of {:?}",
                kinds::AUTO_ARCHIVE_CHOICES
            ),
        ))
    }
}

pub struct NewThread<'a> {
    pub channel_id: &'a str,
    pub root_message_id: Option<&'a str>,
    pub owner_identity_id: &'a str,
    pub name: Option<&'a str>,
    pub is_private: bool,
    /// Read-only/record threads can be created locked (for example work
    /// execution records); user-created threads pass false.
    pub locked: bool,
    pub auto_archive_duration: i64,
    pub settings: Value,
}

pub async fn create_thread(
    pool: &DbPool,
    new: NewThread<'_>,
) -> Result<(Thread, ChannelEvent), ChannelsError> {
    let channel = get_channel(pool, new.channel_id)
        .await?
        .ok_or(ChannelsError::NotFound("channel"))?;

    let capabilities = kinds::capabilities(channel.kind);
    if capabilities.threads.is_empty() {
        return Err(ChannelsError::bad_request(
            "threads_not_supported",
            format!("{} channels do not support threads", channel.kind.as_str()),
        ));
    }
    if new.is_private && !kinds::allows_private_threads(channel.kind) {
        return Err(ChannelsError::bad_request(
            "private_threads_not_supported",
            format!(
                "{} channels do not support private threads",
                channel.kind.as_str()
            ),
        ));
    }
    validate_auto_archive(new.auto_archive_duration)?;

    if let Some(root_message_id) = new.root_message_id {
        let owner: Option<(String,)> =
            sqlx::query_as("SELECT channel_id FROM channel_messages WHERE id = ?")
                .bind(root_message_id)
                .fetch_optional(pool)
                .await?;
        match owner {
            None => {
                return Err(ChannelsError::bad_request(
                    "invalid_root_message",
                    "root message does not exist",
                ))
            }
            Some((channel_id,)) if channel_id != new.channel_id => {
                return Err(ChannelsError::bad_request(
                    "invalid_root_message",
                    "root message belongs to another channel",
                ))
            }
            Some(_) => {}
        }

        let existing: Option<(String,)> =
            sqlx::query_as("SELECT id FROM threads WHERE root_message_id = ?")
                .bind(root_message_id)
                .fetch_optional(pool)
                .await?;
        if existing.is_some() {
            return Err(ChannelsError::conflict(
                "thread_exists",
                "a thread already exists for this message",
            ));
        }
    }

    let (id, _) = snowflake::next();
    let now = now_iso();
    let settings = serde_json::to_string(&new.settings).unwrap_or_else(|_| "{}".into());

    let mut tx = pool.begin().await?;
    let insert = sqlx::query(
        r#"
        INSERT INTO threads
            (id, channel_id, root_message_id, owner_identity_id, name, is_private, archived,
             locked, auto_archive_duration, settings, last_message_id, message_count,
             created_at, updated_at, archived_at)
        VALUES (?, ?, ?, ?, ?, ?, 0, ?, ?, ?, NULL, 0, ?, ?, NULL)
        "#,
    )
    .bind(&id)
    .bind(new.channel_id)
    .bind(new.root_message_id)
    .bind(new.owner_identity_id)
    .bind(new.name)
    .bind(new.is_private as i64)
    .bind(new.locked as i64)
    .bind(new.auto_archive_duration)
    .bind(&settings)
    .bind(&now)
    .bind(&now)
    .execute(&mut *tx)
    .await;

    match insert {
        Ok(_) => {}
        Err(error) if is_unique_violation(&error) => {
            // Lost a race on `ux_threads_root`.
            tx.rollback().await?;
            return Err(ChannelsError::conflict(
                "thread_exists",
                "a thread already exists for this message",
            ));
        }
        Err(error) => return Err(error.into()),
    }

    let thread = fetch_thread(&mut tx, &id)
        .await?
        .ok_or_else(|| ChannelsError::internal("created thread disappeared"))?;
    let event = append_event(&mut tx, "thread.create", Some(new.channel_id), to_value(&thread)?).await?;
    tx.commit().await?;

    Ok((thread, event))
}

/// Same as `create_thread` but inside a caller-owned transaction. The caller
/// MUST have validated the channel kind (threads capability) and MUST pass
/// `root_message_id: None` / `is_private: false` (inbound ticket creation).
pub(crate) async fn create_thread_conn(
    conn: &mut SqliteConnection,
    new: NewThread<'_>,
) -> Result<(Thread, ChannelEvent), ChannelsError> {
    if new.is_private {
        return Err(ChannelsError::bad_request(
            "private_threads_not_supported",
            "inbound ticket threads are never private",
        ));
    }
    if new.root_message_id.is_some() {
        return Err(ChannelsError::bad_request(
            "invalid_root_message",
            "inbound ticket threads have no root message",
        ));
    }
    validate_auto_archive(new.auto_archive_duration)?;

    let (id, _) = snowflake::next();
    let now = now_iso();
    let settings = serde_json::to_string(&new.settings).unwrap_or_else(|_| "{}".into());

    sqlx::query(
        r#"
        INSERT INTO threads
            (id, channel_id, root_message_id, owner_identity_id, name, is_private, archived,
             locked, auto_archive_duration, settings, last_message_id, message_count,
             created_at, updated_at, archived_at)
        VALUES (?, ?, NULL, ?, ?, 0, 0, ?, ?, ?, NULL, 0, ?, ?, NULL)
        "#,
    )
    .bind(&id)
    .bind(new.channel_id)
    .bind(new.owner_identity_id)
    .bind(new.name)
    .bind(new.locked as i64)
    .bind(new.auto_archive_duration)
    .bind(&settings)
    .bind(&now)
    .bind(&now)
    .execute(&mut *conn)
    .await?;

    let thread = fetch_thread(conn, &id)
        .await?
        .ok_or_else(|| ChannelsError::internal("created thread disappeared"))?;
    let event = append_event(
        conn,
        "thread.create",
        Some(new.channel_id),
        to_value(&thread)?,
    )
    .await?;
    Ok((thread, event))
}

pub async fn get_thread(pool: &DbPool, id: &str) -> Result<Option<Thread>, ChannelsError> {
    let row = sqlx::query_as::<_, ThreadRow>("SELECT * FROM threads WHERE id = ?")
        .bind(id)
        .fetch_optional(pool)
        .await?;
    Ok(row.map(Thread::from))
}

/// Threads of a channel, newest activity first. `before` is a thread id and
/// resolves to the `(updated_at, id)` cursor so pagination is stable.
pub async fn list_threads(
    pool: &DbPool,
    channel_id: &str,
    include_archived: bool,
    before: Option<&str>,
    limit: u32,
) -> Result<Vec<Thread>, ChannelsError> {
    let limit = limit.clamp(1, 100) as i64;

    let rows = if let Some(before) = before {
        let cursor: Option<(String,)> =
            sqlx::query_as("SELECT updated_at FROM threads WHERE id = ? AND channel_id = ?")
                .bind(before)
                .bind(channel_id)
                .fetch_optional(pool)
                .await?;
        let Some((updated_at,)) = cursor else {
            return Err(ChannelsError::bad_request(
                "invalid_cursor",
                "before does not reference a thread in this channel",
            ));
        };
        sqlx::query_as::<_, ThreadRow>(
            r#"
            SELECT * FROM threads
            WHERE channel_id = ?
              AND (? = 1 OR archived = 0)
              AND (updated_at < ? OR (updated_at = ? AND id < ?))
            ORDER BY updated_at DESC, id DESC
            LIMIT ?
            "#,
        )
        .bind(channel_id)
        .bind(include_archived as i64)
        .bind(&updated_at)
        .bind(&updated_at)
        .bind(before)
        .bind(limit)
        .fetch_all(pool)
        .await?
    } else {
        sqlx::query_as::<_, ThreadRow>(
            r#"
            SELECT * FROM threads
            WHERE channel_id = ? AND (? = 1 OR archived = 0)
            ORDER BY updated_at DESC, id DESC
            LIMIT ?
            "#,
        )
        .bind(channel_id)
        .bind(include_archived as i64)
        .bind(limit)
        .fetch_all(pool)
        .await?
    };

    Ok(rows.into_iter().map(Thread::from).collect())
}

#[derive(Default)]
pub struct ThreadUpdate<'a> {
    pub name: Option<&'a str>,
    pub archived: Option<bool>,
    pub locked: Option<bool>,
    pub auto_archive_duration: Option<i64>,
    pub settings: Option<Value>,
}

pub async fn update_thread(
    pool: &DbPool,
    id: &str,
    patch: ThreadUpdate<'_>,
) -> Result<(Thread, ChannelEvent), ChannelsError> {
    let mut thread = get_thread(pool, id)
        .await?
        .ok_or(ChannelsError::NotFound("thread"))?;

    if let Some(duration) = patch.auto_archive_duration {
        validate_auto_archive(duration)?;
        thread.auto_archive_duration = duration;
    }
    if let Some(name) = patch.name {
        thread.name = Some(name.to_string());
    }
    if let Some(locked) = patch.locked {
        thread.locked = locked;
    }
    if let Some(settings) = patch.settings {
        thread.settings = settings;
    }

    let now = now_iso();
    if let Some(archived) = patch.archived {
        thread.archived = archived;
        thread.archived_at = if archived { Some(Utc::now()) } else { None };
    }
    thread.updated_at = Utc::now();

    let settings = serde_json::to_string(&thread.settings).unwrap_or_else(|_| "{}".into());
    let archived_at = thread
        .archived_at
        .map(|value| value.to_rfc3339_opts(chrono::SecondsFormat::Millis, true));

    let mut tx = pool.begin().await?;
    sqlx::query(
        r#"
        UPDATE threads
        SET name = ?, archived = ?, locked = ?, auto_archive_duration = ?, settings = ?,
            archived_at = ?, updated_at = ?
        WHERE id = ?
        "#,
    )
    .bind(thread.name.as_deref())
    .bind(thread.archived as i64)
    .bind(thread.locked as i64)
    .bind(thread.auto_archive_duration)
    .bind(&settings)
    .bind(archived_at)
    .bind(&now)
    .bind(id)
    .execute(&mut *tx)
    .await?;

    let thread = fetch_thread(&mut tx, id)
        .await?
        .ok_or_else(|| ChannelsError::internal("updated thread disappeared"))?;
    let event = append_event(
        &mut tx,
        "thread.update",
        Some(&thread.channel_id),
        to_value(&thread)?,
    )
    .await?;
    tx.commit().await?;

    Ok((thread, event))
}

/// Hard delete. Messages cascade; the event log keeps a tombstone.
pub async fn delete_thread(
    pool: &DbPool,
    id: &str,
) -> Result<Option<ChannelEvent>, ChannelsError> {
    let Some(thread) = get_thread(pool, id).await? else {
        return Ok(None);
    };

    let mut tx = pool.begin().await?;
    sqlx::query("DELETE FROM threads WHERE id = ?")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    let event = append_event(
        &mut tx,
        "thread.delete",
        Some(&thread.channel_id),
        json!({ "id": id, "channel_id": thread.channel_id }),
    )
    .await?;
    tx.commit().await?;

    Ok(Some(event))
}

/// Archive threads whose `auto_archive_duration` has elapsed. Returns the
/// `thread.update` events so the caller can broadcast them; the daily-style
/// janitor calls this every minute (four indexed queries, no scans).
pub async fn archive_idle(pool: &DbPool) -> Result<Vec<ChannelEvent>, ChannelsError> {
    let now = Utc::now();
    let mut events = Vec::new();

    for minutes in kinds::AUTO_ARCHIVE_CHOICES {
        let cutoff = (now - chrono::Duration::minutes(*minutes))
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let rows: Vec<(String,)> = sqlx::query_as(
            "SELECT id FROM threads WHERE archived = 0 AND auto_archive_duration = ? AND updated_at < ? \
             AND json_extract(settings, '$.work_execution') IS NULL",
        )
        .bind(minutes)
        .bind(&cutoff)
        .fetch_all(pool)
        .await?;

        for (id,) in rows {
            let (_, event) = update_thread(
                pool,
                &id,
                ThreadUpdate {
                    archived: Some(true),
                    ..Default::default()
                },
            )
            .await?;
            events.push(event);
        }
    }

    Ok(events)
}

/// Called by the message write path: keep `last_message_id`, `message_count` and
/// `updated_at` in sync. Runs inside the caller's transaction so the counter can
/// never drift from the messages themselves.
pub async fn bump_thread(
    conn: &mut SqliteConnection,
    thread_id: &str,
    message_id: &str,
    now: &str,
) -> Result<(), ChannelsError> {
    sqlx::query(
        "UPDATE threads SET last_message_id = ?, message_count = message_count + 1, updated_at = ? WHERE id = ?",
    )
    .bind(message_id)
    .bind(now)
    .bind(thread_id)
    .execute(&mut *conn)
    .await?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Membership (private threads; v1 only the owner and invitees are added)
// ---------------------------------------------------------------------------

pub async fn add_member(
    pool: &DbPool,
    thread_id: &str,
    identity_id: &str,
) -> Result<(), ChannelsError> {
    sqlx::query(
        "INSERT OR IGNORE INTO thread_members (thread_id, identity_id, joined_at) VALUES (?, ?, ?)",
    )
    .bind(thread_id)
    .bind(identity_id)
    .bind(now_iso())
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn remove_member(
    pool: &DbPool,
    thread_id: &str,
    identity_id: &str,
) -> Result<(), ChannelsError> {
    sqlx::query("DELETE FROM thread_members WHERE thread_id = ? AND identity_id = ?")
        .bind(thread_id)
        .bind(identity_id)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn list_members(pool: &DbPool, thread_id: &str) -> Result<Vec<String>, ChannelsError> {
    let rows: Vec<(String,)> = sqlx::query_as(
        "SELECT identity_id FROM thread_members WHERE thread_id = ? ORDER BY joined_at ASC",
    )
    .bind(thread_id)
    .fetch_all(pool)
    .await?;
    Ok(rows.into_iter().map(|(id,)| id).collect())
}

pub async fn is_member(
    pool: &DbPool,
    thread_id: &str,
    identity_id: &str,
) -> Result<bool, ChannelsError> {
    let row: Option<(i64,)> = sqlx::query_as(
        "SELECT 1 FROM thread_members WHERE thread_id = ? AND identity_id = ?",
    )
    .bind(thread_id)
    .bind(identity_id)
    .fetch_optional(pool)
    .await?;
    Ok(row.is_some())
}

// ---------------------------------------------------------------------------
// Event helpers (shared by the WebSocket and the sync endpoint)
// ---------------------------------------------------------------------------

/// Thread id carried by an event: `thread.*` events use `data.id`, message
/// events use `data.thread_id`.
pub fn event_thread_id<'a>(kind: &str, data: &'a Value) -> Option<&'a str> {
    let field = if kind.starts_with("thread.") {
        "id"
    } else {
        "thread_id"
    };
    data.get(field).and_then(Value::as_str)
}

/// Async half of delivery: private threads are only pushed to their owner,
/// members and admins. `access` caches privacy per connection and is
/// invalidated whenever a thread is updated or deleted.
pub async fn event_allowed(
    pool: &DbPool,
    access: &mut ThreadAccess,
    kind: &str,
    data: &Value,
) -> bool {
    if kind == "thread.update" || kind == "thread.delete" {
        if let Some(thread_id) = data.get("id").and_then(Value::as_str) {
            access.invalidate(thread_id);
        }
    }
    match event_thread_id(kind, data) {
        None => true,
        Some(thread_id) => access.allows(pool, thread_id).await,
    }
}

// ---------------------------------------------------------------------------
// Delivery-time access (WebSocket and sync)
// ---------------------------------------------------------------------------

/// Delivery-time thread check, shared by the WebSocket and the `sync` endpoint.
///
/// It is a thin wrapper around [`ThreadVisibility`]: the policy lives in one
/// place, and support/ticketing swaps the implementation instead of editing the
/// push path.
pub struct ThreadAccess {
    identity_id: String,
    is_admin: bool,
    visibility: Arc<dyn crate::channels::visibility::ThreadVisibility>,
}

impl ThreadAccess {
    pub fn new(identity_id: impl Into<String>, is_admin: bool) -> Self {
        Self::with_visibility(
            identity_id,
            is_admin,
            Arc::new(crate::channels::visibility::InheritChannel),
        )
    }

    pub fn with_visibility(
        identity_id: impl Into<String>,
        is_admin: bool,
        visibility: Arc<dyn crate::channels::visibility::ThreadVisibility>,
    ) -> Self {
        Self {
            identity_id: identity_id.into(),
            is_admin,
            visibility,
        }
    }

    /// Kept so callers do not need to know whether the implementation caches.
    pub fn invalidate(&mut self, _thread_id: &str) {}

    pub async fn allows(&mut self, pool: &DbPool, thread_id: &str) -> bool {
        self.visibility
            .allows(pool, &self.identity_id, self.is_admin, thread_id)
            .await
            .unwrap_or(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::channels::models::ChannelKind;
    use crate::channels::store;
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

    async fn make_channel(pool: &DbPool, kind: ChannelKind, name: &str) -> String {
        store::create_channel(
            pool,
            store::NewChannel {
                owner_identity_id: "ui_owner",
                kind,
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
            .id
    }

    async fn make_message(pool: &DbPool, channel_id: &str, content: &str) -> String {
        store::create_message(
            pool,
            store::NewMessage {
                channel_id,
                sender_id: "ui_owner",
                sender_kind: crate::channels::models::SenderKind::User,
                sender_name: "Owner",
                content,
                embeds: &[],
                attachments: &[],
                mentions: &[],
                reference_id: None,
                client_msg_id: None,
                external_id: None,
                thread_id: None,
            },
        )
        .await
        .unwrap()
        .0
        .id
    }

    fn new_thread<'a>(channel_id: &'a str) -> NewThread<'a> {
        NewThread {
            channel_id,
            root_message_id: None,
            owner_identity_id: "ui_owner",
            name: Some("排查"),
            is_private: false,
            locked: false,
            auto_archive_duration: kinds::DEFAULT_AUTO_ARCHIVE_MINUTES,
            settings: json!({}),
        }
    }

    #[tokio::test]
    async fn thread_lifecycle_writes_events() {
        let pool = migrated_pool().await;
        let channel_id = make_channel(&pool, ChannelKind::Chat, "chat").await;

        let (thread, created) = create_thread(&pool, new_thread(&channel_id)).await.unwrap();
        assert_eq!(created.kind, "thread.create");
        assert_eq!(created.channel_id.as_deref(), Some(channel_id.as_str()));
        assert_eq!(thread.channel_id, channel_id);
        assert!(!thread.archived);
        assert_eq!(thread.message_count, 0);

        let (archived, event) = update_thread(
            &pool,
            &thread.id,
            ThreadUpdate {
                archived: Some(true),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert!(archived.archived);
        assert!(archived.archived_at.is_some());
        assert_eq!(event.kind, "thread.update");

        let deleted = delete_thread(&pool, &thread.id).await.unwrap().unwrap();
        assert_eq!(deleted.kind, "thread.delete");
        assert!(get_thread(&pool, &thread.id).await.unwrap().is_none());

        let kinds: Vec<(String,)> = sqlx::query_as(
            "SELECT type FROM channel_events WHERE channel_id = ? AND type LIKE 'thread.%' ORDER BY seq",
        )
                .bind(&channel_id)
                .fetch_all(&pool)
                .await
                .unwrap();
        let kinds: Vec<&str> = kinds.iter().map(|(kind,)| kind.as_str()).collect();
        assert_eq!(kinds, vec!["thread.create", "thread.update", "thread.delete"]);
    }

    #[tokio::test]
    async fn threads_require_a_supporting_kind() {
        let pool = migrated_pool().await;
        let dm = make_channel(&pool, ChannelKind::Dm, "dm").await;
        let error = create_thread(&pool, new_thread(&dm)).await.unwrap_err();
        match error {
            ChannelsError::BadRequest { code, .. } => assert_eq!(code, "threads_not_supported"),
            other => panic!("unexpected error: {other:?}"),
        }
    }

    #[tokio::test]
    async fn root_message_must_exist_in_the_same_channel_and_be_unused() {
        let pool = migrated_pool().await;
        let channel_id = make_channel(&pool, ChannelKind::Chat, "chat").await;
        let other = make_channel(&pool, ChannelKind::Chat, "other").await;
        let message = make_message(&pool, &channel_id, "root").await;
        let foreign = make_message(&pool, &other, "elsewhere").await;

        let mut new = new_thread(&channel_id);
        new.root_message_id = Some(&foreign);
        match create_thread(&pool, new).await.unwrap_err() {
            ChannelsError::BadRequest { code, .. } => assert_eq!(code, "invalid_root_message"),
            other => panic!("unexpected error: {other:?}"),
        }

        let mut new = new_thread(&channel_id);
        new.root_message_id = Some(&message);
        create_thread(&pool, new).await.unwrap();

        let mut again = new_thread(&channel_id);
        again.root_message_id = Some(&message);
        match create_thread(&pool, again).await.unwrap_err() {
            ChannelsError::Conflict { code, .. } => assert_eq!(code, "thread_exists"),
            other => panic!("unexpected error: {other:?}"),
        }
    }

    #[tokio::test]
    async fn list_filters_archived_and_paginates() {
        let pool = migrated_pool().await;
        let channel_id = make_channel(&pool, ChannelKind::Chat, "chat").await;

        let mut ids = Vec::new();
        for index in 0..3 {
            let mut new = new_thread(&channel_id);
            let name = format!("t{index}");
            new.name = Some(&name);
            let (thread, _) = create_thread(&pool, new).await.unwrap();
            ids.push(thread.id);
        }

        let all = list_threads(&pool, &channel_id, false, None, 50).await.unwrap();
        assert_eq!(all.len(), 3);
        assert_eq!(all[0].id, ids[2], "newest activity first");

        let first_page = list_threads(&pool, &channel_id, false, None, 2).await.unwrap();
        assert_eq!(first_page.len(), 2);
        let second_page =
            list_threads(&pool, &channel_id, false, Some(&first_page[1].id), 2)
                .await
                .unwrap();
        assert_eq!(second_page.len(), 1);
        assert_eq!(second_page[0].id, ids[0]);

        update_thread(
            &pool,
            &ids[0],
            ThreadUpdate {
                archived: Some(true),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        let visible = list_threads(&pool, &channel_id, false, None, 50).await.unwrap();
        assert_eq!(visible.len(), 2);
        let with_archived = list_threads(&pool, &channel_id, true, None, 50).await.unwrap();
        assert_eq!(with_archived.len(), 3);
    }

    #[tokio::test]
    async fn cursor_from_another_channel_is_rejected() {
        let pool = migrated_pool().await;
        let channel_id = make_channel(&pool, ChannelKind::Chat, "chat").await;
        let other = make_channel(&pool, ChannelKind::Chat, "other").await;
        let (thread, _) = create_thread(&pool, new_thread(&channel_id)).await.unwrap();

        match list_threads(&pool, &other, false, Some(&thread.id), 10)
            .await
            .unwrap_err()
        {
            ChannelsError::BadRequest { code, .. } => assert_eq!(code, "invalid_cursor"),
            other => panic!("unexpected error: {other:?}"),
        }
    }

    #[tokio::test]
    async fn auto_archive_duration_is_validated() {
        let pool = migrated_pool().await;
        let channel_id = make_channel(&pool, ChannelKind::Chat, "chat").await;
        let mut new = new_thread(&channel_id);
        new.auto_archive_duration = 120;
        match create_thread(&pool, new).await.unwrap_err() {
            ChannelsError::BadRequest { code, .. } => {
                assert_eq!(code, "invalid_auto_archive_duration")
            }
            other => panic!("unexpected error: {other:?}"),
        }
    }

    #[tokio::test]
    async fn deleting_a_thread_cascades_its_messages() {
        let pool = migrated_pool().await;
        let channel_id = make_channel(&pool, ChannelKind::Chat, "chat").await;
        let (thread, _) = create_thread(&pool, new_thread(&channel_id)).await.unwrap();

        sqlx::query(
            "INSERT INTO channel_messages (id, channel_id, thread_id, sort_key, sender_id, created_at) \
             VALUES ('tm1', ?, ?, 1, 'ui_owner', 'x')",
        )
        .bind(&channel_id)
        .bind(&thread.id)
        .execute(&pool)
        .await
        .unwrap();

        delete_thread(&pool, &thread.id).await.unwrap();
        let count: (i64,) =
            sqlx::query_as("SELECT COUNT(*) FROM channel_messages WHERE thread_id = ?")
                .bind(&thread.id)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(count.0, 0);
    }

    #[tokio::test]
    async fn bump_thread_tracks_counters() {
        let pool = migrated_pool().await;
        let channel_id = make_channel(&pool, ChannelKind::Chat, "chat").await;
        let (thread, _) = create_thread(&pool, new_thread(&channel_id)).await.unwrap();

        let mut tx = pool.begin().await.unwrap();
        bump_thread(&mut tx, &thread.id, "m1", &now_iso()).await.unwrap();
        bump_thread(&mut tx, &thread.id, "m2", &now_iso()).await.unwrap();
        tx.commit().await.unwrap();

        let thread = get_thread(&pool, &thread.id).await.unwrap().unwrap();
        assert_eq!(thread.message_count, 2);
        assert_eq!(thread.last_message_id.as_deref(), Some("m2"));
    }

    #[tokio::test]
    async fn thread_access_follows_privacy_and_membership() {
        let pool = migrated_pool().await;
        let channel_id = make_channel(&pool, ChannelKind::Chat, "chat").await;

        let (public, _) = create_thread(&pool, new_thread(&channel_id)).await.unwrap();
        let mut access = ThreadAccess::new("ui_other", false);
        assert!(access.allows(&pool, &public.id).await);

        let mut new = new_thread(&channel_id);
        new.is_private = true;
        let (private, _) = create_thread(&pool, new).await.unwrap();

        assert!(!access.allows(&pool, &private.id).await);

        // Owner and members see it.
        let mut owner_access = ThreadAccess::new("ui_owner", false);
        assert!(owner_access.allows(&pool, &private.id).await);
        add_member(&pool, &private.id, "ui_other").await.unwrap();
        assert!(access.allows(&pool, &private.id).await);

        // Admin bypasses membership.
        let mut admin_access = ThreadAccess::new("ui_admin", true);
        assert!(admin_access.allows(&pool, &private.id).await);
    }

    #[tokio::test]
    async fn idle_threads_archive_after_their_duration() {
        let pool = migrated_pool().await;
        let channel_id = make_channel(&pool, ChannelKind::Chat, "chat").await;

        let (fresh, _) = create_thread(&pool, new_thread(&channel_id)).await.unwrap();
        let mut old = new_thread(&channel_id);
        old.name = Some("old");
        old.auto_archive_duration = 60;
        let (stale, _) = create_thread(&pool, old).await.unwrap();

        // Backdate only the 60-minute thread.
        sqlx::query("UPDATE threads SET updated_at = ? WHERE id = ?")
            .bind("2000-01-01T00:00:00.000Z")
            .bind(&stale.id)
            .execute(&pool)
            .await
            .unwrap();

        let events = archive_idle(&pool).await.unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].kind, "thread.update");

        assert!(get_thread(&pool, &stale.id).await.unwrap().unwrap().archived);
        assert!(!get_thread(&pool, &fresh.id).await.unwrap().unwrap().archived);
    }

    #[tokio::test]
    async fn members_are_idempotent() {
        let pool = migrated_pool().await;
        let channel_id = make_channel(&pool, ChannelKind::Chat, "chat").await;
        let mut new = new_thread(&channel_id);
        new.is_private = true;
        let (thread, _) = create_thread(&pool, new).await.unwrap();

        add_member(&pool, &thread.id, "ui_a").await.unwrap();
        add_member(&pool, &thread.id, "ui_a").await.unwrap();
        add_member(&pool, &thread.id, "ui_b").await.unwrap();
        assert_eq!(list_members(&pool, &thread.id).await.unwrap().len(), 2);
        assert!(is_member(&pool, &thread.id, "ui_a").await.unwrap());

        remove_member(&pool, &thread.id, "ui_a").await.unwrap();
        assert!(!is_member(&pool, &thread.id, "ui_a").await.unwrap());
    }
}
