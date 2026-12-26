//! Persistent controller runtime journal for an autonomy agent.
//!
//! The journal is intentionally separate from [`super::AutonomyState`] so the
//! role-visible shared state stays free of controller implementation details
//! (dedupe sets, in-flight batches, failure metrics). It is stored next to the
//! state document as a hidden companion file:
//!
//! ```text
//! <root>/agents/<agent_id>.controller.json
//! ```
//!
//! Event/message id sets are bounded so the journal cannot grow without limit.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::events::AutonomyEvent;
use super::state::{now_iso, AutonomyRole};

pub const CONTROLLER_JOURNAL_VERSION: u32 = 1;
pub const MAX_JOURNAL_PROCESSED_EVENT_IDS: usize = 2048;
pub const MAX_JOURNAL_ACCEPTED_MESSAGE_IDS: usize = 2048;

/// Controller-only runtime state persisted across process restarts.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct AutonomyControllerJournal {
    pub version: u32,
    pub agent_id: String,
    /// Routed/processed event ids, bounded oldest-first.
    pub processed_event_ids: Vec<String>,
    /// Accepted external input message ids for this agent, bounded.
    pub accepted_message_ids: Vec<String>,
    /// Role queues not yet drained, keyed by role name.
    pub pending_events: BTreeMap<String, Vec<AutonomyEvent>>,
    /// Batch currently handed to a role runner (not lost on crash).
    pub in_flight_events: BTreeMap<String, Vec<AutonomyEvent>>,
    /// Execution adjustments queued while a turn was active.
    pub pending_adjustments: BTreeMap<String, Vec<AutonomyEvent>>,
    /// Failure streaks used for backoff and auto-pause decisions.
    pub thinking_failures: u32,
    pub execution_failures: u32,
    pub interaction_failures: u32,
    pub updated_at: Option<String>,
}

impl Default for AutonomyControllerJournal {
    fn default() -> Self {
        Self {
            version: CONTROLLER_JOURNAL_VERSION,
            agent_id: String::new(),
            processed_event_ids: Vec::new(),
            accepted_message_ids: Vec::new(),
            pending_events: BTreeMap::new(),
            in_flight_events: BTreeMap::new(),
            pending_adjustments: BTreeMap::new(),
            thinking_failures: 0,
            execution_failures: 0,
            interaction_failures: 0,
            updated_at: None,
        }
    }
}

impl AutonomyControllerJournal {
    pub fn new(agent_id: impl Into<String>) -> Self {
        let agent_id = agent_id.into();
        Self {
            agent_id,
            updated_at: Some(now_iso()),
            ..Self::default()
        }
    }

    pub fn pending_for_role(&self, role: AutonomyRole) -> Vec<AutonomyEvent> {
        let key = role.as_str();
        let mut combined = Vec::new();
        let mut seen = std::collections::HashSet::new();
        let groups = [
            self.in_flight_events.get(key),
            self.pending_adjustments.get(key),
            self.pending_events.get(key),
        ];
        for group in groups.into_iter().flatten() {
            for event in group {
                if seen.insert(event.event_id.clone()) {
                    combined.push(event.clone());
                }
            }
        }
        combined
    }
}

/// Append `value` to a bounded id list, dropping the oldest entries first.
pub fn push_bounded_id(list: &mut Vec<String>, value: &str, max: usize) {
    if value.trim().is_empty() || max == 0 {
        return;
    }
    if list.iter().any(|existing| existing == value) {
        return;
    }
    if list.len() >= max {
        let remove = list.len() + 1 - max;
        list.drain(0..remove);
    }
    list.push(value.to_string());
}

/// Remove an id from a bounded id list if present.
pub fn remove_id(list: &mut Vec<String>, value: &str) {
    list.retain(|existing| existing != value);
}
