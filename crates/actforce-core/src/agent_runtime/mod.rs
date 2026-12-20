//! Agent runtime: v3 session files + QuickPI harness (and agent-core adapter).
//!
//! One [`SessionRuntime`] per session id, lazily opened from its v3 JSONL file,
//! with an idle reaper and a broadcast channel of structured wire events.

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
use quickpi_harness::agent_harness::{AgentHarness, AgentLane, CompactionOutcome};
use quickpi_harness::session::types::{
    Entry, ProvisionedEntry, ProvisionedKind, SessionMetadata, SessionRepo,
};
use quickpi_harness::session::Session;
use quickpi_harness::types::{
    AgentHarnessOptions, AgentHarnessResources, AgentHarnessStreamOptions, CompactionSettings,
    DrivingMode, HarnessToolExecution, RetryPolicy,
};
use quickpi_harness::watcher::HarnessWatcher;
use quickpi_harness::events::HarnessEvent;

use crate::config::{AgentBackend, CONFIG};
use crate::sessions::custom::{
    append_backend_entry, append_tool_selection_entry, backend_from_entries, ToolSelection,
};
use crate::sessions::repo_ops::{
    append_model_change, append_session_info, append_thinking_level_change,
    create_session_file_with_parent, resolve_session_settings, session_title,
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
    model_override: RwLock<Option<ModelOverride>>,
}

impl AgentRegistry {
    pub fn new(
        session_config: SessionConfig,
        db_pool: crate::database::DbPool,
        extra_roots: Vec<PathBuf>,
    ) -> Arc<Self> {
        Arc::new(Self {
            session_config,
            db_pool,
            extra_roots,
            runtimes: Mutex::new(HashMap::new()),
            model_override: RwLock::new(None),
        })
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
        if let Some(runtime) = self.runtimes.lock().get(&header.id).cloned() {
            runtime.touch();
            return Ok(runtime);
        }
        let runtime = Arc::new(SessionRuntime::new(Arc::clone(self), path.to_path_buf()));
        self.runtimes.lock().insert(header.id.clone(), runtime.clone());
        runtime.touch();
        Ok(runtime)
    }

    pub fn open_by_id(self: &Arc<Self>, id: &str) -> Result<Arc<SessionRuntime>, RuntimeError> {
        if let Some(runtime) = self.get(id) {
            runtime.touch();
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
        self.runtimes
            .lock()
            .iter()
            .filter(|(_, runtime)| runtime.is_running())
            .map(|(id, _)| id.clone())
            .collect()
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
            if let Some(trimmed) = events::to_client_agent_event(value) {
                let _ = self.events.send(trimmed);
            }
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
    provider_id: String,
    api: Api,
    thinking: RwLock<String>,
    active_tools: RwLock<Vec<String>>,
    all_tools: RwLock<Value>,
    system_prompt: RwLock<String>,
    parking: Mutex<Vec<Value>>,
    prompt_persisted: Arc<Mutex<Option<oneshot::Sender<()>>>>,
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
            .unwrap_or(AgentBackend::QuickPi);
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
        let (model, providers, resolved_row, override_model) = self.build_model(&session_file.entries, &settings).await?;

        let (events, _) = broadcast::channel(EVENT_BUFFER);
        let event_sink: crate::agent_features::NestedEventSink = Arc::new({
            let tx = events.clone();
            move |event| {
                if let Some(trimmed) = events::to_client_agent_event(event) {
                    let _ = tx.send(trimmed);
                }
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
        let mut context_files = Vec::new();
        for candidate in [
            self.cwd.join("AGENTS.md"),
            CONFIG.agent_paths.global_instructions.clone(),
        ] {
            if let Ok(content) = std::fs::read_to_string(&candidate) {
                if !content.trim().is_empty() {
                    context_files.push((candidate.to_string_lossy().into_owned(), content));
                }
            }
        }
        let system_prompt = quickpi::prompt::build_system_prompt(&quickpi::prompt::PromptInput {
            cwd: &self.cwd,
            tool_names: &active_tools,
            skills: &[],
            context_files: &context_files,
            extra: std::env::var("ACTFORCE_AGENT_SYSTEM_PROMPT").ok().as_deref(),
        });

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
        let options = AgentHarnessOptions {
            model: model.clone(),
            thinking_level: parse_thinking(&thinking),
            active_tool_names: active_tools.clone(),
            tools: bundle.tools,
            system_prompt: Some(system_prompt.clone()),
            resources: AgentHarnessResources::default(),
            stream_options: AgentHarnessStreamOptions::default(),
            retry: RetryPolicy::default(),
            compaction: CompactionSettings::default(),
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
            let _ = watcher_events.send(json!({
                "type": if progress.active { "compaction_start" } else { "compaction_end" },
                "reason": "auto",
            }));
        });
        let harness_session = harness.session().clone();
        let tools_value = Value::Array(
            bundle
                .names
                .iter()
                .map(|name| json!({ "name": name, "description": "", "active": active_tools.contains(name) }))
                .collect(),
        );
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
            provider_id: model.provider.clone(),
            api: model.api.clone(),
            thinking: RwLock::new(thinking),
            active_tools: RwLock::new(active_tools),
            all_tools: RwLock::new(tools_value),
            system_prompt: RwLock::new(system_prompt),
            parking: Mutex::new(Vec::new()),
            prompt_persisted,
            _compaction_watcher: compaction_watcher,
        }))
    }

    async fn build_model(
        &self,
        entries: &[Value],
        settings: &crate::sessions::repo_ops::SessionSettings,
    ) -> Result<(quickpi_ai::Model, Vec<Arc<dyn quickpi_ai::Provider>>, Option<crate::llm::ResolvedModel>, Option<ModelOverride>), RuntimeError> {
        if let Some(override_model) = self.registry.model_override.read().clone() {
            return Ok((
                override_model.model.clone(),
                override_model.providers.clone(),
                None,
                Some(override_model),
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
        let config = selection.model.to_quickpi_config();
        let (model, providers) = config
            .build()
            .map_err(|error| RuntimeError::unavailable(error.to_string()))?;
        Ok((model, providers, Some(selection.model), None))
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

    pub async fn state(&self) -> Value {
        if let Ok(()) = self.ensure_ready().await {
            let core = self.agentcore.read().as_ref().cloned();
            if let Some(core) = core {
                return core.state();
            }
        }
        let file_state = crate::sessions::read_session(&self.path)
            .ok()
            .map(|session| {
                let settings = resolve_session_settings(&session.entries, session.leaf_id().as_deref());
                json!({
                    "running": false,
                    "sessionId": session.id(),
                    "sessionFile": self.path.to_string_lossy(),
                    "sessionName": session.name(),
                    "model": settings.model.map(|m| json!({"provider": m.provider, "id": m.model_id})),
                    "thinkingLevel": settings.thinking_level,
                    "isStreaming": false,
                    "isCompacting": false,
                    "queuedMessages": {"steering": [], "followUp": []},
                    "activeTools": settings.tool_selection.map(|s| s.tools).unwrap_or_default(),
                })
            })
            .unwrap_or_else(|| json!({"running": false, "sessionId": self.id}));
        if let Some(inner) = self.quickpi.read().as_ref() {
            return inner.state_json();
        }
        file_state
    }

    pub fn path(&self) -> &Path {
        &self.path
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
    fn state_json(&self) -> Value {
        let model = self.model.read().clone();
        let model_value = model
            .as_ref()
            .map(|model| json!({"provider": model.provider_id, "id": model.model_id, "name": model.name}))
            .or_else(|| {
                self.model_override.as_ref().map(|model| {
                    json!({"provider": model.provider_id, "id": model.model_key, "name": model.label})
                })
            });
        let queued = self.parking.lock().clone();
        json!({
            "running": self.running.load(Ordering::SeqCst),
            "sessionId": self.id,
            "sessionFile": self.path.to_string_lossy(),
            "sessionName": session_title(
                &crate::sessions::codec::read_session(&self.path)
                    .map(|session| session.entries)
                    .unwrap_or_default()
            ),
            "model": model_value,
            "thinkingLevel": self.thinking.read().clone(),
            "isStreaming": self.running.load(Ordering::SeqCst),
            "isCompacting": self.compacting.load(Ordering::SeqCst),
            "queuedMessages": {
                "steering": queued.iter().filter_map(|item| item.get("message").and_then(Value::as_str)).collect::<Vec<_>>(),
                "followUp": [],
            },
            "activeTools": self.active_tools.read().clone(),
        })
    }

    fn emit(&self, event: Value) {
        let _ = self.events.send(event);
    }

    async fn emit_queue(&self) {
        let queued = self
            .lane
            .queued_messages()
            .await
            .map(|messages| json!({ "steering": messages.steering, "followUp": messages.follow_up }))
            .unwrap_or_else(|_| json!({"steering": [], "followUp": []}));
        self.emit(json!({
            "type": "queue_update",
            "queuedMessages": queued,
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
            let result = this.lane.prompt_message(message).await.map(|_| ());
            // For idle prompts, prompt_message runs to completion; for steer /
            // follow-up the send returns after queueing.
            this.running.store(false, Ordering::SeqCst);
            this.compacting.store(false, Ordering::SeqCst);
            let error = result.as_ref().err().map(|error| error.to_string());
            if let Some(message) = &error {
                this.emit(json!({
                    "type": "error",
                    "code": "prompt_error",
                    "message": message,
                    "retryable": false,
                    "source": "quickpi",
                }));
            }
            this.emit(json!({ "type": "agent_end" }));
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
            let result = inner
                .lane
                .abort()
                .await
                .map_err(|error| RuntimeError::internal(error.to_string()))?;
            inner.emit_queue().await;
            let mut value = json!({
                "aborted": true,
                "steering": result.steer.iter().map(queued_text).collect::<Vec<_>>(),
                "followUp": result.follow_up.iter().map(queued_text).collect::<Vec<_>>(),
            });
            if !parked.is_empty() {
                value["parkedCleared"] = json!(parked.len());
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
            inner.emit_queue().await;
            Ok(json!({
                "cleared": queued.steering.len() + queued.follow_up.len() + parked.len(),
                "steering": queued.steering,
                "followUp": queued.follow_up,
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
                        inner.emit(json!({
                            "type": "compaction_end",
                            "reason": "manual",
                            "result": {
                                "tokensBefore": tokens_before,
                                "estimatedTokensAfter": 0,
                            },
                        }));
                        Ok(json!({"ok": true, "tokensBefore": tokens_before, "estimatedTokensAfter": 0}))
                    }
                    CompactionOutcome::Declined { .. } => {
                        inner.emit(json!({"type": "compaction_end", "reason": "manual"}));
                        Ok(json!({"ok": true}))
                    }
                    CompactionOutcome::Aborted { .. } => {
                        inner.emit(json!({"type": "compaction_end", "reason": "manual", "aborted": true}));
                        Ok(json!({"ok": true}))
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
            let _ = inner.lane.abort().await;
            Ok(json!({"ok": true}))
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
            Ok(json!({
                "model": {
                    "provider": selection.model.provider_id,
                    "modelId": selection.model.model_id,
                    "name": selection.model.name,
                }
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
            let tools: Vec<String> = match command.get("tool_names").or_else(|| command.get("toolNames")) {
                Some(Value::Array(items)) => items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect(),
                _ => Vec::new(),
            };
            inner
                .lane
                .set_active_tools(tools.clone())
                .await
                .map_err(|error| RuntimeError::internal(error.to_string()))?;
            *inner.active_tools.write() = tools.clone();
            let preset = command.get("preset").and_then(Value::as_str).map(str::to_owned);
            let selection = ToolSelection {
                preset: preset.clone(),
                tools: tools.clone(),
            };
            inner
                .lane
                .append_custom_entry("actforce:tool-selection", Some(selection.to_data()))
                .await
                .map_err(|error| RuntimeError::internal(error.to_string()))?;
            Ok(json!({ "tools": tools, "preset": preset }))
        }
        "setAutoCompaction" => {
            let enabled = command.get("enabled").and_then(Value::as_bool).unwrap_or(true);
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
        "getState" => Ok(inner.state_json()),
        "getTools" => {
            let active = inner.active_tools.read().clone();
            let mut tools = inner.all_tools.read().clone();
            if let Value::Array(items) = &mut tools {
                for item in items {
                    if let Some(name) = item.get("name").and_then(Value::as_str) {
                        item["active"] = json!(active.contains(&name.to_string()));
                    }
                }
            }
            Ok(tools)
        }
        "setBackend" => {
            if inner.running.load(Ordering::SeqCst) || inner.compacting.load(Ordering::SeqCst) {
                return Err(RuntimeError::busy("cannot switch backend while running"));
            }
            let backend = command.get("backend").and_then(Value::as_str).unwrap_or("quickpi");
            let parsed = AgentBackend::parse(backend)
                .ok_or_else(|| RuntimeError::bad_request("invalid_argument", "unknown backend"))?;
            inner
                .lane
                .append_custom_entry(
                    "actforce:backend",
                    Some(json!({"version": 1, "backend": parsed.as_str()})),
                )
                .await
                .map_err(|error| RuntimeError::internal(error.to_string()))?;
            Ok(json!({"backend": parsed.as_str()}))
        }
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
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            match tokio::time::timeout_at(deadline, rx.recv()).await {
                Ok(Ok(event)) => {
                    if event.get("type").and_then(Value::as_str) == Some("message_update") {
                        if event.pointer("/assistantMessageEvent/type").and_then(Value::as_str)
                            == Some("text_delta")
                        {
                            saw_text = true;
                        }
                    }
                    if event.get("type").and_then(Value::as_str) == Some("agent_end") {
                        break;
                    }
                }
                _ => break,
            }
        }
        assert!(saw_text, "expected streamed text delta");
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
                    if event.get("type").and_then(Value::as_str) == Some("agent_end") {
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
                    if event.get("type").and_then(Value::as_str) == Some("agent_end") {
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
}
