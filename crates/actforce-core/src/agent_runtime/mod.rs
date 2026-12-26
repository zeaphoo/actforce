//! Agent runtime: v3 session files + QuickPI harness (and the legacy agent-core
//! compatibility adapter).
//!
//! QuickPI is the primary runtime backend. AgentCore is kept as a legacy
//! adapter with a deliberately smaller command surface: commands it cannot
//! implement truthfully return `unsupported_command` instead of a no-op
//! success. One [`SessionRuntime`] per session id is lazily opened from its v3
//! JSONL file, with an idle reaper and a broadcast channel of structured wire
//! events.

pub mod agentcore;
pub mod events;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};


use parking_lot::{Mutex, RwLock};
use serde_json::{json, Value};
use tokio::sync::{broadcast, oneshot};

use quickpi_agent::events::{AgentEmitter, AgentEvent};
use quickpi_agent::message::AgentMessage;
use quickpi_ai::types::{
    Api, Content, ImageContent, ThinkingLevel, UserContent, UserMessage,
};
use quickpi_harness::agent_harness::{
    AgentHarness, AgentLane, CompactionOutcome, HarnessRunOutcome, NavigationOutcome, RunResult,
};
use quickpi_harness::session::types::{
    BranchBounds, Entry, EntryOrder, EntryQuery, ProvisionedEntry, ProvisionedKind,
    SessionMetadata, SessionRepo,
};
use quickpi_harness::session::{build_session_context, Session};
use quickpi_harness::types::{
    AgentHarnessOptions, AgentHarnessResources, AgentHarnessStreamOptions, CompactionSettings,
    DrivingMode, HarnessToolExecution, RetryPolicy,
};
use quickpi_harness::watcher::HarnessWatcher;
use quickpi_harness::events::HarnessEvent;

use crate::config::{AgentBackend, CONFIG};
use crate::agent_features::subagent_wake::{is_subagent_wake_envelope, SubagentWakeDispatcher};
use crate::sessions::custom::{
    append_backend_entry, append_tool_selection_entry, backend_from_entries,
    compaction_settings_data, ToolSelection, COMPACTION_SETTINGS_CUSTOM_TYPE,
};
use crate::sessions::repo_ops::{
    append_model_change, append_session_info, append_thinking_level_change,
    compute_context_usage, create_session_file_with_parent, resolve_session_settings,
    session_title, DEFAULT_CONTEXT_WINDOW,
};
use crate::sessions::store::V3SessionRepo;
use crate::sessions::SessionConfig;
use events::agent_event_to_wire;

const EVENT_BUFFER: usize = 2048;
const IDLE_TTL: Duration = Duration::from_secs(30 * 60);

/// Error returned by runtime commands; HTTP routes map it to the frozen envelope.
#[derive(Debug, Clone)]
pub struct RuntimeError {
    pub status: u16,
    pub code: &'static str,
    pub message: String,
}

impl RuntimeError {
    pub fn new(status: u16, code: &'static str, message: impl Into<String>) -> Self {
        Self {
            status,
            code,
            message: message.into(),
        }
    }
    pub fn bad_request(code: &'static str, message: impl Into<String>) -> Self {
        Self::new(400, code, message)
    }
    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new(404, "session_not_found", message)
    }
    pub fn busy(message: impl Into<String>) -> Self {
        Self::new(409, "session_busy", message)
    }
    pub fn unsupported_command(command: &str, backend: &str) -> Self {
        Self::new(
            400,
            "unsupported_command",
            format!("command `{command}` is not supported by the {backend} backend"),
        )
    }
    pub fn unavailable(message: impl Into<String>) -> Self {
        Self::new(503, "runtime_unavailable", message)
    }
    pub fn internal(message: impl Into<String>) -> Self {
        Self::new(500, "internal_error", message)
    }
}

impl std::fmt::Display for RuntimeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message)
    }
}
impl std::error::Error for RuntimeError {}

impl From<anyhow::Error> for RuntimeError {
    fn from(error: anyhow::Error) -> Self {
        Self::internal(error.to_string())
    }
}

/// Test/embedding override: a faux model + providers used instead of resolving
/// the configured provider from the DB.
#[derive(Clone)]
pub struct ModelOverride {
    pub model: quickpi_ai::Model,
    pub providers: Vec<Arc<dyn quickpi_ai::Provider>>,
    pub label: String,
    pub provider_id: String,
    pub model_key: String,
}

pub struct AgentRegistry {
    pub session_config: SessionConfig,
    pub db_pool: crate::database::DbPool,
    pub extra_roots: Vec<PathBuf>,
    runtimes: Mutex<HashMap<String, Arc<SessionRuntime>>>,
    subagent_parents: Mutex<HashMap<String, usize>>,
    pub(crate) subagent_wake: Arc<SubagentWakeDispatcher>,
    autonomy_controllers: Mutex<HashMap<String, std::sync::Weak<crate::autonomy::AutonomyController>>>,
    model_override: RwLock<Option<ModelOverride>>,
}

impl AgentRegistry {
    pub fn new(
        session_config: SessionConfig,
        db_pool: crate::database::DbPool,
        extra_roots: Vec<PathBuf>,
    ) -> Arc<Self> {
        let subagent_wake = SubagentWakeDispatcher::new();
        let registry = Arc::new(Self {
            session_config,
            db_pool,
            extra_roots,
            runtimes: Mutex::new(HashMap::new()),
            subagent_parents: Mutex::new(HashMap::new()),
            subagent_wake: Arc::clone(&subagent_wake),
            autonomy_controllers: Mutex::new(HashMap::new()),
            model_override: RwLock::new(None),
        });
        subagent_wake.bind_registry(Arc::downgrade(&registry));
        registry
    }

    pub fn subagent_wake_dispatcher(&self) -> Arc<SubagentWakeDispatcher> {
        Arc::clone(&self.subagent_wake)
    }

    /// Register the shared autonomy controller for an agent id. Stored as a
    /// `Weak` reference so the registry never creates an ownership cycle with
    /// the controller (which holds an `Arc<AgentRegistry>`).
    pub fn register_autonomy_controller(
        &self,
        agent_id: &str,
        controller: std::sync::Weak<crate::autonomy::AutonomyController>,
    ) {
        self.autonomy_controllers
            .lock()
            .insert(agent_id.to_string(), controller);
    }

    /// Look up the live autonomy controller responsible for an agent id.
    pub fn autonomy_controller(
        &self,
        agent_id: &str,
    ) -> Option<Arc<crate::autonomy::AutonomyController>> {
        let weak = self.autonomy_controllers.lock().get(agent_id).cloned()?;
        match weak.upgrade() {
            Some(controller) => Some(controller),
            None => {
                self.autonomy_controllers.lock().remove(agent_id);
                None
            }
        }
    }

    /// Remove a registered autonomy controller reference.
    pub fn unregister_autonomy_controller(&self, agent_id: &str) {
        self.autonomy_controllers.lock().remove(agent_id);
    }

    pub(crate) fn schedule_pending_parent_wake_for_id(&self, parent_session_id: &str) {
        if parent_session_id.trim().is_empty() || !self.subagent_wake.wake_enabled(parent_session_id) {
            return;
        }
        if let Some(runtime) = self.get(parent_session_id) {
            self.subagent_wake.schedule(runtime);
        }
    }

    pub fn from_global(db_pool: crate::database::DbPool) -> Arc<Self> {
        Self::new(
            SessionConfig::from_global(),
            db_pool,
            vec![
                CONFIG.chat_attachments_dir.clone(),
                CONFIG.disks_dir.clone(),
            ],
        )
    }

    pub fn set_model_override(&self, model: quickpi_ai::Model, providers: Vec<Arc<dyn quickpi_ai::Provider>>) {
        let label = model.name.clone();
        let provider_id = model.provider.clone();
        let model_key = model.id.clone();
        *self.model_override.write() = Some(ModelOverride {
            model,
            providers,
            label,
            provider_id,
            model_key,
        });
    }

    pub fn get(&self, id: &str) -> Option<Arc<SessionRuntime>> {
        self.runtimes.lock().get(id).cloned()
    }

    pub fn open(self: &Arc<Self>, path: &Path) -> Result<Arc<SessionRuntime>, RuntimeError> {
        let header = crate::sessions::codec::read_header(path)
            .map_err(|error| RuntimeError::not_found(error.to_string()))?;
        let existing = self.runtimes.lock().get(&header.id).cloned();
        if let Some(runtime) = existing {
            runtime.touch();
            self.schedule_pending_parent_wake_for_id(&header.id);
            return Ok(runtime);
        }
        let runtime = Arc::new(SessionRuntime::new(Arc::clone(self), path.to_path_buf()));
        self.runtimes.lock().insert(header.id.clone(), runtime.clone());
        runtime.touch();
        self.subagent_wake.on_parent_runtime_opened(&header.id);
        Ok(runtime)
    }

    pub fn open_by_id(self: &Arc<Self>, id: &str) -> Result<Arc<SessionRuntime>, RuntimeError> {
        if let Some(runtime) = self.get(id) {
            runtime.touch();
            self.schedule_pending_parent_wake_for_id(id);
            return Ok(runtime);
        }
        let path = crate::sessions::resolve_session_path(&self.session_config, id)
            .ok_or_else(|| RuntimeError::not_found(format!("Session not found: {id}")))?;
        self.open(&path)
    }

    pub fn remove(&self, id: &str) {
        if let Some(runtime) = self.runtimes.lock().remove(id) {
            runtime.abort_sync();
        }
    }

    pub fn running_ids(&self) -> Vec<String> {
        let mut ids: Vec<String> = self
            .runtimes
            .lock()
            .iter()
            .filter(|(_, runtime)| runtime.is_running())
            .map(|(id, _)| id.clone())
            .collect();
        ids.sort();
        ids
    }

    /// Track that `parent_id` has a live subagent run. The status snapshot uses
    /// this to keep the parent from being reported as completed while its
    /// subagent can still wake it again with a follow-up run.
    pub fn begin_subagent_run(&self, parent_id: &str) {
        if parent_id.trim().is_empty() {
            return;
        }
        *self
            .subagent_parents
            .lock()
            .entry(parent_id.to_string())
            .or_insert(0) += 1;
    }

    pub fn end_subagent_run(&self, parent_id: &str) {
        if parent_id.trim().is_empty() {
            return;
        }
        let mut active = self.subagent_parents.lock();
        if let Some(count) = active.get_mut(parent_id) {
            if *count <= 1 {
                active.remove(parent_id);
            } else {
                *count -= 1;
            }
        }
    }

    /// Parent session ids with at least one active subagent (queued/running).
    pub fn subagents_active_ids(&self) -> Vec<String> {
        let mut ids: Vec<String> = self.subagent_parents.lock().keys().cloned().collect();
        ids.sort();
        ids
    }

    pub fn all_ids(&self) -> Vec<String> {
        self.runtimes.lock().keys().cloned().collect()
    }

    pub fn shutdown(&self) {
        let runtimes: Vec<Arc<SessionRuntime>> = self.runtimes.lock().values().cloned().collect();
        for runtime in runtimes {
            runtime.abort_sync();
        }
    }

    pub fn reap_idle(&self, timeout: Duration) -> Vec<String> {
        let idle: Vec<String> = self
            .runtimes
            .lock()
            .iter()
            .filter(|(_, runtime)| !runtime.is_running() && runtime.idle_for() >= timeout)
            .map(|(id, _)| id.clone())
            .collect();
        for id in &idle {
            self.remove(id);
        }
        idle
    }

    pub fn spawn_reaper(self: &Arc<Self>) {
        let registry = Arc::clone(self);
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_secs(60));
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                interval.tick().await;
                registry.reap_idle(IDLE_TTL);
            }
        });
    }

    pub async fn create_session(
        self: &Arc<Self>,
        cwd: &str,
        model_row_id: Option<&str>,
        backend: Option<&str>,
        thinking_level: Option<&str>,
        tool_names: Option<&[String]>,
        name: Option<&str>,
        parent_session: Option<&Path>,
    ) -> Result<Arc<SessionRuntime>, RuntimeError> {
        let cwd = if cwd.trim().is_empty() {
            crate::projects::ensure_default_project(&self.db_pool)
                .await
                .map_err(|error| RuntimeError::bad_request("invalid_cwd", error.to_string()))?
                .root_dir
        } else {
            crate::projects::resolve_or_create_project_for_cwd(&self.db_pool, Some(cwd))
                .await
                .map_err(|error| RuntimeError::bad_request("invalid_cwd", error.to_string()))?
                .root_dir
        };
        let cwd_path = PathBuf::from(&cwd);
        if !cwd_path.is_dir() {
            return Err(RuntimeError::bad_request(
                "invalid_cwd",
                format!("working directory does not exist: {cwd}"),
            ));
        }
        let path = create_session_file_with_parent(&self.session_config, &cwd_path, parent_session)
            .map_err(RuntimeError::from)?;
        append_backend_entry(&path, backend.unwrap_or_else(|| AgentBackend::QuickPi.as_str()))
            .map_err(RuntimeError::from)?;
        if let Some(name) = name.filter(|value| !value.trim().is_empty()) {
            append_session_info(&path, name.trim()).map_err(RuntimeError::from)?;
        }
        if let Some(level) = thinking_level {
            append_thinking_level_change(&path, validate_thinking(level)?)
                .map_err(RuntimeError::from)?;
        }
        // Snapshot the resolved model into the file when one can be resolved.
        if let Ok(selection) = match model_row_id {
            Some(id) => crate::llm::resolve_model_choice(&self.db_pool, Some(id)).await,
            None => crate::llm::resolve_model_choice(&self.db_pool, None).await,
        } {
            let _ = append_model_change(
                &path,
                &selection.model.provider_id,
                &selection.model.model_id,
            );
        }
        if let Some(tools) = tool_names {
            let selection = ToolSelection {
                preset: None,
                tools: tools.to_vec(),
            };
            append_tool_selection_entry(&path, &selection).map_err(RuntimeError::from)?;
        }
        self.open(&path)
    }
}

fn validate_thinking(level: &str) -> Result<&str, RuntimeError> {
    match level {
        "off" | "minimal" | "low" | "medium" | "high" | "xhigh" | "max" => Ok(level),
        _ => Err(RuntimeError::bad_request(
            "invalid_thinking_level",
            format!("invalid thinking level: {level}"),
        )),
    }
}

fn parse_thinking(level: &str) -> ThinkingLevel {
    serde_json::from_value(Value::String(level.to_string())).unwrap_or(ThinkingLevel::Off)
}

/// Derive the settlement error/aborted pair from a harness run result.
/// Mirrors Pi Star's `prompt_error` + `agent_settled.aborted` semantics: an
/// explicit abort outcome counts as aborted even without an error message;
/// failed results carry their message (or code when no message is present).
fn prompt_run_error(
    result: &Result<RunResult, quickpi_harness::result::HarnessError>,
) -> (Option<String>, bool) {
    match result {
        Err(error) => {
            let message = error.to_string();
            let aborted = message.to_ascii_lowercase().contains("abort");
            (Some(message), aborted)
        }
        Ok(run) => match &run.outcome {
            HarnessRunOutcome::Failed { error, .. } => {
                let message = if error.message.trim().is_empty() {
                    error.code.clone()
                } else {
                    error.message.clone()
                };
                let aborted = error.code.eq_ignore_ascii_case("aborted")
                    || message.to_ascii_lowercase().contains("abort");
                (Some(message), aborted)
            }
            HarnessRunOutcome::Aborted { .. } => (None, true),
            _ => (None, false),
        },
    }
}

/// Ordered prompt-settlement events (`prompt_error` when present, then
/// `agent_settled`, then `prompt_done`). `agent_end` belongs to the harness
/// agent loop and is not re-emitted here.
fn prompt_settlement_events(error_message: Option<&str>, aborted: bool) -> Vec<Value> {
    let mut events = Vec::with_capacity(3);
    if let Some(message) = error_message {
        events.push(json!({
            "type": "prompt_error",
            "errorMessage": message,
        }));
    }
    events.push(json!({
        "type": "agent_settled",
        "aborted": aborted,
    }));
    events.push(json!({
        "type": "prompt_done",
        "aborted": aborted,
    }));
    events
}

struct WireEmitter {
    events: broadcast::Sender<Value>,
    prompt_persisted: Arc<Mutex<Option<oneshot::Sender<()>>>>,
}

impl WireEmitter {
    fn forward(&self, event: &AgentEvent) {
        if let AgentEvent::MessageEnd { message } = event {
            if matches!(message, AgentMessage::User(_)) {
                if let Some(sender) = self.prompt_persisted.lock().take() {
                    let _ = sender.send(());
                }
            }
        }
        if let Some(value) = agent_event_to_wire(event) {
            // Internal subscribers (subagents, diagnostics) need complete wire
            // events such as `turn_end`; client projection happens at the
            // stream source boundary in `stream.rs`.
            let _ = self.events.send(value);
        }
    }
}

impl AgentEmitter for WireEmitter {
    fn emit(&self, event: AgentEvent) -> futures::future::BoxFuture<'static, ()> {
        self.forward(&event);
        Box::pin(async {})
    }
    fn try_emit(&self, event: AgentEvent) {
        self.forward(&event);
    }
}

struct QuickPiInner {
    id: String,
    path: PathBuf,
    cwd: PathBuf,
    registry: Arc<AgentRegistry>,
    lane: Arc<dyn AgentLane>,
    harness: AgentHarness,
    session: Session,
    events: broadcast::Sender<Value>,
    running: Arc<AtomicBool>,
    compacting: Arc<AtomicBool>,
    model: RwLock<Option<crate::llm::ResolvedModel>>,
    model_override: Option<ModelOverride>,
    model_fallback: RwLock<bool>,
    provider_id: String,
    api: Api,
    thinking: RwLock<String>,
    active_tools: RwLock<Vec<String>>,
    tool_preset: RwLock<Option<String>>,
    all_tools: RwLock<Value>,
    system_prompt: RwLock<String>,
    context_files: RwLock<Vec<Value>>,
    parking: Mutex<Vec<Value>>,
    prompt_persisted: Arc<Mutex<Option<oneshot::Sender<()>>>>,
    subagents: Option<Arc<crate::agent_features::SubagentController>>,
    _compaction_watcher: HarnessWatcher,
}

struct AgentCoreInner {
    stream: tokio::sync::Mutex<Option<tokio::sync::mpsc::Receiver<Value>>>,
    // Reserved for the adapter lifecycle; agent-core owns its own loop.
}

/// One user-facing session. Backend is selected by the session file's
/// `actforce:backend` entry (default QuickPI).
pub struct SessionRuntime {
    pub registry: Arc<AgentRegistry>,
    pub path: PathBuf,
    pub id: String,
    pub cwd: PathBuf,
    backend: RwLock<Option<AgentBackend>>,
    quickpi: RwLock<Option<Arc<QuickPiInner>>>,
    agentcore: RwLock<Option<Arc<agentcore::AgentCoreBackend>>>,
    last_activity: Mutex<Instant>,
}

impl SessionRuntime {
    fn new(registry: Arc<AgentRegistry>, path: PathBuf) -> Self {
        let header = crate::sessions::codec::read_header(&path).ok();
        let id = header.as_ref().map(|h| h.id.clone()).unwrap_or_default();
        let cwd = header
            .as_ref()
            .map(|h| PathBuf::from(&h.cwd))
            .unwrap_or_else(|| PathBuf::from("."));
        let backend = crate::sessions::codec::read_session(&path)
            .ok()
            .map(|session| backend_from_entries(&session.entries, None))
            .unwrap_or_default();
        Self {
            registry,
            path,
            id,
            cwd,
            backend: RwLock::new(Some(backend)),
            quickpi: RwLock::new(None),
            agentcore: RwLock::new(None),
            last_activity: Mutex::new(Instant::now()),
        }
    }

    pub fn touch(&self) {
        *self.last_activity.lock() = Instant::now();
    }

    pub fn idle_for(&self) -> Duration {
        self.last_activity.lock().elapsed()
    }

    /// Live subagent controller attached to this session's tool bundle, when
    /// the session has been opened with feature tools.
    pub fn subagent_controller(&self) -> Option<Arc<crate::agent_features::SubagentController>> {
        self.quickpi
            .read()
            .as_ref()
            .and_then(|inner| inner.subagents.clone())
    }

    pub fn is_running(&self) -> bool {
        if let Some(core) = self.agentcore.read().as_ref() {
            if core.is_running() {
                return true;
            }
        }
        self.quickpi
            .read()
            .as_ref()
            .map(|inner| inner.running.load(Ordering::SeqCst) || inner.compacting.load(Ordering::SeqCst))
            .unwrap_or(false)
    }

    pub fn abort_sync(&self) {
        self.registry
            .subagent_wake
            .on_parent_aborted(&self.id);
        if let Some(core) = self.agentcore.read().as_ref() {
            core.abort_sync();
        }
        if let Some(inner) = self.quickpi.read().as_ref() {
            let lane = inner.lane.clone();
            let _ = std::thread::spawn(move || {
                let _ = futures::executor::block_on(lane.abort());
            });
        }
    }

    pub fn backend(&self) -> AgentBackend {
        self.backend.read().clone().unwrap_or_default()
    }

    pub async fn ensure_ready(&self) -> Result<(), RuntimeError> {
        // A session that has no live runtime may have been cut off mid-tool.
        // Repair its trailing dangling tool calls before the harness opens it.
        if self.quickpi.read().is_none() && self.agentcore.read().is_none() {
            let path = self.path.clone();
            let _ = tokio::task::spawn_blocking(move || {
                crate::sessions::read_session_repairing_interruptions(&path)
            })
            .await;
        }
        let backend = self
            .sessions_backend()
            .unwrap_or_else(|| self.backend());
        *self.backend.write() = Some(backend);
        match backend {
            AgentBackend::QuickPi => {
                let needs_open = self.quickpi.read().is_none();
                if needs_open {
                    let inner = self.open_quickpi().await?;
                    *self.quickpi.write() = Some(inner);
                }
            }
            AgentBackend::AgentCore => {
                let needs_open = self.agentcore.read().is_none();
                if needs_open {
                    let inner = Arc::new(agentcore::AgentCoreBackend::new(
                        Arc::clone(&self.registry),
                        self.path.clone(),
                        self.cwd.clone(),
                    )?);
                    *self.agentcore.write() = Some(inner);
                }
            }
        }
        self.registry.schedule_pending_parent_wake_for_id(&self.id);
        Ok(())
    }

    fn sessions_backend(&self) -> Option<AgentBackend> {
        crate::sessions::codec::read_session(&self.path)
            .ok()
            .map(|session| backend_from_entries(&session.entries, None))
    }

    async fn open_quickpi(&self) -> Result<Arc<QuickPiInner>, RuntimeError> {
        let session_file = crate::sessions::codec::read_session(&self.path)
            .map_err(|error| RuntimeError::internal(error.to_string()))?;
        let settings = resolve_session_settings(&session_file.entries, session_file.leaf_id().as_deref());
        let initial_tool_preset = settings
            .tool_selection
            .as_ref()
            .and_then(|selection| selection.preset.clone());
        let (model, providers, resolved_row, override_model, model_fallback) =
            self.build_model(&session_file.entries, &settings).await?;

        let (events, _) = broadcast::channel(EVENT_BUFFER);
        let event_sink: crate::agent_features::NestedEventSink = Arc::new({
            let tx = events.clone();
            move |event| {
                let _ = tx.send(event);
            }
        });
        let bundle = crate::agent_features::build_session_tools(
            Arc::clone(&self.registry),
            &self.cwd,
            &self.path,
            None,
            Some(event_sink),
        )
        .await;
        let active_tools = bundle.active_tools.clone();
        let prompt_snapshot =
            compose_quickpi_prompt(&self.registry, &self.cwd, &active_tools).await;
        let system_prompt = prompt_snapshot.system_prompt;
        let context_file_summaries = prompt_snapshot.context_files;
        let tool_definitions: Vec<Value> = bundle
            .tools
            .iter()
            .map(|tool| {
                let schema = tool.tool.schema();
                json!({
                    "name": schema.name,
                    "description": schema.description,
                    "parameters": schema.parameters.as_value().clone(),
                })
            })
            .collect();

        // Re-open the durable session through the harness's V3 storage.
        let repo = V3SessionRepo::new(self.registry.session_config.clone(), self.cwd.clone());
        let storage = repo
            .open(&SessionMetadata {
                id: self.id.clone(),
                created_at: 0,
                parent_session_id: None,
            })
            .await
            .map_err(|error| RuntimeError::internal(error.to_string()))?;
        let session = Session::new(Arc::new(storage), None);

        let prompt_persisted = Arc::new(Mutex::new(None));
        let emitter = Arc::new(WireEmitter {
            events: events.clone(),
            prompt_persisted: prompt_persisted.clone(),
        });
        let compacting = Arc::new(AtomicBool::new(false));
        let thinking = settings.thinking_level.clone();
        let compaction = CompactionSettings {
            enabled: settings.auto_compaction,
            ..CompactionSettings::default()
        };
        let options = AgentHarnessOptions {
            model: model.clone(),
            thinking_level: parse_thinking(&thinking),
            active_tool_names: active_tools.clone(),
            tools: bundle.tools,
            system_prompt: Some(system_prompt.clone()),
            resources: AgentHarnessResources::default(),
            stream_options: AgentHarnessStreamOptions::default(),
            retry: RetryPolicy::default(),
            compaction,
            steering_mode: quickpi_agent::types::QueueMode::All,
            follow_up_mode: quickpi_agent::types::QueueMode::All,
            tool_execution: HarnessToolExecution::Parallel,
            drive: DrivingMode::Automatic,
            session: session.clone(),
            allow_existing_session: true,
            models: providers,
            to_provider_messages: None,
            entry_projectors: Default::default(),
            entry_transforms: Vec::new(),
            agent_emitter: Some(emitter),
            before_tool_call: None,
            after_tool_call: None,
            transform_context: None,
            provider_hooks: None,
        };
        let harness = AgentHarness::create(options)
            .await
            .map_err(|error| RuntimeError::unavailable(error.to_string()))?;
        let lane = harness.lane("main");
        let watcher_events = events.clone();
        let watcher_compacting = compacting.clone();
        let compaction_watcher = harness.watch_session(move |event| {
            let HarnessEvent::CompactionProgress(progress) = event else { return };
            if progress.manual {
                return;
            }
            watcher_compacting.store(progress.active, Ordering::SeqCst);
            let mut value = json!({
                "type": if progress.active { "compaction_start" } else { "compaction_end" },
                "reason": "auto",
            });
            if !progress.active {
                if let (Some(tokens_before), Some(tokens_after)) =
                    (progress.tokens_before, progress.tokens_after)
                {
                    value["result"] = json!({
                        "tokensBefore": tokens_before,
                        "estimatedTokensAfter": tokens_after,
                    });
                }
                if let Some(error) = &progress.error_message {
                    value["errorMessage"] = json!(error);
                }
                if progress.aborted {
                    value["aborted"] = json!(true);
                }
            }
            let _ = watcher_events.send(value);
        });
        let harness_session = harness.session().clone();
        let tools_value = Value::Array(tool_definitions);
        let subagents = bundle.subagents.clone();
        Ok(Arc::new(QuickPiInner {
            id: self.id.clone(),
            path: self.path.clone(),
            cwd: self.cwd.clone(),
            registry: Arc::clone(&self.registry),
            lane,
            harness,
            session: harness_session,
            events,
            running: Arc::new(AtomicBool::new(false)),
            compacting,
            model: RwLock::new(resolved_row),
            model_override: override_model,
            model_fallback: RwLock::new(model_fallback),
            provider_id: model.provider.clone(),
            api: model.api.clone(),
            thinking: RwLock::new(thinking),
            active_tools: RwLock::new(active_tools),
            tool_preset: RwLock::new(initial_tool_preset),
            all_tools: RwLock::new(tools_value),
            system_prompt: RwLock::new(system_prompt),
            context_files: RwLock::new(context_file_summaries),
            parking: Mutex::new(Vec::new()),
            prompt_persisted,
            subagents,
            _compaction_watcher: compaction_watcher,
        }))
    }

    async fn build_model(
        &self,
        entries: &[Value],
        settings: &crate::sessions::repo_ops::SessionSettings,
    ) -> Result<(quickpi_ai::Model, Vec<Arc<dyn quickpi_ai::Provider>>, Option<crate::llm::ResolvedModel>, Option<ModelOverride>, bool), RuntimeError> {
        let _ = entries;
        if let Some(override_model) = self.registry.model_override.read().clone() {
            return Ok((
                override_model.model.clone(),
                override_model.providers.clone(),
                None,
                Some(override_model),
                false,
            ));
        }
        let (provider, model_id) = settings
            .model
            .as_ref()
            .map(|model| (Some(model.provider.as_str()), Some(model.model_id.as_str())))
            .unwrap_or((None, None));
        let selection = crate::llm::resolve_session_model(&self.registry.db_pool, provider, model_id)
            .await
            .map_err(|error| RuntimeError::unavailable(error.to_string()))?;
        let fallback = selection.fallback;
        let config = selection.model.to_quickpi_config();
        let (model, providers) = config
            .build()
            .map_err(|error| RuntimeError::unavailable(error.to_string()))?;
        Ok((model, providers, Some(selection.model), None, fallback))
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Value> {
        if let Some(core) = self.agentcore.read().as_ref() {
            return core.subscribe();
        }
        if let Some(inner) = self.quickpi.read().as_ref() {
            return inner.events.subscribe();
        }
        // No backend opened yet: return a channel that never emits. The route
        // opens the runtime before subscribing in practice.
        let (_tx, rx) = broadcast::channel(1);
        rx
    }

    pub async fn subscribe_ensured(&self) -> Result<broadcast::Receiver<Value>, RuntimeError> {
        self.ensure_ready().await?;
        Ok(self.subscribe())
    }

    pub fn emit_event(&self, event: Value) {
        if let Some(core) = self.agentcore.read().as_ref() {
            core.emit(event);
            return;
        }
        if let Some(inner) = self.quickpi.read().as_ref() {
            let _ = inner.events.send(event);
        }
    }

    pub async fn send_command(&self, command: Value) -> Result<Value, RuntimeError> {
        let command_kind = command.get("type").and_then(Value::as_str).unwrap_or("");
        if command_kind == "setBackend" {
            self.touch();
            return self.set_backend(&command).await;
        }
        let wake_envelope = command_kind == "prompt"
            && command
                .get("message")
                .and_then(Value::as_str)
                .is_some_and(is_subagent_wake_envelope);
        match command_kind {
            "abort" => self.registry.subagent_wake.on_parent_aborted(&self.id),
            "clearQueue" => self.registry.subagent_wake.on_parent_queue_cleared(&self.id),
            "prompt" | "steer" | "followUp" if !wake_envelope => {
                self.registry.subagent_wake.on_parent_user_prompt(&self.id);
            }
            _ => {}
        }
        let running_core = self.agentcore.read().as_ref().cloned();
        if let Some(core) = running_core {
            if core.is_running() {
                return core.send_command(command).await;
            }
        }
        self.ensure_ready().await?;
        self.touch();
        let core = self.agentcore.read().as_ref().cloned();
        if let Some(core) = core {
            return core.send_command(command).await;
        }
        let inner = self
            .quickpi
            .read()
            .as_ref()
            .cloned()
            .ok_or_else(|| RuntimeError::internal("QuickPI runtime not initialized"))?;
        send_quickpi_command(&inner, &command).await
    }

    /// Switch the session's persisted backend while idle. The backend entry is
    /// appended only after validation and busy checks succeed; model, thinking,
    /// tool selection and other entries on the active branch are preserved.
    async fn set_backend(&self, command: &Value) -> Result<Value, RuntimeError> {
        let raw = command
            .get("backend")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .ok_or_else(|| RuntimeError::bad_request("invalid_argument", "backend is required"))?;
        let target = AgentBackend::parse(raw)
            .filter(|backend| backend.is_supported())
            .ok_or_else(|| {
                RuntimeError::bad_request(
                    "invalid_argument",
                    format!("unsupported backend: {raw}"),
                )
            })?;
        if self.is_running() {
            return Err(RuntimeError::busy("cannot switch backend while running"));
        }
        let current = self.sessions_backend().unwrap_or_else(|| self.backend());
        if target == current {
            *self.backend.write() = Some(target);
            return Ok(json!({
                "backend": target.as_str(),
                "changed": false,
            }));
        }
        append_backend_entry(&self.path, target.as_str()).map_err(RuntimeError::from)?;
        *self.backend.write() = Some(target);
        // Drop the old engine and rebuild the cached runtime so every later
        // state/command opens the newly selected backend.
        *self.quickpi.write() = None;
        *self.agentcore.write() = None;
        self.registry.remove(&self.id);
        let _reopened = self.registry.open(&self.path)?;
        self.ensure_ready().await?;
        Ok(json!({
            "backend": target.as_str(),
            "changed": true,
        }))
    }

    pub async fn state(&self) -> Value {
        if self.ensure_ready().await.is_ok() {
            let backend = self.backend();
            let core = self.agentcore.read().as_ref().cloned();
            if let Some(core) = core {
                let mut value = core.state();
                value["backend"] = json!(backend.as_str());
                return value;
            }
            let quickpi = self.quickpi.read().as_ref().cloned();
            if let Some(inner) = quickpi {
                let mut value = inner.state_json().await;
                value["backend"] = json!(backend.as_str());
                return value;
            }
        }
        let backend = self.backend();
        let mut file_state = crate::sessions::read_session(&self.path)
            .ok()
            .map(|session| {
                let leaf = session.leaf_id();
                let settings = resolve_session_settings(&session.entries, leaf.as_deref());
                let context_usage = compute_context_usage(
                    &session.entries,
                    leaf.as_deref(),
                    Some(DEFAULT_CONTEXT_WINDOW),
                );
                json!({
                    "running": false,
                    "sessionId": session.id(),
                    "sessionFile": self.path.to_string_lossy(),
                    "sessionName": session.name(),
                    "model": settings.model.map(|m| json!({"provider": m.provider, "id": m.model_id, "modelId": m.model_id})),
                    "modelFallback": false,
                    "thinkingLevel": settings.thinking_level,
                    "isStreaming": false,
                    "isCompacting": false,
                    "queuedMessages": {"steering": [], "followUp": []},
                    "parkedMessages": [],
                    "autoCompaction": settings.auto_compaction,
                    "activeTools": settings.tool_selection.as_ref().map(|s| s.tools.clone()).unwrap_or_default(),
                    "toolSelection": settings.tool_selection,
                    "contextUsage": context_usage,
                })
            })
            .unwrap_or_else(|| json!({
                "running": false,
                "sessionId": self.id,
                "contextUsage": compute_context_usage(&[], None, Some(DEFAULT_CONTEXT_WINDOW)),
            }));
        file_state["backend"] = json!(backend.as_str());
        file_state
    }

    /// Read-only snapshot of the composed system prompt and its context files.
    pub async fn system_prompt(&self) -> Result<Value, RuntimeError> {
        self.ensure_ready().await?;
        if let Some(core) = self.agentcore.read().as_ref().cloned() {
            return Ok(core.system_prompt());
        }
        let quickpi = self.quickpi.read().as_ref().cloned();
        if let Some(inner) = quickpi {
            // Idle snapshots rebuild from current skill/context state so a
            // skill toggle or context-file edit is visible without reopening
            // the session.
            if !inner.running.load(Ordering::SeqCst) && !inner.compacting.load(Ordering::SeqCst) {
                inner.refresh_prompt().await;
            }
            return Ok(inner.system_prompt_json());
        }
        Err(RuntimeError::internal("runtime not initialized"))
    }

    /// Switch the active branch leaf while the session is idle. Persists the
    /// leaf pointer and keeps the live harness (and its event channel) intact.
    pub async fn switch_leaf(&self, leaf_id: &str) -> Result<Value, RuntimeError> {
        if self.is_running() {
            return Err(RuntimeError::busy("cannot switch branch while running"));
        }
        let target = leaf_id.trim().to_string();
        if target.is_empty() {
            return Err(RuntimeError::bad_request("invalid_argument", "leafId is required"));
        }
        let session = crate::sessions::read_session(&self.path)
            .map_err(|error| RuntimeError::internal(error.to_string()))?;
        if !session
            .entries
            .iter()
            .any(|entry| crate::sessions::entry_id(entry).as_deref() == Some(target.as_str()))
        {
            return Err(RuntimeError::new(
                404,
                "entry_not_found",
                format!("Branch entry not found: {target}"),
            ));
        }
        // AgentCore reads the file on each prompt; persisting the pointer is
        // enough. QuickPI keeps a live lane in memory, so navigate through the
        // harness to move both the lane and the durable pointer.
        let core_open = self.agentcore.read().is_some();
        let quickpi = if core_open {
            None
        } else {
            self.quickpi.read().as_ref().cloned()
        };
        if let Some(inner) = quickpi {
            return send_quickpi_command(
                &inner,
                &json!({"type": "navigateTree", "leafId": target}),
            )
            .await;
        }
        crate::sessions::append_leaf_pointer(&self.path, Some(&target))
            .map_err(|error| RuntimeError::internal(error.to_string()))?;
        let settings = resolve_session_settings(&session.entries, Some(&target));
        Ok(json!({
            "ok": true,
            "sessionId": self.id,
            "leafId": target,
            "thinkingLevel": settings.thinking_level,
            "model": settings.model.map(|m| json!({"provider": m.provider, "modelId": m.model_id})),
            "toolSelection": settings.tool_selection,
        }))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

struct QuickPiPromptSnapshot {
    system_prompt: String,
    context_files: Vec<Value>,
}

/// Compose the QuickPI system prompt and its provenance from the current
/// session state: project/global context files, enabled skills, and host extra
/// instructions. Shared by initial session open and idle refresh paths.
async fn compose_quickpi_prompt(
    registry: &AgentRegistry,
    cwd: &Path,
    active_tools: &[String],
) -> QuickPiPromptSnapshot {
    let files = crate::agent_context::collect_context_files(
        cwd,
        &CONFIG.agent_paths.global_instructions,
    );
    let agent_dir = crate::agent_features::agent_dir_for_registry(registry);
    let skills = crate::agent_context::load_enabled_skills(&registry.db_pool, &agent_dir).await;
    let context_pairs: Vec<(String, String)> = files
        .iter()
        .map(|file| (file.path_string(), file.content.clone()))
        .collect();
    let extra = crate::agent_context::extra_system_prompt();
    let system_prompt = quickpi::prompt::build_system_prompt(&quickpi::prompt::PromptInput {
        cwd,
        tool_names: active_tools,
        skills: &skills,
        context_files: &context_pairs,
        extra: extra.as_deref(),
    });
    let context_files = crate::agent_context::context_file_summaries(&files);
    QuickPiPromptSnapshot {
        system_prompt,
        context_files,
    }
}

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

fn prompt_text(command: &Value) -> String {
    if let Some(text) = command.get("message").and_then(Value::as_str) {
        return text.to_string();
    }
    if let Some(content) = command.get("content") {
        if let Some(text) = content.as_str() {
            return text.to_string();
        }
        if let Some(blocks) = content.as_array() {
            return blocks
                .iter()
                .filter_map(|block| {
                    block
                        .get("text")
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                })
                .collect::<Vec<_>>()
                .join("\n");
        }
    }
    String::new()
}

fn prompt_images(command: &Value) -> Vec<ImageContent> {
    let mut images = Vec::new();
    if let Some(items) = command.get("images").and_then(Value::as_array) {
        for item in items {
            let data = item.get("data").and_then(Value::as_str).unwrap_or("");
            let mime = item
                .get("mimeType")
                .or_else(|| item.get("mime_type"))
                .and_then(Value::as_str)
                .unwrap_or("image/png");
            if !data.is_empty() {
                images.push(ImageContent {
                    kind: Default::default(),
                    data: data.to_string(),
                    mime_type: mime.to_string(),
                });
            }
        }
    }
    images
}

fn prompt_message(command: &Value) -> AgentMessage {
    let mut text = prompt_text(command);
    if let Some(attachments) = command.get("attachments").and_then(Value::as_array) {
        if !attachments.is_empty() {
            text.push_str("\n\n## Attachments\n");
            for attachment in attachments {
                let name = attachment.get("name").and_then(Value::as_str).unwrap_or("file");
                let path = attachment.get("path").and_then(Value::as_str).unwrap_or("");
                text.push_str(&format!("- {name}: {path}\n"));
            }
        }
    }
    let images = prompt_images(command);
    let content = if images.is_empty() {
        UserContent::Text(text)
    } else {
        let mut blocks = vec![Content::text(text)];
        for image in images {
            blocks.push(Content::Image(image));
        }
        UserContent::Blocks(blocks)
    };
    AgentMessage::User(UserMessage {
        role: quickpi_ai::types::UserRole,
        content,
        timestamp: now_ms(),
    })
}

impl QuickPiInner {
    async fn refresh_prompt(&self) -> bool {
        let active_tools = self.active_tools.read().clone();
        let snapshot = compose_quickpi_prompt(&self.registry, &self.cwd, &active_tools).await;
        match self.harness.set_system_prompt(Some(snapshot.system_prompt.clone())).await {
            Ok(()) => {
                *self.system_prompt.write() = snapshot.system_prompt;
                *self.context_files.write() = snapshot.context_files;
                true
            }
            Err(error) => {
                tracing::debug!(%error, "failed to refresh QuickPI system prompt");
                false
            }
        }
    }

    fn available_tool_names(&self) -> Vec<String> {
        let mut names = Vec::new();
        if let Value::Array(items) = self.all_tools.read().clone() {
            for item in items {
                if let Some(name) = item.get("name").and_then(Value::as_str) {
                    names.push(name.to_string());
                }
            }
        }
        names
    }

    fn resolve_tool_selection(&self, selection: Option<&ToolSelection>) -> Vec<String> {
        let available = self.available_tool_names();
        let filter = crate::agent_features::ToolFilter::from_selection(selection.cloned());
        crate::agent_features::resolve_active_tools(&available, &filter)
    }

    fn system_prompt_json(&self) -> Value {
        json!({
            "sessionId": self.id,
            "systemPrompt": self.system_prompt.read().clone(),
            "contextFiles": self.context_files.read().clone(),
        })
    }

    async fn queued_messages_json(&self) -> Value {
        self.lane
            .queued_messages()
            .await
            .map(|messages| {
                json!({
                    "steering": messages.steering,
                    "followUp": messages.follow_up,
                })
            })
            .unwrap_or_else(|_| json!({"steering": [], "followUp": []}))
    }

    fn parked_messages(&self) -> Vec<String> {
        self.parking
            .lock()
            .iter()
            .map(prompt_text)
            .collect::<Vec<_>>()
    }

    async fn estimate_tokens_after_compaction(&self) -> Option<i64> {
        let leaf = self.session.get_leaf_id().await.ok().flatten()?;
        let query = EntryQuery {
            order: Some(EntryOrder::OldestFirst),
            ..Default::default()
        };
        let bounds = BranchBounds {
            start: Some(leaf),
            ..Default::default()
        };
        let entries = self
            .session
            .find_entries_on_branch(&query, &bounds)
            .await
            .ok()?;
        let context = build_session_context(&entries, &Default::default());
        Some(quickpi_harness::compaction::estimate_context_tokens(&context.messages).tokens)
    }

    async fn reload_branch_settings(&self) {
        let Ok(session) = crate::sessions::read_session(&self.path) else {
            return;
        };
        let leaf = session.leaf_id();
        let settings = resolve_session_settings(&session.entries, leaf.as_deref());
        if let Ok(level) = validate_thinking(&settings.thinking_level) {
            let level = level.to_string();
            if self.lane.set_thinking_level(parse_thinking(&level)).await.is_ok() {
                *self.thinking.write() = level;
            }
        }
        if self.model_override.is_none() {
            if let Some(reference) = settings.model.as_ref() {
                if let Ok(selection) = crate::llm::resolve_session_model(
                    &self.registry.db_pool,
                    Some(reference.provider.as_str()),
                    Some(reference.model_id.as_str()),
                )
                .await
                {
                    let fallback = selection.fallback;
                    if let Ok((model, providers)) = selection.model.to_quickpi_config().build() {
                        if self.harness.set_models(providers).await.is_ok()
                            && self.lane.set_model(model).await.is_ok()
                        {
                            *self.model.write() = Some(selection.model);
                            *self.model_fallback.write() = fallback;
                        }
                    }
                }
            }
        }
        let selection = settings.tool_selection.as_ref();
        let tools = self.resolve_tool_selection(selection);
        if self.lane.set_active_tools(tools.clone()).await.is_ok() {
            *self.active_tools.write() = tools;
            *self.tool_preset.write() = selection.and_then(|value| value.preset.clone());
        }
        self.refresh_prompt().await;
    }

    async fn state_json(&self) -> Value {
        let model = self.model.read().clone();
        let model_fallback = *self.model_fallback.read();
        let model_value = model
            .as_ref()
            .map(|model| {
                json!({
                    "provider": model.provider_id,
                    "providerId": model.provider_id,
                    "id": model.model_id,
                    "modelId": model.model_id,
                    "name": model.name,
                    "fallback": model_fallback,
                    "contextWindow": model.context_window,
                })
            })
            .or_else(|| {
                self.model_override.as_ref().map(|model| {
                    json!({
                        "provider": model.provider_id,
                        "providerId": model.provider_id,
                        "id": model.model_key,
                        "modelId": model.model_key,
                        "name": model.label,
                        "fallback": model_fallback,
                        "contextWindow": model.model.context_window,
                    })
                })
            });
        let queued = self.queued_messages_json().await;
        let parked = self.parked_messages();
        let auto_compaction = self.harness.compaction_settings().enabled;
        let session_file = crate::sessions::read_session(&self.path).ok();
        let session_name = session_file
            .as_ref()
            .and_then(|session| session_title(&session.entries));
        let context_window = model
            .as_ref()
            .map(|model| model.context_window)
            .or_else(|| self.model_override.as_ref().map(|model| model.model.context_window))
            .filter(|value| *value > 0)
            .unwrap_or(DEFAULT_CONTEXT_WINDOW);
        let context_usage = session_file
            .as_ref()
            .map(|session| {
                compute_context_usage(
                    &session.entries,
                    session.leaf_id().as_deref(),
                    Some(context_window),
                )
            })
            .unwrap_or_else(|| compute_context_usage(&[], None, Some(context_window)));
        let active_tools = self.active_tools.read().clone();
        let preset = self.tool_preset.read().clone();
        json!({
            "backend": "quickpi",
            "running": self.running.load(Ordering::SeqCst),
            "sessionId": self.id,
            "sessionFile": self.path.to_string_lossy(),
            "sessionName": session_name,
            "model": model_value,
            "modelFallback": model_fallback,
            "thinkingLevel": self.thinking.read().clone(),
            "isStreaming": self.running.load(Ordering::SeqCst),
            "isCompacting": self.compacting.load(Ordering::SeqCst),
            "queuedMessages": queued,
            "parkedMessages": parked,
            "autoCompaction": auto_compaction,
            "activeTools": active_tools.clone(),
            "toolSelection": {
                "preset": preset,
                "tools": active_tools,
            },
            "contextUsage": context_usage,
        })
    }

    fn emit(&self, event: Value) {
        let _ = self.events.send(event);
    }

    async fn emit_queue(&self) {
        let queued = self.queued_messages_json().await;
        let parked = self.parked_messages();
        self.emit(json!({
            "type": "queue_update",
            "queuedMessages": queued,
            "parkedMessages": parked,
        }));
    }

    async fn start_prompt(self: &Arc<Self>, command: &Value) -> Result<Value, RuntimeError> {
        let message = prompt_message(command);
        let (tx, mut rx) = oneshot::channel::<()>();
        *self.prompt_persisted.lock() = Some(tx);
        let (done_tx, mut done_rx) = oneshot::channel::<Option<String>>();
        let this = Arc::clone(self);
        this.running.store(true, Ordering::SeqCst);
        tokio::spawn(async move {
            let result = this.lane.prompt_message(message).await;
            // For idle prompts, prompt_message runs to completion; for steer /
            // follow-up the send returns after queueing.
            this.running.store(false, Ordering::SeqCst);
            this.compacting.store(false, Ordering::SeqCst);
            this.registry.subagent_wake.on_parent_idle(&this.id);
            let (error, aborted) = prompt_run_error(&result);
            // `agent_end` was already forwarded by the harness when the agent
            // loop ended. This task owns the command settlement events only.
            for event in prompt_settlement_events(error.as_deref(), aborted) {
                this.emit(event);
            }
            // Checkpoint hook is invoked by the route/service layer after this
            // task settles through `on_run_settled` below.
            match crate::checkpoints::on_run_settled_with_session(&this.path, &this.session).await {
                Ok(Some(record)) => {
                    this.emit(json!({
                        "type": "turn_checkpoint",
                        "sessionId": this.id,
                        "afterEntryId": record.after_entry_id,
                        "oid": record.oid,
                        "parent": record.parent,
                        "turn": record.turn,
                        "message": record.message,
                        "createdAt": record.created_at,
                        "files": record.files,
                    }));
                }
                Ok(None) => {}
                Err(error) => tracing::warn!(%error, "checkpoint after run failed"),
            }
            let _ = done_tx.send(error);
        });
        tokio::select! {
            biased;
            persisted = &mut rx => {
                if persisted.is_ok() {
                    Ok(json!({"delivered": "run", "queued": false}))
                } else {
                    self.prompt_persisted.lock().take();
                    Err(RuntimeError::internal("prompt task ended before saving"))
                }
            }
            done = &mut done_rx => {
                return match done {
                    Ok(Some(error)) => Err(RuntimeError::internal(error)),
                    Ok(None) => Ok(json!({"delivered": "run", "queued": false})),
                    Err(_) => Err(RuntimeError::internal("prompt task ended before saving")),
                };
            }
            _ = tokio::time::sleep(Duration::from_secs(30)) => {
                self.prompt_persisted.lock().take();
                return Err(RuntimeError::internal("prompt was not persisted in time"));
            }
        }
    }

    async fn flush_parked(self: &Arc<Self>) {
        loop {
            if self.compacting.load(Ordering::SeqCst) {
                return;
            }
            let next = {
                let mut parked = self.parking.lock();
                if parked.is_empty() {
                    return;
                }
                parked.remove(0)
            };
            self.emit_queue().await;
            let _ = self.start_prompt(&next).await;
        }
    }
}

async fn send_quickpi_command(inner: &Arc<QuickPiInner>, command: &Value) -> Result<Value, RuntimeError> {
    let kind = command.get("type").and_then(Value::as_str).unwrap_or("");
    match kind {
        "prompt" => {
            if inner.running.load(Ordering::SeqCst) {
                let message = prompt_message(command);
                let behavior = command
                    .get("streamingBehavior")
                    .and_then(Value::as_str)
                    .unwrap_or("followUp");
                let result = if behavior == "steer" {
                    inner.lane.steer(message).await
                } else {
                    inner.lane.follow_up(message).await
                };
                result.map_err(|error| RuntimeError::internal(error.to_string()))?;
                inner.emit_queue().await;
                return Ok(json!({"delivered": "queued", "queued": true}));
            }
            if inner.compacting.load(Ordering::SeqCst) {
                inner.parking.lock().push(command.clone());
                inner.emit_queue().await;
                return Ok(json!({"delivered": "queued", "queued": true}));
            }
            inner.refresh_prompt().await;
            inner.start_prompt(command).await
        }
        "steer" | "followUp" => {
            let message = prompt_message(command);
            if kind == "steer" {
                inner.lane.steer(message).await.map_err(|error| RuntimeError::internal(error.to_string()))?;
            } else {
                inner.lane.follow_up(message).await.map_err(|error| RuntimeError::internal(error.to_string()))?;
            }
            inner.emit_queue().await;
            Ok(json!({"queued": true}))
        }
        "abort" => {
            let parked = {
                let mut parking = inner.parking.lock();
                let taken = std::mem::take(&mut *parking);
                taken
            };
            let parked_texts = parked.iter().map(prompt_text).collect::<Vec<_>>();
            let result = inner
                .lane
                .abort()
                .await
                .map_err(|error| RuntimeError::internal(error.to_string()))?;
            // Aborting also drops queued steer/follow-up work so it cannot
            // resurface on the next prompt or after a reconnect.
            let queued = inner
                .lane
                .clear_queue()
                .await
                .map_err(|error| RuntimeError::internal(error.to_string()))?;
            let mut steering = result.steer.iter().map(queued_text).collect::<Vec<_>>();
            if !queued.steering.is_empty() {
                steering = queued.steering;
            }
            let mut follow_up = result.follow_up.iter().map(queued_text).collect::<Vec<_>>();
            if !queued.follow_up.is_empty() {
                follow_up = queued.follow_up;
            }
            inner.emit_queue().await;
            let queued_messages = json!({
                "steering": steering,
                "followUp": follow_up,
            });
            let mut value = json!({
                "aborted": true,
                "steering": steering,
                "followUp": follow_up,
                "parked": parked_texts,
                "queuedMessages": queued_messages,
                "parkedMessages": parked_texts,
            });
            if !parked_texts.is_empty() {
                value["parkedCleared"] = json!(parked_texts.len());
            }
            Ok(value)
        }
        "clearQueue" => {
            let queued = inner
                .lane
                .clear_queue()
                .await
                .map_err(|error| RuntimeError::internal(error.to_string()))?;
            let parked = std::mem::take(&mut *inner.parking.lock());
            let parked_texts = parked.iter().map(prompt_text).collect::<Vec<_>>();
            inner.emit_queue().await;
            let cleared = queued.steering.len() + queued.follow_up.len() + parked_texts.len();
            Ok(json!({
                "cleared": cleared,
                "steering": queued.steering,
                "followUp": queued.follow_up,
                "parked": parked_texts,
                "queuedMessages": {
                    "steering": queued.steering,
                    "followUp": queued.follow_up,
                },
                "parkedMessages": parked_texts,
            }))
        }
        "compact" => {
            if inner.compacting.load(Ordering::SeqCst) {
                return Err(RuntimeError::busy("compaction is already running"));
            }
            let instructions = command.get("customInstructions").and_then(Value::as_str);
            inner.compacting.store(true, Ordering::SeqCst);
            inner.emit(json!({"type": "compaction_start", "reason": "manual"}));
            let result = inner.lane.compact(instructions).await;
            inner.compacting.store(false, Ordering::SeqCst);
            let response = match result {
                Ok(compaction) => match compaction.outcome {
                    CompactionOutcome::Completed { entry, .. } => {
                        let tokens_before = match &entry {
                            Entry::Compaction(compaction) => compaction.tokens_before,
                            _ => 0,
                        };
                        let estimated_after = inner
                            .estimate_tokens_after_compaction()
                            .await
                            .unwrap_or(tokens_before);
                        inner.emit(json!({
                            "type": "compaction_end",
                            "reason": "manual",
                            "result": {
                                "tokensBefore": tokens_before,
                                "estimatedTokensAfter": estimated_after,
                            },
                        }));
                        Ok(json!({
                            "ok": true,
                            "tokensBefore": tokens_before,
                            "estimatedTokensAfter": estimated_after,
                        }))
                    }
                    CompactionOutcome::Declined { .. } => {
                        inner.emit(json!({"type": "compaction_end", "reason": "manual"}));
                        Ok(json!({"ok": true}))
                    }
                    CompactionOutcome::Aborted { .. } => {
                        inner.emit(json!({"type": "compaction_end", "reason": "manual", "aborted": true}));
                        Ok(json!({"ok": true, "aborted": true}))
                    }
                    CompactionOutcome::Failed { error, .. } => {
                        inner.emit(json!({
                            "type": "compaction_end",
                            "reason": "manual",
                            "errorMessage": error.message,
                        }));
                        Err(RuntimeError::internal(error.message))
                    }
                },
                Err(error) => {
                    let message = error.to_string();
                    inner.emit(json!({
                        "type": "compaction_end",
                        "reason": "manual",
                        "errorMessage": message,
                    }));
                    Err(RuntimeError::internal(message))
                }
            };
            let this = Arc::clone(inner);
            tokio::spawn(async move {
                this.flush_parked().await;
            });
            response
        }
        "abortCompaction" => {
            let aborted = inner
                .harness
                .abort_compaction()
                .await
                .map_err(|error| RuntimeError::internal(error.to_string()))?;
            Ok(json!({"ok": true, "aborted": aborted}))
        }
        "setModel" => {
            if inner.running.load(Ordering::SeqCst) || inner.compacting.load(Ordering::SeqCst) {
                return Err(RuntimeError::busy("cannot change model while running"));
            }
            let row_id = command
                .get("llm_model_id")
                .or_else(|| command.get("modelRowId"))
                .or_else(|| command.get("modelId"))
                .and_then(Value::as_str)
                .filter(|value| !value.trim().is_empty())
                .ok_or_else(|| RuntimeError::bad_request("invalid_argument", "llm_model_id is required"))?;
            if !crate::llm::model_is_enabled(&inner.registry.db_pool, row_id)
                .await
                .map_err(|error| RuntimeError::internal(error.to_string()))?
            {
                return Err(RuntimeError::unavailable("model is not enabled"));
            }
            let selection = crate::llm::resolve_model_choice(&inner.registry.db_pool, Some(row_id))
                .await
                .map_err(|error| RuntimeError::unavailable(error.to_string()))?;
            let (model, providers) = selection
                .model
                .to_quickpi_config()
                .build()
                .map_err(|error| RuntimeError::unavailable(error.to_string()))?;
            inner
                .harness
                .set_models(providers)
                .await
                .map_err(|error| RuntimeError::internal(error.to_string()))?;
            inner
                .lane
                .set_model(model)
                .await
                .map_err(|error| RuntimeError::internal(error.to_string()))?;
            *inner.model.write() = Some(selection.model.clone());
            *inner.model_fallback.write() = selection.fallback;
            inner
                .session
                .append_entry(
                    ProvisionedEntry {
                        id: uuid::Uuid::now_v7().to_string(),
                        kind: ProvisionedKind::ModelChange {
                            provider: selection.model.provider_id.clone(),
                            model_id: selection.model.model_id.clone(),
                        },
                    },
                    "main",
                )
                .await
                .map_err(|error| RuntimeError::internal(error.to_string()))?;
            inner.refresh_prompt().await;
            Ok(json!({
                "model": {
                    "provider": selection.model.provider_id,
                    "providerId": selection.model.provider_id,
                    "id": selection.model.model_id,
                    "modelId": selection.model.model_id,
                    "name": selection.model.name,
                    "fallback": selection.fallback,
                    "contextWindow": selection.model.context_window,
                },
                "modelFallback": selection.fallback,
            }))
        }
        "setThinkingLevel" => {
            if inner.running.load(Ordering::SeqCst) || inner.compacting.load(Ordering::SeqCst) {
                return Err(RuntimeError::busy("cannot change thinking level while running"));
            }
            let level = command
                .get("thinking_level")
                .or_else(|| command.get("level"))
                .and_then(Value::as_str)
                .ok_or_else(|| RuntimeError::bad_request("invalid_argument", "thinking_level is required"))?;
            let level = validate_thinking(level)?.to_string();
            inner
                .lane
                .set_thinking_level(parse_thinking(&level))
                .await
                .map_err(|error| RuntimeError::internal(error.to_string()))?;
            *inner.thinking.write() = level.clone();
            inner
                .session
                .append_entry(
                    ProvisionedEntry {
                        id: uuid::Uuid::now_v7().to_string(),
                        kind: ProvisionedKind::ThinkingLevel {
                            thinking_level: level.clone(),
                        },
                    },
                    "main",
                )
                .await
                .map_err(|error| RuntimeError::internal(error.to_string()))?;
            Ok(json!({ "thinking_level": level }))
        }
        "setTools" => {
            if inner.running.load(Ordering::SeqCst) || inner.compacting.load(Ordering::SeqCst) {
                return Err(RuntimeError::busy("cannot change tools while running"));
            }
            let requested_tools: Vec<String> = match command.get("tool_names").or_else(|| command.get("toolNames")) {
                Some(Value::Array(items)) => items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect(),
                _ => Vec::new(),
            };
            let preset = command
                .get("preset")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(|value| value.to_ascii_lowercase());
            let selection = ToolSelection {
                preset: preset.clone(),
                tools: requested_tools,
            };
            let tools = inner.resolve_tool_selection(Some(&selection));
            inner
                .lane
                .set_active_tools(tools.clone())
                .await
                .map_err(|error| RuntimeError::internal(error.to_string()))?;
            *inner.active_tools.write() = tools.clone();
            *inner.tool_preset.write() = preset.clone();
            inner
                .lane
                .append_custom_entry("actforce:tool-selection", Some(selection.to_data()))
                .await
                .map_err(|error| RuntimeError::internal(error.to_string()))?;
            inner.refresh_prompt().await;
            Ok(json!({ "tools": tools, "active": tools, "preset": preset }))
        }
        "setAutoCompaction" => {
            let enabled = command.get("enabled").and_then(Value::as_bool).unwrap_or(true);
            let mut settings = inner.harness.compaction_settings();
            settings.enabled = enabled;
            inner
                .harness
                .set_compaction_settings(settings)
                .await
                .map_err(|error| RuntimeError::internal(error.to_string()))?;
            inner
                .lane
                .append_custom_entry(
                    COMPACTION_SETTINGS_CUSTOM_TYPE,
                    Some(compaction_settings_data(enabled)),
                )
                .await
                .map_err(|error| RuntimeError::internal(error.to_string()))?;
            Ok(json!({"enabled": enabled}))
        }
        "setSessionName" => {
            let name = command.get("name").and_then(Value::as_str).unwrap_or("").trim();
            if name.is_empty() {
                return Err(RuntimeError::bad_request("invalid_argument", "name is required"));
            }
            inner
                .lane
                .set_name(Some(name))
                .await
                .map_err(|error| RuntimeError::internal(error.to_string()))?;
            inner.emit(json!({"type": "session_info_changed", "name": name}));
            Ok(json!({"name": name}))
        }
        "navigateTree" | "setLeaf" => {
            if inner.running.load(Ordering::SeqCst) || inner.compacting.load(Ordering::SeqCst) {
                return Err(RuntimeError::busy("cannot switch branch while running"));
            }
            let target = command
                .get("leafId")
                .or_else(|| command.get("entryId"))
                .or_else(|| command.get("targetId"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .ok_or_else(|| RuntimeError::bad_request("invalid_argument", "leafId is required"))?
                .to_string();
            let session = crate::sessions::read_session(&inner.path)
                .map_err(|error| RuntimeError::internal(error.to_string()))?;
            if !session
                .entries
                .iter()
                .any(|entry| crate::sessions::entry_id(entry).as_deref() == Some(target.as_str()))
            {
                return Err(RuntimeError::new(
                    404,
                    "entry_not_found",
                    format!("Branch entry not found: {target}"),
                ));
            }
            let result = inner
                .lane
                .navigate_tree(Some(target.as_str()), false, None, None)
                .await
                .map_err(|error| RuntimeError::internal(error.to_string()))?;
            match result.outcome {
                NavigationOutcome::Completed { new_leaf_id, .. } => {
                    inner.reload_branch_settings().await;
                    let leaf_id = new_leaf_id.or_else(|| Some(target));
                    Ok(json!({
                        "ok": true,
                        "leafId": leaf_id,
                        "thinkingLevel": inner.thinking.read().clone(),
                        "model": inner.model.read().as_ref().map(|m| json!({"provider": m.provider_id, "modelId": m.model_id, "name": m.name})),
                        "activeTools": inner.active_tools.read().clone(),
                    }))
                }
                NavigationOutcome::Failed { error, .. } => Err(RuntimeError::bad_request(
                    "navigation_failed",
                    error.message,
                )),
                NavigationOutcome::Declined { leaf_id } => Err(RuntimeError::bad_request(
                    "navigation_failed",
                    format!(
                        "branch navigation was declined{}",
                        leaf_id.map(|id| format!(" (leaf {id})")).unwrap_or_default()
                    ),
                )),
                NavigationOutcome::Aborted { .. } => Err(RuntimeError::busy("branch navigation aborted")),
            }
        }
        "forkBranch" | "clone" => {
            if inner.running.load(Ordering::SeqCst) || inner.compacting.load(Ordering::SeqCst) {
                return Err(RuntimeError::busy("cannot fork while running"));
            }
            let mode = command
                .get("mode")
                .and_then(Value::as_str)
                .map(str::to_owned)
                .unwrap_or_else(|| {
                    if kind == "clone" {
                        "tree".to_string()
                    } else {
                        "branch".to_string()
                    }
                });
            let mode = crate::sessions::ForkMode::parse(&mode).ok_or_else(|| {
                RuntimeError::bad_request("invalid_argument", "mode must be tree or branch")
            })?;
            let params = crate::sessions::ForkParams {
                mode,
                entry_id: command
                    .get("entryId")
                    .or_else(|| command.get("leafId"))
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                title: command.get("title").and_then(Value::as_str).map(str::to_owned),
                cwd: command.get("cwd").and_then(Value::as_str).map(str::to_owned),
            };
            let outcome = crate::sessions::fork_session_file(
                &inner.registry.session_config,
                &inner.path,
                &params,
            )
            .map_err(|error| RuntimeError::new(error.status, error.code, error.message))?;
            Ok(json!({
                "sessionId": outcome.session_id,
                "filePath": outcome.file_path.to_string_lossy(),
                "cwd": outcome.cwd,
                "title": outcome.title,
                "name": outcome.title,
                "parentSessionId": outcome.parent_session_id,
            }))
        }
        "getState" => Ok(inner.state_json().await),
        "getTools" => {
            let active = inner.active_tools.read().clone();
            let preset = inner.tool_preset.read().clone();
            let mut tools = inner.all_tools.read().clone();
            if let Value::Array(items) = &mut tools {
                for item in items {
                    if let Some(name) = item.get("name").and_then(Value::as_str) {
                        item["active"] = json!(active.contains(&name.to_string()));
                    }
                }
            }
            Ok(json!({
                "all": tools,
                "active": active,
                "preset": preset,
            }))
        }
        "setBackend" => Err(RuntimeError::internal(
            "setBackend must be handled by the session runtime",
        )),
        "getSubagentResult" | "stopSubagent" | "resumeSubagent" => {
            Err(RuntimeError::bad_request("invalid_argument", "subagent command is not available yet"))
        }
        other => Err(RuntimeError::bad_request(
            "invalid_command",
            format!("unknown command: {other}"),
        )),
    }
}

fn queued_text(message: &AgentMessage) -> String {
    match message {
        AgentMessage::User(user) => match &user.content {
            UserContent::Text(text) => text.clone(),
            UserContent::Blocks(blocks) => blocks
                .iter()
                .filter_map(|block| match block {
                    Content::Text(text) => Some(text.text.clone()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("\n"),
        },
        _ => String::new(),
    }
}

/// Record the session's last assistant entry as a checkpoint turn after a run.
pub(crate) fn last_assistant_entry_id(path: &Path) -> Option<String> {
    crate::sessions::read_session(path)
        .ok()
        .and_then(|file| crate::sessions::last_assistant_entry_id(&file))
}

#[cfg(test)]
mod tests {
    use super::*;
    use quickpi_ai::providers::faux::{FauxProvider, FauxScript};
    use quickpi_ai::types::Api;
    use quickpi_harness::session::types::OperationError;
    use sqlx::sqlite::SqlitePoolOptions;

    async fn test_pool() -> crate::database::DbPool {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        sqlx::migrate!("./migrations").run(&pool).await.unwrap();
        pool
    }

    #[test]
    fn prompt_message_includes_readable_cwd_relative_attachment_path() {
        let temp = tempfile::tempdir().unwrap();
        let relative = ".actforce/uploads/sess-1/report_abcd1234.txt";
        let saved = temp.path().join(relative);
        std::fs::create_dir_all(saved.parent().unwrap()).unwrap();
        std::fs::write(&saved, b"readable attachment").unwrap();

        let command = json!({
            "type": "prompt",
            "message": "please read the attachment",
            "attachments": [{
                "name": "报告.txt",
                "path": relative,
                "type": "text/plain",
                "size": 19,
            }],
        });
        let AgentMessage::User(user) = prompt_message(&command) else {
            panic!("expected a user message");
        };
        let UserContent::Text(text) = user.content else {
            panic!("expected text-only content for a document attachment");
        };
        assert!(text.contains(&format!("- 报告.txt: {}", relative)), "{text}");
        let listed_path = text
            .lines()
            .find_map(|line| line.strip_prefix("- 报告.txt: "))
            .expect("attachment path line");
        let resolved = temp.path().join(listed_path.trim());
        assert!(resolved.is_file(), "resolved attachment path should exist: {}", resolved.display());
        assert_eq!(std::fs::read(resolved).unwrap(), b"readable attachment");
    }

    #[test]
    fn prompt_settlement_is_ordered_and_aborted_follows_pi_star() {
        let events = prompt_settlement_events(Some("Request was aborted"), true);
        let types: Vec<&str> = events
            .iter()
            .filter_map(|event| event.get("type").and_then(Value::as_str))
            .collect();
        assert_eq!(types, vec!["prompt_error", "agent_settled", "prompt_done"]);
        assert_eq!(events[0]["errorMessage"], "Request was aborted");
        assert_eq!(events[1]["aborted"], true);
        assert_eq!(events[2]["aborted"], true);
        assert!(events.iter().all(|event| event["type"] != "agent_end"));

        let events = prompt_settlement_events(None, false);
        let types: Vec<&str> = events
            .iter()
            .filter_map(|event| event.get("type").and_then(Value::as_str))
            .collect();
        assert_eq!(types, vec!["agent_settled", "prompt_done"]);
        assert_eq!(events[0]["aborted"], false);
    }

    #[test]
    fn prompt_run_error_classifies_outcomes_and_errors() {
        let assistant = quickpi_ai::types::AssistantMessage::empty(
            Api::Faux,
            "faux",
            "faux-1",
            1,
        );
        let completed = Ok(RunResult {
            run_id: "r1".into(),
            outcome: HarnessRunOutcome::Completed {
                leaf_id: "l1".into(),
                final_entry_id: "e1".into(),
                final_message: assistant.clone(),
            },
        });
        assert_eq!(prompt_run_error(&completed), (None, false));

        let aborted = Ok(RunResult {
            run_id: "r2".into(),
            outcome: HarnessRunOutcome::Aborted {
                leaf_id: "l2".into(),
                final_entry_id: "e2".into(),
                final_message: assistant,
            },
        });
        assert_eq!(prompt_run_error(&aborted), (None, true));

        let failed = Ok(RunResult {
            run_id: "r3".into(),
            outcome: HarnessRunOutcome::Failed {
                leaf_id: "l3".into(),
                error: OperationError {
                    code: "error".into(),
                    message: "provider aborted".into(),
                },
                final_entry_id: None,
                final_message: None,
            },
        });
        assert_eq!(
            prompt_run_error(&failed),
            (Some("provider aborted".to_string()), true)
        );

        let rejected: Result<RunResult, quickpi_harness::result::HarnessError> =
            Err(quickpi_harness::result::HarnessError::Agent {
                message: "boom".into(),
            });
        assert_eq!(
            prompt_run_error(&rejected),
            (Some("boom".to_string()), false)
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn quickpi_prompt_persists_v3_messages_and_streams_wire_events() {
        let temp = tempfile::tempdir().unwrap();
        let pool = test_pool().await;
        let config = crate::sessions::SessionConfig::new(
            temp.path().join("sessions"),
            temp.path().join("cache"),
        );
        std::fs::create_dir_all(&config.sessions_dir).unwrap();
        let registry = AgentRegistry::new(config.clone(), pool, Vec::new());
        let model = quickpi_ai::Model::new("faux-1", "Faux", Api::Faux, "faux", "http://localhost:0");
        let provider = FauxProvider::with_models(
            FauxScript::new().with_text("hello from quickpi"),
            vec![model.clone()],
        );
        registry.set_model_override(model, vec![provider]);
        let project = temp.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        let runtime = registry
            .create_session(
                project.to_str().unwrap(),
                None,
                Some("quickpi"),
                None,
                None,
                Some("Test"),
                None,
            )
            .await
            .unwrap();
        let mut rx = runtime.subscribe_ensured().await.unwrap();
        let result = runtime
            .send_command(json!({"type": "prompt", "message": "hi"}))
            .await
            .unwrap();
        assert!(result.is_object());
        let mut saw_text = false;
        let mut lifecycle: Vec<String> = Vec::new();
        let mut last_assistant_end_index = None;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            match tokio::time::timeout_at(deadline, rx.recv()).await {
                Ok(Ok(event)) => {
                    let kind = event
                        .get("type")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    if kind == "message_end"
                        && event.pointer("/message/role").and_then(Value::as_str)
                            == Some("assistant")
                    {
                        last_assistant_end_index = Some(lifecycle.len());
                    }
                    if kind == "message_update"
                        && event.pointer("/assistantMessageEvent/type").and_then(Value::as_str)
                            == Some("text_delta")
                    {
                        saw_text = true;
                    }
                    lifecycle.push(kind.clone());
                    if kind == "prompt_done" {
                        break;
                    }
                }
                _ => panic!("run did not settle with prompt_done"),
            }
        }
        assert!(saw_text, "expected streamed text delta");
        assert_eq!(
            lifecycle.iter().filter(|kind| kind.as_str() == "agent_end").count(),
            1,
            "agent_end must come from the harness only: {lifecycle:?}"
        );
        assert_eq!(
            lifecycle.iter().filter(|kind| kind.as_str() == "agent_settled").count(),
            1,
            "one agent_settled per prompt: {lifecycle:?}"
        );
        assert_eq!(
            lifecycle.iter().filter(|kind| kind.as_str() == "prompt_done").count(),
            1,
            "one prompt_done per prompt: {lifecycle:?}"
        );
        assert!(!lifecycle.iter().any(|kind| kind == "prompt_error"));
        let agent_end_index = lifecycle.iter().position(|kind| kind == "agent_end").unwrap();
        let settled_index = lifecycle
            .iter()
            .position(|kind| kind == "agent_settled")
            .unwrap();
        let done_index = lifecycle.iter().position(|kind| kind == "prompt_done").unwrap();
        let assistant_index = last_assistant_end_index.expect("assistant message_end");
        assert!(assistant_index < agent_end_index, "{lifecycle:?}");
        assert!(agent_end_index < settled_index, "{lifecycle:?}");
        assert!(settled_index < done_index, "{lifecycle:?}");
        let session = crate::sessions::codec::read_session(runtime.path()).unwrap();
        let roles: Vec<String> = session
            .entries
            .iter()
            .filter_map(|e| e.pointer("/message/role").and_then(Value::as_str).map(str::to_owned))
            .collect();
        assert!(roles.contains(&"user".to_string()));
        assert!(roles.contains(&"assistant".to_string()));

        // Reopen through a fresh registry: history comes from the v3 file.
        let registry2 = AgentRegistry::new(config.clone(), test_pool().await, Vec::new());
        let quit_model = quickpi_ai::Model::new("faux-1", "Faux", Api::Faux, "faux", "http://localhost:0");
        let quit_provider = FauxProvider::with_models(
            FauxScript::new().with_text("second answer"),
            vec![quit_model.clone()],
        );
        registry2.set_model_override(quit_model, vec![quit_provider]);
        let reopened = registry2.open_by_id(&runtime.id).unwrap();
        let mut rx2 = reopened.subscribe_ensured().await.unwrap();
        reopened
            .send_command(json!({"type": "prompt", "message": "again"}))
            .await
            .unwrap();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            match tokio::time::timeout_at(deadline, rx2.recv()).await {
                Ok(Ok(event)) => {
                    if event.get("type").and_then(Value::as_str) == Some("prompt_done") {
                        break;
                    }
                }
                _ => break,
            }
        }
        let session = crate::sessions::codec::read_session(reopened.path()).unwrap();
        let users = session
            .entries
            .iter()
            .filter(|entry| entry.pointer("/message/role").and_then(Value::as_str) == Some("user"))
            .count();
        assert_eq!(users, 2);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn quickpi_failed_run_emits_prompt_error_then_settles_once() {
        let temp = tempfile::tempdir().unwrap();
        let pool = test_pool().await;
        let config = crate::sessions::SessionConfig::new(
            temp.path().join("sessions"),
            temp.path().join("cache"),
        );
        std::fs::create_dir_all(&config.sessions_dir).unwrap();
        let registry = AgentRegistry::new(config, pool, Vec::new());
        let model = quickpi_ai::Model::new("faux-1", "Faux", Api::Faux, "faux", "http://localhost:0");
        let provider = FauxProvider::with_models(FauxScript::new(), vec![model.clone()]);
        registry.set_model_override(model, vec![provider]);
        let project = temp.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        let runtime = registry
            .create_session(
                project.to_str().unwrap(),
                None,
                Some("quickpi"),
                None,
                None,
                Some("Failure Lifecycle"),
                None,
            )
            .await
            .unwrap();
        let mut rx = runtime.subscribe_ensured().await.unwrap();
        runtime
            .send_command(json!({"type": "prompt", "message": "fail please"}))
            .await
            .unwrap();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        let mut lifecycle: Vec<String> = Vec::new();
        let mut prompt_error: Option<Value> = None;
        loop {
            match tokio::time::timeout_at(deadline, rx.recv()).await {
                Ok(Ok(event)) => {
                    let kind = event
                        .get("type")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    if kind == "prompt_error" {
                        prompt_error = Some(event.clone());
                    }
                    lifecycle.push(kind.clone());
                    if kind == "prompt_done" {
                        break;
                    }
                }
                _ => panic!("failed run did not settle with prompt_done"),
            }
        }
        assert_eq!(
            lifecycle.iter().filter(|kind| kind.as_str() == "agent_end").count(),
            1,
            "{lifecycle:?}"
        );
        assert_eq!(
            lifecycle.iter().filter(|kind| kind.as_str() == "agent_settled").count(),
            1,
            "{lifecycle:?}"
        );
        assert_eq!(
            lifecycle.iter().filter(|kind| kind.as_str() == "prompt_error").count(),
            1,
            "{lifecycle:?}"
        );
        let error_index = lifecycle.iter().position(|kind| kind == "prompt_error").unwrap();
        let settled_index = lifecycle
            .iter()
            .position(|kind| kind == "agent_settled")
            .unwrap();
        let done_index = lifecycle.iter().position(|kind| kind == "prompt_done").unwrap();
        assert!(error_index < settled_index && settled_index < done_index, "{lifecycle:?}");
        let error = prompt_error.expect("prompt_error payload");
        let message = error["errorMessage"].as_str().unwrap_or_default();
        assert!(!message.is_empty(), "{error}");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn quickpi_tool_call_persists_structured_tool_result() {
        let temp = tempfile::tempdir().unwrap();
        let pool = test_pool().await;
        let config = crate::sessions::SessionConfig::new(
            temp.path().join("sessions"),
            temp.path().join("cache"),
        );
        std::fs::create_dir_all(&config.sessions_dir).unwrap();
        let registry = AgentRegistry::new(config.clone(), pool, Vec::new());
        let model = quickpi_ai::Model::new("faux-1", "Faux", Api::Faux, "faux", "http://localhost:0");
        let provider = FauxProvider::with_models(
            FauxScript::new()
                .with_tool_call("ls", json!({"path": "."}))
                .with_text("all done"),
            vec![model.clone()],
        );
        registry.set_model_override(model, vec![provider]);
        let project = temp.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        let runtime = registry
            .create_session(
                project.to_str().unwrap(),
                None,
                Some("quickpi"),
                None,
                None,
                Some("Tool Test"),
                None,
            )
            .await
            .unwrap();
        let mut rx = runtime.subscribe_ensured().await.unwrap();
        runtime
            .send_command(json!({"type": "prompt", "message": "list files"}))
            .await
            .unwrap();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        let mut saw_tool_end = false;
        loop {
            match tokio::time::timeout_at(deadline, rx.recv()).await {
                Ok(Ok(event)) => {
                    if event.get("type").and_then(Value::as_str) == Some("tool_execution_end") {
                        saw_tool_end = true;
                    }
                    if event.get("type").and_then(Value::as_str) == Some("prompt_done") {
                        break;
                    }
                }
                _ => break,
            }
        }
        assert!(saw_tool_end);
        let session = crate::sessions::codec::read_session(runtime.path()).unwrap();
        assert!(session.entries.iter().any(|entry| {
            entry.pointer("/message/role").and_then(Value::as_str) == Some("toolResult")
        }));
    }

    #[test]
    fn wire_emitter_keeps_raw_turn_events_for_internal_subscribers() {
        let (tx, mut rx) = broadcast::channel(8);
        let emitter = WireEmitter {
            events: tx,
            prompt_persisted: Arc::new(Mutex::new(None)),
        };
        let message = AgentMessage::Assistant(Box::new(quickpi_ai::types::AssistantMessage::empty(
            Api::Faux,
            "faux",
            "faux-1",
            1,
        )));
        emitter.try_emit(AgentEvent::TurnStart);
        emitter.try_emit(AgentEvent::TurnEnd {
            message,
            tool_results: Vec::new(),
        });
        let start = rx.try_recv().unwrap();
        assert_eq!(start["type"], "turn_start");
        let end = rx.try_recv().unwrap();
        assert_eq!(end["type"], "turn_end");
        assert!(events::to_client_agent_event(end).is_none());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn quickpi_state_reports_lane_queues_and_parking_separately() {
        let temp = tempfile::tempdir().unwrap();
        let pool = test_pool().await;
        let config = crate::sessions::SessionConfig::new(
            temp.path().join("sessions"),
            temp.path().join("cache"),
        );
        std::fs::create_dir_all(&config.sessions_dir).unwrap();
        let registry = AgentRegistry::new(config, pool, Vec::new());
        let model = quickpi_ai::Model::new("faux-1", "Faux", Api::Faux, "faux", "http://localhost:0");
        let provider = FauxProvider::with_models(
            FauxScript::new().with_text("unused"),
            vec![model.clone()],
        );
        registry.set_model_override(model, vec![provider]);
        let project = temp.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        let runtime = registry
            .create_session(
                project.to_str().unwrap(),
                None,
                Some("quickpi"),
                Some("high"),
                None,
                Some("Queue Test"),
                None,
            )
            .await
            .unwrap();
        runtime.subscribe_ensured().await.unwrap();
        runtime
            .send_command(json!({"type": "steer", "message": "steer one"}))
            .await
            .unwrap();
        runtime
            .send_command(json!({"type": "followUp", "message": "follow up one"}))
            .await
            .unwrap();
        let inner = runtime.quickpi.read().as_ref().cloned().unwrap();
        inner
            .parking
            .lock()
            .push(json!({"message": "parked during compaction"}));
        let mut rx = runtime.subscribe();
        inner.emit_queue().await;
        let event = loop {
            match tokio::time::timeout(Duration::from_secs(2), rx.recv()).await {
                Ok(Ok(event)) if event["type"] == "queue_update" => break event,
                Ok(Ok(_)) => continue,
                _ => panic!("expected queue_update"),
            }
        };
        let state = runtime.state().await;
        assert_eq!(state["queuedMessages"]["steering"], json!(["steer one"]));
        assert_eq!(state["queuedMessages"]["followUp"], json!(["follow up one"]));
        assert_eq!(state["parkedMessages"], json!(["parked during compaction"]));
        assert_eq!(event["queuedMessages"], state["queuedMessages"]);
        assert_eq!(event["parkedMessages"], state["parkedMessages"]);
        assert_eq!(state["thinkingLevel"], "high");
        assert_eq!(state["isCompacting"], false);
        assert!(state.get("running").is_some());
        assert!(state.get("model").is_some());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn quickpi_running_queue_supports_steer_followup_clear_and_abort() {
        let temp = tempfile::tempdir().unwrap();
        let pool = test_pool().await;
        let config = crate::sessions::SessionConfig::new(
            temp.path().join("sessions"),
            temp.path().join("cache"),
        );
        std::fs::create_dir_all(&config.sessions_dir).unwrap();
        let registry = AgentRegistry::new(config, pool, Vec::new());
        let model = quickpi_ai::Model::new("faux-1", "Faux", Api::Faux, "faux", "http://localhost:0");
        let provider = FauxProvider::with_models(
            FauxScript::new()
                .with_tool_call("bash", json!({"command": "sleep 3"}))
                .with_text("finished after queue test"),
            vec![model.clone()],
        );
        registry.set_model_override(model, vec![provider]);
        let project = temp.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        let runtime = registry
            .create_session(
                project.to_str().unwrap(),
                None,
                Some("quickpi"),
                None,
                None,
                Some("Running Queue Test"),
                None,
            )
            .await
            .unwrap();
        let mut rx = runtime.subscribe_ensured().await.unwrap();
        let prompt_runtime = runtime.clone();
        let prompt_task = tokio::spawn(async move {
            prompt_runtime
                .send_command(json!({"type": "prompt", "message": "start slow tool"}))
                .await
        });
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        loop {
            match tokio::time::timeout_at(deadline, rx.recv()).await {
                Ok(Ok(event)) => {
                    if event.get("type").and_then(Value::as_str) == Some("tool_execution_start") {
                        break;
                    }
                }
                _ => panic!("tool did not start in time"),
            }
        }

        let steer_response = runtime
            .send_command(json!({
                "type": "prompt",
                "message": "steer while running",
                "streamingBehavior": "steer",
            }))
            .await
            .unwrap();
        assert_eq!(steer_response["delivered"], "queued");
        assert_eq!(steer_response["queued"], true);
        let follow_response = runtime
            .send_command(json!({
                "type": "prompt",
                "message": "follow while running",
                "streamingBehavior": "followUp",
            }))
            .await
            .unwrap();
        assert_eq!(follow_response["delivered"], "queued");
        assert_eq!(follow_response["queued"], true);
        runtime
            .send_command(json!({"type": "followUp", "message": "direct follow"}))
            .await
            .unwrap();

        let state = runtime.state().await;
        assert_eq!(
            state["queuedMessages"],
            json!({
                "steering": ["steer while running"],
                "followUp": ["follow while running", "direct follow"],
            })
        );
        assert_eq!(state["parkedMessages"], json!([]));
        let expected_queued = state["queuedMessages"].clone();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        loop {
            match tokio::time::timeout_at(deadline, rx.recv()).await {
                Ok(Ok(event))
                    if event.get("type").and_then(Value::as_str) == Some("queue_update")
                        && event.get("queuedMessages") == Some(&expected_queued) =>
                {
                    assert_eq!(event["parkedMessages"], json!([]));
                    break;
                }
                Ok(Ok(_)) => continue,
                _ => panic!("expected queue_update with running steer/followUp"),
            }
        }

        let inner = runtime.quickpi.read().as_ref().cloned().unwrap();
        inner
            .parking
            .lock()
            .push(json!({"message": "parked during compaction"}));
        let cleared = runtime
            .send_command(json!({"type": "clearQueue"}))
            .await
            .unwrap();
        assert_eq!(cleared["cleared"], 4);
        assert_eq!(cleared["steering"], json!(["steer while running"]));
        assert_eq!(
            cleared["followUp"],
            json!(["follow while running", "direct follow"])
        );
        assert_eq!(cleared["parked"], json!(["parked during compaction"]));
        assert_eq!(
            cleared["queuedMessages"],
            json!({
                "steering": ["steer while running"],
                "followUp": ["follow while running", "direct follow"],
            })
        );
        assert_eq!(cleared["parkedMessages"], json!(["parked during compaction"]));
        let state = runtime.state().await;
        assert_eq!(state["queuedMessages"], json!({"steering": [], "followUp": []}));
        assert_eq!(state["parkedMessages"], json!([]));
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        loop {
            match tokio::time::timeout_at(deadline, rx.recv()).await {
                Ok(Ok(event))
                    if event.get("type").and_then(Value::as_str) == Some("queue_update")
                        && event["queuedMessages"] == json!({"steering": [], "followUp": []})
                        && event["parkedMessages"] == json!([]) =>
                {
                    break;
                }
                Ok(Ok(_)) => continue,
                _ => panic!("expected empty queue_update after clearQueue"),
            }
        }

        runtime
            .send_command(json!({"type": "steer", "message": "abort steer"}))
            .await
            .unwrap();
        runtime
            .send_command(json!({"type": "followUp", "message": "abort follow"}))
            .await
            .unwrap();
        inner
            .parking
            .lock()
            .push(json!({"message": "parked before abort"}));
        let aborted = tokio::time::timeout(
            Duration::from_secs(5),
            runtime.send_command(json!({"type": "abort"})),
        )
        .await
        .expect("abort timed out")
        .unwrap();
        assert_eq!(aborted["aborted"], true);
        assert_eq!(aborted["steering"], json!(["abort steer"]));
        assert_eq!(aborted["followUp"], json!(["abort follow"]));
        assert_eq!(aborted["parked"], json!(["parked before abort"]));
        assert_eq!(aborted["parkedMessages"], json!(["parked before abort"]));
        assert_eq!(
            aborted["queuedMessages"],
            json!({"steering": ["abort steer"], "followUp": ["abort follow"]})
        );
        assert_eq!(aborted["parkedCleared"], 1);
        let state = runtime.state().await;
        assert_eq!(state["queuedMessages"], json!({"steering": [], "followUp": []}));
        assert_eq!(state["parkedMessages"], json!([]));
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        loop {
            match tokio::time::timeout_at(deadline, rx.recv()).await {
                Ok(Ok(event))
                    if event.get("type").and_then(Value::as_str) == Some("queue_update")
                        && event["queuedMessages"] == state["queuedMessages"]
                        && event["parkedMessages"] == state["parkedMessages"] =>
                {
                    break;
                }
                Ok(Ok(_)) => continue,
                _ => panic!("expected queue_update after abort"),
            }
        }
        let _ = tokio::time::timeout(Duration::from_secs(5), prompt_task)
            .await
            .expect("prompt task did not settle after abort");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn set_auto_compaction_updates_harness_and_persists_across_reopen() {
        let temp = tempfile::tempdir().unwrap();
        let pool = test_pool().await;
        let config = crate::sessions::SessionConfig::new(
            temp.path().join("sessions"),
            temp.path().join("cache"),
        );
        std::fs::create_dir_all(&config.sessions_dir).unwrap();
        let registry = AgentRegistry::new(config.clone(), pool, Vec::new());
        let model = quickpi_ai::Model::new("faux-1", "Faux", Api::Faux, "faux", "http://localhost:0");
        let provider = FauxProvider::with_models(
            FauxScript::new().with_text("unused"),
            vec![model.clone()],
        );
        registry.set_model_override(model.clone(), vec![provider]);
        let project = temp.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        let runtime = registry
            .create_session(
                project.to_str().unwrap(),
                None,
                Some("quickpi"),
                None,
                None,
                Some("Auto Compaction"),
                None,
            )
            .await
            .unwrap();
        runtime.subscribe_ensured().await.unwrap();
        let response = runtime
            .send_command(json!({"type": "setAutoCompaction", "enabled": false}))
            .await
            .unwrap();
        assert_eq!(response["enabled"], false);
        let state = runtime.state().await;
        assert_eq!(state["autoCompaction"], false);
        let session = crate::sessions::read_session(runtime.path()).unwrap();
        let settings_entries: Vec<&Value> = session
            .entries
            .iter()
            .filter(|entry| {
                entry.get("customType").and_then(Value::as_str)
                    == Some(COMPACTION_SETTINGS_CUSTOM_TYPE)
            })
            .collect();
        assert_eq!(settings_entries.len(), 1);
        assert_eq!(settings_entries[0]["data"]["enabled"], false);
        assert_eq!(settings_entries[0]["data"]["version"], 1);

        let registry2 = AgentRegistry::new(config, test_pool().await, Vec::new());
        let provider2 = FauxProvider::with_models(
            FauxScript::new().with_text("unused"),
            vec![model.clone()],
        );
        registry2.set_model_override(model, vec![provider2]);
        let reopened = registry2.open_by_id(&runtime.id).unwrap();
        let state2 = reopened.state().await;
        assert_eq!(state2["autoCompaction"], false);
        let inner = reopened.quickpi.read().as_ref().cloned().unwrap();
        assert!(!inner.harness.compaction_settings().enabled);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn abort_compaction_does_not_abort_an_active_run() {
        let temp = tempfile::tempdir().unwrap();
        let pool = test_pool().await;
        let config = crate::sessions::SessionConfig::new(
            temp.path().join("sessions"),
            temp.path().join("cache"),
        );
        std::fs::create_dir_all(&config.sessions_dir).unwrap();
        let registry = AgentRegistry::new(config, pool, Vec::new());
        let model = quickpi_ai::Model::new("faux-1", "Faux", Api::Faux, "faux", "http://localhost:0");
        let provider = FauxProvider::with_models(
            FauxScript::new()
                .with_tool_call("bash", json!({"command": "sleep 1"}))
                .with_text("finished after abort compaction"),
            vec![model.clone()],
        );
        registry.set_model_override(model, vec![provider]);
        let project = temp.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        let runtime = registry
            .create_session(
                project.to_str().unwrap(),
                None,
                Some("quickpi"),
                None,
                None,
                Some("Abort Compaction"),
                None,
            )
            .await
            .unwrap();
        let mut rx = runtime.subscribe_ensured().await.unwrap();
        let prompt_runtime = runtime.clone();
        let prompt_task = tokio::spawn(async move {
            prompt_runtime
                .send_command(json!({"type": "prompt", "message": "run a slow tool"}))
                .await
        });
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        loop {
            match tokio::time::timeout_at(deadline, rx.recv()).await {
                Ok(Ok(event)) => {
                    if event.get("type").and_then(Value::as_str) == Some("tool_execution_start") {
                        break;
                    }
                }
                _ => panic!("tool did not start in time"),
            }
        }
        let response = runtime
            .send_command(json!({"type": "abortCompaction"}))
            .await
            .unwrap();
        assert_eq!(response["ok"], true);
        assert_eq!(response["aborted"], false);
        assert!(runtime.is_running(), "main run must keep running");
        let prompt_result = tokio::time::timeout(Duration::from_secs(10), prompt_task)
            .await
            .expect("main run did not finish after abortCompaction")
            .unwrap()
            .unwrap();
        assert!(prompt_result.is_object());
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            match tokio::time::timeout_at(deadline, rx.recv()).await {
                Ok(Ok(event))
                    if event.get("type").and_then(Value::as_str) == Some("prompt_done") =>
                {
                    break;
                }
                Ok(Ok(_)) => continue,
                _ => panic!("main run did not settle after abortCompaction"),
            }
        }
        let session = crate::sessions::read_session(runtime.path()).unwrap();
        assert!(session.entries.iter().any(|entry| {
            crate::sessions::codec::message_text(entry)
                .contains("finished after abort compaction")
        }));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn manual_compaction_returns_consistent_token_estimates() {
        let temp = tempfile::tempdir().unwrap();
        let pool = test_pool().await;
        let config = crate::sessions::SessionConfig::new(
            temp.path().join("sessions"),
            temp.path().join("cache"),
        );
        std::fs::create_dir_all(&config.sessions_dir).unwrap();
        let registry = AgentRegistry::new(config, pool, Vec::new());
        let model = quickpi_ai::Model::new("faux-1", "Faux", Api::Faux, "faux", "http://localhost:0");
        let provider = FauxProvider::with_models(
            FauxScript::new().with_text("compact summary text"),
            vec![model.clone()],
        );
        registry.set_model_override(model, vec![provider]);
        let project = temp.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        let runtime = registry
            .create_session(
                project.to_str().unwrap(),
                None,
                Some("quickpi"),
                None,
                None,
                Some("Compaction Test"),
                None,
            )
            .await
            .unwrap();
        let path = runtime.path().to_path_buf();
        let session = crate::sessions::read_session(&path).unwrap();
        let mut parent = session.leaf_id();
        let mut entries = Vec::new();
        let text = "x".repeat(2000);
        for turn in 0..24u32 {
            let parent_for_user = parent.clone();
            let user = crate::sessions::codec::new_entry(
                "message",
                parent_for_user.as_deref(),
                [(
                    "message".to_string(),
                    json!({"role": "user", "content": text, "timestamp": turn as i64 * 2}),
                )]
                .into_iter()
                .collect(),
            );
            let user_id = crate::sessions::codec::entry_id(&user).unwrap();
            let assistant = crate::sessions::codec::new_entry(
                "message",
                Some(&user_id),
                [(
                    "message".to_string(),
                    json!({
                        "role": "assistant",
                        "content": [{"type": "text", "text": text}],
                        "timestamp": turn as i64 * 2 + 1,
                    }),
                )]
                .into_iter()
                .collect(),
            );
            parent = crate::sessions::codec::entry_id(&assistant);
            entries.push(user);
            entries.push(assistant);
        }
        crate::sessions::append_lines(&path, &entries).unwrap();
        let mut rx = runtime.subscribe_ensured().await.unwrap();
        let response = runtime
            .send_command(json!({"type": "compact"}))
            .await
            .unwrap();
        assert_eq!(response["ok"], true, "{response}");
        let tokens_before = response["tokensBefore"].as_i64().unwrap();
        let tokens_after = response["estimatedTokensAfter"].as_i64().unwrap();
        assert!(tokens_before > 0);
        assert!(tokens_after > 0);
        assert!(tokens_after < tokens_before, "{response}");
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        let compaction_end = loop {
            match tokio::time::timeout_at(deadline, rx.recv()).await {
                Ok(Ok(event))
                    if event.get("type").and_then(Value::as_str) == Some("compaction_end") =>
                {
                    break event;
                }
                Ok(Ok(_)) => continue,
                _ => panic!("expected compaction_end"),
            }
        };
        assert_eq!(
            compaction_end.pointer("/result/tokensBefore").and_then(Value::as_i64),
            Some(tokens_before)
        );
        assert_eq!(
            compaction_end
                .pointer("/result/estimatedTokensAfter")
                .and_then(Value::as_i64),
            Some(tokens_after)
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn auto_compaction_end_includes_result_tokens() {
        let temp = tempfile::tempdir().unwrap();
        let pool = test_pool().await;
        let config = crate::sessions::SessionConfig::new(
            temp.path().join("sessions"),
            temp.path().join("cache"),
        );
        std::fs::create_dir_all(&config.sessions_dir).unwrap();
        let registry = AgentRegistry::new(config, pool, Vec::new());
        let mut model =
            quickpi_ai::Model::new("faux-1", "Faux", Api::Faux, "faux", "http://localhost:0");
        model.context_window = 100;
        let provider = FauxProvider::with_models(
            FauxScript::new()
                .with_text("auto compaction summary")
                .with_text("auto final answer"),
            vec![model.clone()],
        );
        registry.set_model_override(model, vec![provider]);
        let project = temp.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        let runtime = registry
            .create_session(
                project.to_str().unwrap(),
                None,
                Some("quickpi"),
                None,
                None,
                Some("Auto Compaction Event"),
                None,
            )
            .await
            .unwrap();
        let mut rx = runtime.subscribe_ensured().await.unwrap();
        runtime
            .send_command(json!({"type": "prompt", "message": "hello"}))
            .await
            .unwrap();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        let end_event = loop {
            match tokio::time::timeout_at(deadline, rx.recv()).await {
                Ok(Ok(event)) => {
                    if event.get("type").and_then(Value::as_str) == Some("compaction_end") {
                        break event;
                    }
                }
                _ => panic!("auto compaction did not end in time"),
            }
        };
        assert_eq!(end_event["reason"], "auto");
        assert!(end_event["result"]["tokensBefore"].is_i64(), "{end_event}");
        assert!(
            end_event["result"]["estimatedTokensAfter"].is_i64(),
            "{end_event}"
        );
        let session = crate::sessions::read_session(runtime.path()).unwrap();
        assert!(session
            .entries
            .iter()
            .any(|entry| entry.get("type").and_then(Value::as_str) == Some("compaction")));
    }
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn quickpi_branch_switch_isolates_history_and_fork_continues() {
        let temp = tempfile::tempdir().unwrap();
        let pool = test_pool().await;
        let config = crate::sessions::SessionConfig::new(
            temp.path().join("sessions"),
            temp.path().join("cache"),
        );
        std::fs::create_dir_all(&config.sessions_dir).unwrap();
        let registry = AgentRegistry::new(config.clone(), pool, Vec::new());
        let model = quickpi_ai::Model::new("faux-1", "Faux", Api::Faux, "faux", "http://localhost:0");
        let provider = FauxProvider::with_models(
            FauxScript::new()
                .with_text("first answer")
                .with_text("second answer")
                .with_text("fork answer"),
            vec![model.clone()],
        );
        registry.set_model_override(model, vec![provider]);
        let project = temp.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        let runtime = registry
            .create_session(
                project.to_str().unwrap(),
                None,
                Some("quickpi"),
                None,
                None,
                Some("Branch Test"),
                None,
            )
            .await
            .unwrap();
        let mut rx = runtime.subscribe_ensured().await.unwrap();
        runtime
            .send_command(json!({"type": "prompt", "message": "first question"}))
            .await
            .unwrap();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            match tokio::time::timeout_at(deadline, rx.recv()).await {
                Ok(Ok(event)) if event.get("type").and_then(Value::as_str) == Some("prompt_done") => break,
                Ok(Ok(_)) => continue,
                _ => panic!("first run did not finish"),
            }
        }
        let session = crate::sessions::read_session(runtime.path()).unwrap();
        let first_user = session
            .entries
            .iter()
            .find(|entry| {
                entry.pointer("/message/role").and_then(Value::as_str) == Some("user")
                    && crate::sessions::codec::message_text(entry) == "first question"
            })
            .and_then(crate::sessions::entry_id)
            .unwrap();
        let first_assistant = session
            .entries
            .iter()
            .find(|entry| {
                entry.pointer("/message/role").and_then(Value::as_str) == Some("assistant")
                    && entry.get("parentId").and_then(Value::as_str) == Some(first_user.as_str())
            })
            .and_then(crate::sessions::entry_id)
            .unwrap();

        // Switch to the user entry, then send another prompt: it creates a new
        // branch while the original assistant answer remains on disk.
        let switched = runtime.switch_leaf(&first_user).await.unwrap();
        assert_eq!(switched["leafId"], first_user);
        runtime
            .send_command(json!({"type": "prompt", "message": "second question"}))
            .await
            .unwrap();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            match tokio::time::timeout_at(deadline, rx.recv()).await {
                Ok(Ok(event)) if event.get("type").and_then(Value::as_str) == Some("prompt_done") => break,
                Ok(Ok(_)) => continue,
                _ => panic!("second run did not finish"),
            }
        }
        let session = crate::sessions::read_session(runtime.path()).unwrap();
        let second_user = session
            .entries
            .iter()
            .find(|entry| {
                entry.pointer("/message/role").and_then(Value::as_str) == Some("user")
                    && crate::sessions::codec::message_text(entry) == "second question"
            })
            .unwrap();
        assert_eq!(second_user["parentId"].as_str(), Some(first_user.as_str()));
        let branch = crate::sessions::build_context(
            &runtime.id,
            &session.entries,
            session.leaf_id().as_deref(),
            50,
            None,
            false,
            false,
        );
        let texts: Vec<String> = branch
            .messages
            .iter()
            .map(|message| {
                message
                    .get("content")
                    .map(|content| content.to_string())
                    .unwrap_or_default()
            })
            .collect();
        let joined = texts.join("\n");
        assert!(joined.contains("first question"), "{joined}");
        assert!(joined.contains("second question"), "{joined}");
        assert!(joined.contains("second answer"), "{joined}");
        assert!(!joined.contains("first answer"), "{joined}");

        // Switching back restores the original branch context.
        let switched_back = runtime.switch_leaf(&first_assistant).await.unwrap();
        assert_eq!(switched_back["leafId"], first_assistant);
        let session = crate::sessions::read_session(runtime.path()).unwrap();
        assert_eq!(session.leaf_id().as_deref(), Some(first_assistant.as_str()));
        let original_branch = crate::sessions::build_context(
            &runtime.id,
            &session.entries,
            session.leaf_id().as_deref(),
            50,
            None,
            false,
            false,
        );
        let original_joined = original_branch
            .messages
            .iter()
            .map(|message| message.get("content").map(|c| c.to_string()).unwrap_or_default())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(original_joined.contains("first answer"), "{original_joined}");
        assert!(!original_joined.contains("second question"), "{original_joined}");

        // Forking from the active leaf yields a new session that can continue
        // appending without mutating the source session.
        let outcome = crate::sessions::fork_session_file(
            &registry.session_config,
            runtime.path(),
            &crate::sessions::ForkParams {
                mode: crate::sessions::ForkMode::Branch,
                entry_id: None,
                title: None,
                cwd: None,
            },
        )
        .unwrap();
        assert_eq!(outcome.parent_session_id, runtime.id);
        assert_eq!(outcome.title.as_deref(), Some("Branch Test (fork)"));
        let fork_runtime = registry.open_by_id(&outcome.session_id).unwrap();
        let mut fork_rx = fork_runtime.subscribe_ensured().await.unwrap();
        fork_runtime
            .send_command(json!({"type": "prompt", "message": "fork question"}))
            .await
            .unwrap();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            match tokio::time::timeout_at(deadline, fork_rx.recv()).await {
                Ok(Ok(event)) if event.get("type").and_then(Value::as_str) == Some("prompt_done") => break,
                Ok(Ok(_)) => continue,
                _ => panic!("fork run did not finish"),
            }
        }
        let fork_session = crate::sessions::read_session(fork_runtime.path()).unwrap();
        let fork_texts = fork_session
            .entries
            .iter()
            .map(crate::sessions::codec::message_text)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(fork_texts.contains("first question"), "{fork_texts}");
        assert!(fork_texts.contains("first answer"), "{fork_texts}");
        assert!(fork_texts.contains("fork question"), "{fork_texts}");
        assert!(fork_texts.contains("fork answer"), "{fork_texts}");
        assert!(!fork_texts.contains("second question"), "{fork_texts}");
        let source_after = crate::sessions::read_session(runtime.path()).unwrap();
        let source_texts = source_after
            .entries
            .iter()
            .map(crate::sessions::codec::message_text)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(!source_texts.contains("fork question"), "{source_texts}");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn quickpi_leaf_switch_rejected_while_running() {
        let temp = tempfile::tempdir().unwrap();
        let pool = test_pool().await;
        let config = crate::sessions::SessionConfig::new(
            temp.path().join("sessions"),
            temp.path().join("cache"),
        );
        std::fs::create_dir_all(&config.sessions_dir).unwrap();
        let registry = AgentRegistry::new(config, pool, Vec::new());
        let model = quickpi_ai::Model::new("faux-1", "Faux", Api::Faux, "faux", "http://localhost:0");
        let provider = FauxProvider::with_models(
            FauxScript::new()
                .with_tool_call("bash", json!({"command": "sleep 3"}))
                .with_text("finished"),
            vec![model.clone()],
        );
        registry.set_model_override(model, vec![provider]);
        let project = temp.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        let runtime = registry
            .create_session(
                project.to_str().unwrap(),
                None,
                Some("quickpi"),
                None,
                None,
                Some("Busy Branch"),
                None,
            )
            .await
            .unwrap();
        let mut rx = runtime.subscribe_ensured().await.unwrap();
        let prompt_runtime = runtime.clone();
        let prompt_task = tokio::spawn(async move {
            prompt_runtime
                .send_command(json!({"type": "prompt", "message": "run a slow tool"}))
                .await
        });
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        loop {
            match tokio::time::timeout_at(deadline, rx.recv()).await {
                Ok(Ok(event)) => {
                    if event.get("type").and_then(Value::as_str) == Some("tool_execution_start") {
                        break;
                    }
                }
                _ => panic!("tool did not start in time"),
            }
        }
        let session = crate::sessions::read_session(runtime.path()).unwrap();
        let user_id = session
            .entries
            .iter()
            .find(|entry| entry.pointer("/message/role").and_then(Value::as_str) == Some("user"))
            .and_then(crate::sessions::entry_id)
            .unwrap();
        let error = runtime.switch_leaf(&user_id).await.unwrap_err();
        assert_eq!(error.status, 409);
        assert_eq!(error.code, "session_busy");
        let command_error = runtime
            .send_command(json!({"type": "navigateTree", "leafId": user_id}))
            .await
            .unwrap_err();
        assert_eq!(command_error.status, 409);
        assert_eq!(command_error.code, "session_busy");
        runtime
            .send_command(json!({"type": "abort"}))
            .await
            .unwrap();
        let _ = tokio::time::timeout(Duration::from_secs(5), prompt_task)
            .await
            .expect("prompt task did not settle after abort");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn quickpi_system_prompt_injects_enabled_skills_and_refreshes_idle() {
        let temp = tempfile::tempdir().unwrap();
        let pool = test_pool().await;
        let config = crate::sessions::SessionConfig::new(
            temp.path().join("agent").join("sessions"),
            temp.path().join("cache"),
        );
        std::fs::create_dir_all(&config.sessions_dir).unwrap();

        // Disable one builtin; keep the rest enabled. Add one enabled and one
        // disabled user skill.
        sqlx::query(
            "INSERT INTO system_settings (key, value_json) VALUES ('builtin_skills_enabled', ?)",
        )
        .bind(json!({"sk_search_and_answer": false}).to_string())
        .execute(&pool)
        .await
        .unwrap();
        for (id, name, description, enabled, content) in [
            (
                "sk_user_enabled",
                "用户启用技能",
                "Enabled user skill description",
                1,
                "Enabled user skill body",
            ),
            (
                "sk_user_disabled",
                "用户禁用技能",
                "Disabled user skill description",
                0,
                "Disabled user skill body",
            ),
        ] {
            sqlx::query(
                "INSERT INTO skills (id, name, description, is_enabled, content) VALUES (?, ?, ?, ?, ?)",
            )
            .bind(id)
            .bind(name)
            .bind(description)
            .bind(enabled)
            .bind(content)
            .execute(&pool)
            .await
            .unwrap();
        }

        let registry = AgentRegistry::new(config, pool.clone(), Vec::new());
        let model = quickpi_ai::Model::new("faux-1", "Faux", Api::Faux, "faux", "http://localhost:0");
        let provider = FauxProvider::with_models(
            FauxScript::new().with_text("ok"),
            vec![model.clone()],
        );
        registry.set_model_override(model, vec![provider]);
        let project = temp.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        let runtime = registry
            .create_session(
                project.to_str().unwrap(),
                None,
                Some("quickpi"),
                None,
                None,
                Some("Skills"),
                None,
            )
            .await
            .unwrap();

        let value = runtime.system_prompt().await.unwrap();
        let prompt = value["systemPrompt"].as_str().unwrap();
        assert!(prompt.contains("<available_skills>"), "{prompt}");
        assert!(prompt.contains("默认助手"), "builtin enabled skill missing: {prompt}");
        assert!(prompt.contains("用户启用技能"), "user enabled skill missing: {prompt}");
        assert!(prompt.contains("Enabled user skill description"), "{prompt}");
        assert!(!prompt.contains("用户禁用技能"), "disabled user skill leaked: {prompt}");
        assert!(!prompt.contains("搜索与回答"), "disabled builtin leaked: {prompt}");

        // The advertised skill location is materialized with the full body.
        let files = value["contextFiles"].as_array().unwrap();
        assert!(files.is_empty(), "{files:?}");
        let materialized = temp
            .path()
            .join("agent")
            .join("skills")
            .join("actforce")
            .join("sk_user_enabled")
            .join("SKILL.md");
        assert!(materialized.is_file(), "skill file not materialized: {}", materialized.display());
        assert_eq!(
            std::fs::read_to_string(&materialized).unwrap(),
            "Enabled user skill body"
        );

        // Toggle states in the database while the runtime is open and idle:
        // an idle refresh must pick up the latest skill set.
        sqlx::query("UPDATE skills SET is_enabled = 0 WHERE id = 'sk_user_enabled'")
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO skills (id, name, description, is_enabled, content) VALUES ('sk_user_added', '后加技能', 'Added later', 1, 'Later body')",
        )
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "UPDATE system_settings SET value_json = ? WHERE key = 'builtin_skills_enabled'",
        )
        .bind(json!({"sk_search_and_answer": true}).to_string())
        .execute(&pool)
        .await
        .unwrap();

        let refreshed = runtime.system_prompt().await.unwrap();
        let prompt = refreshed["systemPrompt"].as_str().unwrap();
        assert!(!prompt.contains("用户启用技能"), "old enabled skill still present: {prompt}");
        assert!(prompt.contains("后加技能"), "newly enabled skill missing: {prompt}");
        assert!(prompt.contains("搜索与回答"), "re-enabled builtin missing: {prompt}");
    }


    fn backend_entry_count(path: &Path) -> usize {
        crate::sessions::read_session(path)
            .map(|session| {
                session
                    .entries
                    .iter()
                    .filter(|entry| {
                        entry.get("type").and_then(Value::as_str) == Some("custom")
                            && entry.get("customType").and_then(Value::as_str)
                                == Some("actforce:backend")
                    })
                    .count()
            })
            .unwrap_or(0)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn set_backend_rejected_while_running_without_writing() {
        let temp = tempfile::tempdir().unwrap();
        let pool = test_pool().await;
        let config = crate::sessions::SessionConfig::new(
            temp.path().join("sessions"),
            temp.path().join("cache"),
        );
        std::fs::create_dir_all(&config.sessions_dir).unwrap();
        let registry = AgentRegistry::new(config, pool, Vec::new());
        let model = quickpi_ai::Model::new("faux-1", "Faux", Api::Faux, "faux", "http://localhost:0");
        let provider = FauxProvider::with_models(
            FauxScript::new()
                .with_tool_call("bash", json!({"command": "sleep 3"}))
                .with_text("finished"),
            vec![model.clone()],
        );
        registry.set_model_override(model, vec![provider]);
        let project = temp.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        let runtime = registry
            .create_session(
                project.to_str().unwrap(),
                None,
                Some("quickpi"),
                None,
                None,
                Some("Busy Backend"),
                None,
            )
            .await
            .unwrap();
        let mut rx = runtime.subscribe_ensured().await.unwrap();
        let prompt_runtime = runtime.clone();
        let prompt_task = tokio::spawn(async move {
            prompt_runtime
                .send_command(json!({"type": "prompt", "message": "run a slow tool"}))
                .await
        });
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        loop {
            match tokio::time::timeout_at(deadline, rx.recv()).await {
                Ok(Ok(event)) => {
                    if event.get("type").and_then(Value::as_str) == Some("tool_execution_start") {
                        break;
                    }
                }
                _ => panic!("tool did not start in time"),
            }
        }
        let before = backend_entry_count(runtime.path());
        let error = runtime
            .send_command(json!({"type": "setBackend", "backend": "agentcore"}))
            .await
            .unwrap_err();
        assert_eq!(error.status, 409);
        assert_eq!(error.code, "session_busy");
        assert_eq!(runtime.backend(), AgentBackend::QuickPi);
        assert_eq!(
            crate::sessions::session_backend(runtime.path()),
            AgentBackend::QuickPi
        );
        assert_eq!(backend_entry_count(runtime.path()), before);
        runtime
            .send_command(json!({"type": "abort"}))
            .await
            .unwrap();
        let _ = tokio::time::timeout(Duration::from_secs(5), prompt_task)
            .await
            .expect("prompt task did not settle after abort");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn set_backend_switches_idle_runtime_and_preserves_settings() {
        let temp = tempfile::tempdir().unwrap();
        let pool = test_pool().await;
        let config = crate::sessions::SessionConfig::new(
            temp.path().join("sessions"),
            temp.path().join("cache"),
        );
        std::fs::create_dir_all(&config.sessions_dir).unwrap();
        let registry = AgentRegistry::new(config, pool, Vec::new());
        let model = quickpi_ai::Model::new("faux-1", "Faux", Api::Faux, "faux", "http://localhost:0");
        let provider = FauxProvider::with_models(
            FauxScript::new().with_text("unused"),
            vec![model.clone()],
        );
        registry.set_model_override(model, vec![provider]);
        let project = temp.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        let tools = vec!["read".to_string()];
        let runtime = registry
            .create_session(
                project.to_str().unwrap(),
                None,
                Some("quickpi"),
                Some("high"),
                Some(&tools),
                Some("Backend Switch"),
                None,
            )
            .await
            .unwrap();
        crate::sessions::repo_ops::append_model_change(
            runtime.path(),
            "test-provider",
            "test-model",
        )
        .unwrap();
        let initial = runtime.state().await;
        assert_eq!(initial["backend"], "quickpi");
        assert_eq!(initial["thinkingLevel"], "high");

        // Same backend is a no-op and does not append another entry.
        let before = backend_entry_count(runtime.path());
        let same = runtime
            .send_command(json!({"type": "setBackend", "backend": "quickpi"}))
            .await
            .unwrap();
        assert_eq!(same["backend"], "quickpi");
        assert_eq!(same["changed"], false);
        assert_eq!(backend_entry_count(runtime.path()), before);

        let invalid = runtime
            .send_command(json!({"type": "setBackend", "backend": "mystery"}))
            .await
            .unwrap_err();
        assert_eq!(invalid.status, 400);
        assert_eq!(invalid.code, "invalid_argument");
        assert_eq!(backend_entry_count(runtime.path()), before);

        // Idle switch rebuilds the runtime on the target backend.
        let switched = runtime
            .send_command(json!({"type": "setBackend", "backend": "agentcore"}))
            .await
            .unwrap();
        assert_eq!(switched["backend"], "agentcore");
        assert_eq!(switched["changed"], true);
        assert_eq!(runtime.backend(), AgentBackend::AgentCore);
        assert_eq!(
            crate::sessions::session_backend(runtime.path()),
            AgentBackend::AgentCore
        );
        let state = runtime.state().await;
        assert_eq!(state["backend"], "agentcore");
        assert_eq!(state["thinkingLevel"], "high");
        assert_eq!(state["activeTools"], json!(["read"]));
        assert_eq!(state["model"]["provider"], "test-provider");
        assert_eq!(state["model"]["modelId"], "test-model");

        // A fresh registry open also sees the new backend and preserved settings.
        let reopened = registry.open_by_id(&runtime.id).unwrap();
        let reopened_state = reopened.state().await;
        assert_eq!(reopened_state["backend"], "agentcore");
        assert_eq!(reopened_state["thinkingLevel"], "high");
        assert_eq!(reopened_state["activeTools"], json!(["read"]));

        // Switching back to QuickPI works and keeps model/thinking/tools.
        let back = runtime
            .send_command(json!({"type": "setBackend", "backend": "quickpi"}))
            .await
            .unwrap();
        assert_eq!(back["backend"], "quickpi");
        assert_eq!(back["changed"], true);
        let back_state = runtime.state().await;
        assert_eq!(back_state["backend"], "quickpi");
        assert_eq!(back_state["thinkingLevel"], "high");
        assert_eq!(back_state["activeTools"], json!(["read"]));
        let session = crate::sessions::read_session(runtime.path()).unwrap();
        let settings = resolve_session_settings(&session.entries, session.leaf_id().as_deref());
        assert_eq!(settings.backend, "quickpi");
        assert_eq!(settings.thinking_level, "high");
        assert_eq!(settings.model.as_ref().unwrap().provider, "test-provider");
        assert_eq!(settings.model.as_ref().unwrap().model_id, "test-model");
        assert_eq!(settings.tool_selection.unwrap().tools, vec!["read"]);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn agentcore_unsupported_commands_are_explicit_errors() {
        let temp = tempfile::tempdir().unwrap();
        let pool = test_pool().await;
        let config = crate::sessions::SessionConfig::new(
            temp.path().join("sessions"),
            temp.path().join("cache"),
        );
        std::fs::create_dir_all(&config.sessions_dir).unwrap();
        let registry = AgentRegistry::new(config, pool, Vec::new());
        let project = temp.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        let runtime = registry
            .create_session(
                project.to_str().unwrap(),
                None,
                Some("agentcore"),
                Some("low"),
                None,
                Some("AgentCore Test"),
                None,
            )
            .await
            .unwrap();
        let state = runtime.state().await;
        assert_eq!(state["backend"], "agentcore");

        for command in [
            json!({"type": "compact"}),
            json!({"type": "abortCompaction"}),
            json!({"type": "setAutoCompaction", "enabled": false}),
            json!({"type": "clearQueue"}),
            json!({"type": "steer", "message": "now"}),
            json!({"type": "followUp", "message": "later"}),
            json!({"type": "getTools"}),
        ] {
            let error = runtime.send_command(command.clone()).await.unwrap_err();
            assert_eq!(error.status, 400, "{command}");
            assert_eq!(error.code, "unsupported_command", "{command}");
            assert!(error.message.contains("agentcore"), "{command}: {}", error.message);
        }

        // Supported subset remains functional.
        runtime
            .send_command(json!({"type": "setThinkingLevel", "thinking_level": "medium"}))
            .await
            .unwrap();
        runtime
            .send_command(json!({"type": "setTools", "preset": "readonly", "tool_names": []}))
            .await
            .unwrap();
        runtime
            .send_command(json!({"type": "setSessionName", "name": "Renamed"}))
            .await
            .unwrap();
        let state_after = runtime
            .send_command(json!({"type": "getState"}))
            .await
            .unwrap();
        assert_eq!(state_after["backend"], "agentcore");
        assert_eq!(state_after["thinkingLevel"], "medium");
        assert_eq!(state_after["sessionName"], "Renamed");
        assert_eq!(state_after["toolSelection"]["preset"], "readonly");
    }
}
