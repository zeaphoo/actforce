//! Subagent runtime and QuickPI `Agent` tools.
//!
//! Ported in spirit from Pi Star's `subagent_runtime.rs` (Apache-2.0) and
//! adapted to ActForce's `AgentRegistry` / `SessionRuntime` and v3 session
//! files. Each subagent is a real child v3 session with `parentSession` in its
//! header; status and result are persisted in the child as
//! `actforce:subagent-status` / `actforce:subagent-result` custom entries.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use anyhow::{anyhow, Result};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::{watch, Semaphore};
use tokio_util::sync::CancellationToken;

use quickpi_agent::agent_tool::AgentTool;
use quickpi_agent::error::AgentError;
use quickpi_agent::types::{AgentToolResult, TextContentOrImage, ToolResultPartial};
use quickpi_ai::types::{Schema, TextContent, Tool};
use quickpi_harness::types::HarnessTool;

use crate::agent_runtime::{AgentRegistry, SessionRuntime};
use crate::sessions::custom::{
    append_backend_entry, append_custom_chain, append_subagent_event,
    append_subagent_notification, append_subagent_result, append_subagent_status,
    is_subagent_meta_type, is_subagent_notification_type, normalize_subagent_status,
    truncate_subagent_event_text, SubagentEventData, SubagentNotificationData,
    SubagentResultData, SubagentStatusData, SUBAGENT_EVENT_TEXT_MAX_CHARS,
    SUBAGENT_META_CUSTOM_TYPE, SUBAGENT_RESULT_CUSTOM_TYPE, SUBAGENT_STATUS_CUSTOM_TYPE,
};
use crate::sessions::repo_ops::{
    append_model_change, append_session_info, append_thinking_level_change, resolve_session_settings,
};
use crate::sessions::{read_session, ToolSelection};

use super::subagent_wake::SubagentWakeDispatcher;
use super::subagents::{self, SubagentProfile};
use super::WRITE_CAPABLE_TOOLS;

pub const DEFAULT_WAIT_MS: u64 = 30 * 60 * 1000;
pub const DEFAULT_BATCH_WAIT_TIMEOUT_SECS: u64 = 30;
pub const SUBAGENT_STOP_WAIT_MS: u64 = 60 * 1000;
const SNAPSHOT_RESULT_MAX_CHARS: usize = 4000;
const SNAPSHOT_ERROR_MAX_CHARS: usize = 1000;
pub const DEFAULT_CHILD_TOOLS: [&str; 4] = ["read", "bash", "edit", "write"];
pub const DEFAULT_PROFILE: &str = "general";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RunStatus {
    Queued,
    Starting,
    Running,
    Completed,
    Failed,
    Aborted,
    Interrupted,
}

impl RunStatus {
    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            Self::Completed | Self::Failed | Self::Aborted | Self::Interrupted
        )
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Starting => "starting",
            Self::Running => "running",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Aborted => "aborted",
            Self::Interrupted => "interrupted",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "queued" => Some(Self::Queued),
            "starting" => Some(Self::Starting),
            "running" => Some(Self::Running),
            "completed" => Some(Self::Completed),
            "failed" => Some(Self::Failed),
            "aborted" => Some(Self::Aborted),
            "interrupted" => Some(Self::Interrupted),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WaitMode {
    None,
    Any,
    All,
}

impl WaitMode {
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "none" => Some(Self::None),
            "any" => Some(Self::Any),
            "all" => Some(Self::All),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Any => "any",
            Self::All => "all",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SubagentResultSnapshot {
    pub agent_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    pub status: String,
    pub terminal: bool,
    pub description: String,
    pub profile: String,
    #[serde(default)]
    pub result: Option<String>,
    #[serde(default)]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SubagentWaitOutcome {
    pub wait: WaitMode,
    pub timed_out: bool,
    pub agents: Vec<SubagentResultSnapshot>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StartRequest {
    #[serde(default)]
    pub profile: String,
    pub task: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub run_in_background: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wake_parent: Option<bool>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub wait_ms: u64,
}

impl StartRequest {
    pub fn new(profile: impl Into<String>, task: impl Into<String>) -> Self {
        Self {
            profile: profile.into(),
            task: task.into(),
            description: String::new(),
            run_in_background: None,
            wake_parent: None,
            model: None,
            wait_ms: DEFAULT_WAIT_MS,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunInfo {
    pub session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    pub session_path: String,
    pub parent_session_id: String,
    pub profile: String,
    pub description: String,
    pub task: String,
    pub status: RunStatus,
    pub run_in_background: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wake_parent: Option<bool>,
    pub created_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completed_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl RunInfo {
    pub fn details(&self) -> Value {
        json!({
            "sessionId": self.session_id,
            "runId": self.run_id,
            "parentSessionId": self.parent_session_id,
            "profile": self.profile,
            "description": self.description,
            "status": self.status.as_str(),
            "runInBackground": self.run_in_background,
            "wakeParent": self.wake_parent,
            "createdAt": self.created_at,
            "completedAt": self.completed_at,
            "error": self.error,
        })
    }

    pub fn final_text(&self) -> String {
        match self.status {
            RunStatus::Queued | RunStatus::Starting | RunStatus::Running => {
                format!("Subagent {} is {}.", self.session_id, self.status.as_str())
            }
            RunStatus::Completed => match self.result.as_deref().map(str::trim) {
                Some(text) if !text.is_empty() => {
                    format!("Subagent {} completed.\n\n{text}", self.session_id)
                }
                _ => format!("Subagent {} completed without text output.", self.session_id),
            },
            other => format!(
                "Subagent {} {}: {}",
                self.session_id,
                other.as_str(),
                self.error.as_deref().unwrap_or("Unknown error")
            ),
        }
    }
}

struct StoredRun {
    info: RunInfo,
    runtime: Arc<SessionRuntime>,
    stopped: Arc<AtomicBool>,
}

pub struct SubagentController {
    registry: Weak<AgentRegistry>,
    agent_dir: PathBuf,
    runs: Mutex<HashMap<String, StoredRun>>,
    semaphore: Arc<Semaphore>,
    terminal_tx: watch::Sender<u64>,
    terminal_signals: Mutex<HashMap<String, Arc<watch::Sender<u64>>>>,
    settled_runs: Mutex<HashSet<String>>,
    wake_dispatcher: Arc<SubagentWakeDispatcher>,
}

impl SubagentController {
    pub fn new(registry: &Arc<AgentRegistry>) -> Arc<Self> {
        let agent_dir = registry
            .session_config
            .sessions_dir
            .parent()
            .map(PathBuf::from)
            .unwrap_or_else(|| crate::config::CONFIG.agent_paths.agent_dir.clone());
        Self::with_agent_dir(registry, agent_dir)
    }

    pub fn with_agent_dir(registry: &Arc<AgentRegistry>, agent_dir: PathBuf) -> Arc<Self> {
        let limit = subagents::max_concurrent(&agent_dir).clamp(1, subagents::MAX_MAX_CONCURRENT);
        let (terminal_tx, _) = watch::channel(0u64);
        Arc::new(Self {
            registry: Arc::downgrade(registry),
            agent_dir,
            runs: Mutex::new(HashMap::new()),
            semaphore: Arc::new(Semaphore::new(limit)),
            terminal_tx,
            terminal_signals: Mutex::new(HashMap::new()),
            settled_runs: Mutex::new(HashSet::new()),
            wake_dispatcher: registry.subagent_wake_dispatcher(),
        })
    }

    /// Shared wake dispatcher for this controller's `AgentRegistry`.
    pub fn wake_dispatcher(&self) -> Arc<SubagentWakeDispatcher> {
        Arc::clone(&self.wake_dispatcher)
    }

    /// Whether automatic wake delivery is enabled for a parent session.
    pub fn wake_enabled(&self, parent_session_id: &str) -> bool {
        self.wake_dispatcher.wake_enabled(parent_session_id)
    }

    /// Pause or resume automatic wake delivery for a parent session.
    pub fn set_wake_enabled(&self, parent_session_id: &str, enabled: bool) {
        self.wake_dispatcher
            .set_wake_enabled(parent_session_id, enabled);
    }

    /// Scan durable pending wake events for a live parent runtime and schedule
    /// delivery when the parent's wake gate allows it. Safe to call from open
    /// and recovery paths; never starts inference when no runtime is live.
    pub fn scan_pending_wakes(&self, parent: &SessionRuntime) {
        if let Ok(registry) = self.registry() {
            if let Some(runtime) = registry.get(&parent.id) {
                self.wake_dispatcher.schedule(runtime);
            }
        }
    }

    /// Same as [`Self::scan_pending_wakes`] but resolves the live runtime by
    /// parent session id.
    pub fn scan_pending_wakes_for_parent_id(&self, parent_session_id: &str) {
        if let Ok(registry) = self.registry() {
            registry.schedule_pending_parent_wake_for_id(parent_session_id);
        }
    }

    fn registry(&self) -> Result<Arc<AgentRegistry>> {
        self.registry
            .upgrade()
            .ok_or_else(|| anyhow!("the agent registry is unavailable"))
    }

    fn child_path(&self, id: &str) -> Result<PathBuf> {
        if let Some(run) = self.runs.lock().get(id) {
            return Ok(PathBuf::from(&run.info.session_path));
        }
        let registry = self.registry()?;
        crate::sessions::resolve_session_path(&registry.session_config, id)
            .ok_or_else(|| anyhow!("Subagent not found: {id}"))
    }

    /// Register a revision receiver for one child session's terminal updates.
    fn subscribe_terminal(&self, id: &str) -> watch::Receiver<u64> {
        let sender = self.terminal_sender(id);
        sender.subscribe()
    }

    /// Register a revision receiver for any child terminal update.
    fn subscribe_any_terminal(&self) -> watch::Receiver<u64> {
        self.terminal_tx.subscribe()
    }

    fn terminal_sender(&self, id: &str) -> Arc<watch::Sender<u64>> {
        let mut signals = self.terminal_signals.lock();
        Arc::clone(signals.entry(id.to_string()).or_insert_with(|| {
            let (tx, _) = watch::channel(0u64);
            Arc::new(tx)
        }))
    }

    fn notify_terminal(&self, id: &str) {
        let sender = self.terminal_sender(id);
        sender.send_modify(|value| *value = value.wrapping_add(1));
        self.terminal_tx
            .send_modify(|value| *value = value.wrapping_add(1));
    }

    fn claim_terminal(&self, info: &RunInfo) -> bool {
        let key = match info
            .run_id
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            Some(run_id) => format!("run:{run_id}"),
            None => format!("legacy:{}", info.session_id),
        };
        self.settled_runs.lock().insert(key)
    }

    /// Live or persisted run info by child session id. Persisted terminal
    /// state is read from the child session file and does not depend on the
    /// in-memory runs map.
    pub fn get(&self, id: &str) -> Option<RunInfo> {
        if let Some(run) = self.runs.lock().get(id) {
            return Some(run.info.clone());
        }
        let path = self.child_path(id).ok()?;
        let mut info = read_subagent_info(&path)?;
        if !info.status.is_terminal() {
            let running = self
                .registry()
                .ok()
                .and_then(|registry| registry.get(id))
                .map(|runtime| runtime.is_running())
                .unwrap_or(false);
            if !running {
                info.status = RunStatus::Interrupted;
            }
        }
        Some(info)
    }

    /// Run info for a child, rejecting children that belong to another parent.
    pub fn get_for_parent(&self, parent: &SessionRuntime, id: &str) -> Result<RunInfo> {
        let path = self.child_path(id)?;
        if !session_is_child_of(&path, &parent.path) {
            return Err(anyhow!("Subagent {id} belongs to another session."));
        }
        let mut info = self
            .get(id)
            .ok_or_else(|| anyhow!("Subagent not found: {id}"))?;
        info.parent_session_id = parent.id.clone();
        Ok(info)
    }

    pub fn get_subagent_result(&self, parent: &SessionRuntime, id: &str) -> Result<RunInfo> {
        self.get_for_parent(parent, id)
    }

    /// All child subagents belonging to `parent`: parent session subagent
    /// entries (notifications/meta), live in-memory runs, plus persisted child
    /// sessions whose header points at this parent. Sorted by creation time
    /// and deduplicated by child session id.
    pub fn children_of(&self, parent: &SessionRuntime) -> Vec<RunInfo> {
        let mut candidate_ids: Vec<String> = Vec::new();
        if let Ok(session) = read_session(&parent.path) {
            for entry in &session.entries {
                let custom_type = entry.get("customType").and_then(Value::as_str);
                if is_subagent_notification_type(custom_type) {
                    if let Some(id) = entry
                        .pointer("/details/childSessionId")
                        .or_else(|| entry.pointer("/data/childSessionId"))
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|value| !value.is_empty())
                    {
                        candidate_ids.push(id.to_string());
                    }
                } else if is_subagent_meta_type(custom_type) {
                    if let Some(id) = entry
                        .pointer("/data/childSessionId")
                        .or_else(|| entry.pointer("/data/sessionId"))
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|value| !value.is_empty() && *value != parent.id.as_str())
                    {
                        candidate_ids.push(id.to_string());
                    }
                }
            }
        }
        candidate_ids.extend(self.runs.lock().keys().cloned());

        if let Ok(registry) = self.registry() {
            let sessions_dir = &registry.session_config.sessions_dir;
            let mut session_files = Vec::new();
            collect_session_files(sessions_dir, &mut session_files);
            for path in session_files {
                if let Ok(header) = crate::sessions::read_header(&path) {
                    if let Some(parent_ref) = header.parent_session.as_deref() {
                        if header_parent_matches(parent_ref, &parent.path, &parent.id) {
                            candidate_ids.push(header.id);
                        }
                    }
                }
            }
        }

        let mut infos = Vec::new();
        let mut seen = HashSet::new();
        for id in candidate_ids {
            if id.is_empty() || !seen.insert(id.clone()) {
                continue;
            }
            if let Ok(info) = self.get_for_parent(parent, &id) {
                infos.push(info);
            }
        }
        infos.sort_by(|a, b| {
            let a_time = crate::sessions::parse_iso_ms(&a.created_at);
            let b_time = crate::sessions::parse_iso_ms(&b.created_at);
            a_time
                .cmp(&b_time)
                .then_with(|| a.created_at.cmp(&b.created_at))
                .then_with(|| a.session_id.cmp(&b.session_id))
        });
        infos
    }

    fn resolve_child_ids(
        &self,
        parent: &SessionRuntime,
        ids: Option<&[String]>,
    ) -> Result<Vec<String>> {
        match ids {
            Some(values) if !values.is_empty() => {
                let mut resolved = Vec::new();
                let mut seen = HashSet::new();
                for raw in values {
                    let id = raw.trim();
                    if id.is_empty() {
                        return Err(anyhow!("agent_id must not be empty"));
                    }
                    let path = self.child_path(id)?;
                    if !session_is_child_of(&path, &parent.path) {
                        return Err(anyhow!("Subagent {id} belongs to another session."));
                    }
                    if seen.insert(id.to_string()) {
                        resolved.push(id.to_string());
                    }
                }
                Ok(resolved)
            }
            _ => Ok(self
                .children_of(parent)
                .into_iter()
                .map(|info| info.session_id)
                .collect()),
        }
    }

    fn snapshot_resolved(
        &self,
        parent: &SessionRuntime,
        ids: &[String],
    ) -> Result<Vec<SubagentResultSnapshot>> {
        let mut agents = Vec::with_capacity(ids.len());
        for id in ids {
            let info = self.get_for_parent(parent, id)?;
            agents.push(snapshot_from_info(info));
        }
        Ok(agents)
    }

    /// Return status/result snapshots for the requested child ids (or all
    /// children of `parent` when `ids` is omitted/empty). Explicit ids must
    /// belong to this parent.
    pub fn snapshot(
        &self,
        parent: &SessionRuntime,
        ids: Option<&[String]>,
    ) -> Result<Vec<SubagentResultSnapshot>> {
        let resolved = self.resolve_child_ids(parent, ids)?;
        self.snapshot_resolved(parent, &resolved)
    }

    /// Wait on one or more child subagents until the requested wait mode is
    /// satisfied or `timeout` elapses. Uses the terminal notification watch
    /// plus persisted snapshot rechecks (never fixed-interval polling).
    pub async fn wait_subagents(
        &self,
        parent: &SessionRuntime,
        ids: Option<&[String]>,
        mode: WaitMode,
        timeout: Duration,
    ) -> Result<SubagentWaitOutcome> {
        let resolved = self.resolve_child_ids(parent, ids)?;
        if resolved.is_empty() {
            return Ok(SubagentWaitOutcome {
                wait: mode,
                timed_out: false,
                agents: Vec::new(),
            });
        }
        if mode == WaitMode::None {
            let agents = self.snapshot_resolved(parent, &resolved)?;
            return Ok(SubagentWaitOutcome {
                wait: mode,
                timed_out: false,
                agents,
            });
        }
        // Subscribe before taking any snapshot so a completion that lands
        // between the snapshot read and the wait cannot be lost.
        let mut changes = self.subscribe_any_terminal();
        let deadline = deadline_after(timeout);
        loop {
            let agents = self.snapshot_resolved(parent, &resolved)?;
            let done = match mode {
                WaitMode::None => true,
                WaitMode::Any => agents.iter().any(|agent| agent.terminal),
                WaitMode::All => agents.iter().all(|agent| agent.terminal),
            };
            if done {
                return Ok(SubagentWaitOutcome {
                    wait: mode,
                    timed_out: false,
                    agents,
                });
            }
            let now = Instant::now();
            if now >= deadline {
                return Ok(SubagentWaitOutcome {
                    wait: mode,
                    timed_out: true,
                    agents,
                });
            }
            let remaining = deadline.saturating_duration_since(now);
            tokio::select! {
                changed = changes.changed() => {
                    if changed.is_err() {
                        tokio::time::sleep(remaining.min(Duration::from_millis(10))).await;
                    }
                }
                _ = tokio::time::sleep(remaining) => {}
            }
        }
    }

    /// Start a child session from a profile and run its task.
    pub async fn start(
        self: &Arc<Self>,
        parent: Arc<SessionRuntime>,
        request: StartRequest,
    ) -> Result<RunInfo> {
        let task = request.task.trim().to_string();
        if task.is_empty() {
            return Err(anyhow!("task is required"));
        }
        let profile_name = if request.profile.trim().is_empty() {
            DEFAULT_PROFILE.to_string()
        } else {
            request.profile.trim().to_string()
        };
        let profile = resolve_profile(&self.agent_dir, &profile_name)?;
        let parent_session = read_session(&parent.path)?;
        let parent_settings = resolve_session_settings(&parent_session.entries, parent_session.leaf_id().as_deref());
        refuse_write_capable_child(&parent_settings, &profile)?;
        let description = if request.description.trim().is_empty() {
            profile.display_name().to_string()
        } else {
            request.description.trim().to_string()
        };
        let run_in_background = request.run_in_background.unwrap_or(false);
        let wake_parent = if run_in_background {
            request.wake_parent.unwrap_or(true)
        } else {
            false
        };
        let max_turns = profile.max_turns;
        let (model_row_id, path, run_id) = prepare_child_entries(
            &self.registry()?.session_config,
            &parent,
            &profile,
            &parent_settings,
            &description,
            &task,
            ChildLaunchOptions {
                run_in_background,
                wake_parent: Some(wake_parent),
            },
        )
        .await?;
        let child_id = crate::sessions::read_header(&path)?.id;
        let child = self.registry()?.open(&path)?;
        if let Some(model_row_id) = model_row_id {
            if let Err(error) = child
                .send_command(json!({"type": "setModel", "llm_model_id": model_row_id}))
                .await
            {
                let _ = append_subagent_status(
                    &path,
                    &SubagentStatusData::new("failed")
                        .with_relation(
                            Some(parent.id.clone()),
                            Some(profile.name.clone()),
                            Some(description.clone()),
                        )
                        .with_run_id(Some(run_id.clone())),
                );
                let _ = append_subagent_result(
                    &path,
                    &SubagentResultData::failed(error.message.clone())
                        .with_run_id(Some(run_id.clone())),
                );
                return Err(anyhow!("could not apply profile model: {}", error.message));
            }
        }
        let info = RunInfo {
            session_id: child_id,
            run_id: Some(run_id),
            session_path: path.to_string_lossy().into_owned(),
            parent_session_id: parent.id.clone(),
            profile: profile.name.clone(),
            description,
            task: task.clone(),
            status: RunStatus::Queued,
            run_in_background,
            wake_parent: Some(wake_parent),
            created_at: now_iso(),
            completed_at: None,
            result: None,
            error: None,
        };
        write_status(&path, &info, RunStatus::Queued);
        let stopped = Arc::new(AtomicBool::new(false));
        self.runs.lock().insert(
            info.session_id.clone(),
            StoredRun {
                info: info.clone(),
                runtime: child.clone(),
                stopped,
            },
        );
        if let Ok(registry) = self.registry() {
            registry.begin_subagent_run(&parent.id);
        }
        let this = Arc::clone(self);
        let parent_for_task = Arc::clone(&parent);
        let info_for_task = info.clone();
        let prompt = task.clone();
        let task_handle = tokio::spawn(async move {
            this.run_to_completion(parent_for_task, info_for_task, prompt, max_turns)
                .await;
        });
        if run_in_background {
            return Ok(info);
        }
        Ok(self
            .wait_for_terminal(&info.session_id, request.wait_ms.max(1), task_handle)
            .await)
    }

    async fn wait_for_terminal(
        &self,
        id: &str,
        wait_ms: u64,
        mut task_handle: tokio::task::JoinHandle<()>,
    ) -> RunInfo {
        // Register the notification receiver before reading any snapshot so a
        // terminal transition between snapshot and wait cannot be missed.
        let mut changes = self.subscribe_terminal(id);
        let deadline = deadline_after(Duration::from_millis(wait_ms.max(1)));
        let fallback = || RunInfo {
            session_id: id.to_string(),
            run_id: None,
            session_path: String::new(),
            parent_session_id: String::new(),
            profile: String::new(),
            description: String::new(),
            task: String::new(),
            status: RunStatus::Running,
            run_in_background: false,
            wake_parent: None,
            created_at: now_iso(),
            completed_at: None,
            result: None,
            error: None,
        };
        loop {
            if let Some(current) = self.get(id) {
                if current.status.is_terminal() {
                    return current;
                }
                if task_handle.is_finished() {
                    return current;
                }
            } else if task_handle.is_finished() {
                return fallback();
            }
            let now = Instant::now();
            if now >= deadline {
                return self.get(id).unwrap_or_else(fallback);
            }
            let remaining = deadline.saturating_duration_since(now);
            tokio::select! {
                changed = changes.changed() => {
                    if changed.is_err() {
                        tokio::time::sleep(remaining.min(Duration::from_millis(10))).await;
                    }
                }
                _ = &mut task_handle => {}
                _ = tokio::time::sleep(remaining) => {}
            }
        }
    }

    async fn run_to_completion(
        self: Arc<Self>,
        parent: Arc<SessionRuntime>,
        mut info: RunInfo,
        prompt: String,
        max_turns: Option<u32>,
    ) {
        let _permit = match Arc::clone(&self.semaphore).acquire_owned().await {
            Ok(permit) => permit,
            Err(error) => {
                self.finish(
                    &parent,
                    info,
                    RunStatus::Failed,
                    None,
                    Some(format!("subagent slot unavailable: {error}")),
                )
                .await;
                return;
            }
        };
        let child = {
            self.runs
                .lock()
                .get(&info.session_id)
                .map(|run| run.runtime.clone())
        };
        let Some(child) = child else {
            self.finish(
                &parent,
                info,
                RunStatus::Aborted,
                None,
                Some("subagent run state unavailable".into()),
            )
            .await;
            return;
        };
        let stopped = self
            .runs
            .lock()
            .get(&info.session_id)
            .map(|run| run.stopped.clone())
            .unwrap_or_else(|| Arc::new(AtomicBool::new(false)));

        info.status = RunStatus::Starting;
        self.update(&info);
        write_status(Path::new(&info.session_path), &info, RunStatus::Starting);
        let mut events = match child.subscribe_ensured().await {
            Ok(events) => events,
            Err(error) => {
                self.finish(&parent, info, RunStatus::Failed, None, Some(error.message))
                    .await;
                return;
            }
        };
        info.status = RunStatus::Running;
        self.update(&info);
        write_status(Path::new(&info.session_path), &info, RunStatus::Running);
        let start_index = entries_len(&info.session_path);

        if let Err(error) = child
            .send_command(json!({"type": "prompt", "message": prompt}))
            .await
        {
            let cancelled = stopped.load(Ordering::SeqCst);
            let status = if cancelled {
                RunStatus::Aborted
            } else {
                RunStatus::Failed
            };
            self.finish(&parent, info, status, None, Some(error.message))
                .await;
            return;
        }

        let mut turns = 0u32;
        let mut wrap_up_sent = false;
        let mut error_message: Option<String> = None;
        loop {
            match tokio::time::timeout(Duration::from_millis(250), events.recv()).await {
                Ok(Ok(event)) => {
                    match event.get("type").and_then(Value::as_str) {
                        Some("turn_end") => {
                            turns += 1;
                            if let Some(limit) = max_turns {
                                if turns >= limit && !wrap_up_sent {
                                    wrap_up_sent = true;
                                    let _ = child
                                        .send_command(json!({
                                            "type": "prompt",
                                            "message": "You have reached your turn limit. Wrap up immediately and provide your final answer now.",
                                            "streamingBehavior": "steer",
                                        }))
                                        .await;
                                } else if turns > limit {
                                    let _ = child
                                        .send_command(json!({"type": "abort"}))
                                        .await;
                                    error_message = Some(format!(
                                        "Subagent reached its turn limit ({limit}) without completing the task."
                                    ));
                                }
                            }
                        }
                        Some("error") => {
                            if let Some(message) = event.get("message").and_then(Value::as_str) {
                                error_message = Some(message.to_string());
                            }
                        }
                        Some("agent_end") => break,
                        _ => {}
                    }
                }
                Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => continue,
                Ok(Err(tokio::sync::broadcast::error::RecvError::Closed)) => break,
                Err(_) => {
                    if stopped.load(Ordering::SeqCst) && !child.is_running() {
                        break;
                    }
                }
            }
        }

        let text = last_assistant_text_after(&info.session_path, start_index);
        let cancelled = stopped.load(Ordering::SeqCst);
        let status = if cancelled {
            RunStatus::Aborted
        } else if error_message.is_some() {
            RunStatus::Failed
        } else {
            RunStatus::Completed
        };
        self.finish(&parent, info, status, text, error_message.map(|mut e| {
            if e.is_empty() {
                e = "subagent failed".into();
            }
            e
        }))
        .await;
    }

    fn update(&self, info: &RunInfo) {
        if let Some(run) = self.runs.lock().get_mut(&info.session_id) {
            run.info = info.clone();
        }
    }

    async fn finish(
        self: &Arc<Self>,
        parent: &SessionRuntime,
        mut info: RunInfo,
        status: RunStatus,
        result: Option<String>,
        error: Option<String>,
    ) {
        info.status = status;
        info.completed_at = Some(now_iso());
        info.result = result;
        info.error = error;
        // One terminal settlement per run: duplicate finish/stop/error paths
        // must not append another status/result, notification or event.
        if !self.claim_terminal(&info) {
            return;
        }
        let path = PathBuf::from(&info.session_path);
        let parent_path = parent.path.clone();
        let parent_id = parent.id.clone();
        let terminal = info.clone();
        let event_id = (terminal.run_in_background && terminal.wake_parent.unwrap_or(true))
            .then(new_event_id);
        let wake_dispatcher = Arc::clone(&self.wake_dispatcher);
        let write = tokio::task::spawn_blocking(move || -> Result<Option<String>> {
            // 1. Child terminal status/result is persisted first so it stays
            //    queryable even if the parent session cannot be written.
            let status_data = SubagentStatusData::new(terminal.status.as_str())
                .with_relation(
                    Some(parent_id.clone()),
                    Some(terminal.profile.clone()),
                    Some(terminal.description.clone()),
                )
                .with_run_id(terminal.run_id.clone())
                .with_wake_parent(terminal.wake_parent);
            let result_data = SubagentResultData {
                version: 1,
                status: terminal.status.as_str().to_string(),
                run_id: terminal.run_id.clone(),
                result: terminal.result.clone(),
                error: terminal.error.clone(),
                completed_at: terminal.completed_at.clone(),
            };
            append_custom_chain(
                &path,
                vec![
                    (
                        SUBAGENT_STATUS_CUSTOM_TYPE,
                        serde_json::to_value(status_data)?,
                    ),
                    (
                        SUBAGENT_RESULT_CUSTOM_TYPE,
                        serde_json::to_value(result_data)?,
                    ),
                ],
            )?;

            // 2. Parent-visible notification keeps its existing format;
            //    failures are warnings and never block the child settlement.
            let notification = SubagentNotificationData {
                version: 1,
                child_session_id: terminal.session_id.clone(),
                parent_session_id: Some(parent_id.clone()),
                profile: (!terminal.profile.is_empty()).then(|| terminal.profile.clone()),
                description: (!terminal.description.is_empty())
                    .then(|| terminal.description.clone()),
                status: terminal.status.as_str().to_string(),
                result: terminal
                    .result
                    .as_deref()
                    .map(|text| summarize_notification_text(text, 4000)),
                error: terminal
                    .error
                    .as_deref()
                    .map(|text| summarize_notification_text(text, 1000)),
                duration_ms: elapsed_ms_between(
                    &terminal.created_at,
                    terminal.completed_at.as_deref(),
                ),
                created_at: Some(terminal.created_at.clone()),
                completed_at: terminal.completed_at.clone(),
            };
            if let Err(error) = append_subagent_notification(&parent_path, &notification) {
                tracing::warn!(
                    %error,
                    parent_session_id = %parent_id,
                    child_session_id = %terminal.session_id,
                    run_id = terminal.run_id.as_deref().unwrap_or(""),
                    status = terminal.status.as_str(),
                    parent = %parent_path.display(),
                    "failed to append subagent completion notification"
                );
            }

            // 3. Background, non-opted-out runs persist one hidden terminal
            //    event for the parent's durable inbox.
            let mut appended_event_id = None;
            if let Some(event_id) = event_id {
                let event = SubagentEventData {
                    version: 1,
                    event_id,
                    run_id: terminal.run_id.clone().unwrap_or_default(),
                    child_session_id: terminal.session_id.clone(),
                    parent_session_id: parent_id.clone(),
                    kind: "terminal".to_string(),
                    status: terminal.status.as_str().to_string(),
                    profile: terminal.profile.clone(),
                    description: terminal.description.clone(),
                    summary: terminal
                        .result
                        .as_deref()
                        .map(|text| {
                            truncate_subagent_event_text(text, SUBAGENT_EVENT_TEXT_MAX_CHARS)
                        })
                        .filter(|text| !text.is_empty()),
                    error: terminal
                        .error
                        .as_deref()
                        .map(|text| {
                            truncate_subagent_event_text(text, SUBAGENT_EVENT_TEXT_MAX_CHARS)
                        })
                        .filter(|text| !text.is_empty()),
                    created_at: now_iso(),
                    wake: true,
                };
                match append_subagent_event(&parent_path, &event) {
                    Ok(()) => {
                        appended_event_id = Some(event.event_id.clone());
                        tracing::info!(
                            parent_session_id = %event.parent_session_id,
                            child_session_id = %event.child_session_id,
                            run_id = %event.run_id,
                            event_id = %event.event_id,
                            status = %event.status,
                            outcome = "pending",
                            "subagent terminal event appended"
                        );
                        wake_dispatcher
                            .enforce_pending_queue_limit(&parent_id, &parent_path);
                    }
                    Err(error) => {
                        tracing::warn!(
                            %error,
                            parent_session_id = %parent_id,
                            child_session_id = %event.child_session_id,
                            run_id = %event.run_id,
                            event_id = %event.event_id,
                            status = %event.status,
                            parent = %parent_path.display(),
                            "failed to append subagent terminal event"
                        );
                    }
                }
            }
            Ok(appended_event_id)
        })
        .await;
        let appended_event_id = match write {
            Ok(Ok(event_id)) => event_id,
            Ok(Err(error)) => {
                tracing::warn!(
                    %error,
                    parent_session_id = %info.parent_session_id,
                    child_session_id = %info.session_id,
                    run_id = %info.run_id.as_deref().unwrap_or(""),
                    status = info.status.as_str(),
                    "failed to append subagent terminal status/result"
                );
                None
            }
            Err(error) => {
                tracing::warn!(
                    %error,
                    parent_session_id = %info.parent_session_id,
                    child_session_id = %info.session_id,
                    run_id = %info.run_id.as_deref().unwrap_or(""),
                    status = info.status.as_str(),
                    "subagent terminal write task failed"
                );
                None
            }
        };
        self.update(&info);
        let was_tracked = self.runs.lock().remove(&info.session_id).is_some();
        if was_tracked {
            self.end_subagent_run_for(&info.parent_session_id);
        }
        self.notify_terminal(&info.session_id);
        if let Some(event_id) = appended_event_id {
            if let Ok(registry) = self.registry() {
                match registry.get(&info.parent_session_id) {
                    Some(parent_runtime) => self.wake_dispatcher.schedule(parent_runtime),
                    None => tracing::warn!(
                        parent_session_id = %info.parent_session_id,
                        child_session_id = %info.session_id,
                        run_id = %info.run_id.as_deref().unwrap_or(""),
                        event_id = %event_id,
                        status = info.status.as_str(),
                        "subagent terminal event left pending: parent runtime is not live"
                    ),
                }
            }
        }
    }

    fn end_subagent_run_for(&self, parent_session_id: &str) {
        if let Ok(registry) = self.registry() {
            registry.end_subagent_run(parent_session_id);
        }
    }

    pub async fn stop(self: &Arc<Self>, parent: &SessionRuntime, id: &str) -> Result<RunInfo> {
        let path = self.child_path(id)?;
        if !session_is_child_of(&path, &parent.path) {
            return Err(anyhow!("Subagent {id} belongs to another session."));
        }
        let info = self
            .get(id)
            .ok_or_else(|| anyhow!("Subagent not found: {id}"))?;
        if info.status.is_terminal() {
            return Err(anyhow!("Subagent not running: {id}"));
        }
        let live_runtime = {
            let runs = self.runs.lock();
            runs.get(id).map(|run| {
                run.stopped.store(true, Ordering::SeqCst);
                run.runtime.clone()
            })
        };
        let Some(runtime) = live_runtime else {
            // A persisted status left over from a previous process: settle it
            // through the same terminal write path as a live run.
            self.finish(parent, info, RunStatus::Aborted, None, Some("stopped".into()))
                .await;
            return self
                .get(id)
                .ok_or_else(|| anyhow!("Subagent not found: {id}"));
        };
        let mut changes = self.subscribe_terminal(id);
        let _ = runtime
            .send_command(json!({"type": "abort"}))
            .await;
        runtime.abort_sync();
        let deadline = deadline_after(Duration::from_millis(SUBAGENT_STOP_WAIT_MS));
        loop {
            if self.runs.lock().get(id).is_none() {
                break;
            }
            let now = Instant::now();
            if now >= deadline {
                break;
            }
            let remaining = deadline.saturating_duration_since(now);
            tokio::select! {
                changed = changes.changed() => {
                    if changed.is_err() {
                        tokio::time::sleep(remaining.min(Duration::from_millis(10))).await;
                    }
                }
                _ = tokio::time::sleep(remaining) => {}
            }
        }
        self.get(id).ok_or_else(|| anyhow!("Subagent not found: {id}"))
    }

    /// Continue a settled child in the same session file.
    pub async fn resume(
        self: &Arc<Self>,
        parent: Arc<SessionRuntime>,
        id: &str,
        request: StartRequest,
    ) -> Result<RunInfo> {
        let path = self.child_path(id)?;
        if !session_is_child_of(&path, &parent.path) {
            return Err(anyhow!("Subagent {id} belongs to another session."));
        }
        let previous = self
            .get(id)
            .ok_or_else(|| anyhow!("Subagent not found: {id}"))?;
        if !previous.status.is_terminal() {
            return Err(anyhow!(
                "Subagent {id} is {}. Stop it with stop_subagent before resuming.",
                previous.status.as_str()
            ));
        }
        if self.runs.lock().get(id).is_some_and(|run| !run.info.status.is_terminal()) {
            return Err(anyhow!("Subagent {id} is already running."));
        }
        let task = request.task.trim().to_string();
        if task.is_empty() {
            return Err(anyhow!("task is required"));
        }
        let profile_name = if request.profile.trim().is_empty() {
            previous.profile.clone()
        } else {
            request.profile.trim().to_string()
        };
        let profile = resolve_profile(&self.agent_dir, &profile_name)?;
        let parent_session = read_session(&parent.path)?;
        let parent_settings = resolve_session_settings(&parent_session.entries, parent_session.leaf_id().as_deref());
        refuse_write_capable_child(&parent_settings, &profile)?;
        let description = if request.description.trim().is_empty() {
            previous.description.clone()
        } else {
            request.description.trim().to_string()
        };
        let run_in_background = request.run_in_background.unwrap_or(previous.run_in_background);
        let wake_parent = if run_in_background {
            request.wake_parent.unwrap_or(true)
        } else {
            false
        };
        let row_model = apply_profile_to_child(&path, &profile)?;
        let child_session = read_session(&path)?;
        let cwd = PathBuf::from(child_session.cwd());
        if !cwd.is_dir() {
            return Err(anyhow!(
                "Subagent {id}'s working directory is gone. Start a new subagent instead."
            ));
        }
        let child_id = child_session.id().to_string();
        let child = self.registry()?.open(&path)?;
        if let Some(model_row_id) = row_model {
            child
                .send_command(json!({"type": "setModel", "llm_model_id": model_row_id}))
                .await
                .map_err(|error| anyhow!("could not apply profile model: {}", error.message))?;
        }
        let run_id = new_run_id();
        let info = RunInfo {
            session_id: child_id.clone(),
            run_id: Some(run_id),
            session_path: path.to_string_lossy().into_owned(),
            parent_session_id: parent.id.clone(),
            profile: profile.name.clone(),
            description,
            task: task.clone(),
            status: RunStatus::Queued,
            run_in_background,
            wake_parent: Some(wake_parent),
            created_at: now_iso(),
            completed_at: None,
            result: None,
            error: None,
        };
        write_status(&path, &info, RunStatus::Queued);
        let stopped = Arc::new(AtomicBool::new(false));
        {
            let mut runs = self.runs.lock();
            if runs.contains_key(&child_id) {
                return Err(anyhow!("Subagent {child_id} is already running."));
            }
            runs.insert(
                child_id.clone(),
                StoredRun {
                    info: info.clone(),
                    runtime: child.clone(),
                    stopped,
                },
            );
        }
        if let Ok(registry) = self.registry() {
            registry.begin_subagent_run(&parent.id);
        }
        let this = Arc::clone(self);
        let parent_for_task = Arc::clone(&parent);
        let info_for_task = info.clone();
        let prompt = task.clone();
        let max_turns = profile.max_turns;
        let task_handle = tokio::spawn(async move {
            this.run_to_completion(parent_for_task, info_for_task, prompt, max_turns)
                .await;
        });
        if run_in_background {
            return Ok(info);
        }
        Ok(self
            .wait_for_terminal(&child_id, request.wait_ms.max(1), task_handle)
            .await)
    }
}

fn now_iso() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

fn new_run_id() -> String {
    uuid::Uuid::now_v7().to_string()
}

fn new_event_id() -> String {
    format!("evt_{}", uuid::Uuid::now_v7())
}

fn deadline_after(timeout: Duration) -> Instant {
    Instant::now().checked_add(timeout).unwrap_or_else(|| {
        Instant::now() + Duration::from_secs(365 * 24 * 60 * 60)
    })
}

fn snapshot_from_info(info: RunInfo) -> SubagentResultSnapshot {
    let terminal = info.status.is_terminal();
    SubagentResultSnapshot {
        agent_id: info.session_id,
        run_id: info.run_id,
        status: info.status.as_str().to_string(),
        terminal,
        description: info.description,
        profile: info.profile,
        result: terminal.then(|| {
            info.result
                .map(|text| summarize_notification_text(&text, SNAPSHOT_RESULT_MAX_CHARS))
        }).flatten(),
        error: terminal.then(|| {
            info.error
                .map(|text| summarize_notification_text(&text, SNAPSHOT_ERROR_MAX_CHARS))
        }).flatten(),
    }
}

fn collect_session_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_session_files(&path, out);
        } else if path.extension().and_then(|ext| ext.to_str()) == Some("jsonl") {
            out.push(path);
        }
    }
}

fn header_parent_matches(parent_ref: &str, parent_path: &Path, parent_id: &str) -> bool {
    let candidate = Path::new(parent_ref);
    candidate == parent_path
        || candidate == Path::new(parent_id)
        || resolve_parent_session_id(parent_ref) == parent_id
        || resolve_parent_session_id(parent_ref)
            == resolve_parent_session_id(&parent_path.to_string_lossy())
}

fn summarize_notification_text(text: &str, max_chars: usize) -> String {
    let trimmed = text.trim();
    if trimmed.chars().count() <= max_chars {
        return trimmed.to_string();
    }
    let mut out: String = trimmed.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

fn elapsed_ms_between(start: &str, end: Option<&str>) -> Option<u64> {
    let start = chrono::DateTime::parse_from_rfc3339(start).ok()?;
    let end_ms = end
        .and_then(|value| chrono::DateTime::parse_from_rfc3339(value).ok())
        .map(|value| value.timestamp_millis())
        .unwrap_or_else(|| chrono::Utc::now().timestamp_millis());
    Some((end_ms - start.timestamp_millis()).max(0) as u64)
}

fn resolve_profile(agent_dir: &Path, name: &str) -> Result<SubagentProfile> {
    let profile = subagents::get_profile(agent_dir, name)
        .ok_or_else(|| anyhow!("Unknown subagent profile: {name}"))?;
    if !profile.enabled {
        return Err(anyhow!("Subagent profile is disabled: {}", profile.name));
    }
    Ok(profile)
}

fn is_read_only_selection(tools: Option<&[String]>) -> bool {
    tools.is_some_and(|names| {
        !names.is_empty()
            && !names
                .iter()
                .any(|name| WRITE_CAPABLE_TOOLS.contains(&name.as_str()))
    })
}

fn refuse_write_capable_child(
    parent_settings: &crate::sessions::SessionSettings,
    profile: &SubagentProfile,
) -> Result<()> {
    let parent_tools = parent_settings
        .tool_selection
        .as_ref()
        .map(|selection| selection.tools.as_slice());
    if is_read_only_selection(parent_tools)
        && profile
            .resolved_tools()
            .iter()
            .any(|tool| WRITE_CAPABLE_TOOLS.contains(&tool.as_str()))
    {
        return Err(anyhow!(
            "A read-only session cannot start a subagent with write-capable tools."
        ));
    }
    Ok(())
}

fn split_model_reference(reference: &str) -> (String, Option<String>) {
    if let Some((provider, model_id)) = reference.split_once('/') {
        let model_id = model_id.trim();
        if !provider.trim().is_empty() && !model_id.is_empty() {
            return (provider.trim().to_string(), Some(model_id.to_string()));
        }
    }
    (reference.trim().to_string(), None)
}

#[derive(Clone, Copy)]
struct ChildLaunchOptions {
    run_in_background: bool,
    wake_parent: Option<bool>,
}

/// Create the child session and write its initial entries. Returns
/// `(optional model row id command, child session path)`.
async fn prepare_child_entries(
    session_config: &crate::sessions::SessionConfig,
    parent: &SessionRuntime,
    profile: &SubagentProfile,
    parent_settings: &crate::sessions::SessionSettings,
    description: &str,
    task: &str,
    launch: ChildLaunchOptions,
) -> Result<(Option<String>, PathBuf, String)> {
    let run_in_background = launch.run_in_background;
    let wake_parent = launch.wake_parent;
    let profile = profile.clone();
    let parent_path = parent.path.clone();
    let parent_id = parent.id.clone();
    let cwd = parent.cwd.clone();
    if !cwd.is_dir() {
        return Err(anyhow!("parent working directory does not exist: {}", cwd.display()));
    }
    let config = session_config.clone();
    let description = description.to_string();
    let task = task.to_string();
    let parent_model = parent_settings.model.clone();
    let parent_thinking = parent_settings.thinking_level.clone();
    tokio::task::spawn_blocking(move || -> Result<(Option<String>, PathBuf, String)> {
        let run_id = new_run_id();
        let path = crate::sessions::create_session_file_with_parent(
            &config,
            &cwd,
            Some(&parent_path),
        )?;
        append_backend_entry(&path, "quickpi")?;
        let (model_row_id, provider_model) = match profile
            .model
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            Some(reference) => {
                let (provider, model_id) = split_model_reference(reference);
                match model_id {
                    Some(model_id) => (None, Some((provider, model_id))),
                    None => (Some(provider), None),
                }
            }
            None => (
                None,
                parent_model
                    .as_ref()
                    .map(|model| (model.provider.clone(), model.model_id.clone())),
            ),
        };
        if let Some((provider, model_id)) = provider_model {
            append_model_change(&path, &provider, &model_id)?;
        }
        let thinking = profile
            .thinking
            .clone()
            .filter(|value| subagents::THINKING_LEVELS.contains(&value.as_str()))
            .or_else(|| {
                (!parent_thinking.trim().is_empty()).then_some(parent_thinking.clone())
            });
        if let Some(thinking) = thinking {
            append_thinking_level_change(&path, &thinking)?;
        }
        let tools = profile.resolved_tools();
        crate::sessions::custom::append_tool_selection_entry(
            &path,
            &ToolSelection {
                preset: None,
                tools,
            },
        )?;
        let meta = json!({
            "version": 1,
            "parentSessionId": parent_id,
            "parentSessionPath": parent_path.to_string_lossy(),
            "profile": profile.name,
            "description": description,
            "task": task,
            "runInBackground": run_in_background,
            "wakeParent": wake_parent,
            "createdAt": now_iso(),
        });
        let status = serde_json::to_value(
            SubagentStatusData::new("queued")
                .with_relation(
                    Some(parent_id),
                    Some(profile.name.clone()),
                    Some(description.clone()),
                )
                .with_run_id(Some(run_id.clone()))
                .with_wake_parent(wake_parent),
        )?;
        append_custom_chain(
            &path,
            vec![
                (SUBAGENT_META_CUSTOM_TYPE, meta),
                (SUBAGENT_STATUS_CUSTOM_TYPE, status),
            ],
        )?;
        append_session_info(&path, &description)?;
        Ok((model_row_id, path, run_id))
    })
    .await
    .map_err(|error| anyhow!("create subagent session: {error}"))?
}

/// Apply a profile's model/thinking/tools to an existing child session on
/// resume. Returns a model row id command when the profile used a bare row id.
fn apply_profile_to_child(path: &Path, profile: &SubagentProfile) -> Result<Option<String>> {
    let mut row_model = None;
    if let Some(reference) = profile
        .model
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        let (provider, model_id) = split_model_reference(reference);
        match model_id {
            Some(model_id) => append_model_change(path, &provider, &model_id)?,
            None => row_model = Some(provider),
        }
    }
    if let Some(thinking) = profile
        .thinking
        .as_deref()
        .map(str::trim)
        .filter(|value| subagents::THINKING_LEVELS.contains(&value))
    {
        append_thinking_level_change(path, thinking)?;
    }
    let tools = profile.resolved_tools();
    crate::sessions::custom::append_tool_selection_entry(
        path,
        &ToolSelection {
            preset: None,
            tools,
        },
    )?;
    Ok(row_model)
}

fn write_status(path: &Path, info: &RunInfo, status: RunStatus) {
    let data = SubagentStatusData::new(status.as_str())
        .with_relation(
            Some(info.parent_session_id.clone()),
            Some(info.profile.clone()),
            Some(info.description.clone()),
        )
        .with_run_id(info.run_id.clone())
        .with_wake_parent(info.wake_parent);
    let _ = append_subagent_status(path, &data);
}

fn entries_len(path: &str) -> usize {
    read_session(Path::new(path))
        .map(|session| session.entries.len())
        .unwrap_or(0)
}

fn last_assistant_text_after(path: &str, start_index: usize) -> Option<String> {
    let session = read_session(Path::new(path)).ok()?;
    let entries = session.entries.get(start_index..).unwrap_or(&[]);
    let mut result = None;
    for entry in entries {
        if entry.get("type").and_then(Value::as_str) == Some("message")
            && entry.pointer("/message/role").and_then(Value::as_str) == Some("assistant")
        {
            let text = crate::sessions::codec::message_text(entry);
            if !text.trim().is_empty() {
                result = Some(text);
            }
        }
    }
    result
}

fn resolve_parent_session_id(parent: &str) -> String {
    let path = Path::new(parent);
    if path.is_file() {
        if let Ok(header) = crate::sessions::read_header(path) {
            return header.id;
        }
    }
    if let Some(stem) = path.file_stem().and_then(|stem| stem.to_str()) {
        if let Some(suffix) = stem.rsplit('_').next() {
            if !suffix.is_empty() {
                return suffix.to_string();
            }
        }
        return stem.to_string();
    }
    parent.to_string()
}

/// Authoritative parent check: the child header's `parentSession` must point at
/// the parent path/id; older/custom entries provide a fallback for files without
/// a header relation. A child is never controllable by an unrelated session.
pub fn session_is_child_of(child_path: &Path, parent_path: &Path) -> bool {
    let Ok(child_header) = crate::sessions::read_header(child_path) else {
        return false;
    };
    let parent_header = crate::sessions::read_header(parent_path).ok();
    let parent_id = parent_header.as_ref().map(|header| header.id.clone());
    if let Some(parent_ref) = child_header.parent_session.as_deref() {
        let candidate_path = Path::new(parent_ref);
        if candidate_path == parent_path {
            return true;
        }
        if parent_header
            .as_ref()
            .is_some_and(|header| candidate_path == Path::new(&header.id))
        {
            return true;
        }
        if resolve_parent_session_id(parent_ref) == resolve_parent_session_id(&parent_path.to_string_lossy()) {
            return true;
        }
        if let Some(parent_id) = &parent_id {
            if resolve_parent_session_id(parent_ref) == *parent_id {
                return true;
            }
        }
        return false;
    }
    // Fallback for hand-built/older child files: status/meta parentSessionId.
    let Ok(session) = read_session(child_path) else {
        return false;
    };
    let parent_id_match = parent_id.as_deref().unwrap_or("");
    session.entries.iter().any(|entry| {
        let custom_type = entry.get("customType").and_then(Value::as_str);
        if !matches!(
            custom_type,
            Some("actforce:subagent-status" | "actforce:subagent-result" | "actforce:subagent-meta" | "pi-star:subagent-status")
        ) {
            return false;
        }
        let data = entry.get("data");
        let relation = data
            .and_then(|data| data.get("parentSessionId"))
            .and_then(Value::as_str)
            .unwrap_or("");
        !relation.is_empty()
            && (relation == parent_id_match
                || relation == parent_path.to_string_lossy()
                || resolve_parent_session_id(relation) == parent_id_match)
    })
}

/// Read run info from a child session file (custom entries are the source of
/// truth; a stale non-terminal status is normalized by the controller).
pub fn read_subagent_info(path: &Path) -> Option<RunInfo> {
    let session = read_session(path).ok()?;
    let header = &session.header;
    let parent_session_id = header
        .parent_session
        .as_deref()
        .map(resolve_parent_session_id)
        .unwrap_or_default();
    let mut profile = String::new();
    let mut description = String::new();
    let mut task = String::new();
    let mut run_in_background = false;
    let mut wake_parent: Option<bool> = None;
    let mut created_at = header.timestamp.clone();
    let mut status: Option<String> = None;
    let mut result_status: Option<String> = None;
    let mut run_id: Option<String> = None;
    let mut current_run: Option<String> = None;
    let mut result: Option<String> = None;
    let mut error: Option<String> = None;
    let mut completed_at: Option<String> = None;
    let mut saw_custom = false;
    for entry in &session.entries {
        if entry.get("type").and_then(Value::as_str) != Some("custom") {
            continue;
        }
        let custom_type = entry.get("customType").and_then(Value::as_str);
        let data = entry.get("data");
        match custom_type {
            Some(
                "actforce:subagent-status" | "pi-star:subagent-status" | "pi-web:subagent-status",
            ) => {
                saw_custom = true;
                let entry_run = data.and_then(entry_run_id);
                if let Some(entry_run) = entry_run {
                    if current_run.as_deref() != Some(entry_run.as_str()) {
                        current_run = Some(entry_run.clone());
                        result_status = None;
                        result = None;
                        error = None;
                        completed_at = None;
                    }
                    run_id = Some(entry_run);
                }
                if let Some(value) = data
                    .and_then(|data| data.get("status"))
                    .and_then(Value::as_str)
                {
                    status = Some(value.to_string());
                }
                if let Some(value) = data
                    .and_then(|data| data.get("wakeParent"))
                    .and_then(Value::as_bool)
                {
                    wake_parent = Some(value);
                }
                capture_relation(data, &mut profile, &mut description);
            }
            Some(
                "actforce:subagent-result" | "pi-star:subagent-result" | "pi-web:subagent-result",
            ) => {
                saw_custom = true;
                let entry_run = data.and_then(entry_run_id);
                if entry_run.is_some() && current_run.is_none() {
                    current_run = entry_run.clone();
                    result_status = None;
                    result = None;
                    error = None;
                    completed_at = None;
                }
                let matches = match (&entry_run, &current_run) {
                    (Some(entry_run), Some(current_run)) => entry_run == current_run,
                    (Some(_), None) => true,
                    (None, None) => true,
                    (None, Some(_)) => false,
                };
                if !matches {
                    continue;
                }
                if entry_run.is_some() {
                    run_id = entry_run;
                }
                if let Some(value) = data
                    .and_then(|data| data.get("status"))
                    .and_then(Value::as_str)
                {
                    result_status = Some(value.to_string());
                }
                result = data
                    .and_then(|data| data.get("result"))
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .or(result);
                error = data
                    .and_then(|data| data.get("error"))
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .or(error);
                completed_at = data
                    .and_then(|data| data.get("completedAt"))
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .or(completed_at);
            }
            Some("actforce:subagent-meta" | "pi-star:subagent" | "pi-web:subagent") => {
                saw_custom = true;
                capture_relation(data, &mut profile, &mut description);
                if let Some(value) = data.and_then(|data| data.get("task")).and_then(Value::as_str) {
                    task = value.to_string();
                }
                if let Some(value) = data
                    .and_then(|data| data.get("runInBackground"))
                    .and_then(Value::as_bool)
                {
                    run_in_background = value;
                }
                if let Some(value) = data
                    .and_then(|data| data.get("wakeParent"))
                    .and_then(Value::as_bool)
                {
                    wake_parent = Some(value);
                }
                if let Some(value) = data
                    .and_then(|data| data.get("createdAt"))
                    .and_then(Value::as_str)
                {
                    created_at = value.to_string();
                }
            }
            _ => {}
        }
    }
    if !saw_custom && header.parent_session.is_none() {
        return None;
    }
    let status = RunStatus::parse(result_status.as_deref().or(status.as_deref()).unwrap_or("queued"))
        .unwrap_or(RunStatus::Queued);
    Some(RunInfo {
        session_id: header.id.clone(),
        run_id,
        session_path: path.to_string_lossy().into_owned(),
        parent_session_id,
        profile,
        description,
        task,
        status,
        run_in_background,
        wake_parent,
        created_at,
        completed_at,
        result,
        error,
    })
}

fn entry_run_id(data: &Value) -> Option<String> {
    data.get("runId")
        .or_else(|| data.get("run_id"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
}

fn capture_relation(data: Option<&Value>, profile: &mut String, description: &mut String) {
    let Some(data) = data else { return };
    if let Some(value) = data.get("profile").and_then(Value::as_str) {
        if !value.is_empty() {
            *profile = value.to_string();
        }
    }
    if let Some(value) = data.get("description").and_then(Value::as_str) {
        if !value.is_empty() {
            *description = value.to_string();
        }
    }
}

/// Normalize a persisted status to interrupted when no live run owns it.
pub fn normalize_persisted_status(status: &str) -> String {
    normalize_subagent_status(status)
}

// ---------------------------------------------------------------------------
// QuickPI Agent tools
// ---------------------------------------------------------------------------

struct SubagentToolBase {
    controller: Arc<SubagentController>,
    registry: Weak<AgentRegistry>,
    parent_path: PathBuf,
}

impl SubagentToolBase {
    async fn parent(&self) -> Result<Arc<SessionRuntime>, AgentError> {
        let registry = self
            .registry
            .upgrade()
            .ok_or_else(|| AgentError::tool("the agent registry is unavailable"))?;
        registry
            .open(&self.parent_path)
            .map_err(|error| AgentError::tool(error.message))
    }
}

fn text_result(text: String, details: Value) -> AgentToolResult {
    AgentToolResult {
        content: vec![TextContentOrImage::Text(TextContent {
            kind: Default::default(),
            text,
            text_signature: None,
        })],
        details,
        usage: None,
        added_tool_names: Vec::new(),
        terminate: false,
    }
}

fn tool_param<'a>(params: &'a Value, keys: &[&str]) -> Option<&'a Value> {
    keys.iter().find_map(|key| params.get(*key))
}

fn tool_id(params: &Value) -> String {
    tool_param(params, &["agent_id", "session_id", "sessionId", "id", "subagent_id"])
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string()
}

fn wait_timeout_ms(params: &Value) -> u64 {
    tool_param(params, &["wait_timeout", "waitTimeout", "timeout"])
        .and_then(Value::as_f64)
        .filter(|value| *value > 0.0)
        .map(|seconds| (seconds * 1000.0) as u64)
        .unwrap_or(DEFAULT_WAIT_MS)
}

fn parse_agent_ids(params: &Value) -> Result<Option<Vec<String>>, AgentError> {
    let Some(value) = tool_param(params, &["agent_ids", "agentIds"]) else {
        return Ok(None);
    };
    if value.is_null() {
        return Ok(None);
    }
    let items = value
        .as_array()
        .ok_or_else(|| AgentError::tool("agent_ids must be an array of strings"))?;
    let mut ids = Vec::new();
    for item in items {
        let id = item
            .as_str()
            .ok_or_else(|| AgentError::tool("agent_ids must be an array of strings"))?
            .trim();
        if id.is_empty() {
            return Err(AgentError::tool("agent_ids must not contain empty strings"));
        }
        ids.push(id.to_string());
    }
    if ids.is_empty() {
        Ok(None)
    } else {
        Ok(Some(ids))
    }
}

fn parse_wait_mode(params: &Value) -> Result<WaitMode, AgentError> {
    match tool_param(params, &["wait"]) {
        None | Some(Value::Null) => Ok(WaitMode::None),
        Some(value) => value
            .as_str()
            .and_then(WaitMode::parse)
            .ok_or_else(|| AgentError::tool("wait must be one of: none, any, all")),
    }
}

fn parse_batch_timeout(params: &Value, mode: WaitMode) -> Result<Duration, AgentError> {
    if mode == WaitMode::None {
        return Ok(Duration::ZERO);
    }
    match tool_param(params, &["wait_timeout", "waitTimeout"]) {
        None | Some(Value::Null) => {
            Ok(Duration::from_secs(DEFAULT_BATCH_WAIT_TIMEOUT_SECS))
        }
        Some(value) => {
            let seconds = value
                .as_f64()
                .ok_or_else(|| AgentError::tool("wait_timeout must be a number of seconds"))?;
            if !seconds.is_finite() || seconds <= 0.0 {
                return Err(AgentError::tool("wait_timeout must be greater than 0"));
            }
            Ok(Duration::from_secs_f64(seconds))
        }
    }
}

fn format_batch_summary(outcome: &SubagentWaitOutcome) -> String {
    if outcome.agents.is_empty() {
        return "No subagents found.".to_string();
    }
    let mut lines = Vec::new();
    let suffix = if outcome.timed_out { " (timed out)" } else { "" };
    lines.push(format!(
        "{} subagent(s), wait={}{}:",
        outcome.agents.len(),
        outcome.wait.as_str(),
        suffix
    ));
    for agent in &outcome.agents {
        let detail = if agent.terminal {
            agent
                .error
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .or_else(|| {
                    agent
                        .result
                        .as_deref()
                        .map(str::trim)
                        .filter(|value| !value.is_empty())
                })
        } else {
            None
        }
        .unwrap_or(agent.description.as_str());
        let detail = summarize_notification_text(detail, 200);
        if detail.is_empty() {
            lines.push(format!("- {} [{}]", agent.agent_id, agent.status));
        } else {
            lines.push(format!("- {} [{}]: {}", agent.agent_id, agent.status, detail));
        }
    }
    lines.join("\n")
}

fn request_from_params(params: &Value, default_profile: &str) -> StartRequest {
    let profile = tool_param(params, &["subagent_type", "profile", "agent_type", "type"])
        .and_then(Value::as_str)
        .unwrap_or(default_profile)
        .to_string();
    let task = tool_param(params, &["prompt", "task", "message"])
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let description = tool_param(params, &["description", "title"])
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let run_in_background = tool_param(params, &["run_in_background", "runInBackground", "background"])
        .and_then(Value::as_bool);
    let wake_parent = tool_param(params, &["wake_parent", "wakeParent"])
        .and_then(Value::as_bool);
    let model = tool_param(params, &["model"])
        .and_then(Value::as_str)
        .map(str::to_owned);
    StartRequest {
        profile,
        task,
        description,
        run_in_background,
        wake_parent,
        model,
        wait_ms: wait_timeout_ms(params),
    }
}

struct AgentToolRs {
    schema: Tool,
    base: SubagentToolBase,
}

impl AgentToolRs {
    fn new(
        controller: Arc<SubagentController>,
        registry: &Arc<AgentRegistry>,
        parent_path: PathBuf,
    ) -> Self {
        Self {
            schema: Tool {
                name: "Agent".into(),
                description: "Delegate a focused task to a subagent. Each subagent runs as a separate inspectable session. Use background mode for independent work and foreground mode when the result is needed immediately. Pass `resume` with a settled subagent session id to continue it.".into(),
                parameters: Schema::new(json!({
                    "type": "object",
                    "properties": {
                        "subagent_type": {
                            "type": "string",
                            "description": "Configured subagent profile name. Default: general."
                        },
                        "prompt": {
                            "type": "string",
                            "description": "The complete task for the subagent."
                        },
                        "description": {
                            "type": "string",
                            "description": "Short activity label shown in the UI."
                        },
                        "run_in_background": {
                            "type": "boolean",
                            "description": "Return immediately and let the subagent finish in the background."
                        },
                        "wake_parent": {
                            "type": "boolean",
                            "description": "Background only: wake the parent session with the completion event when done. Default: true. Foreground calls ignore this flag."
                        },
                        "wait_timeout": {
                            "type": "number",
                            "description": "Seconds to wait for a foreground subagent. Default: 1800."
                        },
                        "model": {
                            "type": "string",
                            "description": "Optional provider/model or model row override."
                        },
                        "resume": {
                            "type": "string",
                            "description": "Settled subagent session ID to continue."
                        }
                    },
                    "required": ["prompt"]
                })),
                constrained_sampling: None,
            },
            base: SubagentToolBase {
                controller,
                registry: Arc::downgrade(registry),
                parent_path,
            },
        }
    }
}

#[async_trait::async_trait]
impl AgentTool for AgentToolRs {
    fn schema(&self) -> &Tool {
        &self.schema
    }

    fn label(&self) -> &str {
        "Agent"
    }

    async fn execute(
        &self,
        _tool_call_id: &str,
        params: Value,
        _signal: CancellationToken,
        _on_update: Arc<dyn Fn(ToolResultPartial) + Send + Sync>,
    ) -> Result<AgentToolResult, AgentError> {
        let prompt = tool_param(&params, &["prompt", "task", "message"])
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        if prompt.is_empty() {
            return Err(AgentError::tool("prompt is required"));
        }
        let parent = self.base.parent().await?;
        let resume = tool_param(&params, &["resume", "resume_session_id"])
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned);
        let mut request = request_from_params(&params, DEFAULT_PROFILE);
        if request.task.trim().is_empty() {
            request.task = prompt;
        }
        let info = match resume {
            Some(id) => {
                self.base
                    .controller
                    .resume(parent, &id, request)
                    .await
            }
            None => self.base.controller.start(parent, request).await,
        }
        .map_err(|error| AgentError::tool(error.to_string()))?;
        let text = info.final_text();
        if info.status == RunStatus::Failed {
            return Err(AgentError::tool(text));
        }
        Ok(text_result(text, info.details()))
    }
}

struct GetSubagentResultTool {
    schema: Tool,
    base: SubagentToolBase,
}

impl GetSubagentResultTool {
    fn new(
        controller: Arc<SubagentController>,
        registry: &Arc<AgentRegistry>,
        parent_path: PathBuf,
    ) -> Self {
        Self {
            schema: Tool {
                name: "get_subagent_result".into(),
                description: "Retrieve a subagent session's latest result.".into(),
                parameters: Schema::new(json!({
                    "type": "object",
                    "properties": {
                        "agent_id": { "type": "string", "description": "Subagent session ID." },
                        "wait": { "type": "boolean", "description": "Wait for completion." },
                        "wait_timeout": { "type": "number", "description": "Seconds to wait. Default: 1800." }
                    },
                    "required": ["agent_id"]
                })),
                constrained_sampling: None,
            },
            base: SubagentToolBase {
                controller,
                registry: Arc::downgrade(registry),
                parent_path,
            },
        }
    }
}

#[async_trait::async_trait]
impl AgentTool for GetSubagentResultTool {
    fn schema(&self) -> &Tool {
        &self.schema
    }
    fn label(&self) -> &str {
        "get_subagent_result"
    }
    async fn execute(
        &self,
        _tool_call_id: &str,
        params: Value,
        _signal: CancellationToken,
        _on_update: Arc<dyn Fn(ToolResultPartial) + Send + Sync>,
    ) -> Result<AgentToolResult, AgentError> {
        let id = tool_id(&params);
        if id.is_empty() {
            return Err(AgentError::tool("agent_id is required"));
        }
        let parent = self.base.parent().await?;
        let wait = tool_param(&params, &["wait"])
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if wait {
            let ids = [id.clone()];
            let timeout = Duration::from_millis(wait_timeout_ms(&params).max(1));
            self.base
                .controller
                .wait_subagents(&parent, Some(&ids), WaitMode::All, timeout)
                .await
                .map_err(|error| AgentError::tool(error.to_string()))?;
        }
        let info = self
            .base
            .controller
            .get_for_parent(&parent, &id)
            .map_err(|error| AgentError::tool(error.to_string()))?;
        let text = info.final_text();
        if info.status == RunStatus::Failed {
            return Err(AgentError::tool(text));
        }
        Ok(text_result(text, info.details()))
    }
}

struct GetSubagentResultsTool {
    schema: Tool,
    base: SubagentToolBase,
}

impl GetSubagentResultsTool {
    fn new(
        controller: Arc<SubagentController>,
        registry: &Arc<AgentRegistry>,
        parent_path: PathBuf,
    ) -> Self {
        Self {
            schema: Tool {
                name: "get_subagent_results".into(),
                description: "Retrieve status and results for one or more subagents started by this session. Optionally wait for any or all to reach a terminal state.".into(),
                parameters: Schema::new(json!({
                    "type": "object",
                    "properties": {
                        "agent_ids": {
                            "type": "array",
                            "items": { "type": "string" },
                            "description": "Subagent session IDs. Omit or pass an empty array to query all subagents of this session."
                        },
                        "wait": {
                            "type": "string",
                            "enum": ["none", "any", "all"],
                            "description": "Waiting mode. Default: none."
                        },
                        "wait_timeout": {
                            "type": "number",
                            "description": "Seconds to wait when wait is any/all. Default: 30."
                        }
                    }
                })),
                constrained_sampling: None,
            },
            base: SubagentToolBase {
                controller,
                registry: Arc::downgrade(registry),
                parent_path,
            },
        }
    }
}

#[async_trait::async_trait]
impl AgentTool for GetSubagentResultsTool {
    fn schema(&self) -> &Tool {
        &self.schema
    }
    fn label(&self) -> &str {
        "get_subagent_results"
    }
    async fn execute(
        &self,
        _tool_call_id: &str,
        params: Value,
        _signal: CancellationToken,
        _on_update: Arc<dyn Fn(ToolResultPartial) + Send + Sync>,
    ) -> Result<AgentToolResult, AgentError> {
        let agent_ids = parse_agent_ids(&params)?;
        let wait = parse_wait_mode(&params)?;
        let timeout = parse_batch_timeout(&params, wait)?;
        let parent = self.base.parent().await?;
        let outcome = self
            .base
            .controller
            .wait_subagents(&parent, agent_ids.as_deref(), wait, timeout)
            .await
            .map_err(|error| AgentError::tool(error.to_string()))?;
        let text = format_batch_summary(&outcome);
        let details = serde_json::to_value(&outcome).unwrap_or_else(|_| json!({}));
        Ok(text_result(text, details))
    }
}

struct StopSubagentTool {
    schema: Tool,
    base: SubagentToolBase,
}

impl StopSubagentTool {
    fn new(
        controller: Arc<SubagentController>,
        registry: &Arc<AgentRegistry>,
        parent_path: PathBuf,
    ) -> Self {
        Self {
            schema: Tool {
                name: "stop_subagent".into(),
                description: "Stop a queued or running subagent started by this session. The child's session is kept and can be resumed.".into(),
                parameters: Schema::new(json!({
                    "type": "object",
                    "properties": {
                        "agent_id": { "type": "string", "description": "Subagent session ID." }
                    },
                    "required": ["agent_id"]
                })),
                constrained_sampling: None,
            },
            base: SubagentToolBase {
                controller,
                registry: Arc::downgrade(registry),
                parent_path,
            },
        }
    }
}

#[async_trait::async_trait]
impl AgentTool for StopSubagentTool {
    fn schema(&self) -> &Tool {
        &self.schema
    }
    fn label(&self) -> &str {
        "stop_subagent"
    }
    async fn execute(
        &self,
        _tool_call_id: &str,
        params: Value,
        _signal: CancellationToken,
        _on_update: Arc<dyn Fn(ToolResultPartial) + Send + Sync>,
    ) -> Result<AgentToolResult, AgentError> {
        let id = tool_id(&params);
        if id.is_empty() {
            return Err(AgentError::tool("agent_id is required"));
        }
        let parent = self.base.parent().await?;
        let info = self
            .base
            .controller
            .stop(&parent, &id)
            .await
            .map_err(|error| AgentError::tool(error.to_string()))?;
        Ok(text_result(info.final_text(), info.details()))
    }
}

struct ResumeSubagentTool {
    schema: Tool,
    base: SubagentToolBase,
}

impl ResumeSubagentTool {
    fn new(
        controller: Arc<SubagentController>,
        registry: &Arc<AgentRegistry>,
        parent_path: PathBuf,
    ) -> Self {
        Self {
            schema: Tool {
                name: "resume".into(),
                description: "Continue a settled subagent in the same child session with a new task. Its profile, working directory and context are kept.".into(),
                parameters: Schema::new(json!({
                    "type": "object",
                    "properties": {
                        "agent_id": { "type": "string", "description": "Settled subagent session ID." },
                        "prompt": { "type": "string", "description": "The next task for the subagent." },
                        "description": { "type": "string", "description": "Optional updated activity label." },
                        "run_in_background": { "type": "boolean" },
                        "wake_parent": {
                            "type": "boolean",
                            "description": "Background only: wake the parent session with the completion event when done. Default: true."
                        },
                        "wait_timeout": { "type": "number" },
                        "model": { "type": "string" },
                        "subagent_type": { "type": "string" }
                    },
                    "required": ["agent_id", "prompt"]
                })),
                constrained_sampling: None,
            },
            base: SubagentToolBase {
                controller,
                registry: Arc::downgrade(registry),
                parent_path,
            },
        }
    }
}

#[async_trait::async_trait]
impl AgentTool for ResumeSubagentTool {
    fn schema(&self) -> &Tool {
        &self.schema
    }
    fn label(&self) -> &str {
        "resume"
    }
    async fn execute(
        &self,
        _tool_call_id: &str,
        params: Value,
        _signal: CancellationToken,
        _on_update: Arc<dyn Fn(ToolResultPartial) + Send + Sync>,
    ) -> Result<AgentToolResult, AgentError> {
        let id = tool_id(&params);
        if id.is_empty() {
            return Err(AgentError::tool("agent_id is required"));
        }
        let parent = self.base.parent().await?;
        let mut request = request_from_params(&params, "");
        if request.task.trim().is_empty() {
            return Err(AgentError::tool("prompt is required"));
        }
        let info = self
            .base
            .controller
            .resume(parent, &id, request)
            .await
            .map_err(|error| AgentError::tool(error.to_string()))?;
        let text = info.final_text();
        if info.status == RunStatus::Failed {
            return Err(AgentError::tool(text));
        }
        Ok(text_result(text, info.details()))
    }
}

/// Build the `Agent`, `get_subagent_result`, `get_subagent_results`,
/// `stop_subagent` and `resume` harness tools bound to one parent session
/// file.
pub fn harness_tools(
    controller: Arc<SubagentController>,
    registry: &Arc<AgentRegistry>,
    parent_path: PathBuf,
) -> Vec<HarnessTool> {
    vec![
        HarnessTool::new(Arc::new(AgentToolRs::new(
            Arc::clone(&controller),
            registry,
            parent_path.clone(),
        ))),
        HarnessTool::new(Arc::new(GetSubagentResultTool::new(
            Arc::clone(&controller),
            registry,
            parent_path.clone(),
        ))),
        HarnessTool::new(Arc::new(GetSubagentResultsTool::new(
            Arc::clone(&controller),
            registry,
            parent_path.clone(),
        ))),
        HarnessTool::new(Arc::new(StopSubagentTool::new(
            Arc::clone(&controller),
            registry,
            parent_path.clone(),
        ))),
        HarnessTool::new(Arc::new(ResumeSubagentTool::new(
            controller,
            registry,
            parent_path,
        ))),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sessions::custom::{
        append_subagent_event_ack, pending_subagent_events, subagent_event_acked,
        subagent_event_acks, SubagentEventAckData, SubagentEventData,
        SUBAGENT_EVENT_ACK_CUSTOM_TYPE, SUBAGENT_EVENT_CUSTOM_TYPE,
        SUBAGENT_NOTIFICATION_CUSTOM_TYPE,
    };
    use quickpi_ai::providers::faux::{faux_assistant_message, FauxProvider, FauxScript, FauxStep};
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

    async fn test_registry(
        temp: &tempfile::TempDir,
        script: FauxScript,
    ) -> (Arc<AgentRegistry>, Arc<SessionRuntime>) {
        let pool = test_pool().await;
        let config = crate::sessions::SessionConfig::new(
            temp.path().join("agent").join("sessions"),
            temp.path().join("cache"),
        );
        std::fs::create_dir_all(&config.sessions_dir).unwrap();
        let registry = AgentRegistry::new(config, pool, Vec::new());
        let model = quickpi_ai::Model::new("faux-1", "Faux", Api::Faux, "faux", "http://localhost:0");
        let provider = FauxProvider::with_models(script, vec![model.clone()]);
        registry.set_model_override(model, vec![provider]);
        let project = temp.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        let parent = registry
            .create_session(
                project.to_str().unwrap(),
                None,
                Some("quickpi"),
                Some("off"),
                None,
                Some("Parent"),
                None,
            )
            .await
            .unwrap();
        (registry, parent)
    }

    fn request(profile: &str, task: &str, description: &str, background: bool) -> StartRequest {
        StartRequest {
            profile: profile.into(),
            task: task.into(),
            description: description.into(),
            run_in_background: Some(background),
            wake_parent: None,
            model: None,
            wait_ms: 5_000,
        }
    }

    async fn prepare_test_child(
        registry: &Arc<AgentRegistry>,
        parent: &SessionRuntime,
        run_id: &str,
        description: &str,
        task: &str,
    ) -> RunInfo {
        let agent_dir = registry
            .session_config
            .sessions_dir
            .parent()
            .unwrap()
            .to_path_buf();
        let profile = subagents::get_profile(&agent_dir, "general").unwrap();
        let parent_session = read_session(&parent.path).unwrap();
        let parent_settings = resolve_session_settings(
            &parent_session.entries,
            parent_session.leaf_id().as_deref(),
        );
        let (_model_row_id, path, _generated_run_id) = prepare_child_entries(
            &registry.session_config,
            parent,
            &profile,
            &parent_settings,
            description,
            task,
            ChildLaunchOptions {
                run_in_background: false,
                wake_parent: None,
            },
        )
        .await
        .unwrap();
        let child_id = crate::sessions::read_header(&path).unwrap().id;
        RunInfo {
            session_id: child_id,
            run_id: Some(run_id.to_string()),
            session_path: path.to_string_lossy().into_owned(),
            parent_session_id: parent.id.clone(),
            profile: profile.name,
            description: description.to_string(),
            task: task.to_string(),
            status: RunStatus::Queued,
            run_in_background: false,
            wake_parent: None,
            created_at: now_iso(),
            completed_at: None,
            result: None,
            error: None,
        }
    }

    fn result_text(result: &AgentToolResult) -> String {
        result
            .content
            .iter()
            .filter_map(|block| match block {
                TextContentOrImage::Text(text) => Some(text.text.clone()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    async fn wait_child_done(
        controller: &Arc<SubagentController>,
        parent: &SessionRuntime,
        id: &str,
    ) -> RunInfo {
        let outcome = controller
            .wait_subagents(
                parent,
                Some(&[id.to_string()]),
                WaitMode::All,
                Duration::from_secs(5),
            )
            .await
            .unwrap();
        assert!(!outcome.timed_out, "{outcome:?}");
        assert!(outcome.agents.iter().all(|agent| agent.terminal));
        controller.get_subagent_result(parent, id).unwrap()
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn subagent_start_persists_child_relation_status_and_result() {
        let temp = tempfile::tempdir().unwrap();
        let (registry, parent) = test_registry(&temp, FauxScript::new().with_text("child says hi")).await;
        let controller = SubagentController::new(&registry);
        let info = controller
            .start(
                parent.clone(),
                StartRequest {
                    profile: "explore".into(),
                    task: "inspect the code".into(),
                    description: "Inspect".into(),
                    run_in_background: Some(false),
                    wake_parent: None,
                    model: None,
                    wait_ms: 10_000,
                },
            )
            .await
            .unwrap();
        assert_eq!(info.status, RunStatus::Completed, "{:?}", info.error);
        assert_eq!(info.profile, "explore");
        assert!(info.result.as_deref().unwrap_or("").contains("child says hi"));
        let child_path = PathBuf::from(&info.session_path);
        let header = crate::sessions::read_header(&child_path).unwrap();
        assert_eq!(header.cwd, parent.cwd.to_string_lossy());
        assert_eq!(header.parent_session.as_deref(), Some(parent.path.to_string_lossy().as_ref()));
        assert!(session_is_child_of(&child_path, &parent.path));
        let relation = crate::sessions::read_session_info(&child_path).unwrap();
        assert_eq!(relation.parent_session_id.as_deref(), Some(parent.id.as_str()));
        match relation.relation {
            Some(crate::sessions::SessionRelation::Subagent {
                parent_session_id,
                profile,
                description,
                status,
            }) => {
                assert_eq!(parent_session_id, parent.id);
                assert_eq!(profile, "explore");
                assert_eq!(description, "Inspect");
                assert_eq!(status, "completed");
            }
            other => panic!("expected subagent relation, got {other:?}"),
        }
        let session = read_session(&child_path).unwrap();
        let statuses: Vec<&Value> = session
            .entries
            .iter()
            .filter(|entry| entry.get("customType").and_then(Value::as_str) == Some(SUBAGENT_STATUS_CUSTOM_TYPE))
            .collect();
        assert!(statuses.len() >= 3);
        let results: Vec<&Value> = session
            .entries
            .iter()
            .filter(|entry| entry.get("customType").and_then(Value::as_str) == Some(SUBAGENT_RESULT_CUSTOM_TYPE))
            .collect();
        assert_eq!(results.len(), 1);
        assert_eq!(results[0]["data"]["status"], "completed");
        // Child inherits the profile's read-only tool selection.
        let settings = crate::sessions::resolve_session_settings(&session.entries, session.leaf_id().as_deref());
        assert_eq!(
            settings.tool_selection.unwrap().tools,
            vec!["read", "grep", "find", "ls"]
        );
        let info_from_file = read_subagent_info(&child_path).unwrap();
        assert_eq!(info_from_file.status, RunStatus::Completed);
        assert_eq!(info_from_file.result.as_deref(), Some("child says hi"));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn own_child_validation_rejects_another_parent() {
        let temp = tempfile::tempdir().unwrap();
        let (registry, parent) = test_registry(&temp, FauxScript::new().with_text("ok")).await;
        let controller = SubagentController::new(&registry);
        let info = controller
            .start(
                parent.clone(),
                StartRequest {
                    profile: "plan".into(),
                    task: "plan it".into(),
                    description: "Plan".into(),
                    run_in_background: Some(false),
                    wake_parent: None,
                    model: None,
                    wait_ms: 10_000,
                },
            )
            .await
            .unwrap();
        assert_eq!(info.status, RunStatus::Completed, "{:?}", info.error);
        let other = registry
            .create_session(
                parent.cwd.to_str().unwrap(),
                None,
                Some("quickpi"),
                Some("off"),
                None,
                Some("Other"),
                None,
            )
            .await
            .unwrap();
        let err = controller
            .get_subagent_result(&other, &info.session_id)
            .unwrap_err();
        assert!(err.to_string().contains("belongs to another session"), "{err}");
        let err = controller.stop(&other, &info.session_id).await.unwrap_err();
        assert!(err.to_string().contains("belongs to another session"), "{err}");
        let err = controller
            .resume(
                other.clone(),
                &info.session_id,
                StartRequest::new("plan", "again"),
            )
            .await
            .unwrap_err();
        assert!(err.to_string().contains("belongs to another session"), "{err}");
        assert!(!session_is_child_of(
            Path::new(&info.session_path),
            &other.path
        ));
        assert!(session_is_child_of(
            Path::new(&info.session_path),
            &parent.path
        ));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn resume_continues_the_same_child_session() {
        let temp = tempfile::tempdir().unwrap();
        let (registry, parent) = test_registry(
            &temp,
            FauxScript::new().with_text("first reply").with_text("second reply"),
        )
        .await;
        let controller = SubagentController::new(&registry);
        let first = controller
            .start(
                parent.clone(),
                StartRequest {
                    profile: "general".into(),
                    task: "first task".into(),
                    description: "General".into(),
                    run_in_background: Some(false),
                    wake_parent: None,
                    model: None,
                    wait_ms: 10_000,
                },
            )
            .await
            .unwrap();
        assert_eq!(first.status, RunStatus::Completed, "{:?}", first.error);
        let second = controller
            .resume(
                parent.clone(),
                &first.session_id,
                StartRequest {
                    profile: String::new(),
                    task: "second task".into(),
                    description: "General again".into(),
                    run_in_background: Some(false),
                    wake_parent: None,
                    model: None,
                    wait_ms: 10_000,
                },
            )
            .await
            .unwrap();
        assert_eq!(second.session_id, first.session_id);
        assert_eq!(second.session_path, first.session_path);
        assert_eq!(second.status, RunStatus::Completed, "{:?}", second.error);
        assert!(second.result.as_deref().unwrap_or("").contains("second reply"));
        let result = controller
            .get_subagent_result(&parent, &first.session_id)
            .unwrap();
        assert_eq!(result.status, RunStatus::Completed);
        assert!(result.result.as_deref().unwrap_or("").contains("second reply"));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn max_turns_wraps_up_aborts_and_writes_terminal_status() {
        let temp = tempfile::tempdir().unwrap();
        let (registry, parent) = test_registry(
            &temp,
            FauxScript::new()
                .with_tool_call("ls", json!({"path": "."}))
                .with_tool_call("ls", json!({"path": "."}))
                .with_tool_call("ls", json!({"path": "."}))
                .with_text("should not be used"),
        )
        .await;
        let agent_dir = registry
            .session_config
            .sessions_dir
            .parent()
            .unwrap()
            .to_path_buf();
        let mut profile = SubagentProfile::new("limited", "Limited turns", "Be brief");
        profile.tools = vec!["ls".into()];
        profile.max_turns = Some(1);
        subagents::save_profile(&agent_dir, profile).unwrap();
        let controller = SubagentController::with_agent_dir(&registry, agent_dir);
        let info = controller
            .start(
                parent.clone(),
                StartRequest {
                    profile: "limited".into(),
                    task: "keep calling tools".into(),
                    description: "Turn limit".into(),
                    run_in_background: Some(false),
                    wake_parent: None,
                    model: None,
                    wait_ms: 10_000,
                },
            )
            .await
            .unwrap();
        assert_eq!(info.status, RunStatus::Failed, "{:?}", info.error);
        assert!(
            info.error
                .as_deref()
                .unwrap_or("")
                .contains("turn limit (1)"),
            "{:?}",
            info.error
        );
        let child_path = PathBuf::from(&info.session_path);
        let child = read_session(&child_path).unwrap();
        let statuses: Vec<&Value> = child
            .entries
            .iter()
            .filter(|entry| {
                entry.get("customType").and_then(Value::as_str)
                    == Some(SUBAGENT_STATUS_CUSTOM_TYPE)
            })
            .collect();
        let results: Vec<&Value> = child
            .entries
            .iter()
            .filter(|entry| {
                entry.get("customType").and_then(Value::as_str)
                    == Some(SUBAGENT_RESULT_CUSTOM_TYPE)
            })
            .collect();
        assert_eq!(results.len(), 1);
        assert_eq!(results[0]["data"]["status"], "failed");
        assert!(results[0]["data"]["error"]
            .as_str()
            .unwrap_or("")
            .contains("turn limit (1)"));
        assert_eq!(
            statuses.last().and_then(|entry| entry.pointer("/data/status")),
            Some(&json!("failed"))
        );
        let from_file = read_subagent_info(&child_path).unwrap();
        assert_eq!(from_file.status, RunStatus::Failed);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn finish_appends_notification_custom_entry_to_parent() {
        let temp = tempfile::tempdir().unwrap();
        let (registry, parent) = test_registry(&temp, FauxScript::new().with_text("child done")).await;
        let controller = SubagentController::new(&registry);
        let info = controller
            .start(
                parent.clone(),
                StartRequest {
                    profile: "explore".into(),
                    task: "inspect".into(),
                    description: "Inspect code".into(),
                    run_in_background: Some(false),
                    wake_parent: None,
                    model: None,
                    wait_ms: 10_000,
                },
            )
            .await
            .unwrap();
        assert_eq!(info.status, RunStatus::Completed, "{:?}", info.error);

        let notifications = crate::sessions::custom::custom_entries(
            &parent.path,
            SUBAGENT_NOTIFICATION_CUSTOM_TYPE,
        )
        .unwrap();
        assert_eq!(notifications.len(), 1, "{notifications:?}");
        let entry = &notifications[0];
        assert_eq!(entry.get("type").and_then(Value::as_str), Some("custom_message"));
        assert_eq!(
            entry.pointer("/details/childSessionId").and_then(Value::as_str),
            Some(info.session_id.as_str())
        );
        assert_eq!(
            entry.pointer("/details/parentSessionId").and_then(Value::as_str),
            Some(parent.id.as_str())
        );
        assert_eq!(entry.pointer("/details/status"), Some(&json!("completed")));
        assert_eq!(entry.pointer("/details/profile"), Some(&json!("explore")));
        assert_eq!(entry.pointer("/details/description"), Some(&json!("Inspect code")));
        assert!(entry
            .pointer("/details/result")
            .and_then(Value::as_str)
            .unwrap_or("")
            .contains("child done"));
        assert!(entry.pointer("/details/durationMs").and_then(Value::as_u64).is_some());
        assert!(entry.get("display").and_then(Value::as_bool) == Some(true));

        // The notification is part of the parent's projected transcript too.
        let parent_session = read_session(&parent.path).unwrap();
        let context = crate::sessions::build_context(
            &parent.id,
            &parent_session.entries,
            parent_session.leaf_id().as_deref(),
            50,
            None,
            true,
            true,
        );
        assert!(context.messages.iter().any(|message| {
            message.get("role").and_then(Value::as_str) == Some("custom")
                && message.get("customType").and_then(Value::as_str)
                    == Some(SUBAGENT_NOTIFICATION_CUSTOM_TYPE)
        }));
    }

    #[test]
    fn legacy_single_wait_and_batch_defaults_are_preserved() {
        assert_eq!(DEFAULT_WAIT_MS, 1_800_000);
        assert_eq!(wait_timeout_ms(&json!({})), DEFAULT_WAIT_MS);
        assert_eq!(parse_wait_mode(&json!({})).unwrap(), WaitMode::None);
        assert_eq!(
            parse_batch_timeout(&json!({}), WaitMode::All).unwrap(),
            Duration::from_secs(30)
        );
        assert_eq!(
            parse_batch_timeout(&json!({"wait_timeout": "bad"}), WaitMode::None).unwrap(),
            Duration::ZERO
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn start_and_resume_assign_unique_run_ids_and_persist_them() {
        let temp = tempfile::tempdir().unwrap();
        let (registry, parent) = test_registry(
            &temp,
            FauxScript::new()
                .with_text("first run reply")
                .with_text("second run reply"),
        )
        .await;
        let controller = SubagentController::new(&registry);
        let first = controller
            .start(
                parent.clone(),
                request("general", "first task", "First", false),
            )
            .await
            .unwrap();
        assert_eq!(first.status, RunStatus::Completed, "{:?}", first.error);
        let first_run_id = first.run_id.clone().expect("first run_id");
        assert!(!first_run_id.is_empty());
        assert_eq!(first.details()["runId"], json!(first_run_id));
        let child_path = PathBuf::from(&first.session_path);
        let first_info = read_subagent_info(&child_path).unwrap();
        assert_eq!(first_info.run_id.as_deref(), Some(first_run_id.as_str()));
        let first_results = crate::sessions::custom::custom_entries(
            &child_path,
            SUBAGENT_RESULT_CUSTOM_TYPE,
        )
        .unwrap();
        assert_eq!(first_results.len(), 1);
        assert_eq!(first_results[0]["data"]["runId"], json!(first_run_id));

        let second = controller
            .resume(
                parent.clone(),
                &first.session_id,
                StartRequest {
                    profile: String::new(),
                    task: "second task".into(),
                    description: "Second".into(),
                    run_in_background: Some(false),
                    wake_parent: None,
                    model: None,
                    wait_ms: 5_000,
                },
            )
            .await
            .unwrap();
        assert_eq!(second.status, RunStatus::Completed, "{:?}", second.error);
        let second_run_id = second.run_id.clone().expect("second run_id");
        assert_ne!(second_run_id, first_run_id);
        assert_eq!(second.details()["runId"], json!(second_run_id));
        let results = crate::sessions::custom::custom_entries(
            &child_path,
            SUBAGENT_RESULT_CUSTOM_TYPE,
        )
        .unwrap();
        assert_eq!(results.len(), 2);
        assert_eq!(results[0]["data"]["runId"], json!(first_run_id));
        assert_eq!(results[1]["data"]["runId"], json!(second_run_id));
        let latest = read_subagent_info(&child_path).unwrap();
        assert_eq!(latest.run_id.as_deref(), Some(second_run_id.as_str()));
        assert_eq!(latest.status, RunStatus::Completed);
        assert!(latest.result.as_deref().unwrap_or("").contains("second run reply"));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn legacy_subagent_entries_without_run_id_remain_readable() {
        let temp = tempfile::tempdir().unwrap();
        let (registry, parent) = test_registry(&temp, FauxScript::new()).await;
        let path = crate::sessions::create_session_file_with_parent(
            &registry.session_config,
            &parent.cwd,
            Some(&parent.path),
        )
        .unwrap();
        let child_id = crate::sessions::read_header(&path).unwrap().id;
        append_backend_entry(&path, "quickpi").unwrap();
        let status = SubagentStatusData::new("completed").with_relation(
            Some(parent.id.clone()),
            Some("explore".into()),
            Some("Legacy child".into()),
        );
        append_subagent_status(&path, &status).unwrap();
        append_subagent_result(&path, &SubagentResultData::completed("legacy result")).unwrap();
        let info = read_subagent_info(&path).unwrap();
        assert_eq!(info.session_id, child_id);
        assert_eq!(info.run_id, None);
        assert_eq!(info.wake_parent, None);
        assert_eq!(info.status, RunStatus::Completed);
        assert_eq!(info.result.as_deref(), Some("legacy result"));
        // Session projection / relation parsing must keep reading legacy
        // child files that predate runId/wakeParent fields.
        let session_info = crate::sessions::read_session_info(&path).unwrap();
        assert_eq!(
            session_info.parent_session_id.as_deref(),
            Some(parent.id.as_str())
        );
        assert!(matches!(
            session_info.relation,
            Some(crate::sessions::SessionRelation::Subagent {
                ref parent_session_id,
                ref status,
                ..
            }) if parent_session_id == &parent.id && status == "completed"
        ));
        assert_eq!(session_info.subagent_status.as_deref(), Some("completed"));
        let controller = SubagentController::new(&registry);
        let fetched = controller.get(&child_id).unwrap();
        assert_eq!(fetched.status, RunStatus::Completed);
        assert_eq!(fetched.run_id, None);
        assert_eq!(fetched.wake_parent, None);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn concurrent_finish_for_same_run_is_idempotent() {
        let temp = tempfile::tempdir().unwrap();
        let (registry, parent) = test_registry(&temp, FauxScript::new()).await;
        let controller = SubagentController::new(&registry);
        let info = prepare_test_child(&registry, &parent, "run-idempotent", "Desc", "Task").await;
        let path = PathBuf::from(&info.session_path);
        let (_, _) = tokio::join!(
            controller.finish(
                &parent,
                info.clone(),
                RunStatus::Failed,
                None,
                Some("first failure".into()),
            ),
            controller.finish(
                &parent,
                info.clone(),
                RunStatus::Aborted,
                None,
                Some("second abort".into()),
            ),
        );
        let results = crate::sessions::custom::custom_entries(
            &path,
            SUBAGENT_RESULT_CUSTOM_TYPE,
        )
        .unwrap();
        assert_eq!(results.len(), 1, "{results:?}");
        let statuses = crate::sessions::custom::custom_entries(
            &path,
            SUBAGENT_STATUS_CUSTOM_TYPE,
        )
        .unwrap();
        // Initial queued status from prepare + exactly one terminal status.
        assert_eq!(statuses.len(), 2, "{statuses:?}");
        let notifications = crate::sessions::custom::custom_entries(
            &parent.path,
            SUBAGENT_NOTIFICATION_CUSTOM_TYPE,
        )
        .unwrap();
        assert_eq!(notifications.len(), 1);
        let final_info = controller.get(&info.session_id).unwrap();
        assert!(final_info.status.is_terminal());
        assert_eq!(final_info.run_id.as_deref(), Some("run-idempotent"));
        // A later duplicate settlement is a no-op as well.
        controller
            .finish(
                &parent,
                info.clone(),
                RunStatus::Completed,
                Some("should not overwrite".into()),
                None,
            )
            .await;
        let results = crate::sessions::custom::custom_entries(
            &path,
            SUBAGENT_RESULT_CUSTOM_TYPE,
        )
        .unwrap();
        assert_eq!(results.len(), 1);
        let notifications = crate::sessions::custom::custom_entries(
            &parent.path,
            SUBAGENT_NOTIFICATION_CUSTOM_TYPE,
        )
        .unwrap();
        assert_eq!(notifications.len(), 1);
        let after = controller.get(&info.session_id).unwrap();
        assert!(matches!(after.status, RunStatus::Failed | RunStatus::Aborted));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn get_reads_rounded_persisted_terminal_state_without_runs_map() {
        let temp = tempfile::tempdir().unwrap();
        let (registry, parent) = test_registry(&temp, FauxScript::new().with_text("persisted reply")).await;
        let agent_dir = registry
            .session_config
            .sessions_dir
            .parent()
            .unwrap()
            .to_path_buf();
        let controller = SubagentController::new(&registry);
        let info = controller
            .start(parent.clone(), request("general", "persist", "Persist", false))
            .await
            .unwrap();
        assert_eq!(info.status, RunStatus::Completed);
        let fresh = SubagentController::with_agent_dir(&registry, agent_dir);
        let fetched = fresh.get(&info.session_id).unwrap();
        assert_eq!(fetched.status, RunStatus::Completed);
        assert_eq!(fetched.run_id, info.run_id);
        assert!(fetched.result.as_deref().unwrap_or("").contains("persisted reply"));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn children_of_snapshot_validate_parent_and_include_persisted_children() {
        let temp = tempfile::tempdir().unwrap();
        let (registry, parent) = test_registry(
            &temp,
            FauxScript::new()
                .with_text("notified child")
                .with_text("foreign child secret"),
        )
        .await;
        let agent_dir = registry
            .session_config
            .sessions_dir
            .parent()
            .unwrap()
            .to_path_buf();
        let controller = SubagentController::new(&registry);
        let first = controller
            .start(parent.clone(), request("general", "first", "First child", false))
            .await
            .unwrap();
        assert_eq!(first.status, RunStatus::Completed);
        // Persisted child with a header pointing at parent, but with no
        // notification entry in the parent session.
        let manual_path = crate::sessions::create_session_file_with_parent(
            &registry.session_config,
            &parent.cwd,
            Some(&parent.path),
        )
        .unwrap();
        let manual_id = crate::sessions::read_header(&manual_path).unwrap().id;
        append_backend_entry(&manual_path, "quickpi").unwrap();
        append_subagent_status(
            &manual_path,
            &SubagentStatusData::new("completed")
                .with_relation(
                    Some(parent.id.clone()),
                    Some("explore".into()),
                    Some("Manual child".into()),
                )
                .with_run_id(Some("run-manual".into())),
        )
        .unwrap();
        append_subagent_result(
            &manual_path,
            &SubagentResultData::completed("manual result")
                .with_run_id(Some("run-manual".into())),
        )
        .unwrap();

        // Simulate a fresh process: empty in-memory runs map.
        let fresh = SubagentController::with_agent_dir(&registry, agent_dir);
        let children = fresh.children_of(&parent);
        let ids: Vec<&str> = children.iter().map(|info| info.session_id.as_str()).collect();
        assert_eq!(children.len(), 2, "{ids:?}");
        assert!(ids.contains(&first.session_id.as_str()));
        assert!(ids.contains(&manual_id.as_str()));
        for pair in children.windows(2) {
            assert!(
                crate::sessions::parse_iso_ms(&pair[0].created_at)
                    <= crate::sessions::parse_iso_ms(&pair[1].created_at)
            );
        }
        let snapshots = fresh.snapshot(&parent, None).unwrap();
        assert_eq!(snapshots.len(), 2);
        let manual_snapshot = snapshots
            .iter()
            .find(|agent| agent.agent_id == manual_id)
            .unwrap();
        assert_eq!(manual_snapshot.run_id.as_deref(), Some("run-manual"));
        assert_eq!(manual_snapshot.status, "completed");
        assert!(manual_snapshot.terminal);
        let explicit = fresh
            .snapshot(&parent, Some(std::slice::from_ref(&first.session_id)))
            .unwrap();
        assert_eq!(explicit.len(), 1);
        assert_eq!(explicit[0].agent_id, first.session_id);
        assert!(fresh.snapshot(&parent, Some(&[])).unwrap().len() == 2);

        // Foreign and unknown ids are rejected without leaking state.
        let other = registry
            .create_session(
                parent.cwd.to_str().unwrap(),
                None,
                Some("quickpi"),
                Some("off"),
                None,
                Some("Other Parent"),
                None,
            )
            .await
            .unwrap();
        let foreign = controller
            .start(other.clone(), request("general", "other", "Foreign child", false))
            .await
            .unwrap();
        assert_eq!(foreign.status, RunStatus::Completed);
        let missing = vec!["does-not-exist".to_string()];
        let err = fresh.snapshot(&parent, Some(&missing)).unwrap_err();
        assert!(err.to_string().contains("not found"), "{err}");
        let foreign_ids = vec![foreign.session_id.clone()];
        let err = fresh.snapshot(&parent, Some(&foreign_ids)).unwrap_err();
        assert!(err.to_string().contains("belongs to another session"), "{err}");
        assert!(!err.to_string().contains("foreign child secret"));
        let wait_err = fresh
            .wait_subagents(
                &parent,
                Some(&foreign_ids),
                WaitMode::All,
                Duration::from_secs(2),
            )
            .await
            .unwrap_err();
        assert!(wait_err.to_string().contains("belongs to another session"));
        assert!(!wait_err.to_string().contains("foreign child secret"));
        assert_eq!(fresh.children_of(&parent).len(), 2);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn wait_modes_none_empty_and_multiple_snapshots() {
        let temp = tempfile::tempdir().unwrap();
        let (registry, parent) = test_registry(
            &temp,
            FauxScript::new().with_text("alpha").with_text("beta"),
        )
        .await;
        let controller = SubagentController::new(&registry);

        // Empty collection returns immediately for every wait mode.
        for mode in [WaitMode::None, WaitMode::Any, WaitMode::All] {
            let started = Instant::now();
            let outcome = controller
                .wait_subagents(&parent, None, mode, Duration::from_secs(5))
                .await
                .unwrap();
            assert!(outcome.agents.is_empty());
            assert!(!outcome.timed_out);
            assert_eq!(outcome.wait, mode);
            assert!(started.elapsed() < Duration::from_millis(500));
        }

        let a = controller
            .start(parent.clone(), request("general", "task a", "A", true))
            .await
            .unwrap();
        let b = controller
            .start(parent.clone(), request("explore", "task b", "B", true))
            .await
            .unwrap();
        let started = Instant::now();
        let outcome = controller
            .wait_subagents(&parent, None, WaitMode::None, Duration::from_secs(5))
            .await
            .unwrap();
        assert!(started.elapsed() < Duration::from_millis(500));
        assert_eq!(outcome.agents.len(), 2);
        assert!(!outcome.timed_out);
        for agent in &outcome.agents {
            assert!(agent.run_id.as_ref().is_some_and(|id| !id.is_empty()));
            assert!(!agent.status.is_empty());
            assert!(!agent.description.is_empty());
            assert!(!agent.profile.is_empty());
        }
        assert!(outcome
            .agents
            .iter()
            .any(|agent| agent.agent_id == a.session_id));
        assert!(outcome
            .agents
            .iter()
            .any(|agent| agent.agent_id == b.session_id));
        let settled = controller
            .wait_subagents(&parent, None, WaitMode::All, Duration::from_secs(5))
            .await
            .unwrap();
        assert!(!settled.timed_out);
        assert!(settled.agents.iter().all(|agent| agent.terminal));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn wait_any_returns_immediately_with_existing_terminal_and_waits_for_completion() {
        let temp = tempfile::tempdir().unwrap();
        let (registry, parent) = test_registry(
            &temp,
            FauxScript::new()
                .with_text("already done")
                .with_tool_call("bash", json!({"command": "sleep 0.8"}))
                .with_text("slow done"),
        )
        .await;
        let controller = SubagentController::new(&registry);
        let done = controller
            .start(parent.clone(), request("general", "fast", "Fast", false))
            .await
            .unwrap();
        assert_eq!(done.status, RunStatus::Completed);
        let slow = controller
            .start(parent.clone(), request("general", "slow", "Slow", true))
            .await
            .unwrap();

        let started = Instant::now();
        let outcome = controller
            .wait_subagents(&parent, None, WaitMode::Any, Duration::from_secs(3))
            .await
            .unwrap();
        assert!(started.elapsed() < Duration::from_millis(500));
        assert!(!outcome.timed_out);
        let done_snapshot = outcome
            .agents
            .iter()
            .find(|agent| agent.agent_id == done.session_id)
            .unwrap();
        assert!(done_snapshot.terminal);
        assert_eq!(done_snapshot.status, "completed");
        assert!(done_snapshot
            .result
            .as_deref()
            .unwrap_or("")
            .contains("already done"));
        let slow_snapshot = outcome
            .agents
            .iter()
            .find(|agent| agent.agent_id == slow.session_id)
            .unwrap();
        assert!(!slow_snapshot.terminal);

        let settled = controller
            .wait_subagents(&parent, None, WaitMode::All, Duration::from_secs(5))
            .await
            .unwrap();
        assert!(!settled.timed_out);
        assert!(settled.agents.iter().all(|agent| agent.terminal));

        // Waiting for a non-terminal single child with mode=any waits until
        // it reaches terminal.
        let temp2 = tempfile::tempdir().unwrap();
        let (registry2, parent2) = test_registry(
            &temp2,
            FauxScript::new()
                .with_tool_call("bash", json!({"command": "sleep 0.15"}))
                .with_text("finished"),
        )
        .await;
        let controller2 = SubagentController::new(&registry2);
        let child = controller2
            .start(parent2.clone(), request("general", "later", "Later", true))
            .await
            .unwrap();
        let started = Instant::now();
        let outcome = controller2
            .wait_subagents(
                &parent2,
                Some(std::slice::from_ref(&child.session_id)),
                WaitMode::Any,
                Duration::from_secs(3),
            )
            .await
            .unwrap();
        assert!(!outcome.timed_out);
        assert!(outcome.agents[0].terminal);
        assert_eq!(outcome.agents[0].status, "completed");
        assert!(started.elapsed() >= Duration::from_millis(50));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn wait_any_and_all_time_out_with_current_snapshot() {
        let temp = tempfile::tempdir().unwrap();
        let (registry, parent) = test_registry(
            &temp,
            FauxScript::new()
                .with_text("first done")
                .with_tool_call("bash", json!({"command": "sleep 0.25"}))
                .with_text("second done"),
        )
        .await;
        let controller = SubagentController::new(&registry);
        let first = controller
            .start(parent.clone(), request("general", "one", "One", false))
            .await
            .unwrap();
        assert_eq!(first.status, RunStatus::Completed);
        let second = controller
            .start(parent.clone(), request("general", "two", "Two", true))
            .await
            .unwrap();

        let outcome = controller
            .wait_subagents(&parent, None, WaitMode::All, Duration::from_millis(50))
            .await
            .unwrap();
        assert!(outcome.timed_out);
        assert_eq!(outcome.agents.len(), 2);
        let first_snap = outcome
            .agents
            .iter()
            .find(|agent| agent.agent_id == first.session_id)
            .unwrap();
        assert!(first_snap.terminal);
        let second_snap = outcome
            .agents
            .iter()
            .find(|agent| agent.agent_id == second.session_id)
            .unwrap();
        assert!(!second_snap.terminal);

        let settled = controller
            .wait_subagents(&parent, None, WaitMode::All, Duration::from_secs(3))
            .await
            .unwrap();
        assert!(!settled.timed_out);
        assert!(settled.agents.iter().all(|agent| agent.terminal));

        // Mode=any timeout on a non-terminal child returns the same snapshot
        // shape with timed_out=true.
        let temp2 = tempfile::tempdir().unwrap();
        let (registry2, parent2) = test_registry(
            &temp2,
            FauxScript::new()
                .with_tool_call("bash", json!({"command": "sleep 0.25"}))
                .with_text("eventually done"),
        )
        .await;
        let controller2 = SubagentController::new(&registry2);
        let child = controller2
            .start(parent2.clone(), request("general", "wait", "Wait", true))
            .await
            .unwrap();
        let outcome = controller2
            .wait_subagents(
                &parent2,
                Some(std::slice::from_ref(&child.session_id)),
                WaitMode::Any,
                Duration::from_millis(50),
            )
            .await
            .unwrap();
        assert!(outcome.timed_out);
        assert_eq!(outcome.wait, WaitMode::Any);
        assert!(!outcome.agents[0].terminal);
        let settled = controller2
            .wait_subagents(&parent2, None, WaitMode::Any, Duration::from_secs(3))
            .await
            .unwrap();
        assert!(!settled.timed_out);
        assert!(settled.agents[0].terminal);
        assert!(settled.agents[0]
            .result
            .as_deref()
            .unwrap_or("")
            .contains("eventually done"));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn wait_does_not_miss_completion_at_registration_boundary() {
        let temp = tempfile::tempdir().unwrap();
        let (registry, parent) = test_registry(
            &temp,
            FauxScript::new()
                .with_tool_call("bash", json!({"command": "sleep 0.08"}))
                .with_text("boundary done"),
        )
        .await;
        let controller = SubagentController::new(&registry);
        let child = controller
            .start(parent.clone(), request("general", "race", "Race", true))
            .await
            .unwrap();
        // Launch the waiter right around the child's completion.
        tokio::time::sleep(Duration::from_millis(60)).await;
        let outcome = controller
            .wait_subagents(
                &parent,
                Some(std::slice::from_ref(&child.session_id)),
                WaitMode::All,
                Duration::from_secs(2),
            )
            .await
            .unwrap();
        assert!(!outcome.timed_out);
        assert!(outcome.agents[0].terminal);
        assert_eq!(outcome.agents[0].status, "completed");
        assert!(outcome.agents[0]
            .result
            .as_deref()
            .unwrap_or("")
            .contains("boundary done"));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn get_subagent_results_tool_registration_and_contracts() {
        let temp = tempfile::tempdir().unwrap();
        let (registry, parent) = test_registry(&temp, FauxScript::new().with_text("tool child done")).await;
        let controller = SubagentController::new(&registry);
        let child = controller
            .start(parent.clone(), request("general", "tool task", "Tool Child", false))
            .await
            .unwrap();
        assert_eq!(child.status, RunStatus::Completed);

        let failed = prepare_test_child(&registry, &parent, "run-tool-failed", "Failed Child", "fail").await;
        controller
            .finish(
                &parent,
                failed.clone(),
                RunStatus::Failed,
                None,
                Some("boom failure".into()),
            )
            .await;

        let tools = harness_tools(Arc::clone(&controller), &registry, parent.path.clone());
        let names: Vec<String> = tools
            .iter()
            .map(|tool| tool.tool.schema().name.clone())
            .collect();
        for expected in [
            "Agent",
            "get_subagent_result",
            "get_subagent_results",
            "stop_subagent",
            "resume",
        ] {
            assert!(names.iter().any(|name| name == expected), "missing {expected}");
        }
        let batch = tools
            .iter()
            .find(|tool| tool.tool.schema().name == "get_subagent_results")
            .unwrap()
            .tool
            .clone();
        let params = json!({
            "agent_ids": [child.session_id.clone(), failed.session_id.clone()],
            "wait": "none"
        });
        let result = batch
            .execute(
                "call-batch",
                params,
                CancellationToken::new(),
                Arc::new(|_| {}),
            )
            .await
            .unwrap();
        assert_eq!(result.details["wait"], "none");
        assert_eq!(result.details["timed_out"], false);
        let agents = result.details["agents"].as_array().unwrap();
        assert_eq!(agents.len(), 2);
        let completed_snap = agents
            .iter()
            .find(|agent| agent["agent_id"] == child.session_id)
            .unwrap();
        assert_eq!(completed_snap["terminal"], true);
        assert_eq!(completed_snap["status"], "completed");
        assert_eq!(completed_snap["run_id"], json!(child.run_id));
        assert!(completed_snap["result"]
            .as_str()
            .unwrap_or("")
            .contains("tool child done"));
        let failed_snap = agents
            .iter()
            .find(|agent| agent["agent_id"] == failed.session_id)
            .unwrap();
        assert_eq!(failed_snap["terminal"], true);
        assert_eq!(failed_snap["status"], "failed");
        assert!(failed_snap["error"]
            .as_str()
            .unwrap_or("")
            .contains("boom failure"));
        let text = result_text(&result);
        assert!(text.contains(&child.session_id), "{text}");
        assert!(text.contains(&failed.session_id), "{text}");
        assert!(text.contains("completed"), "{text}");
        assert!(text.contains("failed"), "{text}");

        // Omitted ids enumerates all children, including persisted ones.
        let all_result = batch
            .execute(
                "call-all",
                json!({}),
                CancellationToken::new(),
                Arc::new(|_| {}),
            )
            .await
            .unwrap();
        let all_agents = all_result.details["agents"].as_array().unwrap();
        assert_eq!(all_agents.len(), 2);
        assert!(all_agents.iter().any(|agent| agent["agent_id"] == child.session_id));
        assert!(all_agents.iter().any(|agent| agent["agent_id"] == failed.session_id));

        // Invalid wait and malformed agent_ids are tool errors.
        let err = batch
            .execute(
                "call-bad-wait",
                json!({"wait": "later"}),
                CancellationToken::new(),
                Arc::new(|_| {}),
            )
            .await
            .unwrap_err();
        assert!(err.to_string().contains("none, any, all"), "{err}");
        let err = batch
            .execute(
                "call-bad-ids",
                json!({"agent_ids": "not-an-array"}),
                CancellationToken::new(),
                Arc::new(|_| {}),
            )
            .await
            .unwrap_err();
        assert!(err.to_string().contains("array"), "{err}");

        // Legacy single-result tool keeps its contract and uses the same wait
        // primitive internally.
        let single = tools
            .iter()
            .find(|tool| tool.tool.schema().name == "get_subagent_result")
            .unwrap()
            .tool
            .clone();
        let result = single
            .execute(
                "call-single",
                json!({
                    "agent_id": child.session_id,
                    "wait": true,
                    "wait_timeout": 2
                }),
                CancellationToken::new(),
                Arc::new(|_| {}),
            )
            .await
            .unwrap();
        assert_eq!(result.details["sessionId"], child.session_id);
        assert_eq!(result.details["runId"], json!(child.run_id));
        assert!(result_text(&result).contains("tool child done"));

        // Foreign parent cannot query this child via either tool.
        let other = registry
            .create_session(
                parent.cwd.to_str().unwrap(),
                None,
                Some("quickpi"),
                Some("off"),
                None,
                Some("Other"),
                None,
            )
            .await
            .unwrap();
        let other_tools = harness_tools(Arc::clone(&controller), &registry, other.path.clone());
        let other_batch = other_tools
            .iter()
            .find(|tool| tool.tool.schema().name == "get_subagent_results")
            .unwrap()
            .tool
            .clone();
        let err = other_batch
            .execute(
                "call-foreign",
                json!({"agent_ids": [child.session_id.clone()]}),
                CancellationToken::new(),
                Arc::new(|_| {}),
            )
            .await
            .unwrap_err();
        assert!(err.to_string().contains("belongs to another session"), "{err}");
        assert!(!err.to_string().contains("tool child done"));
        let other_single = other_tools
            .iter()
            .find(|tool| tool.tool.schema().name == "get_subagent_result")
            .unwrap()
            .tool
            .clone();
        let err = other_single
            .execute(
                "call-foreign-single",
                json!({"agent_id": child.session_id}),
                CancellationToken::new(),
                Arc::new(|_| {}),
            )
            .await
            .unwrap_err();
        assert!(err.to_string().contains("belongs to another session"), "{err}");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn background_finish_writes_event_with_complete_fields() {
        let temp = tempfile::tempdir().unwrap();
        let (registry, parent) =
            test_registry(&temp, FauxScript::new().with_text("background completed")).await;
        let controller = SubagentController::new(&registry);
        controller.set_wake_enabled(&parent.id, false);
        let started = controller
            .start(
                parent.clone(),
                request("general", "background task", "BG Task", true),
            )
            .await
            .unwrap();
        assert!(started.run_in_background);
        assert_eq!(started.wake_parent, Some(true));
        let settled = wait_child_done(&controller, &parent, &started.session_id).await;
        assert_eq!(settled.status, RunStatus::Completed, "{:?}", settled.error);
        assert!(settled
            .result
            .as_deref()
            .unwrap_or("")
            .contains("background completed"));

        let notifications = crate::sessions::custom::custom_entries(
            &parent.path,
            SUBAGENT_NOTIFICATION_CUSTOM_TYPE,
        )
        .unwrap();
        assert_eq!(notifications.len(), 1, "{notifications:?}");
        let notification = &notifications[0];
        assert_eq!(notification["type"], json!("custom_message"));
        assert_eq!(notification["details"]["childSessionId"], json!(started.session_id));
        assert_eq!(notification["details"]["parentSessionId"], json!(parent.id));
        assert_eq!(notification["details"]["status"], json!("completed"));
        assert_eq!(notification["details"]["profile"], json!("general"));
        assert_eq!(notification["details"]["description"], json!("BG Task"));
        assert!(notification["details"]["result"]
            .as_str()
            .unwrap_or("")
            .contains("background completed"));
        assert_eq!(notification["display"], json!(true));

        let entries = crate::sessions::custom::custom_entries(
            &parent.path,
            SUBAGENT_EVENT_CUSTOM_TYPE,
        )
        .unwrap();
        assert_eq!(entries.len(), 1, "{entries:?}");
        assert_eq!(entries[0]["type"], "custom");
        assert_eq!(entries[0]["customType"], SUBAGENT_EVENT_CUSTOM_TYPE);
        let event: SubagentEventData =
            serde_json::from_value(entries[0]["data"].clone()).unwrap();
        assert_eq!(event.version, 1);
        assert!(event.event_id.starts_with("evt_"), "{}", event.event_id);
        assert_eq!(event.run_id, settled.run_id.clone().unwrap());
        assert_eq!(event.child_session_id, started.session_id);
        assert_eq!(event.parent_session_id, parent.id);
        assert_eq!(event.kind, "terminal");
        assert_eq!(event.status, "completed");
        assert_eq!(event.profile, "general");
        assert_eq!(event.description, "BG Task");
        assert!(event
            .summary
            .as_deref()
            .unwrap_or("")
            .contains("background completed"));
        assert_eq!(event.error, None);
        assert!(!event.created_at.is_empty());
        assert!(event.wake);

        let pending = pending_subagent_events(&parent.path).unwrap();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].event_id, event.event_id);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn duplicate_finish_writes_only_one_event_notification_and_result() {
        let temp = tempfile::tempdir().unwrap();
        let (registry, parent) = test_registry(&temp, FauxScript::new()).await;
        let controller = SubagentController::new(&registry);
        controller.set_wake_enabled(&parent.id, false);
        let mut info =
            prepare_test_child(&registry, &parent, "run-dup-event", "Dup Child", "Task").await;
        info.run_in_background = true;
        info.wake_parent = Some(true);
        let path = PathBuf::from(&info.session_path);
        let first = info.clone();
        let second = info.clone();
        let (_, _) = tokio::join!(
            controller.finish(
                &parent,
                first,
                RunStatus::Failed,
                None,
                Some("first failure".into()),
            ),
            controller.finish(
                &parent,
                second,
                RunStatus::Aborted,
                None,
                Some("second abort".into()),
            ),
        );
        controller
            .finish(
                &parent,
                info.clone(),
                RunStatus::Completed,
                Some("duplicate".into()),
                None,
            )
            .await;
        assert_eq!(
            crate::sessions::custom::custom_entries(&path, SUBAGENT_RESULT_CUSTOM_TYPE)
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            crate::sessions::custom::custom_entries(
                &parent.path,
                SUBAGENT_NOTIFICATION_CUSTOM_TYPE
            )
            .unwrap()
            .len(),
            1
        );
        let events = crate::sessions::custom::custom_entries(
            &parent.path,
            SUBAGENT_EVENT_CUSTOM_TYPE,
        )
        .unwrap();
        assert_eq!(events.len(), 1, "{events:?}");
        assert_eq!(pending_subagent_events(&parent.path).unwrap().len(), 1);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn wake_parent_false_and_foreground_runs_do_not_write_events() {
        let temp = tempfile::tempdir().unwrap();
        let (registry, parent) = test_registry(
            &temp,
            FauxScript::new()
                .with_text("background opt-out done")
                .with_text("foreground done"),
        )
        .await;
        let controller = SubagentController::new(&registry);

        let mut background_request =
            request("general", "background opt-out", "BG Opt Out", true);
        background_request.wake_parent = Some(false);
        let background = controller
            .start(parent.clone(), background_request)
            .await
            .unwrap();
        assert_eq!(background.wake_parent, Some(false));
        let settled = wait_child_done(&controller, &parent, &background.session_id).await;
        assert_eq!(settled.status, RunStatus::Completed, "{:?}", settled.error);
        assert!(settled
            .result
            .as_deref()
            .unwrap_or("")
            .contains("background opt-out done"));
        assert_eq!(
            crate::sessions::custom::custom_entries(
                &parent.path,
                SUBAGENT_NOTIFICATION_CUSTOM_TYPE
            )
            .unwrap()
            .len(),
            1
        );
        assert!(crate::sessions::custom::custom_entries(
            &parent.path,
            SUBAGENT_EVENT_CUSTOM_TYPE
        )
        .unwrap()
        .is_empty());
        assert!(pending_subagent_events(&parent.path).unwrap().is_empty());

        let mut foreground_request = request("general", "foreground", "Foreground", false);
        foreground_request.wake_parent = Some(true);
        let foreground = controller
            .start(parent.clone(), foreground_request)
            .await
            .unwrap();
        assert_eq!(foreground.status, RunStatus::Completed, "{:?}", foreground.error);
        assert_eq!(foreground.wake_parent, Some(false));
        assert_eq!(
            crate::sessions::custom::custom_entries(
                &parent.path,
                SUBAGENT_NOTIFICATION_CUSTOM_TYPE
            )
            .unwrap()
            .len(),
            2
        );
        assert!(crate::sessions::custom::custom_entries(
            &parent.path,
            SUBAGENT_EVENT_CUSTOM_TYPE
        )
        .unwrap()
        .is_empty());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn resume_writes_new_run_and_event_id_while_old_ack_stays_isolated() {
        let temp = tempfile::tempdir().unwrap();
        let (registry, parent) = test_registry(
            &temp,
            FauxScript::new()
                .with_text("first background reply")
                .with_text("second background reply"),
        )
        .await;
        let controller = SubagentController::new(&registry);
        controller.set_wake_enabled(&parent.id, false);
        let first = controller
            .start(
                parent.clone(),
                request("general", "first", "First BG", true),
            )
            .await
            .unwrap();
        let first_settled = wait_child_done(&controller, &parent, &first.session_id).await;
        assert_eq!(first_settled.status, RunStatus::Completed);
        let first_run_id = first_settled.run_id.clone().unwrap();
        let first_events = crate::sessions::custom::custom_entries(
            &parent.path,
            SUBAGENT_EVENT_CUSTOM_TYPE,
        )
        .unwrap();
        assert_eq!(first_events.len(), 1);
        let first_event: SubagentEventData =
            serde_json::from_value(first_events[0]["data"].clone()).unwrap();
        assert_eq!(first_event.run_id, first_run_id);

        let ack = SubagentEventAckData::new(first_event.event_id.clone(), "delivered").unwrap();
        append_subagent_event_ack(&parent.path, &ack).unwrap();
        append_subagent_event_ack(&parent.path, &ack).unwrap();
        assert_eq!(
            crate::sessions::custom::custom_entries(
                &parent.path,
                SUBAGENT_EVENT_ACK_CUSTOM_TYPE
            )
            .unwrap()
            .len(),
            1
        );
        assert_eq!(subagent_event_acks(&parent.path).unwrap().len(), 1);
        assert!(pending_subagent_events(&parent.path).unwrap().is_empty());

        let second = controller
            .resume(
                parent.clone(),
                &first.session_id,
                StartRequest {
                    profile: String::new(),
                    task: "second".into(),
                    description: "Second BG".into(),
                    run_in_background: Some(true),
                    wake_parent: None,
                    model: None,
                    wait_ms: 5_000,
                },
            )
            .await
            .unwrap();
        assert_eq!(second.session_id, first.session_id);
        assert_ne!(second.run_id, first_settled.run_id);
        let second_settled = wait_child_done(&controller, &parent, &first.session_id).await;
        assert_eq!(second_settled.status, RunStatus::Completed);
        assert_eq!(second_settled.run_id, second.run_id);
        assert!(second_settled
            .result
            .as_deref()
            .unwrap_or("")
            .contains("second background reply"));

        let events = crate::sessions::custom::custom_entries(
            &parent.path,
            SUBAGENT_EVENT_CUSTOM_TYPE,
        )
        .unwrap();
        assert_eq!(events.len(), 2);
        let second_event: SubagentEventData =
            serde_json::from_value(events[1]["data"].clone()).unwrap();
        assert_ne!(second_event.event_id, first_event.event_id);
        assert!(second_event.event_id.starts_with("evt_"));
        assert_eq!(second_event.run_id, second.run_id.clone().unwrap());
        assert_eq!(second_event.status, "completed");
        assert!(second_event
            .summary
            .as_deref()
            .unwrap_or("")
            .contains("second background reply"));
        let pending = pending_subagent_events(&parent.path).unwrap();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].event_id, second_event.event_id);
        assert_eq!(subagent_event_acks(&parent.path).unwrap().len(), 1);
        assert_eq!(
            subagent_event_acks(&parent.path).unwrap()[0].event_id,
            first_event.event_id
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn parent_write_failure_does_not_block_child_terminal_state() {
        let temp = tempfile::tempdir().unwrap();
        let (registry, parent) = test_registry(&temp, FauxScript::new()).await;
        let controller = SubagentController::new(&registry);
        let mut info =
            prepare_test_child(&registry, &parent, "run-parent-fail", "Parent Fail", "Task").await;
        info.run_in_background = true;
        info.wake_parent = Some(true);
        // Turn the parent session path into a directory so appending the
        // notification/event fails, while the child session stays writable.
        let parent_path = parent.path.clone();
        std::fs::remove_file(&parent_path).unwrap();
        std::fs::create_dir(&parent_path).unwrap();
        controller
            .finish(
                &parent,
                info.clone(),
                RunStatus::Completed,
                Some("child survived".into()),
                None,
            )
            .await;
        let fetched = controller.get(&info.session_id).unwrap();
        assert_eq!(fetched.status, RunStatus::Completed);
        assert_eq!(fetched.result.as_deref(), Some("child survived"));
        let results = crate::sessions::custom::custom_entries(
            Path::new(&info.session_path),
            SUBAGENT_RESULT_CUSTOM_TYPE,
        )
        .unwrap();
        assert_eq!(results.len(), 1);
        assert_eq!(results[0]["data"]["status"], "completed");
        assert_eq!(results[0]["data"]["result"], "child survived");
    }
    fn context_last_user_text(ctx: &quickpi_ai::types::Context) -> String {
        for message in ctx.messages.iter().rev() {
            if let quickpi_ai::types::Message::User(user) = message {
                return match &user.content {
                    quickpi_ai::types::UserContent::Text(text) => text.clone(),
                    quickpi_ai::types::UserContent::Blocks(blocks) => blocks
                        .iter()
                        .filter_map(|block| match block {
                            quickpi_ai::types::Content::Text(text) => Some(text.text.clone()),
                            _ => None,
                        })
                        .collect::<Vec<_>>()
                        .join("\n"),
                };
            }
        }
        String::new()
    }

    fn text_script<F>(responder: F) -> FauxScript
    where
        F: Fn(&str) -> String + Send + Sync + 'static,
    {
        let responder = Arc::new(responder);
        let step = FauxStep::factory(move |ctx| {
            let prompt = context_last_user_text(ctx);
            faux_assistant_message(
                responder(&prompt),
                quickpi_ai::types::StopReason::Stop,
            )
        });
        let script = FauxScript::new();
        script.append_responses(vec![step; 64]);
        script
    }

    async fn wait_until<F>(timeout: Duration, mut condition: F) -> bool
    where
        F: FnMut() -> bool,
    {
        let deadline = Instant::now() + timeout;
        loop {
            if condition() {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    fn wake_envelope_messages(parent_path: &Path) -> Vec<String> {
        crate::sessions::read_session(parent_path)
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
                    .filter(|text| text.contains(super::super::subagent_wake::SUBAGENT_EVENTS_ENVELOPE_MARKER))
                    .collect()
            })
            .unwrap_or_default()
    }

    async fn wait_for_wake_ack(parent_path: &Path, event_id: &str) -> bool {
        wait_until(Duration::from_secs(5), || {
            subagent_event_acked(parent_path, event_id).unwrap_or(false)
                && wake_envelope_messages(parent_path)
                    .iter()
                    .any(|text| text.contains(event_id))
        })
        .await
    }

    async fn wait_for_queued_wake_envelope(
        runtime: &SessionRuntime,
        timeout: Duration,
    ) -> bool {
        let deadline = Instant::now() + timeout;
        loop {
            let state = runtime.state().await;
            if state["queuedMessages"]["followUp"]
                .as_array()
                .is_some_and(|items| {
                    items.iter().any(|item| {
                        item.as_str().is_some_and(|text| {
                            text.contains("[actforce:subagent-events]")
                        })
                    })
                })
            {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    async fn wait_for_tool_start(
        rx: &mut tokio::sync::broadcast::Receiver<Value>,
        timeout: Duration,
    ) {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            match tokio::time::timeout_at(deadline, rx.recv()).await {
                Ok(Ok(event))
                    if event.get("type").and_then(Value::as_str)
                        == Some("tool_execution_start") =>
                {
                    return;
                }
                Ok(Ok(_)) => continue,
                _ => panic!("tool did not start in time"),
            }
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn idle_parent_background_completion_wakes_with_envelope_and_acks() {
        let temp = tempfile::tempdir().unwrap();
        let script = text_script(|prompt| {
            if prompt.contains("[actforce:subagent-events]") {
                "parent handled wake".to_string()
            } else if prompt.contains("child task") {
                "child summary result".to_string()
            } else {
                "other".to_string()
            }
        });
        let (registry, parent) = test_registry(&temp, script).await;
        let controller = SubagentController::new(&registry);
        let started = controller
            .start(
                parent.clone(),
                request("general", "child task", "Wake child", true),
            )
            .await
            .unwrap();
        let settled = wait_child_done(&controller, &parent, &started.session_id).await;
        assert_eq!(settled.status, RunStatus::Completed, "{:?}", settled.error);

        let events = crate::sessions::custom::custom_entries(
            &parent.path,
            SUBAGENT_EVENT_CUSTOM_TYPE,
        )
        .unwrap();
        assert_eq!(events.len(), 1);
        let event: SubagentEventData = serde_json::from_value(events[0]["data"].clone()).unwrap();
        assert!(wait_for_wake_ack(&parent.path, &event.event_id).await);

        let envelopes = wake_envelope_messages(&parent.path);
        assert_eq!(envelopes.len(), 1, "{envelopes:?}");
        let envelope = &envelopes[0];
        assert!(envelope.contains("[actforce:subagent-events]"));
        assert!(envelope.contains(&event.event_id));
        assert!(envelope.contains(&started.session_id));
        assert!(envelope.contains(&settled.run_id.clone().unwrap()));
        assert!(envelope.contains("status=completed"));
        assert!(envelope.contains("Wake child"));
        assert!(envelope.contains("child summary result"));
        assert!(envelope.contains("get_subagent_results"));

        let acks = subagent_event_acks(&parent.path).unwrap();
        assert_eq!(acks.len(), 1);
        assert_eq!(acks[0].event_id, event.event_id);
        assert_eq!(acks[0].outcome, "delivered");
        assert!(pending_subagent_events(&parent.path).unwrap().is_empty());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn running_parent_gets_follow_up_without_steer_or_second_run() {
        let temp = tempfile::tempdir().unwrap();
        let script = FauxScript::new()
            .with_tool_call("bash", json!({"command": "sleep 1.2"}))
            .with_text("child running done")
            .with_text("parent finished first run")
            .with_text("parent handled wake");
        let (registry, parent) = test_registry(&temp, script).await;
        let controller = SubagentController::new(&registry);
        let mut rx = parent.subscribe_ensured().await.unwrap();
        let parent_for_prompt = parent.clone();
        tokio::spawn(async move {
            let _ = parent_for_prompt
                .send_command(json!({"type": "prompt", "message": "parent hold"}))
                .await;
        });
        wait_for_tool_start(&mut rx, Duration::from_secs(5)).await;

        let started = controller
            .start(
                parent.clone(),
                request("general", "child during run", "Running child", true),
            )
            .await
            .unwrap();
        let settled = wait_child_done(&controller, &parent, &started.session_id).await;
        assert_eq!(settled.status, RunStatus::Completed, "{:?}", settled.error);
        let event: SubagentEventData = serde_json::from_value(
            crate::sessions::custom::custom_entries(&parent.path, SUBAGENT_EVENT_CUSTOM_TYPE)
                .unwrap()[0]["data"]
                .clone(),
        )
        .unwrap();

        let queued = wait_for_queued_wake_envelope(&parent, Duration::from_secs(2)).await;
        assert!(queued, "wake envelope was not queued as followUp");
        let state = parent.state().await;
        assert!(parent.is_running(), "parent should still be in its first run");
        assert!(
            state["queuedMessages"]["steering"]
                .as_array()
                .is_some_and(Vec::is_empty),
            "wake delivery must not steer: {state}"
        );

        assert!(wait_for_wake_ack(&parent.path, &event.event_id).await);
        assert!(wait_until(Duration::from_secs(5), || !parent.is_running()).await);
        let envelopes = wake_envelope_messages(&parent.path);
        assert_eq!(envelopes.len(), 1, "{envelopes:?}");
        assert!(envelopes[0].contains(&event.event_id));
        let acks = subagent_event_acks(&parent.path).unwrap();
        assert_eq!(acks.len(), 1);
        assert_eq!(acks[0].event_id, event.event_id);
        assert_eq!(acks[0].outcome, "delivered");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn two_children_within_debounce_merge_into_one_wake_envelope() {
        let temp = tempfile::tempdir().unwrap();
        let script = text_script(|prompt| {
            if prompt.contains("[actforce:subagent-events]") {
                "parent handled both".to_string()
            } else if prompt.contains("merge task one") {
                "first child result".to_string()
            } else if prompt.contains("merge task two") {
                "second child result".to_string()
            } else {
                "other".to_string()
            }
        });
        let (registry, parent) = test_registry(&temp, script).await;
        let controller = SubagentController::new(&registry);
        let first = controller
            .start(
                parent.clone(),
                request("general", "merge task one", "First merge", true),
            )
            .await
            .unwrap();
        let second = controller
            .start(
                parent.clone(),
                request("general", "merge task two", "Second merge", true),
            )
            .await
            .unwrap();
        let outcome = controller
            .wait_subagents(&parent, None, WaitMode::All, Duration::from_secs(5))
            .await
            .unwrap();
        assert!(outcome.agents.iter().all(|agent| agent.terminal), "{outcome:?}");
        let events: Vec<SubagentEventData> = crate::sessions::custom::custom_entries(
            &parent.path,
            SUBAGENT_EVENT_CUSTOM_TYPE,
        )
        .unwrap()
        .into_iter()
        .map(|entry| serde_json::from_value(entry["data"].clone()).unwrap())
        .collect();
        assert_eq!(events.len(), 2, "{events:?}");
        assert!(wait_for_wake_ack(&parent.path, &events[0].event_id).await);
        assert!(wait_for_wake_ack(&parent.path, &events[1].event_id).await);
        let envelopes = wake_envelope_messages(&parent.path);
        assert_eq!(envelopes.len(), 1, "expected one merged envelope: {envelopes:?}");
        assert!(envelopes[0].contains(&events[0].event_id));
        assert!(envelopes[0].contains(&events[1].event_id));
        assert!(envelopes[0].contains(&first.session_id));
        assert!(envelopes[0].contains(&second.session_id));
        assert_eq!(subagent_event_acks(&parent.path).unwrap().len(), 2);
        assert!(pending_subagent_events(&parent.path).unwrap().is_empty());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn abort_cancels_wake_gate_and_redelivers_same_event_after_manual_prompt() {
        let temp = tempfile::tempdir().unwrap();
        let script = FauxScript::new()
            .with_tool_call("bash", json!({"command": "sleep 2"}))
            .with_text("child abort done")
            .with_text("resume reply")
            .with_text("wake after resume");
        let (registry, parent) = test_registry(&temp, script).await;
        let controller = SubagentController::new(&registry);
        let mut rx = parent.subscribe_ensured().await.unwrap();
        let parent_for_prompt = parent.clone();
        tokio::spawn(async move {
            let _ = parent_for_prompt
                .send_command(json!({"type": "prompt", "message": "hold before abort"}))
                .await;
        });
        wait_for_tool_start(&mut rx, Duration::from_secs(5)).await;

        let started = controller
            .start(
                parent.clone(),
                request("general", "child before abort", "Abort child", true),
            )
            .await
            .unwrap();
        let settled = wait_child_done(&controller, &parent, &started.session_id).await;
        assert_eq!(settled.status, RunStatus::Completed, "{:?}", settled.error);
        let event: SubagentEventData = serde_json::from_value(
            crate::sessions::custom::custom_entries(&parent.path, SUBAGENT_EVENT_CUSTOM_TYPE)
                .unwrap()[0]["data"]
                .clone(),
        )
        .unwrap();

        assert!(
            wait_for_queued_wake_envelope(&parent, Duration::from_secs(2)).await,
            "wake envelope was not queued as followUp"
        );

        let aborted = parent
            .send_command(json!({"type": "abort"}))
            .await
            .unwrap();
        assert_eq!(aborted["aborted"], true);
        assert!(wait_until(Duration::from_secs(3), || !parent.is_running()).await);
        assert!(!controller.wake_enabled(&parent.id));
        assert!(pending_subagent_events(&parent.path)
            .unwrap()
            .iter()
            .any(|pending| pending.event_id == event.event_id));
        assert!(subagent_event_acks(&parent.path)
            .unwrap()
            .iter()
            .all(|ack| ack.event_id != event.event_id));
        assert!(wake_envelope_messages(&parent.path).is_empty());

        // An explicit manual prompt re-opens the gate and resumes pending
        // events with the same event_id.
        parent
            .send_command(json!({"type": "prompt", "message": "resume manually"}))
            .await
            .unwrap();
        assert!(controller.wake_enabled(&parent.id));
        assert!(wait_for_wake_ack(&parent.path, &event.event_id).await);
        let envelopes = wake_envelope_messages(&parent.path);
        assert_eq!(envelopes.len(), 1, "{envelopes:?}");
        assert!(envelopes[0].contains(&event.event_id));
        let acks = subagent_event_acks(&parent.path).unwrap();
        assert_eq!(acks.len(), 1);
        assert_eq!(acks[0].event_id, event.event_id);
        assert_eq!(acks[0].outcome, "delivered");
        assert!(pending_subagent_events(&parent.path).unwrap().is_empty());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn clear_queue_drops_unpersisted_envelope_then_redelivers_when_idle() {
        let temp = tempfile::tempdir().unwrap();
        let script = FauxScript::new()
            .with_tool_call("bash", json!({"command": "sleep 1.0"}))
            .with_text("child clear done")
            .with_text("parent finished first run")
            .with_text("wake after clear");
        let (registry, parent) = test_registry(&temp, script).await;
        let controller = SubagentController::new(&registry);
        let mut rx = parent.subscribe_ensured().await.unwrap();
        let parent_for_prompt = parent.clone();
        tokio::spawn(async move {
            let _ = parent_for_prompt
                .send_command(json!({"type": "prompt", "message": "hold before clear"}))
                .await;
        });
        wait_for_tool_start(&mut rx, Duration::from_secs(5)).await;

        let started = controller
            .start(
                parent.clone(),
                request("general", "child before clear", "Clear child", true),
            )
            .await
            .unwrap();
        let settled = wait_child_done(&controller, &parent, &started.session_id).await;
        assert_eq!(settled.status, RunStatus::Completed, "{:?}", settled.error);
        let event: SubagentEventData = serde_json::from_value(
            crate::sessions::custom::custom_entries(&parent.path, SUBAGENT_EVENT_CUSTOM_TYPE)
                .unwrap()[0]["data"]
                .clone(),
        )
        .unwrap();

        assert!(
            wait_for_queued_wake_envelope(&parent, Duration::from_secs(2)).await,
            "wake envelope was not queued as followUp"
        );
        let cleared = parent
            .send_command(json!({"type": "clearQueue"}))
            .await
            .unwrap();
        assert!(
            cleared["followUp"]
                .as_array()
                .is_some_and(|items| items.iter().any(|item| {
                    item.as_str()
                        .is_some_and(|text| text.contains("[actforce:subagent-events]"))
                })),
            "{cleared}"
        );
        assert!(controller.wake_enabled(&parent.id));
        assert!(pending_subagent_events(&parent.path)
            .unwrap()
            .iter()
            .any(|pending| pending.event_id == event.event_id));
        assert!(subagent_event_acks(&parent.path)
            .unwrap()
            .iter()
            .all(|ack| ack.event_id != event.event_id));

        // Once the parent finishes its current run and becomes idle, the
        // pending event is delivered again with the same event_id.
        assert!(wait_for_wake_ack(&parent.path, &event.event_id).await);
        assert!(wait_until(Duration::from_secs(5), || !parent.is_running()).await);
        let envelopes = wake_envelope_messages(&parent.path);
        assert_eq!(envelopes.len(), 1, "{envelopes:?}");
        assert!(envelopes[0].contains(&event.event_id));
        assert!(pending_subagent_events(&parent.path).unwrap().is_empty());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn wake_gate_off_keeps_events_pending_and_schema_exposes_wake_parent() {
        let temp = tempfile::tempdir().unwrap();
        let script = text_script(|prompt| {
            if prompt.contains("[actforce:subagent-events]") {
                "gate resumed wake".to_string()
            } else if prompt.contains("gate child task") {
                "gate child result".to_string()
            } else {
                "other".to_string()
            }
        });
        let (registry, parent) = test_registry(&temp, script).await;
        let controller = SubagentController::new(&registry);

        let tools = harness_tools(Arc::clone(&controller), &registry, parent.path.clone());
        let agent = tools
            .iter()
            .find(|tool| tool.tool.schema().name == "Agent")
            .unwrap();
        let agent_props = agent.tool.schema().parameters.as_value()["properties"]
            .as_object()
            .unwrap();
        assert!(agent_props.contains_key("wake_parent"));
        let resume = tools
            .iter()
            .find(|tool| tool.tool.schema().name == "resume")
            .unwrap();
        let resume_props = resume.tool.schema().parameters.as_value()["properties"]
            .as_object()
            .unwrap();
        assert!(resume_props.contains_key("wake_parent"));
        let parsed = request_from_params(
            &json!({"prompt": "x", "run_in_background": true, "wake_parent": false}),
            "general",
        );
        assert_eq!(parsed.wake_parent, Some(false));

        controller.set_wake_enabled(&parent.id, false);
        assert!(!controller.wake_enabled(&parent.id));
        let started = controller
            .start(
                parent.clone(),
                request("general", "gate child task", "Gate child", true),
            )
            .await
            .unwrap();
        let settled = wait_child_done(&controller, &parent, &started.session_id).await;
        assert_eq!(settled.status, RunStatus::Completed, "{:?}", settled.error);
        tokio::time::sleep(Duration::from_millis(320)).await;
        assert!(wake_envelope_messages(&parent.path).is_empty());
        assert!(pending_subagent_events(&parent.path).unwrap().len() == 1);
        let snapshot = controller.snapshot(&parent, None).unwrap();
        assert_eq!(snapshot.len(), 1);
        assert_eq!(snapshot[0].status, "completed");
        assert!(snapshot[0]
            .result
            .as_deref()
            .unwrap_or("")
            .contains("gate child result"));

        controller.set_wake_enabled(&parent.id, true);
        let event_id = pending_subagent_events(&parent.path).unwrap()[0].event_id.clone();
        assert!(wait_for_wake_ack(&parent.path, &event_id).await);
        assert_eq!(wake_envelope_messages(&parent.path).len(), 1);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn reopening_parent_replays_pending_only_and_skips_acked_events() {
        let temp = tempfile::tempdir().unwrap();
        let script = text_script(|prompt| {
            if prompt.contains("[actforce:subagent-events]") {
                "reopened wake handled".to_string()
            } else if prompt.contains("restart one") {
                "restart first result".to_string()
            } else if prompt.contains("restart two") {
                "restart second result".to_string()
            } else {
                "other".to_string()
            }
        });
        let (registry, parent) = test_registry(&temp, script).await;
        let controller = SubagentController::new(&registry);
        controller.set_wake_enabled(&parent.id, false);
        let first = controller
            .start(
                parent.clone(),
                request("general", "restart one", "Restart One", true),
            )
            .await
            .unwrap();
        let second = controller
            .start(
                parent.clone(),
                request("general", "restart two", "Restart Two", true),
            )
            .await
            .unwrap();
        let outcome = controller
            .wait_subagents(&parent, None, WaitMode::All, Duration::from_secs(5))
            .await
            .unwrap();
        assert!(outcome.agents.iter().all(|agent| agent.terminal), "{outcome:?}");
        let _ = (first.session_id, second.session_id);
        let events: Vec<SubagentEventData> = crate::sessions::custom::custom_entries(
            &parent.path,
            SUBAGENT_EVENT_CUSTOM_TYPE,
        )
        .unwrap()
        .into_iter()
        .map(|entry| serde_json::from_value(entry["data"].clone()).unwrap())
        .collect();
        assert_eq!(events.len(), 2, "{events:?}");
        let acked = &events[0];
        let pending = &events[1];
        append_subagent_event_ack(
            &parent.path,
            &SubagentEventAckData::new(acked.event_id.clone(), "delivered").unwrap(),
        )
        .unwrap();
        registry.remove(&parent.id);

        let registry2 = AgentRegistry::new(
            registry.session_config.clone(),
            test_pool().await,
            Vec::new(),
        );
        let model = quickpi_ai::Model::new(
            "faux-1",
            "Faux",
            Api::Faux,
            "faux",
            "http://localhost:0",
        );
        let provider = FauxProvider::with_models(
            text_script(|prompt| {
                if prompt.contains("[actforce:subagent-events]") {
                    "reopened wake handled".to_string()
                } else {
                    "other".to_string()
                }
            }),
            vec![model.clone()],
        );
        registry2.set_model_override(model, vec![provider]);
        let reopened = registry2.open_by_id(&parent.id).unwrap();
        let controller2 = SubagentController::new(&registry2);
        assert!(wait_for_wake_ack(&reopened.path, &pending.event_id).await);
        let envelopes = wake_envelope_messages(&reopened.path);
        assert_eq!(envelopes.len(), 1, "{envelopes:?}");
        assert!(envelopes[0].contains(&pending.event_id));
        assert!(!envelopes[0].contains(&acked.event_id));
        assert!(subagent_event_acked(&reopened.path, &acked.event_id).unwrap());
        assert!(subagent_event_acked(&reopened.path, &pending.event_id).unwrap());
        assert!(pending_subagent_events(&reopened.path).unwrap().is_empty());
        let _ = controller2;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn no_live_parent_runtime_leaves_event_pending_without_panic() {
        let temp = tempfile::tempdir().unwrap();
        let (registry, parent) = test_registry(&temp, FauxScript::new()).await;
        let controller = SubagentController::new(&registry);
        let mut info =
            prepare_test_child(&registry, &parent, "run-no-live", "No Live", "Task").await;
        info.run_in_background = true;
        info.wake_parent = Some(true);
        registry.remove(&parent.id);
        controller
            .finish(
                &parent,
                info.clone(),
                RunStatus::Completed,
                Some("child survived no parent".into()),
                None,
            )
            .await;
        let fetched = controller.get(&info.session_id).unwrap();
        assert_eq!(fetched.status, RunStatus::Completed);
        assert_eq!(fetched.result.as_deref(), Some("child survived no parent"));
        let pending = pending_subagent_events(&parent.path).unwrap();
        assert_eq!(pending.len(), 1);
        assert!(wake_envelope_messages(&parent.path).is_empty());
        // Scanning by id without a live runtime must not panic or run anything.
        controller.scan_pending_wakes_for_parent_id(&parent.id);
        tokio::time::sleep(Duration::from_millis(260)).await;
        assert_eq!(pending_subagent_events(&parent.path).unwrap().len(), 1);
        assert!(wake_envelope_messages(&parent.path).is_empty());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn pending_event_queue_overflow_drops_oldest_with_overflow_ack() {
        let temp = tempfile::tempdir().unwrap();
        let (registry, parent) = test_registry(&temp, FauxScript::new()).await;
        let controller = SubagentController::new(&registry);
        let total = super::super::subagent_wake::MAX_PENDING_SUBAGENT_EVENTS + 3;
        for index in 0..total {
            let event = SubagentEventData {
                version: 1,
                event_id: format!("evt_overflow_{index:04}"),
                run_id: format!("run-{index}"),
                child_session_id: format!("child-{index}"),
                parent_session_id: parent.id.clone(),
                kind: "terminal".into(),
                status: "completed".into(),
                profile: "general".into(),
                description: "Overflow".into(),
                summary: Some("bounded".into()),
                error: None,
                created_at: now_iso(),
                wake: true,
            };
            append_subagent_event(&parent.path, &event).unwrap();
        }
        let dropped = controller
            .wake_dispatcher()
            .enforce_pending_queue_limit(&parent.id, &parent.path);
        assert_eq!(dropped, 3);
        let pending = pending_subagent_events(&parent.path).unwrap();
        assert_eq!(
            pending.len(),
            super::super::subagent_wake::MAX_PENDING_SUBAGENT_EVENTS
        );
        assert_eq!(pending[0].event_id, "evt_overflow_0003");
        let acks = subagent_event_acks(&parent.path).unwrap();
        assert_eq!(acks.len(), 3);
        for index in 0..3 {
            let ack = acks
                .iter()
                .find(|ack| ack.event_id == format!("evt_overflow_{index:04}"))
                .unwrap();
            assert_eq!(ack.outcome, "overflow");
        }
        assert!(acks
            .iter()
            .all(|ack| ack.event_id != "evt_overflow_0003"));
    }

}
