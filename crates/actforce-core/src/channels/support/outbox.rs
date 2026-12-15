//! Outbound delivery queue: claim → send → sent | failed → dead.
//!
//! `locked_at` is the lease: a worker claims a row by setting
//! `state='sending', locked_at=now`; a crashed worker leaves a stale lease that
//! `reclaim_stale` turns back into `pending` after 5 minutes.

use sqlx::FromRow;

use crate::channels::error::ChannelsError;
use crate::channels::store::now_iso;
use crate::channels::support::connectors::crypto::{redact_error, SecretStore};
use crate::channels::support::connectors::store as connector_store;
use crate::channels::support::connectors::{Outbound, Registry};
use crate::database::DbPool;

pub const MAX_ATTEMPTS: i64 = 10;
pub const LOCK_TIMEOUT_MINUTES: i64 = 5;
pub const CLAIM_BATCH: u32 = 4;

const BACKOFF_SECS: &[i64] = &[5, 15, 60, 300, 1_800, 7_200, 21_600];

fn backoff_secs(attempts: i64) -> i64 {
    let index = attempts.saturating_sub(1).max(0) as usize;
    *BACKOFF_SECS
        .get(index)
        .unwrap_or_else(|| BACKOFF_SECS.last().unwrap_or(&21_600))
}

#[derive(Debug, Clone, FromRow)]
pub struct Job {
    pub message_id: String,
    pub connector_id: String,
    pub thread_id: String,
    pub attempts: i64,
}

#[derive(Debug, Default)]
pub struct RunReport {
    pub claimed: usize,
    pub sent: usize,
    pub failed: usize,
    pub dead: usize,
    pub reclaimed: u64,
}

/// Requeue rows whose sender disappeared mid-flight.
pub async fn reclaim_stale(pool: &DbPool) -> Result<u64, ChannelsError> {
    let cutoff = (chrono::Utc::now() - chrono::Duration::minutes(LOCK_TIMEOUT_MINUTES))
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let updated = sqlx::query(
        "UPDATE outbox SET state = 'pending', locked_at = NULL, next_attempt_at = ? \
         WHERE state = 'sending' AND (locked_at IS NULL OR locked_at < ?)",
    )
    .bind(now_iso())
    .bind(&cutoff)
    .execute(pool)
    .await?;
    Ok(updated.rows_affected())
}

/// Claim due rows, marking them `sending` with a fresh lease.
pub async fn claim(pool: &DbPool, limit: u32) -> Result<Vec<Job>, ChannelsError> {
    let now = now_iso();
    let rows: Vec<Job> = sqlx::query_as(
        r#"
        SELECT message_id, connector_id, thread_id, attempts
        FROM outbox
        WHERE state IN ('pending', 'failed')
          AND (next_attempt_at IS NULL OR next_attempt_at <= ?)
          -- One in-flight delivery per ticket: never claim a reply while an
          -- older reply for the same ticket is still waiting.
          AND NOT EXISTS (
              SELECT 1 FROM outbox older
              WHERE older.thread_id = outbox.thread_id
                AND older.created_at < outbox.created_at
                AND older.state IN ('pending', 'failed', 'sending')
          )
        ORDER BY created_at ASC
        LIMIT ?
        "#,
    )
    .bind(&now)
    .bind(limit.clamp(1, 32) as i64)
    .fetch_all(pool)
    .await?;

    let mut claimed = Vec::with_capacity(rows.len());
    for row in rows {
        let updated = sqlx::query(
            "UPDATE outbox SET state = 'sending', locked_at = ?, attempts = attempts + 1 \
             WHERE message_id = ? AND state IN ('pending', 'failed')",
        )
        .bind(&now)
        .bind(&row.message_id)
        .execute(pool)
        .await?;
        if updated.rows_affected() > 0 {
            claimed.push(row);
        }
    }
    Ok(claimed)
}

pub async fn mark_sent(
    pool: &DbPool,
    message_id: &str,
    external_id: Option<&str>,
) -> Result<(), ChannelsError> {
    let now = now_iso();
    sqlx::query(
        "UPDATE outbox SET state = 'sent', locked_at = NULL, sent_at = ?, last_error = NULL \
         WHERE message_id = ?",
    )
    .bind(&now)
    .bind(message_id)
    .execute(pool)
    .await?;
    if let Some(external_id) = external_id {
        // Keep the idempotency index and make the next customer reply find it.
        sqlx::query("UPDATE channel_messages SET external_id = ? WHERE id = ?")
            .bind(external_id)
            .bind(message_id)
            .execute(pool)
            .await?;
    }
    Ok(())
}

pub async fn mark_failed(
    pool: &DbPool,
    job: &Job,
    error: &str,
) -> Result<bool, ChannelsError> {
    let attempts = job.attempts + 1;
    let created: Option<(String,)> =
        sqlx::query_as("SELECT created_at FROM outbox WHERE message_id = ?")
            .bind(&job.message_id)
            .fetch_optional(pool)
            .await?;
    let expired = created
        .and_then(|(created,)| chrono::DateTime::parse_from_rfc3339(&created).ok())
        .map(|created| {
            chrono::Utc::now().signed_duration_since(created.to_utc())
                > chrono::Duration::hours(24)
        })
        .unwrap_or(false);

    let dead = attempts >= MAX_ATTEMPTS || expired;
    let next_attempt = (chrono::Utc::now() + chrono::Duration::seconds(backoff_secs(attempts)))
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    sqlx::query(
        "UPDATE outbox SET state = ?, locked_at = NULL, attempts = ?, last_error = ?, \
         next_attempt_at = ? WHERE message_id = ?",
    )
    .bind(if dead { "dead" } else { "failed" })
    .bind(attempts)
    .bind(redact_error(error))
    .bind(&next_attempt)
    .bind(&job.message_id)
    .execute(pool)
    .await?;
    Ok(dead)
}

#[derive(Debug, FromRow)]
struct DeliveryContext {
    content: String,
    channel_id: String,
    contact_email: Option<String>,
    contact_reply_to: Option<String>,
    subject: Option<String>,
}

async fn load_context(
    pool: &DbPool,
    job: &Job,
) -> Result<Option<DeliveryContext>, ChannelsError> {
    let row: Option<DeliveryContext> = sqlx::query_as(
        r#"
        SELECT m.content, m.channel_id,
               ct.email AS contact_email, ct.reply_to AS contact_reply_to,
               COALESCE(s.subject, t.name) AS subject
        FROM channel_messages m
        JOIN threads t ON t.id = ?
        LEFT JOIN support_cases s ON s.thread_id = t.id
        LEFT JOIN external_contacts ct ON ct.id = s.contact_id
        WHERE m.id = ?
        "#,
    )
    .bind(&job.thread_id)
    .bind(&job.message_id)
    .fetch_optional(pool)
    .await?;
    Ok(row)
}

async fn last_inbound_message_id(
    pool: &DbPool,
    thread_id: &str,
) -> Result<Option<String>, ChannelsError> {
    let row: Option<(String,)> = sqlx::query_as(
        "SELECT external_id FROM channel_messages \
         WHERE thread_id = ? AND sender_kind = 'contact' AND external_id IS NOT NULL \
         ORDER BY sort_key DESC LIMIT 1",
    )
    .bind(thread_id)
    .fetch_optional(pool)
    .await?;
    Ok(row.map(|(id,)| id))
}

/// Run one delivery round. Returns counters for logging/tests.
pub async fn run_once(
    pool: &DbPool,
    registry: &Registry,
    secrets: &SecretStore,
) -> Result<RunReport, ChannelsError> {
    let mut report = RunReport {
        reclaimed: reclaim_stale(pool).await?,
        ..Default::default()
    };
    let jobs = claim(pool, CLAIM_BATCH).await?;
    report.claimed = jobs.len();

    for job in jobs {
        let Some(context) = load_context(pool, &job).await? else {
            let dead = mark_failed(pool, &job, "message or ticket disappeared").await?;
            if dead {
                report.dead += 1;
            } else {
                report.failed += 1;
            }
            continue;
        };
        let Some(to) = context
            .contact_reply_to
            .as_deref()
            .or(context.contact_email.as_deref())
            .map(str::trim)
            .filter(|value| !value.is_empty())
        else {
            let dead = mark_failed(pool, &job, "contact has no email address").await?;
            if dead {
                report.dead += 1;
            } else {
                report.failed += 1;
            }
            continue;
        };

        let auth = match connector_store::auth(pool, &job.connector_id, secrets).await {
            Ok(auth) => auth,
            Err(error) => {
                let dead = mark_failed(pool, &job, &error.to_string()).await?;
                if dead {
                    report.dead += 1;
                } else {
                    report.failed += 1;
                }
                continue;
            }
        };
        let domain = auth
            .config
            .get("from_address")
            .and_then(serde_json::Value::as_str)
            .and_then(|address| address.rsplit_once('@').map(|(_, domain)| domain.to_string()))
            .unwrap_or_else(|| "actforce.local".to_string());
        let message_id = format!("{}@{}", job.message_id, domain);
        let in_reply_to = last_inbound_message_id(pool, &job.thread_id).await?;
        let outbound = Outbound {
            to: to.to_string(),
            subject: context.subject.clone(),
            body: context.content.clone(),
            message_id: Some(message_id.clone()),
            in_reply_to: in_reply_to.clone(),
            references: in_reply_to.into_iter().collect(),
            attachments: Vec::new(),
            auto_reply: false,
            case_id: Some(job.thread_id.clone()),
        };

        match connector_store::send_outbound(
            pool,
            &job.connector_id,
            &outbound,
            registry,
            secrets,
        )
        .await
        {
            Ok(receipt) => {
                let external_id = receipt.external_id.as_deref().unwrap_or(&message_id);
                match mark_sent(pool, &job.message_id, Some(external_id)).await {
                    Ok(_) => {
                        let _ = connector_store::record_send_success(pool, &job.connector_id).await;
                        report.sent += 1;
                    }
                    // external_id collision (same message id twice) must not unsend.
                    Err(error) if matches!(&error, ChannelsError::Database(sqlx::Error::Database(_))) => {
                        let _ = mark_sent(pool, &job.message_id, None).await;
                        report.sent += 1;
                    }
                    Err(error) => {
                        let dead = mark_failed(pool, &job, &error.to_string()).await?;
                        if dead {
                            report.dead += 1;
                        } else {
                            report.failed += 1;
                        }
                    }
                }
            }
            Err(error) => {
                let dead = mark_failed(pool, &job, &error.to_string()).await?;
                let _ = connector_store::record_health(
                    pool,
                    &job.connector_id,
                    false,
                    Some(&error.to_string()),
                    false,
                )
                .await;
                if dead {
                    report.dead += 1;
                } else {
                    report.failed += 1;
                }
            }
        }
    }
    Ok(report)
}

/// Test helper: enqueue a delivery for an existing message.
#[cfg(test)]
pub(crate) async fn enqueue_for_test(
    pool: &DbPool,
    message_id: &str,
    connector_id: &str,
    thread_id: &str,
) -> Result<(), ChannelsError> {
    let now = now_iso();
    sqlx::query(
        "INSERT INTO outbox (message_id, connector_id, thread_id, state, attempts, \
         next_attempt_at, created_at) VALUES (?, ?, ?, 'pending', 0, ?, ?)",
    )
    .bind(message_id)
    .bind(connector_id)
    .bind(thread_id)
    .bind(&now)
    .bind(&now)
    .execute(pool)
    .await?;
    Ok(())
}
