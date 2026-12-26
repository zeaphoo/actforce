//! Structured events routed by the autonomy controller between role sessions
//! and external input/control entry points.
//!
//! Events are JSON-friendly and carry a unique `event_id` used for idempotent
//! delivery. Payloads are expected to contain structured summaries/instructions
//! rather than raw logs; full transcripts stay inside each role session.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::state::{now_iso, AutonomyRole};

/// Event kinds understood by the controller.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AutonomyEventKind {
    #[serde(rename = "input.message")]
    InputMessage,
    #[serde(rename = "requirement.updated")]
    RequirementUpdated,
    #[serde(rename = "plan.updated")]
    PlanUpdated,
    #[serde(rename = "execution.directive")]
    ExecutionDirective,
    #[serde(rename = "execution.result")]
    ExecutionResult,
    #[serde(rename = "thinking.timer")]
    ThinkingTimer,
    #[serde(rename = "notification.requested")]
    NotificationRequested,
    #[serde(rename = "control.pause")]
    ControlPause,
    #[serde(rename = "control.resume")]
    ControlResume,
    #[serde(rename = "control.stop")]
    ControlStop,
}

impl AutonomyEventKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::InputMessage => "input.message",
            Self::RequirementUpdated => "requirement.updated",
            Self::PlanUpdated => "plan.updated",
            Self::ExecutionDirective => "execution.directive",
            Self::ExecutionResult => "execution.result",
            Self::ThinkingTimer => "thinking.timer",
            Self::NotificationRequested => "notification.requested",
            Self::ControlPause => "control.pause",
            Self::ControlResume => "control.resume",
            Self::ControlStop => "control.stop",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim() {
            "input.message" => Some(Self::InputMessage),
            "requirement.updated" => Some(Self::RequirementUpdated),
            "plan.updated" => Some(Self::PlanUpdated),
            "execution.directive" => Some(Self::ExecutionDirective),
            "execution.result" => Some(Self::ExecutionResult),
            "thinking.timer" => Some(Self::ThinkingTimer),
            "notification.requested" => Some(Self::NotificationRequested),
            "control.pause" => Some(Self::ControlPause),
            "control.resume" => Some(Self::ControlResume),
            "control.stop" => Some(Self::ControlStop),
            _ => None,
        }
    }

    /// Default destination role for role-targeted events. `plan.updated` is
    /// recorded only and control events are handled by the controller.
    pub fn default_target(self) -> Option<AutonomyRole> {
        match self {
            Self::InputMessage | Self::NotificationRequested => Some(AutonomyRole::Interaction),
            Self::RequirementUpdated | Self::ExecutionResult | Self::ThinkingTimer => {
                Some(AutonomyRole::Thinking)
            }
            Self::ExecutionDirective => Some(AutonomyRole::Execution),
            Self::PlanUpdated
            | Self::ControlPause
            | Self::ControlResume
            | Self::ControlStop => None,
        }
    }
}

impl std::fmt::Display for AutonomyEventKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One routed event. `source` is a free-form origin (`input`, a role name,
/// `controller`, ...), `target` is the intended role when applicable.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AutonomyEvent {
    pub event_id: String,
    pub kind: AutonomyEventKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<AutonomyRole>,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub payload: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_at: Option<String>,
}

impl AutonomyEvent {
    /// Create an event with a generated unique id and default target.
    pub fn new(
        kind: AutonomyEventKind,
        source: impl Into<String>,
        summary: impl Into<String>,
    ) -> Self {
        Self {
            event_id: new_event_id(),
            kind,
            source: Some(source.into()),
            target: kind.default_target(),
            summary: summary.into(),
            payload: Value::Null,
            created_at: Some(now_iso()),
        }
    }

    pub fn input_message(source: impl Into<String>, summary: impl Into<String>) -> Self {
        Self::new(AutonomyEventKind::InputMessage, source, summary)
    }

    pub fn requirement_updated(source: impl Into<String>, summary: impl Into<String>) -> Self {
        Self::new(AutonomyEventKind::RequirementUpdated, source, summary)
    }

    pub fn plan_updated(source: impl Into<String>, summary: impl Into<String>) -> Self {
        Self::new(AutonomyEventKind::PlanUpdated, source, summary)
    }

    pub fn execution_directive(source: impl Into<String>, summary: impl Into<String>) -> Self {
        Self::new(AutonomyEventKind::ExecutionDirective, source, summary)
    }

    pub fn execution_result(source: impl Into<String>, summary: impl Into<String>) -> Self {
        Self::new(AutonomyEventKind::ExecutionResult, source, summary)
    }

    pub fn thinking_timer(source: impl Into<String>, summary: impl Into<String>) -> Self {
        Self::new(AutonomyEventKind::ThinkingTimer, source, summary)
    }

    pub fn notification_requested(source: impl Into<String>, summary: impl Into<String>) -> Self {
        Self::new(AutonomyEventKind::NotificationRequested, source, summary)
    }

    pub fn control_pause(source: impl Into<String>, summary: impl Into<String>) -> Self {
        Self::new(AutonomyEventKind::ControlPause, source, summary)
    }

    pub fn control_resume(source: impl Into<String>, summary: impl Into<String>) -> Self {
        Self::new(AutonomyEventKind::ControlResume, source, summary)
    }

    pub fn control_stop(source: impl Into<String>, summary: impl Into<String>) -> Self {
        Self::new(AutonomyEventKind::ControlStop, source, summary)
    }

    pub fn with_id(mut self, event_id: impl Into<String>) -> Self {
        self.event_id = event_id.into();
        self
    }

    pub fn with_payload(mut self, payload: Value) -> Self {
        self.payload = payload;
        self
    }

    pub fn with_target(mut self, target: AutonomyRole) -> Self {
        self.target = Some(target);
        self
    }

    /// Destination role for routing, preferring an explicit target when set.
    pub fn resolved_target(&self) -> Option<AutonomyRole> {
        self.target.or_else(|| self.kind.default_target())
    }
}

/// Generate a unique event id.
pub fn new_event_id() -> String {
    format!("evt_{}", uuid::Uuid::new_v4())
}
