//! AgentCore compatibility adapter.
//!
//! Keeps the in-house skill/step engine usable while writing the same v3
//! session entries and emitting the same structured wire events as QuickPI.
//! Steps become `process_update`/`process_end` events and `actforce:process`
//! custom messages at the end of each step.
//!
//! This adapter is intentionally legacy/limited: it supports prompt, abort,
//! model, thinking, tool-selection, session-name, state, branch and fork
//! commands. Commands outside that surface return an explicit
//! `unsupported_command` error rather than faking success.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use agent_core::{ChatEvent, ChatLoopManager, ChatScope, LLMConfig};
use parking_lot::Mutex;
use serde_json::{json, Value};
use tokio::sync::broadcast;

use crate::sessions::codec::{
    append_lines, message_to_v3, new_entry, read_session,
};
use crate::sessions::custom::{append_custom_message_entry, append_process_entry, ProcessStatusData};
use crate::sessions::repo_ops::{
    append_model_change, append_session_info, append_thinking_level_change,
    compute_context_usage, resolve_session_settings, DEFAULT_CONTEXT_WINDOW,
};
use crate::sessions::custom::{append_tool_selection_entry, ToolSelection};

use super::{AgentRegistry, RuntimeError};

pub struct AgentCoreBackend {
    registry: Arc<AgentRegistry>,
    path: PathBuf,
    cwd: PathBuf,
    id: String,
    loop_manager: Arc<ChatLoopManager>,
    events: broadcast::Sender<Value>,
    running: Arc<AtomicBool>,
    current_abort: Mutex<Option<Arc<tokio::sync::Notify>>>,
}

impl AgentCoreBackend {
    pub fn new(
        registry: Arc<AgentRegistry>,
        path: PathBuf,
        cwd: PathBuf,
    ) -> Result<Self, RuntimeError> {
        let id = crate::sessions::codec::read_header(&path)
            .map_err(|error| RuntimeError::not_found(error.to_string()))?
            .id;
        let loop_manager = Arc::new(ChatLoopManager::new(30 * 60, 60, Some(1)));
        let (events, _) = broadcast::channel(1024);
        Ok(Self {
            registry,
            path,
            cwd,
            id,
            loop_manager,
            events,
            running: Arc::new(AtomicBool::new(false)),
            current_abort: Mutex::new(None),
        })
    }

    pub fn is_running(&self) -> bool {
        self.running.load(Ordering::SeqCst)
    }

    pub fn abort_sync(&self) {
        if let Some(notify) = self.current_abort.lock().take() {
            notify.notify_waiters();
        }
        self.running.store(false, Ordering::SeqCst);
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Value> {
        self.events.subscribe()
    }

    pub fn emit(&self, event: Value) {
        let _ = self.events.send(event);
    }

    pub fn state(&self) -> Value {
        let session_file = read_session(&self.path).ok();
        let entries = session_file
            .as_ref()
            .map(|session| session.entries.clone())
            .unwrap_or_default();
        let leaf = session_file.as_ref().and_then(|session| session.leaf_id());
        let settings = resolve_session_settings(&entries, leaf.as_deref());
        let context_usage = compute_context_usage(
            &entries,
            leaf.as_deref(),
            Some(DEFAULT_CONTEXT_WINDOW),
        );
        let active_tools = settings
            .tool_selection
            .as_ref()
            .map(|selection| selection.tools.clone())
            .unwrap_or_default();
        json!({
            "backend": "agentcore",
            "running": self.is_running(),
            "sessionId": self.id,
            "sessionFile": self.path.to_string_lossy(),
            "sessionName": crate::sessions::session_title(&entries),
            "model": settings.model.map(|m| json!({"provider": m.provider, "id": m.model_id, "modelId": m.model_id, "fallback": false})),
            "modelFallback": false,
            "thinkingLevel": settings.thinking_level,
            "isStreaming": self.is_running(),
            "isCompacting": false,
            "queuedMessages": {"steering": [], "followUp": []},
            "parkedMessages": [],
            "autoCompaction": settings.auto_compaction,
            "activeTools": active_tools,
            "toolSelection": settings.tool_selection,
            "contextUsage": context_usage,
        })
    }

    pub fn system_prompt(&self) -> Value {
        json!({
            "sessionId": self.id,
            "systemPrompt": "",
            "contextFiles": [],
        })
    }

    pub async fn send_command(&self, command: Value) -> Result<Value, RuntimeError> {
        let kind = command.get("type").and_then(Value::as_str).unwrap_or("");
        match kind {
            "prompt" => self.start_prompt(&command).await,
            "abort" => {
                self.abort_sync();
                Ok(json!({"aborted": true}))
            }
            "steer" | "followUp" => {
                // Legacy adapter has no queue/steering support.
                Err(RuntimeError::unsupported_command(kind, "agentcore"))
            }
            "setModel" => {
                if self.is_running() {
                    return Err(RuntimeError::busy("cannot change model while running"));
                }
                let row_id = command
                    .get("llm_model_id")
                    .or_else(|| command.get("modelRowId"))
                    .and_then(Value::as_str)
                    .ok_or_else(|| RuntimeError::bad_request("invalid_argument", "llm_model_id is required"))?;
                let selection = crate::llm::resolve_model_choice(&self.registry.db_pool, Some(row_id))
                    .await
                    .map_err(|error| RuntimeError::unavailable(error.to_string()))?;
                append_model_change(
                    &self.path,
                    &selection.model.provider_id,
                    &selection.model.model_id,
                )
                .map_err(RuntimeError::from)?;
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
                let level = command
                    .get("thinking_level")
                    .and_then(Value::as_str)
                    .ok_or_else(|| RuntimeError::bad_request("invalid_argument", "thinking_level is required"))?;
                append_thinking_level_change(&self.path, level).map_err(RuntimeError::from)?;
                Ok(json!({"thinking_level": level}))
            }
            "setTools" => {
                let tools: Vec<String> = command
                    .get("tool_names")
                    .and_then(Value::as_array)
                    .map(|items| items.iter().filter_map(Value::as_str).map(str::to_owned).collect())
                    .unwrap_or_default();
                let selection = ToolSelection {
                    preset: command.get("preset").and_then(Value::as_str).map(str::to_owned),
                    tools: tools.clone(),
                };
                append_tool_selection_entry(&self.path, &selection).map_err(RuntimeError::from)?;
                Ok(json!({"tools": tools, "active": tools, "preset": selection.preset}))
            }
            "setSessionName" => {
                let name = command
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim();
                if name.is_empty() {
                    return Err(RuntimeError::bad_request("invalid_argument", "name is required"));
                }
                append_session_info(&self.path, name).map_err(RuntimeError::from)?;
                Ok(json!({"name": name}))
            }
            "navigateTree" | "setLeaf" => {
                if self.is_running() {
                    return Err(RuntimeError::busy("cannot switch branch while running"));
                }
                let target = command
                    .get("leafId")
                    .or_else(|| command.get("entryId"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                    .ok_or_else(|| RuntimeError::bad_request("invalid_argument", "leafId is required"))?
                    .to_string();
                let session = read_session(&self.path)
                    .map_err(|error| RuntimeError::internal(error.to_string()))?;
                if !session.entries.iter().any(|entry| {
                    crate::sessions::entry_id(entry).as_deref() == Some(target.as_str())
                }) {
                    return Err(RuntimeError::new(
                        404,
                        "entry_not_found",
                        format!("Branch entry not found: {target}"),
                    ));
                }
                crate::sessions::append_leaf_pointer(&self.path, Some(&target))
                    .map_err(RuntimeError::from)?;
                Ok(json!({"ok": true, "leafId": target}))
            }
            "forkBranch" | "clone" => {
                if self.is_running() {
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
                    &self.registry.session_config,
                    &self.path,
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
            "getState" => Ok(self.state()),
            "getTools" => Err(RuntimeError::unsupported_command("getTools", "agentcore")),
            "compact" | "abortCompaction" | "setAutoCompaction" | "clearQueue" => {
                Err(RuntimeError::unsupported_command(kind, "agentcore"))
            }
            "setBackend" => Err(RuntimeError::internal(
                "setBackend must be handled by the session runtime",
            )),
            other => Err(RuntimeError::bad_request(
                "invalid_command",
                format!("unknown command: {other}"),
            )),
        }
    }

    fn append_message(&self, message: &agent_core::ChatEvent, role: &str, text: &str) -> Result<String, RuntimeError> {
        let _ = message;
        let session = read_session(&self.path).map_err(|error| RuntimeError::internal(error.to_string()))?;
        let parent = session.leaf_id();
        let agent_message = match role {
            "user" => quickpi_agent::message::AgentMessage::User(quickpi_ai::types::UserMessage {
                role: quickpi_ai::types::UserRole,
                content: quickpi_ai::types::UserContent::Text(text.to_string()),
                timestamp: chrono::Utc::now().timestamp_millis(),
            }),
            _ => crate::sessions::codec::plain_assistant_message(
                "agentcore",
                "agentcore",
                vec![quickpi_ai::types::Content::text(text)],
                chrono::Utc::now().timestamp_millis(),
            ),
        };
        let entry = new_entry(
            "message",
            parent.as_deref(),
            [("message".to_string(), message_to_v3(&agent_message))]
                .into_iter()
                .collect(),
        );
        let id = entry.get("id").and_then(Value::as_str).unwrap_or("").to_string();
        append_lines(&self.path, &[entry]).map_err(RuntimeError::from)?;
        Ok(id)
    }

    async fn start_prompt(&self, command: &Value) -> Result<Value, RuntimeError> {
        if self.is_running() {
            return Err(RuntimeError::busy("agent-core is already running"));
        }
        let text = command
            .get("message")
            .and_then(Value::as_str)
            .or_else(|| command.get("content").and_then(Value::as_str))
            .unwrap_or("")
            .to_string();
        if text.trim().is_empty() {
            return Err(RuntimeError::bad_request("invalid_argument", "message is required"));
        }
        let session = read_session(&self.path).map_err(|error| RuntimeError::internal(error.to_string()))?;
        let settings = resolve_session_settings(&session.entries, session.leaf_id().as_deref());
        let selection = crate::llm::resolve_session_model(
            &self.registry.db_pool,
            settings.model.as_ref().map(|model| model.provider.as_str()),
            settings.model.as_ref().map(|model| model.model_id.as_str()),
        )
        .await
        .map_err(|error| RuntimeError::unavailable(error.to_string()))?;
        let llm_config = LLMConfig {
            base_url: selection.model.base_url.clone(),
            api_key: selection.model.api_key.clone(),
            model: Some(selection.model.model_id.clone()),
            debug: crate::config::CONFIG.llm_debug,
            max_retries: 3,
            retry_min_wait_secs: 1,
            retry_max_wait_secs: 10,
            max_seq_len: selection.model.context_window as usize,
        };
        self.append_message(&ChatEvent::Processing, "user", &text)?;
        self.emit(json!({
            "type": "message_start",
            "message": {"role": "user", "content": text},
        }));
        self.emit(json!({
            "type": "message_end",
            "message": {"role": "user", "content": text, "timestamp": chrono::Utc::now().timestamp_millis()},
        }));
        let scope = ChatScope {
            subject: format!("conv_{}", self.id),
            identity_id: None,
            user_id: None,
        };
        let loop_manager = Arc::clone(&self.loop_manager);
        let loop_ = loop_manager.get_loop(scope, Some(llm_config)).await;
        let running = Arc::clone(&self.running);
        let events = self.events.clone();
        let path = self.path.clone();
        let prompt_text = text.clone();
        running.store(true, Ordering::SeqCst);
        self.emit(json!({"type": "agent_start"}));
        let abort = Arc::new(tokio::sync::Notify::new());
        *self.current_abort.lock() = Some(Arc::clone(&abort));
        let id = self.id.clone();
        tokio::spawn(async move {
            let mut streamed = String::new();
            let mut processes: Vec<ProcessStatusData> = Vec::new();
            let mut attachments: Vec<Value> = Vec::new();
            let mut error_message: Option<String> = None;
            let result = tokio::select! {
                result = loop_.chat_stream(&prompt_text, None, 0.0, 0.9, None) => result,
                _ = abort.notified() => Err(anyhow::anyhow!("aborted")),
            };
            match result {
                Ok(mut rx) => {
                    while let Some(event) = rx.recv().await {
                        match event {
                            ChatEvent::Token { text } => {
                                streamed.push_str(&text);
                                let _ = events.send(json!({
                                    "type": "message_update",
                                    "message": {"role": "assistant", "content": [{"type": "text", "text": streamed.clone()}]},
                                    "assistantMessageEvent": {
                                        "type": "text_delta",
                                        "contentIndex": 0,
                                        "delta": text,
                                    },
                                }));
                            }
                            ChatEvent::Attachments { attachments: produced } => {
                                attachments.extend(produced);
                            }
                            ChatEvent::StepStatus { status } => {
                                let process = json!({
                                    "id": status.id,
                                    "status": "completed",
                                    "type": status.status_type,
                                    "content": status.content,
                                    "progress": status.progress,
                                });
                                let _ = events.send(json!({
                                    "type": "process_end",
                                    "process": process,
                                }));
                                processes.push(ProcessStatusData::new(
                                    status.id,
                                    status.status_type.clone(),
                                    status.status_type.clone(),
                                    status.content,
                                    status.progress.map(|value| value as u32),
                                ));
                            }
                            ChatEvent::Done { content, .. } => {
                                if streamed.trim().is_empty() && !content.trim().is_empty() {
                                    streamed = content;
                                }
                            }
                            ChatEvent::Error { message } => {
                                error_message = Some(message.clone());
                                let _ = events.send(json!({
                                    "type": "error",
                                    "code": "agentcore_error",
                                    "message": message,
                                    "retryable": false,
                                    "source": "agentcore",
                                }));
                            }
                            _ => {}
                        }
                    }
                }
                Err(error) => {
                    error_message = Some(error.to_string());
                    let _ = events.send(json!({
                        "type": "error",
                        "code": "agentcore_error",
                        "message": error.to_string(),
                        "retryable": false,
                        "source": "agentcore",
                    }));
                }
            }
            // Write the final assistant message and process entries.
            if !attachments.is_empty() {
                let _ = append_custom_message_entry(
                    &path,
                    "actforce:attachments",
                    Value::String(format!("{} attachment(s)", attachments.len())),
                    true,
                    json!({"version": 1, "attachments": attachments}),
                );
            }
            let _ = append_assistant_and_process(&path, &streamed, &processes);
            let _ = events.send(json!({
                "type": "message_start",
                "message": {"role": "assistant", "content": []},
            }));
            let _ = events.send(json!({
                "type": "message_update",
                "message": {"role": "assistant", "content": [{"type": "text", "text": streamed.clone()}]},
                "assistantMessageEvent": {"type": "text_end", "contentIndex": 0, "content": streamed.clone()},
            }));
            let _ = events.send(json!({
                "type": "message_end",
                "message": {"role": "assistant", "content": [{"type": "text", "text": streamed}], "timestamp": chrono::Utc::now().timestamp_millis()},
            }));
            running.store(false, Ordering::SeqCst);
            let _ = events.send(json!({"type": "agent_end"}));
            let aborted = error_message
                .as_deref()
                .map(|message| message.to_ascii_lowercase().contains("abort"))
                .unwrap_or(false);
            if let Some(message) = &error_message {
                let _ = events.send(json!({
                    "type": "prompt_error",
                    "errorMessage": message,
                }));
            }
            let _ = events.send(json!({
                "type": "agent_settled",
                "aborted": aborted,
            }));
            let _ = events.send(json!({
                "type": "prompt_done",
                "aborted": aborted,
            }));
            let _ = id;
        });
        Ok(json!({"delivered": "run", "queued": false}))
    }
}

fn append_assistant_and_process(
    path: &Path,
    text: &str,
    processes: &[ProcessStatusData],
) -> anyhow::Result<()> {
    if !processes.is_empty() {
        for process in processes {
            let _ = append_process_entry(path, process);
        }
    }
    if !text.trim().is_empty() {
        let session = read_session(path)?;
        let parent = session.leaf_id();
        let message = crate::sessions::codec::plain_assistant_message(
            "agentcore",
            "agentcore",
            vec![quickpi_ai::types::Content::text(text)],
            chrono::Utc::now().timestamp_millis(),
        );
        let entry = new_entry(
            "message",
            parent.as_deref(),
            [("message".to_string(), message_to_v3(&message))]
                .into_iter()
                .collect(),
        );
        append_lines(path, &[entry])?;
    }
    Ok(())
}
