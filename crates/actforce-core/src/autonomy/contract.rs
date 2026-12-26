//! Future management API contract types for autonomy agents.
//!
//! This module is intentionally transport-agnostic: it defines the camelCase
//! JSON request/response shapes that a future HTTP/manager surface can mount
//! without adding any routes now. The controller side provides read-only
//! helpers (`AutonomyController::management_view`) and lifecycle/input methods
//! that these contracts map onto.
//!
//! Planned surface (not mounted in this stage):
//!
//! ```text
//! POST   /api/autonomy/agents                              create
//! GET    /api/autonomy/agents/{agentId}                    management view
//! PATCH  /api/autonomy/agents/{agentId}/requirements       set goal/rules
//! POST   /api/autonomy/agents/{agentId}/control            pause/resume/stop
//! POST   /api/autonomy/agents/{agentId}/inputs             send normalized input
//! GET    /api/autonomy/agents/{agentId}/sessions/{role}    read session records
//! ```
//!
//! The management view exposes only shared state, role session ids and
//! read-only session record references; it never exposes the internal
//! controller journal (`*.controller.json`).

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::adapters::AutonomyInput;
use super::state::{AutonomyRole, AutonomyStatus, ExecutionState, RoleSessions};

/// Version of the management contract shapes defined in this module.
pub const AUTONOMY_MANAGEMENT_CONTRACT_VERSION: u32 = 1;

/// Standard error envelope for future management endpoints. Mirrors the
/// repository's `{"code","message","details"?}` convention so routes can return
/// it unchanged.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AutonomyManagementErrorResponse {
    pub code: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub details: Option<Value>,
}

impl AutonomyManagementErrorResponse {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            details: None,
        }
    }

    pub fn with_details(mut self, details: Value) -> Self {
        self.details = Some(details);
        self
    }

    pub fn not_found(agent_id: &str) -> Self {
        Self::new(
            "autonomy_agent_not_found",
            format!("autonomy agent not found: {agent_id}"),
        )
    }

    pub fn invalid_argument(message: impl Into<String>) -> Self {
        Self::new("invalid_argument", message)
    }

    pub fn revision_conflict(expected: u64, current: u64) -> Self {
        Self::new(
            "revision_conflict",
            format!("revision conflict: expected {expected}, current {current}"),
        )
        .with_details(serde_json::json!({
            "expectedRevision": expected,
            "currentRevision": current,
        }))
    }
}

fn default_true() -> bool {
    true
}

/// Request to create one AutonomyAgent and its three role sessions.
///
/// `agentId` accepts the shorter `id` alias when deserializing; `model` maps
/// to the registry model row id (alias `modelRowId`) and `thinkingLevel`
/// accepts `thinking` as an alias.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateAutonomyAgentRequest {
    #[serde(alias = "id")]
    pub agent_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        alias = "modelRowId"
    )]
    pub model: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        alias = "thinking"
    )]
    pub thinking_level: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interaction_thinking_level: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking_thinking_level: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution_thinking_level: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub goal: Option<String>,
    #[serde(default)]
    pub rules: Vec<String>,
}

impl CreateAutonomyAgentRequest {
    pub fn new(agent_id: impl Into<String>) -> Self {
        Self {
            agent_id: agent_id.into(),
            cwd: None,
            model: None,
            thinking_level: None,
            interaction_thinking_level: None,
            thinking_thinking_level: None,
            execution_thinking_level: None,
            goal: None,
            rules: Vec::new(),
        }
    }
}

/// Response returned after creating an autonomy agent.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateAutonomyAgentResponse {
    pub agent: AutonomyManagementView,
}

/// Reference to one role session transcript. The path/id is read-only and
/// excludes the controller's internal journal; full entries are read through
/// the session record query contract.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AutonomySessionRecordRef {
    pub role: AutonomyRole,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// Stable locator such as `session:<session_id>` (or `role:<role>` when a
    /// session id is not yet recorded).
    pub record_locator: String,
    #[serde(default)]
    pub read_only: bool,
}

/// Per-role runtime queue summary embedded in the management view.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AutonomyRoleStatusView {
    pub role: AutonomyRole,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default)]
    pub running: bool,
    #[serde(default)]
    pub pending_events: usize,
    #[serde(default)]
    pub consecutive_failures: u32,
}

/// Read-only management snapshot of one AutonomyAgent: lifecycle status,
/// shared state summary, three session ids/record refs, latest execution
/// summary and scheduling timestamps. It never includes the controller journal.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AutonomyManagementView {
    pub contract_version: u32,
    pub agent_id: String,
    pub status: AutonomyStatus,
    pub goal: String,
    pub rules: Vec<String>,
    pub plan: Vec<String>,
    pub interaction_summary: String,
    /// Latest execution status/directive/result/error/blocked/attempts.
    pub execution: ExecutionState,
    /// The three role session ids.
    pub sessions: RoleSessions,
    /// One read-only record reference per role (interaction/thinking/execution).
    pub session_records: Vec<AutonomySessionRecordRef>,
    /// Per-role single-flight/pending/failure snapshot.
    pub role_statuses: Vec<AutonomyRoleStatusView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_think_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_activity_at: Option<String>,
    pub revision: u64,
    pub updated_at: String,
}

/// Request to set/update goal, rules and (optionally) the interaction summary.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateAutonomyRequirementsRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub goal: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rules: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interaction_summary: Option<String>,
    /// Optional optimistic concurrency guard for future routes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_revision: Option<u64>,
}

/// Response after applying a requirements update.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateAutonomyRequirementsResponse {
    pub agent: AutonomyManagementView,
}

/// Lifecycle action accepted by the management control contract.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AutonomyControlAction {
    Pause,
    Resume,
    Stop,
}

impl AutonomyControlAction {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pause => "pause",
            Self::Resume => "resume",
            Self::Stop => "stop",
        }
    }
}

/// Request to pause, resume or stop an autonomy agent. `stopSubagents` only
/// applies to `stop` and defaults to true.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ControlAutonomyAgentRequest {
    pub action: AutonomyControlAction,
    #[serde(default = "default_true")]
    pub stop_subagents: bool,
}

impl ControlAutonomyAgentRequest {
    pub fn new(action: AutonomyControlAction) -> Self {
        Self {
            action,
            stop_subagents: true,
        }
    }

    pub fn with_stop_subagents(mut self, stop_subagents: bool) -> Self {
        self.stop_subagents = stop_subagents;
        self
    }
}

/// Response after a lifecycle control action.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ControlAutonomyAgentResponse {
    pub agent_id: String,
    pub status: AutonomyStatus,
    pub revision: u64,
    pub updated_at: String,
}

/// Normalized external input sent to the interaction session. Kept as a type
/// alias so the API accepts the canonical [`AutonomyInput`] shape directly
/// (`messageId` idempotency key, optional text/payload/metadata).
pub type SendAutonomyInputRequest = AutonomyInput;

/// Response for a normalized input submission. `duplicate=true` means
/// `messageId` was already accepted and no second event was queued.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SendAutonomyInputResponse {
    pub message_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event_id: Option<String>,
    pub accepted: bool,
    pub duplicate: bool,
}

impl SendAutonomyInputResponse {
    pub fn accepted(message_id: impl Into<String>, event_id: impl Into<String>) -> Self {
        Self {
            message_id: message_id.into(),
            event_id: Some(event_id.into()),
            accepted: true,
            duplicate: false,
        }
    }

    pub fn duplicate(message_id: impl Into<String>) -> Self {
        Self {
            message_id: message_id.into(),
            event_id: None,
            accepted: false,
            duplicate: true,
        }
    }
}

/// Query contract for reading one role session's transcript records. This is
/// read-only and never returns the controller journal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AutonomySessionRecordsQuery {
    pub role: AutonomyRole,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after_entry_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

/// Response envelope for a session record query. `entries` carries v3 JSONL
/// entries (message/custom/etc.) sliced by the query; `next_after_entry_id`
/// is set when more entries remain.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AutonomySessionRecordsResponse {
    pub agent_id: String,
    pub role: AutonomyRole,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    pub record_locator: String,
    #[serde(default)]
    pub entries: Vec<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_after_entry_id: Option<String>,
    #[serde(default)]
    pub truncated: bool,
    #[serde(default)]
    pub read_only: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn create_request_serializes_camel_case_and_accepts_documented_aliases() {
        let mut request = CreateAutonomyAgentRequest::new("agent-1");
        request.cwd = Some("/tmp/project".into());
        request.model = Some("model-row-1".into());
        request.thinking_level = Some("high".into());
        request.goal = Some("Ship autonomy".into());
        request.rules = vec!["rule-1".into()];

        let value = serde_json::to_value(&request).unwrap();
        assert_eq!(value["agentId"], "agent-1");
        assert_eq!(value["cwd"], "/tmp/project");
        assert_eq!(value["model"], "model-row-1");
        assert_eq!(value["thinkingLevel"], "high");
        assert_eq!(value["goal"], "Ship autonomy");
        assert_eq!(value["rules"][0], "rule-1");
        assert_eq!(
            serde_json::from_value::<CreateAutonomyAgentRequest>(value).unwrap(),
            request
        );

        let aliased: CreateAutonomyAgentRequest = serde_json::from_value(json!({
            "id": "agent-2",
            "cwd": "/tmp/other",
            "modelRowId": "row-2",
            "thinking": "low",
            "executionThinkingLevel": "medium"
        }))
        .unwrap();
        assert_eq!(aliased.agent_id, "agent-2");
        assert_eq!(aliased.model.as_deref(), Some("row-2"));
        assert_eq!(aliased.thinking_level.as_deref(), Some("low"));
        assert_eq!(aliased.execution_thinking_level.as_deref(), Some("medium"));
    }

    #[test]
    fn requirements_control_and_input_contracts_roundtrip() {
        let update = UpdateAutonomyRequirementsRequest {
            goal: Some("Goal".into()),
            rules: Some(vec!["r1".into(), "r2".into()]),
            interaction_summary: Some("summary".into()),
            expected_revision: Some(3),
        };
        let value = serde_json::to_value(&update).unwrap();
        assert_eq!(value["interactionSummary"], "summary");
        assert_eq!(value["expectedRevision"], 3);
        assert_eq!(
            serde_json::from_value::<UpdateAutonomyRequirementsRequest>(value).unwrap(),
            update
        );

        let control: ControlAutonomyAgentRequest =
            serde_json::from_value(json!({"action": "stop", "stopSubagents": false})).unwrap();
        assert_eq!(control.action, AutonomyControlAction::Stop);
        assert!(!control.stop_subagents);
        let defaulted: ControlAutonomyAgentRequest =
            serde_json::from_value(json!({"action": "pause"})).unwrap();
        assert!(defaulted.stop_subagents);
        assert_eq!(
            serde_json::to_value(ControlAutonomyAgentRequest::new(
                AutonomyControlAction::Resume
            ))
            .unwrap()["action"],
            "resume"
        );

        let input: SendAutonomyInputRequest = serde_json::from_value(json!({
            "messageId": "msg-1",
            "conversationId": "conv-1",
            "sender": "user-1",
            "text": "hello",
            "payload": {"kind": "email"},
            "metadata": {"source": "adapter"}
        }))
        .unwrap();
        assert_eq!(input.message_id, "msg-1");
        assert_eq!(input.conversation_id.as_deref(), Some("conv-1"));
        assert_eq!(
            serde_json::to_value(&input).unwrap()["messageId"],
            "msg-1"
        );

        let accepted = SendAutonomyInputResponse::accepted("msg-1", "evt-1");
        let value = serde_json::to_value(&accepted).unwrap();
        assert_eq!(value["messageId"], "msg-1");
        assert_eq!(value["eventId"], "evt-1");
        assert_eq!(value["accepted"], true);
        assert_eq!(value["duplicate"], false);
        let duplicate = SendAutonomyInputResponse::duplicate("msg-1");
        assert!(duplicate.duplicate && !duplicate.accepted);
        assert_eq!(
            serde_json::from_value::<SendAutonomyInputResponse>(value).unwrap(),
            accepted
        );
    }

    #[test]
    fn session_records_management_view_and_error_shapes_are_camel_case() {
        let query = AutonomySessionRecordsQuery {
            role: AutonomyRole::Execution,
            after_entry_id: Some("entry-1".into()),
            limit: Some(50),
        };
        let value = serde_json::to_value(&query).unwrap();
        assert_eq!(value["role"], "execution");
        assert_eq!(value["afterEntryId"], "entry-1");
        assert_eq!(value["limit"], 50);

        let record_ref = AutonomySessionRecordRef {
            role: AutonomyRole::Thinking,
            session_id: Some("session-think".into()),
            path: Some("/tmp/session-think.jsonl".into()),
            record_locator: "session:session-think".into(),
            read_only: true,
        };
        let value = serde_json::to_value(&record_ref).unwrap();
        assert_eq!(value["sessionId"], "session-think");
        assert_eq!(value["recordLocator"], "session:session-think");
        assert_eq!(value["readOnly"], true);
        assert_eq!(
            serde_json::from_value::<AutonomySessionRecordRef>(value).unwrap(),
            record_ref
        );

        let response = AutonomySessionRecordsResponse {
            agent_id: "agent-1".into(),
            role: AutonomyRole::Execution,
            session_id: Some("session-exec".into()),
            path: Some("/tmp/session-exec.jsonl".into()),
            record_locator: "session:session-exec".into(),
            entries: vec![json!({"type": "message"})],
            next_after_entry_id: None,
            truncated: false,
            read_only: true,
        };
        let value = serde_json::to_value(&response).unwrap();
        assert_eq!(value["agentId"], "agent-1");
        assert_eq!(value["nextAfterEntryId"], Value::Null);
        assert_eq!(
            serde_json::from_value::<AutonomySessionRecordsResponse>(value).unwrap(),
            response
        );

        let error = AutonomyManagementErrorResponse::revision_conflict(1, 2);
        let value = serde_json::to_value(&error).unwrap();
        assert_eq!(value["code"], "revision_conflict");
        assert_eq!(value["details"]["expectedRevision"], 1);
        assert_eq!(value["details"]["currentRevision"], 2);
        assert!(AutonomyManagementErrorResponse::not_found("x")
            .message
            .contains("x"));
        assert_eq!(
            AutonomyManagementErrorResponse::invalid_argument("bad").code,
            "invalid_argument"
        );
    }
}
