//! End-to-end integration tests for work channels.
//!
//! These tests drive the public HTTP routers (channels, threads, sessions and
//! agent routes) against a real SQLite pool, real `AutonomyController` and
//! FauxProvider scripted role sessions. They complement the focused unit tests
//! in `work/mod.rs` (including the real-WebSocket removal test
//! `channels::ws_tests::removed_work_participant_stops_receiving_live_events_and_readd_recovers`).

use super::*;

use std::future::Future;
use std::path::Path;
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
    Api, AssistantMessage, Content, Context, Message, StopReason, UserContent,
};
use serde_json::{json, Value};
use sqlx::sqlite::SqlitePoolOptions;
use tower::ServiceExt;

use crate::agent_runtime::AgentRegistry;
use crate::autonomy::roles::{
    AUTONOMY_REQUEST_NOTIFICATION_TOOL, AUTONOMY_STATE_UPDATE_TOOL,
};
use crate::autonomy::{
    AutonomyControllerConfig, AutonomyPatch, AutonomyRole, AutonomyStateStore,
    AutonomyStatus, ExecutionStatus, RoleRunner,
};
use crate::channels::work::recover::RESTART_INTERRUPTED_ERROR;
use crate::channels::models::{ChannelMessage, SenderKind};
use crate::channels::store::{self, NewMessage};
use crate::channels::{router, ChannelsState};
use crate::chat_api::ChatApiState;
use crate::database::DbPool;
use crate::sessions::{codec::append_lines, read_session, SessionConfig};

struct TestEnv {
    temp: tempfile::TempDir,
    pool: DbPool,
    registry: Arc<AgentRegistry>,
    controller: Arc<AutonomyController>,
    state: ChannelsState,
    app: Router,
    chat_state: ChatApiState,
}

fn script_with<F>(factory: F) -> FauxScript
where
    F: Fn(&Context) -> AssistantMessage + Send + Sync + 'static,
{
    let script = FauxScript::new();
    let step = FauxStep::factory(factory);
    script.append_responses(vec![step; 256]);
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

fn has_tool_result_after_last_user(ctx: &Context) -> bool {
    !tool_result_names_after_last_user(ctx).is_empty()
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

fn build_app(channels_state: &ChannelsState, chat_state: &ChatApiState) -> Router {
    Router::new()
        .nest(
            "/api/channels",
            router().with_state(channels_state.clone()),
        )
        .nest(
            "/api/threads",
            crate::channels::thread_router().with_state(channels_state.clone()),
        )
        .route(
            "/api/channel-kinds",
            get(crate::channels::routes::channel_kinds),
        )
        .nest(
            "/api/sessions",
            crate::session_routes::router().with_state(chat_state.clone()),
        )
        .nest(
            "/api/agent",
            crate::agent_routes::router().with_state(chat_state.clone()),
        )
}

fn build_controller(
    temp: &tempfile::TempDir,
    _pool: &DbPool,
    _session_config: SessionConfig,
    script: FauxScript,
    registry: Arc<AgentRegistry>,
    runner: Option<Arc<dyn RoleRunner>>,
    turn_timeout: Duration,
) -> Arc<AutonomyController> {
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
    let config = AutonomyControllerConfig::default()
        .with_cwd(project.to_string_lossy())
        .with_turn_timeout(turn_timeout)
        .with_event_batch_window(Duration::from_millis(5))
        .with_thinking_intervals(Duration::from_secs(3600), Duration::from_secs(7200));
    match runner {
        Some(runner) => AutonomyController::with_runner(
            Arc::clone(&registry),
            store,
            config,
            runner,
        ),
        None => AutonomyController::new(Arc::clone(&registry), store, config),
    }
}

async fn setup_env(
    script: FauxScript,
    runner: Option<Arc<dyn RoleRunner>>,
    turn_timeout: Duration,
) -> TestEnv {
    let temp = tempfile::tempdir().unwrap();
    let pool = migrated_pool().await;
    let session_config = SessionConfig::new(
        temp.path().join("agent").join("sessions"),
        temp.path().join("cache"),
    );
    std::fs::create_dir_all(&session_config.sessions_dir).unwrap();
    let registry = AgentRegistry::new(session_config.clone(), pool.clone(), Vec::new());
    let controller = build_controller(
        &temp,
        &pool,
        session_config.clone(),
        script,
        Arc::clone(&registry),
        runner,
        turn_timeout,
    );
    let channels_state =
        ChannelsState::new(pool.clone()).with_autonomy(Arc::clone(&controller));
    install_adapters(&channels_state);
    let chat_state = ChatApiState::new(
        pool.clone(),
        session_config,
        Arc::clone(&registry),
    );
    let app = build_app(&channels_state, &chat_state);
    TestEnv {
        temp,
        pool,
        registry,
        controller,
        state: channels_state,
        app,
        chat_state,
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

async fn wait_until<F, Fut>(timeout: Duration, mut condition: F) -> bool
where
    F: FnMut() -> Fut,
    Fut: Future<Output = bool>,
{
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        if condition().await {
            return true;
        }
        if tokio::time::Instant::now() >= deadline {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
}

async fn create_work(env: &TestEnv, name: &str) -> String {
    let (status, channel) = call(
        &env.app,
        "POST",
        "/api/channels",
        Some("ui_owner"),
        Some(json!({ "kind": "work", "name": name })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{channel}");
    channel["id"].as_str().unwrap().to_string()
}

async fn timeline_messages(pool: &DbPool, channel_id: &str) -> Vec<ChannelMessage> {
    store::list_channel_messages_ascending(pool, channel_id)
        .await
        .unwrap()
}

async fn wait_for_reply(
    pool: &DbPool,
    channel_id: &str,
    source_id: &str,
    expected: &str,
) -> ChannelMessage {
    let key = format!("work-reply:{source_id}");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    loop {
        let messages = timeline_messages(pool, channel_id).await;
        if let Some(reply) = messages
            .iter()
            .find(|message| message.client_msg_id.as_deref() == Some(key.as_str()))
        {
            assert_eq!(reply.content, expected, "unexpected reply: {reply:?}");
            return reply.clone();
        }
        if tokio::time::Instant::now() >= deadline {
            panic!(
                "no agent reply for {source_id}; messages={:?}",
                messages
                    .iter()
                    .map(|m| (m.id.clone(), m.sender_kind.as_str().to_string(), m.client_msg_id.clone(), m.content.clone()))
                    .collect::<Vec<_>>()
            );
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
}

async fn record_threads(pool: &DbPool, channel_id: &str) -> Vec<crate::channels::models::Thread> {
    crate::channels::threads::list_threads(pool, channel_id, true, None, 50)
        .await
        .unwrap()
}

fn session_text(path: &Path) -> String {
    read_session(path)
        .map(|session| serde_json::to_string(&session.entries).unwrap_or_default())
        .unwrap_or_default()
}

fn session_tool_call_names(path: &Path) -> Vec<String> {
    read_session(path)
        .map(|session| {
            session
                .entries
                .iter()
                .filter(|entry| {
                    entry.get("type").and_then(Value::as_str) == Some("message")
                        && entry.pointer("/message/role").and_then(Value::as_str)
                            == Some("assistant")
                })
                .flat_map(|entry| {
                    entry
                        .pointer("/message/content")
                        .and_then(Value::as_array)
                        .map(|content| {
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
                        })
                        .unwrap_or_default()
                })
                .collect()
        })
        .unwrap_or_default()
}

// ---------------------------------------------------------------------------
// 1. Full flow: work channel -> participants -> shared chat -> goal ->
//    start -> thinking -> execution with subagents -> notification.
// ---------------------------------------------------------------------------

fn full_flow_script() -> FauxScript {
    script_with(|ctx| {
        let prompt = context_last_user_text(ctx);
        let tool_names = tool_result_names_after_last_user(ctx);
        let after_tool = !tool_names.is_empty();

        if prompt.contains("WORK_CHILD_A") && !prompt.contains("[Autonomy Role:") {
            return faux_assistant_message("WORK_CHILD_A_OUTPUT", StopReason::Stop);
        }
        if prompt.contains("WORK_CHILD_B") && !prompt.contains("[Autonomy Role:") {
            return faux_assistant_message("WORK_CHILD_B_OUTPUT", StopReason::Stop);
        }
        if prompt.contains("[Autonomy Role: interaction]") {
            if prompt.contains("notification.requested") {
                return faux_assistant_message("WORK_NOTIFICATION_TEXT", StopReason::Stop);
            }
            if prompt.contains("WORK_BOB_MESSAGE") {
                return faux_assistant_message("WORK_BOB_REPLY", StopReason::Stop);
            }
            if prompt.contains("WORK_MAIN_MESSAGE") {
                if !after_tool {
                    return tool_call_message(
                        AUTONOMY_STATE_UPDATE_TOOL,
                        json!({
                            "goal": "WORK_GOAL",
                            "rules": ["WORK_RULE"],
                            "interactionSummary": "WORK_INTERACTION_SUMMARY"
                        }),
                    );
                }
                return faux_assistant_message("WORK_MAIN_REPLY", StopReason::Stop);
            }
            return faux_assistant_message("WORK_INTERACTION_FALLBACK", StopReason::Stop);
        }
        if prompt.contains("[Autonomy Role: thinking]") {
            if prompt.contains("execution.result") {
                if !after_tool {
                    return tool_call_message(
                        AUTONOMY_REQUEST_NOTIFICATION_TOOL,
                        json!({ "summary": "WORK_NOTIFY_SUMMARY" }),
                    );
                }
                return faux_assistant_message("WORK_THINKING_NOTIFIED", StopReason::Stop);
            }
            if prompt.contains("requirement.updated") && !after_tool {
                return tool_call_message(
                    AUTONOMY_STATE_UPDATE_TOOL,
                    json!({
                        "plan": ["WORK_PLAN_1", "WORK_PLAN_2"],
                        "execution": { "directive": "WORK_EXEC_DIRECTIVE" }
                    }),
                );
            }
            return faux_assistant_message("WORK_THINKING_DONE", StopReason::Stop);
        }
        if prompt.contains("[Autonomy Role: execution]") {
            if prompt.contains("WORK_EXEC_DIRECTIVE") {
                let agent_calls = tool_names.iter().filter(|n| n.as_str() == "Agent").count();
                let batch_calls = tool_names
                    .iter()
                    .filter(|n| n.as_str() == "get_subagent_results")
                    .count();
                let update_calls = tool_names
                    .iter()
                    .filter(|n| n.as_str() == AUTONOMY_STATE_UPDATE_TOOL)
                    .count();
                if agent_calls == 0 && batch_calls == 0 && update_calls == 0 {
                    return faux_assistant_message(
                        vec![
                            FauxBlock::tool_call(
                                "Agent",
                                json!({
                                    "prompt": "WORK_CHILD_A task",
                                    "description": "child A",
                                    "run_in_background": true,
                                    "wake_parent": false
                                }),
                            ),
                            FauxBlock::tool_call(
                                "Agent",
                                json!({
                                    "prompt": "WORK_CHILD_B task",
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
                        json!({ "wait": "all", "wait_timeout": 15 }),
                    );
                }
                if batch_calls >= 1 && update_calls == 0 {
                    return tool_call_message(
                        AUTONOMY_STATE_UPDATE_TOOL,
                        json!({
                            "execution": {
                                "status": "completed",
                                "result": "WORK_EXEC_RESULT_WITH_CHILDREN",
                                "error": "",
                                "blocked": false,
                                "attempts": 1
                            }
                        }),
                    );
                }
                return faux_assistant_message("WORK_EXECUTION_DONE", StopReason::Stop);
            }
            return faux_assistant_message("WORK_EXEC_FALLBACK", StopReason::Stop);
        }
        faux_assistant_message("WORK_GENERIC_FALLBACK", StopReason::Stop)
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_work_channel_full_flow_with_shared_chat_and_subagents() {
    let env = setup_env(full_flow_script(), None, Duration::from_secs(20)).await;
    let channel_id = create_work(&env, "集成工作频道").await;
    let agent_id = work_agent_id(&channel_id);

    // Default participants: owner + virtual agent only.
    let (status, participants) = call(
        &env.app,
        "GET",
        &format!("/api/channels/{channel_id}/participants"),
        Some("ui_owner"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{participants}");
    let participant_ids: Vec<&str> = participants
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["identity_id"].as_str().unwrap())
        .collect();
    assert_eq!(
        participant_ids,
        ["ui_owner".to_string(), format!("agent:{channel_id}")]
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>()
    );

    // Owner adds Bob explicitly.
    let (status, added) = call(
        &env.app,
        "POST",
        &format!("/api/channels/{channel_id}/participants"),
        Some("ui_owner"),
        Some(json!({ "identity_id": "ui_bob" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{added}");
    assert_eq!(added["role"], "member");

    // Bob (member) and owner share the same interaction session.
    let (status, bob_message) = call(
        &env.app,
        "POST",
        &format!("/api/channels/{channel_id}/messages"),
        Some("ui_bob"),
        Some(json!({ "content": "WORK_BOB_MESSAGE hello from bob" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{bob_message}");
    let bob_reply = wait_for_reply(
        &env.pool,
        &channel_id,
        bob_message["id"].as_str().unwrap(),
        "WORK_BOB_REPLY",
    )
    .await;
    assert_eq!(bob_reply.sender_kind, SenderKind::Agent);
    assert_eq!(bob_reply.sender_id, format!("agent:{channel_id}"));

    let (status, owner_message) = call(
        &env.app,
        "POST",
        &format!("/api/channels/{channel_id}/messages"),
        Some("ui_owner"),
        Some(json!({ "content": "WORK_MAIN_MESSAGE please plan and execute" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{owner_message}");
    wait_for_reply(
        &env.pool,
        &channel_id,
        owner_message["id"].as_str().unwrap(),
        "WORK_MAIN_REPLY",
    )
    .await;
    let state = env.controller.state(&agent_id).unwrap();
    assert_eq!(state.goal, "WORK_GOAL");
    assert_eq!(state.rules, vec!["WORK_RULE".to_string()]);
    assert_eq!(state.interaction_summary, "WORK_INTERACTION_SUMMARY");

    // Start drives thinking -> execution (two parallel subagents + batch wait)
    // -> result wake -> thinking notification request -> interaction reply.
    let (status, started) = call(
        &env.app,
        "POST",
        &format!("/api/channels/{channel_id}/work/start"),
        Some("ui_owner"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{started}");
    assert_eq!(started["status"], "active");
    assert_eq!(started["goal"], "WORK_GOAL");

    let completed = wait_until(Duration::from_secs(25), || async {
        let state = env.controller.state(&agent_id).unwrap();
        let messages = timeline_messages(&env.pool, &channel_id).await;
        let notified = messages.iter().any(|message| {
            message.sender_kind == SenderKind::Agent
                && message
                    .client_msg_id
                    .as_deref()
                    .is_some_and(|id| id.starts_with("work-note:"))
                && message.content.contains("WORK_NOTIFICATION_TEXT")
        });
        let threads = record_threads(&env.pool, &channel_id).await;
        let record_done = threads.iter().any(|thread| {
            thread
                .settings
                .get("work_execution")
                .and_then(|meta| meta.get("status"))
                .and_then(Value::as_str)
                == Some("succeeded")
        });
        state.goal == "WORK_GOAL"
            && state.plan == vec!["WORK_PLAN_1".to_string(), "WORK_PLAN_2".to_string()]
            && state.execution.status == ExecutionStatus::Completed
            && state.execution.result == "WORK_EXEC_RESULT_WITH_CHILDREN"
            && notified
            && record_done
    })
    .await;
    assert!(completed, "work channel E2E flow did not settle");

    for role in AutonomyRole::ALL {
        assert!(
            wait_until(Duration::from_secs(10), || async {
                env.controller.pending_len(&agent_id, role) == 0
                    && !env.controller.is_role_running(&agent_id, role)
            })
            .await,
            "role {role} did not become idle"
        );
    }

    // Execution record metadata and session range.
    let threads = record_threads(&env.pool, &channel_id).await;
    assert_eq!(threads.len(), 1, "one execution record expected: {threads:?}");
    let record = &threads[0];
    assert!(record.locked);
    assert!(record.root_message_id.is_none());
    assert!(!record.is_private);
    let meta = record
        .settings
        .get("work_execution")
        .expect("work_execution settings");
    assert_eq!(meta["status"], "succeeded");
    assert_eq!(meta["autonomy_agent_id"], agent_id);
    assert_eq!(meta["role"], "execution");
    assert!(meta["run_id"].as_str().is_some_and(|id| !id.is_empty()));
    let exec_session_id = meta["session_id"].as_str().unwrap().to_string();
    assert!(!exec_session_id.is_empty());
    assert_eq!(
        meta["summary"],
        "WORK_EXEC_RESULT_WITH_CHILDREN",
        "record summary should carry the execution result: {meta}"
    );
    assert!(meta["started_at"].is_string());
    assert!(meta["finished_at"].is_string());
    let entry_start = meta["entry_start"].as_u64().unwrap();
    let entry_end = meta["entry_end"].as_u64().unwrap();
    assert!(entry_end > entry_start, "run interval must cover entries");

    // Snapshot reflects goal/plan/status and no current execution.
    let (status, snapshot) = call(
        &env.app,
        "GET",
        &format!("/api/channels/{channel_id}/work"),
        Some("ui_owner"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{snapshot}");
    assert_eq!(snapshot["autonomy_agent_id"], agent_id);
    assert_eq!(snapshot["status"], "active");
    assert_eq!(snapshot["goal"], "WORK_GOAL");
    assert_eq!(snapshot["rules"], json!(["WORK_RULE"]));
    assert_eq!(snapshot["plan"], json!(["WORK_PLAN_1", "WORK_PLAN_2"]));
    assert!(snapshot["revision"].as_u64().unwrap() > 1);
    assert!(snapshot["current_execution"].is_null(), "{snapshot}");
    assert!(snapshot["next_think_at"].is_string());

    // Execution session shows parallel subagents and child outputs; raw child
    // output did not pollute the main timeline.
    let exec_path = env
        .controller
        .role_session(&agent_id, AutonomyRole::Execution)
        .unwrap()
        .path
        .clone();
    let tool_calls = session_tool_call_names(&exec_path);
    assert!(
        tool_calls.iter().filter(|name| name.as_str() == "Agent").count() >= 2,
        "execution should launch multiple subagents: {tool_calls:?}"
    );
    assert!(tool_calls.iter().any(|name| name == "get_subagent_results"));
    let exec_text = session_text(&exec_path);
    assert!(exec_text.contains("WORK_CHILD_A_OUTPUT"));
    assert!(exec_text.contains("WORK_CHILD_B_OUTPUT"));
    let messages = timeline_messages(&env.pool, &channel_id).await;
    assert!(messages
        .iter()
        .all(|message| !message.content.contains("WORK_CHILD_A_OUTPUT")));
    // Notification is visible to all participants, including Bob.
    let (status, bob_messages) = call(
        &env.app,
        "GET",
        &format!("/api/channels/{channel_id}/messages"),
        Some("ui_bob"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{bob_messages}");
    assert!(bob_messages.as_array().unwrap().iter().any(|message| {
        message["client_msg_id"]
            .as_str()
            .is_some_and(|id| id.starts_with("work-note:"))
            && message["content"]
                .as_str()
                .is_some_and(|content| content.contains("WORK_NOTIFICATION_TEXT"))
    }));
}

// ---------------------------------------------------------------------------
// 2. Permissions, pause-still-chat and removal realtime invalidation.
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn permissions_pause_chat_and_member_removal() {
    let script = script_with(|ctx| {
        let prompt = context_last_user_text(ctx);
        if prompt.contains("[Autonomy Role: interaction]") {
            if prompt.contains("PAUSE_CHAT_MARKER") {
                return faux_assistant_message("PAUSED_CHAT_REPLY", StopReason::Stop);
            }
            if prompt.contains("MEMBER_CHAT_MARKER") {
                return faux_assistant_message("MEMBER_CHAT_REPLY", StopReason::Stop);
            }
            return faux_assistant_message("CHAT_OK", StopReason::Stop);
        }
        if prompt.contains("[Autonomy Role: thinking]") {
            return faux_assistant_message("THINK_DONE", StopReason::Stop);
        }
        // Execution must not be triggered in this scenario; fallback is benign.
        faux_assistant_message("EXEC_DONE", StopReason::Stop)
    });
    let env = setup_env(script, None, Duration::from_secs(10)).await;
    let channel_id = create_work(&env, "权限与暂停").await;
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

    // Member can chat and receives a reply.
    let (status, member_message) = call(
        &env.app,
        "POST",
        &format!("/api/channels/{channel_id}/messages"),
        Some("ui_bob"),
        Some(json!({ "content": "MEMBER_CHAT_MARKER hi" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{member_message}");
    wait_for_reply(
        &env.pool,
        &channel_id,
        member_message["id"].as_str().unwrap(),
        "MEMBER_CHAT_REPLY",
    )
    .await;

    // Ordinary member is rejected from all control/member-management routes.
    let before = env.controller.state(&agent_id).unwrap();
    for (method, uri, body) in [
        (
            "PATCH",
            format!("/api/channels/{channel_id}/work"),
            Some(json!({ "goal": "HACKED" })),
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
    ] {
        let (status, body) = call(&env.app, method, &uri, Some("ui_bob"), body).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{method} {uri} -> {body}");
        assert_eq!(body["code"], "forbidden");
    }
    let after = env.controller.state(&agent_id).unwrap();
    assert_eq!(after, before, "member attempts must not change state");
    let (_, participants) = call(
        &env.app,
        "GET",
        &format!("/api/channels/{channel_id}/participants"),
        Some("ui_owner"),
        None,
    )
    .await;
    assert_eq!(participants.as_array().unwrap().len(), 3);

    // Set a goal and start so thinking produces a schedule, then pause.
    let (status, patched) = call(
        &env.app,
        "PATCH",
        &format!("/api/channels/{channel_id}/work"),
        Some("ui_owner"),
        Some(json!({ "goal": "PAUSE_GOAL" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{patched}");
    let (status, started) = call(
        &env.app,
        "POST",
        &format!("/api/channels/{channel_id}/work/start"),
        Some("ui_owner"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{started}");
    assert!(
        wait_until(Duration::from_secs(10), || async {
            let state = env.controller.state(&agent_id).unwrap();
            state.status == AutonomyStatus::Active
                && state.next_think_at.is_some()
                && env.controller.pending_len(&agent_id, AutonomyRole::Thinking) == 0
                && !env
                    .controller
                    .is_role_running(&agent_id, AutonomyRole::Thinking)
        })
        .await,
        "thinking schedule was not established"
    );

    let (status, paused) = call(
        &env.app,
        "POST",
        &format!("/api/channels/{channel_id}/work/pause"),
        Some("ui_owner"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{paused}");
    assert_eq!(paused["status"], "paused");
    assert!(paused["next_think_at"].is_null());

    let paused_state = env.controller.state(&agent_id).unwrap();
    let paused_revision = paused_state.revision;
    let thinking_pending = env.controller.pending_len(&agent_id, AutonomyRole::Thinking);
    let exec_pending = env.controller.pending_len(&agent_id, AutonomyRole::Execution);

    // Chat still works while paused.
    let (status, paused_message) = call(
        &env.app,
        "POST",
        &format!("/api/channels/{channel_id}/messages"),
        Some("ui_bob"),
        Some(json!({ "content": "PAUSE_CHAT_MARKER while paused" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{paused_message}");
    wait_for_reply(
        &env.pool,
        &channel_id,
        paused_message["id"].as_str().unwrap(),
        "PAUSED_CHAT_REPLY",
    )
    .await;
    tokio::time::sleep(Duration::from_millis(150)).await;
    let after_chat = env.controller.state(&agent_id).unwrap();
    assert_eq!(after_chat.status, AutonomyStatus::Paused);
    assert_eq!(after_chat.next_think_at, None);
    assert_eq!(after_chat.revision, paused_revision);
    assert_eq!(
        env.controller.pending_len(&agent_id, AutonomyRole::Thinking),
        thinking_pending
    );
    assert_eq!(
        env.controller.pending_len(&agent_id, AutonomyRole::Execution),
        exec_pending
    );
    assert!(!env
        .controller
        .is_role_running(&agent_id, AutonomyRole::Thinking));
    assert!(!env
        .controller
        .is_role_running(&agent_id, AutonomyRole::Execution));

    // Resume restores active + schedule.
    let (status, resumed) = call(
        &env.app,
        "POST",
        &format!("/api/channels/{channel_id}/work/resume"),
        Some("ui_owner"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{resumed}");
    assert_eq!(resumed["status"], "active");
    assert!(resumed["next_think_at"].is_string());

    // Owner removes Bob: REST access is revoked immediately. (Live WS push
    // revocation is covered by the real socket test in `channels::ws_tests`.)
    let (status, removed) = call(
        &env.app,
        "DELETE",
        &format!("/api/channels/{channel_id}/participants/ui_bob"),
        Some("ui_owner"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{removed}");
    let (status, _) = call(
        &env.app,
        "GET",
        &format!("/api/channels/{channel_id}"),
        Some("ui_bob"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, listing) = call(&env.app, "GET", "/api/channels", Some("ui_bob"), None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(listing
        .as_array()
        .unwrap()
        .iter()
        .all(|channel| channel["id"] != channel_id));
    let (_, participants) = call(
        &env.app,
        "GET",
        &format!("/api/channels/{channel_id}/participants"),
        Some("ui_owner"),
        None,
    )
    .await;
    assert!(participants
        .as_array()
        .unwrap()
        .iter()
        .all(|participant| participant["identity_id"] != "ui_bob"));
}

// ---------------------------------------------------------------------------
// 3. Stop aborts a real running execution, its subagents and the record.
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn stop_http_aborts_running_execution_and_subagents() {
    let script = script_with(|ctx| {
        let prompt = context_last_user_text(ctx);
        let after_tool = has_tool_result_after_last_user(ctx);
        if prompt.contains("[Autonomy Role: interaction]") {
            return faux_assistant_message("INTERACTION_OK", StopReason::Stop);
        }
        if prompt.contains("[Autonomy Role: thinking]") {
            if prompt.contains("requirement.updated") && !after_tool {
                return tool_call_message(
                    AUTONOMY_STATE_UPDATE_TOOL,
                    json!({ "execution": { "directive": "STOP_EXEC_MARKER run" } }),
                );
            }
            return faux_assistant_message("THINK_DONE", StopReason::Stop);
        }
        if prompt.contains("SLOW_CHILD_MARKER") {
            if after_tool {
                return faux_assistant_message("child finished", StopReason::Stop);
            }
            return tool_call_message("bash", json!({ "command": "sleep 5" }));
        }
        if prompt.contains("[Autonomy Role: execution]") && prompt.contains("STOP_EXEC_MARKER") {
            if after_tool {
                return faux_assistant_message("STOP_EXEC_DONE", StopReason::Stop);
            }
            return tool_call_message("bash", json!({ "command": "sleep 5" }));
        }
        faux_assistant_message("DEFAULT_OK", StopReason::Stop)
    });
    let env = setup_env(script, None, Duration::from_secs(20)).await;
    let channel_id = create_work(&env, "停止中止").await;
    let agent_id = work_agent_id(&channel_id);

    let (status, patched) = call(
        &env.app,
        "PATCH",
        &format!("/api/channels/{channel_id}/work"),
        Some("ui_owner"),
        Some(json!({ "goal": "STOP_GOAL" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{patched}");
    let (status, started) = call(
        &env.app,
        "POST",
        &format!("/api/channels/{channel_id}/work/start"),
        Some("ui_owner"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{started}");

    let exec_path = env
        .controller
        .role_session(&agent_id, AutonomyRole::Execution)
        .unwrap()
        .path
        .clone();
    let exec_session = env
        .controller
        .role_session(&agent_id, AutonomyRole::Execution)
        .unwrap();
    assert!(
        wait_until(Duration::from_secs(12), || async {
            let text = std::fs::read_to_string(&exec_path).unwrap_or_default();
            env.controller
                .is_role_running(&agent_id, AutonomyRole::Execution)
                && text.contains("STOP_EXEC_MARKER")
                && exec_session.is_running()
        })
        .await,
        "execution did not enter the running bash turn"
    );
    assert!(
        wait_until(Duration::from_secs(5), || async {
            record_threads(&env.pool, &channel_id).await.iter().any(|thread| {
                thread
                    .settings
                    .get("work_execution")
                    .and_then(|meta| meta.get("status"))
                    .and_then(Value::as_str)
                    == Some("running")
            })
        })
        .await,
        "running execution record was not created"
    );

    // Launch a long-running background child under the execution session.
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
    assert!(
        wait_until(Duration::from_secs(8), || async {
            subagents
                .get(&child.session_id)
                .is_some_and(|info| info.status == crate::agent_features::RunStatus::Running)
        })
        .await,
        "background child did not start"
    );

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

    assert!(
        wait_until(Duration::from_secs(15), || async {
            let state = env.controller.state(&agent_id).unwrap();
            let threads = record_threads(&env.pool, &channel_id).await;
            let record_terminal = threads.iter().any(|thread| {
                matches!(
                    thread
                        .settings
                        .get("work_execution")
                        .and_then(|meta| meta.get("status"))
                        .and_then(Value::as_str),
                    Some("aborted" | "failed")
                )
            });
            !env.controller
                .is_role_running(&agent_id, AutonomyRole::Execution)
                && state.status == AutonomyStatus::Stopped
                && state.next_think_at.is_none()
                && state.execution.status == ExecutionStatus::Failed
                && record_terminal
        })
        .await,
        "stop did not abort execution and settle the record"
    );
    let state = env.controller.state(&agent_id).unwrap();
    assert!(state.execution.error.contains("aborted"), "{:?}", state.execution);
    assert!(!exec_session.is_running());
    let child_after = subagents.get(&child.session_id).expect("child queryable");
    assert!(
        child_after.status.is_terminal(),
        "running subagent must be terminated by stop: {child_after:?}"
    );
    let (_, snapshot) = call(
        &env.app,
        "GET",
        &format!("/api/channels/{channel_id}/work"),
        Some("ui_owner"),
        None,
    )
    .await;
    assert!(snapshot["current_execution"].is_null(), "{snapshot}");
    assert_eq!(snapshot["status"], "stopped");
}

// ---------------------------------------------------------------------------
// 4. Restart/recovery integration with a fresh controller over the same data.
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn restart_recovery_restores_work_state_records_and_unanswered_chat() {
    let script_a = script_with(|ctx| {
        let prompt = context_last_user_text(ctx);
        if prompt.contains("[Autonomy Role: interaction]") {
            if prompt.contains("RESTART_HISTORY") {
                return faux_assistant_message("RESTART_HISTORY_REPLY", StopReason::Stop);
            }
            return faux_assistant_message("INTERACTION_A", StopReason::Stop);
        }
        faux_assistant_message("ROLE_A", StopReason::Stop)
    });
    let env = setup_env(script_a, None, Duration::from_secs(10)).await;
    let channel_id = create_work(&env, "重启恢复").await;
    let agent_id = work_agent_id(&channel_id);
    let missing_channel_id = create_work(&env, "缺失绑定").await;
    let missing_agent_id = work_agent_id(&missing_channel_id);
    env.controller.remove_agent(&missing_agent_id).unwrap();

    // A replied historical message must not replay after restart.
    let (status, historical) = call(
        &env.app,
        "POST",
        &format!("/api/channels/{channel_id}/messages"),
        Some("ui_owner"),
        Some(json!({ "content": "RESTART_HISTORY message" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{historical}");
    wait_for_reply(
        &env.pool,
        &channel_id,
        historical["id"].as_str().unwrap(),
        "RESTART_HISTORY_REPLY",
    )
    .await;

    // Active goal and preserved future schedule + channel interval.
    let (status, patched) = call(
        &env.app,
        "PATCH",
        &format!("/api/channels/{channel_id}/work"),
        Some("ui_owner"),
        Some(json!({ "goal": "RESTART_GOAL" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{patched}");
    let (status, _) = call(
        &env.app,
        "POST",
        &format!("/api/channels/{channel_id}/work/start"),
        Some("ui_owner"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        wait_until(Duration::from_secs(10), || async {
            let state = env.controller.state(&agent_id).unwrap();
            state.status == AutonomyStatus::Active
                && state.next_think_at.is_some()
                && env.controller.pending_len(&agent_id, AutonomyRole::Thinking) == 0
                && !env
                    .controller
                    .is_role_running(&agent_id, AutonomyRole::Thinking)
        })
        .await
    );
    let (status, settings_patched) = call(
        &env.app,
        "PATCH",
        &format!("/api/channels/{channel_id}/settings"),
        Some("ui_owner"),
        Some(json!({ "thinking_interval_secs": 45 })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{settings_patched}");
    let future = (chrono::Utc::now() + chrono::Duration::hours(2))
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    env.controller
        .apply_controller_update(
            &agent_id,
            AutonomyPatch::new().next_think_at(Some(future.clone())),
        )
        .unwrap();

    // Unanswered message inserted without delivery (simulated crash).
    let (unanswered, _) = store::create_message(
        &env.pool,
        NewMessage {
            channel_id: &channel_id,
            sender_id: "ui_owner",
            sender_kind: SenderKind::User,
            sender_name: "Owner",
            content: "RESTART_UNANSWERED message",
            embeds: &[],
            attachments: &[],
            mentions: &[],
            reference_id: None,
            client_msg_id: Some("restart-unanswered-1"),
            external_id: None,
            thread_id: None,
        },
    )
    .await
    .unwrap();

    // Residual running execution record.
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
    let channel = store::get_channel(&env.pool, &channel_id)
        .await
        .unwrap()
        .unwrap();
    let (running_thread, _) = crate::channels::threads::create_thread(
        &env.pool,
        crate::channels::threads::NewThread {
            channel_id: &channel_id,
            root_message_id: None,
            owner_identity_id: &channel.owner_identity_id,
            name: Some("running recovery record"),
            is_private: false,
            locked: true,
            auto_archive_duration: kinds::DEFAULT_AUTO_ARCHIVE_MINUTES,
            settings: json!({
                "work_execution": {
                    "run_id": "run_restart_running",
                    "autonomy_agent_id": agent_id,
                    "session_id": exec_session_id,
                    "role": "execution",
                    "status": "running",
                    "started_at": "2026-01-01T00:00:00.000Z",
                    "finished_at": null,
                    "directive": "restart directive",
                    "summary": "partial",
                    "error": null,
                    "entry_start": entry_start,
                    "entry_end": null,
                }
            }),
        },
    )
    .await
    .unwrap();

    // Rebuild a fresh controller/ChannelsState over the same temp dir and pool.
    let new_registry = AgentRegistry::new(
        env.chat_state.session_config.clone(),
        env.pool.clone(),
        Vec::new(),
    );
    let script_b = script_with(|ctx| {
        let prompt = context_last_user_text(ctx);
        if prompt.contains("[Autonomy Role: interaction]") {
            if prompt.contains("RESTART_UNANSWERED") {
                return faux_assistant_message("RESTART_RECOVERED_REPLY", StopReason::Stop);
            }
            return faux_assistant_message("UNEXPECTED_REPLY", StopReason::Stop);
        }
        faux_assistant_message("ROLE_B", StopReason::Stop)
    });
    let new_controller = build_controller(
        &env.temp,
        &env.pool,
        env.chat_state.session_config.clone(),
        script_b,
        Arc::clone(&new_registry),
        None,
        Duration::from_secs(10),
    );
    let new_state =
        ChannelsState::new(env.pool.clone()).with_autonomy(Arc::clone(&new_controller));
    install_adapters(&new_state);
    let new_chat_state =
        ChatApiState::new(env.pool.clone(), env.chat_state.session_config.clone(), new_registry);
    let new_app = build_app(&new_state, &new_chat_state);
    recover_work_channels(&new_state).await;

    // State/schedule/interval restored.
    let recovered = new_controller.state(&agent_id).unwrap();
    assert_eq!(recovered.status, AutonomyStatus::Active);
    assert_eq!(recovered.goal, "RESTART_GOAL");
    assert_eq!(recovered.next_think_at.as_deref(), Some(future.as_str()));
    assert_eq!(
        new_controller.thinking_interval(&agent_id),
        Some(Duration::from_secs(45))
    );

    // Running record corrected to interrupted.
    let corrected = crate::channels::threads::get_thread(&env.pool, &running_thread.id)
        .await
        .unwrap()
        .unwrap();
    let meta = corrected.settings.get("work_execution").unwrap();
    assert_eq!(meta["status"], "interrupted");
    assert_eq!(meta["error"], RESTART_INTERRUPTED_ERROR);
    assert!(meta["finished_at"].is_string());
    assert!(meta["entry_end"].as_u64().unwrap() >= entry_start);

    // Only the unanswered message is replayed; historical reply is not duplicated.
    wait_for_reply(
        &env.pool,
        &channel_id,
        &unanswered.id,
        "RESTART_RECOVERED_REPLY",
    )
    .await;
    tokio::time::sleep(Duration::from_millis(150)).await;
    let messages = timeline_messages(&env.pool, &channel_id).await;
    let replies: Vec<&ChannelMessage> = messages
        .iter()
        .filter(|message| {
            message.sender_kind == SenderKind::Agent
                && message
                    .client_msg_id
                    .as_deref()
                    .is_some_and(|id| id.starts_with("work-reply:"))
        })
        .collect();
    assert_eq!(replies.len(), 2, "historical + recovered only: {replies:?}");
    assert_eq!(
        replies
            .iter()
            .filter(|message| {
                message.client_msg_id.as_deref()
                    == Some(format!("work-reply:{}", unanswered.id).as_str())
            })
            .count(),
        1
    );

    let (status, snapshot) = call(
        &new_app,
        "GET",
        &format!("/api/channels/{channel_id}/work"),
        Some("ui_owner"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{snapshot}");
    assert_eq!(snapshot["status"], "active");
    assert_eq!(snapshot["goal"], "RESTART_GOAL");
    assert!(snapshot["current_execution"].is_null());

    // Missing binding is reported explicitly and never silently rebuilt.
    let (status, missing) = call(
        &new_app,
        "GET",
        &format!("/api/channels/{missing_channel_id}/work"),
        Some("ui_owner"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{missing}");
    assert_eq!(missing["code"], "work_binding_missing");
    assert!(!new_controller.store().exists(&missing_agent_id).unwrap());
}

// ---------------------------------------------------------------------------
// 5. Session view visibility closure: /api/sessions detail + list + search.
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn session_routes_protect_work_execution_sessions_and_filter_list_search() {
    let env = setup_env(script_with(|_| faux_assistant_message("ok", StopReason::Stop)), None, Duration::from_secs(10)).await;
    let channel_id = create_work(&env, "会话可见性").await;
    let agent_id = work_agent_id(&channel_id);

    let session_config = env.chat_state.session_config.clone();
    let cwd = env.temp.path().join("project");
    std::fs::create_dir_all(&cwd).unwrap();

    let secret_path = crate::sessions::create_session_file(&session_config, &cwd).unwrap();
    let secret_header = crate::sessions::codec::read_header(&secret_path).unwrap();
    let secret_session_id = secret_header.id.clone();
    append_lines(
        &secret_path,
        &[
            json!({
                "type": "message",
                "id": "u-secret-1",
                "parentId": null,
                "timestamp": "2026-01-01T00:00:00.000Z",
                "message": {
                    "role": "user",
                    "content": "SECRET_EXEC_CONTENT do not leak",
                    "timestamp": 1
                }
            }),
            json!({
                "type": "message",
                "id": "a-secret-1",
                "parentId": "u-secret-1",
                "timestamp": "2026-01-01T00:00:01.000Z",
                "message": {
                    "role": "assistant",
                    "content": [{"type": "text", "text": "SECRET_EXEC_REPLY"}],
                    "timestamp": 2
                }
            }),
        ],
    )
    .unwrap();

    let ordinary_path = crate::sessions::create_session_file(&session_config, &cwd).unwrap();
    let ordinary_session_id = crate::sessions::codec::read_header(&ordinary_path)
        .unwrap()
        .id
        .clone();
    append_lines(
        &ordinary_path,
        &[json!({
            "type": "message",
            "id": "u-ordinary-1",
            "parentId": null,
            "timestamp": "2026-01-01T00:00:00.000Z",
            "message": {
                "role": "user",
                "content": "ORDINARY_CONTENT",
                "timestamp": 1
            }
        })],
    )
    .unwrap();

    // Map the secret session to a work execution record.
    let channel = store::get_channel(&env.pool, &channel_id)
        .await
        .unwrap()
        .unwrap();
    crate::channels::threads::create_thread(
        &env.pool,
        crate::channels::threads::NewThread {
            channel_id: &channel_id,
            root_message_id: None,
            owner_identity_id: &channel.owner_identity_id,
            name: Some("secret execution record"),
            is_private: false,
            locked: true,
            auto_archive_duration: kinds::DEFAULT_AUTO_ARCHIVE_MINUTES,
            settings: json!({
                "work_execution": {
                    "run_id": "run_visibility",
                    "autonomy_agent_id": agent_id,
                    "session_id": secret_session_id,
                    "role": "execution",
                    "status": "succeeded",
                    "started_at": "2026-01-01T00:00:00.000Z",
                    "finished_at": "2026-01-01T00:00:01.000Z",
                    "directive": "visibility",
                    "summary": "visibility summary",
                    "error": null,
                    "entry_start": 0,
                    "entry_end": 2
                }
            }),
        },
    )
    .await
    .unwrap();

    // Non-participant / missing header is denied on all session routes without
    // leaking content or paths, and DELETE does not remove the file.
    let protected_routes = vec![
        ("GET", format!("/api/sessions/{secret_session_id}"), None),
        (
            "GET",
            format!("/api/sessions/{secret_session_id}/entries"),
            None,
        ),
        (
            "GET",
            format!("/api/sessions/{secret_session_id}/context"),
            None,
        ),
        (
            "GET",
            format!("/api/sessions/{secret_session_id}/artifacts"),
            None,
        ),
        (
            "GET",
            format!("/api/sessions/{secret_session_id}/checkpoints"),
            None,
        ),
        (
            "GET",
            format!("/api/sessions/{secret_session_id}/checkpoints/status"),
            None,
        ),
        (
            "GET",
            format!("/api/sessions/{secret_session_id}/checkpoints/diff?to=abc"),
            None,
        ),
        (
            "GET",
            format!("/api/sessions/{secret_session_id}/reference"),
            None,
        ),
        (
            "GET",
            format!("/api/sessions/{secret_session_id}/entries/u-secret-1/media/0"),
            None,
        ),
        (
            "GET",
            format!("/api/sessions/{secret_session_id}/entries/u-secret-1/thinking?blockIndex=0"),
            None,
        ),
        (
            "POST",
            format!("/api/sessions/{secret_session_id}/auto-name"),
            Some(json!({})),
        ),
        (
            "POST",
            format!("/api/sessions/{secret_session_id}/fork"),
            Some(json!({})),
        ),
        (
            "POST",
            format!("/api/sessions/{secret_session_id}/leaf"),
            Some(json!({ "leafId": "u-secret-1" })),
        ),
        (
            "PATCH",
            format!("/api/sessions/{secret_session_id}"),
            Some(json!({ "name": "hacked" })),
        ),
        (
            "DELETE",
            format!("/api/sessions/{secret_session_id}"),
            None,
        ),
    ];
    for identity in [None, Some("ui_other")] {
        for (method, uri, body) in &protected_routes {
            let (status, response) =
                call(&env.app, method, uri, identity, body.clone()).await;
            assert_eq!(
                status,
                StatusCode::FORBIDDEN,
                "{method} {uri} identity={identity:?} -> {response}"
            );
            assert_eq!(response["code"], "work_execution_forbidden");
            let text = response.to_string();
            assert!(!text.contains("SECRET_EXEC_CONTENT"), "{text}");
            assert!(!text.contains("secret") || !text.contains("record"), "{text}");
        }
    }
    // Session attachment routes under /api/sessions/{id}/files also enforce
    // the same work-execution authorization when a database pool is wired in.
    let files_state = crate::session_files::SessionFilesState {
        chat_files_dir: env.temp.path().join("chat-files"),
        sessions_dir: session_config.sessions_dir.clone(),
        upload_max_size: 1024 * 1024,
        db_pool: Some(env.pool.clone()),
    };
    let files_app = Router::new().nest(
        "/api/sessions",
        crate::session_files::router().with_state(files_state),
    );
    let (status, body) = call(
        &files_app,
        "GET",
        &format!("/api/sessions/{secret_session_id}/files/missing.txt"),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["code"], "work_execution_forbidden");
    let (status, _) = call(
        &files_app,
        "GET",
        &format!("/api/sessions/{secret_session_id}/files/missing.txt"),
        Some("ui_owner"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Batch delete is also guarded and deletes nothing.
    let (status, batch) = call(
        &env.app,
        "POST",
        "/api/sessions/delete",
        None,
        Some(json!({ "ids": [secret_session_id, ordinary_session_id] })),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{batch}");
    assert!(secret_path.is_file());
    assert!(ordinary_path.is_file());

    // Owner/admin can read; adding Bob grants access, removing revokes it.
    for identity in ["ui_owner", "ui_admin"] {
        let (status, detail) = call(
            &env.app,
            "GET",
            &format!("/api/sessions/{secret_session_id}"),
            Some(identity),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{identity}: {detail}");
        let (status, entries) = call(
            &env.app,
            "GET",
            &format!("/api/sessions/{secret_session_id}/entries"),
            Some(identity),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{entries}");
        assert!(entries.to_string().contains("SECRET_EXEC_CONTENT"));
    }
    let (status, _) = call(
        &env.app,
        "POST",
        &format!("/api/channels/{channel_id}/participants"),
        Some("ui_owner"),
        Some(json!({ "identity_id": "ui_bob" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = call(
        &env.app,
        "GET",
        &format!("/api/sessions/{secret_session_id}/context"),
        Some("ui_bob"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // Ordinary non-work session remains accessible without any header.
    let (status, ordinary_detail) = call(
        &env.app,
        "GET",
        &format!("/api/sessions/{ordinary_session_id}"),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{ordinary_detail}");

    let list_ids = |body: &Value| -> Vec<String> {
        body["sessions"]
            .as_array()
            .map(|sessions| {
                sessions
                    .iter()
                    .filter_map(|session| session["id"].as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default()
    };
    let (status, anon_list) = call(&env.app, "GET", "/api/sessions?details=1", None, None).await;
    assert_eq!(status, StatusCode::OK, "{anon_list}");
    assert!(list_ids(&anon_list).contains(&ordinary_session_id));
    assert!(!list_ids(&anon_list).contains(&secret_session_id));

    let (status, outsider_list) = call(
        &env.app,
        "GET",
        "/api/sessions?details=1",
        Some("ui_other"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{outsider_list}");
    assert!(!list_ids(&outsider_list).contains(&secret_session_id));

    for identity in ["ui_owner", "ui_admin", "ui_bob"] {
        let (status, list) = call(
            &env.app,
            "GET",
            "/api/sessions?details=1",
            Some(identity),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{identity}: {list}");
        let ids = list_ids(&list);
        assert!(ids.contains(&ordinary_session_id), "{identity}: {ids:?}");
        assert!(ids.contains(&secret_session_id), "{identity}: {ids:?}");
    }

    let search_ids = |body: &Value| -> Vec<String> {
        body["results"]
            .as_array()
            .map(|results| {
                results
                    .iter()
                    .filter_map(|hit| hit["sessionId"].as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default()
    };
    let (status, anon_search) = call(
        &env.app,
        "GET",
        "/api/sessions/search?q=SECRET_EXEC_CONTENT",
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{anon_search}");
    assert!(!search_ids(&anon_search).contains(&secret_session_id));

    let (status, owner_search) = call(
        &env.app,
        "GET",
        "/api/sessions/search?q=SECRET_EXEC_CONTENT",
        Some("ui_owner"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{owner_search}");
    assert!(search_ids(&owner_search).contains(&secret_session_id));

    let (status, outsider_search) = call(
        &env.app,
        "GET",
        "/api/sessions/search?q=SECRET_EXEC_CONTENT",
        Some("ui_other"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{outsider_search}");
    assert!(!search_ids(&outsider_search).contains(&secret_session_id));

    // Remove Bob: session detail and list/search hide it again.
    let (status, _) = call(
        &env.app,
        "DELETE",
        &format!("/api/channels/{channel_id}/participants/ui_bob"),
        Some("ui_owner"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = call(
        &env.app,
        "GET",
        &format!("/api/sessions/{secret_session_id}"),
        Some("ui_bob"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, bob_list) = call(
        &env.app,
        "GET",
        "/api/sessions?details=1",
        Some("ui_bob"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(!list_ids(&bob_list).contains(&secret_session_id));
}
