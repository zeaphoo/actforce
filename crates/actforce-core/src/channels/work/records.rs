//! Work-channel execution records: a read-only thread per execution run.
//!
//! [`WorkExecutionObserver`] listens to the shared autonomy controller's
//! execution role lifecycle and stores one `threads` row with
//! `settings.work_execution` per run. No new database table is involved. Run
//! start and finish also update the channel timeline's `current_execution`
//! projection and protect access to the long-lived execution session.

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use axum::http::HeaderMap;
use serde_json::{json, Map, Value};

use crate::autonomy::{
    AutonomyExecutionObserver, ExecutionRunFinished, ExecutionRunStarted,
};
use crate::channels::error::ChannelsError;
use crate::channels::hub::ChannelHub;
use crate::channels::kinds;
use crate::channels::models::{ChannelEvent, ChannelKind};
use crate::channels::store;
use crate::channels::threads::{self, NewThread, ThreadUpdate};
use crate::channels::work::state::WorkCurrentExecution;
use crate::channels::ChannelsState;
use crate::database::DbPool;

/// Key reserved inside `threads.settings` for execution run metadata.
pub const WORK_EXECUTION_SETTINGS_KEY: &str = "work_execution";
pub const WORK_EXECUTION_RUNNING: &str = "running";
const MAX_EXECUTION_NAME_CHARS: usize = 100;
const MAX_EXECUTION_SUMMARY_CHARS: usize = 4000;
const EXECUTION_THREAD_NAME_PREFIX: &str = "执行 · ";

fn truncate_chars(value: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    if value.chars().count() <= max_chars {
        return value.to_string();
    }
    let mut out: String = value.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

fn execution_thread_name(run: &ExecutionRunStarted) -> String {
    let directive = run.directive.split_whitespace().collect::<Vec<_>>().join(" ");
    let raw = if directive.trim().is_empty() {
        let suffix = run.run_id.trim_start_matches("run_");
        let label = if suffix.is_empty() {
            run.run_id.as_str()
        } else {
            suffix
        };
        format!("{EXECUTION_THREAD_NAME_PREFIX}{label}")
    } else {
        format!("{EXECUTION_THREAD_NAME_PREFIX}{}", directive.trim())
    };
    truncate_chars(&raw, MAX_EXECUTION_NAME_CHARS)
}

fn started_execution_settings(run: &ExecutionRunStarted) -> Value {
    json!({
        WORK_EXECUTION_SETTINGS_KEY: {
            "run_id": run.run_id,
            "autonomy_agent_id": run.agent_id,
            "session_id": run.session_id,
            "role": "execution",
            "status": WORK_EXECUTION_RUNNING,
            "started_at": run.started_at,
            "finished_at": Value::Null,
            "directive": run.directive,
            "summary": "",
            "error": Value::Null,
            "entry_start": run.entry_start,
            "entry_end": Value::Null,
        }
    })
}

fn broadcast_event(hub: &ChannelHub, event: &ChannelEvent) {
    if let Ok(text) = serde_json::to_string(event) {
        hub.broadcast(Arc::<str>::from(text));
    }
}

async fn find_execution_thread(
    pool: &DbPool,
    channel_id: &str,
    run_id: &str,
) -> Result<Option<String>, ChannelsError> {
    let row: Option<(String,)> = sqlx::query_as(
        "SELECT id FROM threads \
         WHERE channel_id = ? AND json_extract(settings, '$.work_execution.run_id') = ? \
         ORDER BY created_at ASC, id ASC LIMIT 1",
    )
    .bind(channel_id)
    .bind(run_id)
    .fetch_optional(pool)
    .await?;
    Ok(row.map(|(id,)| id))
}

/// Observer that materializes execution runs as read-only work-channel threads.
pub struct WorkExecutionObserver {
    pool: DbPool,
    hub: Arc<ChannelHub>,
}

impl WorkExecutionObserver {
    pub fn new(pool: DbPool, hub: Arc<ChannelHub>) -> Self {
        Self { pool, hub }
    }

    async fn start_run(&self, run: ExecutionRunStarted) -> Result<(), ChannelsError> {
        let Some(channel_id) = run
            .channel_id
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
        else {
            tracing::warn!(
                agent_id = %run.agent_id,
                run_id = %run.run_id,
                "execution run started without a bound work channel; record skipped"
            );
            return Ok(());
        };
        let Some(channel) = store::get_channel(&self.pool, &channel_id).await? else {
            tracing::warn!(
                agent_id = %run.agent_id,
                channel_id = %channel_id,
                run_id = %run.run_id,
                "execution run channel not found; record skipped"
            );
            return Ok(());
        };
        if channel.kind != ChannelKind::Work {
            tracing::warn!(
                agent_id = %run.agent_id,
                channel_id = %channel_id,
                run_id = %run.run_id,
                channel_kind = channel.kind.as_str(),
                "execution run channel is not a work channel; record skipped"
            );
            return Ok(());
        }
        if find_execution_thread(&self.pool, &channel_id, &run.run_id)
            .await?
            .is_some()
        {
            tracing::debug!(
                channel_id = %channel_id,
                run_id = %run.run_id,
                "duplicate execution run start ignored"
            );
            return Ok(());
        }

        let name = execution_thread_name(&run);
        let settings = started_execution_settings(&run);
        let (thread, event) = threads::create_thread(
            &self.pool,
            NewThread {
                channel_id: &channel_id,
                root_message_id: None,
                owner_identity_id: &channel.owner_identity_id,
                name: Some(&name),
                is_private: false,
                locked: true,
                auto_archive_duration: kinds::DEFAULT_AUTO_ARCHIVE_MINUTES,
                settings,
            },
        )
        .await?;
        broadcast_event(&self.hub, &event);
        tracing::info!(
            channel_id = %channel_id,
            agent_id = %run.agent_id,
            run_id = %run.run_id,
            thread_id = %thread.id,
            session_id = %run.session_id,
            status = WORK_EXECUTION_RUNNING,
            event_type = "thread.create",
            "work execution record thread created"
        );
        Ok(())
    }

    async fn finish_run(&self, run: ExecutionRunFinished) -> Result<(), ChannelsError> {
        let Some(channel_id) = run
            .channel_id
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
        else {
            tracing::warn!(
                agent_id = %run.agent_id,
                run_id = %run.run_id,
                "execution run finished without a bound work channel; record skipped"
            );
            return Ok(());
        };
        let Some(thread_id) = find_execution_thread(&self.pool, &channel_id, &run.run_id).await?
        else {
            tracing::warn!(
                channel_id = %channel_id,
                agent_id = %run.agent_id,
                run_id = %run.run_id,
                "execution run finished but its record thread was not found"
            );
            return Ok(());
        };
        let Some(thread) = threads::get_thread(&self.pool, &thread_id).await? else {
            tracing::warn!(
                channel_id = %channel_id,
                thread_id = %thread_id,
                run_id = %run.run_id,
                "execution record thread disappeared before finish update"
            );
            return Ok(());
        };

        let mut settings = thread.settings.clone();
        if !settings.is_object() {
            settings = json!({});
        }
        let root = settings.as_object_mut().expect("settings object");
        let entry = root
            .entry(WORK_EXECUTION_SETTINGS_KEY)
            .or_insert_with(|| Value::Object(Map::new()));
        if !entry.is_object() {
            *entry = Value::Object(Map::new());
        }
        let meta = entry.as_object_mut().expect("work_execution object");
        let status = run.status.trim().to_ascii_lowercase();
        let summary = truncate_chars(run.summary.trim(), MAX_EXECUTION_SUMMARY_CHARS);
        let error_value = run
            .error
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(|value| Value::String(truncate_chars(value, MAX_EXECUTION_SUMMARY_CHARS)))
            .unwrap_or(Value::Null);
        meta.insert("run_id".into(), json!(run.run_id));
        meta.insert("autonomy_agent_id".into(), json!(run.agent_id));
        meta.insert("session_id".into(), json!(run.session_id));
        meta.insert("role".into(), json!("execution"));
        meta.insert(
            "status".into(),
            json!(if status.is_empty() { "failed" } else { status.as_str() }),
        );
        meta.insert("started_at".into(), json!(run.started_at));
        meta.insert("finished_at".into(), json!(run.finished_at));
        meta.insert("directive".into(), json!(run.directive));
        meta.insert("summary".into(), json!(summary));
        meta.insert("error".into(), error_value);
        meta.insert("entry_start".into(), json!(run.entry_start));
        meta.insert("entry_end".into(), json!(run.entry_end));
        let finished_status = meta
            .get("status")
            .and_then(|value| value.as_str())
            .unwrap_or("unknown")
            .to_string();

        let (updated, event) = threads::update_thread(
            &self.pool,
            &thread_id,
            ThreadUpdate {
                settings: Some(settings),
                locked: Some(true),
                ..Default::default()
            },
        )
        .await?;
        broadcast_event(&self.hub, &event);
        tracing::info!(
            channel_id = %channel_id,
            agent_id = %run.agent_id,
            run_id = %run.run_id,
            thread_id = %updated.id,
            session_id = %run.session_id,
            status = %finished_status,
            event_type = "thread.update",
            "work execution record updated"
        );
        Ok(())
    }
}

#[async_trait]
impl AutonomyExecutionObserver for WorkExecutionObserver {
    async fn on_execution_started(&self, run: ExecutionRunStarted) {
        if let Err(error) = self.start_run(run.clone()).await {
            tracing::warn!(
                agent_id = %run.agent_id,
                run_id = %run.run_id,
                error = %error,
                "failed to record work execution start"
            );
        }
    }

    async fn on_execution_finished(&self, run: ExecutionRunFinished) {
        if let Err(error) = self.finish_run(run.clone()).await {
            tracing::warn!(
                agent_id = %run.agent_id,
                run_id = %run.run_id,
                error = %error,
                "failed to record work execution finish"
            );
        }
    }
}

/// Install the execution run observer on a controller.
pub fn configure_work_records(
    controller: &Arc<crate::autonomy::AutonomyController>,
    pool: &DbPool,
    hub: Arc<ChannelHub>,
) {
    controller.set_execution_observer(Arc::new(WorkExecutionObserver::new(
        pool.clone(),
        hub,
    )));
}

/// Convenience installer used by application startup and tests.
pub fn install_work_records(state: &ChannelsState) -> bool {
    let Some(controller) = state.autonomy.as_ref() else {
        return false;
    };
    configure_work_records(controller, &state.pool, Arc::clone(&state.hub));
    true
}

/// Currently running execution record for `channel_id`, if any.
pub async fn current_execution(
    pool: &DbPool,
    channel_id: &str,
) -> Result<Option<WorkCurrentExecution>, ChannelsError> {
    let row: Option<(String, String)> = sqlx::query_as(
        "SELECT id, settings FROM threads \
         WHERE channel_id = ? AND json_extract(settings, '$.work_execution.status') = ? \
         ORDER BY updated_at DESC, id DESC LIMIT 1",
    )
    .bind(channel_id)
    .bind(WORK_EXECUTION_RUNNING)
    .fetch_optional(pool)
    .await?;
    let Some((thread_id, settings_text)) = row else {
        return Ok(None);
    };
    let settings: Value = serde_json::from_str(&settings_text).unwrap_or_else(|_| json!({}));
    let Some(meta) = settings
        .get(WORK_EXECUTION_SETTINGS_KEY)
        .and_then(Value::as_object)
    else {
        return Ok(None);
    };
    let Some(run_id) = meta
        .get("run_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
    else {
        return Ok(None);
    };
    Ok(Some(WorkCurrentExecution {
        run_id,
        thread_id,
        status: meta
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or(WORK_EXECUTION_RUNNING)
            .to_string(),
        started_at: meta
            .get("started_at")
            .and_then(Value::as_str)
            .map(str::to_string),
        session_id: meta
            .get("session_id")
            .and_then(Value::as_str)
            .map(str::to_string),
    }))
}

/// Channel id owning the work execution record that references `session_id`.
/// Returns `None` for ordinary (non-execution) sessions.
pub async fn work_execution_session_channel(pool: &DbPool, session_id: &str) -> Option<String> {
    let session_id = session_id.trim();
    if session_id.is_empty() {
        return None;
    }
    let row: Result<Option<(String,)>, _> = sqlx::query_as(
        "SELECT channel_id FROM threads \
         WHERE json_extract(settings, '$.work_execution.session_id') = ? \
         ORDER BY created_at DESC, id DESC LIMIT 1",
    )
    .bind(session_id)
    .fetch_optional(pool)
    .await;
    match row {
        Ok(row) => row.map(|(channel_id,)| channel_id),
        Err(error) => {
            tracing::warn!(
                session_id,
                error = %error,
                "failed to resolve work execution session channel"
            );
            None
        }
    }
}

/// Map every work execution session id referenced by `threads.settings` to
/// whether the caller identified by `headers` may access it. Returned in one
/// query so session list/search do not issue per-session visibility lookups.
///
/// Sessions without `work_execution.session_id` metadata are not present in
/// the map (callers treat missing entries as visible ordinary sessions).
pub async fn work_execution_session_visibility(
    pool: &DbPool,
    headers: &HeaderMap,
) -> Result<HashMap<String, bool>, ChannelsError> {
    let rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT json_extract(settings, '$.work_execution.session_id'), channel_id \
         FROM threads \
         WHERE json_extract(settings, '$.work_execution.session_id') IS NOT NULL \
         ORDER BY updated_at DESC, id DESC",
    )
    .fetch_all(pool)
    .await?;
    let mut mapping: HashMap<String, String> = HashMap::new();
    for (session_id, channel_id) in rows {
        let session_id = session_id.trim();
        if session_id.is_empty() {
            continue;
        }
        mapping
            .entry(session_id.to_string())
            .or_insert(channel_id);
    }
    if mapping.is_empty() {
        return Ok(HashMap::new());
    }

    let Some(identity_id) = headers
        .get("X-Identity-Id")
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|value| !value.is_empty())
    else {
        return Ok(mapping
            .into_keys()
            .map(|session_id| (session_id, false))
            .collect());
    };

    let is_admin = crate::channels::work::participants::is_workspace_admin(pool, identity_id)
        .await
        .unwrap_or(false);
    let mut channels: HashMap<String, Option<crate::channels::models::Channel>> = HashMap::new();
    let mut visibility = HashMap::with_capacity(mapping.len());
    for (session_id, channel_id) in mapping {
        let channel = if let Some(cached) = channels.get(&channel_id) {
            cached.clone()
        } else {
            let loaded = store::get_channel(pool, &channel_id).await?;
            channels.insert(channel_id.clone(), loaded.clone());
            loaded
        };
        let allowed = match channel {
            Some(channel) if channel.kind == ChannelKind::Work => {
                crate::channels::work::participants::can_view_channel(
                    pool,
                    &channel,
                    identity_id,
                    is_admin,
                )
                .await?
            }
            Some(_) => true,
            None => false,
        };
        visibility.insert(session_id, allowed);
    }
    Ok(visibility)
}

/// Whether the caller may access a session. Ordinary sessions are allowed for
/// backwards compatibility; work execution sessions require the caller's
/// `X-Identity-Id` to be a current participant (or workspace admin) of the
/// owning work channel.
pub async fn authorize_work_execution_session(
    pool: &DbPool,
    headers: &HeaderMap,
    session_id: &str,
) -> bool {
    let Some(channel_id) = work_execution_session_channel(pool, session_id).await else {
        return true;
    };
    let Some(identity_id) = headers
        .get("X-Identity-Id")
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|value| !value.is_empty())
    else {
        return false;
    };
    let channel = match store::get_channel(pool, &channel_id).await {
        Ok(Some(channel)) => channel,
        Ok(None) => return false,
        Err(error) => {
            tracing::warn!(
                channel_id = %channel_id,
                error = %error,
                "failed to load work channel for execution session authorization"
            );
            return false;
        }
    };
    if channel.kind != ChannelKind::Work {
        return true;
    }
    let identity = match crate::channels::routes::resolve_identity_id(pool, identity_id).await {
        Ok(identity) => identity,
        Err(error) => {
            tracing::warn!(
                channel_id = %channel_id,
                error = %error,
                "failed to resolve identity for execution session authorization"
            );
            return false;
        }
    };
    match crate::channels::work::participants::can_view_channel(
        pool,
        &channel,
        &identity.id,
        identity.is_admin,
    )
    .await
    {
        Ok(allowed) => allowed,
        Err(error) => {
            tracing::warn!(
                channel_id = %channel_id,
                error = %error,
                "failed to check participant for execution session authorization"
            );
            false
        }
    }
}
