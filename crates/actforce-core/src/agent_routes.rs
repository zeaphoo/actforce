//! Single-user `/api/agent/*` routes: create session, command dispatch, running.

use axum::extract::{Path as AxumPath, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::agent_runtime::RuntimeError;
use crate::chat_api::{error_response, runtime_error_response, ChatApiState};

pub fn router() -> Router<ChatApiState> {
    Router::new()
        .route("/new", post(new_session))
        .route("/running", get(running))
        .route("/{id}/command", post(command))
        .route("/{id}/state", get(state_of_session))
}

fn no_store_json(value: Value) -> Response {
    (
        [(header::CACHE_CONTROL, HeaderValue::from_static("no-store"))],
        Json(value),
    )
        .into_response()
}

fn command_error(error: RuntimeError) -> Response {
    if error.code == "invalid_command" {
        let mut response = runtime_error_response(error);
        *response.status_mut() = StatusCode::BAD_REQUEST;
        response
    } else {
        runtime_error_response(error)
    }
}

#[derive(Debug, Deserialize, Default)]
struct NewSessionBody {
    cwd: Option<String>,
    llm_model_id: Option<String>,
    backend: Option<String>,
    name: Option<String>,
    thinking_level: Option<String>,
    tool_names: Option<Vec<String>>,
    #[serde(rename = "type")]
    kind: Option<String>,
    message: Option<String>,
    images: Option<Value>,
    attachments: Option<Value>,
    streaming_behavior: Option<String>,
    #[serde(rename = "streamingBehavior")]
    streaming_behavior_camel: Option<String>,
}

async fn new_session(
    State(state): State<ChatApiState>,
    Json(body): Json<NewSessionBody>,
) -> Response {
    let cwd = body.cwd.unwrap_or_default();
    let runtime = match state
        .registry
        .create_session(
            &cwd,
            body.llm_model_id.as_deref(),
            body.backend.as_deref(),
            body.thinking_level.as_deref(),
            body.tool_names.as_deref(),
            body.name.as_deref(),
            None,
        )
        .await
    {
        Ok(runtime) => runtime,
        Err(error) => return runtime_error_response(error),
    };
    let state_value = runtime.state().await;
    let info = crate::sessions::read_session(runtime.path())
        .ok()
        .map(|session| {
            let mut info = session.info();
            let project = crate::projects::get_project_by_root(&state.db_pool, &session.header.cwd);
            info
        });
    let ensure_only = body.kind.as_deref() == Some("ensure_session");
    if !ensure_only {
        if let Some(message) = body.message.as_deref().filter(|message| !message.trim().is_empty()) {
            let command = json!({
                "type": "prompt",
                "message": message,
                "images": body.images,
                "attachments": body.attachments,
                "streamingBehavior": body
                    .streaming_behavior_camel
                    .or(body.streaming_behavior)
                    .unwrap_or_else(|| "followUp".to_string()),
            });
            if let Err(error) = crate::checkpoints::ensure_baseline(runtime.path()).await {
                tracing::debug!(%error, "checkpoint baseline unavailable");
            }
            if let Err(error) = runtime.send_command(command).await {
                return runtime_error_response(error);
            }
            auto_name_if_empty(runtime.path(), body.message.as_deref().unwrap_or("")).await;
        }
    }
    let session_id = runtime.id.clone();
    let cwd = runtime.cwd.to_string_lossy().into_owned();
    let capabilities = state_value.get("model").cloned().unwrap_or(Value::Null);
    let _ = info;
    no_store_json(json!({
        "success": true,
        "sessionId": session_id,
        "backend": runtime.backend().as_str(),
        "cwd": cwd,
        "model": capabilities,
        "thinkingLevel": state_value.get("thinkingLevel").cloned().unwrap_or(Value::Null),
        "data": null,
    }))
}

async fn running(State(state): State<ChatApiState>) -> Response {
    no_store_json(json!({
        "sessionListVersion": state.index.version(),
        "runningSessionIds": state.registry.running_ids(),
        "awaitingInputSessionIds": [],
        "completionNotificationSuppressedSessionIds": [],
        "subagentsActiveSessionIds": [],
        "sessionUiStateRevision": 0,
    }))
}

async fn state_of_session(
    State(state): State<ChatApiState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    match state.registry.open_by_id(&id) {
        Ok(runtime) => no_store_json(runtime.state().await),
        Err(error) => runtime_error_response(error),
    }
}

async fn command(
    State(state): State<ChatApiState>,
    AxumPath(id): AxumPath<String>,
    Json(command): Json<Value>,
) -> Response {
    let runtime = match state.registry.open_by_id(&id) {
        Ok(runtime) => runtime,
        Err(error) => return runtime_error_response(error),
    };
    let kind = command
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    if kind == "prompt" && !runtime.is_running() {
        if let Err(error) = crate::checkpoints::ensure_baseline(runtime.path()).await {
            tracing::debug!(%error, "checkpoint baseline unavailable");
        }
    }
    let prompt_for_name = prompt_text(&command);
    match runtime.send_command(command).await {
        Ok(data) => {
            if kind == "prompt" || kind == "setSessionName" || kind == "setBackend" {
                if kind == "prompt" {
                    auto_name_if_empty(runtime.path(), &prompt_for_name).await;
                }
                state.index.invalidate(runtime.path());
            }
            no_store_json(json!({"success": true, "data": data}))
        }
        Err(error) => command_error(error),
    }
}

#[allow(dead_code)]
fn _unused(_: StatusCode, _: &str) -> Response {
    error_response(StatusCode::BAD_REQUEST, "bad_request", "bad request")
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
                .filter_map(|block| block.get("text").and_then(Value::as_str))
                .collect::<Vec<_>>()
                .join("\n");
        }
    }
    String::new()
}

async fn auto_name_if_empty(path: &std::path::Path, message: &str) {
    let text = message.trim();
    if text.is_empty() {
        return;
    }
    let title: String = text.chars().take(30).collect();
    let path = path.to_path_buf();
    let _ = tokio::task::spawn_blocking(move || {
        let session = crate::sessions::read_session(&path)?;
        if crate::sessions::session_title(&session.entries).is_some() {
            return Ok::<(), anyhow::Error>(());
        }
        crate::sessions::append_session_info(&path, &title)?;
        Ok(())
    })
    .await;
}
