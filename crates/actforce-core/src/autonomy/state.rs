//! Data model for an autonomy agent's shared, versioned state.
//!
//! The shared state is the single source of truth exchanged between the three
//! role sessions (interaction, thinking, execution) and the controller.
//! Updates go through [`AutonomyState::apply_update`] (or the store helpers in
//! [`super::AutonomyStateStore`]), which enforces field-level permissions per
//! actor and optimistic versioning.
//!
//! Field conventions:
//! * `rules` is an ordered list of user constraints/rules (`Vec<String>`).
//! * `plan` is an ordered list of plan items/tasks (`Vec<String>`).
//! * Timestamps (`updated_at`, `next_think_at`, `last_activity_at`,
//!   `execution.updated_at`) are RFC 3339 / ISO-8601 strings. Optional
//!   timestamps use `Option<String>`.
//! * Missing JSON fields deserialize to their defaults so older state files
//!   remain loadable.

use chrono::{SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Current UTC timestamp in the same millisecond RFC 3339 format used by the
/// rest of ActForce.
pub fn now_iso() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// Errors returned by the autonomy state model and persistence layer.
#[derive(Debug, Error)]
pub enum AutonomyError {
    #[error("invalid agent id: {0:?}")]
    InvalidAgentId(String),
    #[error("autonomy agent already exists: {0}")]
    AlreadyExists(String),
    #[error("autonomy agent not found: {0}")]
    NotFound(String),
    #[error("permission denied for {actor}: field `{field}` is not writable")]
    PermissionDenied { actor: String, field: String },
    #[error("revision conflict: expected {expected}, current {current}")]
    RevisionConflict { expected: u64, current: u64 },
    #[error("corrupt autonomy state file {path}: {message}")]
    CorruptState { path: String, message: String },
    #[error("corrupt autonomy controller journal {path}: {message}")]
    CorruptJournal { path: String, message: String },
    #[error("invalid autonomy update: {0}")]
    InvalidUpdate(String),
    #[error("autonomy state serialization failed: {0}")]
    Serialization(String),
    #[error("autonomy state I/O failed: {0}")]
    Io(#[from] std::io::Error),
}

/// The three role sessions belonging to one autonomy agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AutonomyRole {
    Interaction,
    Thinking,
    Execution,
}

impl AutonomyRole {
    pub const ALL: [AutonomyRole; 3] = [
        AutonomyRole::Interaction,
        AutonomyRole::Thinking,
        AutonomyRole::Execution,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Interaction => "interaction",
            Self::Thinking => "thinking",
            Self::Execution => "execution",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "interaction" => Some(Self::Interaction),
            "thinking" => Some(Self::Thinking),
            "execution" => Some(Self::Execution),
            _ => None,
        }
    }
}

impl std::fmt::Display for AutonomyRole {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Actor submitting a state update. Includes the controller in addition to the
/// three role sessions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AutonomyActor {
    Interaction,
    Thinking,
    Execution,
    Controller,
}

impl AutonomyActor {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Interaction => "interaction",
            Self::Thinking => "thinking",
            Self::Execution => "execution",
            Self::Controller => "controller",
        }
    }
}

impl From<AutonomyRole> for AutonomyActor {
    fn from(role: AutonomyRole) -> Self {
        match role {
            AutonomyRole::Interaction => Self::Interaction,
            AutonomyRole::Thinking => Self::Thinking,
            AutonomyRole::Execution => Self::Execution,
        }
    }
}

impl std::fmt::Display for AutonomyActor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Lifecycle status of an autonomy agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AutonomyStatus {
    #[default]
    Active,
    Paused,
    Stopped,
}

impl AutonomyStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Paused => "paused",
            Self::Stopped => "stopped",
        }
    }
}

/// Execution session status stored in the shared state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ExecutionStatus {
    #[default]
    Idle,
    Pending,
    Running,
    Completed,
    Failed,
    Blocked,
}

impl ExecutionStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Pending => "pending",
            Self::Running => "running",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Blocked => "blocked",
        }
    }
}

/// Latest execution directive/result summary for the execution session.
///
/// * Thinking writes `directive`.
/// * Execution writes `status`, `result`, `error`, `blocked`,
///   `blocked_reason` and `attempts`.
/// * `updated_at` is refreshed by every write that touches an execution field.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ExecutionState {
    pub status: ExecutionStatus,
    /// Latest instruction issued by the thinking session.
    pub directive: String,
    /// Summary of the latest completed result (raw logs stay in the session).
    pub result: String,
    /// Latest error summary, if any.
    pub error: String,
    pub blocked: bool,
    pub blocked_reason: String,
    pub attempts: u32,
    pub updated_at: Option<String>,
}

impl Default for ExecutionState {
    fn default() -> Self {
        Self {
            status: ExecutionStatus::Idle,
            directive: String::new(),
            result: String::new(),
            error: String::new(),
            blocked: false,
            blocked_reason: String::new(),
            attempts: 0,
            updated_at: None,
        }
    }
}

/// Three role session ids. Each role gets its own QuickPI session.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct RoleSessions {
    pub interaction: Option<String>,
    pub thinking: Option<String>,
    pub execution: Option<String>,
}

impl RoleSessions {
    pub fn get(&self, role: AutonomyRole) -> Option<&str> {
        match role {
            AutonomyRole::Interaction => self.interaction.as_deref(),
            AutonomyRole::Thinking => self.thinking.as_deref(),
            AutonomyRole::Execution => self.execution.as_deref(),
        }
    }

    pub fn set(&mut self, role: AutonomyRole, session_id: Option<String>) {
        match role {
            AutonomyRole::Interaction => self.interaction = session_id,
            AutonomyRole::Thinking => self.thinking = session_id,
            AutonomyRole::Execution => self.execution = session_id,
        }
    }

    pub fn is_complete(&self) -> bool {
        [self.interaction.as_deref(), self.thinking.as_deref(), self.execution.as_deref()]
            .into_iter()
            .all(|id| id.is_some_and(|id| !id.trim().is_empty()))
    }
}

/// Persistent shared state of one autonomy agent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct AutonomyState {
    pub agent_id: String,
    /// Work channel bound 1:1 to this agent (controller-managed link).
    pub channel_id: Option<String>,
    pub status: AutonomyStatus,
    /// Task goal; empty means the thinking session stays idle.
    pub goal: String,
    /// User constraints, rules and preferences.
    pub rules: Vec<String>,
    /// Ordered plan items/tasks maintained by the thinking session.
    pub plan: Vec<String>,
    /// Latest execution status, directive and result summary.
    pub execution: ExecutionState,
    /// Latest user requirement/conversation summary from the interaction session.
    pub interaction_summary: String,
    /// Three role session ids.
    pub sessions: RoleSessions,
    /// Next scheduled proactive thinking wake-up time (RFC 3339).
    pub next_think_at: Option<String>,
    /// Timestamp of the last activity (RFC 3339).
    pub last_activity_at: Option<String>,
    /// Optimistic concurrency revision. Every successful write bumps it.
    pub revision: u64,
    /// Timestamp of the last successful write (RFC 3339).
    pub updated_at: String,
}

impl Default for AutonomyState {
    fn default() -> Self {
        Self {
            agent_id: String::new(),
            channel_id: None,
            status: AutonomyStatus::Active,
            goal: String::new(),
            rules: Vec::new(),
            plan: Vec::new(),
            execution: ExecutionState::default(),
            interaction_summary: String::new(),
            sessions: RoleSessions::default(),
            next_think_at: None,
            last_activity_at: None,
            revision: 0,
            updated_at: String::new(),
        }
    }
}

impl AutonomyState {
    /// Create a fresh state for `agent_id` at revision 0.
    pub fn new(agent_id: impl Into<String>) -> Self {
        Self {
            agent_id: agent_id.into(),
            updated_at: now_iso(),
            ..Self::default()
        }
    }

    /// Apply a role-scoped update. Equivalent to
    /// [`Self::apply_update`] with `AutonomyActor::from(role)`.
    pub fn apply_role_update(
        &mut self,
        role: AutonomyRole,
        patch: AutonomyPatch,
    ) -> Result<(), AutonomyError> {
        self.apply_update(AutonomyActor::from(role), patch)
    }

    /// Apply a patch on behalf of `actor`.
    ///
    /// Permission checks and revision validation happen before any field is
    /// modified, so a denied/invalid update leaves the state untouched.
    /// On success `revision` is bumped (or set to the controller-provided
    /// monotonic value) and `updated_at` is refreshed.
    pub fn apply_update(
        &mut self,
        actor: AutonomyActor,
        patch: AutonomyPatch,
    ) -> Result<(), AutonomyError> {
        self.validate_patch(actor, &patch)?;

        let now = now_iso();

        if let Some(goal) = patch.goal {
            self.goal = goal;
        }
        if let Some(channel_id) = patch.channel_id {
            self.channel_id = Some(channel_id);
        }
        if let Some(rules) = patch.rules {
            self.rules = rules;
        }
        if let Some(summary) = patch.interaction_summary {
            self.interaction_summary = summary;
        }
        if let Some(plan) = patch.plan {
            self.plan = plan;
        }
        if let Some(execution) = patch.execution {
            let mut touched = false;
            if let Some(directive) = execution.directive {
                self.execution.directive = directive;
                touched = true;
            }
            if let Some(status) = execution.status {
                self.execution.status = status;
                touched = true;
            }
            if let Some(result) = execution.result {
                self.execution.result = result;
                touched = true;
            }
            if let Some(error) = execution.error {
                self.execution.error = error;
                touched = true;
            }
            if let Some(blocked) = execution.blocked {
                self.execution.blocked = blocked;
                touched = true;
            }
            if let Some(reason) = execution.blocked_reason {
                self.execution.blocked_reason = reason;
                touched = true;
            }
            if let Some(attempts) = execution.attempts {
                self.execution.attempts = attempts;
                touched = true;
            }
            if touched {
                self.execution.updated_at = Some(now.clone());
            }
        }
        if let Some(status) = patch.status {
            self.status = status;
        }
        if let Some(sessions) = patch.sessions {
            self.sessions = sessions;
        }
        if let Some(next_think_at) = patch.next_think_at {
            self.next_think_at = next_think_at;
        }
        if let Some(last_activity_at) = patch.last_activity_at {
            self.last_activity_at = last_activity_at;
        }

        self.updated_at = patch.updated_at.unwrap_or(now);
        self.revision = patch
            .revision
            .unwrap_or_else(|| self.revision + 1);

        Ok(())
    }

    fn validate_patch(
        &self,
        actor: AutonomyActor,
        patch: &AutonomyPatch,
    ) -> Result<(), AutonomyError> {
        let check = |allowed: bool, field: &str| -> Result<(), AutonomyError> {
            if allowed {
                Ok(())
            } else {
                Err(AutonomyError::PermissionDenied {
                    actor: actor.as_str().to_string(),
                    field: field.to_string(),
                })
            }
        };

        let is_controller = matches!(actor, AutonomyActor::Controller);
        let is_interaction = matches!(actor, AutonomyActor::Interaction);
        let is_thinking = matches!(actor, AutonomyActor::Thinking);
        let is_execution = matches!(actor, AutonomyActor::Execution);

        if patch.goal.is_some() {
            check(is_interaction || is_controller, "goal")?;
        }
        if patch.channel_id.is_some() {
            check(is_controller, "channelId")?;
        }
        if patch.rules.is_some() {
            check(is_interaction || is_controller, "rules")?;
        }
        if patch.interaction_summary.is_some() {
            check(is_interaction || is_controller, "interactionSummary")?;
        }
        if patch.plan.is_some() {
            check(is_thinking || is_controller, "plan")?;
        }
        if let Some(execution) = &patch.execution {
            if execution.directive.is_some() {
                check(
                    is_thinking || is_controller,
                    "execution.directive",
                )?;
            }
            if execution.status.is_some() {
                check(
                    is_execution || is_controller,
                    "execution.status",
                )?;
            }
            if execution.result.is_some() {
                check(
                    is_execution || is_controller,
                    "execution.result",
                )?;
            }
            if execution.error.is_some() {
                check(
                    is_execution || is_controller,
                    "execution.error",
                )?;
            }
            if execution.blocked.is_some() {
                check(
                    is_execution || is_controller,
                    "execution.blocked",
                )?;
            }
            if execution.blocked_reason.is_some() {
                check(
                    is_execution || is_controller,
                    "execution.blockedReason",
                )?;
            }
            if execution.attempts.is_some() {
                check(
                    is_execution || is_controller,
                    "execution.attempts",
                )?;
            }
        }
        if patch.status.is_some() {
            check(is_controller, "status")?;
        }
        if patch.sessions.is_some() {
            check(is_controller, "sessions")?;
        }
        if patch.next_think_at.is_some() {
            check(is_controller, "nextThinkAt")?;
        }
        if patch.last_activity_at.is_some() {
            check(is_controller, "lastActivityAt")?;
        }
        if patch.revision.is_some() {
            check(is_controller, "revision")?;
        }
        if patch.updated_at.is_some() {
            check(is_controller, "updatedAt")?;
        }

        if let Some(revision) = patch.revision {
            if revision <= self.revision {
                return Err(AutonomyError::InvalidUpdate(format!(
                    "revision must increase: current {} requested {}",
                    self.revision, revision
                )));
            }
        } else if self.revision == u64::MAX || self.revision.checked_add(1).is_none() {
            return Err(AutonomyError::InvalidUpdate(
                "revision counter overflow".to_string(),
            ));
        }

        Ok(())
    }
}

/// Field-level execution update. Only the sub-fields relevant to a role may be
/// set; see [`AutonomyPatch`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ExecutionPatch {
    /// Thinking-writable execution instruction.
    pub directive: Option<String>,
    /// Execution-writable status.
    pub status: Option<ExecutionStatus>,
    /// Execution-writable result summary.
    pub result: Option<String>,
    /// Execution-writable error summary.
    pub error: Option<String>,
    /// Execution-writable blocked flag.
    pub blocked: Option<bool>,
    /// Execution-writable blocked reason.
    pub blocked_reason: Option<String>,
    /// Execution-writable attempt counter.
    pub attempts: Option<u32>,
}

/// Partial update applied through [`AutonomyState::apply_update`].
///
/// The outer `Option` means "present in this patch". For the optional
/// timestamps (`next_think_at` / `last_activity_at`), the outer `Option` marks
/// presence and the inner `Option` is the new value (`Some(Some(ts))` sets,
/// `Some(None)` clears).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct AutonomyPatch {
    // Interaction-writable.
    pub goal: Option<String>,
    pub rules: Option<Vec<String>>,
    pub interaction_summary: Option<String>,
    // Thinking-writable.
    pub plan: Option<Vec<String>>,
    pub execution: Option<ExecutionPatch>,
    // Controller-only management fields.
    pub channel_id: Option<String>,
    pub status: Option<AutonomyStatus>,
    pub sessions: Option<RoleSessions>,
    pub next_think_at: Option<Option<String>>,
    pub last_activity_at: Option<Option<String>>,
    /// Optional explicit new revision (must be greater than the current one).
    /// When `None`, the controller/store path defaults to `current + 1`.
    pub revision: Option<u64>,
    /// Optional explicit timestamp; when `None` the write timestamp is `now`.
    pub updated_at: Option<String>,
}

impl AutonomyPatch {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn goal(mut self, goal: impl Into<String>) -> Self {
        self.goal = Some(goal.into());
        self
    }

    pub fn rules(mut self, rules: Vec<String>) -> Self {
        self.rules = Some(rules);
        self
    }

    pub fn channel_id(mut self, channel_id: impl Into<String>) -> Self {
        self.channel_id = Some(channel_id.into());
        self
    }

    pub fn interaction_summary(mut self, summary: impl Into<String>) -> Self {
        self.interaction_summary = Some(summary.into());
        self
    }

    pub fn plan(mut self, plan: Vec<String>) -> Self {
        self.plan = Some(plan);
        self
    }

    pub fn execution(mut self, execution: ExecutionPatch) -> Self {
        self.execution = Some(execution);
        self
    }

    pub fn status(mut self, status: AutonomyStatus) -> Self {
        self.status = Some(status);
        self
    }

    pub fn sessions(mut self, sessions: RoleSessions) -> Self {
        self.sessions = Some(sessions);
        self
    }

    pub fn next_think_at(mut self, at: Option<impl Into<String>>) -> Self {
        self.next_think_at = Some(at.map(Into::into));
        self
    }

    pub fn last_activity_at(mut self, at: Option<impl Into<String>>) -> Self {
        self.last_activity_at = Some(at.map(Into::into));
        self
    }
}

/// An autonomy agent identity paired with its shared persistent state.
///
/// The controller can load/create [`AutonomyState`] via
/// [`super::AutonomyStateStore`] and hold it in an `AutonomyAgent`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AutonomyAgent {
    pub id: String,
    #[serde(default)]
    pub state: AutonomyState,
}

impl AutonomyAgent {
    /// Create a new agent with default state for `id` (revision 0).
    pub fn new(id: impl Into<String>) -> Self {
        let id = id.into();
        let state = AutonomyState::new(id.clone());
        Self { id, state }
    }

    /// Wrap an existing state. The agent id is taken from `state.agent_id`.
    pub fn from_state(state: AutonomyState) -> Self {
        let id = state.agent_id.clone();
        Self { id, state }
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn state(&self) -> &AutonomyState {
        &self.state
    }

    pub fn into_state(self) -> AutonomyState {
        self.state
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn empty_patch() -> AutonomyPatch {
        AutonomyPatch::default()
    }

    fn sample_state() -> AutonomyState {
        AutonomyState {
            agent_id: "agent-1".to_string(),
            channel_id: Some("channel-1".to_string()),
            status: AutonomyStatus::Active,
            goal: "ship autonomy".to_string(),
            rules: vec!["no destructive ops".to_string()],
            plan: vec!["design".to_string(), "implement".to_string()],
            execution: ExecutionState {
                status: ExecutionStatus::Running,
                directive: "inspect repo".to_string(),
                result: String::new(),
                error: String::new(),
                blocked: false,
                blocked_reason: String::new(),
                attempts: 1,
                updated_at: Some("2026-01-01T00:00:00.000Z".to_string()),
            },
            interaction_summary: "user asked to implement".to_string(),
            sessions: RoleSessions {
                interaction: Some("s-int".to_string()),
                thinking: Some("s-think".to_string()),
                execution: Some("s-exec".to_string()),
            },
            next_think_at: Some("2026-01-01T00:05:00.000Z".to_string()),
            last_activity_at: Some("2026-01-01T00:00:00.000Z".to_string()),
            revision: 7,
            updated_at: "2026-01-01T00:00:00.000Z".to_string(),
        }
    }

    #[test]
    fn state_serde_roundtrip_uses_camel_case() {
        let state = sample_state();
        let value = serde_json::to_value(&state).unwrap();
        assert_eq!(value["agentId"], "agent-1");
        assert_eq!(value["channelId"], "channel-1");
        assert_eq!(value["status"], "active");
        assert_eq!(value["interactionSummary"], "user asked to implement");
        assert_eq!(value["sessions"]["interaction"], "s-int");
        assert_eq!(value["nextThinkAt"], "2026-01-01T00:05:00.000Z");
        assert_eq!(value["execution"]["blockedReason"], "");
        assert_eq!(value["execution"]["updatedAt"], "2026-01-01T00:00:00.000Z");

        let decoded: AutonomyState = serde_json::from_value(value).unwrap();
        assert_eq!(decoded, state);
    }

    #[test]
    fn state_deserializes_missing_fields_with_defaults() {
        let legacy = json!({
            "agentId": "legacy-agent",
            "goal": "old goal"
        });
        let state: AutonomyState = serde_json::from_value(legacy).unwrap();
        assert_eq!(state.agent_id, "legacy-agent");
        assert_eq!(state.goal, "old goal");
        assert_eq!(state.status, AutonomyStatus::Active);
        assert!(state.rules.is_empty());
        assert!(state.plan.is_empty());
        assert_eq!(state.execution.status, ExecutionStatus::Idle);
        assert_eq!(state.sessions, RoleSessions::default());
        assert_eq!(state.channel_id, None);
        assert_eq!(state.revision, 0);
        assert_eq!(state.updated_at, "");
    }

    #[test]
    fn roles_statuses_and_agent_serialize() {
        assert_eq!(serde_json::to_string(&AutonomyRole::Interaction).unwrap(), "\"interaction\"");
        assert_eq!(serde_json::to_string(&AutonomyRole::Thinking).unwrap(), "\"thinking\"");
        assert_eq!(serde_json::to_string(&AutonomyRole::Execution).unwrap(), "\"execution\"");
        assert_eq!(serde_json::to_string(&AutonomyStatus::Active).unwrap(), "\"active\"");
        assert_eq!(serde_json::to_string(&AutonomyStatus::Paused).unwrap(), "\"paused\"");
        assert_eq!(serde_json::to_string(&AutonomyStatus::Stopped).unwrap(), "\"stopped\"");
        assert_eq!(
            serde_json::to_string(&ExecutionStatus::Completed).unwrap(),
            "\"completed\""
        );
        assert_eq!(
            serde_json::to_string(&AutonomyActor::Controller).unwrap(),
            "\"controller\""
        );

        let agent = AutonomyAgent::new("agent-1");
        let value = serde_json::to_value(&agent).unwrap();
        assert_eq!(value["id"], "agent-1");
        assert_eq!(value["state"]["agentId"], "agent-1");
        let decoded: AutonomyAgent = serde_json::from_value(value).unwrap();
        assert_eq!(decoded, agent);

        let round = AutonomyAgent::from_state(sample_state());
        assert_eq!(round.id, "agent-1");
        assert_eq!(round.into_state(), sample_state());
    }

    #[test]
    fn interaction_can_write_goal_rules_and_summary_only() {
        let mut state = sample_state();
        let original = state.clone();
        state
            .apply_role_update(
                AutonomyRole::Interaction,
                AutonomyPatch {
                    goal: Some("new goal".into()),
                    rules: Some(vec!["r1".into(), "r2".into()]),
                    interaction_summary: Some("summary".into()),
                    ..empty_patch()
                },
            )
            .unwrap();
        assert_eq!(state.goal, "new goal");
        assert_eq!(state.rules, vec!["r1", "r2"]);
        assert_eq!(state.interaction_summary, "summary");
        assert_eq!(state.revision, original.revision + 1);
        assert_ne!(state.updated_at, "");

        // Interaction cannot write plan/execution/controller fields.
        let forbidden = [
            AutonomyPatch { plan: Some(vec!["p".into()]), ..empty_patch() },
            AutonomyPatch {
                execution: Some(ExecutionPatch { directive: Some("d".into()), ..Default::default() }),
                ..empty_patch()
            },
            AutonomyPatch { status: Some(AutonomyStatus::Paused), ..empty_patch() },
            AutonomyPatch { sessions: Some(RoleSessions::default()), ..empty_patch() },
            AutonomyPatch { channel_id: Some("c1".into()), ..empty_patch() },
        ];
        for patch in forbidden {
            let before = state.clone();
            let err = state.apply_role_update(AutonomyRole::Interaction, patch).unwrap_err();
            assert!(matches!(err, AutonomyError::PermissionDenied { .. }), "{err}");
            assert_eq!(state, before, "denied update must not mutate state");
        }
    }

    #[test]
    fn thinking_can_write_plan_and_directive_only() {
        let mut state = sample_state();
        state
            .apply_role_update(
                AutonomyRole::Thinking,
                AutonomyPatch {
                    plan: Some(vec!["step 1".into()]),
                    execution: Some(ExecutionPatch {
                        directive: Some("do next step".into()),
                        ..Default::default()
                    }),
                    ..empty_patch()
                },
            )
            .unwrap();
        assert_eq!(state.plan, vec!["step 1"]);
        assert_eq!(state.execution.directive, "do next step");
        assert!(state.execution.updated_at.is_some());

        let forbidden = [
            AutonomyPatch { goal: Some("hack".into()), ..empty_patch() },
            AutonomyPatch { rules: Some(vec!["hack".into()]), ..empty_patch() },
            AutonomyPatch {
                execution: Some(ExecutionPatch { result: Some("forged".into()), ..Default::default() }),
                ..empty_patch()
            },
            AutonomyPatch {
                execution: Some(ExecutionPatch { status: Some(ExecutionStatus::Completed), ..Default::default() }),
                ..empty_patch()
            },
            AutonomyPatch { interaction_summary: Some("x".into()), ..empty_patch() },
            AutonomyPatch { next_think_at: Some(None), ..empty_patch() },
        ];
        for patch in forbidden {
            let before = state.clone();
            let err = state.apply_role_update(AutonomyRole::Thinking, patch).unwrap_err();
            assert!(matches!(err, AutonomyError::PermissionDenied { .. }), "{err}");
            assert_eq!(state, before);
        }
    }

    #[test]
    fn execution_can_write_result_error_blocked_and_status_only() {
        let mut state = sample_state();
        state
            .apply_role_update(
                AutonomyRole::Execution,
                AutonomyPatch {
                    execution: Some(ExecutionPatch {
                        status: Some(ExecutionStatus::Blocked),
                        result: Some("partial".into()),
                        error: Some("timeout".into()),
                        blocked: Some(true),
                        blocked_reason: Some("waiting for credentials".into()),
                        attempts: Some(2),
                        ..Default::default()
                    }),
                    ..empty_patch()
                },
            )
            .unwrap();
        let exec = &state.execution;
        assert_eq!(exec.status, ExecutionStatus::Blocked);
        assert_eq!(exec.result, "partial");
        assert_eq!(exec.error, "timeout");
        assert!(exec.blocked);
        assert_eq!(exec.blocked_reason, "waiting for credentials");
        assert_eq!(exec.attempts, 2);
        assert_eq!(exec.directive, "inspect repo", "directive unchanged");

        let forbidden = [
            AutonomyPatch { goal: Some("hack".into()), ..empty_patch() },
            AutonomyPatch { rules: Some(vec!["hack".into()]), ..empty_patch() },
            AutonomyPatch { plan: Some(vec!["hack".into()]), ..empty_patch() },
            AutonomyPatch {
                execution: Some(ExecutionPatch { directive: Some("override".into()), ..Default::default() }),
                ..empty_patch()
            },
        ];
        for patch in forbidden {
            let before = state.clone();
            let err = state.apply_role_update(AutonomyRole::Execution, patch).unwrap_err();
            assert!(matches!(err, AutonomyError::PermissionDenied { .. }), "{err}");
            assert_eq!(state, before);
        }
    }

    #[test]
    fn controller_manages_status_sessions_and_scheduling() {
        let mut state = sample_state();
        let sessions = RoleSessions {
            interaction: Some("new-int".into()),
            thinking: None,
            execution: Some("new-exec".into()),
        };
        state
            .apply_update(
                AutonomyActor::Controller,
                AutonomyPatch {
                    status: Some(AutonomyStatus::Paused),
                    channel_id: Some("channel-1".into()),
                    sessions: Some(sessions.clone()),
                    next_think_at: Some(Some("2026-02-01T00:00:00.000Z".into())),
                    last_activity_at: Some(None),
                    ..empty_patch()
                },
            )
            .unwrap();
        assert_eq!(state.status, AutonomyStatus::Paused);
        assert_eq!(state.channel_id.as_deref(), Some("channel-1"));
        assert_eq!(state.sessions, sessions);
        assert_eq!(state.sessions.interaction.as_deref(), Some("new-int"));
        assert_eq!(state.next_think_at.as_deref(), Some("2026-02-01T00:00:00.000Z"));
        assert_eq!(state.last_activity_at, None);

        // Controller can clear next_think_at and write other domains too.
        state
            .apply_update(
                AutonomyActor::Controller,
                AutonomyPatch {
                    next_think_at: Some(None),
                    goal: Some("controller goal".into()),
                    plan: Some(vec!["cp".into()]),
                    execution: Some(ExecutionPatch {
                        directive: Some("cd".into()),
                        result: Some("cr".into()),
                        ..Default::default()
                    }),
                    revision: Some(100),
                    updated_at: Some("2026-03-01T00:00:00.000Z".into()),
                    ..empty_patch()
                },
            )
            .unwrap();
        assert_eq!(state.next_think_at, None);
        assert_eq!(state.goal, "controller goal");
        assert_eq!(state.plan, vec!["cp"]);
        assert_eq!(state.execution.result, "cr");
        assert_eq!(state.revision, 100);
        assert_eq!(state.updated_at, "2026-03-01T00:00:00.000Z");

        // Non-increasing explicit revision is rejected without mutation.
        let before = state.clone();
        let err = state
            .apply_update(
                AutonomyActor::Controller,
                AutonomyPatch { revision: Some(50), ..empty_patch() },
            )
            .unwrap_err();
        assert!(matches!(err, AutonomyError::InvalidUpdate(_)));
        assert_eq!(state, before);
    }
}
