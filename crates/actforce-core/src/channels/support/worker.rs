//! Background workers: connector polling (inbound) and outbox consumption.
//!
//! Both run inside the ActForce process against the same SQLite pool. There is
//! no distributed lock: SQLite is single-writer and the unique indexes make a
//! second worker harmless.

use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;
use tracing::{debug, info, warn};

use crate::channels::hub::ChannelHub;
use crate::channels::models::Attachment;
use crate::channels::support::connectors::crypto::SecretStore;
use crate::channels::support::connectors::store as connector_store;
use crate::channels::support::connectors::{Cursor, Registry};
use crate::channels::support::files;
use crate::channels::support::inbound::{ingest, IngestOutcome};
use crate::channels::support::outbox;
use crate::channels::support::store as support_store;
use crate::database::DbPool;

const POLL_TICK: Duration = Duration::from_secs(30);
const OUTBOX_TICK: Duration = Duration::from_secs(3);
const MAX_TOTAL_ATTACHMENT_BYTES: usize = 25 * 1024 * 1024;
const MAX_SINGLE_ATTACHMENT_BYTES: usize = 10 * 1024 * 1024;

/// Start the workers. Called once from `app.rs`.
pub fn spawn(
    pool: DbPool,
    registry: Arc<Registry>,
    secrets: Arc<SecretStore>,
    hub: Arc<ChannelHub>,
) {
    let poll_pool = pool.clone();
    let poll_registry = registry.clone();
    let poll_secrets = secrets.clone();
    let poll_hub = hub.clone();
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(POLL_TICK);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tick.tick().await;
            if let Err(error) = poll_once(&poll_pool, &poll_registry, &poll_secrets, &poll_hub).await
            {
                warn!(error = %error, "support connector poll failed");
            }
        }
    });

    tokio::spawn(async move {
        let mut tick = tokio::time::interval(OUTBOX_TICK);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tick.tick().await;
            match outbox::run_once(&pool, &registry, &secrets).await {
                Ok(report) if report.claimed > 0 => {
                    info!(
                        claimed = report.claimed,
                        sent = report.sent,
                        failed = report.failed,
                        dead = report.dead,
                        "support outbox round"
                    );
                }
                Ok(_) => {}
                Err(error) => warn!(error = %error, "support outbox round failed"),
            }
        }
    });
}

/// Poll every enabled connector once. Returns the number of ingested messages.
pub async fn poll_once(
    pool: &DbPool,
    registry: &Registry,
    secrets: &SecretStore,
    hub: &ChannelHub,
) -> Result<usize, String> {
    // Poll only connectors that are bound to at least one channel: an unbound
    // credential has nowhere to deliver inbound messages.
    let connectors: Vec<(String,)> = sqlx::query_as(
        "SELECT c.id FROM connectors c \
         WHERE c.enabled = 1 AND c.status <> 'disabled' \
           AND c.direction IN ('inbound', 'both') \
           AND EXISTS (SELECT 1 FROM channel_connectors cc WHERE cc.connector_id = c.id)",
    )
    .fetch_all(pool)
    .await
    .map_err(|error| error.to_string())?;

    let mut ingested = 0;
    for (connector_id,) in connectors {
        match poll_connector(pool, &connector_id, registry, secrets, hub).await {
            Ok(count) => ingested += count,
            Err(error) => {
                warn!(connector_id = %connector_id, error = %error, "connector poll error");
                let _ = connector_store::record_health(
                    pool,
                    &connector_id,
                    false,
                    Some(&error),
                    true,
                )
                .await;
            }
        }
    }
    Ok(ingested)
}

async fn poll_connector(
    pool: &DbPool,
    connector_id: &str,
    registry: &Registry,
    secrets: &SecretStore,
    hub: &ChannelHub,
) -> Result<usize, String> {
    let record = connector_store::get_record(pool, connector_id)
        .await
        .map_err(|error| error.to_string())?
        .ok_or_else(|| "connector disappeared".to_string())?;
    let implementation = registry
        .get(&record.provider)
        .ok_or_else(|| format!("unsupported provider: {}", record.provider))?;
    let auth = connector_store::auth(pool, connector_id, secrets)
        .await
        .map_err(|error| error.to_string())?;
    poll_with(pool, connector_id, implementation.as_ref(), &auth, secrets, hub).await
}

async fn poll_with(
    pool: &DbPool,
    connector_id: &str,
    implementation: &dyn crate::channels::support::connectors::Connector,
    auth: &crate::channels::support::connectors::ConnectorAuth,
    secrets: &SecretStore,
    hub: &ChannelHub,
) -> Result<usize, String> {
    let mut cursor = connector_store::load_cursor(pool, connector_id)
        .await
        .map_err(|error| error.to_string())?;
    let messages = implementation
        .poll(auth, &mut Cursor(cursor.0.clone()))
        .await
        .map_err(|error| error.safe_message())?;

    let mut ingested = 0;
    for inbound in messages {
        match ingest(pool, &inbound).await {
            Ok(outcome) => {
                if !outcome.duplicate {
                    ingested += 1;
                    if let Err(error) = save_attachments(pool, secrets, &outcome, &inbound).await {
                        warn!(error = %error, "support attachment save failed");
                    }
                }
                broadcast(hub, &outcome);
            }
            Err(error) => warn!(
                connector_id = %connector_id,
                error = %error,
                "support inbound ingest failed"
            ),
        }
    }

    // The cursor moves only after a successful round; a crash re-fetches and
    // `external_id` idempotency absorbs the duplicates.
    if let Ok(Some(record)) = connector_store::get_record(pool, connector_id).await {
        let mut value: Value = record.config_value();
        if let Some(object) = value.as_object_mut() {
            object.insert("cursor".to_string(), cursor.0.clone());
        }
        let _ = sqlx::query("UPDATE connectors SET config = ?, updated_at = ? WHERE id = ?")
            .bind(serde_json::to_string(&value).unwrap_or_else(|_| "{}".into()))
            .bind(crate::channels::store::now_iso())
            .bind(connector_id)
            .execute(pool)
            .await;
    }
    let _ = connector_store::record_health(pool, connector_id, true, None, ingested > 0).await;
    debug!(connector_id = %connector_id, ingested, "connector poll ok");
    Ok(ingested)
}

fn broadcast(hub: &ChannelHub, outcome: &IngestOutcome) {
    for event in &outcome.events {
        if let Ok(text) = serde_json::to_string(event) {
            hub.broadcast(Arc::<str>::from(text));
        }
    }
}

/// Persist attachments after the message exists (they need its id for the URL).
async fn save_attachments(
    pool: &DbPool,
    secrets: &SecretStore,
    outcome: &IngestOutcome,
    inbound: &crate::channels::support::inbound::Inbound,
) -> Result<(), String> {
    if inbound.attachments.is_empty() {
        return Ok(());
    }
    let mut stored: Vec<Attachment> = Vec::new();
    let mut total = 0usize;
    for pending in &inbound.attachments {
        if pending.data.len() > MAX_SINGLE_ATTACHMENT_BYTES
            || total + pending.data.len() > MAX_TOTAL_ATTACHMENT_BYTES
        {
            note_oversized(pool, secrets, outcome, &pending.filename).await;
            continue;
        }
        total += pending.data.len();
        let (filename, _path) = files::store(
            &crate::config::CONFIG.data_root,
            &outcome.message.channel_id,
            &inbound.connector_id,
            &outcome.message.id,
            &pending.filename,
            &pending.data,
        )
        .map_err(|error| error.to_string())?;
        stored.push(Attachment {
            id: None,
            filename: filename.clone(),
            size: pending.data.len() as u64,
            url: format!(
                "/api/support/files/{}",
                files::signed_token(secrets, &outcome.message.id, &filename)
            ),
            content_type: pending.content_type.clone(),
        });
    }
    if stored.is_empty() {
        return Ok(());
    }
    let json = serde_json::to_string(&stored).map_err(|error| error.to_string())?;
    sqlx::query("UPDATE channel_messages SET attachments = ? WHERE id = ?")
        .bind(json)
        .bind(&outcome.message.id)
        .execute(pool)
        .await
        .map_err(|error| error.to_string())?;
    Ok(())
}

async fn note_oversized(
    pool: &DbPool,
    _secrets: &SecretStore,
    outcome: &IngestOutcome,
    filename: &str,
) {
    let Ok(Some(case)) = support_store::fetch_case(pool, &outcome.thread_id).await else {
        return;
    };
    let note = format!("附件「{filename}」超过大小限制，已跳过（单附件上限 10MB，单封合计 25MB）");
    let _ = support_store::create_case_note(pool, &case, "system", "系统", &note).await;
}
