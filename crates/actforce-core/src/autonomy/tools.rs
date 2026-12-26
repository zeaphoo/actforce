//! Role-scoped autonomy tools exposed only inside autonomy role sessions.
//!
//! Every tool binds `(agent_id, role)` and reaches the controller via a
//! `Weak<AutonomyController>` to avoid an ownership cycle. State writes go
//! through [`AutonomyController::apply_role_update`], so the store's
//! field-level permissions and revision checks are the single enforcement
//! point; controller/queue side effects only happen after a successful write.

use std::sync::{Arc, Weak};

use async_trait::async_trait;
use quickpi_agent::agent_tool::AgentTool;
use quickpi_agent::error::AgentError;
use quickpi_agent::types::AgentToolResult;
use quickpi_ai::types::{Schema, Tool};
use quickpi_harness::types::{HarnessTool, ToolReplay};
use serde_json::{json, Map, Value};
use tokio_util::sync::CancellationToken;

use super::controller::{AutonomyController, AutonomyControllerError};
use super::events::AutonomyEvent;
use super::roles::{
    AUTONOMY_CONTROL_TOOL, AUTONOMY_REQUEST_NOTIFICATION_TOOL, AUTONOMY_STATE_READ_TOOL,
    AUTONOMY_STATE_UPDATE_TOOL,
};
use super::state::{AutonomyPatch, AutonomyRole, ExecutionStatus};

struct AutonomyToolBase {
    agent_id: String,
    role: AutonomyRole,
    controller: Weak<AutonomyController>,
}

impl AutonomyToolBase {
    fn controller(&self) -> Result<Arc<AutonomyController>, AgentError> {
        self.controller
            .upgrade()
            .ok_or_else(|| AgentError::tool("the autonomy controller is unavailable"))
    }

    fn map_error(error: AutonomyControllerError) -> AgentError {
        AgentError::tool(error.to_string())
    }
}

fn state_schema(name: &str, description: &str, parameters: Value) -> Tool {
    Tool {
        name: name.to_string(),
        description: description.to_string(),
        parameters: Schema::new(parameters),
        constrained_sampling: None,
    }
}

struct StateReadTool {
    schema: Tool,
    base: AutonomyToolBase,
}

impl StateReadTool {
    fn new(base: AutonomyToolBase) -> Self {
        Self {
            schema: state_schema(
                AUTONOMY_STATE_READ_TOOL,
                "Read the autonomy agent's concise shared state (goal, rules, plan, execution summary, interaction summary, status, scheduling). Raw role transcripts/logs are not included.",
                json!({
                    "type": "object",
                    "properties": {},
                    "additionalProperties": false
                }),
            ),
            base,
        }
    }
}

#[async_trait]
impl AgentTool for StateReadTool {
    fn schema(&self) -> &Tool {
        &self.schema
    }

    fn label(&self) -> &str {
        AUTONOMY_STATE_READ_TOOL
    }

    async fn execute(
        &self,
        _tool_call_id: &str,
        _params: Value,
        _signal: CancellationToken,
        _on_update: Arc<dyn Fn(quickpi_agent::types::ToolResultPartial) + Send + Sync>,
    ) -> Result<AgentToolResult, AgentError> {
        let controller = self.base.controller()?;
        let state = controller
            .state(&self.base.agent_id)
            .map_err(AutonomyToolBase::map_error)?;
        let payload = json!({
            "agentId": self.base.agent_id,
            "role": self.base.role.as_str(),
            "state": state,
        });
        let text = serde_json::to_string_pretty(&payload)
            .map_err(|error| AgentError::tool(error.to_string()))?;
        Ok(AgentToolResult::text(text))
    }
}

struct StateUpdateTool {
    schema: Tool,
    base: AutonomyToolBase,
}

impl StateUpdateTool {
    fn new(base: AutonomyToolBase) -> Self {
        Self {
            schema: state_schema(
                AUTONOMY_STATE_UPDATE_TOOL,
                "Update allowed fields of the shared autonomy state. Role permissions are enforced: interaction writes goal/rules/interactionSummary; thinking writes plan and execution.directive; execution writes execution.status/result/error/blocked/blockedReason/attempts. Unauthorized fields return an error and leave state unchanged.",
                json!({
                    "type": "object",
                    "properties": {
                        "goal": { "type": "string" },
                        "rules": { "type": "array", "items": { "type": "string" } },
                        "interactionSummary": { "type": "string", "description": "Alias: interaction_summary" },
                        "plan": { "type": "array", "items": { "type": "string" } },
                        "execution": {
                            "type": "object",
                            "properties": {
                                "directive": { "type": "string" },
                                "status": {
                                    "type": "string",
                                    "enum": ["idle", "pending", "running", "completed", "failed", "blocked"]
                                },
                                "result": { "type": "string" },
                                "error": { "type": "string" },
                                "blocked": { "type": "boolean" },
                                "blockedReason": { "type": "string", "description": "Alias: blocked_reason" },
                                "attempts": { "type": "integer", "minimum": 0 }
                            }
                        }
                    }
                }),
            ),
            base,
        }
    }
}

#[async_trait]
impl AgentTool for StateUpdateTool {
    fn schema(&self) -> &Tool {
        &self.schema
    }

    fn label(&self) -> &str {
        AUTONOMY_STATE_UPDATE_TOOL
    }

    async fn execute(
        &self,
        _tool_call_id: &str,
        params: Value,
        _signal: CancellationToken,
        _on_update: Arc<dyn Fn(quickpi_agent::types::ToolResultPartial) + Send + Sync>,
    ) -> Result<AgentToolResult, AgentError> {
        let controller = self.base.controller()?;
        let normalized = normalize_patch_params(params)?;
        let patch: AutonomyPatch = serde_json::from_value(normalized)
            .map_err(|error| AgentError::tool(format!("invalid autonomy state update: {error}")))?;
        if patch_is_empty(&patch) {
            return Err(AgentError::tool(
                "at least one state field is required for autonomy_state_update",
            ));
        }
        let state = controller
            .apply_role_update(&self.base.agent_id, self.base.role, patch)
            .map_err(AutonomyToolBase::map_error)?;
        let payload = json!({
            "agentId": self.base.agent_id,
            "role": self.base.role.as_str(),
            "updated": true,
            "state": state,
        });
        let text = serde_json::to_string_pretty(&payload)
            .map_err(|error| AgentError::tool(error.to_string()))?;
        Ok(AgentToolResult::text(text))
    }
}

struct RequestNotificationTool {
    schema: Tool,
    base: AutonomyToolBase,
}

impl RequestNotificationTool {
    fn new(base: AutonomyToolBase) -> Self {
        Self {
            schema: state_schema(
                AUTONOMY_REQUEST_NOTIFICATION_TOOL,
                "Request that the interaction session surfaces a concise notification to the user/external channel. The summary is routed to the interaction queue; this tool does not send messages directly.",
                json!({
                    "type": "object",
                    "properties": {
                        "summary": {
                            "type": "string",
                            "description": "Concise user-facing notification summary."
                        },
                        "payload": {
                            "type": "object",
                            "description": "Optional structured details for the interaction session."
                        }
                    },
                    "required": ["summary"]
                }),
            ),
            base,
        }
    }
}

#[async_trait]
impl AgentTool for RequestNotificationTool {
    fn schema(&self) -> &Tool {
        &self.schema
    }

    fn label(&self) -> &str {
        AUTONOMY_REQUEST_NOTIFICATION_TOOL
    }

    async fn execute(
        &self,
        _tool_call_id: &str,
        params: Value,
        _signal: CancellationToken,
        _on_update: Arc<dyn Fn(quickpi_agent::types::ToolResultPartial) + Send + Sync>,
    ) -> Result<AgentToolResult, AgentError> {
        let controller = self.base.controller()?;
        let summary = params
            .get("summary")
            .or_else(|| params.get("message"))
            .or_else(|| params.get("content"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .ok_or_else(|| AgentError::tool("summary is required"))?;
        let payload = params.get("payload").cloned().unwrap_or(Value::Null);
        let mut event = AutonomyEvent::notification_requested(self.base.role.as_str(), summary)
            .with_payload(payload);
        if let Some(event_id) = params
            .get("eventId")
            .or_else(|| params.get("event_id"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            event = event.with_id(event_id);
        }
        let outcome = controller
            .route_event(&self.base.agent_id, event.clone())
            .map_err(AutonomyToolBase::map_error)?;
        Ok(AgentToolResult::text(
            json!({
                "eventId": event.event_id,
                "kind": event.kind.as_str(),
                "outcome": format!("{outcome:?}"),
            })
            .to_string(),
        ))
    }
}

struct ControlTool {
    schema: Tool,
    base: AutonomyToolBase,
}

impl ControlTool {
    fn new(base: AutonomyToolBase) -> Self {
        Self {
            schema: state_schema(
                AUTONOMY_CONTROL_TOOL,
                "Request a lifecycle control action for this autonomy agent: pause, resume or stop. Updates the shared status via the controller.",
                json!({
                    "type": "object",
                    "properties": {
                        "action": {
                            "type": "string",
                            "enum": ["pause", "resume", "stop"]
                        }
                    },
                    "required": ["action"]
                }),
            ),
            base,
        }
    }
}

#[async_trait]
impl AgentTool for ControlTool {
    fn schema(&self) -> &Tool {
        &self.schema
    }

    fn label(&self) -> &str {
        AUTONOMY_CONTROL_TOOL
    }

    async fn execute(
        &self,
        _tool_call_id: &str,
        params: Value,
        _signal: CancellationToken,
        _on_update: Arc<dyn Fn(quickpi_agent::types::ToolResultPartial) + Send + Sync>,
    ) -> Result<AgentToolResult, AgentError> {
        let controller = self.base.controller()?;
        if !controller.interaction_control_allowed(&self.base.agent_id) {
            return Err(AgentError::tool(
                "permission denied: current chat sender is not allowed to control this agent",
            ));
        }
        let action = params
            .get("action")
            .or_else(|| params.get("command"))
            .or_else(|| params.get("status"))
            .and_then(Value::as_str)
            .map(|value| value.trim().to_ascii_lowercase())
            .ok_or_else(|| AgentError::tool("action is required (pause, resume or stop)"))?;
        let event = match action.as_str() {
            "pause" => AutonomyEvent::control_pause(self.base.role.as_str(), "pause requested"),
            "resume" => AutonomyEvent::control_resume(self.base.role.as_str(), "resume requested"),
            "stop" => AutonomyEvent::control_stop(self.base.role.as_str(), "stop requested"),
            other => {
                return Err(AgentError::tool(format!(
                    "unsupported control action: {other} (expected pause, resume or stop)"
                )))
            }
        };
        let outcome = controller
            .route_event(&self.base.agent_id, event)
            .map_err(AutonomyToolBase::map_error)?;
        let state = controller
            .state(&self.base.agent_id)
            .map_err(AutonomyToolBase::map_error)?;
        Ok(AgentToolResult::text(
            json!({
                "action": action,
                "status": state.status.as_str(),
                "outcome": format!("{outcome:?}"),
            })
            .to_string(),
        ))
    }
}

/// Build the autonomy tools available to one role session.
pub fn harness_tools(
    role: AutonomyRole,
    agent_id: impl Into<String>,
    controller: Weak<AutonomyController>,
) -> Vec<HarnessTool> {
    let agent_id = agent_id.into();
    let base = || AutonomyToolBase {
        agent_id: agent_id.clone(),
        role,
        controller: controller.clone(),
    };
    let mut tools = Vec::new();
    tools.push(
        HarnessTool::new(Arc::new(StateReadTool::new(base())))
            .with_replay(ToolReplay::Safe),
    );
    tools.push(HarnessTool::new(Arc::new(StateUpdateTool::new(base()))));
    tools.push(HarnessTool::new(Arc::new(RequestNotificationTool::new(
        base(),
    ))));
    if role == AutonomyRole::Interaction {
        tools.push(HarnessTool::new(Arc::new(ControlTool::new(base()))));
    }
    tools
}

fn patch_is_empty(patch: &AutonomyPatch) -> bool {
    patch.goal.is_none()
        && patch.rules.is_none()
        && patch.interaction_summary.is_none()
        && patch.plan.is_none()
        && patch.execution.is_none()
        && patch.status.is_none()
        && patch.sessions.is_none()
        && patch.next_think_at.is_none()
        && patch.last_activity_at.is_none()
        && patch.revision.is_none()
        && patch.updated_at.is_none()
}

fn normalize_patch_params(params: Value) -> Result<Value, AgentError> {
    let Some(object) = params.as_object() else {
        return Err(AgentError::tool(
            "autonomy_state_update expects a JSON object",
        ));
    };
    let mut out = Map::new();
    for (key, value) in object {
        let normalized_key = match key.as_str() {
            "interaction_summary" => "interactionSummary",
            "next_think_at" => "nextThinkAt",
            "last_activity_at" => "lastActivityAt",
            "updated_at" => "updatedAt",
            other => other,
        };
        let normalized_value = if normalized_key == "execution" {
            normalize_execution_params(value)?
        } else {
            value.clone()
        };
        out.insert(normalized_key.to_string(), normalized_value);
    }
    Ok(Value::Object(out))
}

fn normalize_execution_params(value: &Value) -> Result<Value, AgentError> {
    let Some(object) = value.as_object() else {
        return Err(AgentError::tool(
            "execution must be an object of execution fields",
        ));
    };
    let mut out = Map::new();
    for (key, value) in object {
        let normalized_key = match key.as_str() {
            "blocked_reason" => "blockedReason",
            other => other,
        };
        if normalized_key == "status" {
            if let Some(raw) = value.as_str() {
                let normalized_status = raw.trim().to_ascii_lowercase();
                let parsed = match normalized_status.as_str() {
                    "idle" => Some(ExecutionStatus::Idle),
                    "pending" => Some(ExecutionStatus::Pending),
                    "running" => Some(ExecutionStatus::Running),
                    "completed" => Some(ExecutionStatus::Completed),
                    "failed" => Some(ExecutionStatus::Failed),
                    "blocked" => Some(ExecutionStatus::Blocked),
                    _ => None,
                };
                if parsed.is_none() {
                    return Err(AgentError::tool(format!(
                        "invalid execution status: {raw}"
                    )));
                }
            }
        }
        out.insert(normalized_key.to_string(), value.clone());
    }
    Ok(Value::Object(out))
}
