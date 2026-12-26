//! Work-channel restart recovery and archive/delete cleanup.
//!
//! Retention policy:
//! * Archiving a work channel keeps the channel, its main-timeline messages and
//!   its read-only execution record threads for history, but stops and removes
//!   the bound AutonomyAgent (state, controller journal and the three role
//!   session files). Archived channels never auto-wake.
//! * Deleting a work channel stops/removes the bound AutonomyAgent with the
//!   same policy and deletes the channel, messages and record threads.
//!
//! Startup recovery loads each non-archived work channel's bound agent from the
//! persisted state/journal, restores its configured thinking interval without
//! moving a persisted future `next_think_at`, repairs interrupted runs and
//! execution record threads, and re-delivers only still-unanswered user
//! messages (clearing stale dedupe state first). Missing or duplicate bindings
//! are logged and never silently rebuilt.

use std::time::Duration;

use serde_json::{json, Map, Value};

use crate::autonomy::AutonomyController;
use crate::channels::error::ChannelsError;
use crate::channels::kinds;
use crate::channels::models::{Channel, ChannelKind};
use crate::channels::store;
use crate::channels::threads::{self, ThreadUpdate};
use crate::channels::work::adapter::replay_unanswered_work_messages_for_recovery;
use crate::channels::work::records::{
    WORK_EXECUTION_RUNNING, WORK_EXECUTION_SETTINGS_KEY,
};
use crate::channels::work::{resolve_bound_agent, WorkBindingError};
use crate::channels::ChannelsState;

pub const RESTART_INTERRUPTED_ERROR: &str = "execution interrupted by process restart";

fn broadcast_event(hub: &crate::channels::hub::ChannelHub, event: &crate::channels::models::ChannelEvent) {
    if let Ok(text) = serde_json::to_string(event) {
        hub.broadcast(std::sync::Arc::<str>::from(text));
    }
}

/// Stop and remove the AutonomyAgent bound to a work channel.
///
/// Missing bindings are treated as already cleaned. Duplicate bindings and
/// stop/remove failures are reported as errors so callers do not leave a
/// half-archived channel or an active bound agent behind. If the agent state
/// disappeared concurrently the cleanup is considered complete.
pub(crate) async fn stop_and_unbind_work_agent(
    state: &ChannelsState,
    channel_id: &str,
) -> Result<Option<String>, ChannelsError> {
    let Some(controller) = state.autonomy.as_ref().cloned() else {
        return Ok(None);
    };
    let bound = match resolve_bound_agent(&controller, channel_id) {
        Ok(bound) => bound,
        Err(WorkBindingError::Missing { .. }) => return Ok(None),
        Err(WorkBindingError::Multiple { .. }) => {
            return Err(ChannelsError::conflict(
                "work_binding_conflict",
                format!("work channel {channel_id} has multiple bound autonomy agents"),
            ));
        }
        Err(WorkBindingError::Store(error)) => {
            return Err(ChannelsError::unavailable(
                "autonomy_store_error",
                format!("failed to read autonomy bindings for {channel_id}: {error}"),
            ));
        }
    };
    let agent_id = bound.agent_id;
    if let Err(error) = controller.stop_agent(&agent_id, true).await {
        let still_exists = controller.store().exists(&agent_id).unwrap_or(true);
        if still_exists {
            tracing::warn!(
                channel_id = %channel_id,
                agent_id = %agent_id,
                error = %error,
                status = "stop_failed",
                "failed to stop bound autonomy agent for work channel cleanup"
            );
            return Err(ChannelsError::conflict(
                "work_agent_stop_failed",
                format!("failed to stop bound work agent {agent_id}: {error}"),
            ));
        }
        tracing::info!(
            channel_id = %channel_id,
            agent_id = %agent_id,
            status = "already_gone",
            "bound work agent disappeared during stop cleanup"
        );
    }
    match controller.remove_agent(&agent_id) {
        Ok(_) => {
            tracing::info!(
                channel_id = %channel_id,
                agent_id = %agent_id,
                status = "removed",
                "bound work agent stopped and removed"
            );
            Ok(Some(agent_id))
        }
        Err(error) => {
            let still_exists = controller.store().exists(&agent_id).unwrap_or(true);
            if still_exists {
                tracing::warn!(
                    channel_id = %channel_id,
                    agent_id = %agent_id,
                    error = %error,
                    status = "remove_failed",
                    "failed to remove bound autonomy agent for work channel cleanup"
                );
                return Err(ChannelsError::internal(format!(
                    "failed to remove bound work agent {agent_id}: {error}"
                )));
            }
            Ok(Some(agent_id))
        }
    }
}

/// Recover all persisted work channels after application startup.
///
/// * Archived channels: stop and remove any leftover bound agents; never
///   recreate a missing binding.
/// * Non-archived channels: restore the thinking interval cadence, recover the
///   bound agent, settle stale `running` execution record threads to
///   `interrupted`, and redeliver unanswered user messages.
///
/// Failures are logged per channel and never abort the remaining channels.
pub async fn recover_work_channels(state: &ChannelsState) {
    let Some(controller) = state.autonomy.as_ref().cloned() else {
        tracing::warn!(
            status = "skipped",
            "work channel recovery skipped: autonomy controller is not configured"
        );
        return;
    };
    let channels = match store::list_channels(&state.pool, true).await {
        Ok(channels) => channels,
        Err(error) => {
            tracing::warn!(
                error = %error,
                status = "failed",
                "failed to list work channels for recovery"
            );
            return;
        }
    };
    let work_channels: Vec<Channel> = channels
        .into_iter()
        .filter(|channel| channel.kind == ChannelKind::Work)
        .collect();
    tracing::info!(
        count = work_channels.len(),
        "work channel recovery started"
    );
    for channel in work_channels {
        if channel.archived {
            cleanup_archived_channel(&controller, &channel.id).await;
            correct_running_execution_records(state, &controller, &channel.id).await;
            continue;
        }
        recover_channel(state, &controller, &channel).await;
    }
    tracing::info!("work channel recovery completed");
}

async fn cleanup_archived_channel(
    controller: &std::sync::Arc<AutonomyController>,
    channel_id: &str,
) {
    let states = match controller.store().list() {
        Ok(states) => states,
        Err(error) => {
            tracing::warn!(
                channel_id = %channel_id,
                error = %error,
                status = "failed",
                "failed to list autonomy states for archived work channel cleanup"
            );
            return;
        }
    };
    let bound: Vec<_> = states
        .into_iter()
        .filter(|state| state.channel_id.as_deref() == Some(channel_id))
        .collect();
    if bound.is_empty() {
        return;
    }
    if bound.len() > 1 {
        tracing::warn!(
            channel_id = %channel_id,
            count = bound.len(),
            status = "duplicate_binding",
            "archived work channel has multiple leftover bound agents; cleaning all"
        );
    }
    for state in bound {
        let agent_id = state.agent_id;
        if let Err(error) = controller.stop_agent(&agent_id, true).await {
            tracing::warn!(
                channel_id = %channel_id,
                agent_id = %agent_id,
                error = %error,
                status = "stop_failed",
                "failed to stop leftover agent for archived work channel; removing binding anyway"
            );
        }
        match controller.remove_agent(&agent_id) {
            Ok(_) => tracing::info!(
                channel_id = %channel_id,
                agent_id = %agent_id,
                status = "removed",
                "archived work channel leftover agent stopped and removed"
            ),
            Err(error) => tracing::warn!(
                channel_id = %channel_id,
                agent_id = %agent_id,
                error = %error,
                status = "remove_failed",
                "failed to remove leftover agent for archived work channel"
            ),
        }
    }
}

async fn recover_channel(
    state: &ChannelsState,
    controller: &std::sync::Arc<AutonomyController>,
    channel: &Channel,
) {
    let bound = match resolve_bound_agent(controller, &channel.id) {
        Ok(bound) => bound,
        Err(WorkBindingError::Missing { .. }) => {
            tracing::warn!(
                channel_id = %channel.id,
                status = "binding_missing",
                "work channel has no bound autonomy agent; skipping recovery"
            );
            return;
        }
        Err(WorkBindingError::Multiple { agent_ids, .. }) => {
            tracing::warn!(
                channel_id = %channel.id,
                agents = ?agent_ids,
                status = "binding_duplicate",
                "work channel has duplicate bound autonomy agents; skipping recovery"
            );
            return;
        }
        Err(WorkBindingError::Store(error)) => {
            tracing::warn!(
                channel_id = %channel.id,
                error = %error,
                status = "binding_store_error",
                "failed to read work channel binding; skipping recovery"
            );
            return;
        }
    };
    let agent_id = bound.agent_id;

    // Restore configured cadence before recover_agent so a missing schedule is
    // recreated with the channel interval, while an existing future
    // next_think_at stays intact.
    let interval_secs = kinds::effective_work_thinking_interval_secs(&channel.settings).max(1) as u64;
    if let Err(error) =
        controller.restore_thinking_interval(&agent_id, Duration::from_secs(interval_secs))
    {
        tracing::warn!(
            channel_id = %channel.id,
            agent_id = %agent_id,
            interval_secs,
            error = %error,
            status = "interval_restore_failed",
            "failed to restore work channel thinking interval during recovery"
        );
    }

    let recovered = match controller.recover_agent(&agent_id).await {
        Ok(recovered) => {
            tracing::info!(
                channel_id = %channel.id,
                agent_id = %agent_id,
                status = recovered.status.as_str(),
                revision = recovered.revision,
                next_think_at = recovered.next_think_at.as_deref().unwrap_or(""),
                "work channel bound agent recovered"
            );
            true
        }
        Err(error) => {
            tracing::warn!(
                channel_id = %channel.id,
                agent_id = %agent_id,
                error = %error,
                status = "recover_failed",
                "failed to recover bound autonomy agent for work channel"
            );
            false
        }
    };

    correct_running_execution_records(state, controller, &channel.id).await;

    if !recovered {
        return;
    }
    match replay_unanswered_work_messages_for_recovery(&state.pool, controller, &channel.id).await
    {
        Ok(count) => {
            if count > 0 {
                tracing::info!(
                    channel_id = %channel.id,
                    agent_id = %agent_id,
                    delivered = count,
                    status = "replayed",
                    "unanswered work channel messages redelivered during recovery"
                );
            }
        }
        Err(error) => tracing::warn!(
            channel_id = %channel.id,
            agent_id = %agent_id,
            error = %error,
            status = "replay_failed",
            "failed to replay unanswered work channel messages during recovery"
        ),
    }
}

async fn correct_running_execution_records(
    state: &ChannelsState,
    controller: &AutonomyController,
    channel_id: &str,
) {
    let rows: Result<Vec<(String,)>, _> = sqlx::query_as(
        "SELECT id FROM threads \
         WHERE channel_id = ? AND json_extract(settings, '$.work_execution.status') = ?",
    )
    .bind(channel_id)
    .bind(WORK_EXECUTION_RUNNING)
    .fetch_all(&state.pool)
    .await;
    let rows = match rows {
        Ok(rows) => rows,
        Err(error) => {
            tracing::warn!(
                channel_id = %channel_id,
                error = %error,
                status = "failed",
                "failed to query running execution records during recovery"
            );
            return;
        }
    };
    for (thread_id,) in rows {
        if let Err(error) =
            correct_running_execution_record(state, controller, channel_id, &thread_id).await
        {
            tracing::warn!(
                channel_id = %channel_id,
                thread_id = %thread_id,
                error = %error,
                status = "failed",
                "failed to correct running execution record during recovery"
            );
        }
    }
}

async fn correct_running_execution_record(
    state: &ChannelsState,
    controller: &AutonomyController,
    channel_id: &str,
    thread_id: &str,
) -> Result<(), ChannelsError> {
    let Some(thread) = threads::get_thread(&state.pool, thread_id).await? else {
        return Ok(());
    };
    if thread.channel_id != channel_id {
        return Ok(());
    }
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
    let current_status = meta
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("");
    if current_status != WORK_EXECUTION_RUNNING {
        return Ok(());
    }
    let agent_id = meta
        .get("autonomy_agent_id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let run_id = meta
        .get("run_id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let session_id = meta
        .get("session_id")
        .and_then(Value::as_str)
        .map(str::to_string);

    meta.insert("status".into(), json!("interrupted"));
    meta.insert("finished_at".into(), json!(crate::channels::store::now_iso()));
    meta.insert("error".into(), json!(RESTART_INTERRUPTED_ERROR));
    let needs_entry_end = meta
        .get("entry_end")
        .map(|value| value.is_null())
        .unwrap_or(true);
    if needs_entry_end {
        if let Some(session_id) = session_id.as_deref() {
            if let Some(path) =
                crate::sessions::resolve_session_path(&controller.registry().session_config, session_id)
            {
                if let Ok(session) = crate::sessions::read_session(&path) {
                    meta.insert("entry_end".into(), json!(session.entries.len()));
                }
            }
        }
    }

    let (updated, event) = threads::update_thread(
        &state.pool,
        thread_id,
        ThreadUpdate {
            settings: Some(settings),
            locked: Some(true),
            ..Default::default()
        },
    )
    .await?;
    broadcast_event(&state.hub, &event);
    tracing::info!(
        channel_id = %channel_id,
        agent_id = %agent_id,
        run_id = %run_id,
        thread_id = %updated.id,
        session_id = session_id.as_deref().unwrap_or(""),
        status = "interrupted",
        "running work execution record corrected after restart"
    );
    Ok(())
}
