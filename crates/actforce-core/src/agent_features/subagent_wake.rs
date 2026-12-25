//! Event-driven parent-session wake delivery for subagents.
//!
//! Terminal subagent events are persisted into the parent's hidden inbox
//! (`actforce:subagent-event`). This module batches un-acked events per parent
//! session behind a short debounce window and delivers a single synthetic
//! follow-up prompt envelope through `SessionRuntime::send_command`. Delivery
//! is single-flight per parent, confirmed against the parent transcript
//! before writing `actforce:subagent-event-ack`, and survives abort,
//! clearQueue, process restart and queue overflow.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Weak};
use std::time::Duration;

use anyhow::Result;
use parking_lot::{Mutex, RwLock};
use serde_json::{json, Value};
use tokio::sync::{broadcast, Notify};

use crate::agent_runtime::{AgentRegistry, SessionRuntime};
use crate::sessions::custom::{
    append_subagent_event_ack, pending_subagent_events, truncate_subagent_event_text,
    SubagentEventAckData, SubagentEventData,
};

pub const SUBAGENT_EVENTS_ENVELOPE_MARKER: &str = "[actforce:subagent-events]";
pub const SUBAGENT_WAKE_DEBOUNCE: Duration = Duration::from_millis(200);
pub const MAX_PENDING_SUBAGENT_EVENTS: usize = 256;

const ENVELOPE_SUMMARY_MAX_CHARS: usize = 500;
const ENVELOPE_DESCRIPTION_MAX_CHARS: usize = 200;
const ENVELOPE_ERROR_MAX_CHARS: usize = 500;

struct ParentWakeState {
    wake_enabled: bool,
    active: bool,
    in_flight: bool,
    in_flight_event_ids: HashSet<String>,
    generation: u64,
    reschedule: bool,
    notify: Arc<Notify>,
}

impl ParentWakeState {
    fn new() -> Self {
        Self {
            wake_enabled: true,
            active: false,
            in_flight: false,
            in_flight_event_ids: HashSet::new(),
            generation: 0,
            reschedule: false,
            notify: Arc::new(Notify::new()),
        }
    }
}

/// Shared, registry-scoped wake dispatcher. One instance is bound to each
/// `AgentRegistry` so every `SubagentController` built for that registry (and
/// the runtime open/ensure paths) shares the same per-parent single-flight and
/// wake gate state.
pub struct SubagentWakeDispatcher {
    registry: RwLock<Weak<AgentRegistry>>,
    parents: Mutex<HashMap<String, ParentWakeState>>,
    file_ops: Mutex<()>,
}

impl SubagentWakeDispatcher {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            registry: RwLock::new(Weak::new()),
            parents: Mutex::new(HashMap::new()),
            file_ops: Mutex::new(()),
        })
    }

    pub fn bind_registry(&self, registry: Weak<AgentRegistry>) {
        *self.registry.write() = registry;
    }

    fn registry(&self) -> Option<Arc<AgentRegistry>> {
        self.registry.read().upgrade()
    }

    fn with_state<R>(&self, parent_session_id: &str, f: impl FnOnce(&mut ParentWakeState) -> R) -> R {
        let mut parents = self.parents.lock();
        let state = parents
            .entry(parent_session_id.to_string())
            .or_insert_with(ParentWakeState::new);
        f(state)
    }

    /// Whether automatic wake delivery is enabled for this parent session.
    /// Defaults to `true` for previously unseen parents.
    pub fn wake_enabled(&self, parent_session_id: &str) -> bool {
        self.parents
            .lock()
            .get(parent_session_id)
            .map(|state| state.wake_enabled)
            .unwrap_or(true)
    }

    /// Pause or resume automatic waking for one parent session. Enabling the
    /// gate schedules any already-pending wake events if the parent runtime is
    /// live; disabling it prevents new prompts and cancels any in-flight
    /// unpersisted delivery without acknowledging its events.
    pub fn set_wake_enabled(self: &Arc<Self>, parent_session_id: &str, enabled: bool) {
        if parent_session_id.trim().is_empty() {
            return;
        }
        if enabled {
            self.with_state(parent_session_id, |state| {
                state.wake_enabled = true;
            });
            self.schedule_for_id(parent_session_id);
        } else {
            self.with_state(parent_session_id, |state| {
                state.wake_enabled = false;
                state.generation = state.generation.wrapping_add(1);
                state.in_flight = false;
                state.in_flight_event_ids.clear();
                state.reschedule = false;
                state.notify.notify_one();
            });
        }
    }

    pub(crate) fn on_parent_runtime_opened(self: &Arc<Self>, parent_session_id: &str) {
        if parent_session_id.trim().is_empty() {
            return;
        }
        // A freshly opened runtime restores the default "can wake" state.
        // Existing runtimes keep whatever gate state they already have.
        self.with_state(parent_session_id, |state| {
            state.wake_enabled = true;
            state.in_flight = false;
            state.in_flight_event_ids.clear();
        });
        self.schedule_for_id(parent_session_id);
    }

    pub(crate) fn on_parent_aborted(self: &Arc<Self>, parent_session_id: &str) {
        if parent_session_id.trim().is_empty() {
            return;
        }
        self.with_state(parent_session_id, |state| {
            state.wake_enabled = false;
            state.generation = state.generation.wrapping_add(1);
            state.in_flight = false;
            state.in_flight_event_ids.clear();
            state.reschedule = false;
            state.notify.notify_one();
        });
    }

    pub(crate) fn on_parent_queue_cleared(self: &Arc<Self>, parent_session_id: &str) {
        if parent_session_id.trim().is_empty() {
            return;
        }
        let should_reschedule = self.with_state(parent_session_id, |state| {
            state.generation = state.generation.wrapping_add(1);
            state.in_flight = false;
            state.in_flight_event_ids.clear();
            state.reschedule = false;
            state.notify.notify_one();
            state.wake_enabled
        });
        if !should_reschedule {
            return;
        }
        if let Some(runtime) = self.registry().and_then(|registry| registry.get(parent_session_id)) {
            if !runtime.is_running() {
                self.schedule(runtime);
            }
        }
    }

    pub(crate) fn on_parent_user_prompt(self: &Arc<Self>, parent_session_id: &str) {
        if parent_session_id.trim().is_empty() {
            return;
        }
        self.with_state(parent_session_id, |state| {
            state.wake_enabled = true;
        });
        self.schedule_for_id(parent_session_id);
    }

    pub(crate) fn on_parent_idle(self: &Arc<Self>, parent_session_id: &str) {
        if parent_session_id.trim().is_empty() || !self.wake_enabled(parent_session_id) {
            return;
        }
        if let Some(runtime) = self.registry().and_then(|registry| registry.get(parent_session_id)) {
            if !runtime.is_running() {
                self.schedule(runtime);
            }
        }
    }

    fn schedule_for_id(self: &Arc<Self>, parent_session_id: &str) {
        if let Some(runtime) = self.registry().and_then(|registry| registry.get(parent_session_id)) {
            self.schedule(runtime);
        }
    }

    /// Schedule one wake delivery loop for `parent` if none is active. The
    /// loop is spawned asynchronously so callers (notably subagent `finish`)
    /// never block on prompt delivery or the parent's next run.
    pub fn schedule(self: &Arc<Self>, parent: Arc<SessionRuntime>) {
        let parent_id = parent.id.clone();
        if parent_id.trim().is_empty() {
            return;
        }
        let pending_ids: Vec<String> = match pending_subagent_events(&parent.path) {
            Ok(events) => events
                .into_iter()
                .filter(|event| event.wake)
                .map(|event| event.event_id)
                .collect(),
            Err(_) => return,
        };
        if pending_ids.is_empty() && !self.has_active_or_reschedule(&parent_id) {
            return;
        }
        let should_spawn = {
            let mut parents = self.parents.lock();
            let state = parents
                .entry(parent_id.clone())
                .or_insert_with(ParentWakeState::new);
            if !state.wake_enabled {
                return;
            }
            if state.active {
                let has_new = pending_ids
                    .iter()
                    .any(|id| !state.in_flight_event_ids.contains(id));
                if has_new {
                    state.reschedule = true;
                }
                false
            } else {
                if pending_ids.is_empty() {
                    return;
                }
                state.active = true;
                state.reschedule = false;
                true
            }
        };
        if !should_spawn {
            return;
        }
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            self.with_state(&parent_id, |state| {
                state.active = false;
            });
            return;
        };
        let this = Arc::clone(self);
        handle.spawn(async move {
            this.run_parent_loop(parent_id).await;
        });
    }

    fn has_active_or_reschedule(&self, parent_session_id: &str) -> bool {
        self.parents
            .lock()
            .get(parent_session_id)
            .is_some_and(|state| state.active || state.reschedule)
    }

    async fn run_parent_loop(self: Arc<Self>, parent_session_id: String) {
        loop {
            tokio::time::sleep(SUBAGENT_WAKE_DEBOUNCE).await;
            if !self.wake_enabled(&parent_session_id) {
                self.finish_loop(&parent_session_id, false);
                return;
            }
            let Some(registry) = self.registry() else {
                self.finish_loop(&parent_session_id, false);
                return;
            };
            let Some(parent) = registry.get(&parent_session_id) else {
                // No live runtime: leave the durable pending events untouched
                // for the next open/ensure path.
                tracing::warn!(
                    parent_session_id = %parent_session_id,
                    "subagent wake skipped: no live parent runtime"
                );
                self.finish_loop(&parent_session_id, false);
                return;
            };
            if !parent.is_running() {
                parent.touch();
            }

            self.enforce_pending_limit(&parent_session_id, &parent.path);

            let pending: Vec<SubagentEventData> = match pending_subagent_events(&parent.path) {
                Ok(events) => events.into_iter().filter(|event| event.wake).collect(),
                Err(error) => {
                    tracing::warn!(
                        %error,
                        parent_session_id = %parent_session_id,
                        parent = %parent.path.display(),
                        "failed to scan pending subagent events for wake delivery"
                    );
                    self.finish_loop(&parent_session_id, false);
                    return;
                }
            };
            if pending.is_empty() {
                if self.finish_loop(&parent_session_id, true) {
                    continue;
                }
                return;
            }

            // Crash window recovery: an envelope may already be persisted in
            // the transcript without its ack. Acknowledge those instead of
            // sending a duplicate; send the rest as one debounced batch.
            let mut already_persisted = Vec::new();
            let mut to_send = Vec::new();
            for event in pending {
                if event_envelope_persisted(&parent.path, &event.event_id) {
                    already_persisted.push(event);
                } else {
                    to_send.push(event);
                }
            }
            if !already_persisted.is_empty() {
                if let Err(error) =
                    self.ack_events(&parent.path, &parent_session_id, &already_persisted, "delivered")
                {
                    tracing::warn!(
                        %error,
                        parent_session_id = %parent_session_id,
                        "failed to acknowledge already-persisted subagent wake events"
                    );
                    self.finish_loop(&parent_session_id, false);
                    return;
                }
                if to_send.is_empty() {
                    if self.finish_loop(&parent_session_id, true) {
                        continue;
                    }
                    return;
                }
            }

            let batch_ids: Vec<String> = to_send.iter().map(|event| event.event_id.clone()).collect();
            let generation = {
                let mut parents = self.parents.lock();
                let state = parents
                    .entry(parent_session_id.clone())
                    .or_insert_with(ParentWakeState::new);
                if !state.wake_enabled {
                    drop(parents);
                    self.finish_loop(&parent_session_id, false);
                    return;
                }
                state.reschedule = false;
                state.in_flight = true;
                state.in_flight_event_ids = batch_ids.iter().cloned().collect();
                state.generation
            };

            let mut events = match parent.subscribe_ensured().await {
                Ok(events) => events,
                Err(error) => {
                    for event in &to_send {
                        tracing::warn!(
                            error = %error.message,
                            parent_session_id = %parent_session_id,
                            child_session_id = %event.child_session_id,
                            run_id = %event.run_id,
                            event_id = %event.event_id,
                            status = %event.status,
                            outcome = "dispatch_failed",
                            "failed to subscribe to parent runtime for subagent wake"
                        );
                    }
                    self.clear_in_flight(&parent_session_id, generation);
                    self.finish_loop(&parent_session_id, false);
                    return;
                }
            };
            for event in &to_send {
                tracing::info!(
                    parent_session_id = %parent_session_id,
                    child_session_id = %event.child_session_id,
                    run_id = %event.run_id,
                    event_id = %event.event_id,
                    status = %event.status,
                    outcome = "dispatching",
                    "delivering subagent wake envelope to parent session"
                );
            }
            let envelope = build_wake_envelope(&to_send);
            let send_result = parent
                .send_command(json!({
                    "type": "prompt",
                    "message": envelope,
                    "streamingBehavior": "followUp",
                }))
                .await;
            if let Err(error) = send_result {
                for event in &to_send {
                    tracing::warn!(
                        error = %error.message,
                        parent_session_id = %parent_session_id,
                        child_session_id = %event.child_session_id,
                        run_id = %event.run_id,
                        event_id = %event.event_id,
                        status = %event.status,
                        outcome = "dispatch_failed",
                        "failed to deliver subagent wake envelope to parent session"
                    );
                }
                self.clear_in_flight(&parent_session_id, generation);
                self.finish_loop(&parent_session_id, false);
                return;
            }

            match self
                .wait_for_persistence(
                    &parent,
                    &mut events,
                    &batch_ids,
                    generation,
                )
                .await
            {
                PersistenceOutcome::Persisted => {
                    if let Err(error) = self.ack_events(
                        &parent.path,
                        &parent_session_id,
                        &to_send,
                        "delivered",
                    ) {
                        tracing::warn!(
                            %error,
                            parent_session_id = %parent_session_id,
                            "failed to acknowledge delivered subagent wake events"
                        );
                        self.clear_in_flight(&parent_session_id, generation);
                        self.finish_loop(&parent_session_id, false);
                        return;
                    }
                    for event in &to_send {
                        tracing::info!(
                            parent_session_id = %parent_session_id,
                            child_session_id = %event.child_session_id,
                            run_id = %event.run_id,
                            event_id = %event.event_id,
                            status = %event.status,
                            outcome = "delivered",
                            "subagent wake envelope persisted and acknowledged"
                        );
                    }
                    self.clear_in_flight(&parent_session_id, generation);
                    if self.finish_loop(&parent_session_id, true) {
                        continue;
                    }
                    return;
                }
                PersistenceOutcome::Cancelled => {
                    // abort / clearQueue dropped the unpersisted envelope (or
                    // the wake gate was closed). Keep the events pending and
                    // let recovery/open/idle schedule the next attempt. If a
                    // new schedule raced in (for example reopen right after
                    // remove), allow it to continue with the fresh runtime.
                    for event in &to_send {
                        tracing::info!(
                            parent_session_id = %parent_session_id,
                            child_session_id = %event.child_session_id,
                            run_id = %event.run_id,
                            event_id = %event.event_id,
                            status = %event.status,
                            outcome = "requeued",
                            "subagent wake envelope was not persisted; keeping event pending for retry"
                        );
                    }
                    self.clear_in_flight(&parent_session_id, generation);
                    if self.finish_loop(&parent_session_id, true) {
                        continue;
                    }
                    return;
                }
            }
        }
    }

    async fn wait_for_persistence(
        &self,
        parent: &SessionRuntime,
        events: &mut broadcast::Receiver<Value>,
        event_ids: &[String],
        generation: u64,
    ) -> PersistenceOutcome {
        loop {
            if envelope_persisted(&parent.path, event_ids) {
                return PersistenceOutcome::Persisted;
            }
            let notify = {
                let mut parents = self.parents.lock();
                let Some(state) = parents.get_mut(&parent.id) else {
                    return PersistenceOutcome::Cancelled;
                };
                if !state.wake_enabled || state.generation != generation {
                    return PersistenceOutcome::Cancelled;
                }
                Arc::clone(&state.notify)
            };
            tokio::select! {
                event = events.recv() => {
                    match event {
                        Ok(_) => continue,
                        Err(broadcast::error::RecvError::Lagged(_)) => continue,
                        Err(broadcast::error::RecvError::Closed) => {
                            if envelope_persisted(&parent.path, event_ids) {
                                return PersistenceOutcome::Persisted;
                            }
                            return PersistenceOutcome::Cancelled;
                        }
                    }
                }
                _ = notify.notified() => {
                    let parents = self.parents.lock();
                    match parents.get(&parent.id) {
                        Some(state) if state.wake_enabled && state.generation == generation => {
                            continue;
                        }
                        _ => return PersistenceOutcome::Cancelled,
                    }
                }
            }
        }
    }

    fn clear_in_flight(&self, parent_session_id: &str, generation: u64) {
        let mut parents = self.parents.lock();
        if let Some(state) = parents.get_mut(parent_session_id) {
            if state.generation == generation {
                state.in_flight = false;
                state.in_flight_event_ids.clear();
            }
        }
    }

    /// End the current loop. When `allow_reschedule` is set and a new event was
    /// scheduled while the loop was active, keep `active = true` and let the
    /// caller loop again; otherwise clear active so the next `schedule` spawns.
    fn finish_loop(&self, parent_session_id: &str, allow_reschedule: bool) -> bool {
        let mut parents = self.parents.lock();
        let Some(state) = parents.get_mut(parent_session_id) else {
            return false;
        };
        if allow_reschedule
            && state.wake_enabled
            && state.reschedule
            && !state.in_flight
        {
            state.reschedule = false;
            return true;
        }
        state.active = false;
        state.reschedule = false;
        state.in_flight = false;
        state.in_flight_event_ids.clear();
        false
    }

    fn enforce_pending_limit(&self, parent_session_id: &str, parent_path: &Path) -> usize {
        let _guard = self.file_ops.lock();
        let pending = match pending_subagent_events(parent_path) {
            Ok(pending) => pending,
            Err(error) => {
                tracing::warn!(
                    %error,
                    parent_session_id = %parent_session_id,
                    parent = %parent_path.display(),
                    "failed to load pending subagent events for queue limit"
                );
                return 0;
            }
        };
        if pending.len() <= MAX_PENDING_SUBAGENT_EVENTS {
            return 0;
        }
        let excess = pending.len() - MAX_PENDING_SUBAGENT_EVENTS;
        let mut dropped = 0;
        for event in pending.into_iter().take(excess) {
            let ack = match SubagentEventAckData::new(event.event_id.clone(), "overflow") {
                Ok(ack) => ack,
                Err(error) => {
                    tracing::warn!(
                        %error,
                        parent_session_id = %parent_session_id,
                        child_session_id = %event.child_session_id,
                        run_id = %event.run_id,
                        event_id = %event.event_id,
                        status = %event.status,
                        outcome = "overflow",
                        "failed to build subagent overflow ack"
                    );
                    continue;
                }
            };
            match append_subagent_event_ack(parent_path, &ack) {
                Ok(()) => {
                    dropped += 1;
                    tracing::warn!(
                        parent_session_id = %parent_session_id,
                        child_session_id = %event.child_session_id,
                        run_id = %event.run_id,
                        event_id = %event.event_id,
                        status = %event.status,
                        outcome = "overflow",
                        "subagent pending event queue overflow; dropped oldest event"
                    );
                }
                Err(error) => {
                    tracing::warn!(
                        %error,
                        parent_session_id = %parent_session_id,
                        child_session_id = %event.child_session_id,
                        run_id = %event.run_id,
                        event_id = %event.event_id,
                        status = %event.status,
                        outcome = "overflow",
                        "failed to append subagent overflow ack"
                    );
                }
            }
        }
        dropped
    }

    /// Public helper used after a new event is appended as well as before
    /// dispatch: bound the pending queue and overflow-ack the oldest events.
    pub fn enforce_pending_queue_limit(&self, parent_session_id: &str, parent_path: &Path) -> usize {
        self.enforce_pending_limit(parent_session_id, parent_path)
    }

    fn ack_events(
        &self,
        parent_path: &Path,
        parent_session_id: &str,
        events: &[SubagentEventData],
        outcome: &str,
    ) -> Result<()> {
        let _guard = self.file_ops.lock();
        for event in events {
            let ack = SubagentEventAckData::new(event.event_id.clone(), outcome).map_err(|error| {
                tracing::warn!(
                    %error,
                    parent_session_id = %parent_session_id,
                    child_session_id = %event.child_session_id,
                    run_id = %event.run_id,
                    event_id = %event.event_id,
                    status = %event.status,
                    outcome = %outcome,
                    "failed to build subagent wake event ack"
                );
                error
            })?;
            if let Err(error) = append_subagent_event_ack(parent_path, &ack) {
                tracing::warn!(
                    %error,
                    parent_session_id = %parent_session_id,
                    child_session_id = %event.child_session_id,
                    run_id = %event.run_id,
                    event_id = %event.event_id,
                    status = %event.status,
                    outcome = %outcome,
                    "failed to append subagent wake event ack"
                );
                return Err(error);
            }
            tracing::info!(
                parent_session_id = %parent_session_id,
                child_session_id = %event.child_session_id,
                run_id = %event.run_id,
                event_id = %event.event_id,
                status = %event.status,
                outcome = %outcome,
                "subagent wake event acknowledged"
            );
        }
        Ok(())
    }
}

enum PersistenceOutcome {
    Persisted,
    Cancelled,
}

fn build_wake_envelope(events: &[SubagentEventData]) -> String {
    let mut lines = Vec::with_capacity(events.len() * 3 + 3);
    lines.push(SUBAGENT_EVENTS_ENVELOPE_MARKER.to_string());
    lines.push(format!("{} 个子任务已结束:", events.len()));
    let mut child_ids = Vec::new();
    for event in events {
        if !event.child_session_id.is_empty()
            && !child_ids.contains(&event.child_session_id)
        {
            child_ids.push(event.child_session_id.clone());
        }
        lines.push(format!(
            "- event_id={} child_session_id={} run_id={} status={}",
            event.event_id, event.child_session_id, event.run_id, event.status
        ));
        if !event.description.trim().is_empty() {
            lines.push(format!(
                "  description={}",
                truncate_subagent_event_text(&event.description, ENVELOPE_DESCRIPTION_MAX_CHARS)
            ));
        }
        if let Some(summary) = event
            .summary
            .as_deref()
            .map(str::trim)
            .filter(|text| !text.is_empty())
        {
            lines.push(format!(
                "  summary={}",
                truncate_subagent_event_text(summary, ENVELOPE_SUMMARY_MAX_CHARS)
            ));
        }
        if let Some(error) = event
            .error
            .as_deref()
            .map(str::trim)
            .filter(|text| !text.is_empty())
        {
            lines.push(format!(
                "  error={}",
                truncate_subagent_event_text(error, ENVELOPE_ERROR_MAX_CHARS)
            ));
        }
    }
    let quoted: Vec<String> = child_ids
        .iter()
        .map(|id| format!("\"{id}\""))
        .collect();
    lines.push(format!(
        "请调用 get_subagent_results(agent_ids=[{}]) 获取完整结果并决定下一步。",
        quoted.join(", ")
    ));
    lines.join("\n")
}

fn session_user_messages(path: &Path) -> Vec<String> {
    let Ok(session) = crate::sessions::read_session(path) else {
        return Vec::new();
    };
    session
        .entries
        .iter()
        .filter(|entry| {
            entry.get("type").and_then(Value::as_str) == Some("message")
                && entry.pointer("/message/role").and_then(Value::as_str) == Some("user")
        })
        .map(crate::sessions::message_text)
        .collect()
}

/// True when a user-role message in the parent transcript contains the wake
/// envelope marker and the given event id.
pub fn event_envelope_persisted(parent_path: &Path, event_id: &str) -> bool {
    session_user_messages(parent_path).iter().any(|text| {
        text.contains(SUBAGENT_EVENTS_ENVELOPE_MARKER) && text.contains(event_id)
    })
}

/// True when the parent transcript contains one user-role envelope message with
/// the marker and every event id in the batch.
pub fn envelope_persisted(parent_path: &Path, event_ids: &[String]) -> bool {
    if event_ids.is_empty() {
        return false;
    }
    session_user_messages(parent_path).iter().any(|text| {
        text.contains(SUBAGENT_EVENTS_ENVELOPE_MARKER)
            && event_ids.iter().all(|id| text.contains(id))
    })
}

/// Whether a prompt message is the dispatcher's synthetic wake envelope.
pub fn is_subagent_wake_envelope(message: &str) -> bool {
    message.contains(SUBAGENT_EVENTS_ENVELOPE_MARKER)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(id: &str, summary: &str) -> SubagentEventData {
        SubagentEventData {
            version: 1,
            event_id: id.to_string(),
            run_id: "run-1".into(),
            child_session_id: "child-1".into(),
            parent_session_id: "parent-1".into(),
            kind: "terminal".into(),
            status: "completed".into(),
            profile: "general".into(),
            description: "Inspect".into(),
            summary: Some(summary.to_string()),
            error: None,
            created_at: "2026-01-01T00:00:00.000Z".into(),
            wake: true,
        }
    }

    #[test]
    fn envelope_contains_marker_ids_and_bounded_fields() {
        let long = "x".repeat(2000);
        let envelope = build_wake_envelope(&[event("evt_a", &long), event("evt_b", "short")]);
        assert!(envelope.starts_with(SUBAGENT_EVENTS_ENVELOPE_MARKER));
        assert!(envelope.contains("event_id=evt_a"));
        assert!(envelope.contains("event_id=evt_b"));
        assert!(envelope.contains("child_session_id=child-1"));
        assert!(envelope.contains("run_id=run-1"));
        assert!(envelope.contains("status=completed"));
        assert!(envelope.contains("description=Inspect"));
        assert!(envelope.contains("get_subagent_results"));
        assert!(envelope.len() < 3000);
    }

    #[test]
    fn marker_detection_matches_envelope_only() {
        let envelope = build_wake_envelope(&[event("evt_a", "done")]);
        assert!(is_subagent_wake_envelope(&envelope));
        assert!(!is_subagent_wake_envelope("ordinary user prompt"));
    }
}
