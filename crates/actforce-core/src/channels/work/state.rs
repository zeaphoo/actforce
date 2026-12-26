//! Work-channel state projection and low-volume `work.state.update` events.
//!
//! The snapshot endpoint projects the bound [`AutonomyState`] into a compact
//! read model (never session transcripts/session ids). State change events are
//! coalesced per channel in a short debounce window so rapid internal updates
//! (for example plan/execution/thinking schedule writes) produce far fewer
//! durable channel events. Only `{ autonomy_agent_id, revision, status }` is
//! carried in the event payload; clients re-fetch `/work` for the snapshot.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::sync::Mutex as AsyncMutex;

use crate::autonomy::{
    AutonomyController, AutonomyState, AutonomyStateObserver, AutonomyStatus,
};
use crate::channels::error::ChannelsError;
use crate::channels::hub::ChannelHub;
use crate::channels::kinds;
use crate::channels::models::{Channel, ChannelEvent, ChannelKind};
use crate::channels::store;
use crate::channels::work::resolve_bound_agent_id;
use crate::channels::ChannelsState;
use crate::database::DbPool;

/// Durable channel event type emitted when work state changes.
pub const WORK_STATE_UPDATE_EVENT: &str = "work.state.update";
/// Coalescing/debounce window for observer-driven state events.
pub const WORK_STATE_DEBOUNCE: Duration = Duration::from_millis(50);

/// Snapshot returned by `GET /api/channels/{id}/work`. Only summaries are
/// exposed; role session ids and full transcripts stay internal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkSnapshot {
    pub autonomy_agent_id: String,
    pub status: AutonomyStatus,
    pub goal: String,
    pub rules: Vec<String>,
    pub plan: Vec<String>,
    pub thinking_interval_secs: i64,
    pub next_think_at: Option<String>,
    pub current_execution: Option<WorkCurrentExecution>,
    pub revision: u64,
    pub updated_at: String,
}

/// Placeholder for the current execution summary. Execution-record threads are
/// implemented in a later batch; until then the snapshot reports `null`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkCurrentExecution {
    pub run_id: String,
    pub thread_id: String,
    pub status: String,
    pub started_at: Option<String>,
    pub session_id: Option<String>,
}

/// Project persisted autonomy state + channel display settings into `/work`.
pub fn build_snapshot(channel: &Channel, state: &AutonomyState) -> WorkSnapshot {
    WorkSnapshot {
        autonomy_agent_id: state.agent_id.clone(),
        status: state.status,
        goal: state.goal.clone(),
        rules: state.rules.clone(),
        plan: state.plan.clone(),
        thinking_interval_secs: kinds::effective_work_thinking_interval_secs(&channel.settings),
        next_think_at: state.next_think_at.clone(),
        current_execution: None,
        revision: state.revision,
        updated_at: state.updated_at.clone(),
    }
}

/// Project the snapshot and attach the currently running execution record.
pub async fn build_snapshot_with_current(
    pool: &DbPool,
    channel: &Channel,
    state: &AutonomyState,
) -> Result<WorkSnapshot, ChannelsError> {
    let mut snapshot = build_snapshot(channel, state);
    snapshot.current_execution =
        crate::channels::work::records::current_execution(pool, &channel.id).await?;
    Ok(snapshot)
}

#[derive(Debug, Clone)]
struct PendingEvent {
    agent_id: String,
    revision: u64,
    status: AutonomyStatus,
}

/// Per-controller helper that coalesces work state changes into durable
/// `work.state.update` channel events and broadcasts them on the hub.
pub struct WorkStateEvents {
    pool: DbPool,
    hub: Arc<ChannelHub>,
    debounce: Duration,
    pending: Mutex<HashMap<String, PendingEvent>>,
    last_emitted: Mutex<HashMap<String, u64>>,
    flush_lock: AsyncMutex<()>,
}

impl WorkStateEvents {
    pub fn new(pool: DbPool, hub: Arc<ChannelHub>) -> Self {
        Self::with_debounce(pool, hub, WORK_STATE_DEBOUNCE)
    }

    pub fn with_debounce(pool: DbPool, hub: Arc<ChannelHub>, debounce: Duration) -> Self {
        Self {
            pool,
            hub,
            debounce,
            pending: Mutex::new(HashMap::new()),
            last_emitted: Mutex::new(HashMap::new()),
            flush_lock: AsyncMutex::new(()),
        }
    }

    fn record(self: &Arc<Self>, state: &AutonomyState) {
        let Some(channel_id) = state
            .channel_id
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
        else {
            return;
        };
        let summary = PendingEvent {
            agent_id: state.agent_id.clone(),
            revision: state.revision,
            status: state.status,
        };
        if self
            .last_emitted
            .lock()
            .get(channel_id)
            .is_some_and(|last| summary.revision <= *last)
        {
            return;
        }
        let should_schedule = {
            let mut pending = self.pending.lock();
            match pending.get(channel_id) {
                Some(existing) if existing.revision >= summary.revision => false,
                Some(_) => {
                    pending.insert(channel_id.to_string(), summary);
                    false
                }
                None => {
                    pending.insert(channel_id.to_string(), summary);
                    true
                }
            }
        };
        if !should_schedule {
            return;
        }
        let channel_id = channel_id.to_string();
        let events = Arc::clone(self);
        match tokio::runtime::Handle::try_current() {
            Ok(runtime) => {
                runtime.spawn(async move {
                    tokio::time::sleep(events.debounce).await;
                    if let Err(error) = events.flush_channel(&channel_id).await {
                        tracing::warn!(
                            channel_id = %channel_id,
                            error = %error,
                            "failed to append work.state.update event"
                        );
                    }
                });
            }
            Err(_) => {
                // Synchronous callers without a runtime must not panic; drop
                // the pending summary so a later async update can schedule a
                // fresh debounce task instead of getting stuck behind it.
                self.pending.lock().remove(&channel_id);
                tracing::warn!(
                    channel_id = %channel_id,
                    "work state event scheduled without a tokio runtime"
                );
            }
        }
    }

    /// Record the latest state and immediately flush its summary. Used by
    /// authenticated control routes so clients see the event without waiting
    /// for the debounce window; coalescing/deduplication still applies.
    pub async fn publish_state(
        self: &Arc<Self>,
        state: &AutonomyState,
    ) -> Result<Option<ChannelEvent>, ChannelsError> {
        let Some(channel_id) = state
            .channel_id
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
        else {
            return Ok(None);
        };
        self.record(state);
        self.flush_channel(&channel_id).await
    }

    /// Flush at most one pending summary for `channel_id`, serialized per
    /// manager so event revisions can never be written out of order.
    pub async fn flush_channel(
        &self,
        channel_id: &str,
    ) -> Result<Option<ChannelEvent>, ChannelsError> {
        let _guard = self.flush_lock.lock().await;
        let pending = self.pending.lock().remove(channel_id);
        let Some(pending) = pending else {
            return Ok(None);
        };
        if self
            .last_emitted
            .lock()
            .get(channel_id)
            .is_some_and(|last| pending.revision <= *last)
        {
            return Ok(None);
        }
        let data = json!({
            "autonomy_agent_id": pending.agent_id,
            "revision": pending.revision,
            "status": pending.status.as_str(),
        });
        let event = store::append_channel_event(
            &self.pool,
            WORK_STATE_UPDATE_EVENT,
            Some(channel_id),
            data,
        )
        .await?;
        self.last_emitted
            .lock()
            .insert(channel_id.to_string(), pending.revision);
        if let Ok(text) = serde_json::to_string(&event) {
            self.hub.broadcast(Arc::<str>::from(text));
        }
        tracing::debug!(
            channel_id,
            agent_id = %pending.agent_id,
            revision = pending.revision,
            status = pending.status.as_str(),
            event_type = WORK_STATE_UPDATE_EVENT,
            "work.state.update event published"
        );
        Ok(Some(event))
    }
}

/// Observer installed on the shared controller; forwards every successful
/// controller-authoritative state write to the coalescing event manager.
pub struct WorkStateObserver {
    events: Arc<WorkStateEvents>,
}

impl WorkStateObserver {
    pub fn new(events: Arc<WorkStateEvents>) -> Self {
        Self { events }
    }
}

impl AutonomyStateObserver for WorkStateObserver {
    fn on_state_update(&self, _agent_id: &str, state: &AutonomyState) {
        self.events.record(state);
    }
}

pub fn configure_work_state_observer(
    controller: &Arc<AutonomyController>,
    events: &Arc<WorkStateEvents>,
) {
    controller.set_state_observer(Arc::new(WorkStateObserver::new(Arc::clone(events))));
}

/// Keep the controller's per-agent thinking interval aligned with a work
/// channel's settings. Errors are logged and do not roll back saved settings.
pub async fn sync_work_thinking_interval(state: &ChannelsState, channel: &Channel) {
    if channel.kind != ChannelKind::Work {
        return;
    }
    let Some(controller) = state.autonomy.as_ref() else {
        tracing::warn!(
            channel_id = %channel.id,
            "work settings updated without an autonomy controller; thinking interval not synced"
        );
        return;
    };
    let agent_id = match resolve_bound_agent_id(controller, &channel.id) {
        Ok(agent_id) => agent_id,
        Err(error) => {
            tracing::warn!(
                channel_id = %channel.id,
                code = error.code(),
                error = %error,
                "work settings updated but bound agent could not be resolved; thinking interval not synced"
            );
            return;
        }
    };
    let secs = kinds::effective_work_thinking_interval_secs(&channel.settings);
    let interval = Duration::from_secs(secs.max(1) as u64);
    let before_revision = controller
        .state(&agent_id)
        .ok()
        .map(|value| value.revision);
    match controller.set_thinking_interval(&agent_id, interval) {
        Ok(()) => {
            let mut published_revision = before_revision.unwrap_or_default();
            if let Ok(latest) = controller.state(&agent_id) {
                if before_revision != Some(latest.revision) {
                    published_revision = latest.revision;
                    if let Err(error) = state.work_events.publish_state(&latest).await {
                        tracing::warn!(
                            channel_id = %channel.id,
                            agent_id = %agent_id,
                            revision = latest.revision,
                            error = %error,
                            "failed to publish work.state.update after interval change"
                        );
                    }
                }
            }
            tracing::info!(
                channel_id = %channel.id,
                agent_id = %agent_id,
                interval_secs = secs,
                revision = published_revision,
                status = "synced",
                event_type = "work.settings.interval",
                "work thinking interval synced"
            );
        }
        Err(error) => tracing::warn!(
            channel_id = %channel.id,
            agent_id = %agent_id,
            error = %error,
            "failed to sync work thinking interval to autonomy controller"
        ),
    }
}
