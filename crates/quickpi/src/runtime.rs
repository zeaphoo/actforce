//! Runtime wrapper around a QuickPI `AgentHarness`.
//!
//! One runtime serves one ActForce conversation. It owns the harness (session,
//! tools, model), the system prompt, and the event bridge that turns
//! `AgentEvent`s into [`QuickPiEvent`]s for the websocket layer.
//!
//! Session state is kept **in memory** and hydrated from ActForce's SQLite
//! history on creation: SQLite remains the product's source of truth, and the
//! engine gets the transcript it needs to continue the conversation. Nothing is
//! written to `~/.pi` (see [`crate::paths`]).

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use anyhow::{anyhow, Context as _, Result};
use chrono::Utc;
use quickpi_agent::events::{AgentEmitter, AgentEvent};
use quickpi_agent::message::AgentMessage;
use quickpi_agent::types::TextContentOrImage;
use quickpi_ai::types::{
    Api, AssistantMessage, Content, StopReason, UserContent, UserMessage, UserRole,
};
use quickpi_harness::agent_harness::{AgentHarness, AgentLane, HarnessRunOutcome, SendMessageResult};
use quickpi_harness::session::memory::{CounterIdGenerator, InMemorySessionRepo, SystemClock};
use quickpi_harness::session::types::{SessionCreateOptions, SessionRepo};
use quickpi_harness::session::Session;
use quickpi_harness::types::{
    AgentHarnessOptions, AgentHarnessResources, AgentHarnessStreamOptions, CompactionSettings,
    DrivingMode, HarnessToolExecution, MessageDelivery, RetryPolicy, SendMessageOptions,
};
use tokio::sync::mpsc;
use tracing::{debug, info, warn};

use crate::env::{AllowedEnv, AllowedRoots};
use crate::events::{format_duration, QuickPiEvent, QuickPiStep};
use crate::paths::AgentPaths;
use crate::prompt::{build_system_prompt, PromptInput};
use crate::provider::ModelConfig;
use crate::tools::build_tools;

/// A prior turn, loaded from ActForce's conversation store.
#[derive(Debug, Clone)]
pub struct HistoryMessage {
    pub role: String,
    pub content: String,
}

#[derive(Debug, Clone)]
pub struct QuickPiRuntimeConfig {
    pub paths: AgentPaths,
    pub model: ModelConfig,
    /// Directories the tools may touch (workspace and skills dirs are added
    /// automatically).
    pub allowed_roots: Vec<PathBuf>,
    /// Explicit tool working directory (e.g. a project's local root). When
    /// `None`, the runtime falls back to the per-conversation workspace sandbox.
    pub workspace_override: Option<PathBuf>,
    pub system_prompt_extra: Option<String>,
}

impl QuickPiRuntimeConfig {
    /// Build from the ActForce process environment and data root.
    pub fn from_env(data_root: PathBuf, allowed_roots: Vec<PathBuf>) -> Self {
        let paths = AgentPaths::resolve(&data_root);
        let model = ModelConfig::from_env(&paths);
        Self {
            paths,
            model,
            allowed_roots,
            workspace_override: None,
            system_prompt_extra: std::env::var("ACTFORCE_AGENT_SYSTEM_PROMPT").ok(),
        }
    }
}

/// Bridges `AgentEvent`s into the current run's channel.
struct CurrentRunEmitter {
    tx: Mutex<Option<mpsc::UnboundedSender<AgentEvent>>>,
}

impl CurrentRunEmitter {
    fn new() -> Self {
        Self {
            tx: Mutex::new(None),
        }
    }

    fn begin(&self, tx: mpsc::UnboundedSender<AgentEvent>) {
        *self.tx.lock().expect("emitter poisoned") = Some(tx);
    }

    fn end(&self) {
        *self.tx.lock().expect("emitter poisoned") = None;
    }

    fn forward(&self, event: AgentEvent) {
        let guard = self.tx.lock().expect("emitter poisoned");
        if let Some(tx) = guard.as_ref() {
            let _ = tx.send(event);
        }
    }
}

impl AgentEmitter for CurrentRunEmitter {
    fn emit(&self, event: AgentEvent) -> futures::future::BoxFuture<'static, ()> {
        self.forward(event);
        Box::pin(async {})
    }

    fn try_emit(&self, event: AgentEvent) {
        self.forward(event);
    }
}

pub struct QuickPiRuntime {
    conversation_id: String,
    workspace: PathBuf,
    harness: AgentHarness,
    emitter: Arc<CurrentRunEmitter>,
    running: Arc<AtomicBool>,
    tool_names: Vec<String>,
    provider_id: String,
    api: Api,
}

impl QuickPiRuntime {
    /// Create the runtime and hydrate it with the conversation's history.
    pub async fn create(
        conversation_id: &str,
        config: QuickPiRuntimeConfig,
        history: &[HistoryMessage],
    ) -> Result<Arc<Self>> {
        let (model, providers) = config.model.build()?;
        Self::create_with_provider(conversation_id, config, history, model, providers).await
    }

    /// Like [`Self::create`] but with an explicit model/provider pair.
    ///
    /// Used by tests (the scripted `faux` provider) and, later, by per-session
    /// model selection.
    pub async fn create_with_provider(
        conversation_id: &str,
        config: QuickPiRuntimeConfig,
        history: &[HistoryMessage],
        model: quickpi_ai::Model,
        providers: Vec<Arc<dyn quickpi_ai::Provider>>,
    ) -> Result<Arc<Self>> {
        config
            .paths
            .guard()
            .context("QuickPI data directory is not isolated from pi")?;
        config.paths.ensure_dirs()?;

        let workspace = match config.workspace_override.clone() {
            Some(path) => {
                if !path.is_dir() {
                    return Err(anyhow!(
                        "project_root_missing: project root directory is missing or not a directory: {}",
                        path.display()
                    ));
                }
                path
            }
            None => {
                let workspace = config.paths.conversation_workspace(conversation_id);
                std::fs::create_dir_all(&workspace)?;
                workspace
            }
        };

        let roots = AllowedRoots::with(config.allowed_roots.clone());
        roots.add(&workspace);
        roots.add(&config.paths.agent_dir);
        let roots = Arc::new(roots);

        let env = Arc::new(AllowedEnv::new(workspace.clone(), roots));
        let tools = build_tools(env.clone());

        // Skills: `<agent_dir>/skills` plus a per-conversation `.agents/skills`
        // drop-in, matching pi's discovery convention.
        let dyn_env: Arc<dyn quickpi_tools::ExecutionEnv> = env.clone();
        let skill_dirs: Vec<String> = [config.paths.skills_dir.clone(), workspace.join(".agents").join("skills")]
            .into_iter()
            .filter(|dir| dir.is_dir())
            .map(|dir| dir.to_string_lossy().into_owned())
            .collect();
        let skills = if skill_dirs.is_empty() {
            Vec::new()
        } else {
            let loaded = quickpi_harness::skills::load_skills(&dyn_env, &skill_dirs).await;
            for diagnostic in &loaded.diagnostics {
                warn!(target: "quickpi", "skill: {:?}", diagnostic);
            }
            loaded.skills
        };

        // Context files: project `AGENTS.md` then the agent-wide one.
        let mut context_files = Vec::new();
        for path in [workspace.join("AGENTS.md"), config.paths.global_instructions.clone()] {
            if let Ok(content) = std::fs::read_to_string(&path) {
                if !content.trim().is_empty() {
                    context_files.push((path.to_string_lossy().into_owned(), content));
                }
            }
        }

        let system_prompt = build_system_prompt(&PromptInput {
            cwd: &workspace,
            tool_names: &tools.names,
            skills: &skills,
            context_files: &context_files,
            extra: config.system_prompt_extra.as_deref(),
        });

        let repo = InMemorySessionRepo::new(
            Arc::new(SystemClock),
            Arc::new(CounterIdGenerator::new()),
        );
        let storage = repo
            .create(&SessionCreateOptions {
                id: Some(conversation_id.to_string()),
                parent_session_id: None,
                metadata: None,
            })
            .await
            .map_err(|error| anyhow!("failed to create QuickPI session: {error}"))?;
        let session = Session::new(Arc::new(storage), None);

        let emitter = Arc::new(CurrentRunEmitter::new());
        let runtime_provider_id = model.provider.clone();
        let runtime_api = model.api.clone();
        let options = AgentHarnessOptions {
            model,
            thinking_level: quickpi_ai::types::ThinkingLevel::Off,
            active_tool_names: tools.names.clone(),
            tools: tools.tools,
            system_prompt: Some(system_prompt),
            resources: AgentHarnessResources {
                context_files: context_files.iter().map(|(path, _)| path.clone()).collect(),
                prompt_templates: None,
                skills: if skills.is_empty() { None } else { Some(skills) },
            },
            stream_options: AgentHarnessStreamOptions::default(),
            retry: RetryPolicy::default(),
            compaction: CompactionSettings::default(),
            steering_mode: quickpi_agent::types::QueueMode::All,
            follow_up_mode: quickpi_agent::types::QueueMode::All,
            tool_execution: HarnessToolExecution::Parallel,
            drive: DrivingMode::Automatic,
            session,
            // We append prior turns after creation, so allow a non-empty session
            // (the flag also enables the harness' queue/run recovery paths).
            allow_existing_session: true,
            models: providers,
            to_provider_messages: None,
            entry_projectors: Default::default(),
            entry_transforms: Vec::new(),
            agent_emitter: Some(emitter.clone()),
            before_tool_call: None,
            after_tool_call: None,
            transform_context: None,
            provider_hooks: None,
        };

        let harness = AgentHarness::create(options)
            .await
            .map_err(|error| anyhow!("failed to create QuickPI harness: {error}"))?;

        let runtime = Arc::new(Self {
            conversation_id: conversation_id.to_string(),
            workspace,
            harness,
            emitter,
            running: Arc::new(AtomicBool::new(false)),
            tool_names: tools.names,
            provider_id: runtime_provider_id,
            api: runtime_api,
        });

        runtime.hydrate(history).await?;
        info!(
            target: "quickpi",
            conversation = conversation_id,
            workspace = %runtime.workspace.display(),
            tools = runtime.tool_names.len(),
            history = history.len(),
            "QuickPI runtime ready"
        );
        Ok(runtime)
    }

    /// Append prior turns (from SQLite) so the engine can continue the thread.
    async fn hydrate(&self, history: &[HistoryMessage]) -> Result<()> {
        for message in history {
            if message.content.trim().is_empty() {
                continue;
            }
            let agent_message = match message.role.as_str() {
                "user" => user_message(&message.content),
                "assistant" => assistant_message(&message.content, &self.provider_id, &self.api),
                // Tool/system messages are not part of ActForce's stored
                // transcript; skip anything we cannot faithfully restore.
                _ => continue,
            };
            self.harness
                .append_message(agent_message)
                .await
                .map_err(|error| anyhow!("failed to hydrate QuickPI history: {error}"))?;
        }
        Ok(())
    }

    pub fn conversation_id(&self) -> &str {
        &self.conversation_id
    }

    pub fn workspace(&self) -> &std::path::Path {
        &self.workspace
    }

    pub fn is_running(&self) -> bool {
        self.running.load(Ordering::SeqCst)
    }

    /// Start a run and stream its events. The caller owns `running`/queue
    /// bookkeeping and must not call this twice concurrently.
    pub fn send(&self, text: String) -> mpsc::Receiver<QuickPiEvent> {
        let (out_tx, out_rx) = mpsc::channel(256);
        let (event_tx, mut event_rx) = mpsc::unbounded_channel();
        self.emitter.begin(event_tx);
        self.running.store(true, Ordering::SeqCst);

        let harness = self.harness.clone();
        let emitter = self.emitter.clone();
        let running = self.running.clone();
        let started = Instant::now();

        tokio::spawn(async move {
            let mut streamed = String::new();
            let mut final_message: Option<String> = None;
            let options = SendMessageOptions {
                trigger_turn: Some(true),
                deliver_as: MessageDelivery::Steer,
            };
            let send = harness.send_message(user_message(&text), options);
            tokio::pin!(send);
            let mut result: Option<
                quickpi_harness::result::HarnessResult<SendMessageResult>,
            > = None;

            loop {
                tokio::select! {
                    res = &mut send, if result.is_none() => {
                        result = Some(res);
                        break;
                    }
                    event = event_rx.recv() => {
                        match event {
                            Some(event) => {
                                emit_agent_event(event, &mut streamed, &mut final_message, &out_tx).await;
                            }
                            None => {}
                        }
                    }
                }
            }
            // Drain events that were queued before the run resolved.
            while let Ok(event) = event_rx.try_recv() {
                emit_agent_event(event, &mut streamed, &mut final_message, &out_tx).await;
            }
            emitter.end();

            let (content, error) = match result {
                Some(Ok(SendMessageResult::Run(run))) => match run.outcome {
                    HarnessRunOutcome::Completed { final_message: message, .. }
                    | HarnessRunOutcome::Aborted { final_message: message, .. } => {
                        (assistant_text(&message).unwrap_or(streamed), None)
                    }
                    HarnessRunOutcome::Failed { error, final_message, .. } => (
                        final_message
                            .as_ref()
                            .and_then(assistant_text)
                            .unwrap_or(streamed),
                        Some(error.message),
                    ),
                    HarnessRunOutcome::Suspended { .. } => (
                        streamed,
                        Some("QuickPI run suspended on a deferred tool; retry the message".into()),
                    ),
                },
                Some(Ok(_)) => (streamed, None),
                Some(Err(error)) => (streamed, Some(error.to_string())),
                None => (streamed, Some("QuickPI run produced no result".into())),
            };

            if let Some(message) = error {
                let _ = out_tx
                    .send(QuickPiEvent::Error {
                        message: truncate(&message, 2000),
                    })
                    .await;
            }

            let elapsed = started.elapsed().as_secs_f64();
            let _ = out_tx
                .send(QuickPiEvent::Done {
                    content,
                    elapsed_seconds: elapsed,
                    elapsed_display: format_duration(elapsed),
                    completed_at: Utc::now().to_rfc3339(),
                })
                .await;

            // SAFETY-free: the flag is an `Arc`, so the task can clear it after
            // the run without borrowing the runtime.
            running.store(false, Ordering::SeqCst);
        });

        out_rx
    }

    /// No-op when idle. Used by the websocket "stop" path.
    pub async fn abort(&self) -> Result<()> {
        if !self.is_running() {
            return Ok(());
        }
        AgentLane::abort(&self.harness)
            .await
            .map_err(|error| anyhow!("failed to abort QuickPI run: {error}"))?;
        Ok(())
    }

    pub async fn close(&self) {
        let _ = self.harness.close().await;
    }
}

/// Translate one engine event into UI events.
async fn emit_agent_event(
    event: AgentEvent,
    streamed: &mut String,
    final_message: &mut Option<String>,
    out: &mpsc::Sender<QuickPiEvent>,
) {
    use quickpi_ai::types::AssistantMessageEvent as E;
    match event {
        AgentEvent::MessageUpdate {
            assistant_message_event,
            ..
        } => match assistant_message_event {
            E::TextDelta { delta, .. } => {
                if delta.is_empty() {
                    return;
                }
                streamed.push_str(&delta);
                let _ = out.send(QuickPiEvent::Token { text: delta }).await;
            }
            E::ThinkingDelta { delta, .. } => {
                if !delta.trim().is_empty() {
                    let _ = out
                        .send(QuickPiEvent::Step(
                            QuickPiStep::new(
                                "quickpi_thinking",
                                "info",
                                "思考中…",
                                None,
                            )
                            .auto_hide(),
                        ))
                        .await;
                }
            }
            _ => {}
        },
        AgentEvent::MessageEnd { message } => {
            if let AgentMessage::Assistant(assistant) = &message {
                if assistant.stop_reason != StopReason::ToolUse {
                    if let Some(text) = assistant_text(assistant) {
                        *final_message = Some(text);
                    }
                }
            }
        }
        AgentEvent::TurnEnd { message, .. } => {
            if let AgentMessage::Assistant(assistant) = &message {
                if assistant.stop_reason != StopReason::ToolUse {
                    if let Some(text) = assistant_text(assistant) {
                        *final_message = Some(text);
                    }
                }
            }
        }
        AgentEvent::ToolExecutionStart {
            tool_call_id,
            tool_name,
            args,
        } => {
            debug!(target: "quickpi", tool = %tool_name, "tool start");
            let _ = out
                .send(QuickPiEvent::Step(QuickPiStep::new(
                    format!("tool_{tool_call_id}"),
                    "progress",
                    format!("正在调用工具 {tool_name}: {}", summarize_args(&args)),
                    Some(0),
                )))
                .await;
        }
        AgentEvent::ToolExecutionEnd {
            tool_call_id,
            tool_name,
            result,
            is_error,
        } => {
            let text = tool_result_text(&result);
            let (status, label) = if is_error {
                ("error", "失败")
            } else {
                ("success", "完成")
            };
            let detail = truncate(text.trim(), 300);
            let content = if detail.is_empty() {
                format!("工具 {tool_name} {label}")
            } else {
                format!("工具 {tool_name} {label}: {detail}")
            };
            let _ = out
                .send(QuickPiEvent::Step(
                    QuickPiStep::new(format!("tool_{tool_call_id}"), status, content, Some(100))
                        .auto_hide(),
                ))
                .await;
        }
        AgentEvent::RetryScheduled {
            attempt,
            max_retries,
            delay_ms,
            error,
        } => {
            let _ = out
                .send(QuickPiEvent::Step(QuickPiStep::new(
                    "quickpi_retry",
                    "warning",
                    format!(
                        "模型调用失败，{}ms 后重试（{attempt}/{max_retries}）: {}",
                        delay_ms,
                        truncate(&error, 200)
                    ),
                    None,
                )))
                .await;
        }
        _ => {}
    }
}

fn user_message(text: &str) -> AgentMessage {
    AgentMessage::User(UserMessage {
        role: UserRole,
        content: UserContent::Text(text.to_string()),
        timestamp: Utc::now().timestamp_millis(),
    })
}

fn assistant_message(text: &str, provider_id: &str, api: &Api) -> AgentMessage {
    let mut message = AssistantMessage::empty(
        api.clone(),
        provider_id,
        "history",
        Utc::now().timestamp_millis(),
    );
    message.content.push(Content::text(text));
    message.stop_reason = StopReason::Stop;
    AgentMessage::Assistant(Box::new(message))
}

fn assistant_text(message: &AssistantMessage) -> Option<String> {
    let mut text = String::new();
    for block in &message.content {
        if let Content::Text(block) = block {
            text.push_str(&block.text);
        }
    }
    if text.trim().is_empty() {
        None
    } else {
        Some(text)
    }
}

fn tool_result_text(result: &quickpi_agent::types::AgentToolResult) -> String {
    let mut text = String::new();
    for block in &result.content {
        match block {
            TextContentOrImage::Text(block) => text.push_str(&block.text),
            TextContentOrImage::Image(_) => text.push_str("[image]"),
        }
    }
    text
}

fn summarize_args(args: &serde_json::Value) -> String {
    let map = match args.as_object() {
        Some(map) => map,
        None => return truncate(&args.to_string(), 120),
    };
    let mut parts: Vec<String> = Vec::new();
    for (key, value) in map {
        let value = match value {
            serde_json::Value::String(text) => truncate(text, 80),
            other => truncate(&other.to_string(), 80),
        };
        parts.push(format!("{key}={value}"));
        if parts.len() >= 3 {
            break;
        }
    }
    truncate(&parts.join(", "), 200)
}

fn truncate(value: &str, max_chars: usize) -> String {
    if value.chars().count() <= max_chars {
        return value.to_string();
    }
    let mut out: String = value.chars().take(max_chars).collect();
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::PROVIDER_ID;

    #[test]
    fn history_messages_round_trip_to_agent_messages() {
        let user = user_message("hello");
        assert_eq!(user.role().as_str(), "user");
        let assistant = assistant_message("hi", PROVIDER_ID, &Api::OpenaiCompletions);
        let text = assistant.as_assistant().and_then(assistant_text);
        assert_eq!(text.as_deref(), Some("hi"));
    }


    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn runs_a_tool_call_and_streams_the_answer() {
        use quickpi_ai::providers::faux::{FauxProvider, FauxScript};
        use quickpi_ai::types::Api;

        let temp = tempfile::tempdir().unwrap();
        let paths = AgentPaths::from_agent_dir(temp.path().join("agent"));
        let config = QuickPiRuntimeConfig {
            paths: paths.clone(),
            model: ModelConfig {
                base_url: "http://127.0.0.1:0/v1".into(),
                api_key: None,
                model: "faux".into(),
                name: "Faux".into(),
                api: "openai-completions".into(),
                context_window: 32768,
                max_tokens: 4096,
                reasoning: false,
                input: vec!["text".into()],
                headers: Default::default(),
                compat: None,
                thinking_level_map: None,
                is_oauth: false,
                auth_provider: None,
                auth_params: Default::default(),
            },
            allowed_roots: Vec::new(),
            workspace_override: None,
            system_prompt_extra: None,
        };

        let model = quickpi_ai::Model::new(
            "faux-1",
            "Faux",
            Api::Faux,
            "faux",
            "http://localhost:0",
        );
        let provider = FauxProvider::with_models(
            FauxScript::new()
                .with_tool_call("ls", serde_json::json!({ "path": "." }))
                .with_text("all done"),
            vec![model.clone()],
        );

        let runtime = QuickPiRuntime::create_with_provider(
            "conv_test",
            config,
            &[],
            model,
            vec![provider],
        )
        .await
        .unwrap();

        let mut events = runtime.send("list the files".into());
        let mut answer = String::new();
        let mut saw_tool = false;
        let mut saw_done = false;
        while let Some(event) = events.recv().await {
            match event {
                QuickPiEvent::Token { text } => answer.push_str(&text),
                QuickPiEvent::Step(step) if step.id.starts_with("tool_") => saw_tool = true,
                QuickPiEvent::Done { content, .. } => {
                    saw_done = true;
                    if answer.is_empty() {
                        answer = content;
                    }
                }
                QuickPiEvent::Error { message } => panic!("run failed: {message}"),
                _ => {}
            }
        }

        assert!(saw_tool, "expected a tool step event");
        assert!(saw_done, "expected a done event");
        assert!(answer.contains("all done"), "answer was: {answer}");
        assert!(!runtime.is_running());
        assert!(paths.conversation_workspace("conv_test").is_dir());
    }

    #[test]
    fn tool_args_are_summarized() {
        let args = serde_json::json!({"path": "src/main.rs", "limit": 2000});
        let summary = summarize_args(&args);
        assert!(summary.contains("path=src/main.rs"));
        assert!(summary.contains("limit=2000"));
    }
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn workspace_override_uses_the_project_root_and_does_not_create_internal_workspace() {
        use quickpi_ai::providers::faux::{FauxProvider, FauxScript};
        use quickpi_ai::types::Api;

        let temp = tempfile::tempdir().unwrap();
        let paths = AgentPaths::from_agent_dir(temp.path().join("agent"));
        let project_root = temp.path().join("user-project");
        std::fs::create_dir_all(&project_root).unwrap();
        let model_config = || ModelConfig {
            base_url: "http://127.0.0.1:0/v1".into(),
            api_key: None,
            model: "faux".into(),
            name: "Faux".into(),
            api: "openai-completions".into(),
            context_window: 32768,
            max_tokens: 4096,
            reasoning: false,
            input: vec!["text".into()],
            headers: Default::default(),
            compat: None,
            thinking_level_map: None,
            is_oauth: false,
            auth_provider: None,
            auth_params: Default::default(),
        };
        let config = QuickPiRuntimeConfig {
            paths: paths.clone(),
            model: model_config(),
            allowed_roots: Vec::new(),
            workspace_override: Some(project_root.clone()),
            system_prompt_extra: None,
        };
        let model = quickpi_ai::Model::new("faux-1", "Faux", Api::Faux, "faux", "http://localhost:0");
        let provider = FauxProvider::with_models(
            FauxScript::new().with_text("ok"),
            vec![model.clone()],
        );
        let runtime = QuickPiRuntime::create_with_provider(
            "conv_project",
            config,
            &[],
            model,
            vec![provider],
        )
        .await
        .unwrap();
        assert_eq!(runtime.workspace(), project_root.as_path());
        assert!(!paths.conversation_workspace("conv_project").exists());

        // Removing the project root must fail before running instead of silently
        // falling back to the internal workspace.
        std::fs::remove_dir_all(&project_root).unwrap();
        let paths2 = AgentPaths::from_agent_dir(temp.path().join("agent2"));
        let config2 = QuickPiRuntimeConfig {
            paths: paths2,
            model: model_config(),
            allowed_roots: Vec::new(),
            workspace_override: Some(project_root),
            system_prompt_extra: None,
        };
        let model2 = quickpi_ai::Model::new("faux-1", "Faux", Api::Faux, "faux", "http://localhost:0");
        let provider2 = FauxProvider::with_models(
            FauxScript::new().with_text("ok"),
            vec![model2.clone()],
        );
        let error = QuickPiRuntime::create_with_provider(
            "conv_project",
            config2,
            &[],
            model2,
            vec![provider2],
        )
        .await
        .err()
        .expect("missing workspace must fail");
        assert!(error.to_string().contains("project_root_missing"), "{error}");
    }

}
