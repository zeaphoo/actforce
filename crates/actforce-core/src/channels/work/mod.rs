//! Work channels: a thin channel container bound 1:1 to an
//! [`AutonomyController`] agent.
//!
//! Binding lives in the controller's persisted [`AutonomyState`] document
//! (`channel_id`), so no new database table or migration is needed. Channel
//! creation keeps the channel and its unique agent in one flow and rolls back
//! both sides on failure.

use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;
use thiserror::Error;

use crate::autonomy::{
    AutonomyAgentOptions, AutonomyController, AutonomyPatch, AutonomyState, AutonomyStatus,
};
use crate::channels::error::ChannelsError;
use crate::channels::kinds::{self, AgentSettings};
use crate::channels::models::{Channel, ChannelEvent, ChannelKind};
use crate::channels::store::{self, NewChannel};
use crate::channels::ChannelsState;

pub mod adapter;
pub mod participants;
pub mod recover;
pub mod records;
pub mod routes;
pub mod state;

#[allow(unused_imports)]
pub use adapter::{configure_work_controller, install_adapters};
#[allow(unused_imports)]
pub use recover::recover_work_channels;
#[allow(unused_imports)]
pub use records::{
    authorize_work_execution_session, configure_work_records, install_work_records,
    work_execution_session_channel, WorkExecutionObserver,
};
#[allow(unused_imports)]
pub(crate) use participants::{
    can_view_channel, can_view_work_channel, channel_visible_to, is_work_participant,
    is_workspace_admin,
};

pub const WORK_AGENT_ID_PREFIX: &str = "work_";
/// Existing preset icon id used when a work channel is created without one.
pub const DEFAULT_WORK_ICON: &str = "target";

/// Deterministic agent id for a work channel. Channel ids are decimal
/// snowflakes, so the result satisfies the autonomy agent id charset
/// `[A-Za-z0-9_-]`.
pub fn work_agent_id(channel_id: &str) -> String {
    format!("{WORK_AGENT_ID_PREFIX}{channel_id}")
}

/// Recover the work channel id encoded in a deterministic agent id.
pub fn parse_work_channel_id(agent_id: &str) -> Option<&str> {
    let channel_id = agent_id.strip_prefix(WORK_AGENT_ID_PREFIX)?;
    if channel_id.is_empty() {
        None
    } else {
        Some(channel_id)
    }
}

/// Explicit binding lookup failures for work channels.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum WorkBindingError {
    #[error("work channel {channel_id} has no bound autonomy agent")]
    Missing { channel_id: String },
    #[error("work channel {channel_id} has multiple bound autonomy agents: {agent_ids:?}")]
    Multiple {
        channel_id: String,
        agent_ids: Vec<String>,
    },
    #[error("failed to read autonomy bindings: {0}")]
    Store(String),
}

impl WorkBindingError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::Missing { .. } => "work_binding_missing",
            Self::Multiple { .. } => "work_binding_conflict",
            Self::Store(_) => "autonomy_store_error",
        }
    }
}

/// Resolve the unique autonomy agent bound to `channel_id` from persisted
/// state. Missing or duplicate bindings are explicit errors (never silently
/// rebuilt).
pub fn resolve_bound_agent(
    controller: &AutonomyController,
    channel_id: &str,
) -> Result<AutonomyState, WorkBindingError> {
    let states = controller
        .store()
        .list()
        .map_err(|error| WorkBindingError::Store(error.to_string()))?;
    let mut bound: Vec<AutonomyState> = states
        .into_iter()
        .filter(|state| state.channel_id.as_deref() == Some(channel_id))
        .collect();
    match bound.len() {
        0 => Err(WorkBindingError::Missing {
            channel_id: channel_id.to_string(),
        }),
        1 => Ok(bound.remove(0)),
        _ => Err(WorkBindingError::Multiple {
            channel_id: channel_id.to_string(),
            agent_ids: bound.into_iter().map(|state| state.agent_id).collect(),
        }),
    }
}

/// Resolve only the bound autonomy agent id for `channel_id`.
pub fn resolve_bound_agent_id(
    controller: &AutonomyController,
    channel_id: &str,
) -> Result<String, WorkBindingError> {
    resolve_bound_agent(controller, channel_id).map(|state| state.agent_id)
}

pub struct NewWorkChannel<'a> {
    pub owner_identity_id: &'a str,
    pub name: Option<&'a str>,
    pub icon: Option<&'a str>,
    pub icon_color: Option<&'a str>,
    pub topic: Option<&'a str>,
    pub position: i32,
    pub recipients: &'a [String],
    pub settings: &'a Value,
    pub agent: &'a Value,
}

/// Create a work channel and its unique bound autonomy agent in one flow.
/// If agent creation or binding fails, the freshly created channel is removed
/// and no orphan agent is left behind.
pub async fn create_work_channel(
    state: &ChannelsState,
    new: NewWorkChannel<'_>,
) -> Result<(Channel, ChannelEvent), ChannelsError> {
    let controller = state.autonomy.as_ref().cloned().ok_or_else(|| {
        ChannelsError::unavailable(
            "work_unavailable",
            "autonomy controller is not configured for work channels",
        )
    })?;
    let agent_options = options_from_agent_value(new.agent)?;
    let icon = new.icon.filter(|value| !value.trim().is_empty()).or(Some(DEFAULT_WORK_ICON));

    // A work channel starts with exactly the creator (owner) and the bound
    // virtual agent participant; request recipients are never adopted as
    // members. Extra human members are added explicitly through the
    // participants API and persisted in `channels.recipients`.
    let _ = new.recipients;
    let (channel, event) = store::create_channel(
        &state.pool,
        NewChannel {
            owner_identity_id: new.owner_identity_id,
            kind: ChannelKind::Work,
            name: new.name,
            icon,
            icon_color: new.icon_color,
            topic: new.topic,
            position: new.position,
            recipients: &[],
            settings: new.settings,
            agent: Some(new.agent),
        },
    )
    .await?;

    let agent_id = work_agent_id(&channel.id);
    if let Err(error) =
        create_and_bind_agent(&controller, &channel.id, &agent_id, agent_options).await
    {
        if let Err(cleanup_error) = store::delete_channel(&state.pool, &channel.id).await {
            tracing::error!(
                channel_id = %channel.id,
                error = %cleanup_error,
                "failed to roll back work channel after agent binding failure"
            );
        }
        return Err(error);
    }

    let interval_secs = kinds::effective_work_thinking_interval_secs(new.settings).max(1) as u64;
    if let Err(error) = controller
        .set_thinking_interval(&agent_id, Duration::from_secs(interval_secs))
    {
        if let Err(cleanup_error) = controller.remove_agent(&agent_id) {
            tracing::error!(
                agent_id = %agent_id,
                error = %cleanup_error,
                "failed to clean up autonomy agent after interval sync failure"
            );
        }
        if let Err(cleanup_error) = store::delete_channel(&state.pool, &channel.id).await {
            tracing::error!(
                channel_id = %channel.id,
                error = %cleanup_error,
                "failed to roll back work channel after interval sync failure"
            );
        }
        return Err(ChannelsError::internal(format!(
            "failed to sync work thinking interval for agent {agent_id}: {error}"
        )));
    }

    tracing::info!(
        channel_id = %channel.id,
        agent_id = %agent_id,
        channel_kind = channel.kind.as_str(),
        status = "stopped",
        event_type = "work.binding.created",
        "work channel created and bound to autonomy agent"
    );
    Ok((channel, event))
}

fn options_from_agent_value(agent: &Value) -> Result<AutonomyAgentOptions, ChannelsError> {
    kinds::validate_agent(ChannelKind::Work, agent)
        .map_err(|reason| ChannelsError::bad_request("invalid_agent", reason))?;
    let parsed: AgentSettings =
        serde_json::from_value(agent.clone()).map_err(|error| {
            ChannelsError::bad_request("invalid_agent", error.to_string())
        })?;
    Ok(AutonomyAgentOptions {
        system_prompt: parsed.system_prompt,
        tools: parsed.tools,
        model: parsed.model,
        max_turns: parsed.max_turns,
    })
}

async fn create_and_bind_agent(
    controller: &Arc<AutonomyController>,
    channel_id: &str,
    agent_id: &str,
    options: AutonomyAgentOptions,
) -> Result<AutonomyState, ChannelsError> {
    // Enforce 1:1 before creating sessions/state: no channel may bind a second
    // agent and no existing agent may be reused by another channel.
    let states = controller
        .store()
        .list()
        .map_err(|error| ChannelsError::internal(format!("failed to list autonomy agents: {error}")))?;
    for existing in &states {
        if existing.channel_id.as_deref() == Some(channel_id) {
            return Err(ChannelsError::conflict(
                "work_binding_conflict",
                format!(
                    "work channel {channel_id} is already bound to autonomy agent {}",
                    existing.agent_id
                ),
            ));
        }
        if existing.agent_id == agent_id {
            return Err(ChannelsError::conflict(
                "work_binding_conflict",
                format!("autonomy agent {agent_id} already exists"),
            ));
        }
    }

    if let Err(error) = controller
        .create_agent_with_options(agent_id, options)
        .await
    {
        return Err(ChannelsError::internal(format!(
            "failed to create autonomy agent {agent_id}: {error}"
        )));
    }

    let bind_result = controller.apply_controller_update(
        agent_id,
        AutonomyPatch::new()
            .channel_id(channel_id)
            .status(AutonomyStatus::Stopped),
    );
    match bind_result {
        Ok(state) => {
            tracing::info!(
                channel_id,
                agent_id,
                status = state.status.as_str(),
                event_type = "work.binding.bound",
                "autonomy agent bound to work channel"
            );
            Ok(state)
        }
        Err(error) => {
            if let Err(cleanup_error) = controller.remove_agent(agent_id) {
                tracing::error!(
                    agent_id = %agent_id,
                    error = %cleanup_error,
                    "failed to clean up autonomy agent after work binding failure"
                );
            }
            Err(ChannelsError::internal(format!(
                "failed to bind autonomy agent {agent_id} to work channel {channel_id}: {error}"
            )))
        }
    }
}

#[cfg(test)]
mod integration_tests;

#[cfg(test)]
mod tests {
    use super::*;

    use std::collections::HashSet;
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::time::Duration;

    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use axum::routing::get;
    use axum::Router;
    use quickpi_ai::providers::faux::{
        faux_assistant_message, FauxBlock, FauxProvider, FauxScript, FauxStep,
    };
    use quickpi_ai::types::{
        Api, AssistantMessage, Context, Message, StopReason, UserContent,
    };
    use serde_json::{json, Value};
    use sqlx::sqlite::SqlitePoolOptions;
    use tower::ServiceExt;

    use crate::agent_runtime::AgentRegistry;
    use crate::autonomy::roles::{
        AUTONOMY_CONTROL_TOOL, AUTONOMY_STATE_UPDATE_TOOL,
    };
    use crate::autonomy::{
        AutonomyAgentOptions, AutonomyControllerConfig, AutonomyEvent, AutonomyPatch,
        AutonomyRole, AutonomyStateStore, AutonomyStatus,
    };
    use crate::channels::icons;
    use crate::channels::models::{ChannelMessage, SenderKind};
    use crate::channels::store::{self, NewMessage};
    use crate::channels::{router, ChannelsState};
    use crate::database::DbPool;
    use crate::sessions::{
        custom::custom_entries_from_slice, read_session, resolve_session_settings, SessionConfig,
    };

    struct WorkTestEnv {
        _temp: tempfile::TempDir,
        pool: DbPool,
        controller: Arc<AutonomyController>,
        state: ChannelsState,
        app: Router,
    }

    fn faux_script() -> FauxScript {
        script_with(|_ctx| faux_assistant_message("ok", StopReason::Stop))
    }

    fn script_with<F>(factory: F) -> FauxScript
    where
        F: Fn(&Context) -> AssistantMessage + Send + Sync + 'static,
    {
        let script = FauxScript::new();
        let step = FauxStep::factory(factory);
        script.append_responses(vec![step; 128]);
        script
    }

    fn tool_call_message(name: &str, arguments: Value) -> AssistantMessage {
        faux_assistant_message(
            vec![FauxBlock::tool_call(name, arguments)],
            StopReason::ToolUse,
        )
    }

    fn context_last_user_text(ctx: &Context) -> String {
        for message in ctx.messages.iter().rev() {
            if let Message::User(user) = message {
                return match &user.content {
                    UserContent::Text(text) => text.clone(),
                    UserContent::Blocks(blocks) => blocks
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

    async fn migrated_pool() -> DbPool {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .expect("in-memory sqlite");
        sqlx::migrate!("./migrations")
            .run(&pool)
            .await
            .expect("migrations run");
        sqlx::query(
            "INSERT INTO user_identities (id) VALUES ('ui_owner'), ('ui_other'), ('ui_bob'), ('ui_admin')",
        )
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO users (id, login_id, role, display_name) VALUES ('u_bob', 'bob', 'member', 'Bob'), ('u_admin', 'admin', 'admin', 'Admin')",
        )
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query("UPDATE user_identities SET user_id = 'u_bob' WHERE id = 'ui_bob'")
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("UPDATE user_identities SET user_id = 'u_admin' WHERE id = 'ui_admin'")
            .execute(&pool)
            .await
            .unwrap();
        pool
    }

    async fn setup_work_env(with_controller: bool, bad_cwd: bool) -> WorkTestEnv {
        setup_work_env_with_script(with_controller, bad_cwd, faux_script()).await
    }

    async fn setup_work_env_with_script(
        with_controller: bool,
        bad_cwd: bool,
        script: FauxScript,
    ) -> WorkTestEnv {
        let temp = tempfile::tempdir().unwrap();
        let pool = migrated_pool().await;
        let session_config = SessionConfig::new(
            temp.path().join("agent").join("sessions"),
            temp.path().join("cache"),
        );
        std::fs::create_dir_all(&session_config.sessions_dir).unwrap();
        let registry = AgentRegistry::new(session_config, pool.clone(), Vec::new());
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
        let (cwd, bad_probe) = if bad_cwd {
            let file = temp.path().join("not-a-directory");
            std::fs::write(&file, "x").unwrap();
            (file.to_string_lossy().into_owned(), Some(file))
        } else {
            (project.to_string_lossy().into_owned(), None)
        };
        let _ = bad_probe;
        let store = AutonomyStateStore::new(temp.path().join("autonomy"));
        let controller_config = AutonomyControllerConfig::default()
            .with_cwd(cwd)
            .with_turn_timeout(Duration::from_secs(10));
        let controller = AutonomyController::new(Arc::clone(&registry), store, controller_config);

        let mut channels_state = ChannelsState::new(pool.clone());
        if with_controller {
            channels_state = channels_state.with_autonomy(Arc::clone(&controller));
            install_adapters(&channels_state);
        }
        let app = Router::new()
            .nest("/api/channels", router())
            .nest("/api/threads", crate::channels::thread_router())
            .route("/api/channel-kinds", get(crate::channels::routes::channel_kinds))
            .with_state(channels_state.clone());
        WorkTestEnv {
            _temp: temp,
            pool,
            controller,
            state: channels_state,
            app,
        }
    }

    async fn call(
        app: &Router,
        method: &str,
        uri: &str,
        identity: Option<&str>,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let mut builder = Request::builder().method(method).uri(uri);
        if let Some(identity) = identity {
            builder = builder.header("X-Identity-Id", identity);
        }
        let request = match body {
            Some(body) => builder
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
            None => builder.body(Body::empty()).unwrap(),
        };
        let response = app.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
            .await
            .unwrap();
        let value = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes).unwrap_or(Value::Null)
        };
        (status, value)
    }

    async fn create_work_channel_http(
        env: &WorkTestEnv,
        body: Value,
    ) -> (StatusCode, Value) {
        call(
            &env.app,
            "POST",
            "/api/channels",
            Some("ui_owner"),
            Some(body),
        )
        .await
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

    async fn timeline_messages(env: &WorkTestEnv, channel_id: &str) -> Vec<ChannelMessage> {
        store::list_channel_messages_ascending(&env.pool, channel_id)
            .await
            .unwrap()
    }

    fn agent_replies(messages: &[ChannelMessage]) -> Vec<&ChannelMessage> {
        messages
            .iter()
            .filter(|message| {
                message.sender_kind == SenderKind::Agent
                    && message
                        .client_msg_id
                        .as_deref()
                        .is_some_and(|id| id.starts_with("work-reply:"))
            })
            .collect()
    }

    async fn wait_for_agent_reply(
        env: &WorkTestEnv,
        channel_id: &str,
        source_id: &str,
    ) -> ChannelMessage {
        let key = format!("work-reply:{source_id}");
        let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
        loop {
            let messages = timeline_messages(env, channel_id).await;
            if let Some(reply) = messages
                .iter()
                .find(|message| message.client_msg_id.as_deref() == Some(key.as_str()))
            {
                return reply.clone();
            }
            if tokio::time::Instant::now() >= deadline {
                panic!(
                    "no agent reply for source {source_id}; messages={}",
                    messages
                        .iter()
                        .map(|m| format!("{}:{}:{:?}", m.id, m.sender_kind.as_str(), m.client_msg_id))
                        .collect::<Vec<_>>()
                        .join(", ")
                );
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    async fn wait_for_agent_replies(
        env: &WorkTestEnv,
        channel_id: &str,
        count: usize,
    ) -> Vec<ChannelMessage> {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
        loop {
            let messages = timeline_messages(env, channel_id).await;
            let replies: Vec<ChannelMessage> = agent_replies(&messages)
                .into_iter()
                .cloned()
                .collect();
            if replies.len() >= count {
                return replies;
            }
            if tokio::time::Instant::now() >= deadline {
                panic!(
                    "expected {count} agent replies, found {}",
                    replies.len()
                );
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    async fn second_controller_for_env(env: &WorkTestEnv) -> Arc<AutonomyController> {
        let session_config = SessionConfig::new(
            env._temp.path().join("agent").join("sessions"),
            env._temp.path().join("cache"),
        );
        let registry = AgentRegistry::new(session_config, env.pool.clone(), Vec::new());
        let model = quickpi_ai::Model::new(
            "faux-1",
            "Faux",
            Api::Faux,
            "faux",
            "http://localhost:0",
        );
        let provider = FauxProvider::with_models(faux_script(), vec![model.clone()]);
        registry.set_model_override(model, vec![provider]);
        let store = AutonomyStateStore::new(env._temp.path().join("autonomy"));
        let controller = AutonomyController::new(
            Arc::clone(&registry),
            store,
            AutonomyControllerConfig::default()
                .with_cwd(env._temp.path().join("project").to_string_lossy())
                .with_turn_timeout(Duration::from_secs(10)),
        );
        let channels_state =
            ChannelsState::new(env.pool.clone()).with_autonomy(Arc::clone(&controller));
        install_adapters(&channels_state);
        controller
    }

    async fn restart_work_env(
        env: &WorkTestEnv,
        script: FauxScript,
    ) -> (Arc<AutonomyController>, ChannelsState, Router) {
        let session_config = SessionConfig::new(
            env._temp.path().join("agent").join("sessions"),
            env._temp.path().join("cache"),
        );
        let registry = AgentRegistry::new(session_config, env.pool.clone(), Vec::new());
        let model = quickpi_ai::Model::new(
            "faux-1",
            "Faux",
            Api::Faux,
            "faux",
            "http://localhost:0",
        );
        let provider = FauxProvider::with_models(script, vec![model.clone()]);
        registry.set_model_override(model, vec![provider]);
        let store = AutonomyStateStore::new(env._temp.path().join("autonomy"));
        let controller = AutonomyController::new(
            Arc::clone(&registry),
            store,
            AutonomyControllerConfig::default()
                .with_cwd(env._temp.path().join("project").to_string_lossy())
                .with_turn_timeout(Duration::from_secs(10)),
        );
        let channels_state =
            ChannelsState::new(env.pool.clone()).with_autonomy(Arc::clone(&controller));
        install_adapters(&channels_state);
        let app = Router::new()
            .nest("/api/channels", router())
            .nest("/api/threads", crate::channels::thread_router())
            .route(
                "/api/channel-kinds",
                get(crate::channels::routes::channel_kinds),
            )
            .with_state(channels_state.clone());
        (controller, channels_state, app)
    }

    async fn create_running_record_thread(
        env: &WorkTestEnv,
        channel_id: &str,
        run_id: &str,
        session_id: &str,
        entry_start: u64,
    ) -> String {
        let channel = store::get_channel(&env.pool, channel_id)
            .await
            .unwrap()
            .unwrap();
        let (thread, _) = crate::channels::threads::create_thread(
            &env.pool,
            crate::channels::threads::NewThread {
                channel_id,
                root_message_id: None,
                owner_identity_id: &channel.owner_identity_id,
                name: Some("running recovery record"),
                is_private: false,
                locked: true,
                auto_archive_duration: kinds::DEFAULT_AUTO_ARCHIVE_MINUTES,
                settings: json!({
                    "extra": "keep-me",
                    "work_execution": {
                        "run_id": run_id,
                        "autonomy_agent_id": work_agent_id(channel_id),
                        "session_id": session_id,
                        "role": "execution",
                        "status": "running",
                        "started_at": "2026-01-01T00:00:00.000Z",
                        "finished_at": null,
                        "directive": "recovery directive",
                        "summary": "partial summary",
                        "error": null,
                        "entry_start": entry_start,
                        "entry_end": null,
                    }
                }),
            },
        )
        .await
        .unwrap();
        thread.id
    }

    #[tokio::test]
    async fn work_kind_capabilities_and_channel_kinds_endpoint_are_stable() {
        let env = setup_work_env(true, false).await;
        assert!(icons::is_valid_icon(DEFAULT_WORK_ICON));

        let (status, body) = call(&env.app, "GET", "/api/channel-kinds", None, None).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let kinds = body["kinds"].as_array().unwrap();
        let names: Vec<&str> = kinds
            .iter()
            .map(|info| info["kind"].as_str().unwrap())
            .collect();
        assert_eq!(
            names,
            vec!["chat", "dm", "group_dm", "category", "support", "work"]
        );
        let work = kinds
            .iter()
            .find(|info| info["kind"] == "work")
            .expect("work kind listed");
        assert_eq!(
            work["capabilities"],
            json!({
                "channel_messages": "allowed",
                "threads": ["public"],
                "presentation": "workbench",
                "sections": ["settings", "agent"],
            })
        );
        assert_eq!(work["settings"], json!(["thinking_interval_secs"]));
        let agent_fields: HashSet<&str> = work["agent"]
            .as_array()
            .unwrap()
            .iter()
            .map(|value| value.as_str().unwrap())
            .collect();
        for field in ["system_prompt", "tools", "model", "max_turns"] {
            assert!(agent_fields.contains(field), "missing agent field {field}");
        }
        assert_eq!(work["appearance"], json!([]));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn create_work_channel_binds_stopped_agent_and_passes_agent_settings() {
        let env = setup_work_env(true, false).await;

        let (status, channel) = create_work_channel_http(
            &env,
            json!({
                "kind": "work",
                "name": "主动工作台",
                "settings": { "thinking_interval_secs": 60 },
                "agent": {
                    "system_prompt": "Be focused and factual.",
                    "tools": ["read", "bash"],
                    "model": "faux-row",
                    "max_turns": 7
                }
            }),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{channel}");
        assert_eq!(channel["kind"], "work");
        assert_eq!(channel["icon"], DEFAULT_WORK_ICON);
        assert_eq!(channel["settings"]["thinking_interval_secs"], 60);
        assert_eq!(channel["agent"]["system_prompt"], "Be focused and factual.");
        let channel_id = channel["id"].as_str().unwrap().to_string();
        let agent_id = work_agent_id(&channel_id);
        assert_eq!(parse_work_channel_id(&agent_id), Some(channel_id.as_str()));
        assert!(agent_id
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_'));

        let state = env.controller.state(&agent_id).unwrap();
        assert_eq!(state.channel_id.as_deref(), Some(channel_id.as_str()));
        assert_eq!(state.status, AutonomyStatus::Stopped);
        assert!(state.goal.is_empty());
        assert!(state.sessions.is_complete(), "all three role sessions exist");

        let bound = resolve_bound_agent(&env.controller, &channel_id).unwrap();
        assert_eq!(bound.agent_id, agent_id);
        assert_eq!(
            resolve_bound_agent_id(&env.controller, &channel_id).unwrap(),
            agent_id
        );

        let expected_options = AutonomyAgentOptions {
            system_prompt: Some("Be focused and factual.".to_string()),
            tools: Some(vec!["read".to_string(), "bash".to_string()]),
            model: Some("faux-row".to_string()),
            max_turns: Some(7),
        };
        assert_eq!(
            env.controller.agent_options(&agent_id).unwrap(),
            expected_options
        );

        // Shared defaults are recorded in every role session file and tools are
        // tightened by the role allow-list instead of replacing it.
        for role in AutonomyRole::ALL {
            let runtime = env.controller.role_session(&agent_id, role).unwrap();
            let session = read_session(&runtime.path).unwrap();
            let option_entries =
                custom_entries_from_slice(&session.entries, "actforce:autonomy-options");
            assert_eq!(option_entries.len(), 1, "role {role} options entry");
            assert_eq!(option_entries[0]["data"]["systemPrompt"], "Be focused and factual.");
            assert_eq!(option_entries[0]["data"]["model"], "faux-row");
            assert_eq!(option_entries[0]["data"]["maxTurns"], 7);
            assert_eq!(option_entries[0]["data"]["tools"], json!(["read", "bash"]));

            let settings =
                resolve_session_settings(&session.entries, session.leaf_id().as_deref());
            let actual_tools = settings.tool_selection.unwrap().tools;
            assert_eq!(
                actual_tools,
                crate::autonomy::roles::effective_role_tools(
                    role,
                    Some(&["read".to_string(), "bash".to_string()])
                ),
                "role {role} tool selection"
            );
            if role != AutonomyRole::Execution {
                assert!(!actual_tools.iter().any(|tool| tool == "bash"));
            }
        }

        // The channel agent.system_prompt is appended to the actual role
        // system prompt on wake. Interaction still works while stopped, while
        // thinking/execution stay idle with no goal.
        env.controller
            .route_event(
                &agent_id,
                AutonomyEvent::input_message("input", "hello")
                    .with_id("evt-work-system-prompt"),
            )
            .unwrap();
        let interaction_path = env
            .controller
            .role_session(&agent_id, AutonomyRole::Interaction)
            .unwrap()
            .path
            .clone();
        assert!(
            wait_until(Duration::from_secs(5), || {
                std::fs::read_to_string(&interaction_path)
                    .map(|text| {
                        text.contains("Shared agent instructions")
                            && text.contains("Be focused and factual.")
                    })
                    .unwrap_or(false)
            })
            .await,
            "channel agent system_prompt was not passed to role wake prompt"
        );
        assert!(wait_until(Duration::from_secs(5), || {
            !env.controller.is_role_running(&agent_id, AutonomyRole::Interaction)
        })
        .await);
        assert_eq!(env.controller.pending_len(&agent_id, AutonomyRole::Thinking), 0);
        assert_eq!(env.controller.pending_len(&agent_id, AutonomyRole::Execution), 0);
    }

    #[tokio::test]
    async fn invalid_work_settings_return_400_and_create_nothing() {
        let env = setup_work_env(true, false).await;
        for (index, invalid) in [
            json!({ "thinking_interval_secs": 0 }),
            json!({ "thinking_interval_secs": -5 }),
            json!({ "thinking_interval_secs": 86_401 }),
            json!({ "thinking_interval_secs": "60" }),
            json!({ "thinking_interval_secs": 60.5 }),
            json!({ "unknown_field": 60 }),
        ]
        .into_iter()
        .enumerate()
        {
            let (status, body) = create_work_channel_http(
                &env,
                json!({
                    "kind": "work",
                    "name": format!("invalid-{index}"),
                    "settings": invalid
                }),
            )
            .await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
            assert_eq!(body["code"], "invalid_settings", "{body}");
        }

        let channels = crate::channels::store::list_channels(&env.pool, true)
            .await
            .unwrap();
        assert!(channels.is_empty(), "invalid settings must not create channels");
        assert!(
            env.controller.store().list().unwrap().is_empty(),
            "invalid settings must not create autonomy agents"
        );
    }

    #[tokio::test]
    async fn work_channel_creation_requires_controller_without_leaving_orphans() {
        let env = setup_work_env(false, false).await;
        let (status, body) = create_work_channel_http(
            &env,
            json!({ "kind": "work", "name": "no-controller" }),
        )
        .await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
        assert_eq!(body["code"], "work_unavailable");
        let channels = crate::channels::store::list_channels(&env.pool, true)
            .await
            .unwrap();
        assert!(channels.is_empty());
        assert!(env.controller.store().list().unwrap().is_empty());
    }

    #[tokio::test]
    async fn work_channel_rolls_back_when_agent_creation_fails() {
        let env = setup_work_env(true, true).await;
        let (status, body) = create_work_channel_http(
            &env,
            json!({ "kind": "work", "name": "bad-cwd" }),
        )
        .await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
        let channels = crate::channels::store::list_channels(&env.pool, true)
            .await
            .unwrap();
        assert!(channels.is_empty(), "failed agent creation must remove channel");
        assert!(
            env.controller.store().list().unwrap().is_empty(),
            "failed agent creation must not persist an agent"
        );
    }

    #[tokio::test]
    async fn work_binding_enforces_one_to_one_and_reports_missing_or_duplicate() {
        let env = setup_work_env(true, false).await;

        // Agent id collision: pre-existing agent is never overwritten or reused.
        let existing = AutonomyState::new("work_c2");
        env.controller.store().create(&existing).unwrap();
        let error = create_and_bind_agent(
            &env.controller,
            "c2",
            "work_c2",
            AutonomyAgentOptions::default(),
        )
        .await
        .unwrap_err();
        assert!(error.to_string().contains("work_binding_conflict"), "{error}");
        let states = env.controller.store().list().unwrap();
        assert_eq!(states.len(), 1);
        assert_eq!(states[0], existing);

        // Channel already bound: no second agent may be attached.
        let bound_existing = AutonomyState {
            channel_id: Some("c_dup".to_string()),
            ..AutonomyState::new("existing-agent")
        };
        env.controller.store().create(&bound_existing).unwrap();
        let error = create_and_bind_agent(
            &env.controller,
            "c_dup",
            "work_c_dup",
            AutonomyAgentOptions::default(),
        )
        .await
        .unwrap_err();
        assert!(error.to_string().contains("work_binding_conflict"), "{error}");
        assert!(!env.controller.store().exists("work_c_dup").unwrap());
        assert_eq!(
            env.controller.store().load("existing-agent").unwrap(),
            bound_existing
        );

        // Missing binding is an explicit error.
        assert_eq!(
            resolve_bound_agent(&env.controller, "c_missing").unwrap_err(),
            WorkBindingError::Missing {
                channel_id: "c_missing".to_string()
            }
        );

        // Duplicate binding rows are reported rather than picking one.
        env.controller
            .store()
            .create(&AutonomyState {
                channel_id: Some("c_multi".to_string()),
                ..AutonomyState::new("agent-a")
            })
            .unwrap();
        env.controller
            .store()
            .create(&AutonomyState {
                channel_id: Some("c_multi".to_string()),
                ..AutonomyState::new("agent-b")
            })
            .unwrap();
        match resolve_bound_agent(&env.controller, "c_multi").unwrap_err() {
            WorkBindingError::Multiple {
                channel_id,
                mut agent_ids,
            } => {
                assert_eq!(channel_id, "c_multi");
                agent_ids.sort();
                assert_eq!(agent_ids, vec!["agent-a".to_string(), "agent-b".to_string()]);
            }
            other => panic!("expected duplicate binding error, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn remove_agent_cleans_only_the_target_agent() {
        let env = setup_work_env(true, false).await;
        env.controller.create_agent("keep-agent").await.unwrap();
        env.controller.create_agent("drop-agent").await.unwrap();
        let keep_path: PathBuf = env
            .controller
            .role_session("keep-agent", AutonomyRole::Interaction)
            .unwrap()
            .path
            .clone();
        let drop_path: PathBuf = env
            .controller
            .role_session("drop-agent", AutonomyRole::Interaction)
            .unwrap()
            .path
            .clone();
        assert!(keep_path.is_file() && drop_path.is_file());

        assert!(env.controller.remove_agent("drop-agent").unwrap());
        assert!(!env.controller.store().exists("drop-agent").unwrap());
        assert!(env.controller.store().exists("keep-agent").unwrap());
        assert!(!drop_path.exists(), "drop agent session file removed");
        assert!(keep_path.exists(), "unrelated agent session file kept");
        assert!(env.controller.agent_options("drop-agent").is_none());
        assert_eq!(
            env.controller.state("keep-agent").unwrap().status,
            AutonomyStatus::Active
        );
    }
    async fn create_work_via_http(env: &WorkTestEnv, body: Value) -> String {
        let (status, channel) = create_work_channel_http(env, body).await;
        assert_eq!(status, StatusCode::OK, "{channel}");
        channel["id"].as_str().unwrap().to_string()
    }

    async fn create_record_thread_via_store(
        env: &WorkTestEnv,
        channel_id: &str,
        name: &str,
    ) -> String {
        let channel = store::get_channel(&env.pool, channel_id)
            .await
            .unwrap()
            .unwrap();
        let run_id = format!("run_test_{}", uuid::Uuid::new_v4());
        let (thread, _) = crate::channels::threads::create_thread(
            &env.pool,
            crate::channels::threads::NewThread {
                channel_id,
                root_message_id: None,
                owner_identity_id: &channel.owner_identity_id,
                name: Some(name),
                is_private: false,
                locked: true,
                auto_archive_duration: kinds::DEFAULT_AUTO_ARCHIVE_MINUTES,
                settings: json!({
                    "work_execution": {
                        "run_id": run_id,
                        "autonomy_agent_id": work_agent_id(channel_id),
                        "session_id": "session-test-record",
                        "role": "execution",
                        "status": "succeeded",
                        "started_at": "2026-01-01T00:00:00.000Z",
                        "finished_at": "2026-01-01T00:00:01.000Z",
                        "directive": name,
                        "summary": "record summary",
                        "error": null,
                        "entry_start": 0,
                        "entry_end": 0,
                    }
                }),
            },
        )
        .await
        .unwrap();
        thread.id
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn work_channel_default_participants_are_owner_and_agent_only() {
        let env = setup_work_env(true, false).await;
        let channel_id = create_work_via_http(
            &env,
            json!({
                "kind": "work",
                "name": "默认参与者",
                // Request recipients are ignored for work channels: no implicit
                // workspace members are adopted.
                "recipients": ["ui_bob", "ui_other"]
            }),
        )
        .await;

        let (status, channel) = call(
            &env.app,
            "GET",
            &format!("/api/channels/{channel_id}"),
            Some("ui_owner"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{channel}");
        assert_eq!(channel["recipients"], json!([]));

        let (status, participants) = call(
            &env.app,
            "GET",
            &format!("/api/channels/{channel_id}/participants"),
            Some("ui_owner"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{participants}");
        let list = participants.as_array().unwrap();
        assert_eq!(list.len(), 2, "{participants}");
        assert_eq!(list[0]["identity_id"], "ui_owner");
        assert_eq!(list[0]["role"], "owner");
        assert_eq!(list[0]["kind"], "user");
        assert_eq!(list[0]["display_name"], "成员-_owner");
        assert_eq!(list[1]["identity_id"], format!("agent:{channel_id}"));
        assert_eq!(list[1]["role"], "agent");
        assert_eq!(list[1]["kind"], "agent");
        assert_eq!(list[1]["display_name"], "Agent");

        let agent_rows: (i64,) = sqlx::query_as(
            "SELECT COUNT(*) FROM user_identities WHERE id LIKE 'agent:%'",
        )
        .fetch_one(&env.pool)
        .await
        .unwrap();
        assert_eq!(agent_rows.0, 0, "virtual agent must not be a user identity");

        // Another workspace identity is not a participant and cannot discover
        // the channel, its participants, messages or threads.
        let (status, listing) = call(&env.app, "GET", "/api/channels", Some("ui_other"), None).await;
        assert_eq!(status, StatusCode::OK, "{listing}");
        assert!(listing.as_array().unwrap().is_empty(), "{listing}");

        let (_, history) = call(
            &env.app,
            "POST",
            &format!("/api/channels/{channel_id}/messages"),
            Some("ui_owner"),
            Some(json!({ "content": "secret history" })),
        )
        .await;
        assert_eq!(history["content"], "secret history");

        let thread_id = create_record_thread_via_store(&env, &channel_id, "execution record").await;

        for (method, uri, body) in [
            ("GET", format!("/api/channels/{channel_id}"), None),
            ("GET", format!("/api/channels/{channel_id}/participants"), None),
            ("GET", format!("/api/channels/{channel_id}/messages"), None),
            (
                "POST",
                format!("/api/channels/{channel_id}/messages"),
                Some(json!({ "content": "intrude" })),
            ),
            ("GET", format!("/api/channels/{channel_id}/threads"), None),
            ("GET", format!("/api/threads/{thread_id}"), None),
            ("GET", format!("/api/threads/{thread_id}/messages"), None),
        ] {
            let (status, body) = call(&env.app, method, &uri, Some("ui_other"), body).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{method} {uri} -> {body}");
            let text = body.to_string();
            assert!(!text.contains("secret history"), "{text}");
            assert!(!text.contains("execution record"), "{text}");
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn work_channel_participant_management_permissions_and_removal() {
        let env = setup_work_env(true, false).await;
        let channel_id = create_work_via_http(
            &env,
            json!({ "kind": "work", "name": "成员管理" }),
        )
        .await;
        let agent_participant = format!("agent:{channel_id}");
        let bound_agent = work_agent_id(&channel_id);

        let (_, history) = call(
            &env.app,
            "POST",
            &format!("/api/channels/{channel_id}/messages"),
            Some("ui_owner"),
            Some(json!({ "content": "before members" })),
        )
        .await;
        let history_id = history["id"].as_str().unwrap().to_string();

        let thread_id = create_record_thread_via_store(&env, &channel_id, "record").await;
        store::create_message(
            &env.pool,
            NewMessage {
                channel_id: &channel_id,
                thread_id: Some(&thread_id),
                sender_id: &format!("agent:{channel_id}"),
                sender_kind: SenderKind::Agent,
                sender_name: "Agent",
                content: "record log",
                embeds: &[],
                attachments: &[],
                mentions: &[],
                reference_id: None,
                client_msg_id: Some("record-log-1"),
                external_id: None,
            },
        )
        .await
        .unwrap();

        // Owner adds Bob; duplicate add is idempotent and writes no new event.
        let (status, added) = call(
            &env.app,
            "POST",
            &format!("/api/channels/{channel_id}/participants"),
            Some("ui_owner"),
            Some(json!({ "identity_id": "ui_bob" })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{added}");
        assert_eq!(added["identity_id"], "ui_bob");
        assert_eq!(added["role"], "member");
        assert_eq!(added["kind"], "user");
        assert_eq!(added["display_name"], "Bob");

        let event_count = |pool: DbPool, channel_id: String| async move {
            let row: (i64,) = sqlx::query_as(
                "SELECT COUNT(*) FROM channel_events WHERE channel_id = ? AND type = 'channel.update'",
            )
            .bind(channel_id)
            .fetch_one(&pool)
            .await
            .unwrap();
            row.0
        };
        let updates_before = event_count(env.pool.clone(), channel_id.clone()).await;
        let (status, duplicate) = call(
            &env.app,
            "POST",
            &format!("/api/channels/{channel_id}/participants"),
            Some("ui_owner"),
            Some(json!({ "identity_id": "ui_bob" })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{duplicate}");
        assert_eq!(duplicate["role"], "member");
        assert_eq!(
            event_count(env.pool.clone(), channel_id.clone()).await,
            updates_before,
            "duplicate add must not emit another channel.update"
        );

        // Owner adding themselves stays owner, never becomes a member.
        let (status, owner_again) = call(
            &env.app,
            "POST",
            &format!("/api/channels/{channel_id}/participants"),
            Some("ui_owner"),
            Some(json!({ "identity_id": "ui_owner" })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{owner_again}");
        assert_eq!(owner_again["role"], "owner");
        let (_, participants) = call(
            &env.app,
            "GET",
            &format!("/api/channels/{channel_id}/participants"),
            Some("ui_owner"),
            None,
        )
        .await;
        let owner_roles: Vec<&str> = participants
            .as_array()
            .unwrap()
            .iter()
            .filter(|p| p["identity_id"] == "ui_owner")
            .map(|p| p["role"].as_str().unwrap())
            .collect();
        assert_eq!(owner_roles, vec!["owner"]);

        // Bob now sees the channel, history, threads and can chat.
        let (status, listing) = call(&env.app, "GET", "/api/channels", Some("ui_bob"), None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(listing.as_array().unwrap().len(), 1);
        assert_eq!(listing[0]["id"], channel_id);

        let (status, messages) = call(
            &env.app,
            "GET",
            &format!("/api/channels/{channel_id}/messages"),
            Some("ui_bob"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{messages}");
        assert!(messages
            .as_array()
            .unwrap()
            .iter()
            .any(|message| message["id"] == history_id));

        let (status, threads) = call(
            &env.app,
            "GET",
            &format!("/api/channels/{channel_id}/threads"),
            Some("ui_bob"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{threads}");
        assert_eq!(threads.as_array().unwrap().len(), 1);

        let (status, thread_detail) = call(
            &env.app,
            "GET",
            &format!("/api/threads/{thread_id}"),
            Some("ui_bob"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{thread_detail}");

        let (status, thread_messages) = call(
            &env.app,
            "GET",
            &format!("/api/threads/{thread_id}/messages"),
            Some("ui_bob"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{thread_messages}");
        assert_eq!(thread_messages.as_array().unwrap().len(), 1);

        let (status, bob_message) = call(
            &env.app,
            "POST",
            &format!("/api/channels/{channel_id}/messages"),
            Some("ui_bob"),
            Some(json!({ "content": "bob says hi" })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{bob_message}");

        // Ordinary members cannot manage participants.
        for (method, uri, body) in [
            (
                "POST",
                format!("/api/channels/{channel_id}/participants"),
                Some(json!({ "identity_id": "ui_other" })),
            ),
            (
                "DELETE",
                format!("/api/channels/{channel_id}/participants/ui_owner"),
                None,
            ),
            (
                "DELETE",
                format!("/api/channels/{channel_id}/participants/{agent_participant}"),
                None,
            ),
        ] {
            let (status, body) = call(&env.app, method, &uri, Some("ui_bob"), body).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{method} {uri} -> {body}");
            assert_eq!(body["code"], "forbidden");
        }

        // Owner cannot be removed; agent cannot be removed via virtual id or
        // bound autonomy agent id.
        for (target, code) in [
            ("ui_owner", "cannot_remove_owner"),
            (agent_participant.as_str(), "cannot_remove_agent"),
            (bound_agent.as_str(), "cannot_remove_agent"),
        ] {
            let (status, body) = call(
                &env.app,
                "DELETE",
                &format!("/api/channels/{channel_id}/participants/{target}"),
                Some("ui_owner"),
                None,
            )
            .await;
            assert_eq!(status, StatusCode::CONFLICT, "{body}");
            assert_eq!(body["code"], code, "{body}");
        }

        // Invalid adds are rejected; removing a non-member is idempotent.
        for target in ["agent:other", "ui_missing", bound_agent.as_str()] {
            let (status, body) = call(
                &env.app,
                "POST",
                &format!("/api/channels/{channel_id}/participants"),
                Some("ui_owner"),
                Some(json!({ "identity_id": target })),
            )
            .await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
            assert_eq!(body["code"], "invalid_participant", "{body}");
        }
        let updates_before = event_count(env.pool.clone(), channel_id.clone()).await;
        let (status, removed_missing) = call(
            &env.app,
            "DELETE",
            &format!("/api/channels/{channel_id}/participants/ui_other"),
            Some("ui_owner"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{removed_missing}");
        assert_eq!(removed_missing["id"], "ui_other");
        assert_eq!(
            event_count(env.pool.clone(), channel_id.clone()).await,
            updates_before
        );

        // Owner removes Bob: all reads/writes immediately return 404.
        let (status, removed) = call(
            &env.app,
            "DELETE",
            &format!("/api/channels/{channel_id}/participants/ui_bob"),
            Some("ui_owner"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{removed}");
        assert_eq!(removed["id"], "ui_bob");

        let (status, listing) = call(&env.app, "GET", "/api/channels", Some("ui_bob"), None).await;
        assert_eq!(status, StatusCode::OK);
        assert!(listing.as_array().unwrap().is_empty(), "{listing}");
        for (method, uri, body) in [
            ("GET", format!("/api/channels/{channel_id}"), None),
            ("GET", format!("/api/channels/{channel_id}/messages"), None),
            (
                "POST",
                format!("/api/channels/{channel_id}/messages"),
                Some(json!({ "content": "removed attempt" })),
            ),
            ("GET", format!("/api/channels/{channel_id}/participants"), None),
            ("GET", format!("/api/channels/{channel_id}/threads"), None),
            ("GET", format!("/api/threads/{thread_id}"), None),
            ("GET", format!("/api/threads/{thread_id}/messages"), None),
        ] {
            let (status, body) = call(&env.app, method, &uri, Some("ui_bob"), body).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{method} {uri} -> {body}");
        }

        // Workspace admin can manage participants and re-adds Bob.
        let (status, admin_added) = call(
            &env.app,
            "POST",
            &format!("/api/channels/{channel_id}/participants"),
            Some("ui_admin"),
            Some(json!({ "identity_id": "ui_bob" })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{admin_added}");
        assert_eq!(admin_added["role"], "member");

        // Re-added member regains access and can read all history.
        let (status, messages) = call(
            &env.app,
            "GET",
            &format!("/api/channels/{channel_id}/messages"),
            Some("ui_bob"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{messages}");
        let contents: Vec<&str> = messages
            .as_array()
            .unwrap()
            .iter()
            .map(|message| message["content"].as_str().unwrap())
            .collect();
        assert!(contents.contains(&"before members"), "{contents:?}");
        assert!(contents.contains(&"bob says hi"), "{contents:?}");

        let (status, thread_messages) = call(
            &env.app,
            "GET",
            &format!("/api/threads/{thread_id}/messages"),
            Some("ui_bob"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{thread_messages}");
        assert_eq!(thread_messages.as_array().unwrap().len(), 1);

        // Workspace admin can remove Bob again.
        let (status, admin_removed) = call(
            &env.app,
            "DELETE",
            &format!("/api/channels/{channel_id}/participants/ui_bob"),
            Some("ui_admin"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{admin_removed}");
        let (status, _) = call(
            &env.app,
            "GET",
            &format!("/api/channels/{channel_id}"),
            Some("ui_bob"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn non_work_channels_keep_workspace_visibility_and_reject_participant_api() {
        let env = setup_work_env(true, false).await;
        let (status, chat) = call(
            &env.app,
            "POST",
            "/api/channels",
            Some("ui_owner"),
            Some(json!({ "name": "普通聊天" })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{chat}");
        assert_eq!(chat["kind"], "chat");
        let channel_id = chat["id"].as_str().unwrap().to_string();

        let (status, listing) = call(&env.app, "GET", "/api/channels", Some("ui_other"), None).await;
        assert_eq!(status, StatusCode::OK);
        assert!(listing
            .as_array()
            .unwrap()
            .iter()
            .any(|channel| channel["id"] == channel_id));

        let (status, detail) = call(
            &env.app,
            "GET",
            &format!("/api/channels/{channel_id}"),
            Some("ui_other"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{detail}");

        let (status, body) = call(
            &env.app,
            "GET",
            &format!("/api/channels/{channel_id}/participants"),
            Some("ui_owner"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let listed = body.as_array().unwrap();
        assert_eq!(listed.len(), 1, "plain chat has no virtual agent participant");
        assert_eq!(listed[0]["identity_id"], "ui_owner");
        assert_eq!(listed[0]["role"], "owner");
        let (status, body) = call(
            &env.app,
            "POST",
            &format!("/api/channels/{channel_id}/participants"),
            Some("ui_owner"),
            Some(json!({ "identity_id": "ui_bob" })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["identity_id"], "ui_bob");
        assert_eq!(body["role"], "member");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn work_user_message_reaches_interaction_and_agent_reply_is_broadcast() {
        let env = setup_work_env_with_script(
            true,
            false,
            script_with(|_ctx| faux_assistant_message("AGENT_WORK_REPLY", StopReason::Stop)),
        )
        .await;
        let channel_id = create_work_via_http(
            &env,
            json!({ "kind": "work", "name": "消息桥接" }),
        )
        .await;
        let agent_id = work_agent_id(&channel_id);
        let mut receiver = env.state.hub.subscribe();

        let (status, source) = call(
            &env.app,
            "POST",
            &format!("/api/channels/{channel_id}/messages"),
            Some("ui_owner"),
            Some(json!({ "content": "hello work agent" })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{source}");
        let source_id = source["id"].as_str().unwrap().to_string();

        let reply = wait_for_agent_reply(&env, &channel_id, &source_id).await;
        assert_eq!(reply.sender_kind, SenderKind::Agent);
        assert_eq!(reply.sender_id, format!("agent:{channel_id}"));
        assert_eq!(reply.sender_name, "Agent");
        assert_eq!(reply.content, "AGENT_WORK_REPLY");
        assert_eq!(
            reply.client_msg_id.as_deref(),
            Some(format!("work-reply:{source_id}").as_str())
        );
        assert_eq!(reply.reference_id.as_deref(), Some(source_id.as_str()));
        assert!(reply.thread_id.is_none());

        // The durable message.create event for the agent reply is broadcast to
        // online clients.
        let mut saw_agent_event = false;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while tokio::time::Instant::now() < deadline && !saw_agent_event {
            match tokio::time::timeout(Duration::from_millis(200), receiver.recv()).await {
                Ok(Ok(text)) => {
                    if let Ok(value) = serde_json::from_str::<Value>(&text) {
                        if value["type"] == "message.create"
                            && value["channel_id"] == channel_id
                            && value["data"]["sender_kind"] == "agent"
                            && value["data"]["sender_id"] == format!("agent:{channel_id}")
                            && value["data"]["client_msg_id"]
                                == format!("work-reply:{source_id}")
                        {
                            saw_agent_event = true;
                        }
                    }
                }
                _ => {}
            }
        }
        assert!(saw_agent_event, "agent reply message.create was not broadcast");

        // The interaction session received identity, message id and server
        // derived management metadata through the wake prompt payload.
        let interaction_path = env
            .controller
            .role_session(&agent_id, AutonomyRole::Interaction)
            .unwrap()
            .path
            .clone();
        let session = read_session(&interaction_path).unwrap();
        let prompt_text: String = session
            .entries
            .iter()
            .filter(|entry| {
                entry.get("type").and_then(Value::as_str) == Some("message")
                    && entry.pointer("/message/role").and_then(Value::as_str) == Some("user")
            })
            .map(crate::sessions::message_text)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            prompt_text.contains(&source_id),
            "source id missing in interaction session"
        );
        assert!(prompt_text.contains("senderName"));
        assert!(prompt_text.contains("canManage"));
        assert!(prompt_text.contains("\"canManage\":true"));

        // Owner and added member both see the reply on the shared timeline.
        let (status, _) = call(
            &env.app,
            "POST",
            &format!("/api/channels/{channel_id}/participants"),
            Some("ui_owner"),
            Some(json!({ "identity_id": "ui_bob" })),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        for identity in ["ui_owner", "ui_bob"] {
            let (status, messages) = call(
                &env.app,
                "GET",
                &format!("/api/channels/{channel_id}/messages"),
                Some(identity),
                None,
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{messages}");
            assert!(messages
                .as_array()
                .unwrap()
                .iter()
                .any(|message| message["id"] == reply.id));
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn work_multi_member_messages_share_one_interaction_session() {
        let env = setup_work_env_with_script(
            true,
            false,
            script_with(|_ctx| faux_assistant_message("SHARED_REPLY", StopReason::Stop)),
        )
        .await;
        let channel_id = create_work_via_http(
            &env,
            json!({ "kind": "work", "name": "多人对话" }),
        )
        .await;
        let agent_id = work_agent_id(&channel_id);
        let interaction_session_id = env
            .controller
            .session_id(&agent_id, AutonomyRole::Interaction)
            .unwrap()
            .unwrap();
        let (status, _) = call(
            &env.app,
            "POST",
            &format!("/api/channels/{channel_id}/participants"),
            Some("ui_owner"),
            Some(json!({ "identity_id": "ui_bob" })),
        )
        .await;
        assert_eq!(status, StatusCode::OK);

        let (status, first) = call(
            &env.app,
            "POST",
            &format!("/api/channels/{channel_id}/messages"),
            Some("ui_owner"),
            Some(json!({ "content": "first from owner" })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{first}");
        let first_id = first["id"].as_str().unwrap().to_string();

        let (status, second) = call(
            &env.app,
            "POST",
            &format!("/api/channels/{channel_id}/messages"),
            Some("ui_bob"),
            Some(json!({ "content": "second from bob" })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{second}");
        let second_id = second["id"].as_str().unwrap().to_string();

        let first_reply = wait_for_agent_reply(&env, &channel_id, &first_id).await;
        let second_reply = wait_for_agent_reply(&env, &channel_id, &second_id).await;
        assert_eq!(first_reply.content, "SHARED_REPLY");
        assert_eq!(second_reply.content, "SHARED_REPLY");
        assert_ne!(first_reply.id, second_reply.id);
        assert_eq!(
            env.controller
                .session_id(&agent_id, AutonomyRole::Interaction)
                .unwrap()
                .as_deref(),
            Some(interaction_session_id.as_str()),
            "all members must share one interaction session"
        );

        let interaction_path = env
            .controller
            .role_session(&agent_id, AutonomyRole::Interaction)
            .unwrap()
            .path
            .clone();
        let session_text = std::fs::read_to_string(&interaction_path).unwrap_or_default();
        assert!(session_text.contains(&first_id));
        assert!(session_text.contains(&second_id));
        assert!(session_text.contains("first from owner"));
        assert!(session_text.contains("second from bob"));

        for identity in ["ui_owner", "ui_bob"] {
            let (status, messages) = call(
                &env.app,
                "GET",
                &format!("/api/channels/{channel_id}/messages"),
                Some(identity),
                None,
            )
            .await;
            assert_eq!(status, StatusCode::OK);
            let ids: Vec<&str> = messages
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|message| message["id"].as_str())
                .collect();
            assert!(ids.contains(&first_reply.id.as_str()), "{identity}: {ids:?}");
            assert!(ids.contains(&second_reply.id.as_str()), "{identity}: {ids:?}");
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn work_duplicate_delivery_replay_and_restart_are_idempotent() {
        let env = setup_work_env_with_script(
            true,
            false,
            script_with(|_ctx| faux_assistant_message("IDEMPOTENT_REPLY", StopReason::Stop)),
        )
        .await;
        let channel_id = create_work_via_http(
            &env,
            json!({ "kind": "work", "name": "幂等" }),
        )
        .await;
        let agent_id = work_agent_id(&channel_id);

        let (status, source) = call(
            &env.app,
            "POST",
            &format!("/api/channels/{channel_id}/messages"),
            Some("ui_owner"),
            Some(json!({ "content": "retry me", "client_msg_id": "client-retry-1" })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{source}");
        let source_id = source["id"].as_str().unwrap().to_string();
        let reply = wait_for_agent_reply(&env, &channel_id, &source_id).await;
        let reply_id = reply.id.clone();
        assert_eq!(
            agent_replies(&timeline_messages(&env, &channel_id).await).len(),
            1
        );

        // HTTP idempotent replay returns the same message without re-delivering.
        let (status, replayed) = call(
            &env.app,
            "POST",
            &format!("/api/channels/{channel_id}/messages"),
            Some("ui_owner"),
            Some(json!({ "content": "retry me", "client_msg_id": "client-retry-1" })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{replayed}");
        assert_eq!(replayed["id"], source_id);

        // Direct adapter redelivery is deduplicated by the controller.
        let channel = store::get_channel(&env.pool, &channel_id).await.unwrap().unwrap();
        let source_message = store::get_message(&env.pool, &channel_id, &source_id)
            .await
            .unwrap()
            .unwrap();
        let duplicate = crate::channels::work::adapter::deliver_work_message_input(
            &env.pool,
            &env.controller,
            &channel,
            &source_message,
        )
        .await
        .unwrap();
        assert!(matches!(
            duplicate,
            Some(crate::autonomy::ReceiveOutcome::Duplicate)
        ));

        // Replay helper skips already-replied messages.
        let replayed_count = crate::channels::work::adapter::replay_unanswered_work_messages(
            &env.pool,
            &env.controller,
            &channel_id,
        )
        .await
        .unwrap();
        assert_eq!(replayed_count, 0);
        tokio::time::sleep(Duration::from_millis(100)).await;
        let messages = timeline_messages(&env, &channel_id).await;
        let replies = agent_replies(&messages);
        assert_eq!(replies.len(), 1);
        assert_eq!(replies[0].id, reply_id);

        // A user message written without adapter notification is picked up by
        // the replay helper once and then no longer replayed.
        let (unanswered, event) = store::create_message(
            &env.pool,
            NewMessage {
                channel_id: &channel_id,
                sender_id: "ui_owner",
                sender_kind: SenderKind::User,
                sender_name: "成员-_owner",
                content: "written before restart",
                embeds: &[],
                attachments: &[],
                mentions: &[],
                reference_id: None,
                client_msg_id: Some("pre-restart-msg"),
                external_id: None,
                thread_id: None,
            },
        )
        .await
        .unwrap();
        assert!(event.is_some());
        let replay_count = crate::channels::work::adapter::replay_unanswered_work_messages(
            &env.pool,
            &env.controller,
            &channel_id,
        )
        .await
        .unwrap();
        assert_eq!(replay_count, 1);
        let replay_reply = wait_for_agent_reply(&env, &channel_id, &unanswered.id).await;
        assert_eq!(replay_reply.content, "IDEMPOTENT_REPLY");
        assert_eq!(
            crate::channels::work::adapter::replay_unanswered_work_messages(
                &env.pool,
                &env.controller,
                &channel_id,
            )
            .await
            .unwrap(),
            0
        );

        // Fresh controller over the same state store/session files: replay
        // neither re-sends processed input nor writes another reply.
        let second_controller = second_controller_for_env(&env).await;
        assert_eq!(
            crate::channels::work::adapter::replay_unanswered_work_messages(
                &env.pool,
                &second_controller,
                &channel_id,
            )
            .await
            .unwrap(),
            0
        );
        let redelivery = crate::channels::work::adapter::deliver_work_message_input(
            &env.pool,
            &second_controller,
            &channel,
            &source_message,
        )
        .await
        .unwrap();
        assert!(matches!(
            redelivery,
            Some(crate::autonomy::ReceiveOutcome::Duplicate)
        ));
        tokio::time::sleep(Duration::from_millis(100)).await;
        let final_messages = timeline_messages(&env, &channel_id).await;
        let replies = agent_replies(&final_messages);
        assert_eq!(replies.len(), 2, "no duplicate replies after restart replay");
        let _ = agent_id;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn work_agent_and_system_messages_do_not_trigger_interaction_loop() {
        let env = setup_work_env_with_script(
            true,
            false,
            script_with(|_ctx| faux_assistant_message("UNEXPECTED_REPLY", StopReason::Stop)),
        )
        .await;
        let channel_id = create_work_via_http(
            &env,
            json!({ "kind": "work", "name": "防环" }),
        )
        .await;
        let agent_id = work_agent_id(&channel_id);
        let channel = store::get_channel(&env.pool, &channel_id).await.unwrap().unwrap();

        let (agent_message, _) = store::create_message(
            &env.pool,
            NewMessage {
                channel_id: &channel_id,
                sender_id: &format!("agent:{channel_id}"),
                sender_kind: SenderKind::Agent,
                sender_name: "Agent",
                content: "agent message must not loop",
                embeds: &[],
                attachments: &[],
                mentions: &[],
                reference_id: None,
                client_msg_id: Some("manual-agent"),
                external_id: None,
                thread_id: None,
            },
        )
        .await
        .unwrap();
        let (system_message, _) = store::create_message(
            &env.pool,
            NewMessage {
                channel_id: &channel_id,
                sender_id: "system",
                sender_kind: SenderKind::System,
                sender_name: "System",
                content: "system message must not loop",
                embeds: &[],
                attachments: &[],
                mentions: &[],
                reference_id: None,
                client_msg_id: Some("manual-system"),
                external_id: None,
                thread_id: None,
            },
        )
        .await
        .unwrap();

        for message in [&agent_message, &system_message] {
            let normalized = crate::channels::work::adapter::work_message_to_input(
                &env.pool,
                &channel,
                message,
            )
            .await
            .unwrap();
            assert!(normalized.is_none());
            let delivered = crate::channels::work::adapter::deliver_work_message_input(
                &env.pool,
                &env.controller,
                &channel,
                message,
            )
            .await
            .unwrap();
            assert!(delivered.is_none());
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
        assert_eq!(
            env.controller.pending_len(&agent_id, AutonomyRole::Interaction),
            0
        );
        assert!(!env
            .controller
            .is_role_running(&agent_id, AutonomyRole::Interaction));
        assert!(agent_replies(&timeline_messages(&env, &channel_id).await).is_empty());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn work_chat_still_works_when_paused_or_stopped_and_interaction_has_no_heavy_tools() {
        let env = setup_work_env_with_script(
            true,
            false,
            script_with(|_ctx| faux_assistant_message("STILL_AVAILABLE", StopReason::Stop)),
        )
        .await;
        let channel_id = create_work_via_http(
            &env,
            json!({ "kind": "work", "name": "暂停仍可聊" }),
        )
        .await;
        let agent_id = work_agent_id(&channel_id);
        assert_eq!(
            env.controller.state(&agent_id).unwrap().status,
            AutonomyStatus::Stopped
        );

        // Stopped: chat works, thinking/execution stay idle.
        let (status, stopped_source) = call(
            &env.app,
            "POST",
            &format!("/api/channels/{channel_id}/messages"),
            Some("ui_owner"),
            Some(json!({ "content": "chat while stopped" })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{stopped_source}");
        let stopped_reply = wait_for_agent_reply(
            &env,
            &channel_id,
            stopped_source["id"].as_str().unwrap(),
        )
        .await;
        assert_eq!(stopped_reply.content, "STILL_AVAILABLE");
        assert_eq!(
            env.controller.state(&agent_id).unwrap().status,
            AutonomyStatus::Stopped
        );
        assert!(!env
            .controller
            .is_role_running(&agent_id, AutonomyRole::Thinking));
        assert!(!env
            .controller
            .is_role_running(&agent_id, AutonomyRole::Execution));
        assert_eq!(env.controller.pending_len(&agent_id, AutonomyRole::Thinking), 0);
        assert_eq!(env.controller.pending_len(&agent_id, AutonomyRole::Execution), 0);

        // Paused with a goal: chat still works, no proactive thinking or
        // execution turn starts.
        env.controller
            .apply_controller_update(
                &agent_id,
                AutonomyPatch::new()
                    .status(AutonomyStatus::Paused)
                    .goal("paused but reachable"),
            )
            .unwrap();
        let (status, paused_source) = call(
            &env.app,
            "POST",
            &format!("/api/channels/{channel_id}/messages"),
            Some("ui_owner"),
            Some(json!({ "content": "chat while paused" })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{paused_source}");
        let paused_reply = wait_for_agent_reply(
            &env,
            &channel_id,
            paused_source["id"].as_str().unwrap(),
        )
        .await;
        assert_eq!(paused_reply.content, "STILL_AVAILABLE");
        assert_eq!(
            env.controller.state(&agent_id).unwrap().status,
            AutonomyStatus::Paused
        );
        assert!(!env
            .controller
            .is_role_running(&agent_id, AutonomyRole::Thinking));
        assert!(!env
            .controller
            .is_role_running(&agent_id, AutonomyRole::Execution));
        assert_eq!(env.controller.pending_len(&agent_id, AutonomyRole::Thinking), 0);
        assert_eq!(env.controller.pending_len(&agent_id, AutonomyRole::Execution), 0);

        // Interaction tool selection matches the role policy and never grants
        // heavy tools (bash/write/edit/codemode).
        let runtime = env
            .controller
            .role_session(&agent_id, AutonomyRole::Interaction)
            .unwrap();
        let session = read_session(&runtime.path).unwrap();
        let settings = resolve_session_settings(&session.entries, session.leaf_id().as_deref());
        let tools = settings.tool_selection.unwrap().tools;
        assert_eq!(
            tools,
            crate::autonomy::roles::role_allowed_tools(AutonomyRole::Interaction)
        );
        for forbidden in ["bash", "write", "edit", "codemode", "Agent"] {
            assert!(
                !tools.iter().any(|tool| tool == forbidden),
                "interaction must not have {forbidden}"
            );
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn work_chat_permission_uses_source_sender_identity() {
        let env = setup_work_env_with_script(
            true,
            false,
            script_with(|ctx| {
                let prompt = context_last_user_text(ctx);
                if prompt.contains("[Autonomy Role: interaction]") {
                    if !has_tool_result_after_last_user(ctx) {
                        if prompt.contains("OWNER_SET_GOAL") {
                            return tool_call_message(
                                AUTONOMY_STATE_UPDATE_TOOL,
                                json!({"goal": "owner goal", "rules": ["owner rule"]}),
                            );
                        }
                        if prompt.contains("ADMIN_SET_GOAL") {
                            return tool_call_message(
                                AUTONOMY_STATE_UPDATE_TOOL,
                                json!({"goal": "admin goal"}),
                            );
                        }
                        if prompt.contains("MEMBER_SET_GOAL") {
                            return tool_call_message(
                                AUTONOMY_STATE_UPDATE_TOOL,
                                json!({"goal": "member goal", "rules": ["member rule"]}),
                            );
                        }
                        if prompt.contains("MEMBER_PAUSE") {
                            return tool_call_message(
                                AUTONOMY_CONTROL_TOOL,
                                json!({"action": "pause"}),
                            );
                        }
                        if prompt.contains("MEMBER_SUMMARY") {
                            return tool_call_message(
                                AUTONOMY_STATE_UPDATE_TOOL,
                                json!({"interactionSummary": "member summary"}),
                            );
                        }
                    }
                    faux_assistant_message("CHAT_ONLY_REPLY", StopReason::Stop)
                } else {
                    faux_assistant_message("ok", StopReason::Stop)
                }
            }),
        )
        .await;
        let channel_id = create_work_via_http(
            &env,
            json!({ "kind": "work", "name": "对话权限" }),
        )
        .await;
        let agent_id = work_agent_id(&channel_id);
        let (status, _) = call(
            &env.app,
            "POST",
            &format!("/api/channels/{channel_id}/participants"),
            Some("ui_owner"),
            Some(json!({ "identity_id": "ui_bob" })),
        )
        .await;
        assert_eq!(status, StatusCode::OK);

        // Owner message can update goal/rules.
        let (status, owner_source) = call(
            &env.app,
            "POST",
            &format!("/api/channels/{channel_id}/messages"),
            Some("ui_owner"),
            Some(json!({ "content": "OWNER_SET_GOAL please" })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{owner_source}");
        let owner_reply = wait_for_agent_reply(
            &env,
            &channel_id,
            owner_source["id"].as_str().unwrap(),
        )
        .await;
        assert_eq!(owner_reply.content, "CHAT_ONLY_REPLY");
        let after_owner = env.controller.state(&agent_id).unwrap();
        assert_eq!(after_owner.goal, "owner goal");
        assert_eq!(after_owner.rules, vec!["owner rule".to_string()]);
        let revision_before_member = after_owner.revision;

        // Plain member cannot change goal/rules or control via tools.
        let (status, member_source) = call(
            &env.app,
            "POST",
            &format!("/api/channels/{channel_id}/messages"),
            Some("ui_bob"),
            Some(json!({ "content": "MEMBER_SET_GOAL please" })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{member_source}");
        let member_reply = wait_for_agent_reply(
            &env,
            &channel_id,
            member_source["id"].as_str().unwrap(),
        )
        .await;
        assert_eq!(member_reply.content, "CHAT_ONLY_REPLY");
        let after_member = env.controller.state(&agent_id).unwrap();
        assert_eq!(after_member.goal, "owner goal");
        assert_eq!(after_member.rules, vec!["owner rule".to_string()]);
        assert_eq!(after_member.revision, revision_before_member);

        let (status, pause_source) = call(
            &env.app,
            "POST",
            &format!("/api/channels/{channel_id}/messages"),
            Some("ui_bob"),
            Some(json!({ "content": "MEMBER_PAUSE please" })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{pause_source}");
        let pause_reply = wait_for_agent_reply(
            &env,
            &channel_id,
            pause_source["id"].as_str().unwrap(),
        )
        .await;
        assert_eq!(pause_reply.content, "CHAT_ONLY_REPLY");
        assert_eq!(
            env.controller.state(&agent_id).unwrap().status,
            AutonomyStatus::Stopped,
            "member control request must not pause the agent"
        );

        // Interaction summary remains writable even for a plain member.
        let (status, summary_source) = call(
            &env.app,
            "POST",
            &format!("/api/channels/{channel_id}/messages"),
            Some("ui_bob"),
            Some(json!({ "content": "MEMBER_SUMMARY please" })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{summary_source}");
        let summary_reply = wait_for_agent_reply(
            &env,
            &channel_id,
            summary_source["id"].as_str().unwrap(),
        )
        .await;
        assert_eq!(summary_reply.content, "CHAT_ONLY_REPLY");
        assert_eq!(
            env.controller.state(&agent_id).unwrap().interaction_summary,
            "member summary"
        );

        // Workspace admin source message is authorized to change goal.
        let (status, admin_source) = call(
            &env.app,
            "POST",
            &format!("/api/channels/{channel_id}/messages"),
            Some("ui_admin"),
            Some(json!({ "content": "ADMIN_SET_GOAL please" })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{admin_source}");
        let admin_reply = wait_for_agent_reply(
            &env,
            &channel_id,
            admin_source["id"].as_str().unwrap(),
        )
        .await;
        assert_eq!(admin_reply.content, "CHAT_ONLY_REPLY");
        assert_eq!(env.controller.state(&agent_id).unwrap().goal, "admin goal");

        let interaction_path = env
            .controller
            .role_session(&agent_id, AutonomyRole::Interaction)
            .unwrap()
            .path
            .clone();
        let session_text = std::fs::read_to_string(&interaction_path).unwrap_or_default();
        assert!(
            session_text.contains("permission denied"),
            "denied member tool calls should record a permission error"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn non_work_channel_messages_do_not_trigger_work_adapter() {
        let env = setup_work_env(true, false).await;
        let (status, chat) = call(
            &env.app,
            "POST",
            "/api/channels",
            Some("ui_owner"),
            Some(json!({ "name": "普通聊天" })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{chat}");
        let channel_id = chat["id"].as_str().unwrap().to_string();
        let (status, message) = call(
            &env.app,
            "POST",
            &format!("/api/channels/{channel_id}/messages"),
            Some("ui_owner"),
            Some(json!({ "content": "normal chat message" })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{message}");
        tokio::time::sleep(Duration::from_millis(150)).await;
        assert!(env.controller.store().list().unwrap().is_empty());
        let messages = timeline_messages(&env, &channel_id).await;
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].sender_kind, SenderKind::User);
        assert!(agent_replies(&messages).is_empty());
    }

    async fn work_state_events(
        pool: &DbPool,
        channel_id: &str,
    ) -> Vec<crate::channels::models::ChannelEvent> {
        store::events_since(pool, 0, 1000)
            .await
            .unwrap()
            .into_iter()
            .filter(|event| {
                event.kind == state::WORK_STATE_UPDATE_EVENT
                    && event.channel_id.as_deref() == Some(channel_id)
            })
            .collect()
    }

    async fn snapshot(
        env: &WorkTestEnv,
        channel_id: &str,
        identity: &str,
    ) -> Value {
        let (status, body) = call(
            &env.app,
            "GET",
            &format!("/api/channels/{channel_id}/work"),
            Some(identity),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        body
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn work_snapshot_projection_permissions_binding_errors_and_defaults() {
        let env = setup_work_env(true, false).await;
        let channel_id = create_work_via_http(
            &env,
            json!({
                "kind": "work",
                "name": "快照投影",
                "settings": { "thinking_interval_secs": 60 }
            }),
        )
        .await;
        let agent_id = work_agent_id(&channel_id);
        let (status, _) = call(
            &env.app,
            "POST",
            &format!("/api/channels/{channel_id}/participants"),
            Some("ui_owner"),
            Some(json!({ "identity_id": "ui_bob" })),
        )
        .await;
        assert_eq!(status, StatusCode::OK);

        let initial = snapshot(&env, &channel_id, "ui_owner").await;
        for identity in ["ui_owner", "ui_bob", "ui_admin"] {
            let body = snapshot(&env, &channel_id, identity).await;
            assert_eq!(body, initial, "snapshot must be identical for {identity}");
        }
        assert_eq!(initial["autonomy_agent_id"], agent_id);
        assert_eq!(initial["status"], "stopped");
        assert_eq!(initial["goal"], "");
        assert_eq!(initial["rules"], json!([]));
        assert_eq!(initial["plan"], json!([]));
        assert_eq!(initial["thinking_interval_secs"], 60);
        assert!(initial["next_think_at"].is_null());
        assert!(initial["current_execution"].is_null());
        assert!(initial["revision"].is_u64());
        assert!(initial["updated_at"].is_string());

        let (status, body) = call(
            &env.app,
            "GET",
            &format!("/api/channels/{channel_id}/work"),
            Some("ui_other"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{body}");

        let updated = env
            .controller
            .apply_controller_update(
                &agent_id,
                AutonomyPatch::new()
                    .goal("Projected goal")
                    .rules(vec!["Rule A".to_string(), "Rule B".to_string()])
                    .plan(vec!["Step 1".to_string(), "Step 2".to_string()])
                    .next_think_at(Some("2030-01-01T00:00:00.000Z")),
            )
            .unwrap();
        let projected = snapshot(&env, &channel_id, "ui_bob").await;
        assert_eq!(projected["goal"], "Projected goal");
        assert_eq!(projected["rules"], json!(["Rule A", "Rule B"]));
        assert_eq!(projected["plan"], json!(["Step 1", "Step 2"]));
        assert_eq!(projected["next_think_at"], "2030-01-01T00:00:00.000Z");
        assert_eq!(projected["status"], "stopped");
        assert_eq!(projected["revision"], updated.revision);
        assert_eq!(projected["updated_at"], updated.updated_at);
        let projected_text = projected.to_string();
        assert!(!projected_text.contains("sessions"));
        assert!(projected.get("interaction_summary").is_none());
        for session_id in [
            updated.sessions.interaction.as_deref(),
            updated.sessions.thinking.as_deref(),
            updated.sessions.execution.as_deref(),
        ]
        .into_iter()
        .flatten()
        {
            assert!(
                !projected_text.contains(session_id),
                "snapshot leaked session id {session_id}"
            );
        }

        // Default thinking interval when settings omit the field.
        let default_channel = create_work_via_http(
            &env,
            json!({ "kind": "work", "name": "默认间隔" }),
        )
        .await;
        assert_eq!(
            snapshot(&env, &default_channel, "ui_owner").await["thinking_interval_secs"],
            300
        );

        // Non-work channels reject the work endpoint explicitly.
        let (status, chat) = call(
            &env.app,
            "POST",
            "/api/channels",
            Some("ui_owner"),
            Some(json!({ "name": "普通聊天" })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{chat}");
        let chat_id = chat["id"].as_str().unwrap().to_string();
        let (status, body) = call(
            &env.app,
            "GET",
            &format!("/api/channels/{chat_id}/work"),
            Some("ui_owner"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(body["code"], "not_work_channel");

        // Missing binding is an explicit error and never creates a new agent.
        let default_agent = work_agent_id(&default_channel);
        assert!(env.controller.remove_agent(&default_agent).unwrap());
        let agents_before = env.controller.store().list().unwrap().len();
        let (status, body) = call(
            &env.app,
            "GET",
            &format!("/api/channels/{default_channel}/work"),
            Some("ui_owner"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert_eq!(body["code"], "work_binding_missing");
        assert_eq!(
            env.controller.store().list().unwrap().len(),
            agents_before,
            "missing binding must not silently create an agent"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn work_control_routes_enforce_owner_or_admin_permissions() {
        let env = setup_work_env(true, false).await;
        let channel_id = create_work_via_http(
            &env,
            json!({ "kind": "work", "name": "控制权限" }),
        )
        .await;
        let agent_id = work_agent_id(&channel_id);
        let (status, _) = call(
            &env.app,
            "POST",
            &format!("/api/channels/{channel_id}/participants"),
            Some("ui_owner"),
            Some(json!({ "identity_id": "ui_bob" })),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let before = env.controller.state(&agent_id).unwrap();

        for (method, uri, body) in [
            (
                "PATCH",
                format!("/api/channels/{channel_id}/work"),
                Some(json!({ "goal": "member hack" })),
            ),
            (
                "POST",
                format!("/api/channels/{channel_id}/work/start"),
                None,
            ),
            (
                "POST",
                format!("/api/channels/{channel_id}/work/pause"),
                None,
            ),
            (
                "POST",
                format!("/api/channels/{channel_id}/work/resume"),
                None,
            ),
            (
                "POST",
                format!("/api/channels/{channel_id}/work/stop"),
                None,
            ),
        ] {
            let (status, body) = call(&env.app, method, &uri, Some("ui_bob"), body).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{method} {uri} -> {body}");
            assert_eq!(body["code"], "forbidden");
        }
        assert_eq!(env.controller.state(&agent_id).unwrap(), before);

        // Owner and workspace admin both have control access.
        let (status, body) = call(
            &env.app,
            "PATCH",
            &format!("/api/channels/{channel_id}/work"),
            Some("ui_owner"),
            Some(json!({ "goal": "owner goal" })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["goal"], "owner goal");

        let (status, body) = call(
            &env.app,
            "POST",
            &format!("/api/channels/{channel_id}/work/start"),
            Some("ui_admin"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["status"], "active");

        for (identity, action, expected) in [
            ("ui_owner", "pause", "paused"),
            ("ui_admin", "resume", "active"),
            ("ui_owner", "stop", "stopped"),
        ] {
            let (status, body) = call(
                &env.app,
                "POST",
                &format!("/api/channels/{channel_id}/work/{action}"),
                Some(identity),
                None,
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{identity} {action}: {body}");
            assert_eq!(body["status"], expected);
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn work_lifecycle_start_pause_resume_stop_and_execution_abort() {
        let env = setup_work_env(true, false).await;
        let channel_id = create_work_via_http(
            &env,
            json!({ "kind": "work", "name": "生命周期" }),
        )
        .await;
        let agent_id = work_agent_id(&channel_id);

        assert_eq!(
            env.controller.state(&agent_id).unwrap().status,
            AutonomyStatus::Stopped
        );
        let (status, body) = call(
            &env.app,
            "POST",
            &format!("/api/channels/{channel_id}/work/start"),
            Some("ui_owner"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["status"], "active");
        assert!(body["next_think_at"].is_null());
        assert!(env.controller.state(&agent_id).unwrap().next_think_at.is_none());
        let future = chrono::Utc::now() + chrono::Duration::hours(1);
        assert_eq!(
            env.controller.tick_agent_at(&agent_id, future).unwrap(),
            crate::autonomy::TickOutcome::Skipped,
            "active without goal must stay idle"
        );

        // Setting the goal while active wakes thinking and schedules the next
        // proactive wake once the thinking turn settles.
        let (status, body) = call(
            &env.app,
            "PATCH",
            &format!("/api/channels/{channel_id}/work"),
            Some("ui_owner"),
            Some(json!({ "goal": "Lifecycle goal" })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["status"], "active");
        let thinking_path = env
            .controller
            .role_session(&agent_id, AutonomyRole::Thinking)
            .unwrap()
            .path
            .clone();
        assert!(
            wait_until(Duration::from_secs(8), || {
                std::fs::read_to_string(&thinking_path)
                    .map(|text| {
                        text.contains("Lifecycle goal")
                            && text.contains("requirement.updated")
                    })
                    .unwrap_or(false)
            })
            .await,
            "setting active goal must wake thinking"
        );
        assert!(wait_until(Duration::from_secs(8), || {
            env.controller.pending_len(&agent_id, AutonomyRole::Thinking) == 0
                && !env
                    .controller
                    .is_role_running(&agent_id, AutonomyRole::Thinking)
        })
        .await);
        assert!(wait_until(Duration::from_secs(8), || {
            env.controller
                .state(&agent_id)
                .unwrap()
                .next_think_at
                .is_some()
        })
        .await);

        let (status, body) = call(
            &env.app,
            "POST",
            &format!("/api/channels/{channel_id}/work/pause"),
            Some("ui_owner"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["status"], "paused");
        assert!(body["next_think_at"].is_null());
        assert_eq!(
            env.controller.tick_agent_at(&agent_id, future).unwrap(),
            crate::autonomy::TickOutcome::Skipped
        );
        let paused_revision = body["revision"].as_u64().unwrap();
        let (status, again) = call(
            &env.app,
            "POST",
            &format!("/api/channels/{channel_id}/work/pause"),
            Some("ui_owner"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{again}");
        assert_eq!(again["status"], "paused");
        assert_eq!(again["revision"], paused_revision, "pause must be idempotent");

        let (status, body) = call(
            &env.app,
            "POST",
            &format!("/api/channels/{channel_id}/work/resume"),
            Some("ui_owner"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["status"], "active");
        assert!(body["next_think_at"].is_string());

        // Stop settles a running execution and clears the schedule.
        env.controller
            .apply_controller_update(
                &agent_id,
                AutonomyPatch::new().execution(crate::autonomy::ExecutionPatch {
                    status: Some(crate::autonomy::ExecutionStatus::Running),
                    directive: Some("long running execution".to_string()),
                    ..Default::default()
                }),
            )
            .unwrap();
        let (status, stopped) = call(
            &env.app,
            "POST",
            &format!("/api/channels/{channel_id}/work/stop"),
            Some("ui_owner"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{stopped}");
        assert_eq!(stopped["status"], "stopped");
        assert!(stopped["next_think_at"].is_null());
        let state_after = env.controller.state(&agent_id).unwrap();
        assert_eq!(
            state_after.execution.status,
            crate::autonomy::ExecutionStatus::Failed
        );
        assert!(state_after.execution.error.contains("aborted"));
        assert!(state_after.next_think_at.is_none());
        let stopped_revision = stopped["revision"].as_u64().unwrap();
        let (status, again) = call(
            &env.app,
            "POST",
            &format!("/api/channels/{channel_id}/work/stop"),
            Some("ui_owner"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{again}");
        assert_eq!(again["revision"], stopped_revision, "stop must be idempotent");

        // Pausing a stopped agent is an explicit conflict and changes nothing.
        let before_conflict = env.controller.state(&agent_id).unwrap();
        let (status, body) = call(
            &env.app,
            "POST",
            &format!("/api/channels/{channel_id}/work/pause"),
            Some("ui_owner"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert_eq!(body["code"], "invalid_state_transition");
        assert_eq!(env.controller.state(&agent_id).unwrap(), before_conflict);

        // Starting from stopped with an existing goal reactivates and schedules.
        let (status, body) = call(
            &env.app,
            "POST",
            &format!("/api/channels/{channel_id}/work/start"),
            Some("ui_owner"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["status"], "active");
        assert!(body["next_think_at"].is_string());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn work_patch_goal_rules_revision_conflict_invalid_and_wake_thinking() {
        let env = setup_work_env(true, false).await;
        let channel_id = create_work_via_http(
            &env,
            json!({ "kind": "work", "name": "目标规则" }),
        )
        .await;
        let agent_id = work_agent_id(&channel_id);
        let before = env.controller.state(&agent_id).unwrap();

        let (status, body) = call(
            &env.app,
            "PATCH",
            &format!("/api/channels/{channel_id}/work"),
            Some("ui_owner"),
            Some(json!({ "goal": "First goal", "rules": ["r1", "r2"] })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["goal"], "First goal");
        assert_eq!(body["rules"], json!(["r1", "r2"]));
        assert_eq!(body["revision"], before.revision + 1);
        assert_eq!(body["status"], "stopped", "patch must not auto-start");
        assert_eq!(
            env.controller.pending_len(&agent_id, AutonomyRole::Thinking),
            1,
            "requirement event must stay queued while stopped"
        );

        let (status, body) = call(
            &env.app,
            "POST",
            &format!("/api/channels/{channel_id}/work/start"),
            Some("ui_owner"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let thinking_path = env
            .controller
            .role_session(&agent_id, AutonomyRole::Thinking)
            .unwrap()
            .path
            .clone();
        assert!(wait_until(Duration::from_secs(8), || {
            std::fs::read_to_string(&thinking_path)
                .map(|text| text.contains("First goal") && text.contains("requirement.updated"))
                .unwrap_or(false)
        })
        .await);
        assert!(wait_until(Duration::from_secs(8), || {
            env.controller.pending_len(&agent_id, AutonomyRole::Thinking) == 0
                && !env
                    .controller
                    .is_role_running(&agent_id, AutonomyRole::Thinking)
        })
        .await);

        let (status, body) = call(
            &env.app,
            "PATCH",
            &format!("/api/channels/{channel_id}/work"),
            Some("ui_owner"),
            Some(json!({ "rules": ["r3"] })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["rules"], json!(["r3"]));
        assert!(wait_until(Duration::from_secs(8), || {
            env.controller.pending_len(&agent_id, AutonomyRole::Thinking) == 0
                && !env
                    .controller
                    .is_role_running(&agent_id, AutonomyRole::Thinking)
        })
        .await);

        let current = env.controller.state(&agent_id).unwrap();
        let stale_revision = current.revision.saturating_sub(1);
        let (status, body) = call(
            &env.app,
            "PATCH",
            &format!("/api/channels/{channel_id}/work"),
            Some("ui_owner"),
            Some(json!({ "goal": "conflict goal", "revision": stale_revision })),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert_eq!(body["code"], "revision_conflict");
        assert_eq!(env.controller.state(&agent_id).unwrap(), current);

        let invalid_bodies = vec![
            json!({}),
            json!({ "unknown": 1 }),
            json!({ "rules": "not-an-array" }),
            json!({ "goal": 123 }),
            json!({ "revision": "bad" }),
            json!({ "revision": -1 }),
            json!({ "rules": ["x".repeat(2001)] }),
            json!({ "rules": (0..101).map(|i| i.to_string()).collect::<Vec<_>>() }),
        ];
        for invalid in invalid_bodies {
            let (status, body) = call(
                &env.app,
                "PATCH",
                &format!("/api/channels/{channel_id}/work"),
                Some("ui_owner"),
                Some(invalid.clone()),
            )
            .await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{invalid} -> {body}");
            assert_eq!(body["code"], "invalid_work_patch", "{invalid} -> {body}");
        }
        assert_eq!(env.controller.state(&agent_id).unwrap(), current);

        // Clearing with an empty string stops the proactive loop.
        let (status, body) = call(
            &env.app,
            "PATCH",
            &format!("/api/channels/{channel_id}/work"),
            Some("ui_owner"),
            Some(json!({ "goal": "" })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["goal"], "");
        assert!(body["next_think_at"].is_null());
        assert_eq!(body["status"], "active");
        assert_eq!(
            env.controller.pending_len(&agent_id, AutonomyRole::Thinking),
            0
        );
        let future = chrono::Utc::now() + chrono::Duration::hours(1);
        assert_eq!(
            env.controller.tick_agent_at(&agent_id, future).unwrap(),
            crate::autonomy::TickOutcome::Skipped
        );

        // Setting a goal while active wakes thinking; null also clears it.
        let (status, body) = call(
            &env.app,
            "PATCH",
            &format!("/api/channels/{channel_id}/work"),
            Some("ui_owner"),
            Some(json!({ "goal": "Active wake goal" })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(wait_until(Duration::from_secs(8), || {
            std::fs::read_to_string(&thinking_path)
                .map(|text| text.contains("Active wake goal"))
                .unwrap_or(false)
        })
        .await);
        let (status, body) = call(
            &env.app,
            "PATCH",
            &format!("/api/channels/{channel_id}/work"),
            Some("ui_owner"),
            Some(json!({ "goal": null })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["goal"], "");
        assert!(body["next_think_at"].is_null());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn work_thinking_interval_settings_sync_defaults_and_reschedule() {
        let env = setup_work_env(true, false).await;
        let channel_id = create_work_via_http(
            &env,
            json!({
                "kind": "work",
                "name": "间隔同步",
                "settings": { "thinking_interval_secs": 60 }
            }),
        )
        .await;
        let agent_id = work_agent_id(&channel_id);
        assert_eq!(
            env.controller.thinking_interval(&agent_id),
            Some(Duration::from_secs(60))
        );
        assert_eq!(
            env.controller.effective_thinking_interval(&agent_id),
            Duration::from_secs(60)
        );

        let default_channel = create_work_via_http(
            &env,
            json!({ "kind": "work", "name": "默认间隔同步" }),
        )
        .await;
        assert_eq!(
            env.controller.thinking_interval(&work_agent_id(&default_channel)),
            Some(Duration::from_secs(300))
        );
        assert_eq!(
            snapshot(&env, &default_channel, "ui_owner").await["thinking_interval_secs"],
            300
        );

        let (status, body) = call(
            &env.app,
            "PATCH",
            &format!("/api/channels/{channel_id}/settings"),
            Some("ui_owner"),
            Some(json!({ "thinking_interval_secs": 120 })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["settings"]["thinking_interval_secs"], 120);
        assert_eq!(
            env.controller.thinking_interval(&agent_id),
            Some(Duration::from_secs(120))
        );
        assert_eq!(
            snapshot(&env, &channel_id, "ui_owner").await["thinking_interval_secs"],
            120
        );

        for invalid in [
            json!({ "thinking_interval_secs": 0 }),
            json!({ "thinking_interval_secs": 86_401 }),
            json!({ "thinking_interval_secs": "bad" }),
        ] {
            let (status, body) = call(
                &env.app,
                "PATCH",
                &format!("/api/channels/{channel_id}/settings"),
                Some("ui_owner"),
                Some(invalid.clone()),
            )
            .await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{invalid} -> {body}");
            assert_eq!(body["code"], "invalid_settings");
        }
        let channel = store::get_channel(&env.pool, &channel_id).await.unwrap().unwrap();
        assert_eq!(channel.settings["thinking_interval_secs"], 120);
        assert_eq!(
            env.controller.thinking_interval(&agent_id),
            Some(Duration::from_secs(120))
        );

        // Active + goal reschedules next_think_at when the interval changes.
        let (status, _) = call(
            &env.app,
            "PATCH",
            &format!("/api/channels/{channel_id}/work"),
            Some("ui_owner"),
            Some(json!({ "goal": "Interval goal" })),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let (status, _) = call(
            &env.app,
            "POST",
            &format!("/api/channels/{channel_id}/work/start"),
            Some("ui_owner"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(wait_until(Duration::from_secs(8), || {
            env.controller.pending_len(&agent_id, AutonomyRole::Thinking) == 0
                && !env
                    .controller
                    .is_role_running(&agent_id, AutonomyRole::Thinking)
                && env.controller.state(&agent_id).unwrap().next_think_at.is_some()
        })
        .await);
        let old_next = env
            .controller
            .state(&agent_id)
            .unwrap()
            .next_think_at
            .unwrap();

        let (status, body) = call(
            &env.app,
            "PATCH",
            &format!("/api/channels/{channel_id}/settings"),
            Some("ui_owner"),
            Some(json!({ "thinking_interval_secs": 600 })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(
            env.controller.thinking_interval(&agent_id),
            Some(Duration::from_secs(600))
        );
        let new_next = env
            .controller
            .state(&agent_id)
            .unwrap()
            .next_think_at
            .expect("active+goal reschedules next_think_at");
        assert_ne!(new_next, old_next);
        let old_dt = chrono::DateTime::parse_from_rfc3339(&old_next).unwrap();
        let new_dt = chrono::DateTime::parse_from_rfc3339(&new_next).unwrap();
        assert!(new_dt > old_dt, "new interval must move next_think_at later");

        // Paused/goal-less agents are not scheduled by an interval change.
        let (status, _) = call(
            &env.app,
            "POST",
            &format!("/api/channels/{channel_id}/work/pause"),
            Some("ui_owner"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let (status, _) = call(
            &env.app,
            "PATCH",
            &format!("/api/channels/{channel_id}/settings"),
            Some("ui_owner"),
            Some(json!({ "thinking_interval_secs": 30 })),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            env.controller.thinking_interval(&agent_id),
            Some(Duration::from_secs(30))
        );
        assert!(env.controller.state(&agent_id).unwrap().next_think_at.is_none());
        assert!(env
            .controller
            .set_thinking_interval("missing-agent", Duration::from_secs(10))
            .is_err());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn work_state_events_are_low_volume_synced_broadcast_merged_and_recoverable() {
        let env = setup_work_env(true, false).await;
        let channel_id = create_work_via_http(
            &env,
            json!({ "kind": "work", "name": "状态事件" }),
        )
        .await;
        let agent_id = work_agent_id(&channel_id);
        let (status, _) = call(
            &env.app,
            "POST",
            &format!("/api/channels/{channel_id}/participants"),
            Some("ui_owner"),
            Some(json!({ "identity_id": "ui_bob" })),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let mut receiver = env.state.hub.subscribe();

        let (status, _) = call(
            &env.app,
            "PATCH",
            &format!("/api/channels/{channel_id}/work"),
            Some("ui_owner"),
            Some(json!({ "goal": "Secret event goal" })),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let (status, active) = call(
            &env.app,
            "POST",
            &format!("/api/channels/{channel_id}/work/start"),
            Some("ui_owner"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{active}");
        let active_revision = active["revision"].as_u64().unwrap();

        let events = work_state_events(&env.pool, &channel_id).await;
        assert!(!events.is_empty(), "expected work.state.update events");
        let last = events.last().unwrap();
        assert_eq!(last.kind, "work.state.update");
        assert_eq!(last.channel_id.as_deref(), Some(channel_id.as_str()));
        let data = last.data.as_object().expect("event data object");
        let mut keys: Vec<&str> = data.keys().map(String::as_str).collect();
        keys.sort();
        assert_eq!(keys, vec!["autonomy_agent_id", "revision", "status"]);
        assert_eq!(last.data["autonomy_agent_id"], agent_id);
        assert_eq!(last.data["revision"], active_revision);
        assert_eq!(last.data["status"], "active");
        let serialized = serde_json::to_string(&last).unwrap();
        assert!(!serialized.contains("Secret event goal"));
        assert!(!serialized.contains("plan"));
        assert!(!serialized.contains("sessions"));
        for session_id in [
            env.controller
                .session_id(&agent_id, AutonomyRole::Interaction)
                .unwrap(),
            env.controller
                .session_id(&agent_id, AutonomyRole::Thinking)
                .unwrap(),
            env.controller
                .session_id(&agent_id, AutonomyRole::Execution)
                .unwrap(),
        ]
        .into_iter()
        .flatten()
        {
            assert!(!serialized.contains(&session_id));
        }

        // Hub subscribers receive the low-volume broadcast.
        let mut saw_broadcast = false;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while tokio::time::Instant::now() < deadline && !saw_broadcast {
            if let Ok(Ok(text)) = tokio::time::timeout(Duration::from_millis(200), receiver.recv()).await {
                if let Ok(value) = serde_json::from_str::<Value>(&text) {
                    if value["type"] == "work.state.update"
                        && value["channel_id"] == channel_id
                        && value["data"]["revision"] == active_revision
                    {
                        saw_broadcast = true;
                    }
                }
            }
        }
        assert!(saw_broadcast, "work.state.update was not broadcast on hub");

        // Sync returns the event to participants and hides it from non-participants.
        for identity in ["ui_owner", "ui_bob"] {
            let (status, sync) = call(
                &env.app,
                "GET",
                "/api/channels/sync?since=0",
                Some(identity),
                None,
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{sync}");
            assert!(sync["events"]
                .as_array()
                .unwrap()
                .iter()
                .any(|event| {
                    event["type"] == "work.state.update"
                        && event["channel_id"] == channel_id
                        && event["data"]["revision"] == active_revision
                }));
        }
        let (status, sync) = call(
            &env.app,
            "GET",
            "/api/channels/sync?since=0",
            Some("ui_other"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{sync}");
        assert!(sync["events"]
            .as_array()
            .unwrap()
            .iter()
            .all(|event| event["channel_id"] != channel_id));

        // Let the thinking turn triggered by start finish before measuring
        // observer coalescing so its schedule write cannot race the baseline.
        assert!(wait_until(Duration::from_secs(8), || {
            env.controller.pending_len(&agent_id, AutonomyRole::Thinking) == 0
                && !env
                    .controller
                    .is_role_running(&agent_id, AutonomyRole::Thinking)
                && env.controller.state(&agent_id).unwrap().next_think_at.is_some()
        })
        .await);

        // Rapid observer-driven updates merge into fewer durable events whose
        // final revision matches the latest state.
        let baseline = work_state_events(&env.pool, &channel_id).await.len();
        let start_revision = env.controller.state(&agent_id).unwrap().revision;
        for index in 0..5 {
            env.controller
                .apply_controller_update(
                    &agent_id,
                    AutonomyPatch::new().plan(vec![format!("merge step {index}")]),
                )
                .unwrap();
        }
        let final_state = env.controller.state(&agent_id).unwrap();
        assert_eq!(final_state.revision, start_revision + 5);
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        loop {
            let events = work_state_events(&env.pool, &channel_id).await;
            if events.len() > baseline
                && events
                    .last()
                    .is_some_and(|event| event.data["revision"] == final_state.revision)
            {
                break;
            }
            if tokio::time::Instant::now() >= deadline {
                panic!("merged work.state.update did not arrive: {events:?}");
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        tokio::time::sleep(Duration::from_millis(120)).await;
        let merged = work_state_events(&env.pool, &channel_id).await;
        let added = merged.len() - baseline;
        assert!(added >= 1 && added < 5, "expected merged events, added {added}");
        assert_eq!(
            merged.last().unwrap().data["revision"],
            final_state.revision
        );
        let revisions: Vec<u64> = merged
            .iter()
            .filter_map(|event| event.data["revision"].as_u64())
            .collect();
        assert!(
            revisions.windows(2).all(|pair| pair[0] <= pair[1]),
            "event revisions must not go backwards: {revisions:?}"
        );

        // Disconnect/reconnect: incremental sync from the last cursor delivers
        // the newest event, and re-fetching /work yields the same revision.
        let cursor = store::latest_seq(&env.pool).await.unwrap();
        let (status, stopped) = call(
            &env.app,
            "POST",
            &format!("/api/channels/{channel_id}/work/stop"),
            Some("ui_owner"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{stopped}");
        let (status, sync) = call(
            &env.app,
            "GET",
            &format!("/api/channels/sync?since={cursor}"),
            Some("ui_owner"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{sync}");
        let latest_event = sync["events"]
            .as_array()
            .unwrap()
            .iter()
            .rev()
            .find(|event| {
                event["type"] == "work.state.update" && event["channel_id"] == channel_id
            })
            .expect("sync must deliver the newest work.state.update");
        assert_eq!(latest_event["data"]["status"], "stopped");
        assert_eq!(latest_event["data"]["revision"], stopped["revision"]);
        let refetched = snapshot(&env, &channel_id, "ui_owner").await;
        assert_eq!(refetched["status"], "stopped");
        assert_eq!(refetched["revision"], stopped["revision"]);
        assert_eq!(latest_event["data"]["revision"], refetched["revision"]);
    }


    async fn record_threads(
        env: &WorkTestEnv,
        channel_id: &str,
    ) -> Vec<crate::channels::models::Thread> {
        crate::channels::threads::list_threads(&env.pool, channel_id, true, None, 50)
            .await
            .unwrap()
    }

    fn work_execution_meta(thread: &crate::channels::models::Thread) -> Value {
        thread
            .settings
            .get(crate::channels::work::records::WORK_EXECUTION_SETTINGS_KEY)
            .cloned()
            .unwrap_or(Value::Null)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn execution_runs_create_readonly_records_snapshot_interval_and_permissions() {
        let env = setup_work_env_with_script(
            true,
            false,
            script_with(|ctx| {
                let prompt = context_last_user_text(ctx);
                if prompt.contains("[Autonomy Role: execution]") {
                    if prompt.contains("FIRST_RUN_MARKER") {
                        std::thread::sleep(Duration::from_millis(350));
                        return faux_assistant_message("FIRST_RUN_RESULT", StopReason::Stop);
                    }
                    if prompt.contains("SECOND_RUN_MARKER") {
                        return faux_assistant_message("SECOND_RUN_RESULT", StopReason::Stop);
                    }
                    return faux_assistant_message("EXEC_DEFAULT", StopReason::Stop);
                }
                faux_assistant_message("ok", StopReason::Stop)
            }),
        )
        .await;
        let channel_id = create_work_via_http(
            &env,
            json!({ "kind": "work", "name": "执行记录" }),
        )
        .await;
        let agent_id = work_agent_id(&channel_id);
        let (status, _) = call(
            &env.app,
            "POST",
            &format!("/api/channels/{channel_id}/participants"),
            Some("ui_owner"),
            Some(json!({ "identity_id": "ui_bob" })),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let mut receiver = env.state.hub.subscribe();

        env.controller
            .apply_controller_update(
                &agent_id,
                AutonomyPatch::new()
                    .status(AutonomyStatus::Active)
                    .execution(crate::autonomy::ExecutionPatch {
                    status: Some(crate::autonomy::ExecutionStatus::Running),
                    directive: Some("STATE_DIRECTIVE_ONE".to_string()),
                    result: Some(String::new()),
                    error: Some(String::new()),
                    ..Default::default()
                }),
            )
            .unwrap();
        env.controller
            .route_event(
                &agent_id,
                AutonomyEvent::execution_directive("thinking", "FIRST_RUN_MARKER run")
                    .with_id("evt-first-run"),
            )
            .unwrap();

        // Wait for the running record thread created before the turn starts.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        loop {
            let threads = record_threads(&env, &channel_id).await;
            if threads.iter().any(|thread| {
                thread
                    .settings
                    .get("work_execution")
                    .and_then(|meta| meta.get("status"))
                    .and_then(Value::as_str)
                    == Some("running")
            }) {
                break;
            }
            if tokio::time::Instant::now() >= deadline {
                panic!("running record thread was not created");
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }

        let running_threads = record_threads(&env, &channel_id).await;
        assert_eq!(running_threads.len(), 1);
        let running_thread = running_threads[0].clone();
        let running_id = running_thread.id.clone();
        assert!(running_thread.locked);
        assert!(running_thread.root_message_id.is_none());
        assert!(!running_thread.is_private);
        assert_eq!(running_thread.owner_identity_id, "ui_owner");
        let running_meta = work_execution_meta(&running_thread);
        assert_eq!(running_meta["session_id"], env.controller.session_id(&agent_id, AutonomyRole::Execution).unwrap().unwrap());
        assert_eq!(running_meta["run_id"].as_str().unwrap().starts_with("run_"), true);
        assert_eq!(running_meta["autonomy_agent_id"], agent_id);
        assert_eq!(running_meta["role"], "execution");
        assert_eq!(running_meta["status"], "running");
        assert_eq!(running_meta["directive"], "STATE_DIRECTIVE_ONE");
        assert!(running_meta["started_at"].is_string());
        assert!(running_meta["finished_at"].is_null());
        assert!(running_meta["entry_start"].as_u64().is_some());

        // Snapshot current_execution and participant-only session interval.
        let running_snapshot = snapshot(&env, &channel_id, "ui_owner").await;
        assert_eq!(
            running_snapshot["current_execution"]["thread_id"],
            running_id
        );
        assert_eq!(
            running_snapshot["current_execution"]["run_id"],
            running_meta["run_id"]
        );
        assert_eq!(running_snapshot["current_execution"]["status"], "running");
        assert_eq!(
            running_snapshot["current_execution"]["session_id"],
            running_meta["session_id"]
        );
        assert!(running_snapshot["current_execution"]["started_at"].is_string());
        let _ = snapshot(&env, &channel_id, "ui_bob").await;

        let (status, live) = call(
            &env.app,
            "GET",
            &format!("/api/channels/{channel_id}/work/threads/{running_id}/session"),
            Some("ui_owner"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{live}");
        assert_eq!(live["run_id"], running_meta["run_id"]);
        assert_eq!(live["session_id"], running_meta["session_id"]);
        assert_eq!(live["status"], "running");
        assert_eq!(live["running"], true);
        assert!(live["entries"].is_array());

        for (method, uri) in [
            (
                "GET",
                format!("/api/channels/{channel_id}/work/threads/{running_id}/session"),
            ),
            (
                "GET",
                format!("/api/channels/{channel_id}/work"),
            ),
            (
                "GET",
                format!("/api/threads/{running_id}"),
            ),
        ] {
            let (status, body) = call(&env.app, method, &uri, Some("ui_other"), None).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{method} {uri} -> {body}");
        }

        // Wait for the run to finish and the record to be updated.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
        loop {
            let thread = crate::channels::threads::get_thread(&env.pool, &running_id)
                .await
                .unwrap()
                .unwrap();
            if work_execution_meta(&thread)["status"].as_str() == Some("succeeded") {
                break;
            }
            if tokio::time::Instant::now() >= deadline {
                panic!("execution record did not reach succeeded");
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }

        let finished_thread = crate::channels::threads::get_thread(&env.pool, &running_id)
            .await
            .unwrap()
            .unwrap();
        let finished_meta = work_execution_meta(&finished_thread);
        assert_eq!(finished_meta["status"], "succeeded");
        assert_eq!(finished_meta["summary"], "FIRST_RUN_RESULT");
        assert!(finished_meta["error"].is_null());
        assert!(finished_meta["finished_at"].is_string());
        let entry_start = finished_meta["entry_start"].as_u64().unwrap();
        let entry_end = finished_meta["entry_end"].as_u64().unwrap();
        assert!(entry_end > entry_start);
        assert!(finished_thread.locked);
        assert!(finished_thread.updated_at > running_thread.updated_at);

        let after_snapshot = snapshot(&env, &channel_id, "ui_owner").await;
        assert!(after_snapshot["current_execution"].is_null());

        // Broadcast thread.create and thread.update events reached the hub.
        let mut saw_create = false;
        let mut saw_update = false;
        let deadline = tokio::time::Instant::now() + Duration::from_millis(500);
        while tokio::time::Instant::now() < deadline {
            match tokio::time::timeout(Duration::from_millis(50), receiver.recv()).await {
                Ok(Ok(text)) => {
                    if let Ok(value) = serde_json::from_str::<Value>(&text) {
                        if value["channel_id"] == channel_id
                            && value["data"]["id"] == running_id
                        {
                            if value["type"] == "thread.create" {
                                saw_create = true;
                            }
                            if value["type"] == "thread.update" {
                                saw_update = true;
                            }
                        }
                    }
                }
                _ => {}
            }
            if saw_create && saw_update {
                break;
            }
        }
        assert!(saw_create, "thread.create was not broadcast");
        assert!(saw_update, "thread.update was not broadcast");
        let events: Vec<crate::channels::models::ChannelEvent> =
            store::events_since(&env.pool, 0, 1000).await.unwrap();
        assert!(events.iter().any(|event| {
            event.kind == "thread.create"
                && event.channel_id.as_deref() == Some(channel_id.as_str())
        }));
        assert!(events.iter().any(|event| {
            event.kind == "thread.update"
                && event.channel_id.as_deref() == Some(channel_id.as_str())
        }));

        // Finished interval contains only the first run's entries.
        let (status, replay) = call(
            &env.app,
            "GET",
            &format!("/api/channels/{channel_id}/work/threads/{running_id}/session"),
            Some("ui_bob"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{replay}");
        assert_eq!(replay["running"], false);
        assert_eq!(replay["entry_start"], entry_start);
        assert_eq!(replay["entry_end"], entry_end);
        let replay_entries = replay["entries"].as_array().unwrap();
        assert_eq!(replay_entries.len() as u64, entry_end - entry_start);
        let replay_text = replay_entries
            .iter()
            .map(Value::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(replay_text.contains("FIRST_RUN_MARKER"), "{replay_text}");
        assert!(replay_text.contains("FIRST_RUN_RESULT"), "{replay_text}");
        assert!(!replay_text.contains("SECOND_RUN_MARKER"), "{replay_text}");

        // Second run gets its own thread and a disjoint entry interval.
        env.controller
            .apply_controller_update(
                &agent_id,
                AutonomyPatch::new().execution(crate::autonomy::ExecutionPatch {
                    status: Some(crate::autonomy::ExecutionStatus::Running),
                    directive: Some(String::new()),
                    result: Some(String::new()),
                    error: Some(String::new()),
                    ..Default::default()
                }),
            )
            .unwrap();
        env.controller
            .route_event(
                &agent_id,
                AutonomyEvent::execution_directive("thinking", "SECOND_RUN_MARKER run")
                    .with_id("evt-second-run"),
            )
            .unwrap();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
        loop {
            let threads = record_threads(&env, &channel_id).await;
            if threads.len() == 2
                && threads.iter().any(|thread| {
                    work_execution_meta(thread)["run_id"].as_str()
                        != running_meta["run_id"].as_str()
                        && work_execution_meta(thread)["status"].as_str() == Some("succeeded")
                })
            {
                break;
            }
            if tokio::time::Instant::now() >= deadline {
                panic!("second execution record did not finish");
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let all_threads = record_threads(&env, &channel_id).await;
        assert_eq!(all_threads.len(), 2);
        let second = all_threads
            .iter()
            .find(|thread| thread.id != running_id)
            .unwrap()
            .clone();
        let second_meta = work_execution_meta(&second);
        assert_eq!(second_meta["status"], "succeeded");
        assert_eq!(second_meta["summary"], "SECOND_RUN_RESULT");
        assert_eq!(second_meta["directive"], "SECOND_RUN_MARKER run");
        let second_start = second_meta["entry_start"].as_u64().unwrap();
        let second_end = second_meta["entry_end"].as_u64().unwrap();
        assert!(second_start >= entry_end, "run intervals must not overlap");
        let (status, second_replay) = call(
            &env.app,
            "GET",
            &format!("/api/channels/{channel_id}/work/threads/{}/session", second.id),
            Some("ui_owner"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{second_replay}");
        let second_entries = second_replay["entries"].as_array().unwrap();
        assert_eq!(second_entries.len() as u64, second_end - second_start);
        let second_text = second_entries
            .iter()
            .map(Value::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(second_text.contains("SECOND_RUN_MARKER"), "{second_text}");
        assert!(second_text.contains("SECOND_RUN_RESULT"), "{second_text}");
        assert!(!second_text.contains("FIRST_RUN_MARKER"), "{second_text}");

        // Thread list (history view) returns record metadata for participants.
        let (status, listed) = call(
            &env.app,
            "GET",
            &format!("/api/channels/{channel_id}/threads"),
            Some("ui_bob"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{listed}");
        let listed = listed.as_array().unwrap();
        assert_eq!(listed.len(), 2);
        for item in listed {
            assert!(item["settings"]["work_execution"].is_object());
            assert!(item["locked"].as_bool().unwrap());
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn work_execution_record_readonly_protection_and_archive_retention() {
        let env = setup_work_env(true, false).await;
        let channel_id = create_work_via_http(
            &env,
            json!({ "kind": "work", "name": "只读记录" }),
        )
        .await;
        let record_id = create_record_thread_via_store(&env, &channel_id, "record").await;
        let before = crate::channels::threads::get_thread(&env.pool, &record_id)
            .await
            .unwrap()
            .unwrap();
        let before_meta = work_execution_meta(&before);

        // Work channels reject manual thread creation both standalone and from
        // an existing main-timeline message.
        let (status, body) = call(
            &env.app,
            "POST",
            &format!("/api/channels/{channel_id}/threads"),
            Some("ui_owner"),
            Some(json!({ "name": "manual" })),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(body["code"], "work_threads_read_only");

        let (_, message) = call(
            &env.app,
            "POST",
            &format!("/api/channels/{channel_id}/messages"),
            Some("ui_owner"),
            Some(json!({ "content": "root" })),
        )
        .await;
        let message_id = message["id"].as_str().unwrap().to_string();
        let (status, body) = call(
            &env.app,
            "POST",
            &format!("/api/channels/{channel_id}/messages/{message_id}/thread"),
            Some("ui_owner"),
            Some(json!({ "name": "manual" })),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(body["code"], "work_threads_read_only");
        assert_eq!(record_threads(&env, &channel_id).await.len(), 1);

        // No messages may be posted into an execution record thread.
        let (status, body) = call(
            &env.app,
            "POST",
            &format!("/api/threads/{record_id}/messages"),
            Some("ui_owner"),
            Some(json!({ "content": "interfere" })),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(body["code"], "work_thread_read_only");
        let (_, messages) = call(
            &env.app,
            "GET",
            &format!("/api/threads/{record_id}/messages"),
            Some("ui_owner"),
            None,
        )
        .await;
        assert!(messages.as_array().unwrap().is_empty());

        // PATCH cannot overwrite internal settings or unlock the record.
        let (status, body) = call(
            &env.app,
            "PATCH",
            &format!("/api/threads/{record_id}"),
            Some("ui_owner"),
            Some(json!({ "settings": { "work_execution": { "status": "tampered" } } })),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(body["code"], "work_execution_readonly");
        let (status, body) = call(
            &env.app,
            "PATCH",
            &format!("/api/threads/{record_id}"),
            Some("ui_owner"),
            Some(json!({ "settings": { "other": true } })),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(body["code"], "work_execution_readonly");
        let (status, body) = call(
            &env.app,
            "PATCH",
            &format!("/api/threads/{record_id}"),
            Some("ui_owner"),
            Some(json!({ "locked": false })),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(body["code"], "work_execution_readonly");
        let still = crate::channels::threads::get_thread(&env.pool, &record_id)
            .await
            .unwrap()
            .unwrap();
        assert!(still.locked);
        assert_eq!(work_execution_meta(&still), before_meta);

        // Ordinary fields remain editable and keep the metadata intact.
        let (status, renamed) = call(
            &env.app,
            "PATCH",
            &format!("/api/threads/{record_id}"),
            Some("ui_owner"),
            Some(json!({ "name": "renamed record" })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{renamed}");
        assert_eq!(renamed["name"], "renamed record");
        assert!(renamed["locked"].as_bool().unwrap());
        assert_eq!(renamed["settings"]["work_execution"], before_meta);

        // Janitor skips execution records even when they are very old.
        sqlx::query("UPDATE threads SET updated_at = ? WHERE id = ?")
            .bind("2000-01-01T00:00:00.000Z")
            .bind(&record_id)
            .execute(&env.pool)
            .await
            .unwrap();
        let events = crate::channels::threads::archive_idle(&env.pool)
            .await
            .unwrap();
        assert!(!events.iter().any(|event| {
            event.kind == "thread.update"
                && event.data.get("id").and_then(Value::as_str) == Some(record_id.as_str())
        }));
        let after_janitor = crate::channels::threads::get_thread(&env.pool, &record_id)
            .await
            .unwrap()
            .unwrap();
        assert!(!after_janitor.archived);

        // Manual archiving remains available and include_archived retrieves it
        // with terminal metadata intact.
        let (status, archived) = call(
            &env.app,
            "PATCH",
            &format!("/api/threads/{record_id}"),
            Some("ui_owner"),
            Some(json!({ "archived": true })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{archived}");
        assert!(archived["archived"].as_bool().unwrap());
        let (_, active_list) = call(
            &env.app,
            "GET",
            &format!("/api/channels/{channel_id}/threads"),
            Some("ui_owner"),
            None,
        )
        .await;
        assert!(active_list.as_array().unwrap().is_empty());
        let (status, archived_list) = call(
            &env.app,
            "GET",
            &format!("/api/channels/{channel_id}/threads?include_archived=1"),
            Some("ui_owner"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{archived_list}");
        let archived_list = archived_list.as_array().unwrap();
        assert_eq!(archived_list.len(), 1);
        assert_eq!(archived_list[0]["id"], record_id);
        assert_eq!(
            archived_list[0]["settings"]["work_execution"]["status"],
            "succeeded"
        );
        assert_eq!(
            archived_list[0]["settings"]["work_execution"]["summary"],
            "record summary"
        );
        assert_eq!(archived_list[0]["settings"]["work_execution"], before_meta);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn work_execution_observer_failed_aborted_idempotence_and_session_auth() {
        let env = setup_work_env(true, false).await;
        let channel_id = create_work_via_http(
            &env,
            json!({ "kind": "work", "name": "observer 记录" }),
        )
        .await;
        let agent_id = work_agent_id(&channel_id);
        let execution_session_id = env
            .controller
            .session_id(&agent_id, AutonomyRole::Execution)
            .unwrap()
            .unwrap();
        let observer = crate::channels::work::records::WorkExecutionObserver::new(
            env.pool.clone(),
            Arc::clone(&env.state.hub),
        );
        use crate::autonomy::AutonomyExecutionObserver;
        let mk_start = |run_id: &str| crate::autonomy::ExecutionRunStarted {
            agent_id: agent_id.clone(),
            channel_id: Some(channel_id.clone()),
            run_id: run_id.to_string(),
            session_id: execution_session_id.clone(),
            directive: format!("directive {run_id}"),
            started_at: "2026-01-01T00:00:00.000Z".to_string(),
            entry_start: 3,
        };

        observer.on_execution_started(mk_start("run_failed_1")).await;
        // Duplicate start is idempotent: no second record thread.
        observer.on_execution_started(mk_start("run_failed_1")).await;
        let threads = record_threads(&env, &channel_id).await;
        assert_eq!(threads.len(), 1);
        let failed_thread_id = threads[0].id.clone();
        assert!(threads[0].locked);
        let failed_meta = work_execution_meta(&threads[0]);
        assert_eq!(failed_meta["status"], "running");
        assert_eq!(
            crate::channels::work::records::current_execution(&env.pool, &channel_id)
                .await
                .unwrap()
                .unwrap()
                .thread_id,
            failed_thread_id
        );

        let failed_finish = |status: &str, error: Option<&str>| crate::autonomy::ExecutionRunFinished {
            agent_id: agent_id.clone(),
            channel_id: Some(channel_id.clone()),
            run_id: "run_failed_1".to_string(),
            session_id: execution_session_id.clone(),
            directive: "directive run_failed_1".to_string(),
            started_at: "2026-01-01T00:00:00.000Z".to_string(),
            entry_start: 3,
            entry_end: 9,
            status: status.to_string(),
            summary: "failed summary".to_string(),
            error: error.map(str::to_string),
            finished_at: "2026-01-01T00:00:05.000Z".to_string(),
        };
        observer
            .on_execution_finished(failed_finish("failed", Some("boom")))
            .await;
        // Duplicate finish updates the same thread instead of creating another.
        observer
            .on_execution_finished(failed_finish("failed", Some("boom")))
            .await;
        let threads = record_threads(&env, &channel_id).await;
        assert_eq!(threads.len(), 1);
        let failed_meta = work_execution_meta(&threads[0]);
        assert_eq!(failed_meta["status"], "failed");
        assert_eq!(failed_meta["summary"], "failed summary");
        assert_eq!(failed_meta["error"], "boom");
        assert_eq!(failed_meta["entry_start"], 3);
        assert_eq!(failed_meta["entry_end"], 9);
        assert_eq!(failed_meta["finished_at"], "2026-01-01T00:00:05.000Z");
        assert!(
            crate::channels::work::records::current_execution(&env.pool, &channel_id)
                .await
                .unwrap()
                .is_none()
        );

        // Aborted run gets its own record with terminal aborted status.
        observer.on_execution_started(mk_start("run_aborted_2")).await;
        let mut aborted_finish = failed_finish("aborted", Some("stopped"));
        aborted_finish.run_id = "run_aborted_2".to_string();
        aborted_finish.directive = "directive run_aborted_2".to_string();
        aborted_finish.summary = String::new();
        aborted_finish.entry_start = 9;
        aborted_finish.entry_end = 12;
        observer.on_execution_finished(aborted_finish).await;
        let threads = record_threads(&env, &channel_id).await;
        assert_eq!(threads.len(), 2);
        let aborted_thread = threads
            .iter()
            .find(|thread| {
                work_execution_meta(thread)["run_id"].as_str() == Some("run_aborted_2")
            })
            .unwrap();
        assert_eq!(work_execution_meta(aborted_thread)["status"], "aborted");
        assert_eq!(work_execution_meta(aborted_thread)["error"], "stopped");
        assert_eq!(work_execution_meta(aborted_thread)["entry_end"], 12);

        // Missing channel (deleted) is skipped without creating a thread.
        let orphan = crate::autonomy::ExecutionRunFinished {
            channel_id: Some("missing_channel".to_string()),
            ..failed_finish("failed", None)
        };
        observer.on_execution_finished(orphan).await;
        assert_eq!(record_threads(&env, &channel_id).await.len(), 2);

        // Execution session authorization helpers and /api/agent/{id}/state.
        assert_eq!(
            crate::channels::work::records::work_execution_session_channel(
                &env.pool,
                &execution_session_id,
            )
            .await
            .as_deref(),
            Some(channel_id.as_str())
        );
        let header_map = |identity: Option<&str>| {
            let mut headers = axum::http::HeaderMap::new();
            if let Some(identity) = identity {
                headers.insert(
                    "X-Identity-Id",
                    identity.parse().unwrap(),
                );
            }
            headers
        };
        assert!(
            crate::channels::work::records::authorize_work_execution_session(
                &env.pool,
                &header_map(None),
                &execution_session_id,
            )
            .await
            == false
        );
        assert!(
            crate::channels::work::records::authorize_work_execution_session(
                &env.pool,
                &header_map(Some("ui_owner")),
                &execution_session_id,
            )
            .await
        );
        assert!(
            !crate::channels::work::records::authorize_work_execution_session(
                &env.pool,
                &header_map(Some("ui_other")),
                &execution_session_id,
            )
            .await
        );
        assert!(
            crate::channels::work::records::authorize_work_execution_session(
                &env.pool,
                &header_map(None),
                "session-not-an-execution-record",
            )
            .await,
            "ordinary sessions remain accessible without an identity"
        );

        let chat_state = crate::chat_api::ChatApiState::new(
            env.pool.clone(),
            env.controller.registry().session_config.clone(),
            Arc::clone(env.controller.registry()),
        );
        let agent_app = Router::new()
            .nest("/api/agent", crate::agent_routes::router())
            .with_state(chat_state);
        let state_uri = format!("/api/agent/{execution_session_id}/state");
        for identity in [Some("ui_owner"), Some("ui_bob"), Some("ui_admin")] {
            let (status, _) = call(&agent_app, "GET", &state_uri, identity, None).await;
            if identity == Some("ui_bob") {
                assert_eq!(status, StatusCode::FORBIDDEN);
            } else {
                assert_eq!(status, StatusCode::OK, "{identity:?}");
            }
        }
        let (status, _) = call(&agent_app, "GET", &state_uri, None, None).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let (status, _) = call(&agent_app, "GET", &state_uri, Some("ui_other"), None).await;
        assert_eq!(status, StatusCode::FORBIDDEN);

        // Member can access the execution session until removed.
        let (status, _) = call(
            &env.app,
            "POST",
            &format!("/api/channels/{channel_id}/participants"),
            Some("ui_owner"),
            Some(json!({ "identity_id": "ui_bob" })),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let (status, _) = call(&agent_app, "GET", &state_uri, Some("ui_bob"), None).await;
        assert_eq!(status, StatusCode::OK);
        let (status, _) = call(
            &env.app,
            "DELETE",
            &format!("/api/channels/{channel_id}/participants/ui_bob"),
            Some("ui_owner"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let (status, _) = call(&agent_app, "GET", &state_uri, Some("ui_bob"), None).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
    }
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn archive_work_channel_stops_and_removes_agent_but_keeps_records() {
        let env = setup_work_env(true, false).await;
        let channel_id = create_work_via_http(
            &env,
            json!({ "kind": "work", "name": "归档清理" }),
        )
        .await;
        let agent_id = work_agent_id(&channel_id);

        let (status, source) = call(
            &env.app,
            "POST",
            &format!("/api/channels/{channel_id}/messages"),
            Some("ui_owner"),
            Some(json!({ "content": "archive history message" })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{source}");
        let message_id = source["id"].as_str().unwrap().to_string();
        let record_id = create_record_thread_via_store(&env, &channel_id, "archive record").await;

        let session_paths: Vec<PathBuf> = AutonomyRole::ALL
            .iter()
            .map(|role| {
                env.controller
                    .role_session(&agent_id, *role)
                    .unwrap()
                    .path
                    .clone()
            })
            .collect();
        assert!(session_paths.iter().all(|path| path.is_file()));

        let future = (chrono::Utc::now() + chrono::Duration::hours(2))
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        env.controller
            .apply_controller_update(
                &agent_id,
                AutonomyPatch::new()
                    .status(AutonomyStatus::Active)
                    .goal("Archive goal")
                    .next_think_at(Some(future.clone())),
            )
            .unwrap();

        let (status, archived) = call(
            &env.app,
            "PATCH",
            &format!("/api/channels/{channel_id}"),
            Some("ui_owner"),
            Some(json!({ "archived": true })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{archived}");
        assert_eq!(archived["archived"], true);

        assert!(!env.controller.store().exists(&agent_id).unwrap());
        assert!(env.controller.state(&agent_id).is_err());
        assert!(env.controller.agent_options(&agent_id).is_none());
        for path in &session_paths {
            assert!(!path.exists(), "archived agent session file removed: {path:?}");
        }

        // Historical channel data and execution record threads stay readable.
        let channel = store::get_channel(&env.pool, &channel_id)
            .await
            .unwrap()
            .unwrap();
        assert!(channel.archived);
        assert!(store::get_message(&env.pool, &channel_id, &message_id)
            .await
            .unwrap()
            .is_some());
        let record = crate::channels::threads::get_thread(&env.pool, &record_id)
            .await
            .unwrap()
            .expect("archive keeps execution record thread");
        assert_eq!(work_execution_meta(&record)["status"], "succeeded");

        // The removed binding cannot be woken by scheduler ticks and /work
        // reports the missing binding explicitly.
        let due = chrono::DateTime::parse_from_rfc3339(&future)
            .unwrap()
            .with_timezone(&chrono::Utc);
        let outcomes = env
            .controller
            .tick_at(due + chrono::Duration::seconds(1))
            .unwrap();
        assert!(
            !outcomes.iter().any(|(id, outcome)| {
                id == &agent_id
                    && matches!(outcome, crate::autonomy::TickOutcome::Triggered { .. })
            }),
            "archived channel agent must not wake: {outcomes:?}"
        );
        let (status, body) = call(
            &env.app,
            "GET",
            &format!("/api/channels/{channel_id}/work"),
            Some("ui_owner"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert_eq!(body["code"], "work_binding_missing");

        // Archiving again is idempotent and does not delete anything else.
        let (status, again) = call(
            &env.app,
            "PATCH",
            &format!("/api/channels/{channel_id}"),
            Some("ui_owner"),
            Some(json!({ "archived": true })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{again}");
        assert_eq!(again["archived"], true);
        assert!(!env.controller.store().exists(&agent_id).unwrap());
        assert!(crate::channels::threads::get_thread(&env.pool, &record_id)
            .await
            .unwrap()
            .is_some());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn delete_work_channel_cleans_agent_records_and_keeps_other_channels() {
        let env = setup_work_env(true, false).await;
        let channel_id = create_work_via_http(
            &env,
            json!({ "kind": "work", "name": "待删除" }),
        )
        .await;
        let agent_id = work_agent_id(&channel_id);
        let keep_channel = create_work_via_http(
            &env,
            json!({ "kind": "work", "name": "保留" }),
        )
        .await;
        let keep_agent = work_agent_id(&keep_channel);
        let keep_path = env
            .controller
            .role_session(&keep_agent, AutonomyRole::Interaction)
            .unwrap()
            .path
            .clone();
        assert!(keep_path.is_file());

        let record_id = create_record_thread_via_store(&env, &channel_id, "delete record").await;
        let (status, source) = call(
            &env.app,
            "POST",
            &format!("/api/channels/{channel_id}/messages"),
            Some("ui_owner"),
            Some(json!({ "content": "delete timeline message" })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{source}");
        let (thread_message, _) = store::create_message(
            &env.pool,
            NewMessage {
                channel_id: &channel_id,
                sender_id: "ui_owner",
                sender_kind: SenderKind::User,
                sender_name: "Owner",
                content: "thread message under record",
                embeds: &[],
                attachments: &[],
                mentions: &[],
                reference_id: None,
                client_msg_id: Some("thread-msg-delete"),
                external_id: None,
                thread_id: Some(&record_id),
            },
        )
        .await
        .unwrap();
        assert!(!thread_message.id.is_empty());

        let session_paths: Vec<PathBuf> = AutonomyRole::ALL
            .iter()
            .map(|role| {
                env.controller
                    .role_session(&agent_id, *role)
                    .unwrap()
                    .path
                    .clone()
            })
            .collect();
        assert!(session_paths.iter().all(|path| path.is_file()));

        let (status, deleted) = call(
            &env.app,
            "DELETE",
            &format!("/api/channels/{channel_id}"),
            Some("ui_owner"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{deleted}");
        assert_eq!(deleted["id"], channel_id);

        assert!(store::get_channel(&env.pool, &channel_id).await.unwrap().is_none());
        let (message_count,): (i64,) =
            sqlx::query_as("SELECT COUNT(*) FROM channel_messages WHERE channel_id = ?")
                .bind(&channel_id)
                .fetch_one(&env.pool)
                .await
                .unwrap();
        assert_eq!(message_count, 0, "channel messages cascade on delete");
        let (thread_count,): (i64,) =
            sqlx::query_as("SELECT COUNT(*) FROM threads WHERE channel_id = ?")
                .bind(&channel_id)
                .fetch_one(&env.pool)
                .await
                .unwrap();
        assert_eq!(thread_count, 0, "record threads cascade on delete");
        let (thread_message_count,): (i64,) =
            sqlx::query_as("SELECT COUNT(*) FROM channel_messages WHERE id = ?")
                .bind(&thread_message.id)
                .fetch_one(&env.pool)
                .await
                .unwrap();
        assert_eq!(thread_message_count, 0);

        assert!(!env.controller.store().exists(&agent_id).unwrap());
        assert!(env
            .controller
            .store()
            .load_controller_journal(&agent_id)
            .unwrap()
            .is_none());
        for path in &session_paths {
            assert!(!path.exists(), "deleted agent session file removed: {path:?}");
        }

        // Unrelated work channel/agent stay intact.
        assert!(store::get_channel(&env.pool, &keep_channel).await.unwrap().is_some());
        assert!(env.controller.store().exists(&keep_agent).unwrap());
        assert!(keep_path.is_file());

        // Deleting an already archived/unbound work channel also succeeds.
        let archived_channel = create_work_via_http(
            &env,
            json!({ "kind": "work", "name": "归档后删除" }),
        )
        .await;
        let (status, _) = call(
            &env.app,
            "PATCH",
            &format!("/api/channels/{archived_channel}"),
            Some("ui_owner"),
            Some(json!({ "archived": true })),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let (status, body) = call(
            &env.app,
            "DELETE",
            &format!("/api/channels/{archived_channel}"),
            Some("ui_owner"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(store::get_channel(&env.pool, &archived_channel)
            .await
            .unwrap()
            .is_none());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn restart_recovery_restores_schedule_records_and_unanswered_messages() {
        let env = setup_work_env_with_script(
            true,
            false,
            script_with(|ctx| {
                let prompt = context_last_user_text(ctx);
                if prompt.contains("[Autonomy Role: interaction]") {
                    if prompt.contains("HISTORICAL_REPLIED") {
                        faux_assistant_message("HISTORICAL_REPLY", StopReason::Stop)
                    } else {
                        faux_assistant_message("INTERACTION_OK", StopReason::Stop)
                    }
                } else if prompt.contains("[Autonomy Role: execution]") {
                    faux_assistant_message("EXEC_HISTORY_RESULT", StopReason::Stop)
                } else {
                    faux_assistant_message("thinking ok", StopReason::Stop)
                }
            }),
        )
        .await;
        let channel_id = create_work_via_http(
            &env,
            json!({
                "kind": "work",
                "name": "重启恢复",
                "settings": { "thinking_interval_secs": 45 }
            }),
        )
        .await;
        let agent_id = work_agent_id(&channel_id);

        // A user message that already has a durable reply must never replay.
        let (status, historical) = call(
            &env.app,
            "POST",
            &format!("/api/channels/{channel_id}/messages"),
            Some("ui_owner"),
            Some(json!({ "content": "HISTORICAL_REPLIED message" })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{historical}");
        let historical_id = historical["id"].as_str().unwrap().to_string();
        let historical_reply =
            wait_for_agent_reply(&env, &channel_id, &historical_id).await;
        assert_eq!(historical_reply.content, "HISTORICAL_REPLY");

        env.controller
            .apply_controller_update(
                &agent_id,
                AutonomyPatch::new()
                    .status(AutonomyStatus::Active)
                    .goal("Recovery goal"),
            )
            .unwrap();

        // Populate the execution session with a finished historical run.
        env.controller
            .route_event(
                &agent_id,
                AutonomyEvent::execution_directive("thinking", "HISTORY_EXEC run")
                    .with_id("evt-recovery-history-exec"),
            )
            .unwrap();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
        loop {
            let threads = record_threads(&env, &channel_id).await;
            let finished = threads.iter().any(|thread| {
                work_execution_meta(thread)["status"].as_str() == Some("succeeded")
            });
            if finished
                && !env
                    .controller
                    .is_role_running(&agent_id, AutonomyRole::Execution)
                && env
                    .controller
                    .pending_len(&agent_id, AutonomyRole::Execution)
                    == 0
                && !env
                    .controller
                    .is_role_running(&agent_id, AutonomyRole::Thinking)
            {
                break;
            }
            if tokio::time::Instant::now() >= deadline {
                panic!("historical execution/thinking run did not finish");
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        // Persist a future thinking schedule after the history run settles so
        // recovery must preserve it verbatim.
        let future = (chrono::Utc::now() + chrono::Duration::hours(2))
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        env.controller
            .apply_controller_update(
                &agent_id,
                AutonomyPatch::new().next_think_at(Some(future.clone())),
            )
            .unwrap();
        let exec_session_id = env
            .controller
            .session_id(&agent_id, AutonomyRole::Execution)
            .unwrap()
            .unwrap();
        let exec_path = env
            .controller
            .role_session(&agent_id, AutonomyRole::Execution)
            .unwrap()
            .path
            .clone();
        let entry_start = read_session(&exec_path).unwrap().entries.len() as u64;
        assert!(entry_start > 0, "execution session has historical entries");
        let running_thread_id = create_running_record_thread(
            &env,
            &channel_id,
            "run_recovery_running",
            &exec_session_id,
            entry_start,
        )
        .await;
        let (status, before) = call(
            &env.app,
            "GET",
            &format!("/api/channels/{channel_id}/work"),
            Some("ui_owner"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{before}");
        assert_eq!(before["current_execution"]["thread_id"], running_thread_id);

        // Unanswered user message written without delivery + stale journal
        // accepted/processed markers simulating a crash after acceptance.
        let (stale_message, _) = store::create_message(
            &env.pool,
            NewMessage {
                channel_id: &channel_id,
                sender_id: "ui_owner",
                sender_kind: SenderKind::User,
                sender_name: "Owner",
                content: "STALE_UNANSWERED message",
                embeds: &[],
                attachments: &[],
                mentions: &[],
                reference_id: None,
                client_msg_id: Some("stale-unanswered-1"),
                external_id: None,
                thread_id: None,
            },
        )
        .await
        .unwrap();
        assert!(!env
            .controller
            .is_role_running(&agent_id, AutonomyRole::Interaction));
        let mut journal = env
            .controller
            .store()
            .load_controller_journal(&agent_id)
            .unwrap()
            .unwrap();
        let stale_event_id = format!("input:{agent_id}:{}", stale_message.id);
        journal.accepted_message_ids.push(stale_message.id.clone());
        journal.processed_event_ids.push(stale_event_id.clone());
        env.controller
            .store()
            .save_controller_journal(&journal)
            .unwrap();

        // Simulate process restart with a fresh controller/session registry
        // over the same data dir, session config and database.
        let (new_controller, new_state, new_app) = restart_work_env(
            &env,
            script_with(|ctx| {
                let prompt = context_last_user_text(ctx);
                if prompt.contains("[Autonomy Role: interaction]") {
                    if prompt.contains("STALE_UNANSWERED") {
                        faux_assistant_message("RECOVERED_REPLY", StopReason::Stop)
                    } else {
                        faux_assistant_message("UNEXPECTED_DUPLICATE_REPLY", StopReason::Stop)
                    }
                } else if prompt.contains("[Autonomy Role: execution]") {
                    faux_assistant_message("UNEXPECTED_EXEC", StopReason::Stop)
                } else {
                    faux_assistant_message("RECOVERED_THINKING", StopReason::Stop)
                }
            }),
        )
        .await;
        let mut receiver = new_state.hub.subscribe();
        crate::channels::work::recover_work_channels(&new_state).await;

        let recovered = new_controller.state(&agent_id).unwrap();
        assert_eq!(recovered.status, AutonomyStatus::Active);
        assert_eq!(recovered.goal, "Recovery goal");
        assert_eq!(recovered.next_think_at.as_deref(), Some(future.as_str()));
        assert_eq!(
            new_controller.thinking_interval(&agent_id),
            Some(Duration::from_secs(45))
        );
        let thinking_path = new_controller
            .role_session(&agent_id, AutonomyRole::Thinking)
            .unwrap()
            .path
            .clone();
        let thinking_before_tick = std::fs::read_to_string(&thinking_path).unwrap_or_default();
        assert!(
            !thinking_before_tick.contains("thinking.timer"),
            "recovery must not immediately run a thinking turn"
        );

        // Stale unanswered message is redelivered exactly once; the replied
        // historical message is skipped.
        let recovered_reply = wait_for_agent_reply(&env, &channel_id, &stale_message.id).await;
        assert_eq!(recovered_reply.content, "RECOVERED_REPLY");
        tokio::time::sleep(Duration::from_millis(120)).await;
        let messages = timeline_messages(&env, &channel_id).await;
        let replies = agent_replies(&messages);
        assert_eq!(replies.len(), 2, "historical + recovered only: {replies:?}");
        assert_eq!(
            replies
                .iter()
                .filter(|message| {
                    message.client_msg_id.as_deref()
                        == Some(format!("work-reply:{historical_id}").as_str())
                })
                .count(),
            1
        );
        assert_eq!(
            replies
                .iter()
                .filter(|message| {
                    message.client_msg_id.as_deref()
                        == Some(format!("work-reply:{}", stale_message.id).as_str())
                })
                .count(),
            1
        );

        // Residual running record thread is corrected to interrupted with a
        // thread.update broadcast while keeping other metadata/settings.
        let running = crate::channels::threads::get_thread(&env.pool, &running_thread_id)
            .await
            .unwrap()
            .unwrap();
        let meta = work_execution_meta(&running);
        assert_eq!(meta["status"], "interrupted");
        assert_eq!(
            meta["error"],
            crate::channels::work::recover::RESTART_INTERRUPTED_ERROR
        );
        assert!(meta["finished_at"].is_string());
        assert_eq!(meta["started_at"], "2026-01-01T00:00:00.000Z");
        assert_eq!(meta["directive"], "recovery directive");
        assert_eq!(meta["summary"], "partial summary");
        assert_eq!(meta["entry_start"], entry_start);
        assert!(meta["entry_end"].as_u64().unwrap() >= entry_start);
        assert_eq!(running.settings["extra"], "keep-me");
        assert!(running.locked);
        let mut saw_thread_update = false;
        let deadline = tokio::time::Instant::now() + Duration::from_millis(500);
        while tokio::time::Instant::now() < deadline {
            match tokio::time::timeout(Duration::from_millis(50), receiver.recv()).await {
                Ok(Ok(text)) => {
                    if let Ok(value) = serde_json::from_str::<Value>(&text) {
                        if value["type"] == "thread.update"
                            && value["data"]["id"] == running_thread_id
                            && value["data"]["settings"]["work_execution"]["status"]
                                == "interrupted"
                        {
                            saw_thread_update = true;
                            break;
                        }
                    }
                }
                _ => {}
            }
        }
        assert!(saw_thread_update, "thread.update for interrupted record broadcast");
        let (status, after) = call(
            &new_app,
            "GET",
            &format!("/api/channels/{channel_id}/work"),
            Some("ui_owner"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{after}");
        assert!(after["current_execution"].is_null());

        // Due thinking schedule triggers on the next tick (and not before).
        let due = chrono::DateTime::parse_from_rfc3339(&future)
            .unwrap()
            .with_timezone(&chrono::Utc);
        let outcomes = new_controller
            .tick_at(due + chrono::Duration::seconds(1))
            .unwrap();
        assert!(
            outcomes.iter().any(|(id, outcome)| {
                id == &agent_id
                    && matches!(outcome, crate::autonomy::TickOutcome::Triggered { .. })
            }),
            "due schedule should trigger thinking after recovery: {outcomes:?}"
        );
        assert!(
            wait_until(Duration::from_secs(8), || {
                std::fs::read_to_string(&thinking_path)
                    .map(|text| text.contains("thinking.timer"))
                    .unwrap_or(false)
            })
            .await,
            "scheduled thinking wake did not run after recovery tick"
        );
        assert!(wait_until(Duration::from_secs(8), || {
            new_controller.pending_len(&agent_id, AutonomyRole::Thinking) == 0
                && !new_controller.is_role_running(&agent_id, AutonomyRole::Thinking)
        })
        .await);
        let next_after_tick = new_controller
            .state(&agent_id)
            .unwrap()
            .next_think_at
            .clone();
        assert!(next_after_tick.is_some());

        // Repeated recovery is idempotent: no duplicate reply/update and the
        // existing schedule is preserved.
        let finished_at = meta["finished_at"].clone();
        crate::channels::work::recover_work_channels(&new_state).await;
        tokio::time::sleep(Duration::from_millis(150)).await;
        let state_again = new_controller.state(&agent_id).unwrap();
        assert_eq!(state_again.next_think_at, next_after_tick);
        let running_again = crate::channels::threads::get_thread(&env.pool, &running_thread_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            work_execution_meta(&running_again)["finished_at"],
            finished_at,
            "terminal record is not rewritten on repeated recovery"
        );
        let final_messages = timeline_messages(&env, &channel_id).await;
        let replies_again = agent_replies(&final_messages);
        assert_eq!(replies_again.len(), 2, "repeat recovery must not reply again");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn restart_recovery_cleans_archived_leftovers_and_never_rebuilds_missing_bindings() {
        let env = setup_work_env(true, false).await;
        let archived_channel = create_work_via_http(
            &env,
            json!({ "kind": "work", "name": "归档残留" }),
        )
        .await;
        let leftover_agent = work_agent_id(&archived_channel);
        let (status, _) = call(
            &env.app,
            "PATCH",
            &format!("/api/channels/{archived_channel}"),
            Some("ui_owner"),
            Some(json!({ "archived": true })),
        )
        .await;
        assert_eq!(status, StatusCode::OK);

        // Recreate a leftover active bound agent on the archived channel.
        env.controller.create_agent(&leftover_agent).await.unwrap();
        let future = (chrono::Utc::now() + chrono::Duration::hours(3))
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        env.controller
            .apply_controller_update(
                &leftover_agent,
                AutonomyPatch::new()
                    .channel_id(&archived_channel)
                    .goal("Archived leftover goal")
                    .next_think_at(Some(future.clone())),
            )
            .unwrap();
        let leftover_paths: Vec<PathBuf> = AutonomyRole::ALL
            .iter()
            .map(|role| {
                env.controller
                    .role_session(&leftover_agent, *role)
                    .unwrap()
                    .path
                    .clone()
            })
            .collect();
        assert!(leftover_paths.iter().all(|path| path.is_file()));

        // A non-archived work channel whose binding disappeared.
        let missing_channel = create_work_via_http(
            &env,
            json!({ "kind": "work", "name": "缺失绑定" }),
        )
        .await;
        let missing_agent = work_agent_id(&missing_channel);
        env.controller.remove_agent(&missing_agent).unwrap();
        assert!(!env.controller.store().exists(&missing_agent).unwrap());

        let (new_controller, new_state, new_app) =
            restart_work_env(&env, faux_script()).await;
        crate::channels::work::recover_work_channels(&new_state).await;

        assert!(!new_controller.store().exists(&leftover_agent).unwrap());
        for path in &leftover_paths {
            assert!(!path.exists(), "archived leftover session removed: {path:?}");
        }
        let states = new_controller.store().list().unwrap();
        assert!(
            !states.iter().any(|state| {
                state.channel_id.as_deref() == Some(archived_channel.as_str())
                    || state.channel_id.as_deref() == Some(missing_channel.as_str())
            }),
            "recovery must not recreate missing bindings: {states:?}"
        );
        assert!(!new_controller.store().exists(&missing_agent).unwrap());
        for (channel, label) in [
            (&archived_channel, "archived"),
            (&missing_channel, "missing-binding"),
        ] {
            let (status, body) = call(
                &new_app,
                "GET",
                &format!("/api/channels/{channel}/work"),
                Some("ui_owner"),
                None,
            )
            .await;
            assert_eq!(status, StatusCode::CONFLICT, "{label}: {body}");
            assert_eq!(body["code"], "work_binding_missing", "{label}: {body}");
        }
        let due = chrono::DateTime::parse_from_rfc3339(&future)
            .unwrap()
            .with_timezone(&chrono::Utc);
        let outcomes = new_controller
            .tick_at(due + chrono::Duration::seconds(1))
            .unwrap();
        assert!(!outcomes.iter().any(|(_, outcome)| {
            matches!(outcome, crate::autonomy::TickOutcome::Triggered { .. })
        }));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn work_lifecycle_pause_keeps_pending_requirement_until_resume() {
        let env = setup_work_env(true, false).await;
        let channel_id = create_work_via_http(
            &env,
            json!({ "kind": "work", "name": "暂停保留队列" }),
        )
        .await;
        let agent_id = work_agent_id(&channel_id);

        let (status, body) = call(
            &env.app,
            "POST",
            &format!("/api/channels/{channel_id}/work/start"),
            Some("ui_owner"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["status"], "active");
        assert!(body["next_think_at"].is_null());

        let (status, body) = call(
            &env.app,
            "POST",
            &format!("/api/channels/{channel_id}/work/pause"),
            Some("ui_owner"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["status"], "paused");

        let (status, body) = call(
            &env.app,
            "PATCH",
            &format!("/api/channels/{channel_id}/work"),
            Some("ui_owner"),
            Some(json!({ "goal": "Queued while paused" })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["status"], "paused");
        assert!(body["next_think_at"].is_null());
        assert_eq!(
            env.controller.pending_len(&agent_id, AutonomyRole::Thinking),
            1,
            "pause must preserve queued requirement events"
        );
        let thinking_path = env
            .controller
            .role_session(&agent_id, AutonomyRole::Thinking)
            .unwrap()
            .path
            .clone();
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(!std::fs::read_to_string(&thinking_path)
            .unwrap_or_default()
            .contains("Queued while paused"));
        assert_eq!(
            env.controller.pending_len(&agent_id, AutonomyRole::Thinking),
            1
        );

        let (status, body) = call(
            &env.app,
            "POST",
            &format!("/api/channels/{channel_id}/work/resume"),
            Some("ui_owner"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["status"], "active");
        assert!(body["next_think_at"].is_string());
        assert!(
            wait_until(Duration::from_secs(8), || {
                env.controller.pending_len(&agent_id, AutonomyRole::Thinking) == 0
                    && !env
                        .controller
                        .is_role_running(&agent_id, AutonomyRole::Thinking)
            })
            .await
        );
        assert!(std::fs::read_to_string(&thinking_path)
            .unwrap_or_default()
            .contains("Queued while paused"));
    }

}
