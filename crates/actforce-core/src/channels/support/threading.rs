//! Thread resolution for inbound external messages.
//!
//! Rule (see `openspec/changes/add-email-connector/design.md`):
//!
//! 1. `In-Reply-To` / `References` hit a local message (`channel_messages.external_id`)
//!    → reuse that ticket (reopening it when closed), regardless of the window.
//! 2. Otherwise the contact's open ticket (`closed_at IS NULL`) in the same inbox:
//!    - within the silence window → reuse;
//!    - past the window → close it (`close_reason = 'inactive'`) and start a new one.
//! 3. Otherwise create a new ticket (a thread under the inbox + a `support_cases` row).
//!
//! Concurrency: `ux_support_cases_open_contact` (channel_id, contact_id) WHERE
//! closed_at IS NULL guarantees at most one open ticket per contact and inbox.
//! A unique violation bubbles up as an error and the caller retries the whole
//! ingest (see `inbound::ingest`).

use chrono::{Duration, Utc};
use serde_json::json;
use sqlx::SqliteConnection;

use crate::channels::error::ChannelsError;
use crate::channels::models::ChannelEvent;
use crate::channels::store::{is_unique_violation, now_iso, parse_ts};
use crate::channels::support::inbound::normalize_message_id;
use crate::channels::threads::{self, NewThread};

pub const TICKET_AUTO_ARCHIVE_MINUTES: i64 = 10_080; // 7 days

pub struct ThreadInput<'a> {
    pub channel_id: &'a str,
    pub contact_id: &'a str,
    pub connector_id: Option<&'a str>,
    /// `threads.owner_identity_id` is NOT NULL; inbound has no identity so we
    /// use the inbox channel owner (or the `system` sentinel).
    pub owner_identity_id: &'a str,
    pub subject: Option<&'a str>,
    /// `In-Reply-To` + `References` message ids, in priority order.
    pub references: &'a [String],
    /// Silence window in minutes (`0` = never reuse an open ticket).
    pub window_minutes: i64,
}

pub struct ResolvedThread {
    pub thread_id: String,
    pub created: bool,
    pub reopened: bool,
    /// Present only when a new ticket thread was created.
    pub thread_event: Option<ChannelEvent>,
}

async fn reopen_if_closed(
    conn: &mut SqliteConnection,
    thread_id: &str,
    now: &str,
) -> Result<bool, ChannelsError> {
    let updated = sqlx::query(
        "UPDATE support_cases SET closed_at = NULL, close_reason = NULL, updated_at = ? \
         WHERE thread_id = ? AND closed_at IS NOT NULL",
    )
    .bind(now)
    .bind(thread_id)
    .execute(&mut *conn)
    .await?;
    Ok(updated.rows_affected() > 0)
}

async fn close_case(
    conn: &mut SqliteConnection,
    thread_id: &str,
    reason: &str,
    now: &str,
) -> Result<(), ChannelsError> {
    sqlx::query(
        "UPDATE support_cases SET closed_at = ?, close_reason = ?, updated_at = ? \
         WHERE thread_id = ? AND closed_at IS NULL",
    )
    .bind(now)
    .bind(reason)
    .bind(now)
    .bind(thread_id)
    .execute(&mut *conn)
    .await?;
    Ok(())
}

async fn find_by_reference(
    conn: &mut SqliteConnection,
    channel_id: &str,
    references: &[String],
) -> Result<Option<String>, ChannelsError> {
    for reference in references {
        let external_id = normalize_message_id(reference);
        if external_id.is_empty() {
            continue;
        }
        let row: Option<(String, Option<String>)> = sqlx::query_as(
            "SELECT id, thread_id FROM channel_messages \
             WHERE channel_id = ? AND external_id = ? AND thread_id IS NOT NULL",
        )
        .bind(channel_id)
        .bind(&external_id)
        .fetch_optional(&mut *conn)
        .await?;
        if let Some((_, Some(thread_id))) = row {
            return Ok(Some(thread_id));
        }
    }
    Ok(None)
}

async fn open_case(
    conn: &mut SqliteConnection,
    channel_id: &str,
    contact_id: &str,
) -> Result<Option<(String, String)>, ChannelsError> {
    let row: Option<(String, String)> = sqlx::query_as(
        "SELECT thread_id, last_activity_at FROM support_cases \
         WHERE channel_id = ? AND contact_id = ? AND closed_at IS NULL \
         ORDER BY last_activity_at DESC LIMIT 1",
    )
    .bind(channel_id)
    .bind(contact_id)
    .fetch_optional(&mut *conn)
    .await?;
    Ok(row)
}

fn within_window(last_activity_at: &str, window_minutes: i64) -> bool {
    if window_minutes <= 0 {
        return false;
    }
    let last = parse_ts(last_activity_at);
    let elapsed = Utc::now().signed_duration_since(last);
    if elapsed < Duration::zero() {
        return true;
    }
    elapsed <= Duration::minutes(window_minutes)
}

pub async fn resolve_for_inbound(
    conn: &mut SqliteConnection,
    input: &ThreadInput<'_>,
) -> Result<ResolvedThread, ChannelsError> {
    let now = now_iso();

    // 1. Direct reply to an existing message: reuse and reopen if closed.
    if let Some(thread_id) = find_by_reference(conn, input.channel_id, input.references).await? {
        let reopened = reopen_if_closed(conn, &thread_id, &now).await?;
        return Ok(ResolvedThread {
            thread_id,
            created: false,
            reopened,
            thread_event: None,
        });
    }

    // 2. The contact's open ticket in this inbox.
    if let Some((thread_id, last_activity_at)) =
        open_case(conn, input.channel_id, input.contact_id).await?
    {
        if within_window(&last_activity_at, input.window_minutes) {
            return Ok(ResolvedThread {
                thread_id,
                created: false,
                reopened: false,
                thread_event: None,
            });
        }
        close_case(conn, &thread_id, "inactive", &now).await?;
    }

    // 3. New ticket: a thread under the inbox plus the support_cases side row.
    let (thread, thread_event) = threads::create_thread_conn(
        conn,
        NewThread {
            channel_id: input.channel_id,
            root_message_id: None,
            owner_identity_id: input.owner_identity_id,
            name: input.subject,
            is_private: false,
            locked: false,
            auto_archive_duration: TICKET_AUTO_ARCHIVE_MINUTES,
            settings: json!({}),
        },
    )
    .await?;

    let inserted = sqlx::query(
        r#"
        INSERT INTO support_cases
            (thread_id, channel_id, connector_id, contact_id, subject,
             last_activity_at, created_at, updated_at)
        VALUES (?, ?, ?, ?, ?, ?, ?, ?)
        "#,
    )
    .bind(&thread.id)
    .bind(input.channel_id)
    .bind(input.connector_id)
    .bind(input.contact_id)
    .bind(input.subject)
    .bind(&now)
    .bind(&now)
    .bind(&now)
    .execute(&mut *conn)
    .await;

    match inserted {
        Ok(_) => {}
        Err(error) if is_unique_violation(&error) => {
            // Lost a race on ux_support_cases_open_contact; caller retries.
            return Err(error.into());
        }
        Err(error) => return Err(error.into()),
    }

    Ok(ResolvedThread {
        thread_id: thread.id,
        created: true,
        reopened: false,
        thread_event: Some(thread_event),
    })
}

/// Close or reopen a ticket (used by the REST layer and tests).
pub async fn set_closed(
    conn: &mut SqliteConnection,
    thread_id: &str,
    closed: bool,
    reason: Option<&str>,
) -> Result<bool, ChannelsError> {
    let now = now_iso();
    if closed {
        let updated = sqlx::query(
            "UPDATE support_cases SET closed_at = ?, close_reason = ?, updated_at = ? \
             WHERE thread_id = ? AND closed_at IS NULL",
        )
        .bind(&now)
        .bind(reason.unwrap_or("manual"))
        .bind(&now)
        .bind(thread_id)
        .execute(&mut *conn)
        .await?;
        Ok(updated.rows_affected() > 0)
    } else {
        let updated = sqlx::query(
            "UPDATE support_cases SET closed_at = NULL, close_reason = NULL, updated_at = ? \
             WHERE thread_id = ? AND closed_at IS NOT NULL",
        )
        .bind(&now)
        .bind(thread_id)
        .execute(&mut *conn)
        .await?;
        Ok(updated.rows_affected() > 0)
    }
}
