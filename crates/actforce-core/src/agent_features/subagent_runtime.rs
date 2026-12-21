//! Subagent runtime and QuickPI `Agent` tools.
//!
//! Ported in spirit from Pi Star's `subagent_runtime.rs` (Apache-2.0) and
//! adapted to ActForce's `AgentRegistry` / `SessionRuntime` and v3 session
//! files. Each subagent is a real child v3 session with `parentSession` in its
//! header; status and result are persisted in the child as
//! `actforce:subagent-status` / `actforce:subagent-result` custom entries.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use anyhow::{anyhow, Result};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::Semaphore;
use tokio_util::sync::CancellationToken;

use quickpi_agent::agent_tool::AgentTool;
use quickpi_agent::error::AgentError;
use quickpi_agent::types::{AgentToolResult, TextContentOrImage, ToolResultPartial};
use quickpi_ai::types::{Schema, TextContent, Tool};
use quickpi_harness::types::HarnessTool;

use crate::agent_runtime::{AgentRegistry, SessionRuntime};
use crate::sessions::custom::{
    append_backend_entry, append_custom_chain, append_subagent_notification,
    append_subagent_result, append_subagent_status, normalize_subagent_status,
    SubagentNotificationData, SubagentResultData, SubagentStatusData,
    SUBAGENT_META_CUSTOM_TYPE, SUBAGENT_RESULT_CUSTOM_TYPE,
    SUBAGENT_STATUS_CUSTOM_TYPE,
};
use crate::sessions::repo_ops::{
    append_model_change, append_session_info, append_thinking_level_change, resolve_session_settings,
};
use crate::sessions::{read_session, ToolSelection};

use super::subagents::{self, SubagentProfile};
use super::WRITE_CAPABLE_TOOLS;

pub const DEFAULT_WAIT_MS: u64 = 30 * 60 * 1000;
pub const SUBAGENT_STOP_WAIT_MS: u64 = 60 * 1000;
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
            model: None,
            wait_ms: DEFAULT_WAIT_MS,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunInfo {
    pub session_id: String,
    pub session_path: String,
    pub parent_session_id: String,
    pub profile: String,
    pub description: String,
    pub task: String,
    pub status: RunStatus,
    pub run_in_background: bool,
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
            "parentSessionId": self.parent_session_id,
            "profile": self.profile,
            "description": self.description,
            "status": self.status.as_str(),
            "runInBackground": self.run_in_background,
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
        Arc::new(Self {
            registry: Arc::downgrade(registry),
            agent_dir,
            runs: Mutex::new(HashMap::new()),
            semaphore: Arc::new(Semaphore::new(limit)),
        })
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

    /// Live or persisted run info by child session id.
    pub fn get(&self, id: &str) -> Option<RunInfo> {
        let live = { self.runs.lock().get(id).map(|run| run.info.clone()) };
        if let Some(run) = live {
            return Some(run);
        }
        let path = self.child_path(id).ok()?;
        let mut info = read_subagent_info(&path)?;
        if !info.status.is_terminal() {
                let live = self
                .registry()
                .ok()
                .and_then(|registry| registry.get(id))
                .map(|runtime| runtime.is_running())
                .unwrap_or(false);
                if !live {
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
        let max_turns = profile.max_turns;
        let (model_row_id, path) = prepare_child_entries(
            &self.registry()?.session_config,
            &parent,
            &profile,
            &parent_settings,
            &description,
            &task,
            run_in_background,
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
                    &SubagentStatusData::new("failed").with_relation(
                        Some(parent.id.clone()),
                        Some(profile.name.clone()),
                        Some(description.clone()),
                    ),
                );
                let _ = append_subagent_result(&path, &SubagentResultData::failed(error.message.clone()));
                return Err(anyhow!("could not apply profile model: {}", error.message));
            }
        }
        let info = RunInfo {
            session_id: child_id,
            session_path: path.to_string_lossy().into_owned(),
            parent_session_id: parent.id.clone(),
            profile: profile.name.clone(),
            description,
            task: task.clone(),
            status: RunStatus::Queued,
            run_in_background,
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
        task_handle: tokio::task::JoinHandle<()>,
    ) -> RunInfo {
        let deadline = Instant::now() + Duration::from_millis(wait_ms);
        loop {
            let current = {
                self.runs
                    .lock()
                    .get(id)
                    .map(|run| run.info.clone())
            };
            let current = current.or_else(|| self.get(id));
            if let Some(current) = current {
                if current.status.is_terminal() {
                    let _ = task_handle;
                    return current;
                }
            }
            if task_handle.is_finished() {
                if let Some(current) = self.get(id) {
                    return current;
                }
            }
            if Instant::now() >= deadline {
                return self.get(id).unwrap_or_else(|| RunInfo {
                    session_id: id.to_string(),
                    session_path: String::new(),
                    parent_session_id: String::new(),
                    profile: String::new(),
                    description: String::new(),
                    task: String::new(),
                    status: RunStatus::Running,
                    run_in_background: false,
                    created_at: now_iso(),
                    completed_at: None,
                    result: None,
                    error: None,
                });
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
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
        let child = match self.runs.lock().get(&info.session_id) {
            Some(run) => run.runtime.clone(),
            None => {
                self.end_subagent_run_for(&info.parent_session_id);
                return;
            }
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
        parent: &Arc<SessionRuntime>,
        mut info: RunInfo,
        status: RunStatus,
        result: Option<String>,
        error: Option<String>,
    ) {
        info.status = status;
        info.completed_at = Some(now_iso());
        info.result = result;
        info.error = error;
        let path = PathBuf::from(&info.session_path);
        let parent_path = parent.path.clone();
        let parent_id = parent.id.clone();
        let profile = info.profile.clone();
        let description = info.description.clone();
        let terminal = info.clone();
        let _ = tokio::task::spawn_blocking(move || -> Result<()> {
            let status_data = SubagentStatusData::new(terminal.status.as_str()).with_relation(
                Some(parent_id.clone()),
                Some(profile),
                Some(description),
            );
            let result_data = SubagentResultData {
                version: 1,
                status: terminal.status.as_str().to_string(),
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
            let notification = SubagentNotificationData {
                version: 1,
                child_session_id: terminal.session_id.clone(),
                parent_session_id: Some(parent_id),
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
                    parent = %parent_path.display(),
                    child = %terminal.session_id,
                    "failed to append subagent completion notification"
                );
            }
            Ok(())
        })
        .await;
        self.update(&info);
        self.runs.lock().remove(&info.session_id);
        self.end_subagent_run_for(&info.parent_session_id);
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
        let runtime = match self.runs.lock().get(id) {
            Some(run) => {
                run.stopped.store(true, Ordering::SeqCst);
                run.runtime.clone()
            }
            None => self.registry()?.open(&path)?,
        };
        let _ = runtime
            .send_command(json!({"type": "abort"}))
            .await;
        runtime.abort_sync();
        let has_task = self.runs.lock().contains_key(id);
        if !has_task {
            // A persisted status left over from a previous process: settle it
            // now so stale "running" entries become terminal.
            let mut info = info;
            info.status = RunStatus::Aborted;
            info.completed_at = Some(now_iso());
            info.error = Some("stopped".into());
            let result_data = SubagentResultData {
                version: 1,
                status: "aborted".into(),
                result: None,
                error: Some("stopped".into()),
                completed_at: info.completed_at.clone(),
            };
            let status_data = SubagentStatusData::new("aborted").with_relation(
                Some(parent.id.clone()),
                Some(info.profile.clone()),
                Some(info.description.clone()),
            );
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
            return Ok(info);
        }
        let deadline = Instant::now() + Duration::from_millis(SUBAGENT_STOP_WAIT_MS);
        loop {
            if self.runs.lock().get(id).is_none() {
                break;
            }
            if Instant::now() >= deadline {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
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
        let info = RunInfo {
            session_id: child_id.clone(),
            session_path: path.to_string_lossy().into_owned(),
            parent_session_id: parent.id.clone(),
            profile: profile.name.clone(),
            description,
            task: task.clone(),
            status: RunStatus::Queued,
            run_in_background,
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

/// Create the child session and write its initial entries. Returns
/// `(optional model row id command, child session path)`.
async fn prepare_child_entries(
    session_config: &crate::sessions::SessionConfig,
    parent: &SessionRuntime,
    profile: &SubagentProfile,
    parent_settings: &crate::sessions::SessionSettings,
    description: &str,
    task: &str,
    run_in_background: bool,
) -> Result<(Option<String>, PathBuf)> {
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
    tokio::task::spawn_blocking(move || -> Result<(Option<String>, PathBuf)> {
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
            "createdAt": now_iso(),
        });
        let status = serde_json::to_value(
            SubagentStatusData::new("queued").with_relation(
                Some(parent_id),
                Some(profile.name.clone()),
                Some(description.clone()),
            ),
        )?;
        append_custom_chain(
            &path,
            vec![
                (SUBAGENT_META_CUSTOM_TYPE, meta),
                (SUBAGENT_STATUS_CUSTOM_TYPE, status),
            ],
        )?;
        append_session_info(&path, &description)?;
        Ok((model_row_id, path))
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
    let data = SubagentStatusData::new(status.as_str()).with_relation(
        Some(info.parent_session_id.clone()),
        Some(info.profile.clone()),
        Some(info.description.clone()),
    );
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
    let mut created_at = header.timestamp.clone();
    let mut status: Option<String> = None;
    let mut result_status: Option<String> = None;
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
                if let Some(value) = data.and_then(|data| data.get("status")).and_then(Value::as_str) {
                    status = Some(value.to_string());
                }
                capture_relation(data, &mut profile, &mut description);
            }
            Some(
                "actforce:subagent-result" | "pi-star:subagent-result" | "pi-web:subagent-result",
            ) => {
                saw_custom = true;
                if let Some(value) = data.and_then(|data| data.get("status")).and_then(Value::as_str) {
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
        session_path: path.to_string_lossy().into_owned(),
        parent_session_id,
        profile,
        description,
        task,
        status,
        run_in_background,
        created_at,
        completed_at,
        result,
        error,
    })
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
    let model = tool_param(params, &["model"])
        .and_then(Value::as_str)
        .map(str::to_owned);
    StartRequest {
        profile,
        task,
        description,
        run_in_background,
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
        let deadline = Instant::now() + Duration::from_millis(wait_timeout_ms(&params).max(1));
        let info = loop {
            let info = self
                .base
                .controller
                .get_for_parent(&parent, &id)
                .map_err(|error| AgentError::tool(error.to_string()))?;
            if info.status.is_terminal() || !wait || Instant::now() >= deadline {
                break info;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        };
        let text = info.final_text();
        if info.status == RunStatus::Failed {
            return Err(AgentError::tool(text));
        }
        Ok(text_result(text, info.details()))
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

/// Build the `Agent`, `get_subagent_result`, `stop_subagent` and `resume`
/// harness tools bound to one parent session file.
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
    use crate::sessions::custom::SUBAGENT_NOTIFICATION_CUSTOM_TYPE;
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
}
