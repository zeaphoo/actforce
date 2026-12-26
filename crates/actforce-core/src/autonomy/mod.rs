//! Autonomy agent data model, persistent shared state, role sessions,
//! controller, event routing and role-scoped tools.
//!
//! An [`AutonomyAgent`] owns a persisted [`AutonomyState`] shared by its
//! interaction, thinking and execution sessions. [`AutonomyStateStore`] writes
//! one JSON document per agent under `<root>/agents/<agent_id>.json` with
//! atomic rename and optimistic revision checks.
//!
//! [`AutonomyController`] creates the three independent QuickPI sessions,
//! injects role prompts/concise shared state/trigger events on wake, runs one
//! turn per role at a time with per-role queues, and routes structured
//! [`AutonomyEvent`]s between roles.
//!
//! Role write boundaries (enforced by [`AutonomyState::apply_update`] and the
//! store helpers):
//!
//! * Interaction: `goal`, `rules`, `interaction_summary`.
//! * Thinking: `plan`, `execution.directive`.
//! * Execution: `execution.status`, `execution.result`, `execution.error`,
//!   `execution.blocked`, `execution.blocked_reason`, `execution.attempts`.
//! * Controller: all fields, including `status`, `sessions`, scheduling
//!   (`next_think_at`, `last_activity_at`) and explicit monotonic `revision` /
//!   `updated_at` overrides. By default every write bumps `revision` by one and
//!   refreshes `updated_at`.

pub mod adapters;
pub mod contract;
pub mod controller;
pub mod events;
pub mod journal;
pub mod roles;
pub mod state;
pub mod store;
pub mod tools;

pub use adapters::{
    AutonomyInput, AutonomyInputAdapter, InputAdapter, OutboundKind, OutboundMessage, OutputAdapter,
};
pub use contract::{
    AutonomyControlAction, AutonomyManagementErrorResponse, AutonomyManagementView,
    AutonomyRoleStatusView, AutonomySessionRecordRef, AutonomySessionRecordsQuery,
    AutonomySessionRecordsResponse, ControlAutonomyAgentRequest, ControlAutonomyAgentResponse,
    CreateAutonomyAgentRequest, CreateAutonomyAgentResponse, SendAutonomyInputRequest,
    SendAutonomyInputResponse, UpdateAutonomyRequirementsRequest,
    UpdateAutonomyRequirementsResponse, AUTONOMY_MANAGEMENT_CONTRACT_VERSION,
};
pub use controller::{
    AutonomyAgentOptions, AutonomyController, AutonomyControllerConfig, AutonomyControllerError,
    AutonomyExecutionObserver, AutonomySchedulerHandle, AutonomyStateObserver,
    ExecutionRunFinished, ExecutionRunStarted, ReceiveOutcome, RoleDispatchMode, RoleRunner,
    RoleTurn, RouteOutcome, SessionRoleRunner, TickOutcome,
};
pub use events::{new_event_id, AutonomyEvent, AutonomyEventKind};
pub use journal::{
    AutonomyControllerJournal, CONTROLLER_JOURNAL_VERSION, MAX_JOURNAL_ACCEPTED_MESSAGE_IDS,
    MAX_JOURNAL_PROCESSED_EVENT_IDS,
};
pub use roles::{
    role_allowed_tools, role_system_prompt, AUTONOMY_CONTROL_TOOL,
    AUTONOMY_REQUEST_NOTIFICATION_TOOL, AUTONOMY_STATE_READ_TOOL, AUTONOMY_STATE_UPDATE_TOOL,
    AUTONOMY_TOOL_NAMES, AUTONOMY_OPTIONS_CUSTOM_TYPE,
};
pub use state::{
    now_iso, AutonomyActor, AutonomyAgent, AutonomyError, AutonomyPatch, AutonomyRole,
    AutonomyState, AutonomyStatus, ExecutionPatch, ExecutionState, ExecutionStatus, RoleSessions,
};
pub use store::AutonomyStateStore;
