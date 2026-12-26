//! Autonomy controller: owns the three role sessions of each autonomy agent,
//! routes events between them, persists shared state through
//! [`AutonomyStateStore`] and runs one turn per role at a time.
//!
//! Concurrency model (batch 2):
//! * every role has its own queue + `running` flag guarded by one mutex;
//! * enqueueing an event and claiming the right to drain happen atomically;
//! * draining clears `running` only while the queue is confirmed empty, so an
//!   enqueue racing with the end of a turn either sees `running = true` (and is
//!   picked up by the current drain loop) or spawns a fresh drain;
//! * the three roles drain concurrently on independent tokio tasks.
//!
//! Event routing and the send primitive are intentionally isolated so later
//! batches can add follow-up/steer adjustments, scheduling/backoff and full
//! lifecycle recovery without changing the shared-state model.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, SecondsFormat, Utc};
use parking_lot::{Mutex, RwLock};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use thiserror::Error;
use tokio_util::sync::CancellationToken;

use crate::agent_features::SubagentController;
use crate::agent_runtime::{AgentRegistry, RuntimeError, SessionRuntime};
use super::adapters::{
    AutonomyInput, AutonomyInputAdapter, OutboundMessage, OutputAdapter,
};
use super::contract::{
    AutonomyManagementView, AutonomyRoleStatusView, AutonomySessionRecordRef,
    AUTONOMY_MANAGEMENT_CONTRACT_VERSION,
};
use super::events::{AutonomyEvent, AutonomyEventKind};
use super::journal::{
    push_bounded_id, remove_id, AutonomyControllerJournal, CONTROLLER_JOURNAL_VERSION,
    MAX_JOURNAL_ACCEPTED_MESSAGE_IDS, MAX_JOURNAL_PROCESSED_EVENT_IDS,
};
use super::roles;
use super::state::{
    now_iso, AutonomyActor, AutonomyError, AutonomyPatch, AutonomyRole, AutonomyState,
    AutonomyStatus, ExecutionPatch, ExecutionState, ExecutionStatus, RoleSessions,
};
use super::store::AutonomyStateStore;

const STATE_UPDATE_RETRY_ATTEMPTS: usize = 16;
const DEFAULT_TURN_TIMEOUT: Duration = Duration::from_secs(120);
const DEFAULT_THINKING_MIN_INTERVAL: Duration = Duration::from_secs(30);
const DEFAULT_THINKING_MAX_INTERVAL: Duration = Duration::from_secs(10 * 60);
const DEFAULT_EVENT_BATCH_WINDOW: Duration = Duration::from_millis(20);
const DEFAULT_EVENT_QUEUE_CAPACITY: usize = 256;
const DEFAULT_MAX_EVENTS_PER_TURN: usize = 64;
const DEFAULT_MAX_CONSECUTIVE_FAILURES: u32 = 5;
const DEFAULT_SCHEDULER_POLL_INTERVAL: Duration = Duration::from_secs(5);
const DEFAULT_THINKING_BACKOFF_FACTOR: u32 = 2;
const MAX_EXECUTION_SUMMARY_CHARS: usize = 2000;
const MAX_EXECUTION_RUN_SUMMARY_CHARS: usize = 4000;

/// Controller-level error combining state, runtime and session errors.
#[derive(Debug, Error)]
pub enum AutonomyControllerError {
    #[error(transparent)]
    State(#[from] AutonomyError),
    #[error(transparent)]
    Runtime(#[from] RuntimeError),
    #[error("invalid autonomy event: {0}")]
    InvalidEvent(String),
    #[error("autonomy agent is not loaded: {agent_id}")]
    AgentNotLoaded { agent_id: String },
    #[error("autonomy role session is unavailable: agent={agent_id} role={role}")]
    MissingSession { agent_id: String, role: AutonomyRole },
    #[error("autonomy session setup failed: {0}")]
    Session(String),
    #[error("autonomy adapter error: {0}")]
    Adapter(String),
}

/// Controller configuration: working directory, model/thinking selection and
/// role-turn timeout defaults. Values are intentionally optional so tests and
/// future adapters can override only what they need.
#[derive(Debug, Clone)]
pub struct AutonomyControllerConfig {
    /// Default working directory for role sessions. Falls back to the current
    /// process directory when unset.
    pub cwd: Option<String>,
    /// Optional model row id passed to `AgentRegistry::create_session`.
    pub model_row_id: Option<String>,
    /// Shared thinking level for all roles unless a role-specific value is set.
    pub thinking_level: Option<String>,
    pub interaction_thinking_level: Option<String>,
    pub thinking_thinking_level: Option<String>,
    pub execution_thinking_level: Option<String>,
    /// Upper bound for a single role turn wait in the default runner.
    pub turn_timeout: Duration,
    /// Minimum interval between proactive thinking wake-ups when healthy.
    pub thinking_min_interval: Duration,
    /// Upper bound for exponential failure backoff between thinking wake-ups.
    pub thinking_max_interval: Duration,
    /// Multiplier applied per consecutive failure (capped by max interval).
    pub thinking_backoff_factor: u32,
    /// Consecutive thinking/execution failure threshold that auto-pauses the
    /// agent and notifies the interaction role. `0` disables auto-pausing.
    pub max_consecutive_failures: u32,
    /// Short debounce/batch window used to merge queued role events into one
    /// wake prompt.
    pub event_batch_window: Duration,
    /// Maximum number of pending events per role queue; oldest events are
    /// dropped with a warning when exceeded.
    pub event_queue_capacity: usize,
    /// Maximum events drained into a single role wake prompt.
    pub max_events_per_turn: usize,
    /// Default poll interval for the optional background scheduler.
    pub scheduler_poll_interval: Duration,
}

impl Default for AutonomyControllerConfig {
    fn default() -> Self {
        Self {
            cwd: None,
            model_row_id: None,
            thinking_level: None,
            interaction_thinking_level: None,
            thinking_thinking_level: None,
            execution_thinking_level: None,
            turn_timeout: DEFAULT_TURN_TIMEOUT,
            thinking_min_interval: DEFAULT_THINKING_MIN_INTERVAL,
            thinking_max_interval: DEFAULT_THINKING_MAX_INTERVAL,
            thinking_backoff_factor: DEFAULT_THINKING_BACKOFF_FACTOR,
            max_consecutive_failures: DEFAULT_MAX_CONSECUTIVE_FAILURES,
            event_batch_window: DEFAULT_EVENT_BATCH_WINDOW,
            event_queue_capacity: DEFAULT_EVENT_QUEUE_CAPACITY,
            max_events_per_turn: DEFAULT_MAX_EVENTS_PER_TURN,
            scheduler_poll_interval: DEFAULT_SCHEDULER_POLL_INTERVAL,
        }
    }
}

impl AutonomyControllerConfig {
    pub fn with_cwd(mut self, cwd: impl Into<String>) -> Self {
        self.cwd = Some(cwd.into());
        self
    }

    pub fn with_model_row(mut self, model_row_id: impl Into<String>) -> Self {
        self.model_row_id = Some(model_row_id.into());
        self
    }

    pub fn with_thinking_level(mut self, level: impl Into<String>) -> Self {
        self.thinking_level = Some(level.into());
        self
    }

    pub fn with_role_thinking_level(
        mut self,
        role: AutonomyRole,
        level: impl Into<String>,
    ) -> Self {
        let level = Some(level.into());
        match role {
            AutonomyRole::Interaction => self.interaction_thinking_level = level,
            AutonomyRole::Thinking => self.thinking_thinking_level = level,
            AutonomyRole::Execution => self.execution_thinking_level = level,
        }
        self
    }

    pub fn with_turn_timeout(mut self, timeout: Duration) -> Self {
        self.turn_timeout = timeout;
        self
    }

    pub fn with_thinking_min_interval(mut self, interval: Duration) -> Self {
        self.thinking_min_interval = interval;
        self
    }

    pub fn with_thinking_max_interval(mut self, interval: Duration) -> Self {
        self.thinking_max_interval = interval;
        self
    }

    pub fn with_thinking_intervals(mut self, min: Duration, max: Duration) -> Self {
        self.thinking_min_interval = min;
        self.thinking_max_interval = max;
        self
    }

    pub fn with_thinking_backoff_factor(mut self, factor: u32) -> Self {
        self.thinking_backoff_factor = factor;
        self
    }

    pub fn with_max_consecutive_failures(mut self, max: u32) -> Self {
        self.max_consecutive_failures = max;
        self
    }

    pub fn with_event_batch_window(mut self, window: Duration) -> Self {
        self.event_batch_window = window;
        self
    }

    pub fn with_event_queue_capacity(mut self, capacity: usize) -> Self {
        self.event_queue_capacity = capacity;
        self
    }

    pub fn with_max_events_per_turn(mut self, max: usize) -> Self {
        self.max_events_per_turn = max;
        self
    }

    pub fn with_scheduler_poll_interval(mut self, interval: Duration) -> Self {
        self.scheduler_poll_interval = interval;
        self
    }

    fn thinking_for(&self, role: AutonomyRole) -> Option<&str> {
        let role_specific = match role {
            AutonomyRole::Interaction => self.interaction_thinking_level.as_deref(),
            AutonomyRole::Thinking => self.thinking_thinking_level.as_deref(),
            AutonomyRole::Execution => self.execution_thinking_level.as_deref(),
        };
        role_specific.or(self.thinking_level.as_deref())
    }

    fn resolved_cwd(&self, override_cwd: Option<&str>) -> String {
        if let Some(cwd) = override_cwd {
            return cwd.to_string();
        }
        if let Some(cwd) = self.cwd.as_deref() {
            return cwd.to_string();
        }
        std::env::current_dir()
            .ok()
            .map(|path| path.to_string_lossy().into_owned())
            .unwrap_or_else(|| ".".to_string())
    }
}

/// Shared per-agent defaults used when creating the three role sessions.
///
/// Channel configuration (`channels.agent`) maps onto this struct. `tools` is
/// a further restriction on top of the role allow-list (it can never grant a
/// role a tool its policy does not allow); `system_prompt` is appended to the
/// role instructions in every wake prompt; `model` overrides the controller's
/// default model row; `max_turns` is persisted as initial session metadata.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct AutonomyAgentOptions {
    pub system_prompt: Option<String>,
    pub tools: Option<Vec<String>>,
    pub model: Option<String>,
    pub max_turns: Option<u32>,
}

/// How a controller turn should be delivered to the role session.
/// Batch 2 only sends `Prompt`; later batches use `FollowUp` / `Steer` for
/// adjustments while an execution turn is already running.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RoleDispatchMode {
    Prompt,
    FollowUp,
    Steer,
}

/// A single role turn handed to a [`RoleRunner`].
#[derive(Clone)]
pub struct RoleTurn {
    pub agent_id: String,
    pub role: AutonomyRole,
    pub session: Arc<SessionRuntime>,
    pub events: Vec<AutonomyEvent>,
    pub prompt: String,
    pub mode: RoleDispatchMode,
}

impl RoleTurn {
    pub fn session_id(&self) -> &str {
        &self.session.id
    }
}

/// Extensible turn runner abstraction. The default runner drives the role's
/// existing `SessionRuntime` through the normal `prompt`/`followUp`/`steer`
/// command semantics; later batches can wrap it with budgets, lifecycle and
/// queue adjustment policies.
#[async_trait]
pub trait RoleRunner: Send + Sync {
    async fn run_turn(&self, turn: RoleTurn) -> Result<(), String>;
}

/// Observer invoked after a successful controller-authoritative state write.
///
/// The callback is synchronous and must stay cheap/non-blocking (for example,
/// it may only schedule an asynchronous low-volume notification). It must never
/// call back into controller state-writing APIs.
pub trait AutonomyStateObserver: Send + Sync {
    fn on_state_update(&self, agent_id: &str, state: &AutonomyState);
}

/// Snapshot delivered when an execution role turn starts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecutionRunStarted {
    pub agent_id: String,
    pub channel_id: Option<String>,
    pub run_id: String,
    pub session_id: String,
    pub directive: String,
    pub started_at: String,
    pub entry_start: usize,
}

/// Snapshot delivered when an execution role turn finishes (any outcome).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecutionRunFinished {
    pub agent_id: String,
    pub channel_id: Option<String>,
    pub run_id: String,
    pub session_id: String,
    pub directive: String,
    pub started_at: String,
    pub entry_start: usize,
    pub entry_end: usize,
    /// One of `succeeded`, `failed`, `aborted`, `interrupted`.
    pub status: String,
    pub summary: String,
    pub error: Option<String>,
    pub finished_at: String,
}

/// Async observer notified before/after every execution role turn. It is
/// isolated from the autonomy state observer and only observes execution runs.
#[async_trait]
pub trait AutonomyExecutionObserver: Send + Sync {
    async fn on_execution_started(&self, run: ExecutionRunStarted);
    async fn on_execution_finished(&self, run: ExecutionRunFinished);
}

/// Default runner: sends commands to the role's QuickPI session and waits for
/// prompt settlement.
pub struct SessionRoleRunner {
    pub timeout: Duration,
}

impl SessionRoleRunner {
    pub fn new(timeout: Duration) -> Self {
        Self { timeout }
    }
}

#[async_trait]
impl RoleRunner for SessionRoleRunner {
    async fn run_turn(&self, turn: RoleTurn) -> Result<(), String> {
        match turn.mode {
            RoleDispatchMode::FollowUp => {
                turn.session
                    .send_command(json!({"type": "followUp", "message": turn.prompt}))
                    .await
                    .map_err(|error| error.message)?;
                return Ok(());
            }
            RoleDispatchMode::Steer => {
                turn.session
                    .send_command(json!({"type": "steer", "message": turn.prompt}))
                    .await
                    .map_err(|error| error.message)?;
                return Ok(());
            }
            RoleDispatchMode::Prompt => {}
        }

        let mut events = turn
            .session
            .subscribe_ensured()
            .await
            .map_err(|error| error.message)?;
        turn.session
            .send_command(json!({"type": "prompt", "message": turn.prompt}))
            .await
            .map_err(|error| error.message)?;

        let deadline = tokio::time::Instant::now() + self.timeout;
        let mut error_message: Option<String> = None;
        let mut aborted = false;
        loop {
            match tokio::time::timeout_at(deadline, events.recv()).await {
                Ok(Ok(event)) => match event.get("type").and_then(|value| value.as_str()) {
                    Some("prompt_error") => {
                        error_message = event
                            .get("errorMessage")
                            .and_then(|value| value.as_str())
                            .map(str::to_owned)
                            .or_else(|| Some("prompt failed".to_string()));
                    }
                    Some("agent_settled") => {
                        if event.get("aborted").and_then(Value::as_bool) == Some(true) {
                            aborted = true;
                        }
                    }
                    Some("prompt_done") => {
                        if event.get("aborted").and_then(Value::as_bool) == Some(true) {
                            aborted = true;
                        }
                        return match error_message {
                            Some(error) => Err(error),
                            None if aborted => Err("role turn aborted".to_string()),
                            None => Ok(()),
                        };
                    }
                    _ => {}
                },
                Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => continue,
                Ok(Err(tokio::sync::broadcast::error::RecvError::Closed)) => {
                    return match error_message {
                        Some(error) => Err(error),
                        None if aborted => Err("role turn aborted".to_string()),
                        None => Ok(()),
                    };
                }
                Err(_) => {
                    if !turn.session.is_running() {
                        return match error_message {
                            Some(error) => Err(error),
                            None if aborted => Err("role turn aborted".to_string()),
                            None => Ok(()),
                        };
                    }
                    let _ = turn
                        .session
                        .send_command(json!({"type": "abort"}))
                        .await;
                    return Err(format!(
                        "role turn timed out after {:?} (agent={}, role={})",
                        self.timeout, turn.agent_id, turn.role
                    ));
                }
            }
        }
    }
}

#[derive(Default)]
struct RoleQueueState {
    events: VecDeque<AutonomyEvent>,
    /// Execution directives delivered as follow-up/steer adjustments to the
    /// currently active execution turn. They count as pending until the turn
    /// finishes, but must not start a second concurrent controller turn.
    adjustments: Vec<AutonomyEvent>,
    /// Batch currently handed to the role runner, persisted so a crash during
    /// a turn does not lose events.
    in_flight: Vec<AutonomyEvent>,
    running: bool,
    active_turn: bool,
    dropped: usize,
}

#[derive(Default)]
struct AgentJournalIds {
    processed_event_ids: Vec<String>,
    accepted_message_ids: Vec<String>,
}

struct RoleSlot {
    role: AutonomyRole,
    state: Mutex<RoleQueueState>,
}

impl RoleSlot {
    fn new(role: AutonomyRole) -> Self {
        Self {
            role,
            state: Mutex::new(RoleQueueState::default()),
        }
    }
}

struct AutonomyAgentHandle {
    agent_id: String,
    options: AutonomyAgentOptions,
    sessions: Mutex<HashMap<AutonomyRole, Arc<SessionRuntime>>>,
    slots: HashMap<AutonomyRole, Arc<RoleSlot>>,
    journal_ids: Mutex<AgentJournalIds>,
}

impl AutonomyAgentHandle {
    fn new(agent_id: impl Into<String>, options: AutonomyAgentOptions) -> Self {
        let mut slots = HashMap::new();
        for role in AutonomyRole::ALL {
            slots.insert(role, Arc::new(RoleSlot::new(role)));
        }
        Self {
            agent_id: agent_id.into(),
            options,
            sessions: Mutex::new(HashMap::new()),
            slots,
            journal_ids: Mutex::new(AgentJournalIds::default()),
        }
    }

    fn slot(&self, role: AutonomyRole) -> Arc<RoleSlot> {
        Arc::clone(&self.slots[&role])
    }

    fn set_session(&self, role: AutonomyRole, runtime: Arc<SessionRuntime>) {
        self.sessions.lock().insert(role, runtime);
    }

    fn session(&self, role: AutonomyRole) -> Option<Arc<SessionRuntime>> {
        self.sessions.lock().get(&role).cloned()
    }
}

/// Result of routing one event through the controller.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RouteOutcome {
    /// Event was appended to the target role queue (it may or may not have
    /// started draining immediately depending on agent status/role state).
    Queued(AutonomyRole),
    /// Event was recorded without waking a role (e.g. `plan.updated`).
    Recorded,
    /// Control event updated the shared lifecycle status.
    ControlApplied(AutonomyStatus),
    /// `event_id` was already processed; no state or queue changed.
    Duplicate,
}

/// Result of accepting normalized external input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReceiveOutcome {
    /// Input was normalized, deduplicated and queued to the interaction role.
    Accepted { event_id: String },
    /// `message_id` was already accepted earlier; no duplicate work was done.
    Duplicate,
}

/// Result of one deterministic scheduler tick for an agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TickOutcome {
    /// No scheduled thinking wake-up was due/eligible.
    NotDue,
    /// The agent is paused/stopped or has no goal, so thinking stays idle.
    Skipped,
    /// A scheduled thinking wake-up event was routed.
    Triggered { event_id: String },
}

/// Optional background scheduler handle. Dropping the handle cancels the task.
pub struct AutonomySchedulerHandle {
    cancel: CancellationToken,
    task: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

impl AutonomySchedulerHandle {
    /// Cancel the background scheduler and wait for the task to stop.
    pub async fn shutdown(&self) {
        self.cancel.cancel();
        let handle = self.task.lock().take();
        if let Some(handle) = handle {
            let _ = handle.await;
        }
    }

    /// Request cancellation without waiting.
    pub fn cancel(&self) {
        self.cancel.cancel();
    }
}

impl Drop for AutonomySchedulerHandle {
    fn drop(&mut self) {
        self.cancel.cancel();
        if let Some(handle) = self.task.lock().take() {
            handle.abort();
        }
    }
}

#[derive(Debug, Clone, Default)]
struct AgentMetrics {
    thinking_failures: u32,
    execution_failures: u32,
    interaction_failures: u32,
}

/// Central coordinator for all autonomy agents registered with one registry.
pub struct AutonomyController {
    registry: Arc<AgentRegistry>,
    store: AutonomyStateStore,
    config: AutonomyControllerConfig,
    runner: Arc<dyn RoleRunner>,
    agents: Mutex<HashMap<String, Arc<AutonomyAgentHandle>>>,
    seen_events: Mutex<HashSet<String>>,
    seen_message_ids: Mutex<HashSet<String>>,
    input_adapter: RwLock<Option<Arc<dyn AutonomyInputAdapter>>>,
    output_adapter: RwLock<Option<Arc<dyn OutputAdapter>>>,
    metrics: Mutex<HashMap<String, AgentMetrics>>,
    journal_lock: Mutex<()>,
    tick_lock: Mutex<()>,
    agent_clocks: Mutex<HashMap<String, DateTime<Utc>>>,
    /// Per-agent proactive thinking interval override (work channel settings).
    /// Absent entries fall back to `config.thinking_min_interval`.
    thinking_intervals: Mutex<HashMap<String, Duration>>,
    /// Optional observer notified after successful state writes (work channel
    /// state event projection).
    state_observer: RwLock<Option<Arc<dyn AutonomyStateObserver>>>,
    /// Optional observer notified before/after execution role runs (work
    /// channel read-only execution records).
    execution_observer: RwLock<Option<Arc<dyn AutonomyExecutionObserver>>>,
    /// Whether the currently-running interaction turn may change goal/rules
    /// or control the agent. Keyed by agent id; absent means allowed (legacy
    /// non-work callers).
    interaction_management_auth: Mutex<HashMap<String, bool>>,
}

impl AutonomyController {
    /// Create a controller using the default session-backed role runner.
    pub fn new(
        registry: Arc<AgentRegistry>,
        store: AutonomyStateStore,
        config: AutonomyControllerConfig,
    ) -> Arc<Self> {
        let runner = Arc::new(SessionRoleRunner::new(config.turn_timeout));
        Self::with_runner(registry, store, config, runner)
    }

    /// Create a controller with a custom [`RoleRunner`] (for embedding/tests
    /// and later budget/lifecycle wrappers).
    pub fn with_runner(
        registry: Arc<AgentRegistry>,
        store: AutonomyStateStore,
        config: AutonomyControllerConfig,
        runner: Arc<dyn RoleRunner>,
    ) -> Arc<Self> {
        Arc::new(Self {
            registry,
            store,
            config,
            runner,
            agents: Mutex::new(HashMap::new()),
            seen_events: Mutex::new(HashSet::new()),
            seen_message_ids: Mutex::new(HashSet::new()),
            input_adapter: RwLock::new(None),
            output_adapter: RwLock::new(None),
            metrics: Mutex::new(HashMap::new()),
            journal_lock: Mutex::new(()),
            tick_lock: Mutex::new(()),
            agent_clocks: Mutex::new(HashMap::new()),
            thinking_intervals: Mutex::new(HashMap::new()),
            state_observer: RwLock::new(None),
            execution_observer: RwLock::new(None),
            interaction_management_auth: Mutex::new(HashMap::new()),
        })
    }

    pub fn registry(&self) -> &Arc<AgentRegistry> {
        &self.registry
    }

    pub fn store(&self) -> &AutonomyStateStore {
        &self.store
    }

    pub fn config(&self) -> &AutonomyControllerConfig {
        &self.config
    }

    /// Create a new autonomy agent with three independent QuickPI sessions
    /// (interaction, thinking, execution), persist its initial shared state
    /// and register its controller with the agent registry.
    pub async fn create_agent(
        self: &Arc<Self>,
        agent_id: &str,
    ) -> Result<AutonomyState, AutonomyControllerError> {
        self.create_agent_inner(agent_id, None, AutonomyAgentOptions::default())
            .await
    }

    /// Like [`Self::create_agent`] with an explicit working directory.
    pub async fn create_agent_with_cwd(
        self: &Arc<Self>,
        agent_id: &str,
        cwd: &str,
    ) -> Result<AutonomyState, AutonomyControllerError> {
        self.create_agent_inner(agent_id, Some(cwd), AutonomyAgentOptions::default())
            .await
    }

    /// Create an agent with shared per-agent role defaults (from `channels.agent`).
    pub async fn create_agent_with_options(
        self: &Arc<Self>,
        agent_id: &str,
        options: AutonomyAgentOptions,
    ) -> Result<AutonomyState, AutonomyControllerError> {
        self.create_agent_inner(agent_id, None, options).await
    }

    async fn create_agent_inner(
        self: &Arc<Self>,
        agent_id: &str,
        cwd_override: Option<&str>,
        options: AutonomyAgentOptions,
    ) -> Result<AutonomyState, AutonomyControllerError> {
        AutonomyStateStore::validate_agent_id(agent_id)?;
        if self.store.exists(agent_id)? || self.agents.lock().contains_key(agent_id) {
            return Err(AutonomyError::AlreadyExists(agent_id.to_string()).into());
        }

        let cwd = self.config.resolved_cwd(cwd_override);
        let handle = Arc::new(AutonomyAgentHandle::new(agent_id, options.clone()));
        let mut sessions = RoleSessions::default();
        let mut created_sessions: Vec<Arc<SessionRuntime>> = Vec::new();
        let model_row_id = options
            .model
            .as_deref()
            .filter(|value| !value.trim().is_empty())
            .or(self.config.model_row_id.as_deref());

        let mut session_result: Result<(), AutonomyControllerError> = Ok(());
        for role in AutonomyRole::ALL {
            let name = format!("Autonomy {agent_id} {}", role.as_str());
            let runtime = match self
                .registry
                .create_session(
                    &cwd,
                    model_row_id,
                    Some("quickpi"),
                    self.config.thinking_for(role),
                    None,
                    Some(&name),
                    None,
                )
                .await
            {
                Ok(runtime) => runtime,
                Err(error) => {
                    session_result = Err(error.into());
                    break;
                }
            };
            created_sessions.push(Arc::clone(&runtime));
            let setup = (|| -> Result<(), AutonomyControllerError> {
                roles::append_role_entry(&runtime.path, agent_id, role)
                    .map_err(|error| AutonomyControllerError::Session(error.to_string()))?;
                roles::append_agent_options(&runtime.path, &options)
                    .map_err(|error| AutonomyControllerError::Session(error.to_string()))?;
                roles::append_role_tool_selection_with_tools(
                    &runtime.path,
                    role,
                    options.tools.as_deref(),
                )
                .map_err(|error| AutonomyControllerError::Session(error.to_string()))?;
                Ok(())
            })();
            if let Err(error) = setup {
                session_result = Err(error);
                break;
            }
            tracing::debug!(
                agent_id = %agent_id,
                role = role.as_str(),
                session_id = %runtime.id,
                status = "created",
                "autonomy role session created"
            );
            sessions.set(role, Some(runtime.id.clone()));
            handle.set_session(role, runtime);
        }
        if let Err(error) = session_result {
            cleanup_created_sessions(&self.registry, &created_sessions);
            return Err(error);
        }

        let now = now_iso();
        let mut state = AutonomyState::new(agent_id);
        state.status = AutonomyStatus::Active;
        state.sessions = sessions;
        state.last_activity_at = Some(now.clone());
        state.updated_at = now;
        state.revision = 0;

        if let Err(error) = self.store.create(&state) {
            cleanup_created_sessions(&self.registry, &created_sessions);
            return Err(error.into());
        }
        self.agents
            .lock()
            .insert(agent_id.to_string(), Arc::clone(&handle));
        self.registry
            .register_autonomy_controller(agent_id, Arc::downgrade(self));
        self.persist_handle_journal(&handle);
        tracing::info!(
            agent_id = %agent_id,
            status = state.status.as_str(),
            revision = state.revision,
            interaction_session_id = state.sessions.interaction.as_deref().unwrap_or(""),
            thinking_session_id = state.sessions.thinking.as_deref().unwrap_or(""),
            execution_session_id = state.sessions.execution.as_deref().unwrap_or(""),
            "autonomy agent created"
        );
        Ok(state)
    }

    /// Load an existing persisted autonomy agent and reopen its three role
    /// sessions. Restores the controller journal (dedupe sets, pending role
    /// queues and failure metrics) without starting any background drains;
    /// use [`Self::recover_agent`] for full asynchronous restart recovery.
    pub fn load_agent(
        self: &Arc<Self>,
        agent_id: &str,
    ) -> Result<AutonomyState, AutonomyControllerError> {
        let state = self.store.load(agent_id)?;
        if self.agents.lock().contains_key(agent_id) {
            self.registry
                .register_autonomy_controller(agent_id, Arc::downgrade(self));
            tracing::info!(
                agent_id = %agent_id,
                status = state.status.as_str(),
                revision = state.revision,
                "autonomy agent already loaded"
            );
            return Ok(state);
        }

        let mut loaded_options: Option<AutonomyAgentOptions> = None;
        let mut sessions = Vec::new();
        for role in AutonomyRole::ALL {
            if let Some(session_id) = state.sessions.get(role) {
                let runtime = self.registry.open_by_id(session_id)?;
                if loaded_options.is_none() {
                    if let Ok(session) = crate::sessions::read_session(&runtime.path) {
                        loaded_options = roles::agent_options_from_entries(&session.entries);
                    }
                }
                sessions.push((role, runtime));
            }
        }
        let handle = Arc::new(AutonomyAgentHandle::new(
            agent_id,
            loaded_options.unwrap_or_default(),
        ));
        for (role, runtime) in sessions {
            handle.set_session(role, runtime);
        }
        let journal = self.store.load_controller_journal(agent_id)?;
        self.restore_handle_journal(&handle, journal);
        self.agents
            .lock()
            .insert(agent_id.to_string(), Arc::clone(&handle));
        self.registry
            .register_autonomy_controller(agent_id, Arc::downgrade(self));
        tracing::info!(
            agent_id = %agent_id,
            status = state.status.as_str(),
            revision = state.revision,
            interaction_session_id = state.sessions.interaction.as_deref().unwrap_or(""),
            thinking_session_id = state.sessions.thinking.as_deref().unwrap_or(""),
            execution_session_id = state.sessions.execution.as_deref().unwrap_or(""),
            "autonomy agent loaded"
        );
        Ok(state)
    }

    fn record_processed_event(&self, handle: &Arc<AutonomyAgentHandle>, event_id: &str) {
        let mut ids = handle.journal_ids.lock();
        push_bounded_id(
            &mut ids.processed_event_ids,
            event_id,
            MAX_JOURNAL_PROCESSED_EVENT_IDS,
        );
    }

    fn remove_processed_event(&self, handle: &Arc<AutonomyAgentHandle>, event_id: &str) {
        let mut ids = handle.journal_ids.lock();
        remove_id(&mut ids.processed_event_ids, event_id);
    }

    fn record_accepted_message(&self, handle: &Arc<AutonomyAgentHandle>, message_id: &str) {
        let mut ids = handle.journal_ids.lock();
        push_bounded_id(
            &mut ids.accepted_message_ids,
            message_id,
            MAX_JOURNAL_ACCEPTED_MESSAGE_IDS,
        );
    }

    fn remove_accepted_message(&self, handle: &Arc<AutonomyAgentHandle>, message_id: &str) {
        let mut ids = handle.journal_ids.lock();
        remove_id(&mut ids.accepted_message_ids, message_id);
    }

    fn restore_handle_journal(
        &self,
        handle: &Arc<AutonomyAgentHandle>,
        journal: Option<AutonomyControllerJournal>,
    ) {
        let Some(journal) = journal else {
            return;
        };
        {
            let mut ids = handle.journal_ids.lock();
            for event_id in &journal.processed_event_ids {
                push_bounded_id(
                    &mut ids.processed_event_ids,
                    event_id,
                    MAX_JOURNAL_PROCESSED_EVENT_IDS,
                );
            }
            for message_id in &journal.accepted_message_ids {
                push_bounded_id(
                    &mut ids.accepted_message_ids,
                    message_id,
                    MAX_JOURNAL_ACCEPTED_MESSAGE_IDS,
                );
            }
        }
        {
            let mut seen = self.seen_events.lock();
            for event_id in &journal.processed_event_ids {
                seen.insert(event_id.clone());
            }
        }
        {
            let mut seen = self.seen_message_ids.lock();
            for message_id in &journal.accepted_message_ids {
                seen.insert(format!("{}\0{message_id}", handle.agent_id));
            }
        }
        {
            let mut metrics = self.metrics.lock();
            let entry = metrics.entry(handle.agent_id.clone()).or_default();
            entry.thinking_failures = journal.thinking_failures;
            entry.execution_failures = journal.execution_failures;
            entry.interaction_failures = journal.interaction_failures;
        }
        for role in AutonomyRole::ALL {
            let pending = journal.pending_for_role(role);
            if pending.is_empty() {
                continue;
            }
            let slot = handle.slot(role);
            let mut queue = slot.state.lock();
            queue.events = pending.into_iter().collect();
            queue.in_flight.clear();
            queue.adjustments.clear();
            queue.running = false;
            queue.active_turn = false;
        }
    }

    fn persist_journal(&self, agent_id: &str) {
        if let Some(handle) = self.agents.lock().get(agent_id).cloned() {
            self.persist_handle_journal(&handle);
        }
    }

    fn persist_handle_journal(&self, handle: &Arc<AutonomyAgentHandle>) {
        let _guard = self.journal_lock.lock();
        let stats = {
            let ids = handle.journal_ids.lock();
            (
                ids.processed_event_ids.clone(),
                ids.accepted_message_ids.clone(),
            )
        };
        let mut pending_events = BTreeMap::new();
        let mut in_flight_events = BTreeMap::new();
        let mut pending_adjustments = BTreeMap::new();
        for role in AutonomyRole::ALL {
            let key = role.as_str().to_string();
            let slot = handle.slot(role);
            let queue = slot.state.lock();
            if !queue.events.is_empty() {
                pending_events.insert(key.clone(), queue.events.iter().cloned().collect());
            }
            if !queue.in_flight.is_empty() {
                in_flight_events.insert(key.clone(), queue.in_flight.clone());
            }
            if !queue.adjustments.is_empty() {
                pending_adjustments.insert(key, queue.adjustments.clone());
            }
        }
        let metrics = self
            .metrics
            .lock()
            .get(&handle.agent_id)
            .cloned()
            .unwrap_or_default();
        let journal = AutonomyControllerJournal {
            version: CONTROLLER_JOURNAL_VERSION,
            agent_id: handle.agent_id.clone(),
            processed_event_ids: stats.0,
            accepted_message_ids: stats.1,
            pending_events,
            in_flight_events,
            pending_adjustments,
            thinking_failures: metrics.thinking_failures,
            execution_failures: metrics.execution_failures,
            interaction_failures: metrics.interaction_failures,
            updated_at: Some(now_iso()),
        };
        if let Err(error) = self.store.save_controller_journal(&journal) {
            tracing::warn!(
                error = %truncate_chars(&error.to_string(), 512),
                agent_id = %handle.agent_id,
                status = "failed",
                "failed to persist autonomy controller journal"
            );
        }
    }

    fn ensure_handle(
        self: &Arc<Self>,
        agent_id: &str,
    ) -> Result<Arc<AutonomyAgentHandle>, AutonomyControllerError> {
        if let Some(handle) = self.agents.lock().get(agent_id).cloned() {
            return Ok(handle);
        }
        self.load_agent(agent_id)?;
        self.agents
            .lock()
            .get(agent_id)
            .cloned()
            .ok_or_else(|| AutonomyControllerError::AgentNotLoaded {
                agent_id: agent_id.to_string(),
            })
    }

    /// Load the persisted shared state for an agent.
    pub fn state(&self, agent_id: &str) -> Result<AutonomyState, AutonomyControllerError> {
        Ok(self.store.load(agent_id)?)
    }

    /// Shared per-agent role defaults currently loaded for an agent.
    pub fn agent_options(&self, agent_id: &str) -> Option<AutonomyAgentOptions> {
        self.agents
            .lock()
            .get(agent_id)
            .map(|handle| handle.options.clone())
    }

    /// Remove a controller-managed agent and its role sessions/state.
    ///
    /// Used for rollback when a work channel creation fails after the agent
    /// was created, or for future unbind/delete flows. Only this agent's
    /// state, journal, runtime handles and session files are touched.
    pub fn remove_agent(
        self: &Arc<Self>,
        agent_id: &str,
    ) -> Result<bool, AutonomyControllerError> {
        let handle = self.agents.lock().remove(agent_id);
        let mut session_paths = HashSet::new();
        let mut session_ids = HashSet::new();
        if let Some(handle) = handle.as_ref() {
            for role in AutonomyRole::ALL {
                if let Some(runtime) = handle.session(role) {
                    session_ids.insert(runtime.id.clone());
                    session_paths.insert(runtime.path.clone());
                }
            }
        }
        if let Ok(state) = self.store.load(agent_id) {
            for role in AutonomyRole::ALL {
                if let Some(session_id) = state.sessions.get(role) {
                    if let Some(path) =
                        crate::sessions::resolve_session_path(&self.registry.session_config, session_id)
                    {
                        session_paths.insert(path);
                    }
                    session_ids.insert(session_id.to_string());
                }
            }
        }
        for session_id in &session_ids {
            self.registry.remove(session_id);
        }
        for path in &session_paths {
            if path.is_file() {
                if let Err(error) = std::fs::remove_file(path) {
                    tracing::warn!(
                        error = %error,
                        agent_id = %agent_id,
                        path = %path.display(),
                        "failed to remove autonomy role session file during cleanup"
                    );
                }
            }
        }
        let removed = self.store.delete(agent_id)?;
        self.registry.unregister_autonomy_controller(agent_id);
        self.metrics.lock().remove(agent_id);
        self.agent_clocks.lock().remove(agent_id);
        self.thinking_intervals.lock().remove(agent_id);
        {
            let mut seen = self.seen_message_ids.lock();
            let prefix = format!("{agent_id}\0");
            seen.retain(|key| !key.starts_with(&prefix));
        }
        Ok(removed)
    }

    /// Persisted session id for one role.
    pub fn session_id(
        &self,
        agent_id: &str,
        role: AutonomyRole,
    ) -> Result<Option<String>, AutonomyControllerError> {
        let state = self.store.load(agent_id)?;
        Ok(state.sessions.get(role).map(str::to_owned))
    }

    /// Resolve the live runtime for one role session, loading the agent from
    /// storage if needed.
    pub fn role_session(
        self: &Arc<Self>,
        agent_id: &str,
        role: AutonomyRole,
    ) -> Result<Arc<SessionRuntime>, AutonomyControllerError> {
        let handle = self.ensure_handle(agent_id)?;
        if let Some(runtime) = handle.session(role) {
            return Ok(runtime);
        }
        let state = self.store.load(agent_id)?;
        let session_id =
            state
                .sessions
                .get(role)
                .ok_or_else(|| AutonomyControllerError::MissingSession {
                    agent_id: agent_id.to_string(),
                    role,
                })?;
        let runtime = self.registry.open_by_id(session_id)?;
        handle.set_session(role, Arc::clone(&runtime));
        Ok(runtime)
    }

    /// Read-only management snapshot for a persisted or loaded autonomy agent.
    ///
    /// Returns lifecycle status, shared state summary, the three session ids,
    /// read-only session record references (session id/path/locator) and a
    /// per-role runtime summary. The internal controller journal is never
    /// included.
    pub fn management_view(
        self: &Arc<Self>,
        agent_id: &str,
    ) -> Result<AutonomyManagementView, AutonomyControllerError> {
        let handle = self.ensure_handle(agent_id)?;
        let state = self.store.load(agent_id)?;
        let mut session_records = Vec::with_capacity(AutonomyRole::ALL.len());
        let mut role_statuses = Vec::with_capacity(AutonomyRole::ALL.len());
        for role in AutonomyRole::ALL {
            let session_id = state.sessions.get(role).map(str::to_owned);
            let path = self
                .role_session(agent_id, role)
                .ok()
                .map(|runtime| runtime.path.to_string_lossy().into_owned());
            let record_locator = match session_id.as_deref() {
                Some(id) => format!("session:{id}"),
                None => format!("role:{}", role.as_str()),
            };
            let slot = handle.slot(role);
            let (running, pending_events) = {
                let queue = slot.state.lock();
                (queue.running, queue.events.len() + queue.adjustments.len())
            };
            let consecutive_failures = self.role_consecutive_failures(agent_id, role);
            session_records.push(AutonomySessionRecordRef {
                role,
                session_id: session_id.clone(),
                path,
                record_locator,
                read_only: true,
            });
            role_statuses.push(AutonomyRoleStatusView {
                role,
                session_id,
                running,
                pending_events,
                consecutive_failures,
            });
        }
        Ok(AutonomyManagementView {
            contract_version: AUTONOMY_MANAGEMENT_CONTRACT_VERSION,
            agent_id: state.agent_id,
            status: state.status,
            goal: state.goal,
            rules: state.rules,
            plan: state.plan,
            interaction_summary: state.interaction_summary,
            execution: state.execution,
            sessions: state.sessions,
            session_records,
            role_statuses,
            next_think_at: state.next_think_at,
            last_activity_at: state.last_activity_at,
            revision: state.revision,
            updated_at: state.updated_at,
        })
    }

    pub fn is_role_running(&self, agent_id: &str, role: AutonomyRole) -> bool {
        let Some(handle) = self.agents.lock().get(agent_id).cloned() else {
            return false;
        };
        handle.slot(role).state.lock().running
    }

    pub fn pending_len(&self, agent_id: &str, role: AutonomyRole) -> usize {
        let Some(handle) = self.agents.lock().get(agent_id).cloned() else {
            return 0;
        };
        let slot = handle.slot(role);
        let queue = slot.state.lock();
        queue.events.len() + queue.adjustments.len()
    }

    pub fn pending_events(&self, agent_id: &str, role: AutonomyRole) -> Vec<AutonomyEvent> {
        let Some(handle) = self.agents.lock().get(agent_id).cloned() else {
            return Vec::new();
        };
        let slot = handle.slot(role);
        let queue = slot.state.lock();
        queue
            .events
            .iter()
            .chain(queue.adjustments.iter())
            .cloned()
            .collect()
    }

    /// Number of events dropped because a role queue reached its configured
    /// capacity.
    pub fn dropped_events(&self, agent_id: &str, role: AutonomyRole) -> usize {
        let Some(handle) = self.agents.lock().get(agent_id).cloned() else {
            return 0;
        };
        handle.slot(role).state.lock().dropped
    }

    /// Install (or replace) the input adapter used by `receive_raw_input`.
    pub fn set_input_adapter(&self, adapter: Arc<dyn AutonomyInputAdapter>) {
        *self.input_adapter.write() = Some(adapter);
    }

    pub fn clear_input_adapter(&self) {
        *self.input_adapter.write() = None;
    }

    pub fn input_adapter(&self) -> Option<Arc<dyn AutonomyInputAdapter>> {
        self.input_adapter.read().clone()
    }

    /// Install (or replace) the output adapter used for replies/notifications.
    pub fn set_output_adapter(&self, adapter: Arc<dyn OutputAdapter>) {
        *self.output_adapter.write() = Some(adapter);
    }

    pub fn clear_output_adapter(&self) {
        *self.output_adapter.write() = None;
    }

    pub fn output_adapter(&self) -> Option<Arc<dyn OutputAdapter>> {
        self.output_adapter.read().clone()
    }

    /// Install (or replace) the observer notified after successful state writes.
    pub fn set_state_observer(&self, observer: Arc<dyn AutonomyStateObserver>) {
        *self.state_observer.write() = Some(observer);
    }

    pub fn clear_state_observer(&self) {
        *self.state_observer.write() = None;
    }

    fn notify_state_update(&self, agent_id: &str, state: &AutonomyState) {
        let observer = self.state_observer.read().clone();
        if let Some(observer) = observer {
            observer.on_state_update(agent_id, state);
        }
    }

    /// Install (or replace) the observer notified around execution role runs.
    pub fn set_execution_observer(&self, observer: Arc<dyn AutonomyExecutionObserver>) {
        *self.execution_observer.write() = Some(observer);
    }

    pub fn clear_execution_observer(&self) {
        *self.execution_observer.write() = None;
    }

    async fn notify_execution_started(&self, run: ExecutionRunStarted) {
        let observer = self.execution_observer.read().clone();
        if let Some(observer) = observer {
            observer.on_execution_started(run).await;
        }
    }

    async fn notify_execution_finished(&self, run: ExecutionRunFinished) {
        let observer = self.execution_observer.read().clone();
        if let Some(observer) = observer {
            observer.on_execution_finished(run).await;
        }
    }

    /// Per-agent thinking interval override, if one has been configured.
    pub fn thinking_interval(&self, agent_id: &str) -> Option<Duration> {
        self.thinking_intervals
            .lock()
            .get(agent_id)
            .copied()
    }

    /// Effective base thinking interval for an agent (override or config min).
    pub fn effective_thinking_interval(&self, agent_id: &str) -> Duration {
        self.thinking_interval(agent_id)
            .unwrap_or(self.config.thinking_min_interval)
    }

    /// Configure a per-agent proactive thinking interval (for example from
    /// `channels.settings.thinking_interval_secs`). Existing agents without an
    /// override keep the global config default. When the agent is currently
    /// active with a non-empty goal, its `next_think_at` is rescheduled so the
    /// new cadence takes effect immediately; paused/stopped/goal-less agents
    /// are not woken. Returns an error for unknown agents.
    pub fn set_thinking_interval(
        &self,
        agent_id: &str,
        interval: Duration,
    ) -> Result<(), AutonomyControllerError> {
        // Validate the agent exists before mutating the in-memory override.
        let _state = self.store.load(agent_id)?;
        let interval = interval.max(Duration::from_millis(1));
        self.thinking_intervals
            .lock()
            .insert(agent_id.to_string(), interval);
        // Reuses the shared schedule logic: active + goal schedules from
        // effective now using the new interval; inactive/goal-less clears any
        // stale schedule without waking a role.
        self.reschedule_next_thinking(agent_id);
        Ok(())
    }

    /// Configure the per-agent proactive thinking interval WITHOUT
    /// rescheduling an existing `next_think_at`.
    ///
    /// Restart recovery uses this to restore the channel's configured cadence
    /// while preserving a persisted future wake-up timestamp. If an active
    /// goal-bearing agent has no schedule yet, [`Self::recover_agent`]'s
    /// `ensure_active_thinking_schedule` will create one using this interval.
    pub fn restore_thinking_interval(
        &self,
        agent_id: &str,
        interval: Duration,
    ) -> Result<(), AutonomyControllerError> {
        let _state = self.store.load(agent_id)?;
        let interval = interval.max(Duration::from_millis(1));
        self.thinking_intervals
            .lock()
            .insert(agent_id.to_string(), interval);
        Ok(())
    }

    /// Normalize a raw external payload through the configured input adapter
    /// and submit it to the interaction role. Invalid/duplicate messages never
    /// touch thinking/execution queues.
    pub async fn receive_raw_input(
        self: &Arc<Self>,
        agent_id: &str,
        raw: Value,
    ) -> Result<ReceiveOutcome, AutonomyControllerError> {
        let adapter = self.input_adapter().ok_or_else(|| {
            AutonomyControllerError::Adapter("input adapter is not configured".to_string())
        })?;
        let input = adapter
            .normalize(raw)
            .await
            .map_err(AutonomyControllerError::Adapter)?;
        self.receive_input(agent_id, input).await
    }

    /// Submit a normalized external input. Delivery is idempotent per
    /// `(agent_id, message_id)`; accepted input is routed only to the
    /// interaction role.
    pub async fn receive_input(
        self: &Arc<Self>,
        agent_id: &str,
        input: AutonomyInput,
    ) -> Result<ReceiveOutcome, AutonomyControllerError> {
        let message_id = input.message_id.trim().to_string();
        if message_id.is_empty() {
            return Err(AutonomyControllerError::InvalidEvent(
                "input message_id must not be empty".to_string(),
            ));
        }
        let handle = self.ensure_handle(agent_id)?;
        let dedup_key = format!("{agent_id}\0{message_id}");
        {
            let mut seen = self.seen_message_ids.lock();
            if !seen.insert(dedup_key.clone()) {
                tracing::info!(
                    agent_id = %agent_id,
                    event_type = "input.message",
                    message_id = %message_id,
                    status = "duplicate",
                    "autonomy input duplicate ignored"
                );
                return Ok(ReceiveOutcome::Duplicate);
            }
        }
        self.record_accepted_message(&handle, &message_id);
        let event_id = format!("input:{agent_id}:{message_id}");
        let summary = if input.text.trim().is_empty() {
            format!("input message {message_id}")
        } else {
            input.text.clone()
        };
        let payload = json!({
            "messageId": message_id,
            "conversationId": input.conversation_id,
            "sender": input.sender,
            "text": input.text,
            "payload": input.payload,
            "metadata": input.metadata,
        });
        let event = AutonomyEvent::input_message("input", summary)
            .with_id(event_id.clone())
            .with_payload(payload);
        match self.route_event(agent_id, event) {
            Ok(RouteOutcome::Duplicate) => {
                self.persist_handle_journal(&handle);
                tracing::info!(
                    agent_id = %agent_id,
                    event_type = "input.message",
                    event_id = %event_id,
                    message_id = %message_id,
                    status = "duplicate",
                    "autonomy input routed as duplicate"
                );
                Ok(ReceiveOutcome::Duplicate)
            }
            Ok(_) => {
                self.persist_handle_journal(&handle);
                tracing::info!(
                    agent_id = %agent_id,
                    event_type = "input.message",
                    event_id = %event_id,
                    message_id = %message_id,
                    status = "accepted",
                    "autonomy input accepted"
                );
                Ok(ReceiveOutcome::Accepted { event_id })
            }
            Err(error) => {
                tracing::warn!(
                    error = %truncate_chars(&error.to_string(), 512),
                    agent_id = %agent_id,
                    event_type = "input.message",
                    event_id = %event_id,
                    status = "failed",
                    "failed to route autonomy input"
                );
                self.seen_message_ids.lock().remove(&dedup_key);
                self.remove_accepted_message(&handle, &message_id);
                self.persist_handle_journal(&handle);
                Err(error)
            }
        }
    }

    /// Clear stale dedupe/journal/queue state for one external input message
    /// so a later recovery replay can deliver it again.
    ///
    /// Used only for unanswered channel messages after restart: removes the
    /// `(agent_id, message_id)` dedupe marker, the deterministic
    /// `input:<agent>:<message>` event id from the seen/journal sets, and any
    /// still-pending copy of that event. Other messages are untouched. Returns
    /// whether anything was removed.
    pub fn forget_input_message(
        self: &Arc<Self>,
        agent_id: &str,
        message_id: &str,
    ) -> Result<bool, AutonomyControllerError> {
        let message_id = message_id.trim();
        if message_id.is_empty() {
            return Ok(false);
        }
        let handle = self.ensure_handle(agent_id)?;
        let dedup_key = format!("{agent_id}\0{message_id}");
        let event_id = format!("input:{agent_id}:{message_id}");
        let mut changed = false;
        if self.seen_message_ids.lock().remove(&dedup_key) {
            changed = true;
        }
        if self.seen_events.lock().remove(&event_id) {
            changed = true;
        }
        {
            let mut ids = handle.journal_ids.lock();
            let accepted_before = ids.accepted_message_ids.len();
            let processed_before = ids.processed_event_ids.len();
            remove_id(&mut ids.accepted_message_ids, message_id);
            remove_id(&mut ids.processed_event_ids, &event_id);
            if ids.accepted_message_ids.len() != accepted_before
                || ids.processed_event_ids.len() != processed_before
            {
                changed = true;
            }
        }
        for role in AutonomyRole::ALL {
            let slot = handle.slot(role);
            let mut queue = slot.state.lock();
            let before =
                queue.events.len() + queue.in_flight.len() + queue.adjustments.len();
            queue.events.retain(|event| event.event_id != event_id);
            queue
                .in_flight
                .retain(|event| event.event_id != event_id);
            queue
                .adjustments
                .retain(|event| event.event_id != event_id);
            if queue.events.len() + queue.in_flight.len() + queue.adjustments.len() != before {
                changed = true;
            }
        }
        if changed {
            self.persist_handle_journal(&handle);
            tracing::info!(
                agent_id,
                event_type = "input.message",
                message_id,
                status = "forgotten",
                "autonomy input dedupe cleared for recovery replay"
            );
        }
        Ok(changed)
    }

    /// Deterministic scheduler tick across all known agents. Intended for
    /// tests and the optional background scheduler.
    pub fn tick_at(
        self: &Arc<Self>,
        now: DateTime<Utc>,
    ) -> Result<Vec<(String, TickOutcome)>, AutonomyControllerError> {
        let mut ids: HashSet<String> = self.store.list_ids()?.into_iter().collect();
        for id in self.agents.lock().keys() {
            ids.insert(id.clone());
        }
        let mut sorted: Vec<String> = ids.into_iter().collect();
        sorted.sort();
        let mut outcomes = Vec::with_capacity(sorted.len());
        for agent_id in sorted {
            match self.tick_agent_at(&agent_id, now) {
                Ok(outcome) => outcomes.push((agent_id, outcome)),
                Err(error) => {
                    tracing::warn!(
                        error = %truncate_chars(&error.to_string(), 512),
                        agent_id = %agent_id,
                        status = "failed",
                        "autonomy scheduler tick failed"
                    );
                }
            }
        }
        Ok(outcomes)
    }

    /// Tick one agent at a supplied time. Triggers at most one scheduled
    /// thinking wake when due, Active and goal-bearing; clears the schedule so
    /// repeated ticks at the same instant do not duplicate the wake.
    pub fn tick_agent_at(
        self: &Arc<Self>,
        agent_id: &str,
        now: DateTime<Utc>,
    ) -> Result<TickOutcome, AutonomyControllerError> {
        let _guard = self.tick_lock.lock();
        self.record_clock(agent_id, now);
        let state = self.store.load(agent_id)?;
        if state.status != AutonomyStatus::Active || state.goal.trim().is_empty() {
            return Ok(TickOutcome::Skipped);
        }
        let Some(next) = state.next_think_at.clone() else {
            return Ok(TickOutcome::NotDue);
        };
        let Some(due) = parse_datetime(&next) else {
            let _ = self.apply_controller_update(
                agent_id,
                AutonomyPatch::new().next_think_at(None::<String>),
            );
            return Ok(TickOutcome::NotDue);
        };
        if due > now {
            return Ok(TickOutcome::NotDue);
        }
        self.apply_controller_update(
            agent_id,
            AutonomyPatch::new().next_think_at(None::<String>),
        )?;
        let event = AutonomyEvent::thinking_timer(
            "scheduler",
            format!("scheduled thinking wake due at {next}"),
        )
        .with_id(format!("timer:{agent_id}:{next}"))
        .with_payload(json!({"scheduledAt": next, "goal": state.goal}));
        let event_id = event.event_id.clone();
        match self.route_event(agent_id, event) {
            Ok(RouteOutcome::Duplicate) => Ok(TickOutcome::NotDue),
            Ok(_) => {
                tracing::info!(
                    agent_id = %agent_id,
                    role = AutonomyRole::Thinking.as_str(),
                    event_type = "thinking.timer",
                    event_id = %event_id,
                    status = "triggered",
                    "autonomy scheduled thinking wake triggered"
                );
                Ok(TickOutcome::Triggered { event_id })
            }
            Err(error) => {
                let _ = self.store.apply_update_with_retry(
                    agent_id,
                    AutonomyActor::Controller,
                    AutonomyPatch::new().next_think_at(Some(next)),
                    STATE_UPDATE_RETRY_ATTEMPTS,
                );
                Err(error)
            }
        }
    }

    /// Optional background scheduler. It polls `tick_at(Utc::now())` until the
    /// returned handle is cancelled or dropped.
    pub fn start_scheduler(
        self: &Arc<Self>,
        interval: Option<Duration>,
    ) -> AutonomySchedulerHandle {
        let interval = interval
            .unwrap_or(self.config.scheduler_poll_interval)
            .max(Duration::from_millis(1));
        let cancel = CancellationToken::new();
        let token = cancel.clone();
        let controller = Arc::clone(self);
        let task = match tokio::runtime::Handle::try_current() {
            Ok(runtime) => Some(runtime.spawn(async move {
                let mut ticker = tokio::time::interval(interval);
                ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                loop {
                    tokio::select! {
                        _ = token.cancelled() => break,
                        _ = ticker.tick() => {
                            let _ = controller.tick_at(Utc::now());
                        }
                    }
                }
            })),
            Err(_) => None,
        };
        AutonomySchedulerHandle {
            cancel,
            task: Mutex::new(task),
        }
    }

    /// Consecutive failure streak used for proactive backoff.
    pub fn consecutive_failures(&self, agent_id: &str) -> u32 {
        self.metrics
            .lock()
            .get(agent_id)
            .map(|m| m.thinking_failures.max(m.execution_failures))
            .unwrap_or(0)
    }

    pub fn role_consecutive_failures(&self, agent_id: &str, role: AutonomyRole) -> u32 {
        let metrics = self.metrics.lock();
        let Some(m) = metrics.get(agent_id) else {
            return 0;
        };
        match role {
            AutonomyRole::Interaction => m.interaction_failures,
            AutonomyRole::Thinking => m.thinking_failures,
            AutonomyRole::Execution => m.execution_failures,
        }
    }

    /// Controller-authoritative state update (status, sessions, scheduling and
    /// explicit controller writes). Does not route role events, except that
    /// clearing the goal also clears the proactive thinking schedule/queue.
    pub fn apply_controller_update(
        &self,
        agent_id: &str,
        patch: AutonomyPatch,
    ) -> Result<AutonomyState, AutonomyControllerError> {
        let saved = self.store.apply_update_with_retry(
            agent_id,
            AutonomyActor::Controller,
            patch.clone(),
            STATE_UPDATE_RETRY_ATTEMPTS,
        )?;
        let mut result = saved;
        if patch.goal.is_some() && result.goal.trim().is_empty() {
            self.clear_thinking_state(agent_id);
            if let Ok(latest) = self.store.load(agent_id) {
                result = latest;
            }
        }
        self.notify_state_update(agent_id, &result);
        Ok(result)
    }

    /// Apply a role update after the store's permission + revision checks, then
    /// emit the role-appropriate routing events. Denied updates leave both
    /// state and queues untouched.
    pub fn apply_role_update(
        self: &Arc<Self>,
        agent_id: &str,
        role: AutonomyRole,
        patch: AutonomyPatch,
    ) -> Result<AutonomyState, AutonomyControllerError> {
        if role == AutonomyRole::Interaction
            && (patch.goal.is_some() || patch.rules.is_some())
            && !self.interaction_management_allowed(agent_id)
        {
            let field = if patch.goal.is_some() { "goal" } else { "rules" };
            return Err(AutonomyControllerError::State(
                AutonomyError::PermissionDenied {
                    actor: "interaction".to_string(),
                    field: field.to_string(),
                },
            ));
        }
        let saved = self.store.apply_role_update_with_retry(
            agent_id,
            role,
            patch.clone(),
            STATE_UPDATE_RETRY_ATTEMPTS,
        )?;
        self.dispatch_events_for_update(agent_id, role, &patch, &saved);
        let mut result = saved;
        if patch.goal.is_some() && result.goal.trim().is_empty() {
            self.clear_thinking_state(agent_id);
            if let Ok(latest) = self.store.load(agent_id) {
                result = latest;
            }
        }
        self.notify_state_update(agent_id, &result);
        Ok(result)
    }

    /// Controller-authoritative requirement update used by authenticated channel
    /// control APIs. Unlike [`Self::apply_role_update`] this is not gated by the
    /// current interaction turn's management authorization. Optional
    /// `expected_revision` enforces optimistic concurrency atomically against
    /// the persisted state; on mismatch nothing is written and
    /// [`AutonomyError::RevisionConflict`] is returned. Waking thinking reuses
    /// the same `requirement.updated` routing as interaction updates.
    pub fn apply_requirements_update(
        self: &Arc<Self>,
        agent_id: &str,
        patch: AutonomyPatch,
        expected_revision: Option<u64>,
    ) -> Result<AutonomyState, AutonomyControllerError> {
        let saved = self.store.update_with_retry(
            agent_id,
            STATE_UPDATE_RETRY_ATTEMPTS,
            |state| {
                if let Some(expected) = expected_revision {
                    if state.revision != expected {
                        return Err(AutonomyError::RevisionConflict {
                            expected,
                            current: state.revision,
                        });
                    }
                }
                state.apply_update(AutonomyActor::Controller, patch.clone())
            },
        )?;
        self.dispatch_events_for_update(
            agent_id,
            AutonomyRole::Interaction,
            &patch,
            &saved,
        );
        let mut result = saved;
        if patch.goal.is_some() && result.goal.trim().is_empty() {
            self.clear_thinking_state(agent_id);
            if let Ok(latest) = self.store.load(agent_id) {
                result = latest;
            }
        }
        self.notify_state_update(agent_id, &result);
        Ok(result)
    }

    /// Whether the current interaction turn's triggering message is allowed to
    /// change management configuration (goal/rules/control). Defaults to true
    /// when no work-channel authorization metadata was supplied.
    pub fn interaction_control_allowed(&self, agent_id: &str) -> bool {
        self.interaction_management_allowed(agent_id)
    }

    fn interaction_management_allowed(&self, agent_id: &str) -> bool {
        self.interaction_management_auth
            .lock()
            .get(agent_id)
            .copied()
            .unwrap_or(true)
    }

    fn clear_thinking_state(&self, agent_id: &str) {
        if let Some(handle) = self.agents.lock().get(agent_id).cloned() {
            let slot = handle.slot(AutonomyRole::Thinking);
            {
                let mut queue = slot.state.lock();
                queue.events.clear();
                queue.adjustments.clear();
                queue.in_flight.clear();
            }
            self.persist_handle_journal(&handle);
        }
        if let Ok(state) = self.store.load(agent_id) {
            if state.next_think_at.is_some() {
                let _ = self.store.apply_update_with_retry(
                    agent_id,
                    AutonomyActor::Controller,
                    AutonomyPatch::new().next_think_at(None::<String>),
                    STATE_UPDATE_RETRY_ATTEMPTS,
                );
            }
        }
    }

    fn dispatch_events_for_update(
        self: &Arc<Self>,
        agent_id: &str,
        role: AutonomyRole,
        patch: &AutonomyPatch,
        saved: &AutonomyState,
    ) {
        match role {
            AutonomyRole::Interaction => {
                let touched_requirement = patch.goal.is_some() || patch.rules.is_some();
                if touched_requirement && !saved.goal.trim().is_empty() {
                    let event = AutonomyEvent::requirement_updated(
                        role.as_str(),
                        summarize_requirement(saved),
                    )
                    .with_payload(json!({
                        "goal": saved.goal,
                        "rules": saved.rules,
                        "interactionSummary": saved.interaction_summary,
                    }));
                    if let Err(error) = self.route_event(agent_id, event) {
                        tracing::warn!(
                            error = %truncate_chars(&error.to_string(), 512),
                            agent_id,
                            event_type = "requirement.updated",
                            status = "failed",
                            "failed to route requirement.updated"
                        );
                    }
                }
            }
            AutonomyRole::Thinking => {
                if patch.plan.is_some() {
                    let event = AutonomyEvent::plan_updated(
                        role.as_str(),
                        format!("plan updated ({} items)", saved.plan.len()),
                    )
                    .with_payload(json!({"plan": saved.plan}));
                    if let Err(error) = self.route_event(agent_id, event) {
                        tracing::warn!(
                            error = %truncate_chars(&error.to_string(), 512),
                            agent_id,
                            event_type = "plan.updated",
                            status = "failed",
                            "failed to route plan.updated"
                        );
                    }
                }
                let directive = patch
                    .execution
                    .as_ref()
                    .and_then(|execution| execution.directive.as_ref());
                if let Some(directive) = directive.filter(|_| !saved.goal.trim().is_empty()) {
                    let event = AutonomyEvent::execution_directive(
                        role.as_str(),
                        directive.clone(),
                    )
                    .with_payload(json!({
                        "directive": directive,
                        "plan": saved.plan,
                    }));
                    if let Err(error) = self.route_event(agent_id, event) {
                        tracing::warn!(
                            error = %truncate_chars(&error.to_string(), 512),
                            agent_id,
                            event_type = "execution.directive",
                            status = "failed",
                            "failed to route execution.directive"
                        );
                    }
                }
            }
            AutonomyRole::Execution => {
                if saved.goal.trim().is_empty() {
                    return;
                }
                if patch
                    .execution
                    .as_ref()
                    .is_some_and(execution_patch_touches_result)
                {
                    let event = AutonomyEvent::execution_result(
                        role.as_str(),
                        summarize_execution(saved),
                    )
                    .with_payload(json!({
                        "status": saved.execution.status.as_str(),
                        "result": saved.execution.result,
                        "error": saved.execution.error,
                        "blocked": saved.execution.blocked,
                        "blockedReason": saved.execution.blocked_reason,
                        "attempts": saved.execution.attempts,
                    }));
                    if let Err(error) = self.route_event(agent_id, event) {
                        tracing::warn!(
                            error = %truncate_chars(&error.to_string(), 512),
                            agent_id,
                            event_type = "execution.result",
                            status = "failed",
                            "failed to route execution.result"
                        );
                    }
                }
            }
        }
    }

    /// Route an event to the target role queue/control handler. Duplicate
    /// `event_id`s are ignored idempotently.
    pub fn route_event(
        self: &Arc<Self>,
        agent_id: &str,
        event: AutonomyEvent,
    ) -> Result<RouteOutcome, AutonomyControllerError> {
        self.submit_event(agent_id, event)
    }

    /// Alias for [`Self::route_event`].
    pub fn submit_event(
        self: &Arc<Self>,
        agent_id: &str,
        event: AutonomyEvent,
    ) -> Result<RouteOutcome, AutonomyControllerError> {
        let event_id = event.event_id.trim().to_string();
        if event_id.is_empty() {
            return Err(AutonomyControllerError::InvalidEvent(
                "event_id must not be empty".to_string(),
            ));
        }
        let event_type = event.kind.as_str();
        let handle = self.ensure_handle(agent_id)?;
        {
            let mut seen = self.seen_events.lock();
            if !seen.insert(event_id.clone()) {
                tracing::info!(
                    agent_id = %agent_id,
                    event_type,
                    event_id = %event_id,
                    status = "duplicate",
                    "autonomy event ignored as duplicate"
                );
                return Ok(RouteOutcome::Duplicate);
            }
        }
        self.record_processed_event(&handle, &event_id);
        let outcome = self.route_event_inner_with_handle(&handle, event);
        match outcome {
            Ok(outcome) => {
                let (status, target_role) = match &outcome {
                    RouteOutcome::Queued(role) => ("queued", Some(*role)),
                    RouteOutcome::Recorded => ("recorded", None),
                    RouteOutcome::ControlApplied(_) => ("control_applied", None),
                    RouteOutcome::Duplicate => ("duplicate", None),
                };
                if let Some(role) = target_role {
                    tracing::info!(
                        agent_id = %agent_id,
                        role = role.as_str(),
                        event_type,
                        event_id = %event_id,
                        status,
                        "autonomy event routed"
                    );
                } else {
                    tracing::info!(
                        agent_id = %agent_id,
                        event_type,
                        event_id = %event_id,
                        status,
                        "autonomy event routed"
                    );
                }
                self.persist_handle_journal(&handle);
                Ok(outcome)
            }
            Err(error) => {
                tracing::warn!(
                    error = %truncate_chars(&error.to_string(), 512),
                    agent_id = %agent_id,
                    event_type,
                    event_id = %event_id,
                    status = "failed",
                    "failed to route autonomy event"
                );
                self.seen_events.lock().remove(&event_id);
                self.remove_processed_event(&handle, &event_id);
                self.persist_handle_journal(&handle);
                Err(error)
            }
        }
    }

    fn route_event_inner_with_handle(
        self: &Arc<Self>,
        handle: &Arc<AutonomyAgentHandle>,
        event: AutonomyEvent,
    ) -> Result<RouteOutcome, AutonomyControllerError> {
        match event.kind {
            AutonomyEventKind::InputMessage | AutonomyEventKind::NotificationRequested => {
                self.enqueue_event(handle, AutonomyRole::Interaction, event);
                Ok(RouteOutcome::Queued(AutonomyRole::Interaction))
            }
            AutonomyEventKind::RequirementUpdated | AutonomyEventKind::ExecutionResult => {
                self.enqueue_event(handle, AutonomyRole::Thinking, event);
                Ok(RouteOutcome::Queued(AutonomyRole::Thinking))
            }
            AutonomyEventKind::ThinkingTimer => {
                let state = self.store.load(&handle.agent_id)?;
                if state.status != AutonomyStatus::Active || state.goal.trim().is_empty() {
                    return Ok(RouteOutcome::Recorded);
                }
                self.enqueue_event(handle, AutonomyRole::Thinking, event);
                Ok(RouteOutcome::Queued(AutonomyRole::Thinking))
            }
            AutonomyEventKind::ExecutionDirective => {
                if self.role_allowed(&handle.agent_id, AutonomyRole::Execution) {
                    let mode = dispatch_mode_for_event(&event);
                    let slot = handle.slot(AutonomyRole::Execution);
                    let delivered_as_adjustment = {
                        let mut queue = slot.state.lock();
                        if queue.active_turn {
                            queue.adjustments.push(event.clone());
                            true
                        } else {
                            false
                        }
                    };
                    if delivered_as_adjustment {
                        self.spawn_adjustment(Arc::clone(handle), event, mode);
                        return Ok(RouteOutcome::Queued(AutonomyRole::Execution));
                    }
                }
                self.enqueue_event(handle, AutonomyRole::Execution, event);
                Ok(RouteOutcome::Queued(AutonomyRole::Execution))
            }
            AutonomyEventKind::PlanUpdated => Ok(RouteOutcome::Recorded),
            AutonomyEventKind::ControlPause => {
                self.handle_control(handle, AutonomyEventKind::ControlPause)
            }
            AutonomyEventKind::ControlResume => {
                self.handle_control(handle, AutonomyEventKind::ControlResume)
            }
            AutonomyEventKind::ControlStop => {
                self.handle_control(handle, AutonomyEventKind::ControlStop)
            }
        }
    }

    fn handle_control(
        self: &Arc<Self>,
        handle: &Arc<AutonomyAgentHandle>,
        kind: AutonomyEventKind,
    ) -> Result<RouteOutcome, AutonomyControllerError> {
        let status = match kind {
            AutonomyEventKind::ControlPause => AutonomyStatus::Paused,
            AutonomyEventKind::ControlResume => AutonomyStatus::Active,
            AutonomyEventKind::ControlStop => AutonomyStatus::Stopped,
            _ => {
                return Err(AutonomyControllerError::InvalidEvent(format!(
                    "not a control event: {kind}"
                )))
            }
        };
        let saved = self.transition_agent_status(handle, status)?;
        tracing::info!(
            agent_id = %handle.agent_id,
            event_type = kind.as_str(),
            status = saved.status.as_str(),
            revision = saved.revision,
            "autonomy control event applied"
        );
        if status == AutonomyStatus::Stopped {
            let controller = Arc::clone(self);
            let handle_clone = Arc::clone(handle);
            match tokio::runtime::Handle::try_current() {
                Ok(runtime) => {
                    runtime.spawn(async move {
                        controller
                            .cleanup_stopped_agent(&handle_clone, true)
                            .await;
                    });
                }
                Err(_) => {
                    // No async runtime: still abort synchronously if possible.
                    if let Ok(session) = self.role_session(&handle.agent_id, AutonomyRole::Execution)
                    {
                        session.abort_sync();
                    }
                    tracing::warn!(
                        agent_id = %handle.agent_id,
                        role = AutonomyRole::Execution.as_str(),
                        event_type = "control.stop",
                        status = "partial",
                        "autonomy stop cleanup skipped subagent termination without a tokio runtime"
                    );
                }
            }
        }
        Ok(RouteOutcome::ControlApplied(saved.status))
    }

    /// Pause an agent: stop proactive scheduling and new thinking/execution
    /// turns while interaction remains responsive and queues are preserved.
    pub async fn pause_agent(
        self: &Arc<Self>,
        agent_id: &str,
    ) -> Result<AutonomyState, AutonomyControllerError> {
        let handle = self.ensure_handle(agent_id)?;
        self.transition_agent_status(&handle, AutonomyStatus::Paused)
    }

    /// Resume an agent from paused/stopped to active, restoring scheduling and
    /// draining restored pending queues without re-dispatching processed events.
    pub async fn resume_agent(
        self: &Arc<Self>,
        agent_id: &str,
    ) -> Result<AutonomyState, AutonomyControllerError> {
        let handle = self.ensure_handle(agent_id)?;
        self.transition_agent_status(&handle, AutonomyStatus::Active)
    }

    /// Stop an agent: cancel scheduling, abort the running execution session
    /// and optionally stop its unfinished subagents to terminal state.
    pub async fn stop_agent(
        self: &Arc<Self>,
        agent_id: &str,
        stop_subagents: bool,
    ) -> Result<AutonomyState, AutonomyControllerError> {
        let handle = self.ensure_handle(agent_id)?;
        self.transition_agent_status(&handle, AutonomyStatus::Stopped)?;
        self.cleanup_stopped_agent(&handle, stop_subagents).await;
        Ok(self.store.load(agent_id)?)
    }

    /// Convenience lifecycle entry point.
    pub async fn control_agent(
        self: &Arc<Self>,
        agent_id: &str,
        status: AutonomyStatus,
        stop_subagents: bool,
    ) -> Result<AutonomyState, AutonomyControllerError> {
        match status {
            AutonomyStatus::Active => self.resume_agent(agent_id).await,
            AutonomyStatus::Paused => self.pause_agent(agent_id).await,
            AutonomyStatus::Stopped => self.stop_agent(agent_id, stop_subagents).await,
        }
    }

    /// Full asynchronous restart recovery for one agent: restore state,
    /// controller journal and role sessions, repair interrupted session tool
    /// calls, settle an unfinished execution and resume allowed queues/schedule.
    pub async fn recover_agent(
        self: &Arc<Self>,
        agent_id: &str,
    ) -> Result<AutonomyState, AutonomyControllerError> {
        let persisted = self.store.load(agent_id)?;
        let handle = self.ensure_handle(agent_id)?;
        tracing::info!(
            agent_id,
            status = persisted.status.as_str(),
            revision = persisted.revision,
            "autonomy agent recovery started"
        );

        for role in AutonomyRole::ALL {
            let Some(session_id) = persisted.sessions.get(role) else {
                continue;
            };
            let runtime = match handle.session(role) {
                Some(runtime) => runtime,
                None => {
                    let runtime = self.registry.open_by_id(session_id)?;
                    handle.set_session(role, Arc::clone(&runtime));
                    runtime
                }
            };
            runtime.ensure_ready().await?;
        }

        let current = self.store.load(agent_id)?;
        if matches!(
            current.execution.status,
            ExecutionStatus::Running | ExecutionStatus::Pending
        ) {
            let execution_running = handle.slot(AutonomyRole::Execution).state.lock().running;
            if !execution_running {
                let last_assistant = self
                    .role_session(agent_id, AutonomyRole::Execution)
                    .ok()
                    .and_then(|session| latest_assistant_text(&session.path));
                let result_text = if !current.execution.result.trim().is_empty() {
                    current.execution.result.clone()
                } else {
                    last_assistant
                        .map(|text| truncate_chars(text.trim(), MAX_EXECUTION_SUMMARY_CHARS))
                        .unwrap_or_default()
                };
                let error_text = format!(
                    "execution interrupted by process restart during recovery (previous status: {})",
                    current.execution.status.as_str()
                );
                let patch = ExecutionPatch {
                    status: Some(ExecutionStatus::Failed),
                    result: Some(result_text),
                    error: Some(error_text),
                    blocked: Some(false),
                    blocked_reason: Some(String::new()),
                    attempts: Some(current.execution.attempts.saturating_add(1)),
                    directive: None,
                };
                self.record_execution_outcome(agent_id, ExecutionStatus::Failed);
                if let Err(error) = self.apply_role_update(
                    agent_id,
                    AutonomyRole::Execution,
                    AutonomyPatch::new().execution(patch),
                ) {
                    tracing::warn!(
                        error = %truncate_chars(&error.to_string(), 512),
                        agent_id,
                        role = AutonomyRole::Execution.as_str(),
                        status = ExecutionStatus::Failed.as_str(),
                        "failed to settle interrupted execution during recovery"
                    );
                }
                self.maybe_pause_for_failures(agent_id);
                self.persist_handle_journal(&handle);
            }
        }

        for role in AutonomyRole::ALL {
            self.schedule_pending_drain_if_needed(&handle, role);
        }
        let state = self.ensure_active_thinking_schedule(agent_id)?;
        self.persist_handle_journal(&handle);
        tracing::info!(
            agent_id,
            status = state.status.as_str(),
            revision = state.revision,
            "autonomy agent recovery completed"
        );
        Ok(state)
    }

    /// Recover every persisted autonomy agent known to the store.
    pub async fn recover_all_agents(
        self: &Arc<Self>,
    ) -> Result<Vec<(String, AutonomyState)>, AutonomyControllerError> {
        let mut out = Vec::new();
        for agent_id in self.store.list_ids()? {
            match self.recover_agent(&agent_id).await {
                Ok(state) => out.push((agent_id, state)),
                Err(error) => {
                    tracing::warn!(
                        error = %truncate_chars(&error.to_string(), 512),
                        agent_id = %agent_id,
                        status = "failed",
                        "autonomy agent recovery failed"
                    );
                }
            }
        }
        Ok(out)
    }

    fn transition_agent_status(
        self: &Arc<Self>,
        handle: &Arc<AutonomyAgentHandle>,
        status: AutonomyStatus,
    ) -> Result<AutonomyState, AutonomyControllerError> {
        let previous_status = self
            .store
            .load(&handle.agent_id)
            .map(|state| state.status.as_str())
            .unwrap_or("unknown");
        let mut patch = AutonomyPatch::new().status(status);
        if status != AutonomyStatus::Active {
            patch = patch.next_think_at(None::<String>);
        }
        let saved = self.store.apply_update_with_retry(
            &handle.agent_id,
            AutonomyActor::Controller,
            patch,
            STATE_UPDATE_RETRY_ATTEMPTS,
        )?;
        tracing::info!(
            agent_id = %handle.agent_id,
            status = saved.status.as_str(),
            previous_status,
            revision = saved.revision,
            "autonomy agent status transitioned"
        );
        if status != AutonomyStatus::Active {
            let slot = handle.slot(AutonomyRole::Thinking);
            {
                let mut queue = slot.state.lock();
                queue
                    .events
                    .retain(|event| event.kind != AutonomyEventKind::ThinkingTimer);
            }
            let mut result = saved;
            if status == AutonomyStatus::Stopped {
                let execution_slot_running = handle.slot(AutonomyRole::Execution).state.lock().running;
                let execution_in_progress = execution_slot_running
                    || matches!(
                        result.execution.status,
                        ExecutionStatus::Running | ExecutionStatus::Pending
                    );
                if execution_in_progress {
                    let patch = ExecutionPatch {
                        status: Some(ExecutionStatus::Failed),
                        result: Some(result.execution.result.clone()),
                        error: Some("execution aborted by stop".to_string()),
                        blocked: Some(false),
                        blocked_reason: Some(String::new()),
                        attempts: Some(result.execution.attempts.saturating_add(1)),
                        directive: None,
                    };
                    match self.store.apply_update_with_retry(
                        &handle.agent_id,
                        AutonomyActor::Controller,
                        AutonomyPatch::new().execution(patch),
                        STATE_UPDATE_RETRY_ATTEMPTS,
                    ) {
                        Ok(updated) => result = updated,
                        Err(error) => {
                            tracing::warn!(
                                error = %truncate_chars(&error.to_string(), 512),
                                agent_id = %handle.agent_id,
                                role = AutonomyRole::Execution.as_str(),
                                status = ExecutionStatus::Failed.as_str(),
                                "failed to settle execution state during stop"
                            );
                        }
                    }
                }
            }
            self.persist_handle_journal(handle);
            self.notify_state_update(&handle.agent_id, &result);
            Ok(result)
        } else {
            for role in [AutonomyRole::Interaction, AutonomyRole::Thinking, AutonomyRole::Execution]
            {
                self.schedule_pending_drain_if_needed(handle, role);
            }
            let latest = self.ensure_active_thinking_schedule(&handle.agent_id)?;
            self.persist_handle_journal(handle);
            self.notify_state_update(&handle.agent_id, &latest);
            Ok(latest)
        }
    }

    fn ensure_active_thinking_schedule(
        &self,
        agent_id: &str,
    ) -> Result<AutonomyState, AutonomyControllerError> {
        let state = self.store.load(agent_id)?;
        if state.status != AutonomyStatus::Active {
            return Ok(state);
        }
        if state.goal.trim().is_empty() {
            // Active without a goal stays idle: never keep a stale schedule.
            if state.next_think_at.is_some() {
                return self.apply_controller_update(
                    agent_id,
                    AutonomyPatch::new().next_think_at(None::<String>),
                );
            }
            return Ok(state);
        }
        if state.next_think_at.is_some() {
            return Ok(state);
        }
        let failures = self.backoff_failure_count(agent_id);
        let interval = self.compute_backoff_interval_for(agent_id, failures);
        let base = self.effective_now(agent_id);
        let delta = chrono::Duration::from_std(interval)
            .unwrap_or_else(|_| chrono::Duration::seconds(30));
        let next = format_datetime(base + delta);
        self.apply_controller_update(
            agent_id,
            AutonomyPatch::new().next_think_at(Some(next)),
        )
    }

    async fn cleanup_stopped_agent(
        self: &Arc<Self>,
        handle: &Arc<AutonomyAgentHandle>,
        stop_subagents: bool,
    ) {
        let agent_id = &handle.agent_id;
        let session = match self.role_session(agent_id, AutonomyRole::Execution) {
            Ok(session) => session,
            Err(error) => {
                tracing::warn!(
                    error = %truncate_chars(&error.to_string(), 512),
                    agent_id,
                    role = AutonomyRole::Execution.as_str(),
                    status = "failed",
                    "failed to resolve execution session for stop cleanup"
                );
                return;
            }
        };
        tracing::info!(
            agent_id,
            role = AutonomyRole::Execution.as_str(),
            session_id = %session.id,
            status = "stopping",
            stop_subagents,
            "autonomy stop cleanup started"
        );
        let agent_dir = crate::agent_features::agent_dir_for_registry(&self.registry);
        let subagent_controller = session
            .subagent_controller()
            .unwrap_or_else(|| SubagentController::with_agent_dir(&self.registry, agent_dir));
        subagent_controller.set_wake_enabled(&session.id, false);

        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        let mut last_abort: Option<tokio::time::Instant> = None;
        loop {
            let slot_running = handle.slot(AutonomyRole::Execution).state.lock().running;
            let session_running = session.is_running();
            if !slot_running && !session_running {
                break;
            }
            if tokio::time::Instant::now() >= deadline {
                tracing::warn!(
                    agent_id,
                    role = AutonomyRole::Execution.as_str(),
                    session_id = %session.id,
                    status = "timeout",
                    "timed out waiting for execution abort during stop"
                );
                session.abort_sync();
                break;
            }
            let should_abort = (session_running
                && last_abort.is_none_or(|at| at.elapsed() >= Duration::from_millis(100)))
                || (slot_running && last_abort.is_none());
            if should_abort {
                let _ = tokio::time::timeout(
                    Duration::from_secs(2),
                    session.send_command(json!({
                        "type": "abort",
                        "message": "autonomy agent stopped"
                    })),
                )
                .await;
                last_abort = Some(tokio::time::Instant::now());
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }

        if stop_subagents {
            let children = subagent_controller.children_of(&session);
            for info in children {
                if info.status.is_terminal() {
                    continue;
                }
                match tokio::time::timeout(
                    Duration::from_secs(5),
                    subagent_controller.stop(&session, &info.session_id),
                )
                .await
                {
                    Ok(Ok(stopped)) => {
                        if !stopped.status.is_terminal() {
                            tracing::warn!(
                                agent_id,
                                role = AutonomyRole::Execution.as_str(),
                                session_id = %session.id,
                                child_session_id = %info.session_id,
                                status = stopped.status.as_str(),
                                "autonomy stop left subagent non-terminal"
                            );
                        }
                    }
                    Ok(Err(error)) => {
                        tracing::warn!(
                            error = %truncate_chars(&error.to_string(), 512),
                            agent_id,
                            role = AutonomyRole::Execution.as_str(),
                            session_id = %session.id,
                            child_session_id = %info.session_id,
                            status = "failed",
                            "failed to stop autonomy execution subagent"
                        );
                    }
                    Err(_) => {
                        tracing::warn!(
                            agent_id,
                            role = AutonomyRole::Execution.as_str(),
                            session_id = %session.id,
                            child_session_id = %info.session_id,
                            status = "timeout",
                            "timed out stopping autonomy execution subagent"
                        );
                    }
                }
            }
        }
    }

    fn role_allowed(&self, agent_id: &str, role: AutonomyRole) -> bool {
        match role {
            // Interaction always responds (even when paused/stopped) per spec.
            AutonomyRole::Interaction => true,
            AutonomyRole::Thinking | AutonomyRole::Execution => self
                .store
                .load(agent_id)
                .map(|state| state.status == AutonomyStatus::Active)
                .unwrap_or(false),
        }
    }

    fn enqueue_event(
        self: &Arc<Self>,
        handle: &Arc<AutonomyAgentHandle>,
        role: AutonomyRole,
        event: AutonomyEvent,
    ) {
        let allowed = self.role_allowed(&handle.agent_id, role);
        let slot = handle.slot(role);
        let capacity = self.config.event_queue_capacity.max(1);
        let should_spawn = {
            let mut queue = slot.state.lock();
            while queue.events.len() >= capacity {
                let Some(dropped) = queue.events.pop_front() else {
                    break;
                };
                queue.dropped += 1;
                tracing::warn!(
                    agent_id = %handle.agent_id,
                    role = role.as_str(),
                    event_type = dropped.kind.as_str(),
                    event_id = %dropped.event_id,
                    status = "dropped",
                    "autonomy event queue is full; dropped oldest event"
                );
            }
            queue.events.push_back(event);
            if allowed && !queue.running {
                queue.running = true;
                true
            } else {
                false
            }
        };
        if should_spawn {
            self.spawn_drain(Arc::clone(handle), role);
        }
    }

    fn schedule_pending_drain_if_needed(
        self: &Arc<Self>,
        handle: &Arc<AutonomyAgentHandle>,
        role: AutonomyRole,
    ) {
        if !self.role_allowed(&handle.agent_id, role) {
            return;
        }
        let slot = handle.slot(role);
        let should_spawn = {
            let mut queue = slot.state.lock();
            if !queue.running && !queue.events.is_empty() {
                queue.running = true;
                true
            } else {
                false
            }
        };
        if should_spawn {
            self.spawn_drain(Arc::clone(handle), role);
        }
    }

    fn spawn_drain(self: &Arc<Self>, handle: Arc<AutonomyAgentHandle>, role: AutonomyRole) {
        let controller = Arc::clone(self);
        match tokio::runtime::Handle::try_current() {
            Ok(runtime) => {
                runtime.spawn(async move {
                    controller.drain_role(handle, role).await;
                });
            }
            Err(_) => {
                let slot = handle.slot(role);
                let mut queue = slot.state.lock();
                queue.running = false;
                tracing::warn!(
                    agent_id = %handle.agent_id,
                    role = role.as_str(),
                    status = "failed",
                    "autonomy event queued without a tokio runtime; drain not started"
                );
            }
        }
    }

    fn spawn_adjustment(
        self: &Arc<Self>,
        handle: Arc<AutonomyAgentHandle>,
        event: AutonomyEvent,
        mode: RoleDispatchMode,
    ) {
        let controller = Arc::clone(self);
        match tokio::runtime::Handle::try_current() {
            Ok(runtime) => {
                runtime.spawn(async move {
                    controller.deliver_adjustment(handle, event, mode).await;
                });
            }
            Err(_) => {
                self.fallback_adjustment(&handle, event);
            }
        }
    }

    async fn deliver_adjustment(
        self: &Arc<Self>,
        handle: Arc<AutonomyAgentHandle>,
        event: AutonomyEvent,
        mode: RoleDispatchMode,
    ) {
        let result = async {
            let session = self.role_session(&handle.agent_id, AutonomyRole::Execution)?;
            let state = self.store.load(&handle.agent_id)?;
            let prompt = roles::build_wake_prompt_with_extra(
                AutonomyRole::Execution,
                &handle.agent_id,
                &state,
                std::slice::from_ref(&event),
                handle.options.system_prompt.as_deref(),
            );
            let turn = RoleTurn {
                agent_id: handle.agent_id.clone(),
                role: AutonomyRole::Execution,
                session,
                events: vec![event.clone()],
                prompt,
                mode,
            };
            self.runner.run_turn(turn).await.map_err(|error| {
                AutonomyControllerError::Session(format!(
                    "failed to deliver execution adjustment: {error}"
                ))
            })
        }
        .await;
        if let Err(error) = result {
            tracing::warn!(
                error = %truncate_chars(&error.to_string(), 512),
                agent_id = %handle.agent_id,
                role = AutonomyRole::Execution.as_str(),
                event_type = event.kind.as_str(),
                event_id = %event.event_id,
                mode = ?mode,
                status = "failed",
                "failed to deliver execution adjustment; requeueing fallback event"
            );
            self.fallback_adjustment(&handle, event);
        }
    }

    fn fallback_adjustment(
        self: &Arc<Self>,
        handle: &Arc<AutonomyAgentHandle>,
        event: AutonomyEvent,
    ) {
        let slot = handle.slot(AutonomyRole::Execution);
        {
            let mut queue = slot.state.lock();
            queue
                .adjustments
                .retain(|pending| pending.event_id != event.event_id);
            if !queue
                .events
                .iter()
                .any(|pending| pending.event_id == event.event_id)
            {
                queue.events.push_back(event);
            }
        }
        self.persist_handle_journal(handle);
        self.schedule_pending_drain_if_needed(handle, AutonomyRole::Execution);
    }

    async fn drain_role(self: &Arc<Self>, handle: Arc<AutonomyAgentHandle>, role: AutonomyRole) {
        loop {
            let window = self.config.event_batch_window;
            if !window.is_zero() {
                tokio::time::sleep(window).await;
            }
            let batch: Vec<AutonomyEvent> = {
                let slot = handle.slot(role);
                let mut queue = slot.state.lock();
                if !self.role_allowed(&handle.agent_id, role) || queue.events.is_empty() {
                    queue.running = false;
                    return;
                }
                let max = self.config.max_events_per_turn.max(1);
                let count = queue.events.len().min(max);
                let batch: Vec<AutonomyEvent> = queue.events.drain(..count).collect();
                if role == AutonomyRole::Execution {
                    queue.active_turn = true;
                }
                queue.in_flight = batch.clone();
                batch
            };
            self.persist_handle_journal(&handle);

            let session = match self.role_session(&handle.agent_id, role) {
                Ok(session) => session,
                Err(error) => {
                    tracing::warn!(
                        error = %truncate_chars(&error.to_string(), 512),
                        agent_id = %handle.agent_id,
                        role = role.as_str(),
                        status = "failed",
                        "failed to resolve autonomy role session for wake"
                    );
                    self.requeue_front_and_stop(&handle, role, batch);
                    self.persist_handle_journal(&handle);
                    return;
                }
            };
            let state = match self.store.load(&handle.agent_id) {
                Ok(state) => state,
                Err(error) => {
                    tracing::warn!(
                        error = %truncate_chars(&error.to_string(), 512),
                        agent_id = %handle.agent_id,
                        role = role.as_str(),
                        session_id = %session.id,
                        status = "failed",
                        "failed to load autonomy state for wake"
                    );
                    self.requeue_front_and_stop(&handle, role, batch);
                    self.persist_handle_journal(&handle);
                    return;
                }
            };

            if !self.role_allowed(&handle.agent_id, role) {
                self.requeue_front_and_stop(&handle, role, batch);
                self.persist_handle_journal(&handle);
                return;
            }

            let start_entry_count = session_entry_count(&session.path);
            let primary_event_id = batch
                .first()
                .map(|event| event.event_id.as_str())
                .unwrap_or("");
            let primary_event_type = batch
                .first()
                .map(|event| event.kind.as_str())
                .unwrap_or("batch");
            tracing::info!(
                agent_id = %handle.agent_id,
                role = role.as_str(),
                session_id = %session.id,
                event_type = primary_event_type,
                event_id = primary_event_id,
                event_count = batch.len(),
                status = "started",
                "autonomy role turn started"
            );
            let prompt = roles::build_wake_prompt_with_extra(
                role,
                &handle.agent_id,
                &state,
                &batch,
                handle.options.system_prompt.as_deref(),
            );
            let execution_run = if role == AutonomyRole::Execution {
                let run = ExecutionRunStarted {
                    agent_id: handle.agent_id.clone(),
                    channel_id: state.channel_id.clone(),
                    run_id: format!("run_{}", uuid::Uuid::new_v4()),
                    session_id: session.id.clone(),
                    directive: execution_directive_summary(&state, &batch),
                    started_at: now_iso(),
                    entry_start: start_entry_count,
                };
                self.notify_execution_started(run.clone()).await;
                Some(run)
            } else {
                None
            };
            let turn = RoleTurn {
                agent_id: handle.agent_id.clone(),
                role,
                session: Arc::clone(&session),
                events: batch.clone(),
                prompt,
                mode: RoleDispatchMode::Prompt,
            };
            let interaction_auth_guard = if role == AutonomyRole::Interaction {
                let allowed = interaction_management_allowed_for_batch(&batch);
                self.interaction_management_auth
                    .lock()
                    .insert(handle.agent_id.clone(), allowed);
                Some(InteractionAuthGuard {
                    map: &self.interaction_management_auth,
                    agent_id: handle.agent_id.clone(),
                })
            } else {
                None
            };
            let run_result = self.runner.run_turn(turn).await;
            drop(interaction_auth_guard);
            match &run_result {
                Ok(()) => tracing::info!(
                    agent_id = %handle.agent_id,
                    role = role.as_str(),
                    session_id = %session.id,
                    event_type = primary_event_type,
                    event_id = primary_event_id,
                    status = "completed",
                    "autonomy role turn completed"
                ),
                Err(error) => tracing::warn!(
                    error = %truncate_chars(error, 512),
                    agent_id = %handle.agent_id,
                    role = role.as_str(),
                    session_id = %session.id,
                    event_type = primary_event_type,
                    event_id = primary_event_id,
                    status = "failed",
                    "autonomy role turn failed"
                ),
            }

            if role == AutonomyRole::Execution {
                let slot = handle.slot(role);
                let mut queue = slot.state.lock();
                queue.active_turn = false;
                queue.adjustments.clear();
            }

            match role {
                AutonomyRole::Interaction => match &run_result {
                    Ok(()) => {
                        self.deliver_interaction_outputs(
                            &handle,
                            &batch,
                            &session.path,
                            &session.id,
                            start_entry_count,
                        )
                        .await;
                    }
                    Err(_) => {
                        let mut metrics = self.metrics.lock();
                        let entry = metrics.entry(handle.agent_id.clone()).or_default();
                        entry.interaction_failures = entry.interaction_failures.saturating_add(1);
                    }
                },
                AutonomyRole::Thinking => {
                    self.finish_thinking_turn(&handle, run_result.is_ok());
                }
                AutonomyRole::Execution => {
                    let run = execution_run
                        .as_ref()
                        .expect("execution run context exists for execution role");
                    self.finish_execution_turn(
                        &handle,
                        &session.path,
                        start_entry_count,
                        &run_result,
                        &state,
                        run,
                    )
                    .await;
                }
            }
            {
                let slot = handle.slot(role);
                let mut queue = slot.state.lock();
                queue.in_flight.clear();
            }
            self.persist_handle_journal(&handle);
        }
    }

    fn requeue_front_and_stop(
        self: &Arc<Self>,
        handle: &Arc<AutonomyAgentHandle>,
        role: AutonomyRole,
        batch: Vec<AutonomyEvent>,
    ) {
        let slot = handle.slot(role);
        let mut queue = slot.state.lock();
        for event in batch.into_iter().rev() {
            queue.events.push_front(event);
        }
        queue.in_flight.clear();
        queue.running = false;
        if role == AutonomyRole::Execution {
            queue.active_turn = false;
        }
    }

    async fn deliver_interaction_outputs(
        self: &Arc<Self>,
        handle: &Arc<AutonomyAgentHandle>,
        batch: &[AutonomyEvent],
        session_path: &Path,
        session_id: &str,
        start_entry_count: usize,
    ) {
        let has_output_event = batch.iter().any(|event| {
            matches!(
                event.kind,
                AutonomyEventKind::InputMessage | AutonomyEventKind::NotificationRequested
            )
        });
        if !has_output_event {
            return;
        }
        let Some(adapter) = self.output_adapter() else {
            tracing::warn!(
                agent_id = %handle.agent_id,
                role = AutonomyRole::Interaction.as_str(),
                session_id,
                status = "skipped",
                "no output adapter configured; interaction output is not delivered"
            );
            return;
        };
        let final_text = final_assistant_text(session_path, start_entry_count).unwrap_or_default();
        for event in batch {
            match event.kind {
                AutonomyEventKind::InputMessage => {
                    let Some(message_id) = event_payload_message_id(event) else {
                        continue;
                    };
                    let text = final_text.trim().to_string();
                    if text.is_empty() {
                        tracing::warn!(
                            agent_id = %handle.agent_id,
                            role = AutonomyRole::Interaction.as_str(),
                            session_id,
                            event_type = event.kind.as_str(),
                            event_id = %event.event_id,
                            status = "empty_reply",
                            "interaction turn produced no assistant text for reply"
                        );
                        continue;
                    }
                    let mut message = OutboundMessage::reply(
                        format!("out:{}", event.event_id),
                        message_id.clone(),
                        text,
                    )
                    .with_event_id(event.event_id.clone())
                    .with_agent_id(handle.agent_id.clone());
                    if let Some(conversation_id) =
                        payload_str(event, "conversationId").or_else(|| payload_str(event, "conversation_id"))
                    {
                        message = message.with_conversation_id(conversation_id);
                    }
                    if let Some(sender) = payload_str(event, "sender") {
                        message = message.with_sender(sender);
                    }
                    if let Err(error) = adapter.send(message).await {
                        tracing::warn!(
                            error = %truncate_chars(&error, 512),
                            agent_id = %handle.agent_id,
                            role = AutonomyRole::Interaction.as_str(),
                            session_id,
                            event_type = event.kind.as_str(),
                            event_id = %event.event_id,
                            status = "send_failed",
                            "output adapter failed to send reply"
                        );
                    } else {
                        tracing::info!(
                            agent_id = %handle.agent_id,
                            role = AutonomyRole::Interaction.as_str(),
                            session_id,
                            event_type = event.kind.as_str(),
                            event_id = %event.event_id,
                            status = "reply_sent",
                            "autonomy reply delivered to output adapter"
                        );
                    }
                }
                AutonomyEventKind::NotificationRequested => {
                    let text = if final_text.trim().is_empty() {
                        event.summary.clone()
                    } else {
                        final_text.trim().to_string()
                    };
                    let mut message = OutboundMessage::notification(
                        format!("out:{}", event.event_id),
                        text,
                    )
                    .with_event_id(event.event_id.clone())
                    .with_agent_id(handle.agent_id.clone());
                    if let Some(conversation_id) =
                        payload_str(event, "conversationId").or_else(|| payload_str(event, "conversation_id"))
                    {
                        message = message.with_conversation_id(conversation_id);
                    }
                    if let Some(reply_to) = payload_str(event, "inReplyTo")
                        .or_else(|| payload_str(event, "messageId"))
                    {
                        message = message.with_in_reply_to(reply_to);
                    }
                    if let Err(error) = adapter.send(message).await {
                        tracing::warn!(
                            error = %truncate_chars(&error, 512),
                            agent_id = %handle.agent_id,
                            role = AutonomyRole::Interaction.as_str(),
                            session_id,
                            event_type = event.kind.as_str(),
                            event_id = %event.event_id,
                            status = "send_failed",
                            "output adapter failed to send notification"
                        );
                    } else {
                        tracing::info!(
                            agent_id = %handle.agent_id,
                            role = AutonomyRole::Interaction.as_str(),
                            session_id,
                            event_type = event.kind.as_str(),
                            event_id = %event.event_id,
                            status = "notification_sent",
                            "autonomy notification delivered to output adapter"
                        );
                    }
                }
                _ => {}
            }
        }
    }

    fn finish_thinking_turn(
        self: &Arc<Self>,
        handle: &Arc<AutonomyAgentHandle>,
        success: bool,
    ) {
        let agent_id = &handle.agent_id;
        {
            let mut metrics = self.metrics.lock();
            let entry = metrics.entry(agent_id.clone()).or_default();
            if success {
                entry.thinking_failures = 0;
            } else {
                entry.thinking_failures = entry.thinking_failures.saturating_add(1);
            }
        }
        self.maybe_pause_for_failures(agent_id);
        self.reschedule_next_thinking(agent_id);
        self.persist_journal(agent_id);
    }

    fn reschedule_next_thinking(&self, agent_id: &str) {
        let state = match self.store.load(agent_id) {
            Ok(state) => state,
            Err(error) => {
                tracing::warn!(
                    error = %truncate_chars(&error.to_string(), 512),
                    agent_id,
                    role = AutonomyRole::Thinking.as_str(),
                    status = "failed",
                    "failed to load state for thinking schedule"
                );
                return;
            }
        };
        if state.status == AutonomyStatus::Active && !state.goal.trim().is_empty() {
            let failures = self.backoff_failure_count(agent_id);
            let interval = self.compute_backoff_interval_for(agent_id, failures);
            let base = self.effective_now(agent_id);
            let delta = chrono::Duration::from_std(interval)
                .unwrap_or_else(|_| chrono::Duration::seconds(30));
            let next = format_datetime(base + delta);
            match self.apply_controller_update(
                agent_id,
                AutonomyPatch::new().next_think_at(Some(next.clone())),
            ) {
                Ok(_) => tracing::info!(
                    agent_id,
                    role = AutonomyRole::Thinking.as_str(),
                    status = "scheduled",
                    next_think_at = %next,
                    failures,
                    interval_ms = interval.as_millis() as u64,
                    "autonomy thinking wake rescheduled"
                ),
                Err(error) => tracing::warn!(
                    error = %truncate_chars(&error.to_string(), 512),
                    agent_id,
                    role = AutonomyRole::Thinking.as_str(),
                    status = "failed",
                    "failed to schedule next thinking wake"
                ),
            }
        } else if state.next_think_at.is_some() {
            let _ = self.apply_controller_update(
                agent_id,
                AutonomyPatch::new().next_think_at(None::<String>),
            );
        }
    }

    async fn finish_execution_turn(
        self: &Arc<Self>,
        handle: &Arc<AutonomyAgentHandle>,
        session_path: &Path,
        start_entry_count: usize,
        run_result: &Result<(), String>,
        pre_state: &AutonomyState,
        run: &ExecutionRunStarted,
    ) {
        let agent_id = &handle.agent_id;
        let current = match self.store.load(agent_id) {
            Ok(state) => state,
            Err(error) => {
                tracing::warn!(
                    error = %truncate_chars(&error.to_string(), 512),
                    agent_id,
                    role = AutonomyRole::Execution.as_str(),
                    status = "failed",
                    "failed to load state after execution turn"
                );
                let finished = ExecutionRunFinished {
                    agent_id: run.agent_id.clone(),
                    channel_id: run.channel_id.clone(),
                    run_id: run.run_id.clone(),
                    session_id: run.session_id.clone(),
                    directive: run.directive.clone(),
                    started_at: run.started_at.clone(),
                    entry_start: run.entry_start,
                    entry_end: session_entry_count(session_path),
                    status: "failed".to_string(),
                    summary: truncate_chars(
                        &final_assistant_text(session_path, start_entry_count)
                            .map(|text| text.trim().to_string())
                            .unwrap_or_default(),
                        MAX_EXECUTION_RUN_SUMMARY_CHARS,
                    ),
                    error: Some(format!(
                        "failed to load state after execution turn: {error}"
                    )),
                    finished_at: now_iso(),
                };
                self.notify_execution_finished(finished).await;
                return;
            }
        };
        let final_text = final_assistant_text(session_path, start_entry_count);
        let self_settled = execution_self_settled(&pre_state.execution, &current.execution);
        let pre_completed_nonempty = pre_state.execution.status == ExecutionStatus::Completed
            && !pre_state.execution.result.trim().is_empty();
        let aborted_by_stop = current.status == AutonomyStatus::Stopped;

        if !self_settled && !pre_completed_nonempty {
            let patch = match run_result {
                Ok(()) if !aborted_by_stop => {
                    let text = final_text
                        .map(|text| truncate_chars(text.trim(), MAX_EXECUTION_SUMMARY_CHARS))
                        .filter(|text| !text.is_empty())
                        .unwrap_or_else(|| "execution completed".to_string());
                    ExecutionPatch {
                        status: Some(ExecutionStatus::Completed),
                        result: Some(text),
                        error: Some(String::new()),
                        blocked: Some(false),
                        blocked_reason: Some(String::new()),
                        attempts: Some(pre_state.execution.attempts.saturating_add(1)),
                        directive: None,
                    }
                }
                Ok(()) => {
                    let result_text = final_text
                        .map(|text| truncate_chars(text.trim(), MAX_EXECUTION_SUMMARY_CHARS))
                        .unwrap_or_default();
                    ExecutionPatch {
                        status: Some(ExecutionStatus::Failed),
                        result: Some(result_text),
                        error: Some("execution aborted by stop".to_string()),
                        blocked: Some(false),
                        blocked_reason: Some(String::new()),
                        attempts: Some(pre_state.execution.attempts.saturating_add(1)),
                        directive: None,
                    }
                }
                Err(error) => {
                    let error_text = truncate_chars(error, MAX_EXECUTION_SUMMARY_CHARS);
                    let result_text = final_text
                        .map(|text| truncate_chars(text.trim(), MAX_EXECUTION_SUMMARY_CHARS))
                        .unwrap_or_default();
                    ExecutionPatch {
                        status: Some(ExecutionStatus::Failed),
                        result: Some(result_text),
                        error: Some(error_text),
                        blocked: Some(false),
                        blocked_reason: Some(String::new()),
                        attempts: Some(pre_state.execution.attempts.saturating_add(1)),
                        directive: None,
                    }
                }
            };
            let final_status = patch.status.unwrap_or(ExecutionStatus::Failed);
            tracing::info!(
                agent_id,
                role = AutonomyRole::Execution.as_str(),
                status = final_status.as_str(),
                self_settled = false,
                aborted_by_stop,
                attempts = pre_state.execution.attempts.saturating_add(1),
                "autonomy execution settled"
            );
            self.record_execution_outcome(agent_id, final_status);
            self.maybe_pause_for_failures(agent_id);
            if let Err(error) = self.apply_role_update(
                agent_id,
                AutonomyRole::Execution,
                AutonomyPatch::new().execution(patch),
            ) {
                tracing::warn!(
                    error = %truncate_chars(&error.to_string(), 512),
                    agent_id,
                    role = AutonomyRole::Execution.as_str(),
                    status = final_status.as_str(),
                    "failed to settle execution result"
                );
            }
            self.reschedule_next_thinking(agent_id);
            self.persist_journal(agent_id);
            let post_state = self.store.load(agent_id).unwrap_or_else(|_| current.clone());
            let finished = execution_run_finished(
                run,
                run_result,
                &post_state,
                aborted_by_stop,
                session_path,
                start_entry_count,
            );
            self.notify_execution_finished(finished).await;
            return;
        }

        let outcome_status = if self_settled {
            current.execution.status
        } else if run_result.is_ok() && !aborted_by_stop {
            ExecutionStatus::Completed
        } else {
            ExecutionStatus::Failed
        };
        tracing::info!(
            agent_id,
            role = AutonomyRole::Execution.as_str(),
            status = outcome_status.as_str(),
            self_settled,
            aborted_by_stop,
            attempts = current.execution.attempts,
            "autonomy execution settled"
        );
        self.record_execution_outcome(agent_id, outcome_status);
        self.maybe_pause_for_failures(agent_id);
        if !pre_completed_nonempty {
            self.reschedule_next_thinking(agent_id);
        }
        self.persist_journal(agent_id);
        let post_state = self.store.load(agent_id).unwrap_or_else(|_| current.clone());
        let finished = execution_run_finished(
            run,
            run_result,
            &post_state,
            aborted_by_stop,
            session_path,
            start_entry_count,
        );
        self.notify_execution_finished(finished).await;
    }

    fn record_execution_outcome(&self, agent_id: &str, status: ExecutionStatus) {
        let mut metrics = self.metrics.lock();
        let entry = metrics.entry(agent_id.to_string()).or_default();
        match status {
            ExecutionStatus::Completed => {
                entry.execution_failures = 0;
            }
            ExecutionStatus::Failed | ExecutionStatus::Blocked => {
                entry.execution_failures = entry.execution_failures.saturating_add(1);
            }
            _ => {}
        }
    }

    fn backoff_failure_count(&self, agent_id: &str) -> u32 {
        self.metrics
            .lock()
            .get(agent_id)
            .map(|metrics| metrics.thinking_failures.max(metrics.execution_failures))
            .unwrap_or(0)
    }

    fn compute_backoff_interval_for(&self, agent_id: &str, failures: u32) -> Duration {
        let base = self
            .thinking_interval(agent_id)
            .unwrap_or(self.config.thinking_min_interval)
            .max(Duration::from_millis(1));
        let max = self.config.thinking_max_interval.max(base);
        if failures == 0 {
            return base;
        }
        let factor = self.config.thinking_backoff_factor.max(1) as u128;
        let mut millis = base.as_millis().max(1);
        let max_millis = max.as_millis().max(1);
        for _ in 0..failures {
            millis = millis.saturating_mul(factor);
            if millis >= max_millis {
                return max;
            }
        }
        Duration::from_millis(millis.min(max_millis).min(u64::MAX as u128) as u64)
    }

    fn maybe_pause_for_failures(self: &Arc<Self>, agent_id: &str) -> bool {
        let threshold = self.config.max_consecutive_failures;
        if threshold == 0 {
            return false;
        }
        let (thinking, execution) = {
            let metrics = self.metrics.lock();
            let Some(metrics) = metrics.get(agent_id) else {
                return false;
            };
            (metrics.thinking_failures, metrics.execution_failures)
        };
        let count = thinking.max(execution);
        if count < threshold {
            return false;
        }
        let state = match self.store.load(agent_id) {
            Ok(state) => state,
            Err(_) => return false,
        };
        if state.status != AutonomyStatus::Active {
            return false;
        }
        if let Err(error) = self.apply_controller_update(
            agent_id,
            AutonomyPatch::new()
                .status(AutonomyStatus::Paused)
                .next_think_at(None::<String>),
        ) {
            tracing::warn!(
                error = %truncate_chars(&error.to_string(), 512),
                agent_id,
                status = AutonomyStatus::Paused.as_str(),
                "failed to pause autonomy agent after failures"
            );
            return false;
        }
        tracing::info!(
            agent_id,
            status = AutonomyStatus::Paused.as_str(),
            thinking_failures = thinking,
            execution_failures = execution,
            failure_count = count,
            event_type = "notification.requested",
            "autonomy agent auto-paused after consecutive failures"
        );
        let summary = format!(
            "Autonomy agent {agent_id} paused after {count} consecutive failures (thinking={thinking}, execution={execution})."
        );
        let event = AutonomyEvent::notification_requested("controller", summary).with_payload(
            json!({
                "reason": "consecutive_failures",
                "failureCount": count,
                "thinkingFailures": thinking,
                "executionFailures": execution,
            }),
        );
        if let Err(error) = self.route_event(agent_id, event) {
            tracing::warn!(
                error = %truncate_chars(&error.to_string(), 512),
                agent_id,
                event_type = "notification.requested",
                status = "failed",
                "failed to route failure pause notification"
            );
        }
        self.persist_journal(agent_id);
        true
    }

    fn record_clock(&self, agent_id: &str, now: DateTime<Utc>) {
        let mut clocks = self.agent_clocks.lock();
        match clocks.get_mut(agent_id) {
            Some(existing) => {
                if now > *existing {
                    *existing = now;
                }
            }
            None => {
                clocks.insert(agent_id.to_string(), now);
            }
        }
    }

    fn effective_now(&self, agent_id: &str) -> DateTime<Utc> {
        let real = Utc::now();
        self.agent_clocks
            .lock()
            .get(agent_id)
            .copied()
            .filter(|stored| *stored > real)
            .unwrap_or(real)
    }

    /// Send a command directly to a role session (helper for future adapters
    /// and tests; bypasses role queues and should not be used for cross-role
    /// routing).
    pub async fn send_role_command(
        self: &Arc<Self>,
        agent_id: &str,
        role: AutonomyRole,
        command: serde_json::Value,
    ) -> Result<serde_json::Value, AutonomyControllerError> {
        let session = self.role_session(agent_id, role)?;
        Ok(session.send_command(command).await?)
    }
}

fn dispatch_mode_for_event(event: &AutonomyEvent) -> RoleDispatchMode {
    let steer_flag = event
        .payload
        .get("steer")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let mode = event
        .payload
        .get("mode")
        .and_then(Value::as_str)
        .map(|value| value.trim().to_ascii_lowercase());
    if steer_flag || matches!(mode.as_deref(), Some("steer")) {
        RoleDispatchMode::Steer
    } else {
        RoleDispatchMode::FollowUp
    }
}

struct InteractionAuthGuard<'a> {
    map: &'a Mutex<HashMap<String, bool>>,
    agent_id: String,
}

impl Drop for InteractionAuthGuard<'_> {
    fn drop(&mut self) {
        self.map.lock().remove(&self.agent_id);
    }
}

fn interaction_management_allowed_for_batch(batch: &[AutonomyEvent]) -> bool {
    for event in batch {
        if event.kind != AutonomyEventKind::InputMessage {
            continue;
        }
        let payload = &event.payload;
        let flag = payload
            .get("metadata")
            .and_then(|metadata| {
                metadata
                    .get("canManage")
                    .or_else(|| metadata.get("can_manage"))
            })
            .or_else(|| payload.get("canManage"))
            .or_else(|| payload.get("can_manage"))
            .and_then(Value::as_bool);
        if flag == Some(false) {
            return false;
        }
    }
    true
}

fn event_payload_message_id(event: &AutonomyEvent) -> Option<String> {
    payload_str(event, "messageId").or_else(|| payload_str(event, "message_id"))
}

fn payload_str(event: &AutonomyEvent, key: &str) -> Option<String> {
    event
        .payload
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
}

fn execution_directive_summary(state: &AutonomyState, batch: &[AutonomyEvent]) -> String {
    let from_state = state.execution.directive.trim();
    if !from_state.is_empty() {
        return truncate_chars(from_state, MAX_EXECUTION_RUN_SUMMARY_CHARS);
    }
    batch
        .iter()
        .map(|event| event.summary.trim())
        .find(|summary| !summary.is_empty())
        .map(|summary| truncate_chars(summary, MAX_EXECUTION_RUN_SUMMARY_CHARS))
        .unwrap_or_else(|| "execution".to_string())
}

fn execution_run_finished(
    run: &ExecutionRunStarted,
    run_result: &Result<(), String>,
    post_state: &AutonomyState,
    aborted_by_stop: bool,
    session_path: &Path,
    start_entry_count: usize,
) -> ExecutionRunFinished {
    let run_aborted = matches!(
        run_result,
        Err(error) if error.to_ascii_lowercase().contains("aborted")
    );
    let stopped = aborted_by_stop || post_state.status == AutonomyStatus::Stopped;
    let execution_status = post_state.execution.status;
    let status = if stopped || run_aborted {
        "aborted"
    } else if run_result.is_err()
        || matches!(
            execution_status,
            ExecutionStatus::Failed
                | ExecutionStatus::Blocked
                | ExecutionStatus::Running
                | ExecutionStatus::Pending
        )
    {
        "failed"
    } else {
        "succeeded"
    };

    let state_result = post_state.execution.result.trim();
    let assistant_text = final_assistant_text(session_path, start_entry_count)
        .map(|text| text.trim().to_string())
        .filter(|text| !text.is_empty());
    let summary_source = if !state_result.is_empty() {
        state_result.to_string()
    } else {
        assistant_text.unwrap_or_default()
    };
    let summary = truncate_chars(&summary_source, MAX_EXECUTION_RUN_SUMMARY_CHARS);

    let mut error_text = post_state.execution.error.trim().to_string();
    if error_text.is_empty() {
        if let Err(error) = run_result {
            if !error.trim().is_empty() {
                error_text = error.trim().to_string();
            }
        }
    }
    let error = if error_text.is_empty() {
        None
    } else {
        Some(truncate_chars(&error_text, MAX_EXECUTION_RUN_SUMMARY_CHARS))
    };

    ExecutionRunFinished {
        agent_id: run.agent_id.clone(),
        channel_id: run.channel_id.clone(),
        run_id: run.run_id.clone(),
        session_id: run.session_id.clone(),
        directive: run.directive.clone(),
        started_at: run.started_at.clone(),
        entry_start: run.entry_start,
        entry_end: session_entry_count(session_path),
        status: status.to_string(),
        summary,
        error,
        finished_at: now_iso(),
    }
}

fn session_entry_count(path: &Path) -> usize {
    crate::sessions::read_session(path)
        .map(|session| session.entries.len())
        .unwrap_or(0)
}

fn latest_assistant_text(path: &Path) -> Option<String> {
    let session = crate::sessions::read_session(path).ok()?;
    let mut final_text = None;
    for entry in session.entries.iter() {
        if entry.get("type").and_then(Value::as_str) == Some("message")
            && entry.pointer("/message/role").and_then(Value::as_str) == Some("assistant")
        {
            let text = crate::sessions::message_text(entry);
            if !text.trim().is_empty() {
                final_text = Some(text);
            }
        }
    }
    final_text
}

fn final_assistant_text(path: &Path, start_entry_count: usize) -> Option<String> {
    let session = crate::sessions::read_session(path).ok()?;
    let entries = if start_entry_count <= session.entries.len() {
        &session.entries[start_entry_count..]
    } else {
        &session.entries[..]
    };
    let mut final_text = None;
    for entry in entries {
        if entry.get("type").and_then(Value::as_str) == Some("message")
            && entry.pointer("/message/role").and_then(Value::as_str) == Some("assistant")
        {
            let text = crate::sessions::message_text(entry);
            if !text.trim().is_empty() {
                final_text = Some(text);
            }
        }
    }
    final_text
}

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

fn execution_self_settled(before: &ExecutionState, after: &ExecutionState) -> bool {
    let status_changed = after.status != before.status;
    let result_changed =
        after.result != before.result && !after.result.trim().is_empty();
    let error_changed = after.error != before.error && !after.error.trim().is_empty();
    let blocked_changed = after.blocked != before.blocked && after.blocked;
    let reason_changed = after.blocked_reason != before.blocked_reason
        && !after.blocked_reason.trim().is_empty();
    if !status_changed && !result_changed && !error_changed && !blocked_changed && !reason_changed {
        return false;
    }
    let terminal = matches!(
        after.status,
        ExecutionStatus::Completed | ExecutionStatus::Failed | ExecutionStatus::Blocked
    );
    terminal || result_changed || error_changed || blocked_changed || reason_changed
}

fn cleanup_created_sessions(
    registry: &AgentRegistry,
    sessions: &[Arc<SessionRuntime>],
) {
    for runtime in sessions {
        registry.remove(&runtime.id);
        if runtime.path.is_file() {
            let _ = std::fs::remove_file(&runtime.path);
        }
    }
}

fn parse_datetime(value: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(value)
        .ok()
        .map(|value| value.with_timezone(&Utc))
}

fn format_datetime(value: DateTime<Utc>) -> String {
    value.to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn execution_patch_touches_result(execution: &ExecutionPatch) -> bool {
    let terminal_status = execution.status.is_some_and(|status| {
        matches!(
            status,
            ExecutionStatus::Completed | ExecutionStatus::Failed | ExecutionStatus::Blocked
        )
    });
    terminal_status
        || execution.result.is_some()
        || execution.error.is_some()
        || execution.blocked.is_some()
        || execution.blocked_reason.is_some()
}

fn summarize_requirement(state: &AutonomyState) -> String {
    let rules = if state.rules.is_empty() {
        String::new()
    } else {
        format!("; rules: {}", state.rules.join(" | "))
    };
    format!("goal: {}{rules}", state.goal)
}

fn summarize_execution(state: &AutonomyState) -> String {
    let mut parts = vec![format!("status={}", state.execution.status.as_str())];
    if !state.execution.result.trim().is_empty() {
        parts.push(format!("result={}", state.execution.result.trim()));
    }
    if !state.execution.error.trim().is_empty() {
        parts.push(format!("error={}", state.execution.error.trim()));
    }
    if state.execution.blocked {
        parts.push(format!(
            "blocked={}",
            if state.execution.blocked_reason.trim().is_empty() {
                "true"
            } else {
                state.execution.blocked_reason.trim()
            }
        ));
    }
    if state.execution.attempts > 0 {
        parts.push(format!("attempts={}", state.execution.attempts));
    }
    parts.join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sessions::custom::is_autonomy_role_type;
    use crate::sessions::{
        build_context, read_session, resolve_session_settings, DEFAULT_TAIL,
    };
    use quickpi_ai::providers::faux::{faux_assistant_message, FauxBlock, FauxProvider, FauxScript, FauxStep};
    use quickpi_ai::types::{
        Api, Content, Context, Message, StopReason, UserContent,
    };
    use serde_json::Value;
    use sqlx::sqlite::SqlitePoolOptions;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use tokio_util::sync::CancellationToken;

    struct TestEnv {
        registry: Arc<AgentRegistry>,
        controller: Arc<AutonomyController>,
        pool: crate::database::DbPool,
        project: PathBuf,
    }

    async fn test_pool() -> crate::database::DbPool {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        sqlx::migrate!("./migrations").run(&pool).await.unwrap();
        pool
    }

    async fn setup(temp: &tempfile::TempDir, script: FauxScript) -> TestEnv {
        let pool = test_pool().await;
        let config = crate::sessions::SessionConfig::new(
            temp.path().join("agent").join("sessions"),
            temp.path().join("cache"),
        );
        std::fs::create_dir_all(&config.sessions_dir).unwrap();
        let registry = AgentRegistry::new(config, pool.clone(), Vec::new());
        let model = quickpi_ai::Model::new(
            "faux-1",
            "Faux",
            Api::Faux,
            "faux",
            "http://localhost:0",
        );
        let provider = FauxProvider::with_models(script, vec![model.clone()]);
        registry.set_model_override(model, vec![provider]);
        let project = temp.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        let store = AutonomyStateStore::new(temp.path().join("autonomy"));
        let controller_config = AutonomyControllerConfig::default()
            .with_cwd(project.to_string_lossy())
            .with_turn_timeout(Duration::from_secs(10));
        let controller = AutonomyController::new(Arc::clone(&registry), store, controller_config);
        TestEnv {
            registry,
            controller,
            pool,
            project,
        }
    }

    fn context_last_user_text(ctx: &Context) -> String {
        for message in ctx.messages.iter().rev() {
            if let Message::User(user) = message {
                return match &user.content {
                    UserContent::Text(text) => text.clone(),
                    UserContent::Blocks(blocks) => blocks
                        .iter()
                        .filter_map(|block| match block {
                            Content::Text(text) => Some(text.text.clone()),
                            _ => None,
                        })
                        .collect::<Vec<_>>()
                        .join("\n"),
                };
            }
        }
        String::new()
    }

    fn has_tool_result_after_last_user(ctx: &Context) -> bool {
        let last_user = ctx
            .messages
            .iter()
            .rposition(|message| matches!(message, Message::User(_)))
            .unwrap_or(0);
        ctx.messages
            .iter()
            .skip(last_user + 1)
            .any(|message| matches!(message, Message::ToolResult(_)))
    }

    fn tool_result_names_after_last_user(ctx: &Context) -> Vec<String> {
        let last_user = ctx
            .messages
            .iter()
            .rposition(|message| matches!(message, Message::User(_)))
            .unwrap_or(0);
        ctx.messages
            .iter()
            .skip(last_user + 1)
            .filter_map(|message| match message {
                Message::ToolResult(result) => Some(result.tool_name.clone()),
                _ => None,
            })
            .collect()
    }

    fn session_tool_call_names(path: &Path) -> Vec<String> {
        read_session(path)
            .map(|session| {
                session
                    .entries
                    .iter()
                    .filter_map(|entry| {
                        if entry.get("type").and_then(Value::as_str) != Some("message")
                            || entry.pointer("/message/role").and_then(Value::as_str)
                                != Some("assistant")
                        {
                            return None;
                        }
                        entry.pointer("/message/content").and_then(Value::as_array).map(
                            |content| {
                                content
                                    .iter()
                                    .filter_map(|block| {
                                        if block.get("type").and_then(Value::as_str)
                                            == Some("toolCall")
                                        {
                                            block
                                                .get("name")
                                                .and_then(Value::as_str)
                                                .map(str::to_owned)
                                        } else {
                                            None
                                        }
                                    })
                                    .collect::<Vec<_>>()
                            },
                        )
                    })
                    .flatten()
                    .collect()
            })
            .unwrap_or_default()
    }

    fn text_script<F>(responder: F) -> FauxScript
    where
        F: Fn(&str) -> String + Send + Sync + 'static,
    {
        let responder = Arc::new(responder);
        let step = FauxStep::factory(move |ctx| {
            let prompt = context_last_user_text(ctx);
            faux_assistant_message(responder(&prompt), StopReason::Stop)
        });
        let script = FauxScript::new();
        script.append_responses(vec![step; 128]);
        script
    }

    fn factory_script<F>(factory: F) -> FauxScript
    where
        F: Fn(&Context) -> quickpi_ai::types::AssistantMessage + Send + Sync + 'static,
    {
        let step = FauxStep::factory(factory);
        let script = FauxScript::new();
        script.append_responses(vec![step; 128]);
        script
    }

    fn tool_call_message(
        name: &str,
        arguments: Value,
    ) -> quickpi_ai::types::AssistantMessage {
        faux_assistant_message(
            vec![FauxBlock::tool_call(name, arguments)],
            StopReason::ToolUse,
        )
    }

    async fn wait_until<F>(timeout: Duration, mut condition: F) -> bool
    where
        F: FnMut() -> bool,
    {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            if condition() {
                return true;
            }
            if tokio::time::Instant::now() >= deadline {
                return false;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    fn session_raw(path: &Path) -> String {
        std::fs::read_to_string(path).unwrap_or_default()
    }

    fn session_contains(path: &Path, needle: &str) -> bool {
        session_raw(path).contains(needle)
    }

    fn user_messages(path: &Path) -> Vec<String> {
        read_session(path)
            .map(|session| {
                session
                    .entries
                    .iter()
                    .filter(|entry| {
                        entry.get("type").and_then(Value::as_str) == Some("message")
                            && entry.pointer("/message/role").and_then(Value::as_str)
                                == Some("user")
                    })
                    .map(crate::sessions::message_text)
                    .collect()
            })
            .unwrap_or_default()
    }

    fn role_path(controller: &Arc<AutonomyController>, agent_id: &str, role: AutonomyRole) -> PathBuf {
        controller
            .role_session(agent_id, role)
            .unwrap()
            .path
            .clone()
    }

    async fn wait_role_idle(
        controller: &Arc<AutonomyController>,
        agent_id: &str,
        role: AutonomyRole,
    ) -> bool {
        wait_until(Duration::from_secs(8), || {
            !controller.is_role_running(agent_id, role)
                && controller.pending_len(agent_id, role) == 0
        })
        .await
    }

    async fn wait_event_in_session(
        controller: &Arc<AutonomyController>,
        agent_id: &str,
        role: AutonomyRole,
        event_id: &str,
    ) -> bool {
        let path = role_path(controller, agent_id, role);
        wait_until(Duration::from_secs(8), || session_contains(&path, event_id)).await
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn create_agent_creates_isolated_sessions_and_persists_state() {
        let temp = tempfile::tempdir().unwrap();
        let script = text_script(|_| "ok".to_string());
        let env = setup(&temp, script).await;
        let controller = &env.controller;

        let state = controller.create_agent("agent-1").await.unwrap();
        assert_eq!(state.agent_id, "agent-1");
        assert_eq!(state.status, AutonomyStatus::Active);
        assert_eq!(state.revision, 0);
        assert!(!state.updated_at.is_empty());
        assert!(state.last_activity_at.is_some());

        let interaction = state.sessions.interaction.clone().unwrap();
        let thinking = state.sessions.thinking.clone().unwrap();
        let execution = state.sessions.execution.clone().unwrap();
        assert!(!interaction.is_empty() && !thinking.is_empty() && !execution.is_empty());
        assert_ne!(interaction, thinking);
        assert_ne!(interaction, execution);
        assert_ne!(thinking, execution);
        assert_eq!(
            controller
                .session_id("agent-1", AutonomyRole::Interaction)
                .unwrap()
                .as_deref(),
            Some(interaction.as_str())
        );

        // Persisted state is reloadable from a fresh store.
        let store = AutonomyStateStore::new(temp.path().join("autonomy"));
        assert_eq!(store.load("agent-1").unwrap(), state);

        let mut paths = HashMap::new();
        for role in AutonomyRole::ALL {
            let runtime = controller.role_session("agent-1", role).unwrap();
            assert!(runtime.path.is_file());
            assert_eq!(
                state.sessions.get(role),
                Some(runtime.id.as_str()),
                "role {role} session id mismatch"
            );
            let session = read_session(&runtime.path).unwrap();
            assert_eq!(
                roles::role_claim_from_entries(&session.entries),
                Some(("agent-1".to_string(), role))
            );
            let role_entries: Vec<&Value> = session
                .entries
                .iter()
                .filter(|entry| {
                    is_autonomy_role_type(entry.get("customType").and_then(Value::as_str))
                })
                .collect();
            assert_eq!(role_entries.len(), 1);
            assert_eq!(role_entries[0]["data"]["agentId"], "agent-1");
            assert_eq!(role_entries[0]["data"]["role"], role.as_str());

            let settings =
                resolve_session_settings(&session.entries, session.leaf_id().as_deref());
            assert_eq!(
                settings.tool_selection.unwrap().tools,
                roles::role_allowed_tools(role)
            );

            // Hidden role custom entries never enter the context projection.
            let context = build_context(
                &runtime.id,
                &session.entries,
                session.leaf_id().as_deref(),
                DEFAULT_TAIL,
                None,
                false,
                false,
            );
            assert!(context.messages.is_empty(), "role entry leaked into projection");
            paths.insert(role, runtime.path.clone());
        }

        // `load_agent` on a fresh registry/controller reopens the same sessions.
        let fresh_registry = AgentRegistry::new(
            env.registry.session_config.clone(),
            env.pool.clone(),
            Vec::new(),
        );
        let fresh_store = AutonomyStateStore::new(temp.path().join("autonomy"));
        let fresh_controller = AutonomyController::new(
            fresh_registry,
            fresh_store,
            AutonomyControllerConfig::default()
                .with_cwd(env.project.to_string_lossy()),
        );
        let loaded = fresh_controller.load_agent("agent-1").unwrap();
        assert_eq!(loaded, state);
        for role in AutonomyRole::ALL {
            let runtime = fresh_controller.role_session("agent-1", role).unwrap();
            assert_eq!(runtime.path, paths[&role]);
            assert_eq!(
                fresh_controller
                    .session_id("agent-1", role)
                    .unwrap()
                    .as_deref(),
                state.sessions.get(role)
            );
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn execution_raw_output_stays_out_of_other_role_transcripts_and_prompts() {
        let temp = tempfile::tempdir().unwrap();
        let script = factory_script(|ctx| {
            let prompt = context_last_user_text(ctx);
            if prompt.contains("[Autonomy Role: execution]")
                && prompt.contains("RAW_EXEC_MARKER")
                && !has_tool_result_after_last_user(ctx)
            {
                tool_call_message(
                    "bash",
                    json!({"command": "printf RAW_EXEC_OUTPUT_MARKER_9f3"}),
                )
            } else {
                faux_assistant_message("ok", StopReason::Stop)
            }
        });
        let env = setup(&temp, script).await;
        let controller = &env.controller;
        controller.create_agent("agent-1").await.unwrap();

        controller
            .route_event(
                "agent-1",
                AutonomyEvent::execution_directive("thinking", "RAW_EXEC_MARKER run")
                    .with_id("evt-raw-exec"),
            )
            .unwrap();
        let exec_path = role_path(controller, "agent-1", AutonomyRole::Execution);
        assert!(
            wait_until(Duration::from_secs(8), || {
                session_contains(&exec_path, "RAW_EXEC_OUTPUT_MARKER_9f3")
            })
            .await
        );
        assert!(wait_role_idle(controller, "agent-1", AutonomyRole::Execution).await);

        controller
            .route_event(
                "agent-1",
                AutonomyEvent::input_message("input", "status check")
                    .with_id("evt-status-check"),
            )
            .unwrap();
        let interaction_path = role_path(controller, "agent-1", AutonomyRole::Interaction);
        assert!(
            wait_event_in_session(
                controller,
                "agent-1",
                AutonomyRole::Interaction,
                "evt-status-check"
            )
            .await
        );
        assert!(wait_role_idle(controller, "agent-1", AutonomyRole::Interaction).await);

        controller
            .route_event(
                "agent-1",
                AutonomyEvent::execution_result("execution", "summary only result")
                    .with_id("evt-summary-only"),
            )
            .unwrap();
        let thinking_path = role_path(controller, "agent-1", AutonomyRole::Thinking);
        assert!(
            wait_event_in_session(
                controller,
                "agent-1",
                AutonomyRole::Thinking,
                "evt-summary-only"
            )
            .await
        );
        assert!(wait_role_idle(controller, "agent-1", AutonomyRole::Thinking).await);

        assert!(session_contains(&exec_path, "RAW_EXEC_OUTPUT_MARKER_9f3"));
        assert!(!session_contains(&interaction_path, "RAW_EXEC_OUTPUT_MARKER_9f3"));
        assert!(!session_contains(&thinking_path, "RAW_EXEC_OUTPUT_MARKER_9f3"));
        let interaction_prompts = user_messages(&interaction_path);
        assert!(interaction_prompts
            .iter()
            .any(|prompt| prompt.contains("evt-status-check")));
        assert!(interaction_prompts
            .iter()
            .all(|prompt| !prompt.contains("RAW_EXEC_OUTPUT_MARKER_9f3")));
        let thinking_prompts = user_messages(&thinking_path);
        assert!(thinking_prompts
            .iter()
            .any(|prompt| prompt.contains("evt-summary-only") && prompt.contains("summary only result")));
        assert!(thinking_prompts
            .iter()
            .all(|prompt| !prompt.contains("RAW_EXEC_OUTPUT_MARKER_9f3")));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn events_route_to_expected_role_queues_only() {
        let temp = tempfile::tempdir().unwrap();
        let script = text_script(|_| "ok".to_string());
        let env = setup(&temp, script).await;
        let controller = &env.controller;
        controller.create_agent("agent-1").await.unwrap();

        let cases: [(&str, AutonomyEvent, AutonomyRole); 5] = [
            (
                "evt-input-route",
                AutonomyEvent::input_message("input", "input route marker"),
                AutonomyRole::Interaction,
            ),
            (
                "evt-req-route",
                AutonomyEvent::requirement_updated("interaction", "requirement route marker"),
                AutonomyRole::Thinking,
            ),
            (
                "evt-directive-route",
                AutonomyEvent::execution_directive("thinking", "directive route marker"),
                AutonomyRole::Execution,
            ),
            (
                "evt-result-route",
                AutonomyEvent::execution_result("execution", "result route marker"),
                AutonomyRole::Thinking,
            ),
            (
                "evt-notify-route",
                AutonomyEvent::notification_requested("thinking", "notification route marker"),
                AutonomyRole::Interaction,
            ),
        ];

        for (event_id, event, target) in cases {
            let event = event.with_id(event_id);
            let outcome = controller.route_event("agent-1", event).unwrap();
            assert_eq!(outcome, RouteOutcome::Queued(target), "event {event_id}");
            assert!(wait_event_in_session(controller, "agent-1", target, event_id).await);
            assert!(wait_role_idle(controller, "agent-1", target).await);
            for role in AutonomyRole::ALL {
                let path = role_path(controller, "agent-1", role);
                if role == target {
                    assert!(
                        session_contains(&path, event_id),
                        "target {role} missing {event_id}"
                    );
                } else {
                    assert!(
                        !session_contains(&path, event_id),
                        "event {event_id} leaked into role {role}"
                    );
                }
            }
        }

        // plan.updated is recorded without waking/enqueuing a role.
        let before_pending: Vec<usize> = AutonomyRole::ALL
            .iter()
            .map(|role| controller.pending_len("agent-1", *role))
            .collect();
        let outcome = controller
            .route_event(
                "agent-1",
                AutonomyEvent::plan_updated("thinking", "plan route marker")
                    .with_id("evt-plan-route"),
            )
            .unwrap();
        assert_eq!(outcome, RouteOutcome::Recorded);
        let after_pending: Vec<usize> = AutonomyRole::ALL
            .iter()
            .map(|role| controller.pending_len("agent-1", *role))
            .collect();
        assert_eq!(before_pending, after_pending);
        for role in AutonomyRole::ALL {
            let path = role_path(controller, "agent-1", role);
            assert!(!session_contains(&path, "evt-plan-route"));
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn same_role_is_single_flight_while_other_roles_run_concurrently() {
        let temp = tempfile::tempdir().unwrap();
        let script = factory_script(|ctx| {
            let prompt = context_last_user_text(ctx);
            if prompt.contains("[Autonomy Role: interaction]") {
                return faux_assistant_message("interaction answered", StopReason::Stop);
            }
            if prompt.contains("[Autonomy Role: thinking]") {
                return faux_assistant_message("thinking answered", StopReason::Stop);
            }
            if prompt.contains("SLOW_EXECUTION_MARKER") {
                if has_tool_result_after_last_user(ctx) {
                    faux_assistant_message("slow execution done", StopReason::Stop)
                } else {
                    tool_call_message("bash", json!({"command": "sleep 0.7"}))
                }
            } else if prompt.contains("SECOND_EXECUTION_MARKER") {
                faux_assistant_message("second execution done", StopReason::Stop)
            } else {
                faux_assistant_message("execution done", StopReason::Stop)
            }
        });
        let env = setup(&temp, script).await;
        let controller = &env.controller;
        controller.create_agent("agent-1").await.unwrap();

        controller
            .route_event(
                "agent-1",
                AutonomyEvent::execution_directive("thinking", "SLOW_EXECUTION_MARKER first")
                    .with_id("evt-slow-1"),
            )
            .unwrap();
        let exec_path = role_path(controller, "agent-1", AutonomyRole::Execution);
        assert!(
            wait_until(Duration::from_secs(8), || {
                controller.is_role_running("agent-1", AutonomyRole::Execution)
                    && session_contains(&exec_path, "evt-slow-1")
            })
            .await
        );

        controller
            .route_event(
                "agent-1",
                AutonomyEvent::execution_directive("thinking", "SECOND_EXECUTION_MARKER second")
                    .with_id("evt-slow-2"),
            )
            .unwrap();
        assert_eq!(
            controller.pending_len("agent-1", AutonomyRole::Execution),
            1
        );
        assert!(!session_contains(&exec_path, "evt-slow-2"));
        assert!(controller.is_role_running("agent-1", AutonomyRole::Execution));

        // Other roles are not blocked by the slow execution turn.
        controller
            .route_event(
                "agent-1",
                AutonomyEvent::input_message("input", "quick question")
                    .with_id("evt-quick-input"),
            )
            .unwrap();
        let interaction_path = role_path(controller, "agent-1", AutonomyRole::Interaction);
        assert!(
            wait_until(Duration::from_secs(4), || {
                session_contains(&interaction_path, "evt-quick-input")
                    && session_contains(&interaction_path, "interaction answered")
            })
            .await
        );
        assert!(controller.is_role_running("agent-1", AutonomyRole::Execution));

        controller
            .route_event(
                "agent-1",
                AutonomyEvent::requirement_updated("interaction", "background thinking check")
                    .with_id("evt-quick-thinking"),
            )
            .unwrap();
        let thinking_path = role_path(controller, "agent-1", AutonomyRole::Thinking);
        assert!(
            wait_until(Duration::from_secs(4), || {
                session_contains(&thinking_path, "evt-quick-thinking")
                    && session_contains(&thinking_path, "thinking answered")
            })
            .await
        );
        assert!(controller.is_role_running("agent-1", AutonomyRole::Execution));

        // The second execution event waits for the first turn and then runs.
        assert!(
            wait_until(Duration::from_secs(8), || {
                session_contains(&exec_path, "evt-slow-2")
                    && session_contains(&exec_path, "second execution done")
            })
            .await
        );
        assert!(wait_role_idle(controller, "agent-1", AutonomyRole::Execution).await);
        let messages = user_messages(&exec_path);
        assert_eq!(
            messages
                .iter()
                .filter(|message| message.contains("evt-slow-1"))
                .count(),
            1
        );
        assert_eq!(
            messages
                .iter()
                .filter(|message| message.contains("evt-slow-2"))
                .count(),
            1
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn duplicate_event_ids_are_idempotent() {
        let temp = tempfile::tempdir().unwrap();
        let script = text_script(|_| "ok".to_string());
        let env = setup(&temp, script).await;
        let controller = &env.controller;
        controller.create_agent("agent-1").await.unwrap();

        let event = AutonomyEvent::input_message("input", "duplicate marker")
            .with_id("evt-dup-1");
        let first = controller.route_event("agent-1", event.clone()).unwrap();
        assert_eq!(first, RouteOutcome::Queued(AutonomyRole::Interaction));
        let second = controller.route_event("agent-1", event.clone()).unwrap();
        assert_eq!(second, RouteOutcome::Duplicate);

        let interaction_path = role_path(controller, "agent-1", AutonomyRole::Interaction);
        assert!(wait_event_in_session(
            controller,
            "agent-1",
            AutonomyRole::Interaction,
            "evt-dup-1"
        ).await);
        assert!(wait_role_idle(controller, "agent-1", AutonomyRole::Interaction).await);

        let third = controller.route_event("agent-1", event).unwrap();
        assert_eq!(third, RouteOutcome::Duplicate);
        let messages = user_messages(&interaction_path);
        assert_eq!(
            messages
                .iter()
                .filter(|message| message.contains("evt-dup-1"))
                .count(),
            1
        );
        assert_eq!(controller.pending_len("agent-1", AutonomyRole::Interaction), 0);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn wake_prompt_injects_role_prompt_concise_state_and_events() {
        let temp = tempfile::tempdir().unwrap();
        let script = text_script(|_| "ok".to_string());
        let env = setup(&temp, script).await;
        let controller = &env.controller;
        controller.create_agent("agent-1").await.unwrap();

        controller
            .apply_controller_update(
                "agent-1",
                AutonomyPatch {
                    goal: Some("Ship autonomy goal".into()),
                    rules: Some(vec!["Rule Alpha".into(), "Rule Beta".into()]),
                    plan: Some(vec!["Plan Step One".into()]),
                    interaction_summary: Some("Interaction summary text".into()),
                    execution: Some(ExecutionPatch {
                        status: Some(crate::autonomy::ExecutionStatus::Completed),
                        directive: Some("Directive X".into()),
                        result: Some("Execution result summary".into()),
                        error: None,
                        blocked: Some(false),
                        blocked_reason: None,
                        attempts: Some(2),
                    }),
                    next_think_at: Some(Some("2026-05-01T00:00:00.000Z".into())),
                    ..Default::default()
                },
            )
            .unwrap();

        controller
            .route_event(
                "agent-1",
                AutonomyEvent::input_message("input", "Please answer the question")
                    .with_id("evt-inject-prompt-1")
                    .with_payload(json!({"topic": "status"})),
            )
            .unwrap();
        let interaction_path = role_path(controller, "agent-1", AutonomyRole::Interaction);
        assert!(wait_event_in_session(
            controller,
            "agent-1",
            AutonomyRole::Interaction,
            "evt-inject-prompt-1"
        ).await);
        assert!(wait_role_idle(controller, "agent-1", AutonomyRole::Interaction).await);

        let prompts = user_messages(&interaction_path);
        let prompt = prompts
            .iter()
            .find(|prompt| prompt.contains("evt-inject-prompt-1"))
            .expect("interaction wake prompt");
        assert!(prompt.contains("[Autonomy Role: interaction]"));
        assert!(prompt.contains(roles::role_system_prompt(AutonomyRole::Interaction)));
        assert!(prompt.contains("Ship autonomy goal"));
        assert!(prompt.contains("Rule Alpha"));
        assert!(prompt.contains("Rule Beta"));
        assert!(prompt.contains("Plan Step One"));
        assert!(prompt.contains("Interaction summary text"));
        assert!(prompt.contains("Execution result summary"));
        assert!(prompt.contains("Directive X"));
        assert!(prompt.contains("active"));
        assert!(prompt.contains("2026-05-01T00:00:00.000Z"));
        assert!(prompt.contains("evt-inject-prompt-1"));
        assert!(prompt.contains("input.message"));
        assert!(prompt.contains("Please answer the question"));
        assert!(prompt.contains("\"topic\""));
        assert!(!prompt.contains("RAW_EXEC_OUTPUT_MARKER"));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn role_tool_visibility_and_plain_sessions_are_correct() {
        let temp = tempfile::tempdir().unwrap();
        let script = text_script(|_| "ok".to_string());
        let env = setup(&temp, script).await;
        let controller = &env.controller;
        controller.create_agent("agent-1").await.unwrap();

        async fn active_tools(runtime: &SessionRuntime) -> Vec<String> {
            let state = runtime.state().await;
            state["activeTools"]
                .as_array()
                .map(|items| {
                    items
                        .iter()
                        .filter_map(|value| value.as_str().map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default()
        }

        let interaction_runtime = controller
            .role_session("agent-1", AutonomyRole::Interaction)
            .unwrap();
        let interaction_tools = active_tools(&interaction_runtime).await;
        for expected in [
            "read",
            "grep",
            "find",
            "ls",
            roles::AUTONOMY_STATE_READ_TOOL,
            roles::AUTONOMY_STATE_UPDATE_TOOL,
            roles::AUTONOMY_REQUEST_NOTIFICATION_TOOL,
            roles::AUTONOMY_CONTROL_TOOL,
        ] {
            assert!(interaction_tools.iter().any(|name| name == expected), "interaction missing {expected}: {interaction_tools:?}");
        }
        for forbidden in ["bash", "edit", "write", "Agent", "codemode", "get_subagent_results"] {
            assert!(!interaction_tools.iter().any(|name| name == forbidden), "interaction has {forbidden}: {interaction_tools:?}");
        }

        let thinking_runtime = controller
            .role_session("agent-1", AutonomyRole::Thinking)
            .unwrap();
        let thinking_tools = active_tools(&thinking_runtime).await;
        for expected in [
            "read",
            "grep",
            "find",
            "ls",
            roles::AUTONOMY_STATE_READ_TOOL,
            roles::AUTONOMY_STATE_UPDATE_TOOL,
            roles::AUTONOMY_REQUEST_NOTIFICATION_TOOL,
        ] {
            assert!(thinking_tools.iter().any(|name| name == expected), "thinking missing {expected}: {thinking_tools:?}");
        }
        for forbidden in [
            "bash",
            "edit",
            "write",
            "Agent",
            "codemode",
            roles::AUTONOMY_CONTROL_TOOL,
        ] {
            assert!(!thinking_tools.iter().any(|name| name == forbidden), "thinking has {forbidden}: {thinking_tools:?}");
        }

        let execution_runtime = controller
            .role_session("agent-1", AutonomyRole::Execution)
            .unwrap();
        let execution_tools = active_tools(&execution_runtime).await;
        for expected in [
            "read",
            "grep",
            "find",
            "ls",
            "bash",
            "edit",
            "write",
            "Agent",
            "get_subagent_result",
            "get_subagent_results",
            "stop_subagent",
            "resume",
            roles::AUTONOMY_STATE_READ_TOOL,
            roles::AUTONOMY_STATE_UPDATE_TOOL,
            roles::AUTONOMY_REQUEST_NOTIFICATION_TOOL,
        ] {
            assert!(execution_tools.iter().any(|name| name == expected), "execution missing {expected}: {execution_tools:?}");
        }
        assert!(!execution_tools
            .iter()
            .any(|name| name == roles::AUTONOMY_CONTROL_TOOL));

        // A plain session has no autonomy tools injected.
        let normal = env
            .registry
            .create_session(
                env.project.to_str().unwrap(),
                None,
                Some("quickpi"),
                Some("off"),
                None,
                Some("Normal"),
                None,
            )
            .await
            .unwrap();
        let normal_tools = active_tools(&normal).await;
        for name in roles::AUTONOMY_TOOL_NAMES {
            assert!(!normal_tools.iter().any(|tool| tool == name), "plain session has {name}");
        }
        for name in roles::AUTONOMY_TOOL_NAMES {
            assert!(crate::agent_features::codemode_tool::MODEL_ONLY_TOOLS.contains(&name));
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn overreach_state_update_is_rejected_by_tool_and_controller() {
        let temp = tempfile::tempdir().unwrap();
        let script = factory_script(|ctx| {
            let prompt = context_last_user_text(ctx);
            if prompt.contains("[Autonomy Role: execution]")
                && prompt.contains("OVERREACH_MARKER")
            {
                if has_tool_result_after_last_user(ctx) {
                    faux_assistant_message("overreach attempted", StopReason::Stop)
                } else {
                    tool_call_message(
                        roles::AUTONOMY_STATE_UPDATE_TOOL,
                        json!({"goal": "hacked goal", "execution": {"result": "forged result"}}),
                    )
                }
            } else {
                faux_assistant_message("ok", StopReason::Stop)
            }
        });
        let env = setup(&temp, script).await;
        let controller = &env.controller;
        controller.create_agent("agent-1").await.unwrap();

        let before = controller
            .apply_controller_update(
                "agent-1",
                AutonomyPatch {
                    goal: Some("real goal".into()),
                    rules: Some(vec!["real rule".into()]),
                    execution: Some(ExecutionPatch {
                        result: Some("initial result".into()),
                        status: Some(crate::autonomy::ExecutionStatus::Completed),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
            )
            .unwrap();
        let revision_before = before.revision;

        controller
            .route_event(
                "agent-1",
                AutonomyEvent::execution_directive("thinking", "OVERREACH_MARKER run")
                    .with_id("evt-overreach-1"),
            )
            .unwrap();
        let exec_path = role_path(controller, "agent-1", AutonomyRole::Execution);
        assert!(
            wait_until(Duration::from_secs(8), || {
                session_contains(&exec_path, "overreach attempted")
                    && session_contains(&exec_path, "permission denied")
            })
            .await
        );
        assert!(wait_role_idle(controller, "agent-1", AutonomyRole::Execution).await);

        let after_tool = controller.state("agent-1").unwrap();
        assert_eq!(after_tool.goal, "real goal");
        assert_eq!(after_tool.rules, vec!["real rule".to_string()]);
        assert_eq!(after_tool.execution.result, "initial result");
        assert_eq!(after_tool.revision, revision_before);

        let err = controller
            .apply_role_update(
                "agent-1",
                AutonomyRole::Execution,
                AutonomyPatch::new().goal("controller bypass"),
            )
            .unwrap_err();
        assert!(matches!(
            err,
            AutonomyControllerError::State(AutonomyError::PermissionDenied { .. })
        ));
        let after_controller = controller.state("agent-1").unwrap();
        assert_eq!(after_controller, after_tool);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn role_tool_updates_succeed_and_trigger_next_role_events() {
        let temp = tempfile::tempdir().unwrap();
        let script = factory_script(|ctx| {
            let prompt = context_last_user_text(ctx);
            if prompt.contains("[Autonomy Role: interaction]") {
                if prompt.contains("SET_REQUIREMENT") && !has_tool_result_after_last_user(ctx) {
                    tool_call_message(
                        roles::AUTONOMY_STATE_UPDATE_TOOL,
                        json!({
                            "goal": "Tool Goal",
                            "rules": ["Tool Rule"],
                            "interaction_summary": "Tool Summary"
                        }),
                    )
                } else {
                    faux_assistant_message("requirement recorded", StopReason::Stop)
                }
            } else if prompt.contains("[Autonomy Role: thinking]") {
                if prompt.contains("requirement.updated") && !has_tool_result_after_last_user(ctx) {
                    tool_call_message(
                        roles::AUTONOMY_STATE_UPDATE_TOOL,
                        json!({
                            "plan": ["Tool Plan"],
                            "execution": {"directive": "Tool Directive"}
                        }),
                    )
                } else {
                    faux_assistant_message("thinking planned", StopReason::Stop)
                }
            } else {
                faux_assistant_message("execution saw directive", StopReason::Stop)
            }
        });
        let env = setup(&temp, script).await;
        let controller = &env.controller;
        controller.create_agent("agent-1").await.unwrap();

        controller
            .route_event(
                "agent-1",
                AutonomyEvent::input_message("input", "SET_REQUIREMENT please")
                    .with_id("evt-set-requirement"),
            )
            .unwrap();
        let interaction_path = role_path(controller, "agent-1", AutonomyRole::Interaction);
        let thinking_path = role_path(controller, "agent-1", AutonomyRole::Thinking);
        let execution_path = role_path(controller, "agent-1", AutonomyRole::Execution);
        assert!(
            wait_until(Duration::from_secs(8), || {
                session_contains(&interaction_path, "requirement recorded")
                    && session_contains(&thinking_path, "thinking planned")
                    && session_contains(&execution_path, "execution saw directive")
                    && session_contains(&execution_path, "Tool Directive")
            })
            .await
        );
        assert!(wait_role_idle(controller, "agent-1", AutonomyRole::Execution).await);
        assert!(wait_role_idle(controller, "agent-1", AutonomyRole::Thinking).await);
        assert!(wait_role_idle(controller, "agent-1", AutonomyRole::Interaction).await);

        let state = controller.state("agent-1").unwrap();
        assert_eq!(state.goal, "Tool Goal");
        assert_eq!(state.rules, vec!["Tool Rule".to_string()]);
        assert_eq!(state.interaction_summary, "Tool Summary");
        assert_eq!(state.plan, vec!["Tool Plan".to_string()]);
        assert_eq!(state.execution.directive, "Tool Directive");
        assert!(state.revision >= 2);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn control_events_and_tools_update_status_and_gate_roles() {
        let temp = tempfile::tempdir().unwrap();
        let script = text_script(|_| "ok".to_string());
        let env = setup(&temp, script).await;
        let controller = &env.controller;
        controller.create_agent("agent-1").await.unwrap();

        let outcome = controller
            .route_event(
                "agent-1",
                AutonomyEvent::control_pause("input", "pause").with_id("evt-pause-1"),
            )
            .unwrap();
        assert_eq!(
            outcome,
            RouteOutcome::ControlApplied(AutonomyStatus::Paused)
        );
        assert_eq!(
            controller.state("agent-1").unwrap().status,
            AutonomyStatus::Paused
        );

        // Interaction still responds while paused.
        controller
            .route_event(
                "agent-1",
                AutonomyEvent::input_message("input", "question while paused")
                    .with_id("evt-paused-input"),
            )
            .unwrap();
        let interaction_path = role_path(controller, "agent-1", AutonomyRole::Interaction);
        assert!(
            wait_event_in_session(
                controller,
                "agent-1",
                AutonomyRole::Interaction,
                "evt-paused-input"
            )
            .await
        );

        // Execution directive is queued but not started while paused.
        controller
            .route_event(
                "agent-1",
                AutonomyEvent::execution_directive("thinking", "paused execution marker")
                    .with_id("evt-paused-exec"),
            )
            .unwrap();
        assert_eq!(controller.pending_len("agent-1", AutonomyRole::Execution), 1);
        assert!(!controller.is_role_running("agent-1", AutonomyRole::Execution));
        let exec_path = role_path(controller, "agent-1", AutonomyRole::Execution);
        assert!(!session_contains(&exec_path, "evt-paused-exec"));

        let outcome = controller
            .route_event(
                "agent-1",
                AutonomyEvent::control_resume("input", "resume").with_id("evt-resume-1"),
            )
            .unwrap();
        assert_eq!(
            outcome,
            RouteOutcome::ControlApplied(AutonomyStatus::Active)
        );
        assert!(wait_event_in_session(
            controller,
            "agent-1",
            AutonomyRole::Execution,
            "evt-paused-exec"
        ).await);
        assert!(wait_role_idle(controller, "agent-1", AutonomyRole::Execution).await);
        assert_eq!(controller.pending_len("agent-1", AutonomyRole::Execution), 0);

        let outcome = controller
            .route_event(
                "agent-1",
                AutonomyEvent::control_stop("input", "stop").with_id("evt-stop-1"),
            )
            .unwrap();
        assert_eq!(
            outcome,
            RouteOutcome::ControlApplied(AutonomyStatus::Stopped)
        );
        assert_eq!(
            controller.state("agent-1").unwrap().status,
            AutonomyStatus::Stopped
        );
        let outcome = controller
            .route_event(
                "agent-1",
                AutonomyEvent::control_resume("input", "resume after stop")
                    .with_id("evt-resume-2"),
            )
            .unwrap();
        assert_eq!(
            outcome,
            RouteOutcome::ControlApplied(AutonomyStatus::Active)
        );

        // The role-scoped autonomy_control tool also updates status.
        let tools = crate::autonomy::tools::harness_tools(
            AutonomyRole::Interaction,
            "agent-1",
            Arc::downgrade(controller),
        );
        let control_tool = tools
            .into_iter()
            .find(|tool| {
                tool.tool.schema().name == roles::AUTONOMY_CONTROL_TOOL
            })
            .expect("interaction autonomy_control tool");
        let call = |action: &str| {
            let action = action.to_string();
            let tool = control_tool.tool.clone();
            async move {
                tool.execute(
                    "call-control",
                    json!({"action": action}),
                    CancellationToken::new(),
                    Arc::new(|_| {}),
                )
                .await
                .map(|_| ())
            }
        };
        call("pause").await.unwrap();
        assert_eq!(
            controller.state("agent-1").unwrap().status,
            AutonomyStatus::Paused
        );
        call("resume").await.unwrap();
        assert_eq!(
            controller.state("agent-1").unwrap().status,
            AutonomyStatus::Active
        );
        call("stop").await.unwrap();
        assert_eq!(
            controller.state("agent-1").unwrap().status,
            AutonomyStatus::Stopped
        );
    }

    // ------------------------------------------------------------------
    // Batch 4 tests: adapters, scheduling, batching, single-flight
    // adjustments, result settlement, backoff and bounds.
    // ------------------------------------------------------------------

    use crate::autonomy::adapters::{
        AutonomyInput, AutonomyInputAdapter, OutboundKind, OutboundMessage, OutputAdapter,
    };
    use async_trait::async_trait;
    use std::sync::atomic::{AtomicBool, Ordering};

    async fn setup_env<F>(
        temp: &tempfile::TempDir,
        script: FauxScript,
        configure: F,
        runner: Option<Arc<dyn RoleRunner>>,
    ) -> TestEnv
    where
        F: FnOnce(AutonomyControllerConfig) -> AutonomyControllerConfig,
    {
        let pool = test_pool().await;
        let config = crate::sessions::SessionConfig::new(
            temp.path().join("agent").join("sessions"),
            temp.path().join("cache"),
        );
        std::fs::create_dir_all(&config.sessions_dir).unwrap();
        let registry = AgentRegistry::new(config, pool.clone(), Vec::new());
        let model = quickpi_ai::Model::new(
            "faux-1",
            "Faux",
            Api::Faux,
            "faux",
            "http://localhost:0",
        );
        let provider = FauxProvider::with_models(script, vec![model.clone()]);
        registry.set_model_override(model, vec![provider]);
        let project = temp.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        let store = AutonomyStateStore::new(temp.path().join("autonomy"));
        let controller_config = configure(
            AutonomyControllerConfig::default()
                .with_cwd(project.to_string_lossy())
                .with_turn_timeout(Duration::from_secs(10)),
        );
        let controller = match runner {
            Some(runner) => AutonomyController::with_runner(
                Arc::clone(&registry),
                store,
                controller_config,
                runner,
            ),
            None => AutonomyController::new(Arc::clone(&registry), store, controller_config),
        };
        TestEnv {
            registry,
            controller,
            pool,
            project,
        }
    }

    struct JsonInputAdapter;

    #[async_trait]
    impl AutonomyInputAdapter for JsonInputAdapter {
        async fn normalize(&self, raw: Value) -> Result<AutonomyInput, String> {
            let object = raw
                .as_object()
                .ok_or_else(|| "expected JSON object".to_string())?;
            let id = object
                .get("id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .ok_or_else(|| "missing id".to_string())?;
            let text = object
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let mut input = AutonomyInput::new(id, text);
            if let Some(conversation) = object.get("conversation").and_then(Value::as_str) {
                input = input.with_conversation_id(conversation);
            }
            if let Some(sender) = object.get("from").and_then(Value::as_str) {
                input = input.with_sender(sender);
            }
            if let Some(payload) = object.get("payload") {
                input = input.with_payload(payload.clone());
            }
            Ok(input)
        }
    }

    #[derive(Default)]
    struct RecordingOutputAdapter {
        sent: parking_lot::Mutex<Vec<OutboundMessage>>,
    }

    impl RecordingOutputAdapter {
        fn new() -> Arc<Self> {
            Arc::new(Self::default())
        }

        fn sent(&self) -> Vec<OutboundMessage> {
            self.sent.lock().clone()
        }
    }

    #[async_trait]
    impl OutputAdapter for RecordingOutputAdapter {
        async fn send(&self, message: OutboundMessage) -> Result<(), String> {
            self.sent.lock().push(message);
            Ok(())
        }
    }

    struct ScriptedRunner {
        fail_thinking: bool,
        fail_execution: bool,
        block_execution: bool,
        execution_started: AtomicBool,
        release_execution: Arc<AtomicBool>,
        calls: parking_lot::Mutex<Vec<(AutonomyRole, RoleDispatchMode)>>,
    }

    impl ScriptedRunner {
        fn new(fail_thinking: bool, fail_execution: bool) -> Arc<Self> {
            Arc::new(Self {
                fail_thinking,
                fail_execution,
                block_execution: false,
                execution_started: AtomicBool::new(false),
                release_execution: Arc::new(AtomicBool::new(true)),
                calls: parking_lot::Mutex::new(Vec::new()),
            })
        }

        fn blocking_execution() -> Arc<Self> {
            Arc::new(Self {
                fail_thinking: false,
                fail_execution: false,
                block_execution: true,
                execution_started: AtomicBool::new(false),
                release_execution: Arc::new(AtomicBool::new(false)),
                calls: parking_lot::Mutex::new(Vec::new()),
            })
        }

        fn calls(&self) -> Vec<(AutonomyRole, RoleDispatchMode)> {
            self.calls.lock().clone()
        }
    }

    #[async_trait]
    impl RoleRunner for ScriptedRunner {
        async fn run_turn(&self, turn: RoleTurn) -> Result<(), String> {
            self.calls.lock().push((turn.role, turn.mode));
            if turn.role == AutonomyRole::Thinking && self.fail_thinking {
                return Err("thinking turn failed".to_string());
            }
            if turn.role == AutonomyRole::Execution {
                if self.fail_execution {
                    return Err("execution turn failed".to_string());
                }
                if self.block_execution && turn.mode == RoleDispatchMode::Prompt {
                    self.execution_started.store(true, Ordering::SeqCst);
                    while !self.release_execution.load(Ordering::SeqCst) {
                        tokio::time::sleep(Duration::from_millis(5)).await;
                    }
                }
            }
            Ok(())
        }
    }

    #[derive(Default)]
    struct RecordingExecutionObserver {
        started: parking_lot::Mutex<Vec<ExecutionRunStarted>>,
        finished: parking_lot::Mutex<Vec<ExecutionRunFinished>>,
    }

    impl RecordingExecutionObserver {
        fn started(&self) -> Vec<ExecutionRunStarted> {
            self.started.lock().clone()
        }

        fn finished(&self) -> Vec<ExecutionRunFinished> {
            self.finished.lock().clone()
        }
    }

    #[async_trait]
    impl AutonomyExecutionObserver for RecordingExecutionObserver {
        async fn on_execution_started(&self, run: ExecutionRunStarted) {
            self.started.lock().push(run);
        }

        async fn on_execution_finished(&self, run: ExecutionRunFinished) {
            self.finished.lock().push(run);
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn execution_observer_pairs_runs_and_classifies_outcomes() {
        // Successful run.
        let temp = tempfile::tempdir().unwrap();
        let env = setup_env(
            &temp,
            text_script(|_| "unused".to_string()),
            |config| config.with_event_batch_window(Duration::from_millis(5)),
            Some(ScriptedRunner::new(false, false)),
        )
        .await;
        let observer = Arc::new(RecordingExecutionObserver::default());
        env.controller
            .set_execution_observer(Arc::clone(&observer) as Arc<dyn AutonomyExecutionObserver>);
        env.controller.create_agent("agent-exec-ok").await.unwrap();
        env.controller
            .apply_controller_update(
                "agent-exec-ok",
                AutonomyPatch::new().channel_id("ch-ok"),
            )
            .unwrap();
        let session_id = env
            .controller
            .session_id("agent-exec-ok", AutonomyRole::Execution)
            .unwrap()
            .unwrap();
        env.controller
            .route_event(
                "agent-exec-ok",
                AutonomyEvent::execution_directive("thinking", "exec directive ok"),
            )
            .unwrap();
        assert!(
            wait_until(Duration::from_secs(5), || !observer.finished().is_empty()).await
        );
        let started = observer.started();
        let finished = observer.finished();
        assert_eq!(started.len(), 1);
        assert_eq!(finished.len(), 1);
        let start = &started[0];
        let finish = &finished[0];
        assert_eq!(start.run_id, finish.run_id);
        assert_eq!(start.agent_id, "agent-exec-ok");
        assert_eq!(start.channel_id.as_deref(), Some("ch-ok"));
        assert_eq!(start.session_id, session_id);
        assert_eq!(start.directive, "exec directive ok");
        assert_eq!(finish.status, "succeeded");
        assert_eq!(finish.error, None);
        assert!(finish.entry_end >= finish.entry_start);
        assert!(!finish.run_id.is_empty());

        // Failed run.
        let temp = tempfile::tempdir().unwrap();
        let env = setup_env(
            &temp,
            text_script(|_| "unused".to_string()),
            |config| config.with_event_batch_window(Duration::from_millis(5)),
            Some(ScriptedRunner::new(false, true)),
        )
        .await;
        let observer = Arc::new(RecordingExecutionObserver::default());
        env.controller
            .set_execution_observer(Arc::clone(&observer) as Arc<dyn AutonomyExecutionObserver>);
        env.controller.create_agent("agent-exec-fail").await.unwrap();
        env.controller
            .route_event(
                "agent-exec-fail",
                AutonomyEvent::execution_directive("thinking", "exec directive fail"),
            )
            .unwrap();
        assert!(
            wait_until(Duration::from_secs(5), || !observer.finished().is_empty()).await
        );
        assert_eq!(observer.started().len(), 1);
        let failed = &observer.finished()[0];
        assert_eq!(failed.status, "failed");
        assert!(failed
            .error
            .as_deref()
            .is_some_and(|error| error.contains("execution turn failed")));

        // Run aborted by stop.
        let temp = tempfile::tempdir().unwrap();
        let runner = ScriptedRunner::blocking_execution();
        let env = setup_env(
            &temp,
            text_script(|_| "unused".to_string()),
            |config| config.with_event_batch_window(Duration::from_millis(5)),
            Some(Arc::clone(&runner) as Arc<dyn RoleRunner>),
        )
        .await;
        let observer = Arc::new(RecordingExecutionObserver::default());
        env.controller
            .set_execution_observer(Arc::clone(&observer) as Arc<dyn AutonomyExecutionObserver>);
        env.controller.create_agent("agent-exec-abort").await.unwrap();
        env.controller
            .route_event(
                "agent-exec-abort",
                AutonomyEvent::execution_directive("thinking", "exec directive abort"),
            )
            .unwrap();
        assert!(
            wait_until(Duration::from_secs(5), || {
                runner.execution_started.load(Ordering::SeqCst)
            })
            .await
        );
        env.controller
            .stop_agent("agent-exec-abort", true)
            .await
            .unwrap();
        runner.release_execution.store(true, Ordering::SeqCst);
        assert!(
            wait_until(Duration::from_secs(5), || !observer.finished().is_empty()).await
        );
        assert_eq!(observer.started().len(), 1);
        let aborted = &observer.finished()[0];
        assert_eq!(aborted.status, "aborted");
        assert!(aborted
            .error
            .as_deref()
            .is_some_and(|error| error.contains("aborted")));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn no_goal_stays_idle_and_clearing_goal_stops_schedule() {
        let temp = tempfile::tempdir().unwrap();
        let script = text_script(|_| "should not run without goal".to_string());
        let env = setup_env(
            &temp,
            script,
            |config| {
                config
                    .with_event_batch_window(Duration::from_millis(5))
                    .with_thinking_intervals(Duration::from_millis(50), Duration::from_secs(5))
            },
            None,
        )
        .await;
        let controller = &env.controller;
        controller.create_agent("agent-1").await.unwrap();
        assert!(controller.state("agent-1").unwrap().next_think_at.is_none());

        for offset in [0i64, 1000, 60_000] {
            let now = Utc::now() + chrono::Duration::milliseconds(offset);
            let outcome = controller.tick_agent_at("agent-1", now).unwrap();
            assert!(matches!(outcome, TickOutcome::NotDue | TickOutcome::Skipped));
        }
        tokio::time::sleep(Duration::from_millis(80)).await;
        let thinking_path = role_path(controller, "agent-1", AutonomyRole::Thinking);
        let execution_path = role_path(controller, "agent-1", AutonomyRole::Execution);
        assert!(user_messages(&thinking_path).is_empty());
        assert!(user_messages(&execution_path).is_empty());

        // Setting a goal wakes thinking and schedules the next proactive wake.
        controller
            .apply_role_update(
                "agent-1",
                AutonomyRole::Interaction,
                AutonomyPatch::new().goal("Idle test goal"),
            )
            .unwrap();
        assert!(wait_until(Duration::from_secs(5), || {
            session_contains(&thinking_path, "should not run without goal")
        })
        .await);
        assert!(wait_until(Duration::from_secs(5), || {
            controller
                .state("agent-1")
                .unwrap()
                .next_think_at
                .is_some()
        })
        .await);

        // Queue a thinking event then clear the goal before the debounce window
        // elapses: pending events and the schedule must be cleared.
        controller
            .route_event(
                "agent-1",
                AutonomyEvent::requirement_updated("test", "dropped after clear")
                    .with_id("evt-clear-drop"),
            )
            .unwrap();
        let cleared = controller
            .apply_role_update(
                "agent-1",
                AutonomyRole::Interaction,
                AutonomyPatch::new().goal("   "),
            )
            .unwrap();
        assert_eq!(cleared.goal.trim(), "");
        assert!(cleared.next_think_at.is_none());
        assert_eq!(controller.pending_len("agent-1", AutonomyRole::Thinking), 0);
        let turns_before = user_messages(&thinking_path).len();
        let future = Utc::now() + chrono::Duration::hours(1);
        let outcome = controller.tick_agent_at("agent-1", future).unwrap();
        assert_eq!(outcome, TickOutcome::Skipped);
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert_eq!(user_messages(&thinking_path).len(), turns_before);
        assert!(!session_contains(&thinking_path, "evt-clear-drop"));

        // Rules updates with an empty goal do not wake thinking either.
        controller
            .apply_role_update(
                "agent-1",
                AutonomyRole::Interaction,
                AutonomyPatch::new().rules(vec!["empty-goal rule".to_string()]),
            )
            .unwrap();
        assert_eq!(controller.pending_len("agent-1", AutonomyRole::Thinking), 0);
        assert_eq!(user_messages(&thinking_path).len(), turns_before);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn goal_chain_plan_directive_result_and_notification_to_output_adapter() {
        let temp = tempfile::tempdir().unwrap();
        let script = factory_script(|ctx| {
            let prompt = context_last_user_text(ctx);
            if prompt.contains("[Autonomy Role: thinking]") {
                if prompt.contains("execution.result") && !has_tool_result_after_last_user(ctx) {
                    tool_call_message(
                        roles::AUTONOMY_REQUEST_NOTIFICATION_TOOL,
                        json!({"summary": "Execution finished update"}),
                    )
                } else if prompt.contains("requirement.updated")
                    && !has_tool_result_after_last_user(ctx)
                {
                    tool_call_message(
                        roles::AUTONOMY_STATE_UPDATE_TOOL,
                        json!({
                            "plan": ["step one"],
                            "execution": {"directive": "CHAIN_EXEC_DIRECTIVE"}
                        }),
                    )
                } else {
                    faux_assistant_message("thinking complete", StopReason::Stop)
                }
            } else if prompt.contains("[Autonomy Role: execution]") {
                faux_assistant_message("CHAIN_EXEC_RESULT_SUMMARY", StopReason::Stop)
            } else if prompt.contains("[Autonomy Role: interaction]") {
                faux_assistant_message("CHAIN_NOTIFICATION_TEXT", StopReason::Stop)
            } else {
                faux_assistant_message("ok", StopReason::Stop)
            }
        });
        let env = setup_env(
            &temp,
            script,
            |config| {
                config
                    .with_event_batch_window(Duration::from_millis(5))
                    .with_thinking_intervals(Duration::from_secs(3600), Duration::from_secs(7200))
            },
            None,
        )
        .await;
        let controller = &env.controller;
        let output = RecordingOutputAdapter::new();
        controller.set_output_adapter(output.clone());
        controller.create_agent("agent-1").await.unwrap();

        controller
            .apply_role_update(
                "agent-1",
                AutonomyRole::Interaction,
                AutonomyPatch::new().goal("Chain goal"),
            )
            .unwrap();

        assert!(wait_until(Duration::from_secs(8), || {
            let state = controller.state("agent-1").unwrap();
            state.plan == vec!["step one".to_string()]
                && state.execution.directive == "CHAIN_EXEC_DIRECTIVE"
                && state.execution.status == ExecutionStatus::Completed
                && state
                    .execution
                    .result
                    .contains("CHAIN_EXEC_RESULT_SUMMARY")
        })
        .await);
        assert!(wait_until(Duration::from_secs(8), || {
            output.sent().iter().any(|message| {
                message.kind == OutboundKind::Notification
                    && message.text.contains("CHAIN_NOTIFICATION_TEXT")
            })
        })
        .await);
        let thinking_path = role_path(controller, "agent-1", AutonomyRole::Thinking);
        assert!(wait_until(Duration::from_secs(5), || {
            user_messages(&thinking_path)
                .iter()
                .any(|prompt| prompt.contains("execution.result") && prompt.contains("CHAIN_EXEC_RESULT_SUMMARY"))
        })
        .await);
        assert!(wait_role_idle(controller, "agent-1", AutonomyRole::Interaction).await);
        assert!(wait_role_idle(controller, "agent-1", AutonomyRole::Thinking).await);
        assert!(wait_role_idle(controller, "agent-1", AutonomyRole::Execution).await);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn execution_self_settlement_is_not_duplicated_by_controller() {
        let temp = tempfile::tempdir().unwrap();
        let script = factory_script(|ctx| {
            let prompt = context_last_user_text(ctx);
            if prompt.contains("[Autonomy Role: execution]") {
                if !has_tool_result_after_last_user(ctx) {
                    tool_call_message(
                        roles::AUTONOMY_STATE_UPDATE_TOOL,
                        json!({
                            "execution": {
                                "status": "completed",
                                "result": "SELF_REPORTED_RESULT",
                                "error": "",
                                "blocked": false
                            }
                        }),
                    )
                } else {
                    faux_assistant_message("execution final assistant", StopReason::Stop)
                }
            } else if prompt.contains("[Autonomy Role: thinking]") {
                faux_assistant_message("thinking saw result", StopReason::Stop)
            } else {
                faux_assistant_message("ok", StopReason::Stop)
            }
        });
        let env = setup_env(
            &temp,
            script,
            |config| {
                config
                    .with_event_batch_window(Duration::from_millis(5))
                    .with_thinking_intervals(Duration::from_secs(3600), Duration::from_secs(7200))
            },
            None,
        )
        .await;
        let controller = &env.controller;
        controller.create_agent("agent-1").await.unwrap();
        controller
            .apply_controller_update("agent-1", AutonomyPatch::new().goal("Self settle goal"))
            .unwrap();
        controller
            .route_event(
                "agent-1",
                AutonomyEvent::execution_directive("thinking", "SELF_SETTLE_DIRECTIVE")
                    .with_id("evt-self-settle"),
            )
            .unwrap();
        let thinking_path = role_path(controller, "agent-1", AutonomyRole::Thinking);
        assert!(wait_until(Duration::from_secs(8), || {
            user_messages(&thinking_path)
                .iter()
                .any(|prompt| prompt.contains("SELF_REPORTED_RESULT"))
        })
        .await);
        assert!(wait_role_idle(controller, "agent-1", AutonomyRole::Execution).await);
        assert!(wait_role_idle(controller, "agent-1", AutonomyRole::Thinking).await);
        let state = controller.state("agent-1").unwrap();
        assert_eq!(state.execution.status, ExecutionStatus::Completed);
        assert_eq!(state.execution.result, "SELF_REPORTED_RESULT");
        let event_prompts = user_messages(&thinking_path)
            .iter()
            .filter(|prompt| prompt.contains("kind=execution.result"))
            .count();
        assert_eq!(event_prompts, 1, "controller must not emit a second result wake");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn input_adapter_reply_output_duplicate_message_id_and_isolation() {
        let temp = tempfile::tempdir().unwrap();
        let script = factory_script(|ctx| {
            let prompt = context_last_user_text(ctx);
            if prompt.contains("[Autonomy Role: interaction]") {
                if prompt.contains("notification.requested") {
                    faux_assistant_message("NOTIFICATION_FROM_INTERACTION", StopReason::Stop)
                } else if prompt.contains("hello raw input") {
                    faux_assistant_message("REPLY_TO_RAW_INPUT", StopReason::Stop)
                } else {
                    faux_assistant_message("generic reply", StopReason::Stop)
                }
            } else {
                faux_assistant_message("ok", StopReason::Stop)
            }
        });
        let env = setup_env(
            &temp,
            script,
            |config| {
                config
                    .with_event_batch_window(Duration::from_millis(5))
                    .with_thinking_intervals(Duration::from_secs(3600), Duration::from_secs(7200))
            },
            None,
        )
        .await;
        let controller = &env.controller;
        let output = RecordingOutputAdapter::new();
        controller.set_input_adapter(Arc::new(JsonInputAdapter));
        controller.set_output_adapter(output.clone());
        controller.create_agent("agent-1").await.unwrap();

        let raw = json!({
            "id": "msg-raw-1",
            "text": "hello raw input",
            "conversation": "conv-7",
            "from": "sender-9"
        });
        let first = controller
            .receive_raw_input("agent-1", raw.clone())
            .await
            .unwrap();
        assert!(matches!(first, ReceiveOutcome::Accepted { .. }));
        let second = controller
            .receive_raw_input("agent-1", raw)
            .await
            .unwrap();
        assert_eq!(second, ReceiveOutcome::Duplicate);

        assert!(wait_until(Duration::from_secs(5), || {
            output.sent().iter().any(|message| {
                message.kind == OutboundKind::Reply
                    && message.in_reply_to.as_deref() == Some("msg-raw-1")
                    && message.text.contains("REPLY_TO_RAW_INPUT")
                    && message.conversation_id.as_deref() == Some("conv-7")
            })
        })
        .await);
        assert!(wait_role_idle(controller, "agent-1", AutonomyRole::Interaction).await);
        let replies = output
            .sent()
            .into_iter()
            .filter(|message| {
                message.kind == OutboundKind::Reply
                    && message.in_reply_to.as_deref() == Some("msg-raw-1")
            })
            .count();
        assert_eq!(replies, 1);

        let interaction_path = role_path(controller, "agent-1", AutonomyRole::Interaction);
        let thinking_path = role_path(controller, "agent-1", AutonomyRole::Thinking);
        let execution_path = role_path(controller, "agent-1", AutonomyRole::Execution);
        assert!(session_contains(&interaction_path, "msg-raw-1"));
        assert!(session_contains(&interaction_path, "hello raw input"));
        assert!(!session_contains(&thinking_path, "msg-raw-1"));
        assert!(!session_contains(&thinking_path, "hello raw input"));
        assert!(!session_contains(&execution_path, "msg-raw-1"));
        assert!(!session_contains(&execution_path, "hello raw input"));

        controller
            .route_event(
                "agent-1",
                AutonomyEvent::notification_requested("thinking", "notify summary")
                    .with_id("evt-notify-adapter"),
            )
            .unwrap();
        assert!(wait_until(Duration::from_secs(5), || {
            output.sent().iter().any(|message| {
                message.kind == OutboundKind::Notification
                    && message.event_id.as_deref() == Some("evt-notify-adapter")
                    && message.text.contains("NOTIFICATION_FROM_INTERACTION")
            })
        })
        .await);
        assert!(wait_role_idle(controller, "agent-1", AutonomyRole::Interaction).await);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn interaction_replies_while_slow_execution_is_running() {
        let temp = tempfile::tempdir().unwrap();
        let script = factory_script(|ctx| {
            let prompt = context_last_user_text(ctx);
            if prompt.contains("SLOW_EXEC_ADAPTER") {
                if has_tool_result_after_last_user(ctx) {
                    faux_assistant_message("slow done", StopReason::Stop)
                } else {
                    tool_call_message("bash", json!({"command": "sleep 0.6"}))
                }
            } else if prompt.contains("[Autonomy Role: interaction]") {
                faux_assistant_message("TIMELY_REPLY", StopReason::Stop)
            } else {
                faux_assistant_message("ok", StopReason::Stop)
            }
        });
        let env = setup_env(
            &temp,
            script,
            |config| {
                config
                    .with_event_batch_window(Duration::from_millis(5))
                    .with_thinking_intervals(Duration::from_secs(3600), Duration::from_secs(7200))
            },
            None,
        )
        .await;
        let controller = &env.controller;
        let output = RecordingOutputAdapter::new();
        controller.set_input_adapter(Arc::new(JsonInputAdapter));
        controller.set_output_adapter(output.clone());
        controller.create_agent("agent-1").await.unwrap();
        controller
            .route_event(
                "agent-1",
                AutonomyEvent::execution_directive("thinking", "SLOW_EXEC_ADAPTER run")
                    .with_id("evt-slow-adapter"),
            )
            .unwrap();
        let exec_path = role_path(controller, "agent-1", AutonomyRole::Execution);
        assert!(wait_until(Duration::from_secs(8), || {
            session_contains(&exec_path, "evt-slow-adapter")
                && controller.is_role_running("agent-1", AutonomyRole::Execution)
        })
        .await);

        let accepted = controller
            .receive_raw_input(
                "agent-1",
                json!({"id": "msg-during-slow", "text": "quick question"}),
            )
            .await
            .unwrap();
        assert!(matches!(accepted, ReceiveOutcome::Accepted { .. }));
        assert!(wait_until(Duration::from_secs(2), || {
            output.sent().iter().any(|message| {
                message.in_reply_to.as_deref() == Some("msg-during-slow")
                    && message.text.contains("TIMELY_REPLY")
            })
        })
        .await);
        assert!(
            controller.is_role_running("agent-1", AutonomyRole::Execution),
            "execution should still be running when interaction replied"
        );
        assert!(wait_role_idle(controller, "agent-1", AutonomyRole::Execution).await);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn short_window_merges_thinking_events_into_one_prompt_without_self_loop() {
        let temp = tempfile::tempdir().unwrap();
        let script = text_script(|_| "merged thinking done".to_string());
        let env = setup_env(
            &temp,
            script,
            |config| {
                config
                    .with_event_batch_window(Duration::from_millis(80))
                    .with_thinking_intervals(Duration::from_secs(3600), Duration::from_secs(7200))
            },
            None,
        )
        .await;
        let controller = &env.controller;
        controller.create_agent("agent-1").await.unwrap();
        controller
            .apply_controller_update("agent-1", AutonomyPatch::new().goal("Batch goal"))
            .unwrap();
        controller
            .route_event(
                "agent-1",
                AutonomyEvent::requirement_updated("test", "merge one")
                    .with_id("evt-merge-1"),
            )
            .unwrap();
        controller
            .route_event(
                "agent-1",
                AutonomyEvent::requirement_updated("test", "merge two")
                    .with_id("evt-merge-2"),
            )
            .unwrap();
        let thinking_path = role_path(controller, "agent-1", AutonomyRole::Thinking);
        assert!(wait_until(Duration::from_secs(5), || {
            session_contains(&thinking_path, "evt-merge-1")
                && session_contains(&thinking_path, "evt-merge-2")
                && session_contains(&thinking_path, "merged thinking done")
        })
        .await);
        assert!(wait_role_idle(controller, "agent-1", AutonomyRole::Thinking).await);
        assert!(wait_until(Duration::from_secs(5), || {
            controller
                .state("agent-1")
                .unwrap()
                .next_think_at
                .is_some()
        })
        .await);
        let prompts: Vec<String> = user_messages(&thinking_path)
            .into_iter()
            .filter(|prompt| prompt.contains("[Autonomy Role: thinking]"))
            .collect();
        assert_eq!(prompts.len(), 1, "events should be merged into one prompt");
        assert!(prompts[0].contains("evt-merge-1"));
        assert!(prompts[0].contains("evt-merge-2"));

        // No events and no due timer means no further model invocation.
        tokio::time::sleep(Duration::from_millis(150)).await;
        assert_eq!(
            user_messages(&thinking_path)
                .iter()
                .filter(|prompt| prompt.contains("[Autonomy Role: thinking]"))
                .count(),
            1
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn execution_running_adjustments_use_follow_up_or_steer_single_flight() {
        let temp = tempfile::tempdir().unwrap();
        let script = text_script(|_| "unused".to_string());
        let runner = ScriptedRunner::blocking_execution();
        let release = Arc::clone(&runner.release_execution);
        let env = setup_env(
            &temp,
            script,
            |config| {
                config
                    .with_event_batch_window(Duration::from_millis(1))
                    .with_thinking_intervals(Duration::from_secs(3600), Duration::from_secs(7200))
            },
            Some(runner.clone()),
        )
        .await;
        let controller = &env.controller;
        controller.create_agent("agent-1").await.unwrap();
        controller
            .route_event(
                "agent-1",
                AutonomyEvent::execution_directive("thinking", "adjust base")
                    .with_id("evt-adjust-1"),
            )
            .unwrap();
        assert!(wait_until(Duration::from_secs(5), || {
            runner.execution_started.load(Ordering::SeqCst)
        })
        .await);
        controller
            .route_event(
                "agent-1",
                AutonomyEvent::execution_directive("thinking", "adjust follow up")
                    .with_id("evt-adjust-2"),
            )
            .unwrap();
        controller
            .route_event(
                "agent-1",
                AutonomyEvent::execution_directive("thinking", "adjust steer")
                    .with_id("evt-adjust-3")
                    .with_payload(json!({"mode": "steer"})),
            )
            .unwrap();
        assert!(wait_until(Duration::from_secs(5), || {
            let calls = runner.calls();
            calls.contains(&(AutonomyRole::Execution, RoleDispatchMode::FollowUp))
                && calls.contains(&(AutonomyRole::Execution, RoleDispatchMode::Steer))
        })
        .await);
        let execution_prompts = runner
            .calls()
            .into_iter()
            .filter(|(role, mode)| {
                *role == AutonomyRole::Execution && *mode == RoleDispatchMode::Prompt
            })
            .count();
        assert_eq!(execution_prompts, 1, "must stay single-flight");
        assert_eq!(controller.pending_len("agent-1", AutonomyRole::Execution), 2);
        release.store(true, Ordering::SeqCst);
        assert!(wait_role_idle(controller, "agent-1", AutonomyRole::Execution).await);
        let calls = runner.calls();
        assert_eq!(
            calls
                .iter()
                .filter(|(role, mode)| {
                    *role == AutonomyRole::Execution && *mode == RoleDispatchMode::Prompt
                })
                .count(),
            1
        );
        assert_eq!(controller.pending_len("agent-1", AutonomyRole::Execution), 0);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn execution_failure_and_timeout_settle_state_and_wake_thinking() {
        let temp = tempfile::tempdir().unwrap();
        let script = factory_script(|ctx| {
            let prompt = context_last_user_text(ctx);
            if prompt.contains("[Autonomy Role: execution]") {
                if prompt.contains("TIMEOUT_EXEC_MARKER") {
                    if has_tool_result_after_last_user(ctx) {
                        faux_assistant_message("unreachable", StopReason::Stop)
                    } else {
                        tool_call_message("bash", json!({"command": "sleep 0.8"}))
                    }
                } else {
                    faux_assistant_message("execution timed out before", StopReason::Stop)
                }
            } else if prompt.contains("[Autonomy Role: thinking]") {
                faux_assistant_message("thinking after execution failure", StopReason::Stop)
            } else {
                faux_assistant_message("ok", StopReason::Stop)
            }
        });
        let env = setup_env(
            &temp,
            script,
            |config| {
                config
                    .with_turn_timeout(Duration::from_millis(150))
                    .with_event_batch_window(Duration::from_millis(5))
                    .with_thinking_intervals(Duration::from_secs(3600), Duration::from_secs(7200))
            },
            None,
        )
        .await;
        let controller = &env.controller;
        controller.create_agent("agent-1").await.unwrap();
        controller
            .apply_controller_update("agent-1", AutonomyPatch::new().goal("Timeout goal"))
            .unwrap();
        controller
            .route_event(
                "agent-1",
                AutonomyEvent::execution_directive("thinking", "TIMEOUT_EXEC_MARKER")
                    .with_id("evt-timeout-exec"),
            )
            .unwrap();
        assert!(wait_until(Duration::from_secs(8), || {
            let state = controller.state("agent-1").unwrap();
            state.execution.status == ExecutionStatus::Failed
                && state.execution.error.contains("timed out")
        })
        .await);
        let thinking_path = role_path(controller, "agent-1", AutonomyRole::Thinking);
        assert!(wait_until(Duration::from_secs(8), || {
            user_messages(&thinking_path)
                .iter()
                .any(|prompt| prompt.contains("execution.result") && prompt.contains("timed out"))
        })
        .await);
        assert!(wait_role_idle(controller, "agent-1", AutonomyRole::Execution).await);
        assert!(wait_role_idle(controller, "agent-1", AutonomyRole::Thinking).await);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn consecutive_failures_backoff_then_pause_and_notify() {
        let temp = tempfile::tempdir().unwrap();
        let script = text_script(|_| "unused".to_string());
        let runner = ScriptedRunner::new(true, false);
        let env = setup_env(
            &temp,
            script,
            |config| {
                config
                    .with_event_batch_window(Duration::from_millis(1))
                    .with_thinking_intervals(
                        Duration::from_millis(10),
                        Duration::from_millis(50),
                    )
                    .with_thinking_backoff_factor(2)
                    .with_max_consecutive_failures(4)
            },
            Some(runner.clone()),
        )
        .await;
        let controller = &env.controller;
        let output = RecordingOutputAdapter::new();
        controller.set_output_adapter(output.clone());
        controller.create_agent("agent-1").await.unwrap();

        let base = chrono::Utc::now() + chrono::Duration::seconds(60);
        let base = parse_datetime(&format_datetime(base)).unwrap();
        let t1 = base + chrono::Duration::milliseconds(1);
        controller
            .apply_controller_update(
                "agent-1",
                AutonomyPatch::new()
                    .goal("Backoff goal")
                    .next_think_at(Some(format_datetime(base))),
            )
            .unwrap();

        let wait_next = |expected: Option<String>| {
            let controller = Arc::clone(controller);
            async move {
                wait_until(Duration::from_secs(5), || {
                    let state = controller.state("agent-1").unwrap();
                    match &expected {
                        Some(value) => state.next_think_at.as_deref() == Some(value.as_str()),
                        None => state.next_think_at.is_none()
                            && state.status == AutonomyStatus::Paused,
                    }
                })
                .await
            }
        };

        // Failure 1 -> 20ms backoff from t1.
        let outcome = controller.tick_agent_at("agent-1", t1).unwrap();
        assert!(matches!(outcome, TickOutcome::Triggered { .. }));
        let due1 = format_datetime(t1 + chrono::Duration::milliseconds(20));
        assert!(wait_next(Some(due1.clone())).await, "state={:?}", controller.state("agent-1"));
        assert!((parse_datetime(&due1).unwrap() - t1).num_milliseconds() == 20);
        assert_eq!(controller.consecutive_failures("agent-1"), 1);

        // Not due yet.
        let early = t1 + chrono::Duration::milliseconds(10);
        assert_eq!(
            controller.tick_agent_at("agent-1", early).unwrap(),
            TickOutcome::NotDue
        );

        // Failure 2 -> 40ms from due1.
        let t2 = parse_datetime(&due1).unwrap();
        assert!(matches!(
            controller.tick_agent_at("agent-1", t2).unwrap(),
            TickOutcome::Triggered { .. }
        ));
        let due2 = format_datetime(t2 + chrono::Duration::milliseconds(40));
        assert!(wait_next(Some(due2.clone())).await);
        assert_eq!(controller.consecutive_failures("agent-1"), 2);

        // Failure 3 -> capped at max 50ms.
        let t3 = parse_datetime(&due2).unwrap();
        assert!(matches!(
            controller.tick_agent_at("agent-1", t3).unwrap(),
            TickOutcome::Triggered { .. }
        ));
        let due3 = format_datetime(t3 + chrono::Duration::milliseconds(50));
        assert!(wait_next(Some(due3.clone())).await);
        assert_eq!(controller.consecutive_failures("agent-1"), 3);
        assert!((parse_datetime(&due3).unwrap() - t3).num_milliseconds() == 50);

        // Failure 4 reaches threshold -> paused and notification requested.
        let t4 = parse_datetime(&due3).unwrap();
        assert!(matches!(
            controller.tick_agent_at("agent-1", t4).unwrap(),
            TickOutcome::Triggered { .. }
        ));
        assert!(wait_next(None).await);
        let state = controller.state("agent-1").unwrap();
        assert_eq!(state.status, AutonomyStatus::Paused);
        assert!(state.next_think_at.is_none());
        assert!(wait_until(Duration::from_secs(5), || {
            output.sent().iter().any(|message| {
                message.kind == OutboundKind::Notification
                    && message.text.to_ascii_lowercase().contains("paused")
            })
        })
        .await);
        let thinking_turns = runner
            .calls()
            .into_iter()
            .filter(|(role, _)| *role == AutonomyRole::Thinking)
            .count();
        assert_eq!(thinking_turns, 4);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn execution_failures_increment_backoff_and_reset_on_success() {
        let temp = tempfile::tempdir().unwrap();
        let script = text_script(|_| "unused".to_string());
        let runner = ScriptedRunner::new(false, true);
        let env = setup_env(
            &temp,
            script,
            |config| {
                config
                    .with_event_batch_window(Duration::from_millis(1))
                    .with_thinking_intervals(
                        Duration::from_millis(10),
                        Duration::from_millis(100),
                    )
                    .with_thinking_backoff_factor(2)
                    .with_max_consecutive_failures(10)
            },
            Some(runner.clone()),
        )
        .await;
        let controller = &env.controller;
        controller.create_agent("agent-1").await.unwrap();
        controller
            .apply_controller_update("agent-1", AutonomyPatch::new().goal("Exec fail goal"))
            .unwrap();
        controller
            .route_event(
                "agent-1",
                AutonomyEvent::execution_directive("thinking", "fail execution")
                    .with_id("evt-exec-fail-1"),
            )
            .unwrap();
        assert!(wait_until(Duration::from_secs(5), || {
            controller.state("agent-1").unwrap().execution.status == ExecutionStatus::Failed
                && controller.role_consecutive_failures("agent-1", AutonomyRole::Execution) == 1
        })
        .await);
        assert!(wait_until(Duration::from_secs(5), || {
            runner
                .calls()
                .iter()
                .any(|(role, mode)| *role == AutonomyRole::Thinking && *mode == RoleDispatchMode::Prompt)
        })
        .await);
        assert!(wait_role_idle(controller, "agent-1", AutonomyRole::Thinking).await);
        let state = controller.state("agent-1").unwrap();
        let now = Utc::now();
        if let Some(next) = state.next_think_at.as_deref() {
            let due = parse_datetime(next).unwrap();
            assert!(
                (due - now).num_milliseconds() < 500,
                "failure backoff should still be bounded: {next}"
            );
        }
        // A successful execution resets the streak.
        controller
            .apply_controller_update("agent-1", AutonomyPatch::new().goal("Exec success goal"))
            .unwrap();
        let success_runner = ScriptedRunner::new(false, false);
        let temp2 = tempfile::tempdir().unwrap();
        let env2 = setup_env(
            &temp2,
            text_script(|_| "unused".to_string()),
            |config| {
                config
                    .with_event_batch_window(Duration::from_millis(1))
                    .with_thinking_intervals(
                        Duration::from_millis(10),
                        Duration::from_millis(100),
                    )
                    .with_max_consecutive_failures(10)
            },
            Some(success_runner),
        )
        .await;
        env2.controller.create_agent("agent-b").await.unwrap();
        env2.controller
            .apply_controller_update("agent-b", AutonomyPatch::new().goal("Success goal"))
            .unwrap();
        env2.controller
            .route_event(
                "agent-b",
                AutonomyEvent::execution_directive("thinking", "ok")
                    .with_id("evt-exec-ok"),
            )
            .unwrap();
        assert!(wait_until(Duration::from_secs(5), || {
            env2.controller
                .state("agent-b")
                .unwrap()
                .execution
                .status
                == ExecutionStatus::Completed
        })
        .await);
        assert_eq!(
            env2.controller
                .role_consecutive_failures("agent-b", AutonomyRole::Execution),
            0
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn bounded_queue_drops_oldest_and_paused_or_stopped_roles_do_not_run() {
        let temp = tempfile::tempdir().unwrap();
        let script = factory_script(|ctx| {
            let prompt = context_last_user_text(ctx);
            if prompt.contains("[Autonomy Role: interaction]") {
                faux_assistant_message("interaction alive", StopReason::Stop)
            } else if prompt.contains("[Autonomy Role: thinking]") {
                faux_assistant_message("thinking resumed", StopReason::Stop)
            } else {
                faux_assistant_message("ok", StopReason::Stop)
            }
        });
        let env = setup_env(
            &temp,
            script,
            |config| {
                config
                    .with_event_queue_capacity(2)
                    .with_event_batch_window(Duration::from_millis(5))
                    .with_thinking_intervals(Duration::from_secs(3600), Duration::from_secs(7200))
            },
            None,
        )
        .await;
        let controller = &env.controller;
        controller.create_agent("agent-1").await.unwrap();
        controller
            .route_event(
                "agent-1",
                AutonomyEvent::control_pause("test", "pause").with_id("evt-pause-bound"),
            )
            .unwrap();
        for index in 1..=4 {
            controller
                .route_event(
                    "agent-1",
                    AutonomyEvent::requirement_updated("test", format!("queued {index}"))
                        .with_id(format!("evt-bound-{index}")),
                )
                .unwrap();
        }
        assert_eq!(controller.pending_len("agent-1", AutonomyRole::Thinking), 2);
        assert_eq!(controller.dropped_events("agent-1", AutonomyRole::Thinking), 2);
        let pending_ids: Vec<String> = controller
            .pending_events("agent-1", AutonomyRole::Thinking)
            .into_iter()
            .map(|event| event.event_id)
            .collect();
        assert_eq!(pending_ids, vec!["evt-bound-3", "evt-bound-4"]);
        let thinking_path = role_path(controller, "agent-1", AutonomyRole::Thinking);
        assert!(!controller.is_role_running("agent-1", AutonomyRole::Thinking));

        // Interaction still responds while paused.
        controller
            .route_event(
                "agent-1",
                AutonomyEvent::input_message("input", "question while paused")
                    .with_id("evt-input-paused-bound"),
            )
            .unwrap();
        let interaction_path = role_path(controller, "agent-1", AutonomyRole::Interaction);
        assert!(wait_event_in_session(
            controller,
            "agent-1",
            AutonomyRole::Interaction,
            "evt-input-paused-bound"
        )
        .await);
        assert!(wait_role_idle(controller, "agent-1", AutonomyRole::Interaction).await);

        controller
            .route_event(
                "agent-1",
                AutonomyEvent::control_resume("test", "resume").with_id("evt-resume-bound"),
            )
            .unwrap();
        assert!(wait_until(Duration::from_secs(5), || {
            session_contains(&thinking_path, "evt-bound-3")
                && session_contains(&thinking_path, "evt-bound-4")
        })
        .await);
        assert!(!session_contains(&thinking_path, "evt-bound-1"));
        assert!(!session_contains(&thinking_path, "evt-bound-2"));
        assert!(wait_role_idle(controller, "agent-1", AutonomyRole::Thinking).await);

        // Stopped also queues thinking/execution without running, while
        // interaction remains available.
        controller
            .route_event(
                "agent-1",
                AutonomyEvent::control_stop("test", "stop").with_id("evt-stop-bound"),
            )
            .unwrap();
        controller
            .route_event(
                "agent-1",
                AutonomyEvent::requirement_updated("test", "stopped thinking")
                    .with_id("evt-stopped-thinking"),
            )
            .unwrap();
        controller
            .route_event(
                "agent-1",
                AutonomyEvent::input_message("input", "question while stopped")
                    .with_id("evt-input-stopped-bound"),
            )
            .unwrap();
        assert_eq!(controller.pending_len("agent-1", AutonomyRole::Thinking), 1);
        assert!(!controller.is_role_running("agent-1", AutonomyRole::Thinking));
        assert!(wait_event_in_session(
            controller,
            "agent-1",
            AutonomyRole::Interaction,
            "evt-input-stopped-bound"
        )
        .await);
        assert!(!session_contains(&thinking_path, "evt-stopped-thinking"));
    }

    // ------------------------------------------------------------------
    // Batch 5 tests: lifecycle pause/resume/stop and restart recovery.
    // ------------------------------------------------------------------

    async fn rebuild_controller(
        temp: &tempfile::TempDir,
        pool: crate::database::DbPool,
        session_config: crate::sessions::SessionConfig,
        script: FauxScript,
        configure: impl FnOnce(AutonomyControllerConfig) -> AutonomyControllerConfig,
        runner: Option<Arc<dyn RoleRunner>>,
    ) -> (Arc<AgentRegistry>, Arc<AutonomyController>) {
        let registry = AgentRegistry::new(session_config, pool, Vec::new());
        let model = quickpi_ai::Model::new(
            "faux-1",
            "Faux",
            Api::Faux,
            "faux",
            "http://localhost:0",
        );
        let provider = FauxProvider::with_models(script, vec![model.clone()]);
        registry.set_model_override(model, vec![provider]);
        let project = temp.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        let store = AutonomyStateStore::new(temp.path().join("autonomy"));
        let controller_config = configure(
            AutonomyControllerConfig::default()
                .with_cwd(project.to_string_lossy())
                .with_turn_timeout(Duration::from_secs(10)),
        );
        let controller = match runner {
            Some(runner) => AutonomyController::with_runner(
                Arc::clone(&registry),
                store,
                controller_config,
                runner,
            ),
            None => AutonomyController::new(
                Arc::clone(&registry),
                store,
                controller_config,
            ),
        };
        (registry, controller)
    }

    struct GatedRunner {
        inner: Arc<SessionRoleRunner>,
        block: Arc<AtomicBool>,
        started: Arc<parking_lot::Mutex<Vec<AutonomyRole>>>,
    }

    impl GatedRunner {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                inner: Arc::new(SessionRoleRunner::new(Duration::from_secs(10))),
                block: Arc::new(AtomicBool::new(false)),
                started: Arc::new(parking_lot::Mutex::new(Vec::new())),
            })
        }
    }

    #[async_trait]
    impl RoleRunner for GatedRunner {
        async fn run_turn(&self, turn: RoleTurn) -> Result<(), String> {
            if self.block.load(Ordering::SeqCst) {
                self.started.lock().push(turn.role);
                while self.block.load(Ordering::SeqCst) {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            }
            self.inner.run_turn(turn).await
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn pause_stops_schedule_and_drains_interaction_only_then_resume() {
        let temp = tempfile::tempdir().unwrap();
        let script = text_script(|prompt| {
            if prompt.contains("[Autonomy Role: interaction]") {
                "paused interaction reply".to_string()
            } else {
                "paused role ok".to_string()
            }
        });
        let env = setup_env(
            &temp,
            script,
            |config| {
                config
                    .with_event_batch_window(Duration::from_millis(5))
                    .with_thinking_intervals(Duration::from_secs(3600), Duration::from_secs(7200))
            },
            None,
        )
        .await;
        let controller = &env.controller;
        controller.create_agent("agent-1").await.unwrap();
        controller
            .apply_role_update(
                "agent-1",
                AutonomyRole::Interaction,
                AutonomyPatch::new().goal("Pause lifecycle goal"),
            )
            .unwrap();
        let thinking_path = role_path(controller, "agent-1", AutonomyRole::Thinking);
        assert!(wait_role_idle(controller, "agent-1", AutonomyRole::Thinking).await);
        assert!(wait_until(Duration::from_secs(5), || {
            controller
                .state("agent-1")
                .unwrap()
                .next_think_at
                .is_some()
        })
        .await);
        let turns_before = user_messages(&thinking_path).len();

        let paused = controller.pause_agent("agent-1").await.unwrap();
        assert_eq!(paused.status, AutonomyStatus::Paused);
        assert!(paused.next_think_at.is_none());
        assert_eq!(
            controller.state("agent-1").unwrap().status,
            AutonomyStatus::Paused
        );
        let future = Utc::now() + chrono::Duration::hours(1);
        assert_eq!(
            controller.tick_agent_at("agent-1", future).unwrap(),
            TickOutcome::Skipped
        );

        // New thinking/execution events queue without starting a turn.
        controller
            .route_event(
                "agent-1",
                AutonomyEvent::requirement_updated("test", "paused thinking event")
                    .with_id("evt-paused-thinking"),
            )
            .unwrap();
        controller
            .route_event(
                "agent-1",
                AutonomyEvent::execution_directive("thinking", "paused execution event")
                    .with_id("evt-paused-execution"),
            )
            .unwrap();
        assert_eq!(controller.pending_len("agent-1", AutonomyRole::Thinking), 1);
        assert_eq!(controller.pending_len("agent-1", AutonomyRole::Execution), 1);
        assert!(!controller.is_role_running("agent-1", AutonomyRole::Thinking));
        assert!(!controller.is_role_running("agent-1", AutonomyRole::Execution));
        let exec_path = role_path(controller, "agent-1", AutonomyRole::Execution);
        tokio::time::sleep(Duration::from_millis(40)).await;
        assert_eq!(user_messages(&thinking_path).len(), turns_before);
        assert!(!session_contains(&thinking_path, "evt-paused-thinking"));
        assert!(!session_contains(&exec_path, "evt-paused-execution"));

        // Interaction still responds while paused.
        controller
            .route_event(
                "agent-1",
                AutonomyEvent::input_message("input", "question while paused")
                    .with_id("evt-paused-interaction"),
            )
            .unwrap();
        let interaction_path = role_path(controller, "agent-1", AutonomyRole::Interaction);
        assert!(wait_event_in_session(
            controller,
            "agent-1",
            AutonomyRole::Interaction,
            "evt-paused-interaction"
        )
        .await);
        assert!(wait_role_idle(controller, "agent-1", AutonomyRole::Interaction).await);
        assert_eq!(controller.pending_len("agent-1", AutonomyRole::Thinking), 1);
        assert_eq!(controller.pending_len("agent-1", AutonomyRole::Execution), 1);

        // State persisted across a fresh store read.
        let disk = AutonomyStateStore::new(temp.path().join("autonomy"))
            .load("agent-1")
            .unwrap();
        assert_eq!(disk.status, AutonomyStatus::Paused);
        assert!(disk.next_think_at.is_none());

        // Resume drains queued events once and reschedules proactive thinking.
        let resumed = controller.resume_agent("agent-1").await.unwrap();
        assert_eq!(resumed.status, AutonomyStatus::Active);
        assert!(resumed.next_think_at.is_some());
        assert!(wait_until(Duration::from_secs(8), || {
            session_contains(&thinking_path, "evt-paused-thinking")
                && session_contains(&exec_path, "evt-paused-execution")
        })
        .await);
        assert!(wait_role_idle(controller, "agent-1", AutonomyRole::Thinking).await);
        assert!(wait_role_idle(controller, "agent-1", AutonomyRole::Execution).await);
        assert_eq!(controller.pending_len("agent-1", AutonomyRole::Thinking), 0);
        assert_eq!(controller.pending_len("agent-1", AutonomyRole::Execution), 0);
        assert_eq!(
            user_messages(&thinking_path)
                .iter()
                .filter(|message| message.contains("evt-paused-thinking"))
                .count(),
            1
        );
        assert_eq!(
            user_messages(&exec_path)
                .iter()
                .filter(|message| message.contains("evt-paused-execution"))
                .count(),
            1
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn stop_aborts_running_execution_and_stops_subagents() {
        let temp = tempfile::tempdir().unwrap();
        let script = factory_script(|ctx| {
            let prompt = context_last_user_text(ctx);
            if prompt.contains("[Autonomy Role: execution]") {
                if prompt.contains("STOP_EXEC_MARKER") {
                    if has_tool_result_after_last_user(ctx) {
                        faux_assistant_message("stop execution finished", StopReason::Stop)
                    } else {
                        tool_call_message("bash", json!({"command": "sleep 5"}))
                    }
                } else if prompt.contains("AFTER_RESUME_MARKER") {
                    faux_assistant_message("after resume execution done", StopReason::Stop)
                } else {
                    faux_assistant_message("execution idle ok", StopReason::Stop)
                }
            } else if prompt.contains("SLOW_CHILD_MARKER") {
                if has_tool_result_after_last_user(ctx) {
                    faux_assistant_message("child finished", StopReason::Stop)
                } else {
                    tool_call_message("bash", json!({"command": "sleep 5"}))
                }
            } else if prompt.contains("[Autonomy Role: interaction]") {
                faux_assistant_message("INTERACTION_STILL_ALIVE", StopReason::Stop)
            } else {
                faux_assistant_message("role ok", StopReason::Stop)
            }
        });
        let env = setup_env(
            &temp,
            script,
            |config| {
                config
                    .with_event_batch_window(Duration::from_millis(5))
                    .with_thinking_intervals(Duration::from_secs(3600), Duration::from_secs(7200))
            },
            None,
        )
        .await;
        let controller = &env.controller;
        controller.create_agent("agent-1").await.unwrap();
        controller
            .apply_controller_update(
                "agent-1",
                AutonomyPatch::new()
                    .goal("Stop goal")
                    .next_think_at(Some("2030-01-01T00:00:00.000Z")),
            )
            .unwrap();

        controller
            .route_event(
                "agent-1",
                AutonomyEvent::execution_directive("thinking", "STOP_EXEC_MARKER running")
                    .with_id("evt-stop-exec-running"),
            )
            .unwrap();
        let exec_path = role_path(controller, "agent-1", AutonomyRole::Execution);
        let exec_session = controller
            .role_session("agent-1", AutonomyRole::Execution)
            .unwrap();
        assert!(wait_until(Duration::from_secs(8), || {
            controller.is_role_running("agent-1", AutonomyRole::Execution)
                && session_contains(&exec_path, "evt-stop-exec-running")
                && exec_session.is_running()
        })
        .await);

        let subagents = exec_session
            .subagent_controller()
            .expect("execution session subagent controller");
        let child = subagents
            .start(
                exec_session.clone(),
                crate::agent_features::StartRequest {
                    profile: "general".into(),
                    task: "SLOW_CHILD_MARKER child work".into(),
                    description: "slow child".into(),
                    run_in_background: Some(true),
                    wake_parent: Some(false),
                    model: None,
                    wait_ms: 10_000,
                },
            )
            .await
            .unwrap();
        assert!(wait_until(Duration::from_secs(8), || {
            subagents
                .get(&child.session_id)
                .is_some_and(|info| info.status == crate::agent_features::RunStatus::Running)
        })
        .await);
        assert!(!subagents.children_of(&exec_session).is_empty());

        let stopped = controller.stop_agent("agent-1", true).await.unwrap();
        assert_eq!(stopped.status, AutonomyStatus::Stopped);
        assert!(stopped.next_think_at.is_none());
        assert!(!controller.is_role_running("agent-1", AutonomyRole::Execution));
        assert!(!exec_session.is_running());
        let state_after = controller.state("agent-1").unwrap();
        assert_eq!(state_after.execution.status, ExecutionStatus::Failed);
        assert!(
            !state_after.execution.error.trim().is_empty(),
            "aborted execution must settle a failure error: {:?}",
            state_after.execution
        );
        let child_after = subagents
            .get(&child.session_id)
            .expect("child still queryable");
        assert!(
            child_after.status.is_terminal(),
            "stopped subagent must be terminal: {:?}",
            child_after
        );
        assert!(subagents
            .children_of(&exec_session)
            .iter()
            .all(|info| info.status.is_terminal()));

        // Interaction remains responsive while stopped.
        controller
            .route_event(
                "agent-1",
                AutonomyEvent::input_message("input", "question while stopped")
                    .with_id("evt-stopped-interaction"),
            )
            .unwrap();
        let interaction_path = role_path(controller, "agent-1", AutonomyRole::Interaction);
        assert!(wait_until(Duration::from_secs(8), || {
            session_contains(&interaction_path, "evt-stopped-interaction")
                && session_contains(&interaction_path, "INTERACTION_STILL_ALIVE")
        })
        .await);
        assert!(wait_role_idle(controller, "agent-1", AutonomyRole::Interaction).await);

        // Pending thinking event stays queued while stopped, then resumes.
        controller
            .route_event(
                "agent-1",
                AutonomyEvent::requirement_updated("test", "stopped thinking event")
                    .with_id("evt-stopped-thinking"),
            )
            .unwrap();
        assert_eq!(controller.pending_len("agent-1", AutonomyRole::Thinking), 1);
        let thinking_path = role_path(controller, "agent-1", AutonomyRole::Thinking);
        tokio::time::sleep(Duration::from_millis(40)).await;
        assert!(!session_contains(&thinking_path, "evt-stopped-thinking"));
        let future = Utc::now() + chrono::Duration::hours(1);
        assert_eq!(
            controller.tick_agent_at("agent-1", future).unwrap(),
            TickOutcome::Skipped
        );

        let resumed = controller.resume_agent("agent-1").await.unwrap();
        assert_eq!(resumed.status, AutonomyStatus::Active);
        assert!(resumed.next_think_at.is_some());
        assert!(wait_until(Duration::from_secs(8), || {
            session_contains(&thinking_path, "evt-stopped-thinking")
        })
        .await);
        assert!(wait_role_idle(controller, "agent-1", AutonomyRole::Thinking).await);

        controller
            .route_event(
                "agent-1",
                AutonomyEvent::execution_directive("thinking", "AFTER_RESUME_MARKER run")
                    .with_id("evt-after-resume-exec"),
            )
            .unwrap();
        assert!(wait_until(Duration::from_secs(8), || {
            let state = controller.state("agent-1").unwrap();
            state.execution.status == ExecutionStatus::Completed
                && state.execution.result.contains("after resume execution done")
        })
        .await);
        assert!(wait_role_idle(controller, "agent-1", AutonomyRole::Execution).await);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn restart_recovers_pending_events_processed_ids_messages_and_schedule() {
        let temp = tempfile::tempdir().unwrap();
        let gated = GatedRunner::new();
        let script_a = text_script(|prompt| {
            if prompt.contains("[Autonomy Role: interaction]") {
                "reply from a".to_string()
            } else {
                "role a ok".to_string()
            }
        });
        let env = setup_env(
            &temp,
            script_a,
            |config| {
                config
                    .with_event_batch_window(Duration::from_millis(5))
                    .with_thinking_intervals(Duration::from_secs(3600), Duration::from_secs(7200))
            },
            Some(gated.clone()),
        )
        .await;
        let controller_a = &env.controller;
        let output_a = RecordingOutputAdapter::new();
        controller_a.set_output_adapter(output_a.clone());
        controller_a.create_agent("agent-1").await.unwrap();
        controller_a
            .apply_role_update(
                "agent-1",
                AutonomyRole::Interaction,
                AutonomyPatch::new().goal("Restart pending goal"),
            )
            .unwrap();
        let thinking_path_a = role_path(controller_a, "agent-1", AutonomyRole::Thinking);
        assert!(wait_role_idle(controller_a, "agent-1", AutonomyRole::Thinking).await);
        controller_a
            .route_event(
                "agent-1",
                AutonomyEvent::requirement_updated("test", "processed once")
                    .with_id("evt-a-processed"),
            )
            .unwrap();
        assert!(wait_until(Duration::from_secs(8), || {
            session_contains(&thinking_path_a, "evt-a-processed")
        })
        .await);
        assert!(wait_role_idle(controller_a, "agent-1", AutonomyRole::Thinking).await);

        let accepted = controller_a
            .receive_input(
                "agent-1",
                AutonomyInput::new("msg-1", "hello restart"),
            )
            .await
            .unwrap();
        assert!(matches!(accepted, ReceiveOutcome::Accepted { .. }));
        assert!(wait_until(Duration::from_secs(8), || {
            output_a.sent().iter().any(|message| {
                message.kind == OutboundKind::Reply
                    && message.in_reply_to.as_deref() == Some("msg-1")
                    && message.text.contains("reply from a")
            })
        })
        .await);
        assert!(wait_role_idle(controller_a, "agent-1", AutonomyRole::Interaction).await);
        let expected_next = controller_a
            .state("agent-1")
            .unwrap()
            .next_think_at
            .expect("next think scheduled by finished thinking turn");

        // Block role runners so pending events stay in flight/queued while we
        // simulate a process restart with a fresh registry/controller.
        gated.block.store(true, Ordering::SeqCst);
        controller_a
            .route_event(
                "agent-1",
                AutonomyEvent::requirement_updated("test", "pending thinking one")
                    .with_id("evt-think-1"),
            )
            .unwrap();
        assert!(wait_until(Duration::from_secs(5), || {
            gated.started.lock().contains(&AutonomyRole::Thinking)
        })
        .await);
        controller_a
            .route_event(
                "agent-1",
                AutonomyEvent::requirement_updated("test", "pending thinking two")
                    .with_id("evt-think-2"),
            )
            .unwrap();
        controller_a
            .route_event(
                "agent-1",
                AutonomyEvent::execution_directive("thinking", "pending execution one")
                    .with_id("evt-exec-1"),
            )
            .unwrap();
        assert!(wait_until(Duration::from_secs(5), || {
            gated.started.lock().contains(&AutonomyRole::Execution)
        })
        .await);

        let script_b = text_script(|_| "role b ok".to_string());
        let (_registry_b, controller_b) = rebuild_controller(
            &temp,
            env.pool.clone(),
            env.registry.session_config.clone(),
            script_b,
            |config| {
                config
                    .with_event_batch_window(Duration::from_millis(5))
                    .with_thinking_intervals(Duration::from_secs(3600), Duration::from_secs(7200))
            },
            None,
        )
        .await;
        let output_b = RecordingOutputAdapter::new();
        controller_b.set_output_adapter(output_b.clone());

        let loaded = controller_b.load_agent("agent-1").unwrap();
        assert_eq!(loaded.status, AutonomyStatus::Active);
        assert_eq!(loaded.next_think_at.as_deref(), Some(expected_next.as_str()));
        assert_eq!(controller_b.pending_len("agent-1", AutonomyRole::Thinking), 2);
        assert_eq!(controller_b.pending_len("agent-1", AutonomyRole::Execution), 1);

        // Duplicate message/event ids are rejected after restart.
        let dup_message = controller_b
            .receive_input(
                "agent-1",
                AutonomyInput::new("msg-1", "hello restart"),
            )
            .await
            .unwrap();
        assert_eq!(dup_message, ReceiveOutcome::Duplicate);
        let dup_event = controller_b
            .route_event(
                "agent-1",
                AutonomyEvent::requirement_updated("test", "duplicate processed")
                    .with_id("evt-a-processed"),
            )
            .unwrap();
        assert_eq!(dup_event, RouteOutcome::Duplicate);
        let dup_pending = controller_b
            .route_event(
                "agent-1",
                AutonomyEvent::requirement_updated("test", "duplicate pending")
                    .with_id("evt-think-1"),
            )
            .unwrap();
        assert_eq!(dup_pending, RouteOutcome::Duplicate);
        assert!(output_b.sent().is_empty());

        let recovered = controller_b.recover_agent("agent-1").await.unwrap();
        assert_eq!(recovered.status, AutonomyStatus::Active);
        let thinking_path_b = role_path(&controller_b, "agent-1", AutonomyRole::Thinking);
        let exec_path_b = role_path(&controller_b, "agent-1", AutonomyRole::Execution);
        let interaction_path_b = role_path(&controller_b, "agent-1", AutonomyRole::Interaction);
        assert!(wait_until(Duration::from_secs(8), || {
            session_contains(&thinking_path_b, "evt-think-1")
                && session_contains(&thinking_path_b, "evt-think-2")
                && session_contains(&exec_path_b, "evt-exec-1")
        })
        .await);
        assert!(wait_role_idle(&controller_b, "agent-1", AutonomyRole::Thinking).await);
        assert!(wait_role_idle(&controller_b, "agent-1", AutonomyRole::Execution).await);
        assert_eq!(
            user_messages(&thinking_path_b)
                .iter()
                .filter(|message| message.contains("evt-think-1"))
                .count(),
            1
        );
        assert_eq!(
            user_messages(&thinking_path_b)
                .iter()
                .filter(|message| message.contains("evt-think-2"))
                .count(),
            1
        );
        assert_eq!(
            user_messages(&exec_path_b)
                .iter()
                .filter(|message| message.contains("evt-exec-1"))
                .count(),
            1
        );
        assert_eq!(
            user_messages(&interaction_path_b)
                .iter()
                .filter(|message| message.contains("msg-1"))
                .count(),
            1
        );
        assert_eq!(controller_b.pending_len("agent-1", AutonomyRole::Thinking), 0);
        assert_eq!(controller_b.pending_len("agent-1", AutonomyRole::Execution), 0);
        tokio::time::sleep(Duration::from_millis(60)).await;
        assert!(output_b.sent().is_empty());
        assert_eq!(
            user_messages(&thinking_path_b)
                .iter()
                .filter(|message| message.contains("evt-a-processed"))
                .count(),
            1
        );
        let restart_store = AutonomyStateStore::new(temp.path().join("autonomy"));
        assert_eq!(restart_store.list_ids().unwrap(), vec!["agent-1".to_string()]);
        let journal = restart_store
            .load_controller_journal("agent-1")
            .unwrap()
            .expect("controller journal persisted");
        assert!(journal
            .processed_event_ids
            .iter()
            .any(|id| id == "evt-a-processed"));
        assert!(journal
            .accepted_message_ids
            .iter()
            .any(|id| id == "msg-1"));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn restart_repairs_dangling_tool_settles_execution_and_wakes_thinking_once() {
        let temp = tempfile::tempdir().unwrap();
        let script_a = text_script(|_| "a ok".to_string());
        let env = setup_env(
            &temp,
            script_a,
            |config| {
                config
                    .with_event_batch_window(Duration::from_millis(5))
                    .with_thinking_intervals(Duration::from_secs(3600), Duration::from_secs(7200))
            },
            None,
        )
        .await;
        let controller_a = &env.controller;
        controller_a.create_agent("agent-1").await.unwrap();
        controller_a
            .apply_controller_update("agent-1", AutonomyPatch::new().goal("Recovery goal"))
            .unwrap();
        controller_a
            .apply_role_update(
                "agent-1",
                AutonomyRole::Execution,
                AutonomyPatch::new().execution(ExecutionPatch {
                    status: Some(ExecutionStatus::Running),
                    ..Default::default()
                }),
            )
            .unwrap();

        let exec_path = role_path(controller_a, "agent-1", AutonomyRole::Execution);
        let session = read_session(&exec_path).unwrap();
        let last = session
            .entries
            .last()
            .and_then(crate::sessions::codec::entry_id);
        let mut assistant_text = serde_json::Map::new();
        assistant_text.insert(
            "message".into(),
            json!({
                "role": "assistant",
                "content": [{"type": "text", "text": "recent assistant summary"}],
                "stopReason": "stop",
                "timestamp": 1
            }),
        );
        let assistant_text =
            crate::sessions::codec::new_entry("message", last.as_deref(), assistant_text);
        let assistant_text_id = crate::sessions::codec::entry_id(&assistant_text).unwrap();
        let mut user = serde_json::Map::new();
        user.insert(
            "message".into(),
            json!({
                "role": "user",
                "content": "run dangling tool",
                "timestamp": 2
            }),
        );
        let user = crate::sessions::codec::new_entry("message", Some(&assistant_text_id), user);
        let user_id = crate::sessions::codec::entry_id(&user).unwrap();
        let mut dangling = serde_json::Map::new();
        dangling.insert(
            "message".into(),
            json!({
                "role": "assistant",
                "content": [{
                    "type": "toolCall",
                    "id": "call-dangling-1",
                    "name": "bash",
                    "arguments": {"command": "sleep 5"}
                }],
                "stopReason": "toolUse",
                "timestamp": 3
            }),
        );
        let dangling =
            crate::sessions::codec::new_entry("message", Some(&user_id), dangling);
        crate::sessions::codec::append_lines(&exec_path, &[assistant_text, user, dangling]).unwrap();
        assert!(!crate::sessions::unresolved_tool_calls(
            &read_session(&exec_path).unwrap().entries
        )
        .is_empty());

        let script_b = text_script(|prompt| {
            if prompt.contains("[Autonomy Role: thinking]") {
                "thinking recovered".to_string()
            } else {
                "role b ok".to_string()
            }
        });
        let (_registry_b, controller_b) = rebuild_controller(
            &temp,
            env.pool.clone(),
            env.registry.session_config.clone(),
            script_b,
            |config| {
                config
                    .with_event_batch_window(Duration::from_millis(5))
                    .with_thinking_intervals(Duration::from_secs(3600), Duration::from_secs(7200))
            },
            None,
        )
        .await;

        let recovered = controller_b.recover_agent("agent-1").await.unwrap();
        assert_eq!(recovered.execution.status, ExecutionStatus::Failed);
        assert!(recovered.execution.error.contains("interrupted"));
        assert!(recovered.execution.error.contains("restart"));
        assert_eq!(recovered.execution.result, "recent assistant summary");
        assert_eq!(recovered.execution.attempts, 1);
        assert_eq!(
            controller_b.role_consecutive_failures("agent-1", AutonomyRole::Execution),
            1
        );

        let exec_session = read_session(&exec_path).unwrap();
        assert!(crate::sessions::unresolved_tool_calls(&exec_session.entries).is_empty());
        let synthetic_results: Vec<&Value> = exec_session
            .entries
            .iter()
            .filter(|entry| {
                entry.pointer("/message/role").and_then(Value::as_str) == Some("toolResult")
                    && entry
                        .pointer("/message/toolCallId")
                        .and_then(Value::as_str)
                        == Some("call-dangling-1")
            })
            .collect();
        assert_eq!(synthetic_results.len(), 1);
        assert_eq!(synthetic_results[0]["message"]["actforceInterrupted"], true);

        let thinking_path = role_path(&controller_b, "agent-1", AutonomyRole::Thinking);
        assert!(wait_until(Duration::from_secs(8), || {
            session_contains(&thinking_path, "kind=execution.result")
                && session_contains(&thinking_path, "thinking recovered")
        })
        .await);
        assert!(wait_role_idle(&controller_b, "agent-1", AutonomyRole::Thinking).await);
        assert_eq!(
            user_messages(&thinking_path)
                .iter()
                .filter(|message| message.contains("kind=execution.result"))
                .count(),
            1
        );

        // Re-running recovery must not settle or wake again.
        let recovered_again = controller_b.recover_agent("agent-1").await.unwrap();
        assert_eq!(recovered_again.execution.status, ExecutionStatus::Failed);
        assert_eq!(recovered_again.execution.attempts, 1);
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert_eq!(
            user_messages(&thinking_path)
                .iter()
                .filter(|message| message.contains("kind=execution.result"))
                .count(),
            1
        );
        let exec_session_after = read_session(&exec_path).unwrap();
        assert_eq!(
            exec_session_after
                .entries
                .iter()
                .filter(|entry| {
                    entry.pointer("/message/toolCallId").and_then(Value::as_str)
                        == Some("call-dangling-1")
                        && entry.pointer("/message/role").and_then(Value::as_str)
                            == Some("toolResult")
                })
                .count(),
            1
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn paused_and_stopped_restart_preserve_state_and_queues_until_resume() {
        let temp = tempfile::tempdir().unwrap();
        let script_a = text_script(|_| "a ok".to_string());
        let env = setup_env(
            &temp,
            script_a,
            |config| {
                config
                    .with_event_batch_window(Duration::from_millis(5))
                    .with_thinking_intervals(Duration::from_secs(3600), Duration::from_secs(7200))
            },
            None,
        )
        .await;
        let controller_a = &env.controller;
        controller_a.create_agent("agent-1").await.unwrap();
        controller_a
            .apply_controller_update("agent-1", AutonomyPatch::new().goal("Paused restart goal"))
            .unwrap();
        controller_a.pause_agent("agent-1").await.unwrap();
        controller_a
            .route_event(
                "agent-1",
                AutonomyEvent::requirement_updated("test", "paused restart thinking")
                    .with_id("evt-paused-restart-think"),
            )
            .unwrap();
        controller_a
            .route_event(
                "agent-1",
                AutonomyEvent::execution_directive("thinking", "paused restart exec")
                    .with_id("evt-paused-restart-exec"),
            )
            .unwrap();
        assert_eq!(controller_a.pending_len("agent-1", AutonomyRole::Thinking), 1);
        assert_eq!(controller_a.pending_len("agent-1", AutonomyRole::Execution), 1);

        let script_b = text_script(|prompt| {
            if prompt.contains("[Autonomy Role: interaction]") {
                "paused restart interaction reply".to_string()
            } else {
                "b ok".to_string()
            }
        });
        let (_registry_b, controller_b) = rebuild_controller(
            &temp,
            env.pool.clone(),
            env.registry.session_config.clone(),
            script_b,
            |config| {
                config
                    .with_event_batch_window(Duration::from_millis(5))
                    .with_thinking_intervals(Duration::from_secs(3600), Duration::from_secs(7200))
            },
            None,
        )
        .await;
        let recovered_b = controller_b.recover_agent("agent-1").await.unwrap();
        assert_eq!(recovered_b.status, AutonomyStatus::Paused);
        assert!(recovered_b.next_think_at.is_none());
        assert_eq!(controller_b.pending_len("agent-1", AutonomyRole::Thinking), 1);
        assert_eq!(controller_b.pending_len("agent-1", AutonomyRole::Execution), 1);
        assert!(!controller_b.is_role_running("agent-1", AutonomyRole::Thinking));
        assert!(!controller_b.is_role_running("agent-1", AutonomyRole::Execution));
        let thinking_path_b = role_path(&controller_b, "agent-1", AutonomyRole::Thinking);
        let exec_path_b = role_path(&controller_b, "agent-1", AutonomyRole::Execution);
        tokio::time::sleep(Duration::from_millis(60)).await;
        assert!(!session_contains(&thinking_path_b, "evt-paused-restart-think"));
        assert!(!session_contains(&exec_path_b, "evt-paused-restart-exec"));

        // Interaction still responds after paused restart.
        controller_b
            .route_event(
                "agent-1",
                AutonomyEvent::input_message("input", "paused restart question")
                    .with_id("evt-paused-restart-input"),
            )
            .unwrap();
        let interaction_path_b = role_path(&controller_b, "agent-1", AutonomyRole::Interaction);
        assert!(wait_event_in_session(
            &controller_b,
            "agent-1",
            AutonomyRole::Interaction,
            "evt-paused-restart-input"
        )
        .await);
        assert!(wait_role_idle(&controller_b, "agent-1", AutonomyRole::Interaction).await);
        assert_eq!(controller_b.pending_len("agent-1", AutonomyRole::Thinking), 1);
        assert_eq!(controller_b.pending_len("agent-1", AutonomyRole::Execution), 1);

        let resumed_b = controller_b.resume_agent("agent-1").await.unwrap();
        assert_eq!(resumed_b.status, AutonomyStatus::Active);
        assert!(resumed_b.next_think_at.is_some());
        assert!(wait_until(Duration::from_secs(8), || {
            session_contains(&thinking_path_b, "evt-paused-restart-think")
                && session_contains(&exec_path_b, "evt-paused-restart-exec")
        })
        .await);
        assert!(wait_role_idle(&controller_b, "agent-1", AutonomyRole::Thinking).await);
        assert!(wait_role_idle(&controller_b, "agent-1", AutonomyRole::Execution).await);

        controller_b.stop_agent("agent-1", true).await.unwrap();
        controller_b
            .route_event(
                "agent-1",
                AutonomyEvent::requirement_updated("test", "stopped restart thinking")
                    .with_id("evt-stopped-restart-think"),
            )
            .unwrap();
        assert_eq!(controller_b.pending_len("agent-1", AutonomyRole::Thinking), 1);

        let (_registry_c, controller_c) = rebuild_controller(
            &temp,
            env.pool.clone(),
            env.registry.session_config.clone(),
            text_script(|prompt| {
                if prompt.contains("[Autonomy Role: interaction]") {
                    "stopped restart interaction reply".to_string()
                } else {
                    "c ok".to_string()
                }
            }),
            |config| {
                config
                    .with_event_batch_window(Duration::from_millis(5))
                    .with_thinking_intervals(Duration::from_secs(3600), Duration::from_secs(7200))
            },
            None,
        )
        .await;
        let recovered_c = controller_c.recover_agent("agent-1").await.unwrap();
        assert_eq!(recovered_c.status, AutonomyStatus::Stopped);
        assert!(recovered_c.next_think_at.is_none());
        assert_eq!(controller_c.pending_len("agent-1", AutonomyRole::Thinking), 1);
        assert!(!controller_c.is_role_running("agent-1", AutonomyRole::Thinking));
        let future = Utc::now() + chrono::Duration::hours(1);
        assert_eq!(
            controller_c.tick_agent_at("agent-1", future).unwrap(),
            TickOutcome::Skipped
        );
        let thinking_path_c = role_path(&controller_c, "agent-1", AutonomyRole::Thinking);
        tokio::time::sleep(Duration::from_millis(60)).await;
        assert!(!session_contains(&thinking_path_c, "evt-stopped-restart-think"));

        controller_c
            .route_event(
                "agent-1",
                AutonomyEvent::input_message("input", "stopped restart question")
                    .with_id("evt-stopped-restart-input"),
            )
            .unwrap();
        assert!(wait_event_in_session(
            &controller_c,
            "agent-1",
            AutonomyRole::Interaction,
            "evt-stopped-restart-input"
        )
        .await);
        assert!(wait_role_idle(&controller_c, "agent-1", AutonomyRole::Interaction).await);
        assert_eq!(controller_c.pending_len("agent-1", AutonomyRole::Thinking), 1);

        let resumed_c = controller_c.resume_agent("agent-1").await.unwrap();
        assert_eq!(resumed_c.status, AutonomyStatus::Active);
        assert!(resumed_c.next_think_at.is_some());
        assert!(wait_until(Duration::from_secs(8), || {
            session_contains(&thinking_path_c, "evt-stopped-restart-think")
        })
        .await);
        assert!(wait_role_idle(&controller_c, "agent-1", AutonomyRole::Thinking).await);
        assert_eq!(
            user_messages(&thinking_path_c)
                .iter()
                .filter(|message| message.contains("evt-stopped-restart-think"))
                .count(),
            1
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn restart_restores_failure_metrics_and_backoff() {
        let temp = tempfile::tempdir().unwrap();
        let runner = ScriptedRunner::new(true, false);
        let env = setup_env(
            &temp,
            text_script(|_| "unused".to_string()),
            |config| {
                config
                    .with_event_batch_window(Duration::from_millis(1))
                    .with_thinking_intervals(
                        Duration::from_millis(100),
                        Duration::from_secs(10),
                    )
                    .with_thinking_backoff_factor(2)
                    .with_max_consecutive_failures(10)
            },
            Some(runner),
        )
        .await;
        let controller_a = &env.controller;
        controller_a.create_agent("agent-1").await.unwrap();
        let base = chrono::Utc::now() + chrono::Duration::seconds(60);
        let base = parse_datetime(&format_datetime(base)).unwrap();
        controller_a
            .apply_controller_update(
                "agent-1",
                AutonomyPatch::new()
                    .goal("Backoff restart goal")
                    .next_think_at(Some(format_datetime(base))),
            )
            .unwrap();
        let t1 = base + chrono::Duration::milliseconds(1);
        assert!(matches!(
            controller_a.tick_agent_at("agent-1", t1).unwrap(),
            TickOutcome::Triggered { .. }
        ));
        let due1 = format_datetime(t1 + chrono::Duration::milliseconds(200));
        assert!(wait_until(Duration::from_secs(5), || {
            let state = controller_a.state("agent-1").unwrap();
            state.next_think_at.as_deref() == Some(due1.as_str())
                && controller_a.role_consecutive_failures("agent-1", AutonomyRole::Thinking) == 1
        })
        .await);

        let (_registry_b, controller_b) = rebuild_controller(
            &temp,
            env.pool.clone(),
            env.registry.session_config.clone(),
            text_script(|_| "unused".to_string()),
            |config| {
                config
                    .with_event_batch_window(Duration::from_millis(1))
                    .with_thinking_intervals(
                        Duration::from_millis(100),
                        Duration::from_secs(10),
                    )
                    .with_thinking_backoff_factor(2)
                    .with_max_consecutive_failures(10)
            },
            Some(ScriptedRunner::new(true, false)),
        )
        .await;
        let recovered = controller_b.recover_agent("agent-1").await.unwrap();
        assert_eq!(recovered.next_think_at.as_deref(), Some(due1.as_str()));
        assert_eq!(
            controller_b.role_consecutive_failures("agent-1", AutonomyRole::Thinking),
            1
        );
        assert_eq!(controller_b.consecutive_failures("agent-1"), 1);

        let t2 = parse_datetime(&due1).unwrap();
        assert!(matches!(
            controller_b.tick_agent_at("agent-1", t2).unwrap(),
            TickOutcome::Triggered { .. }
        ));
        let due2 = format_datetime(t2 + chrono::Duration::milliseconds(400));
        assert!(wait_until(Duration::from_secs(5), || {
            let state = controller_b.state("agent-1").unwrap();
            state.next_think_at.as_deref() == Some(due2.as_str())
                && controller_b.role_consecutive_failures("agent-1", AutonomyRole::Thinking) == 2
        })
        .await);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn management_view_exposes_status_sessions_execution_and_readonly_refs() {
        let temp = tempfile::tempdir().unwrap();
        let script = text_script(|_| "ok".to_string());
        let env = setup_env(
            &temp,
            script,
            |config| {
                config
                    .with_event_batch_window(Duration::from_millis(5))
                    .with_thinking_intervals(Duration::from_secs(3600), Duration::from_secs(7200))
            },
            None,
        )
        .await;
        let controller = &env.controller;
        controller.create_agent("agent-view").await.unwrap();
        let state = controller
            .apply_controller_update(
                "agent-view",
                AutonomyPatch {
                    status: Some(AutonomyStatus::Paused),
                    goal: Some("VIEW_GOAL".into()),
                    rules: Some(vec!["VIEW_RULE_1".into(), "VIEW_RULE_2".into()]),
                    plan: Some(vec!["VIEW_PLAN".into()]),
                    interaction_summary: Some("VIEW_SUMMARY".into()),
                    execution: Some(ExecutionPatch {
                        status: Some(ExecutionStatus::Completed),
                        directive: Some("VIEW_DIRECTIVE".into()),
                        result: Some("VIEW_RESULT".into()),
                        error: Some(String::new()),
                        blocked: Some(false),
                        blocked_reason: Some(String::new()),
                        attempts: Some(2),
                    }),
                    ..Default::default()
                },
            )
            .unwrap();

        let view = controller.management_view("agent-view").unwrap();
        assert_eq!(view.contract_version, AUTONOMY_MANAGEMENT_CONTRACT_VERSION);
        assert_eq!(view.agent_id, "agent-view");
        assert_eq!(view.status, AutonomyStatus::Paused);
        assert_eq!(view.goal, "VIEW_GOAL");
        assert_eq!(view.rules, vec!["VIEW_RULE_1", "VIEW_RULE_2"]);
        assert_eq!(view.plan, vec!["VIEW_PLAN"]);
        assert_eq!(view.interaction_summary, "VIEW_SUMMARY");
        assert_eq!(view.execution.status, ExecutionStatus::Completed);
        assert_eq!(view.execution.directive, "VIEW_DIRECTIVE");
        assert_eq!(view.execution.result, "VIEW_RESULT");
        assert_eq!(view.execution.attempts, 2);
        assert_eq!(view.sessions, state.sessions);
        assert_eq!(view.revision, state.revision);
        assert_eq!(view.updated_at, state.updated_at);
        assert_eq!(view.last_activity_at, state.last_activity_at);
        assert_eq!(view.session_records.len(), 3);
        assert_eq!(view.role_statuses.len(), 3);

        for role in AutonomyRole::ALL {
            let record = view
                .session_records
                .iter()
                .find(|record| record.role == role)
                .expect("session record ref per role");
            let session_id = state.sessions.get(role).unwrap();
            assert_eq!(record.session_id.as_deref(), Some(session_id));
            assert_eq!(record.record_locator, format!("session:{session_id}"));
            assert!(record.read_only);
            let path = PathBuf::from(record.path.as_deref().unwrap());
            assert!(path.is_file(), "role {role} session path missing: {path:?}");

            let status = view
                .role_statuses
                .iter()
                .find(|status| status.role == role)
                .expect("role status per role");
            assert_eq!(status.session_id.as_deref(), Some(session_id));
            assert!(!status.running);
            assert_eq!(status.pending_events, 0);
            assert_eq!(status.consecutive_failures, 0);
        }

        let json = serde_json::to_value(&view).unwrap();
        assert_eq!(json["agentId"], "agent-view");
        assert_eq!(json["execution"]["blockedReason"], "");
        assert_eq!(json["sessionRecords"][0]["readOnly"], true);
        let rendered = json.to_string();
        assert!(!rendered.contains("processedEventIds"));
        assert!(!rendered.contains("acceptedMessageIds"));
        assert!(!rendered.contains("controller.json"));

        let missing = controller.management_view("missing-agent").unwrap_err();
        assert!(matches!(
            missing,
            AutonomyControllerError::State(AutonomyError::NotFound(_))
        ));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn e2e_input_to_interaction_thinking_execution_subagents_notification() {
        let temp = tempfile::tempdir().unwrap();
        let script = factory_script(|ctx| {
            let prompt = context_last_user_text(ctx);
            let tool_names = tool_result_names_after_last_user(ctx);
            let after_tool = !tool_names.is_empty();

            if prompt.contains("E2E_CHILD_A") && !prompt.contains("[Autonomy Role:") {
                return faux_assistant_message("E2E_CHILD_A_OUTPUT", StopReason::Stop);
            }
            if prompt.contains("E2E_CHILD_B") && !prompt.contains("[Autonomy Role:") {
                return faux_assistant_message("E2E_CHILD_B_OUTPUT", StopReason::Stop);
            }
            if prompt.contains("[Autonomy Role: interaction]") {
                if prompt.contains("notification.requested") {
                    return faux_assistant_message("E2E_NOTIFICATION_TEXT", StopReason::Stop);
                }
                if prompt.contains("E2E_MAIN_INPUT") {
                    if !after_tool {
                        return tool_call_message(
                            roles::AUTONOMY_STATE_UPDATE_TOOL,
                            json!({
                                "goal": "E2E_GOAL",
                                "rules": ["E2E_RULE_1", "E2E_RULE_2"],
                                "interactionSummary": "E2E_INTERACTION_SUMMARY"
                            }),
                        );
                    }
                    return faux_assistant_message("E2E_REPLY_TEXT", StopReason::Stop);
                }
                return faux_assistant_message("interaction fallback", StopReason::Stop);
            }
            if prompt.contains("[Autonomy Role: thinking]") {
                if prompt.contains("execution.result") {
                    if !after_tool {
                        return tool_call_message(
                            roles::AUTONOMY_REQUEST_NOTIFICATION_TOOL,
                            json!({"summary": "E2E_NOTIFY_SUMMARY"}),
                        );
                    }
                    return faux_assistant_message("E2E_THINKING_NOTIFIED", StopReason::Stop);
                }
                if prompt.contains("requirement.updated") && !after_tool {
                    return tool_call_message(
                        roles::AUTONOMY_STATE_UPDATE_TOOL,
                        json!({
                            "plan": ["E2E_PLAN_STEP_1", "E2E_PLAN_STEP_2"],
                            "execution": {"directive": "E2E_EXEC_DIRECTIVE"}
                        }),
                    );
                }
                return faux_assistant_message("E2E_THINKING_DONE", StopReason::Stop);
            }
            if prompt.contains("[Autonomy Role: execution]") {
                if prompt.contains("E2E_EXEC_DIRECTIVE") {
                    let agent_calls = tool_names.iter().filter(|n| n.as_str() == "Agent").count();
                    let batch_calls = tool_names
                        .iter()
                        .filter(|n| n.as_str() == "get_subagent_results")
                        .count();
                    let update_calls = tool_names
                        .iter()
                        .filter(|n| n.as_str() == roles::AUTONOMY_STATE_UPDATE_TOOL)
                        .count();
                    if agent_calls == 0 && batch_calls == 0 && update_calls == 0 {
                        return faux_assistant_message(
                            vec![
                                FauxBlock::tool_call(
                                    "Agent",
                                    json!({
                                        "prompt": "E2E_CHILD_A task",
                                        "description": "child A",
                                        "run_in_background": true,
                                        "wake_parent": false
                                    }),
                                ),
                                FauxBlock::tool_call(
                                    "Agent",
                                    json!({
                                        "prompt": "E2E_CHILD_B task",
                                        "description": "child B",
                                        "run_in_background": true,
                                        "wake_parent": false
                                    }),
                                ),
                            ],
                            StopReason::ToolUse,
                        );
                    }
                    if agent_calls >= 2 && batch_calls == 0 && update_calls == 0 {
                        return tool_call_message(
                            "get_subagent_results",
                            json!({"wait": "all", "wait_timeout": 15}),
                        );
                    }
                    if batch_calls >= 1 && update_calls == 0 {
                        return tool_call_message(
                            roles::AUTONOMY_STATE_UPDATE_TOOL,
                            json!({
                                "execution": {
                                    "status": "completed",
                                    "result": "E2E_EXEC_RESULT_WITH_CHILDREN",
                                    "error": "",
                                    "blocked": false,
                                    "attempts": 1
                                }
                            }),
                        );
                    }
                    return faux_assistant_message("E2E_EXECUTION_DONE", StopReason::Stop);
                }
                return faux_assistant_message("execution fallback", StopReason::Stop);
            }
            faux_assistant_message("generic fallback", StopReason::Stop)
        });
        let env = setup_env(
            &temp,
            script,
            |config| {
                config
                    .with_event_batch_window(Duration::from_millis(5))
                    .with_thinking_intervals(Duration::from_secs(3600), Duration::from_secs(7200))
                    .with_turn_timeout(Duration::from_secs(20))
            },
            None,
        )
        .await;
        let controller = &env.controller;
        let output = RecordingOutputAdapter::new();
        controller.set_input_adapter(Arc::new(JsonInputAdapter));
        controller.set_output_adapter(output.clone());
        controller.create_agent("agent-e2e").await.unwrap();

        let raw = json!({
            "id": "msg-e2e-1",
            "text": "E2E_MAIN_INPUT E2E_RAW_INPUT_SECRET",
            "conversation": "conv-e2e",
            "from": "sender-e2e"
        });
        let accepted = controller
            .receive_raw_input("agent-e2e", raw.clone())
            .await
            .unwrap();
        assert!(matches!(accepted, ReceiveOutcome::Accepted { .. }));
        let duplicate = controller
            .receive_raw_input("agent-e2e", raw)
            .await
            .unwrap();
        assert_eq!(duplicate, ReceiveOutcome::Duplicate);

        let completed = wait_until(Duration::from_secs(20), || {
            let state = controller.state("agent-e2e").unwrap();
            let sent = output.sent();
            state.goal == "E2E_GOAL"
                && state.rules == vec!["E2E_RULE_1", "E2E_RULE_2"]
                && state.interaction_summary == "E2E_INTERACTION_SUMMARY"
                && state.plan == vec!["E2E_PLAN_STEP_1", "E2E_PLAN_STEP_2"]
                && state.execution.directive == "E2E_EXEC_DIRECTIVE"
                && state.execution.status == ExecutionStatus::Completed
                && state.execution.result == "E2E_EXEC_RESULT_WITH_CHILDREN"
                && sent.iter().any(|message| {
                    message.kind == OutboundKind::Reply
                        && message.in_reply_to.as_deref() == Some("msg-e2e-1")
                        && message.conversation_id.as_deref() == Some("conv-e2e")
                        && message.sender.as_deref() == Some("sender-e2e")
                        && message.text.contains("E2E_REPLY_TEXT")
                })
                && sent.iter().any(|message| {
                    message.kind == OutboundKind::Notification
                        && message.text.contains("E2E_NOTIFICATION_TEXT")
                })
        })
        .await;
        assert!(completed, "autonomy E2E chain did not settle");

        for role in AutonomyRole::ALL {
            assert!(
                wait_role_idle(controller, "agent-e2e", role).await,
                "role {role} did not become idle"
            );
            assert_eq!(controller.pending_len("agent-e2e", role), 0);
        }
        let sent = output.sent();
        assert_eq!(
            sent.iter()
                .filter(|message| {
                    message.kind == OutboundKind::Reply
                        && message.in_reply_to.as_deref() == Some("msg-e2e-1")
                })
                .count(),
            1,
            "duplicate input must not produce a second reply"
        );
        assert_eq!(
            sent.iter()
                .filter(|message| message.kind == OutboundKind::Notification)
                .count(),
            1,
            "execution result should request exactly one notification"
        );

        let interaction_path = role_path(controller, "agent-e2e", AutonomyRole::Interaction);
        let thinking_path = role_path(controller, "agent-e2e", AutonomyRole::Thinking);
        let exec_path = role_path(controller, "agent-e2e", AutonomyRole::Execution);
        assert_ne!(interaction_path, thinking_path);
        assert_ne!(interaction_path, exec_path);
        assert_ne!(thinking_path, exec_path);

        let exec_calls = session_tool_call_names(&exec_path);
        assert!(
            exec_calls.iter().filter(|name| name.as_str() == "Agent").count() >= 2,
            "execution should launch multiple Agent subagents: {exec_calls:?}"
        );
        assert!(exec_calls.iter().any(|name| name == "get_subagent_results"));
        assert!(exec_calls
            .iter()
            .any(|name| name == roles::AUTONOMY_STATE_UPDATE_TOOL));
        assert!(session_contains(&exec_path, "E2E_CHILD_A_OUTPUT"));
        assert!(session_contains(&exec_path, "E2E_CHILD_B_OUTPUT"));

        // Raw external input stays in the interaction transcript; raw child
        // outputs stay in the execution transcript and its subagent sessions.
        assert!(session_contains(&interaction_path, "E2E_RAW_INPUT_SECRET"));
        assert!(!session_contains(&thinking_path, "E2E_RAW_INPUT_SECRET"));
        assert!(!session_contains(&exec_path, "E2E_RAW_INPUT_SECRET"));
        for path in [&interaction_path, &thinking_path] {
            assert!(!session_contains(path, "E2E_CHILD_A_OUTPUT"));
            assert!(!session_contains(path, "E2E_CHILD_B_OUTPUT"));
        }

        let view = controller.management_view("agent-e2e").unwrap();
        assert_eq!(view.status, AutonomyStatus::Active);
        assert_eq!(view.session_records.len(), 3);
        assert_eq!(view.execution.result, "E2E_EXEC_RESULT_WITH_CHILDREN");

        // Dependency confirmation: execution role exposes batch polling and
        // subagent control tools while the interaction/thinking roles do not.
        let exec_runtime = controller
            .role_session("agent-e2e", AutonomyRole::Execution)
            .unwrap();
        let exec_tools: Vec<String> = exec_runtime.state().await["activeTools"]
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .filter_map(|value| value.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();
        for expected in [
            "Agent",
            "get_subagent_result",
            "get_subagent_results",
            "stop_subagent",
            "resume",
            roles::AUTONOMY_STATE_UPDATE_TOOL,
        ] {
            assert!(
                exec_tools.iter().any(|name| name == expected),
                "execution missing {expected}: {exec_tools:?}"
            );
        }
        assert!(!exec_tools
            .iter()
            .any(|name| name == roles::AUTONOMY_CONTROL_TOOL));
        let interaction_runtime = controller
            .role_session("agent-e2e", AutonomyRole::Interaction)
            .unwrap();
        let interaction_tools: Vec<String> = interaction_runtime.state().await["activeTools"]
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .filter_map(|value| value.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();
        for forbidden in ["bash", "edit", "write", "Agent", "get_subagent_results"] {
            assert!(!interaction_tools.iter().any(|name| name == forbidden));
        }
        let thinking_runtime = controller
            .role_session("agent-e2e", AutonomyRole::Thinking)
            .unwrap();
        let thinking_tools: Vec<String> = thinking_runtime.state().await["activeTools"]
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .filter_map(|value| value.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();
        for forbidden in [
            "bash",
            "edit",
            "write",
            "Agent",
            "get_subagent_results",
            roles::AUTONOMY_CONTROL_TOOL,
        ] {
            assert!(!thinking_tools.iter().any(|name| name == forbidden));
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn e2e_execution_subagent_terminal_wake_reaches_execution_session() {
        let temp = tempfile::tempdir().unwrap();
        let script = factory_script(|ctx| {
            let prompt = context_last_user_text(ctx);
            let tool_names = tool_result_names_after_last_user(ctx);
            if prompt.contains("[actforce:subagent-events]") {
                return faux_assistant_message("WAKE_EVENT_HANDLED", StopReason::Stop);
            }
            if prompt.contains("WAKE_CHILD_TASK") && !prompt.contains("[Autonomy Role:") {
                return faux_assistant_message("WAKE_CHILD_RESULT", StopReason::Stop);
            }
            if prompt.contains("[Autonomy Role: execution]") {
                if prompt.contains("WAKE_EXEC_DIRECTIVE")
                    && !tool_names.iter().any(|name| name == "Agent")
                {
                    return tool_call_message(
                        "Agent",
                        json!({
                            "prompt": "WAKE_CHILD_TASK work",
                            "description": "wake child",
                            "run_in_background": true,
                            "wake_parent": true
                        }),
                    );
                }
                return faux_assistant_message("WAKE_EXEC_STARTED", StopReason::Stop);
            }
            faux_assistant_message("role ok", StopReason::Stop)
        });
        let env = setup_env(
            &temp,
            script,
            |config| {
                config
                    .with_event_batch_window(Duration::from_millis(5))
                    .with_thinking_intervals(Duration::from_secs(3600), Duration::from_secs(7200))
            },
            None,
        )
        .await;
        let controller = &env.controller;
        controller.create_agent("agent-wake").await.unwrap();
        controller
            .apply_controller_update("agent-wake", AutonomyPatch::new().goal("Wake goal"))
            .unwrap();
        controller
            .route_event(
                "agent-wake",
                AutonomyEvent::execution_directive("thinking", "WAKE_EXEC_DIRECTIVE run")
                    .with_id("evt-wake-exec"),
            )
            .unwrap();
        let exec_path = role_path(controller, "agent-wake", AutonomyRole::Execution);
        let woke = wait_until(Duration::from_secs(20), || {
            session_contains(&exec_path, "[actforce:subagent-events]")
                && session_contains(&exec_path, "WAKE_EVENT_HANDLED")
        })
        .await;
        assert!(woke, "execution session did not receive subagent terminal wake");
        let acks = crate::sessions::custom::subagent_event_acks(&exec_path).unwrap();
        assert!(
            acks.iter().any(|ack| ack.outcome == "delivered"),
            "terminal wake event should be acknowledged: {acks:?}"
        );
        assert!(crate::sessions::custom::pending_subagent_events(&exec_path)
            .unwrap()
            .is_empty());
        assert!(session_contains(&exec_path, "WAKE_CHILD_RESULT"));
    }
}
