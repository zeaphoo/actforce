//! Inbound external messages: normalize → one transaction → events.
//!
//! Everything that arrives from an external channel (email today, IM/WIdget
//! later) goes through [`ingest`]. It is provider-agnostic: callers normalize
//! their payload into [`Inbound`] and the pipeline takes care of contacts,
//! thread resolution (same contact + silence window), idempotency
//! (`channel_messages.external_id`) and event append.

use serde_json::Value;
use sqlx::SqliteConnection;

use crate::channels::error::ChannelsError;
use crate::channels::kinds::{SupportSettings, DEFAULT_THREAD_SILENCE_MINUTES};
use crate::channels::models::{ChannelEvent, ChannelMessage, SenderKind};
use crate::channels::store::{self, NewMessage};
use crate::channels::support::{store as support_store, threading};
use crate::database::DbPool;

#[derive(Debug, Clone)]
pub struct InboundContact {
    /// Stable provider-scoped identity, e.g. `email:foo@bar.com`.
    pub external_key: String,
    pub display_name: String,
    pub email: Option<String>,
    pub reply_to: Option<String>,
}

#[derive(Debug, Clone)]
pub struct PendingAttachment {
    pub filename: String,
    pub content_type: Option<String>,
    pub content_id: Option<String>,
    pub data: Vec<u8>,
}

#[derive(Debug, Clone)]
pub struct Inbound {
    pub connector_id: String,
    /// Provider message id (`Message-ID` for email). Dedupe key per channel.
    pub external_message_id: String,
    pub contact: InboundContact,
    pub content: String,
    /// Stored after ingest (attachments need the local message id).
    pub attachments: Vec<PendingAttachment>,
    pub subject: Option<String>,
    /// `In-Reply-To` + `References`, in priority order.
    pub references: Vec<String>,
    pub raw_meta: Value,
}

#[derive(Debug)]
pub struct IngestOutcome {
    pub thread_id: String,
    pub message: ChannelMessage,
    pub events: Vec<ChannelEvent>,
    /// True when the message already existed (idempotent re-delivery).
    pub duplicate: bool,
    /// True when a new ticket was created by this ingest.
    pub created_case: bool,
    /// True when an existing closed ticket was reopened by this ingest.
    pub reopened: bool,
}

/// Normalize an RFC 5322 message id: trim whitespace and angle brackets.
pub fn normalize_message_id(raw: &str) -> String {
    raw.trim().trim_start_matches('<').trim_end_matches('>').trim().to_string()
}

/// Build the `external_key` for an email address, or `None` when the address
/// is not a valid `local@domain`.
pub fn email_external_key(address: &str) -> Option<String> {
    let trimmed = address.trim();
    let (local, domain) = trimmed.rsplit_once('@')?;
    if local.is_empty() || domain.is_empty() {
        return None;
    }
    if local.chars().any(char::is_whitespace) || domain.chars().any(char::is_whitespace) {
        return None;
    }
    if domain.starts_with('.') || domain.ends_with('.') || !domain.contains('.') {
        return None;
    }
    Some(format!("email:{}", trimmed.to_lowercase()))
}

/// Email headers/behaviour that make a message not a real customer message.
#[derive(Debug, Default)]
pub struct MailMeta<'a> {
    pub auto_submitted: Option<&'a str>,
    pub precedence: Option<&'a str>,
    pub list_id: Option<&'a str>,
    pub auto_response_suppress: bool,
    /// `Content-Type: multipart/report` (bounces / delivery status).
    pub is_report: bool,
    pub from: Option<&'a str>,
    pub has_content: bool,
    pub self_addresses: &'a [String],
}

/// Return why a mail should be ignored (never create a ticket, never reply).
pub fn ignore_reason(meta: &MailMeta<'_>) -> Option<&'static str> {
    if let Some(value) = meta.auto_submitted {
        let value = value.trim().to_ascii_lowercase();
        if value.starts_with("auto-replied") || value.starts_with("auto-generated") {
            return Some("auto_submitted");
        }
    }
    if let Some(value) = meta.precedence {
        let value = value.trim().to_ascii_lowercase();
        if matches!(value.as_str(), "bulk" | "junk" | "list") {
            return Some("bulk_precedence");
        }
    }
    if meta.list_id.is_some() {
        return Some("list_id");
    }
    if meta.auto_response_suppress {
        return Some("auto_response_suppress");
    }
    if meta.is_report {
        return Some("bounce_report");
    }
    let from = match meta.from {
        Some(from) if !from.trim().is_empty() => from.trim(),
        _ => return Some("invalid_address"),
    };
    let lower = from.to_ascii_lowercase();
    if lower.starts_with("mailer-daemon@") || lower.starts_with("postmaster@") {
        return Some("bounce_report");
    }
    if email_external_key(from).is_none() {
        return Some("invalid_address");
    }
    if meta
        .self_addresses
        .iter()
        .any(|own| own.trim().eq_ignore_ascii_case(from))
    {
        return Some("self_sent");
    }
    if !meta.has_content {
        return Some("empty");
    }
    None
}

fn is_retryable(error: &ChannelsError) -> bool {
    match error {
        ChannelsError::Database(sqlx::Error::Database(db_error)) => {
            if db_error.is_unique_violation() {
                return true;
            }
            let message = db_error.message().to_ascii_lowercase();
            message.contains("database is locked") || message.contains("database table is locked")
        }
        ChannelsError::Database(sqlx::Error::PoolTimedOut) => true,
        _ => false,
    }
}

async fn existing_message(
    conn: &mut SqliteConnection,
    channel_id: &str,
    external_id: &str,
) -> Result<Option<(String, Option<String>)>, ChannelsError> {
    let row: Option<(String, Option<String>)> = sqlx::query_as(
        "SELECT id, thread_id FROM channel_messages WHERE channel_id = ? AND external_id = ? LIMIT 1",
    )
    .bind(channel_id)
    .bind(external_id)
    .fetch_optional(&mut *conn)
    .await?;
    Ok(row)
}

/// Ingest one inbound message. Retries the whole transaction a few times when
/// a concurrent writer hits the open-ticket unique index or SQLite's lock.
pub async fn ingest(pool: &DbPool, inbound: &Inbound) -> Result<IngestOutcome, ChannelsError> {
    let external_id = normalize_message_id(&inbound.external_message_id);
    if external_id.is_empty() {
        return Err(ChannelsError::bad_request(
            "invalid_external_message_id",
            "external_message_id is required",
        ));
    }
    if inbound.contact.external_key.trim().is_empty() {
        return Err(ChannelsError::bad_request(
            "invalid_contact",
            "contact.external_key is required",
        ));
    }

    let mut attempts = 0;
    loop {
        attempts += 1;
        match ingest_once(pool, inbound, &external_id).await {
            Ok(outcome) => return Ok(outcome),
            Err(error) if attempts < 3 && is_retryable(&error) => {
                tokio::task::yield_now().await;
            }
            Err(error) => return Err(error),
        }
    }
}

async fn ingest_once(
    pool: &DbPool,
    inbound: &Inbound,
    external_id: &str,
) -> Result<IngestOutcome, ChannelsError> {
    let mut tx = pool.begin().await?;

    let connector: Option<(i64, String)> =
        sqlx::query_as("SELECT enabled, direction FROM connectors WHERE id = ?")
            .bind(&inbound.connector_id)
            .fetch_optional(&mut *tx)
            .await?;
    let Some((enabled, direction)) = connector else {
        return Err(ChannelsError::NotFound("connector"));
    };
    if enabled == 0 {
        return Err(ChannelsError::bad_request(
            "connector_disabled",
            "connector is disabled",
        ));
    }
    if !matches!(direction.as_str(), "inbound" | "both") {
        return Err(ChannelsError::bad_request(
            "invalid_direction",
            "outbound connectors cannot receive inbound messages",
        ));
    }

    // A connector can be bound to several channels; until per-binding routing
    // rules exist, inbound goes to the earliest binding.
    let binding: Option<(String,)> = sqlx::query_as(
        "SELECT channel_id FROM channel_connectors \
         WHERE connector_id = ? ORDER BY created_at ASC, channel_id ASC LIMIT 1",
    )
    .bind(&inbound.connector_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((channel_id,)) = binding else {
        return Err(ChannelsError::NotFound("connector binding"));
    };

    // 1. Idempotency: the same external message id in this channel.
    if let Some((message_id, thread_id)) = existing_message(&mut tx, &channel_id, external_id).await? {
        tx.rollback().await?;
        let message = store::get_message(pool, &channel_id, &message_id)
            .await?
            .ok_or_else(|| ChannelsError::internal("existing message disappeared"))?;
        return Ok(IngestOutcome {
            thread_id: thread_id.unwrap_or_default(),
            message,
            events: Vec::new(),
            duplicate: true,
            created_case: false,
            reopened: false,
        });
    }

    // 2. Inbox settings + owner (threads.owner_identity_id is NOT NULL).
    let channel_row: Option<(String, String)> = sqlx::query_as(
        "SELECT owner_identity_id, settings FROM channels WHERE id = ? AND kind = 'support'",
    )
    .bind(&channel_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((owner_identity_id, settings_json)) = channel_row else {
        return Err(ChannelsError::NotFound("inbox"));
    };
    let settings: SupportSettings = serde_json::from_str(&settings_json).unwrap_or_default();
    let window_minutes = settings
        .thread_silence_minutes
        .unwrap_or(DEFAULT_THREAD_SILENCE_MINUTES);
    let owner_identity_id = if owner_identity_id.trim().is_empty() {
        "system".to_string()
    } else {
        owner_identity_id
    };

    // 3. Contact.
    let contact_id = support_store::upsert_contact_conn(
        &mut tx,
        &channel_id,
        &inbound.contact.external_key,
        &inbound.contact.display_name,
        inbound.contact.email.as_deref(),
        inbound.contact.reply_to.as_deref(),
    )
    .await?;

    // 4. Thread resolution (reply hit → open ticket → new ticket).
    let resolved = threading::resolve_for_inbound(
        &mut tx,
        &threading::ThreadInput {
            channel_id: &channel_id,
            contact_id: &contact_id,
            connector_id: Some(&inbound.connector_id),
            owner_identity_id: &owner_identity_id,
            subject: inbound.subject.as_deref(),
            references: &inbound.references,
            window_minutes,
        },
    )
    .await?;

    // 5. Message + thread/support_cases bookkeeping.
    let sender_name = if inbound.contact.display_name.trim().is_empty() {
        inbound
            .contact
            .email
            .clone()
            .unwrap_or_else(|| inbound.contact.external_key.clone())
    } else {
        inbound.contact.display_name.clone()
    };
    let (message, message_event) = store::create_message_conn(
        &mut tx,
        &NewMessage {
            channel_id: &channel_id,
            thread_id: Some(&resolved.thread_id),
            sender_id: &contact_id,
            sender_kind: SenderKind::Contact,
            sender_name: &sender_name,
            content: &inbound.content,
            embeds: &[],
            attachments: &[],
            mentions: &[],
            reference_id: None,
            client_msg_id: None,
            external_id: Some(external_id),
        },
    )
    .await?;

    let now = store::now_iso();
    sqlx::query(
        "UPDATE support_cases SET last_activity_at = ?, updated_at = ?, \
         connector_id = COALESCE(connector_id, ?) WHERE thread_id = ?",
    )
    .bind(&now)
    .bind(&now)
    .bind(&inbound.connector_id)
    .bind(&resolved.thread_id)
    .execute(&mut *tx)
    .await?;

    sqlx::query("UPDATE connectors SET last_inbound_at = ?, updated_at = ? WHERE id = ?")
        .bind(&now)
        .bind(&now)
        .bind(&inbound.connector_id)
        .execute(&mut *tx)
        .await?;

    let mut events = Vec::new();
    if let Some(event) = resolved.thread_event {
        events.push(event);
    }
    let duplicate = message_event.is_none();
    if let Some(event) = message_event {
        events.push(event);
    }

    tx.commit().await?;

    Ok(IngestOutcome {
        thread_id: resolved.thread_id,
        message,
        events,
        duplicate,
        created_case: resolved.created,
        reopened: resolved.reopened,
    })
}
