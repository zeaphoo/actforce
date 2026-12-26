//! Single-user `/api/agent/*` routes: create session, command dispatch, running.

use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::agent_runtime::RuntimeError;
use crate::chat_api::{error_response, runtime_error_response, ChatApiState};
use crate::config::AgentBackend;

pub fn router() -> Router<ChatApiState> {
    Router::new()
        .nest("/subagents", crate::subagent_routes::router())
        .route("/new", post(new_session))
        .route("/backends", get(backends))
        .route("/running", get(running))
        .route("/debug", get(debug))
        .route("/{id}/command", post(command))
        .route("/{id}/state", get(state_of_session))
        .route("/{id}/system-prompt", get(system_prompt_of_session))
        .route("/{id}/bash-output", get(bash_output))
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

/// Supported runtime backends for the session backend selector. QuickPI is the
/// default/primary runtime; AgentCore is the legacy compatibility adapter.
async fn backends() -> Response {
    let entries: Vec<Value> = AgentBackend::SUPPORTED
        .iter()
        .copied()
        .map(|backend| {
            json!({
                "id": backend.as_str(),
                "label": backend.label(),
                "available": true,
            })
        })
        .collect();
    no_store_json(json!({
        "default": AgentBackend::default().as_str(),
        "backends": entries,
    }))
}

async fn running(State(state): State<ChatApiState>) -> Response {
    no_store_json(state.sessions_status_payload())
}

/// Read-only local diagnostics: runtime/stream bookkeeping only. Never
/// includes session content, system prompts, model keys, or credentials.
async fn debug(State(state): State<ChatApiState>) -> Response {
    let mut runtime_ids = state.registry.all_ids();
    runtime_ids.sort();
    let running_session_ids = state.registry.running_ids();
    let subagents_active_session_ids = state.registry.subagents_active_ids();
    let stream = state.hub.debug_snapshot();
    let protocol_limits = stream.get("limits").cloned().unwrap_or(Value::Null);
    no_store_json(json!({
        "now": chrono::Utc::now().timestamp_millis(),
        "protocol": stream.get("protocol").cloned().unwrap_or(Value::Null),
        "protocolLimits": protocol_limits,
        "runningSessionIds": running_session_ids,
        "runtimeCount": runtime_ids.len(),
        "runtimeIds": runtime_ids.clone(),
        "runtimes": {
            "count": runtime_ids.len(),
            "ids": runtime_ids,
        },
        "subagentsActiveSessionIds": subagents_active_session_ids,
        "stream": stream,
    }))
}

async fn authorize_execution_session(
    state: &ChatApiState,
    headers: &HeaderMap,
    id: &str,
) -> Result<(), Response> {
    if crate::channels::work::records::authorize_work_execution_session(
        &state.db_pool,
        headers,
        id,
    )
    .await
    {
        Ok(())
    } else {
        Err(error_response(
            StatusCode::FORBIDDEN,
            "work_execution_forbidden",
            "work execution session is restricted to channel participants",
        ))
    }
}

async fn state_of_session(
    State(state): State<ChatApiState>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Response {
    if let Err(response) = authorize_execution_session(&state, &headers, &id).await {
        return response;
    }
    match state.registry.open_by_id(&id) {
        Ok(runtime) => no_store_json(runtime.state().await),
        Err(error) => runtime_error_response(error),
    }
}

async fn system_prompt_of_session(
    State(state): State<ChatApiState>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Response {
    if let Err(response) = authorize_execution_session(&state, &headers, &id).await {
        return response;
    }
    match state.registry.open_by_id(&id) {
        Ok(runtime) => match runtime.system_prompt().await {
            Ok(value) => no_store_json(value),
            Err(error) => runtime_error_response(error),
        },
        Err(error) => runtime_error_response(error),
    }
}

async fn command(
    State(state): State<ChatApiState>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    Json(command): Json<Value>,
) -> Response {
    if let Err(response) = authorize_execution_session(&state, &headers, &id).await {
        return response;
    }
    run_command(state, id, command).await
}

/// Execute one `/api/agent` command. Shared by the HTTP route and the
/// WebSocket `cmd` op so both paths have identical validation/side effects.
pub async fn run_command(state: ChatApiState, id: String, command: Value) -> Response {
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

const MAX_INLINE_BASH_OUTPUT_BYTES: u64 = 5 * 1024 * 1024;

#[derive(Debug, Deserialize, Default)]
struct BashOutputQuery {
    path: Option<String>,
    download: Option<String>,
}

fn valid_bash_output_name(name: &str) -> bool {
    let stem = if let Some(rest) = name.strip_prefix("bash-") {
        rest.strip_suffix(".log")
    } else if let Some(rest) = name.strip_prefix("pi-bash-") {
        rest.strip_suffix(".log")
    } else {
        None
    };
    stem.is_some_and(|stem| {
        !stem.is_empty()
            && stem
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-')
    })
}

fn collect_full_output_paths(value: &Value, out: &mut Vec<String>) {
    match value {
        Value::Object(map) => {
            for (key, item) in map {
                if matches!(key.as_str(), "fullOutputPath" | "full_output_path") {
                    if let Some(path) = item.as_str().filter(|path| !path.is_empty()) {
                        out.push(path.to_string());
                    }
                }
                collect_full_output_paths(item, out);
            }
        }
        Value::Array(items) => {
            for item in items {
                collect_full_output_paths(item, out);
            }
        }
        _ => {}
    }
}

/// `GET /api/agent/{id}/bash-output?path=...`: read a bash full-output temp
/// file, but only when the session transcript references that exact path.
async fn bash_output(
    State(state): State<ChatApiState>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    Query(query): Query<BashOutputQuery>,
) -> Response {
    if let Err(response) = authorize_execution_session(&state, &headers, &id).await {
        return response;
    }
    let Some(requested_raw) = query.path.filter(|value| !value.trim().is_empty()) else {
        return error_response(
            StatusCode::BAD_REQUEST,
            "invalid_argument",
            "path is required",
        );
    };
    let download = query.download.as_deref() == Some("1");
    let Some(session_path) = crate::sessions::resolve_session_path(&state.session_config, &id)
    else {
        return error_response(StatusCode::NOT_FOUND, "session_not_found", "Session not found");
    };
    let result = tokio::task::spawn_blocking(move || -> Result<Response, (StatusCode, &'static str, String)> {
        let requested = std::path::PathBuf::from(&requested_raw);
        let Some(name) = requested.file_name().and_then(|name| name.to_str()) else {
            return Err((
                StatusCode::BAD_REQUEST,
                "invalid_argument",
                "invalid output path".to_string(),
            ));
        };
        if !valid_bash_output_name(name) {
            return Err((
                StatusCode::BAD_REQUEST,
                "invalid_argument",
                "invalid output path".to_string(),
            ));
        }
        let temp_root = std::env::temp_dir()
            .canonicalize()
            .unwrap_or_else(|_| std::env::temp_dir());
        let resolved = requested.canonicalize().map_err(|_| {
            (
                StatusCode::NOT_FOUND,
                "file_not_found",
                "Full output unavailable".to_string(),
            )
        })?;
        if !resolved.starts_with(&temp_root) || resolved == temp_root {
            return Err((
                StatusCode::BAD_REQUEST,
                "invalid_argument",
                "invalid output path".to_string(),
            ));
        }
        let metadata = resolved.metadata().map_err(|_| {
            (
                StatusCode::NOT_FOUND,
                "file_not_found",
                "Full output unavailable".to_string(),
            )
        })?;
        if !metadata.is_file() {
            return Err((
                StatusCode::NOT_FOUND,
                "file_not_found",
                "Full output unavailable".to_string(),
            ));
        }
        let session = crate::sessions::read_session(&session_path).map_err(|_| {
            (
                StatusCode::NOT_FOUND,
                "session_not_found",
                "Session not found".to_string(),
            )
        })?;
        let mut references = Vec::new();
        collect_full_output_paths(
            &serde_json::Value::Array(session.entries.clone()),
            &mut references,
        );
        let referenced = references.iter().any(|reference| {
            let reference_path = std::path::Path::new(reference);
            reference_path == requested
                || reference_path == resolved
                || reference_path
                    .canonicalize()
                    .ok()
                    .is_some_and(|path| path == resolved)
        });
        if !referenced {
            return Err((
                StatusCode::FORBIDDEN,
                "forbidden",
                "Path is not referenced by this session".to_string(),
            ));
        }
        if download {
            let bytes = std::fs::read(&resolved).map_err(|_| {
                (
                    StatusCode::NOT_FOUND,
                    "file_not_found",
                    "Full output unavailable".to_string(),
                )
            })?;
            return Ok((
                StatusCode::OK,
                [
                    (header::CONTENT_TYPE, "text/plain; charset=utf-8".to_string()),
                    (
                        header::CONTENT_DISPOSITION,
                        "attachment; filename=\"bash-output.log\"".to_string(),
                    ),
                    (header::CACHE_CONTROL, "no-store".to_string()),
                ],
                bytes,
            )
                .into_response());
        }
        if metadata.len() > MAX_INLINE_BASH_OUTPUT_BYTES {
            return Err((
                StatusCode::PAYLOAD_TOO_LARGE,
                "output_too_large",
                format!(
                    "Full output is too large to display (limit {MAX_INLINE_BASH_OUTPUT_BYTES} bytes)"
                ),
            ));
        }
        let bytes = std::fs::read(&resolved).map_err(|_| {
            (
                StatusCode::NOT_FOUND,
                "file_not_found",
                "Full output unavailable".to_string(),
            )
        })?;
        let size = bytes.len();
        Ok((
            [(header::CACHE_CONTROL, HeaderValue::from_static("no-store"))],
            Json(json!({
                "success": true,
                "data": {
                    "output": String::from_utf8_lossy(&bytes),
                    "size": size,
                },
            })),
        )
            .into_response())
    })
    .await;
    match result {
        Ok(Ok(response)) => response,
        Ok(Err((status, code, message))) => error_response(status, code, message),
        Err(error) => error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            error.to_string(),
        ),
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


#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent_runtime::AgentRegistry;
    use std::sync::Arc;
    use crate::chat_api::ChatApiState;
    use crate::sessions::{create_session_file, SessionConfig};
    use axum::body::Body;
    use axum::http::{Method, Request};
    use quickpi_ai::providers::faux::{FauxProvider, FauxScript};
    use quickpi_ai::types::Api;
    use sqlx::sqlite::SqlitePoolOptions;
    use tower::ServiceExt;

    async fn test_state() -> (ChatApiState, tempfile::TempDir, Arc<AgentRegistry>) {
        let temp = tempfile::tempdir().unwrap();
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        sqlx::migrate!("./migrations").run(&pool).await.unwrap();
        let config = SessionConfig::new(temp.path().join("sessions"), temp.path().join("cache"));
        std::fs::create_dir_all(&config.sessions_dir).unwrap();
        let registry = AgentRegistry::new(config.clone(), pool.clone(), Vec::new());
        let model = quickpi_ai::Model::new("faux-1", "Faux", Api::Faux, "faux", "http://localhost:0");
        let provider = FauxProvider::with_models(
            FauxScript::new().with_text("hello"),
            vec![model.clone()],
        );
        registry.set_model_override(model, vec![provider]);
        let state = ChatApiState::new(pool, config, registry.clone());
        (state, temp, registry)
    }

    async fn call(app: &Router, method: Method, uri: &str, body: Option<Value>) -> (StatusCode, Value) {
        let request = match body {
            Some(body) => Request::builder()
                .method(method)
                .uri(uri)
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
            None => Request::builder().method(method).uri(uri).body(Body::empty()).unwrap(),
        };
        let response = app.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 20).await.unwrap();
        let value = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes).unwrap_or(Value::Null)
        };
        (status, value)
    }

    #[tokio::test]
    async fn system_prompt_endpoint_returns_prompt_and_context_files() {
        let (state, temp, registry) = test_state().await;
        let cwd = temp.path().join("project");
        std::fs::create_dir_all(&cwd).unwrap();
        std::fs::write(cwd.join("AGENTS.md"), "Follow the project rules.").unwrap();
        let config = SessionConfig::new(temp.path().join("sessions"), temp.path().join("cache"));
        let _ = config;
        let path = create_session_file(&state.session_config, &cwd).unwrap();
        let id = crate::sessions::codec::read_header(&path).unwrap().id;
        let app = Router::new().nest("/api/agent", router().with_state(state));
        let (status, body) = call(
            &app,
            Method::GET,
            &format!("/api/agent/{id}/system-prompt"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let prompt = body["systemPrompt"].as_str().unwrap();
        assert!(prompt.contains("Follow the project rules."), "{prompt}");
        assert_eq!(body["sessionId"], id);
        let files = body["contextFiles"].as_array().unwrap();
        assert_eq!(files.len(), 1);
        assert!(files[0]["path"].as_str().unwrap().ends_with("AGENTS.md"));

        // getState also exposes contextUsage and a fallback marker.
        let (status, state_body) = call(&app, Method::GET, &format!("/api/agent/{id}/state"), None).await;
        assert_eq!(status, StatusCode::OK, "{state_body}");
        assert!(state_body["contextUsage"]["contextWindow"].as_u64().unwrap() > 0);
        assert_eq!(state_body["contextUsage"]["tokens"], 0);
        assert_eq!(state_body["modelFallback"], false);
        let _ = registry;
        let _ = temp;
    }

    #[tokio::test]
    async fn bash_output_requires_a_referenced_temp_file_and_supports_download() {
        let (state, temp, _registry) = test_state().await;
        let cwd = temp.path().join("project");
        std::fs::create_dir_all(&cwd).unwrap();
        let path = create_session_file(&state.session_config, &cwd).unwrap();
        let id = crate::sessions::codec::read_header(&path).unwrap().id;
        let dir = std::env::temp_dir().join(format!(
            "tmp-actforce-bash-test-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let output = dir.join(format!("bash-{}.log", uuid::Uuid::new_v4().simple()));
        std::fs::write(&output, "full bash output\nsecond line\n").unwrap();
        let bash_execution_output =
            dir.join(format!("bash-{}.log", uuid::Uuid::new_v4().simple()));
        std::fs::write(&bash_execution_output, "local command output\n").unwrap();
        let other = dir.join(format!("bash-{}.log", uuid::Uuid::new_v4().simple()));
        std::fs::write(&other, "not referenced\n").unwrap();

        let tool_result = json!({
            "type": "message", "id": "t1", "parentId": "u1",
            "timestamp": "2026-01-01T00:00:01.000Z",
            "message": {
                "role": "toolResult", "toolCallId": "c1", "toolName": "bash",
                "content": [{"type": "text", "text": "tail"}],
                "details": {"full_output_path": output.to_string_lossy()},
                "isError": false, "timestamp": 2
            }
        });
        let bash_execution = json!({
            "type": "message", "id": "b1", "parentId": "t1",
            "timestamp": "2026-01-01T00:00:02.000Z",
            "message": {
                "role": "bashExecution", "command": "echo local",
                "output": "local command output",
                "fullOutputPath": bash_execution_output.to_string_lossy(),
                "exitCode": 0, "timestamp": 3
            }
        });
        crate::sessions::append_lines(&path, &[tool_result, bash_execution]).unwrap();

        let app = Router::new().nest("/api/agent", router().with_state(state));
        let encode = |path: &std::path::Path| {
            percent_encoding::utf8_percent_encode(
                &path.to_string_lossy(),
                percent_encoding::NON_ALPHANUMERIC,
            )
            .to_string()
        };

        let (status, body) = call(
            &app,
            Method::GET,
            &format!("/api/agent/{id}/bash-output?path={}", encode(&output)),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["success"], true);
        assert_eq!(body["data"]["output"], "full bash output\nsecond line\n");

        let (status, body) = call(
            &app,
            Method::GET,
            &format!(
                "/api/agent/{id}/bash-output?path={}",
                encode(&bash_execution_output)
            ),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["data"]["output"], "local command output\n");

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::GET)
                    .uri(format!(
                        "/api/agent/{id}/bash-output?path={}&download=1",
                        encode(&output)
                    ))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert!(response
            .headers()
            .get("content-disposition")
            .and_then(|value| value.to_str().ok())
            .is_some_and(|value| value.contains("attachment")));
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
            .await
            .unwrap();
        assert_eq!(&bytes[..], b"full bash output\nsecond line\n");

        let (status, body) = call(
            &app,
            Method::GET,
            &format!("/api/agent/{id}/bash-output?path={}", encode(&other)),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{body}");

        let (status, _) = call(
            &app,
            Method::GET,
            &format!("/api/agent/{id}/bash-output?path={}", encode(&dir.join("not-a-log.txt"))),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);

        let (status, _) = call(
            &app,
            Method::GET,
            &format!("/api/agent/{id}/bash-output"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);

        let (status, _) = call(
            &app,
            Method::GET,
            &format!("/api/agent/missing-session/bash-output?path={}", encode(&output)),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn get_and_set_tools_command_returns_preset_and_active_tools() {
        let (state, temp, _registry) = test_state().await;
        let cwd = temp.path().join("project");
        std::fs::create_dir_all(&cwd).unwrap();
        let path = create_session_file(&state.session_config, &cwd).unwrap();
        let id = crate::sessions::codec::read_header(&path).unwrap().id;
        let app = Router::new().nest("/api/agent", router().with_state(state));

        let (status, tools) = call(
            &app,
            Method::POST,
            &format!("/api/agent/{id}/command"),
            Some(json!({"type": "getTools"})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{tools}");
        let data = &tools["data"];
        assert!(!data["all"].as_array().unwrap().is_empty());
        assert!(data["all"]
            .as_array()
            .unwrap()
            .iter()
            .any(|tool| tool["name"] == "read" && !tool["description"].as_str().unwrap().is_empty()));
        assert!(data["active"].as_array().unwrap().iter().any(|name| name == "read"));

        let (status, changed) = call(
            &app,
            Method::POST,
            &format!("/api/agent/{id}/command"),
            Some(json!({"type": "setTools", "preset": "readonly", "tool_names": []})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{changed}");
        assert_eq!(changed["data"]["preset"], "readonly");
        let active: Vec<&str> = changed["data"]["active"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .collect();
        assert!(active.contains(&"read"));
        assert!(!active.contains(&"write"));
        assert!(!active.contains(&"bash"));

        let (status, tools_after) = call(
            &app,
            Method::POST,
            &format!("/api/agent/{id}/command"),
            Some(json!({"type": "getTools"})),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(tools_after["data"]["preset"], "readonly");
        let active_after: Vec<&str> = tools_after["data"]["active"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .collect();
        assert_eq!(active_after, active);
        let read_item = tools_after["data"]["all"]
            .as_array()
            .unwrap()
            .iter()
            .find(|tool| tool["name"] == "read")
            .unwrap();
        assert_eq!(read_item["active"], true);
        let write_item = tools_after["data"]["all"]
            .as_array()
            .unwrap()
            .iter()
            .find(|tool| tool["name"] == "write")
            .unwrap();
        assert_eq!(write_item["active"], false);
        let _ = temp;
    }

    #[tokio::test]
    async fn debug_endpoint_reports_runtime_and_stream_diagnostics_without_secrets() {
        let (state, temp, registry) = test_state().await;
        let cwd = temp.path().join("project");
        std::fs::create_dir_all(&cwd).unwrap();
        let path = create_session_file(&state.session_config, &cwd).unwrap();
        let id = crate::sessions::codec::read_header(&path).unwrap().id;
        let runtime = registry.open(&path).unwrap();
        registry.begin_subagent_run(&id);
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let channel = format!("agent:{id}");
        state
            .hub
            .subscribe(1, &channel, None, &tx);
        state
            .hub
            .ensure_channel_snapshot(&channel, json!({"type": "connected"}));
        state.hub.publish(&channel, json!({"type": "delta"}));

        let app = Router::new().nest("/api/agent", router().with_state(state));
        let (status, body) = call(&app, Method::GET, "/api/agent/debug", None).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(body["now"].as_i64().is_some());
        assert_eq!(body["protocol"], 1);
        assert_eq!(body["runtimeCount"], 1);
        assert_eq!(body["runtimes"]["count"], 1);
        assert_eq!(body["runtimeIds"][0], id);
        assert_eq!(body["runtimes"]["ids"][0], id);
        assert_eq!(body["runningSessionIds"], json!([]));
        assert_eq!(body["subagentsActiveSessionIds"][0], id);
        assert_eq!(body["stream"]["protocol"], 1);
        assert_eq!(body["stream"]["channelCount"], 1);
        assert_eq!(body["stream"]["subscriberCount"], 1);
        assert_eq!(body["stream"]["channels"][0]["channel"], channel);
        assert_eq!(body["stream"]["channels"][0]["seq"], 2);
        assert_eq!(body["stream"]["channels"][0]["subscribers"], 1);
        assert_eq!(body["stream"]["channels"][0]["subscriberCount"], 1);
        assert!(body["stream"]["channels"][0]["ringBytes"].as_u64().unwrap() > 0);
        assert!(body["stream"]["channels"][0]["ageMs"].as_u64().is_some());
        assert_eq!(body["stream"]["limits"]["frameBytes"], 1024 * 1024);
        assert_eq!(body["protocolLimits"]["channels"], 64);
        // Diagnostics must never leak prompt or runtime secrets.
        let text = body.to_string();
        assert!(!text.contains("systemPrompt"));
        assert!(!text.contains("api_key"));
        let _ = runtime;
        let _ = temp;
    }

    #[tokio::test]
    async fn agent_backends_endpoint_lists_supported_backends() {
        let (state, _temp, _registry) = test_state().await;
        let app = Router::new().nest("/api/agent", router().with_state(state));
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::GET)
                    .uri("/api/agent/backends")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response
                .headers()
                .get(header::CACHE_CONTROL)
                .and_then(|value| value.to_str().ok()),
            Some("no-store")
        );
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
            .await
            .unwrap();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["default"], "quickpi");
        let backends = body["backends"].as_array().unwrap();
        let quickpi = backends.iter().find(|item| item["id"] == "quickpi").unwrap();
        assert_eq!(quickpi["label"], "QuickPI");
        assert_eq!(quickpi["available"], true);
        let agentcore = backends.iter().find(|item| item["id"] == "agentcore").unwrap();
        assert_eq!(agentcore["label"], "AgentCore");
        assert_eq!(agentcore["available"], true);
    }

    #[tokio::test]
    async fn agentcore_unsupported_commands_return_explicit_400_errors() {
        let (state, temp, _registry) = test_state().await;
        let cwd = temp.path().join("project");
        std::fs::create_dir_all(&cwd).unwrap();
        let app = Router::new().nest("/api/agent", router().with_state(state.clone()));
        let (status, created) = call(
            &app,
            Method::POST,
            "/api/agent/new",
            Some(json!({
                "cwd": cwd.to_string_lossy(),
                "backend": "agentcore",
                "type": "ensure_session",
            })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{created}");
        let id = created["sessionId"].as_str().unwrap().to_string();
        for command in [
            json!({"type": "compact"}),
            json!({"type": "abortCompaction"}),
            json!({"type": "setAutoCompaction", "enabled": false}),
            json!({"type": "clearQueue"}),
            json!({"type": "steer", "message": "now"}),
            json!({"type": "followUp", "message": "later"}),
            json!({"type": "getTools"}),
        ] {
            let (status, body) = call(
                &app,
                Method::POST,
                &format!("/api/agent/{id}/command"),
                Some(command.clone()),
            )
            .await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{command} -> {body}");
            assert_eq!(body["code"], "unsupported_command", "{command} -> {body}");
            assert!(
                body["message"]
                    .as_str()
                    .unwrap_or("")
                    .contains("agentcore"),
                "{command} -> {body}"
            );
        }
        let (status, state_body) = call(
            &app,
            Method::GET,
            &format!("/api/agent/{id}/state"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{state_body}");
        assert_eq!(state_body["backend"], "agentcore");
    }
}
