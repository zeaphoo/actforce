//! Single-user `/api/sessions/*` routes: list, snapshot, rename, delete,
//! entries, context, artifacts, checkpoints, and entry media.

use std::path::{Path, PathBuf};

use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::agent_runtime::RuntimeError;
use crate::chat_api::{error_response, runtime_error_response, ChatApiState};
use crate::checkpoints::diff::{cap_diff_text, parse_unified_diff, validate_diff_path, MAX_DIFF_BYTES};
use crate::checkpoints::manager::CheckpointAvailability;
use crate::checkpoints::store::{CheckpointStore, OpenStore};
use crate::sessions::custom::{turn_checkpoints_from_entries, CheckpointFileChange, CheckpointKind, CheckpointRecord};
use crate::sessions::index::ProjectRef;
use crate::session_search;
use crate::sessions::{
    append_session_info, build_context, build_tree, compute_context_usage, compute_stats,
    entry_id, entry_type, read_session_repairing_interruptions, resolve_session_path,
    resolve_session_settings, slice_active_branch, SessionConfig, SessionInfo,
    DEFAULT_CONTEXT_WINDOW,
};

pub fn router() -> Router<ChatApiState> {
    Router::new()
        .route("/", get(list_sessions))
        // Static routes are registered before `/{id}` so axum never resolves
        // `search`, `ui-state` or `delete` as a session id.
        .route("/ui-state", get(get_ui_state).post(update_ui_state))
        .route("/delete", post(delete_sessions))
        .route("/search", get(search_sessions))
        .route("/{id}/fork", post(fork_session))
        .route("/{id}/leaf", post(set_leaf))
        .route("/{id}/auto-name", post(auto_name))
        .route("/{id}/reference", get(reference))
        .route("/{id}", get(get_session).patch(rename_session).delete(delete_session))
        .route("/{id}/entries", get(entries))
        .route("/{id}/context", get(context))
        .route("/{id}/artifacts", get(artifacts))
        .route("/{id}/checkpoints", get(checkpoints))
        .route("/{id}/checkpoints/status", get(checkpoint_status))
        .route("/{id}/checkpoints/diff", get(checkpoint_diff))
        .route("/{id}/entries/{entry_id}/media/{index}", get(entry_media))
        .route("/{id}/entries/{entry_id}/thinking", get(entry_thinking))
}

fn no_store_json(value: Value) -> Response {
    (
        [(header::CACHE_CONTROL, HeaderValue::from_static("no-store"))],
        Json(value),
    )
        .into_response()
}

fn runtime_not_found(message: impl Into<String>) -> Response {
    runtime_error_response(RuntimeError::not_found(message))
}

fn work_execution_forbidden() -> Response {
    error_response(
        StatusCode::FORBIDDEN,
        "work_execution_forbidden",
        "work execution session is restricted to channel participants",
    )
}

/// Gate session reads/writes for work execution sessions. Ordinary sessions
/// always pass; work execution sessions require a current participant (or
/// workspace admin) identity header.
async fn authorize_session(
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
        Err(work_execution_forbidden())
    }
}

fn resolve_path(state: &ChatApiState, id: &str) -> Option<PathBuf> {
    resolve_session_path(&state.session_config, id)
}

async fn project_refs(state: &ChatApiState) -> Vec<ProjectRef> {
    crate::projects::list_projects_all(&state.db_pool)
        .await
        .unwrap_or_default()
        .into_iter()
        .map(|project| ProjectRef {
            id: project.id,
            name: project.name,
            root_dir: project.root_dir,
        })
        .collect()
}

fn attach_running(info: &mut SessionInfo, state: &ChatApiState) {
    info.running = state.registry.get(&info.id).map(|r| r.is_running()).unwrap_or(false);
    if info.running {
        info.subagent_status = info.subagent_status.clone();
    }
}

#[derive(Debug, Deserialize, Default)]
pub struct ListQuery {
    details: Option<String>,
    summary: Option<String>,
}

async fn list_sessions(
    State(state): State<ChatApiState>,
    headers: HeaderMap,
    Query(query): Query<ListQuery>,
) -> Response {
    let summary = query.details.as_deref() != Some("1") && query.summary.as_deref() != Some("0");
    let projects = project_refs(&state).await;
    let config = state.session_config.clone();
    let index = state.index.clone();
    let mut sessions = match tokio::task::spawn_blocking(move || {
        index.scan_with_projects(&config, summary, &projects)
    })
    .await
    {
        Ok(sessions) => sessions,
        Err(error) => return error_response(StatusCode::INTERNAL_SERVER_ERROR, "internal_error", error.to_string()),
    };
    let work_visibility = match crate::channels::work::records::work_execution_session_visibility(
        &state.db_pool,
        &headers,
    )
    .await
    {
        Ok(visibility) => visibility,
        Err(error) => {
            return error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal_error",
                error.to_string(),
            )
        }
    };
    sessions.retain(|info| {
        match info.autonomy_role.as_deref() {
            // Interaction/thinking sessions are controller internals and never
            // belong in the ordinary conversation list.
            Some(role) if role != "execution" => return false,
            // An execution session only belongs to its work-channel record; an
            // unmapped one is a leaked internal session.
            Some(_) if !work_visibility.contains_key(&info.id) => return false,
            _ => {}
        }
        work_visibility.get(&info.id).copied().unwrap_or(true)
    });
    for info in &mut sessions {
        attach_running(info, &state);
    }
    let mut payload = state.sessions_status_payload();
    if let Some(object) = payload.as_object_mut() {
        object.insert("sessions".into(), json!(sessions));
    }
    no_store_json(payload)
}

fn ui_state_json(view: crate::session_ui_state::SessionUiStateView) -> Value {
    let revision = view.revision;
    json!({
        "revision": revision,
        "sessionUiStateRevision": revision,
        "pinnedSessionIds": view.pinned_session_ids,
        "archivedSessionIds": view.archived_session_ids,
        "unreadSessionIds": view.unread_session_ids,
    })
}

async fn get_ui_state(State(state): State<ChatApiState>) -> Response {
    no_store_json(ui_state_json(state.ui_state.view()))
}

async fn update_ui_state(
    State(state): State<ChatApiState>,
    Json(body): Json<Value>,
) -> Response {
    let store = state.ui_state.clone();
    let result = tokio::task::spawn_blocking(move || store.apply_update(&body)).await;
    match result {
        Ok(Ok(view)) => no_store_json(ui_state_json(view)),
        Ok(Err(error)) => error_response(StatusCode::BAD_REQUEST, "invalid_argument", error),
        Err(error) => error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            error.to_string(),
        ),
    }
}

#[derive(Debug, Deserialize, Default)]
pub struct SearchQuery {
    q: Option<String>,
}

async fn search_sessions(
    State(state): State<ChatApiState>,
    headers: HeaderMap,
    Query(query): Query<SearchQuery>,
) -> Response {
    let query = query.q.unwrap_or_default().trim().to_string();
    if query.is_empty() {
        return error_response(
            StatusCode::BAD_REQUEST,
            "invalid_argument",
            "q is required",
        );
    }
    if query.chars().count() > 200 {
        return error_response(
            StatusCode::BAD_REQUEST,
            "invalid_argument",
            "Search query exceeds 200 characters",
        );
    }
    let projects = project_refs(&state).await;
    let config = state.session_config.clone();
    let index = state.index.clone();
    let query_for_search = query.clone();
    let work_visibility = match crate::channels::work::records::work_execution_session_visibility(
        &state.db_pool,
        &headers,
    )
    .await
    {
        Ok(visibility) => visibility,
        Err(error) => {
            return error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal_error",
                error.to_string(),
            )
        }
    };
    let mapped_execution: std::collections::HashSet<String> =
        work_visibility.keys().cloned().collect();
    let denied_execution: std::collections::HashSet<String> = work_visibility
        .iter()
        .filter(|(_, allowed)| !**allowed)
        .map(|(id, _)| id.clone())
        .collect();
    let result = tokio::task::spawn_blocking(move || {
        let mut sessions = index.scan_with_projects(&config, false, &projects);
        sessions.retain(|info| match info.autonomy_role.as_deref() {
            Some(role) if role != "execution" => false,
            Some(_) => mapped_execution.contains(&info.id),
            None => true,
        });
        session_search::search_sessions(sessions, &query_for_search)
    })
    .await;
    match result {
        Ok(Ok(mut response)) => {
            response.results.retain(|hit| !denied_execution.contains(&hit.session_id));
            no_store_json(serde_json::to_value(response).unwrap_or(Value::Null))
        }
        Ok(Err(error)) => error_response(StatusCode::BAD_REQUEST, "invalid_argument", error),
        Err(error) => error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            error.to_string(),
        ),
    }
}

#[derive(Debug, Deserialize, Default)]
pub struct SessionQuery {
    tail: Option<usize>,
    before: Option<String>,
    tree: Option<String>,
    #[serde(rename = "deferThinking")]
    defer_thinking: Option<String>,
    #[serde(rename = "deferMedia")]
    defer_media: Option<String>,
}

async fn get_session(
    State(state): State<ChatApiState>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    Query(query): Query<SessionQuery>,
) -> Response {
    if let Err(response) = authorize_session(&state, &headers, &id).await {
        return response;
    }
    let Some(path) = resolve_path(&state, &id) else {
        return runtime_not_found("Session not found");
    };
    let running = state.registry.get(&id).map(|r| r.is_running()).unwrap_or(false);
    let read_path = path.clone();
    let id_for_prepare = id.clone();
    let defer_thinking = query.defer_thinking.as_deref().is_some_and(|v| v != "0");
    let defer_media = query.defer_media.as_deref().is_some_and(|v| v != "0");
    let tail = query.tail.unwrap_or(crate::sessions::DEFAULT_TAIL);
    let before = query.before.clone();
    let projects = project_refs(&state).await;
    let path_for_model = path.clone();
    let requested_model = tokio::task::spawn_blocking(move || {
        crate::sessions::read_session(&path_for_model)
            .ok()
            .and_then(|session| {
                let leaf = session.leaf_id();
                resolve_session_settings(&session.entries, leaf.as_deref()).model
            })
    })
    .await
    .ok()
    .flatten();
    let selection = match requested_model.as_ref() {
        Some(model) => {
            crate::llm::resolve_session_model(
                &state.db_pool,
                Some(model.provider.as_str()),
                Some(model.model_id.as_str()),
            )
            .await
            .ok()
        }
        None => crate::llm::resolve_session_model(&state.db_pool, None, None)
            .await
            .ok(),
    };
    let model_fallback = selection.as_ref().map(|value| value.fallback).unwrap_or(false);
    let context_window = selection
        .as_ref()
        .map(|value| value.model.context_window)
        .unwrap_or(DEFAULT_CONTEXT_WINDOW);
    let resolved_model_json = selection
        .as_ref()
        .map(|value| {
            json!({
                "provider": value.model.provider_id,
                "providerId": value.model.provider_id,
                "modelId": value.model.model_id,
                "id": value.model.model_id,
                "name": value.model.name,
                "fallback": value.fallback,
                "contextWindow": value.model.context_window,
            })
        });
    let prepared = tokio::task::spawn_blocking(move || -> Result<Value, String> {
        let session = if running {
            crate::sessions::read_session(&read_path).map_err(|e| e.to_string())?
        } else {
            read_session_repairing_interruptions(&read_path).map_err(|e| e.to_string())?
        };
        let entries = &session.entries;
        let leaf_id = session.leaf_id();
        let context = build_context(
            &id_for_prepare,
            entries,
            leaf_id.as_deref(),
            tail,
            before.as_deref(),
            defer_thinking,
            defer_media,
        );
        let tree = build_tree(entries);
        let stats = compute_stats(entries);
        let context_usage = compute_context_usage(entries, leaf_id.as_deref(), Some(context_window));
        let mut info = session.info();
        info.attach_project(&projects);
        info.running = running;
        let settings = resolve_session_settings(entries, leaf_id.as_deref());
        let metadata = std::fs::metadata(&read_path).ok();
        let mtime = metadata
            .as_ref()
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        let last_id = entries.last().and_then(entry_id).unwrap_or_default();
        let revision = format!("{}:{}:{}", mtime, entries.len(), last_id);
        let turn_checkpoints: Vec<Value> = turn_checkpoints_from_entries(entries)
            .into_iter()
            .filter(|record| record.kind == CheckpointKind::Turn)
            .map(|record| {
                json!({
                    "afterEntryId": record.after_entry_id,
                    "oid": record.oid,
                    "parent": record.parent,
                    "turn": record.turn,
                    "message": record.message,
                    "createdAt": record.created_at,
                    "files": record.files,
                })
            })
            .collect();
        let info_value = serde_json::to_value(&info).unwrap_or(Value::Null);
        let info_with_model = {
            let mut value = info_value;
            if let Some(object) = value.as_object_mut() {
                let model_json = resolved_model_json.unwrap_or_else(|| {
                    settings
                        .model
                        .as_ref()
                        .map(|model| {
                            json!({
                                "provider": model.provider,
                                "providerId": model.provider,
                                "modelId": model.model_id,
                                "id": model.model_id,
                                "fallback": false,
                            })
                        })
                        .unwrap_or(Value::Null)
                });
                object.insert("model".into(), model_json);
                object.insert("modelFallback".into(), json!(model_fallback));
                object.insert("thinkingLevel".into(), json!(settings.thinking_level));
                object.insert("toolSelection".into(), json!(settings.tool_selection));
            }
            value
        };
        Ok(json!({
            "sessionId": id_for_prepare,
            "filePath": read_path.to_string_lossy(),
            "info": info_with_model,
            "leafId": leaf_id,
            "tree": tree,
            "snapshotRevision": revision,
            "context": context,
            "stats": stats,
            "contextUsage": context_usage,
            "turnCheckpoints": turn_checkpoints,
        }))
    })
    .await;
    match prepared {
        Ok(Ok(value)) => {
            if query.tree.as_deref() == Some("summary") {
                // Compatible superset: keep the tree; clients may compress it.
            }
            no_store_json(value)
        }
        Ok(Err(error)) => error_response(StatusCode::INTERNAL_SERVER_ERROR, "internal_error", error),
        Err(error) => error_response(StatusCode::INTERNAL_SERVER_ERROR, "internal_error", error.to_string()),
    }
}

#[derive(Debug, Deserialize, Default)]
struct ForkBody {
    mode: Option<String>,
    #[serde(rename = "entryId", alias = "entry_id")]
    entry_id: Option<String>,
    title: Option<String>,
    cwd: Option<String>,
}

async fn fork_session(
    State(state): State<ChatApiState>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    Json(body): Json<ForkBody>,
) -> Response {
    if let Err(response) = authorize_session(&state, &headers, &id).await {
        return response;
    }
    if !valid_lookup_id(&id) {
        return runtime_not_found("Session not found");
    }
    let Some(path) = resolve_path(&state, &id) else {
        return runtime_not_found("Session not found");
    };
    if state
        .registry
        .get(&id)
        .map(|runtime| runtime.is_running())
        .unwrap_or(false)
    {
        return runtime_error_response(RuntimeError::busy("Cannot fork a running session"));
    }
    let mode = match crate::sessions::ForkMode::parse(body.mode.as_deref().unwrap_or("branch")) {
        Some(mode) => mode,
        None => {
            return error_response(
                StatusCode::BAD_REQUEST,
                "invalid_argument",
                "mode must be tree or branch",
            )
        }
    };
    if body
        .entry_id
        .as_deref()
        .is_some_and(|entry_id| entry_id.trim().is_empty())
    {
        return error_response(
            StatusCode::BAD_REQUEST,
            "invalid_argument",
            "entryId must not be empty",
        );
    }
    let mut cwd = body.cwd.clone();
    if let Some(requested) = cwd
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        match crate::projects::resolve_or_create_project_for_cwd(&state.db_pool, Some(requested)).await {
            Ok(project) => cwd = Some(project.root_dir),
            Err(error) => {
                return error_response(
                    StatusCode::BAD_REQUEST,
                    "invalid_cwd",
                    error.to_string(),
                )
            }
        }
    }
    let info_path = path.clone();
    let is_subagent = tokio::task::spawn_blocking(move || {
        crate::sessions::read_session_info(&info_path)
            .and_then(|info| info.relation)
            .map(|relation| {
                matches!(relation, crate::sessions::SessionRelation::Subagent { .. })
            })
            .unwrap_or(false)
    })
    .await
    .unwrap_or(false);
    if is_subagent {
        return error_response(
            StatusCode::BAD_REQUEST,
            "invalid_argument",
            "subagent sessions cannot be forked",
        );
    }
    let params = crate::sessions::ForkParams {
        mode,
        entry_id: body.entry_id,
        title: body.title,
        cwd,
    };
    let config = state.session_config.clone();
    let result = tokio::task::spawn_blocking(move || {
        crate::sessions::fork_session_file(&config, &path, &params)
    })
    .await;
    match result {
        Ok(Ok(outcome)) => {
            state.index.clear();
            let title = outcome.title.clone();
            no_store_json(json!({
                "sessionId": outcome.session_id,
                "filePath": outcome.file_path.to_string_lossy(),
                "cwd": outcome.cwd,
                "title": title,
                "name": title,
                "parentSessionId": outcome.parent_session_id,
            }))
        }
        Ok(Err(error)) => error_response(
            StatusCode::from_u16(error.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
            error.code,
            error.message,
        ),
        Err(error) => error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            error.to_string(),
        ),
    }
}

#[derive(Debug, Deserialize, Default)]
struct LeafBody {
    #[serde(rename = "leafId", alias = "leaf_id", alias = "leaf")]
    leaf_id: Option<String>,
}

async fn set_leaf(
    State(state): State<ChatApiState>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    Json(body): Json<LeafBody>,
) -> Response {
    if let Err(response) = authorize_session(&state, &headers, &id).await {
        return response;
    }
    if !valid_lookup_id(&id) {
        return runtime_not_found("Session not found");
    }
    if resolve_path(&state, &id).is_none() {
        return runtime_not_found("Session not found");
    }
    let leaf_id = match body.leaf_id.as_deref().map(str::trim) {
        Some(leaf_id) if !leaf_id.is_empty() => leaf_id.to_string(),
        _ => {
            return error_response(
                StatusCode::BAD_REQUEST,
                "invalid_argument",
                "leafId is required",
            )
        }
    };
    if !valid_lookup_id(&leaf_id) {
        return error_response(
            StatusCode::BAD_REQUEST,
            "invalid_argument",
            "invalid leafId",
        );
    }
    let runtime = match state.registry.open_by_id(&id) {
        Ok(runtime) => runtime,
        Err(error) => return runtime_error_response(error),
    };
    match runtime.switch_leaf(&leaf_id).await {
        Ok(mut value) => {
            if let Some(object) = value.as_object_mut() {
                object.insert("sessionId".into(), Value::String(id));
            }
            state.index.clear();
            no_store_json(value)
        }
        Err(error) => runtime_error_response(error),
    }
}

#[derive(Debug, Deserialize, Default)]
struct ReferenceQuery {
    #[serde(rename = "maxMessages", alias = "max_messages")]
    max_messages: Option<usize>,
    #[serde(rename = "maxChars", alias = "max_chars")]
    max_chars: Option<usize>,
    #[serde(rename = "leafId", alias = "leaf_id")]
    leaf_id: Option<String>,
}

/// `GET /api/sessions/{id}/reference?maxMessages=&maxChars=&leafId=` — one
/// session's active/requested branch as the bounded transcript a `#` session
/// reference quotes. Tool calls, thinking, system/custom entries and
/// compaction summaries stay out.
async fn reference(
    State(state): State<ChatApiState>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    Query(query): Query<ReferenceQuery>,
) -> Response {
    if let Err(response) = authorize_session(&state, &headers, &id).await {
        return response;
    }
    if !valid_lookup_id(&id) {
        return runtime_not_found("Session not found");
    }
    let Some(path) = resolve_path(&state, &id) else {
        return runtime_not_found("Session not found");
    };
    let max_messages = query
        .max_messages
        .unwrap_or(crate::session_reference::TRANSCRIPT_MAX_MESSAGES)
        .min(2000);
    let max_chars = query
        .max_chars
        .unwrap_or(crate::session_reference::TRANSCRIPT_MAX_CHARS)
        .min(200_000);
    let requested_leaf = query
        .leaf_id
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned);
    let result = tokio::task::spawn_blocking(move || -> Result<Value, String> {
        let session = crate::sessions::read_session(&path).map_err(|error| error.to_string())?;
        let leaf = requested_leaf.or_else(|| session.leaf_id());
        let transcript = crate::session_reference::session_to_markdown_bounded(
            &session.entries,
            leaf.as_deref(),
            max_messages,
            max_chars,
        );
        let info = session.info();
        Ok(json!({
            "sessionId": id,
            "title": info.name.unwrap_or_default(),
            "markdown": transcript.markdown,
            "truncated": transcript.truncated,
        }))
    })
    .await;
    match result {
        Ok(Ok(value)) => no_store_json(value),
        Ok(Err(error)) => error_response(StatusCode::INTERNAL_SERVER_ERROR, "internal_error", error),
        Err(error) => error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            error.to_string(),
        ),
    }
}

#[derive(Debug, Deserialize)]
struct RenameBody {
    name: String,
}

async fn rename_session(
    State(state): State<ChatApiState>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    Json(body): Json<RenameBody>,
) -> Response {
    if let Err(response) = authorize_session(&state, &headers, &id).await {
        return response;
    }
    let Some(path) = resolve_path(&state, &id) else {
        return runtime_not_found("Session not found");
    };
    let name = body.name.trim().to_string();
    let name_for_result = name.clone();
    if name.is_empty() {
        return error_response(StatusCode::BAD_REQUEST, "invalid_argument", "name is required");
    }
    let result = tokio::task::spawn_blocking(move || -> anyhow::Result<()> {
        append_session_info(&path, &name_for_result)?;
        Ok(())
    })
    .await;
    match result {
        Ok(Ok(())) => {
            state.index.clear();
            no_store_json(json!({"ok": true, "sessionId": id, "name": name.clone()}))
        }
        Ok(Err(error)) => error_response(StatusCode::INTERNAL_SERVER_ERROR, "internal_error", error.to_string()),
        Err(error) => error_response(StatusCode::INTERNAL_SERVER_ERROR, "internal_error", error.to_string()),
    }
}

#[derive(Debug, Deserialize, Default)]
pub struct AutoNameQuery {
    dry: Option<String>,
}

impl AutoNameQuery {
    fn dry(&self) -> bool {
        matches!(self.dry.as_deref(), Some("1") | Some("true"))
    }
}

#[derive(Debug, Deserialize, Default)]
struct AutoNameBody {
    dry: Option<bool>,
    title: Option<String>,
}

async fn auto_name(
    State(state): State<ChatApiState>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    Query(query): Query<AutoNameQuery>,
    body: axum::body::Bytes,
) -> Response {
    if let Err(response) = authorize_session(&state, &headers, &id).await {
        return response;
    }
    let body: AutoNameBody = if body.is_empty() {
        AutoNameBody::default()
    } else {
        match serde_json::from_slice(&body) {
            Ok(body) => body,
            Err(_) => {
                return error_response(
                    StatusCode::BAD_REQUEST,
                    "invalid_argument",
                    "invalid JSON body",
                )
            }
        }
    };
    let dry = body.dry.unwrap_or(false) || query.dry();
    let Some(path) = resolve_path(&state, &id) else {
        return runtime_not_found("Session not found");
    };

    // A caller-supplied title (accepted suggestion / undo) is saved directly
    // without asking the model again.
    if let Some(raw_title) = body.title.as_deref() {
        let Some(title) = crate::session_title::sanitize_explicit_title(raw_title) else {
            return error_response(
                StatusCode::BAD_REQUEST,
                "invalid_argument",
                "title is required",
            );
        };
        if dry {
            let read_path = path.clone();
            let existing = tokio::task::spawn_blocking(move || -> anyhow::Result<Option<String>> {
                let session = crate::sessions::read_session(&read_path)?;
                Ok(crate::sessions::session_title(&session.entries))
            })
            .await;
            return match existing {
                Ok(Ok(existing_name)) => no_store_json(json!({
                    "suggestion": title,
                    "existingName": existing_name,
                    "source": "manual",
                })),
                Ok(Err(error)) => error_response(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "internal_error",
                    error.to_string(),
                ),
                Err(error) => error_response(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "internal_error",
                    error.to_string(),
                ),
            };
        }
        let write_path = path.clone();
        let title_for_write = title.clone();
        let result = tokio::task::spawn_blocking(move || -> anyhow::Result<()> {
            append_session_info(&write_path, &title_for_write)?;
            Ok(())
        })
        .await;
        return match result {
            Ok(Ok(())) => {
                state.index.clear();
                no_store_json(json!({
                    "ok": true,
                    "sessionId": id,
                    "name": title,
                    "suggested": false,
                    "source": "manual",
                }))
            }
            Ok(Err(error)) => error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal_error",
                error.to_string(),
            ),
            Err(error) => error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal_error",
                error.to_string(),
            ),
        };
    }

    let read_path = path.clone();
    let loaded = tokio::task::spawn_blocking(
        move || -> anyhow::Result<(Vec<Value>, Option<String>, Option<String>)> {
            let session = crate::sessions::read_session(&read_path)?;
            let existing = crate::sessions::session_title(&session.entries);
            let leaf = session.leaf_id();
            Ok((session.entries, existing, leaf))
        },
    )
    .await;
    let (entries, existing_name, leaf_id) = match loaded {
        Ok(Ok(loaded)) => loaded,
        Ok(Err(error)) => {
            return error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal_error",
                error.to_string(),
            )
        }
        Err(error) => {
            return error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal_error",
                error.to_string(),
            )
        }
    };
    if crate::session_title::build_transcript(&entries).trim().is_empty() {
        return error_response(
            StatusCode::BAD_REQUEST,
            "invalid_argument",
            "The session has no usable text to name",
        );
    }
    let suggestion = match crate::session_title::suggest_title(
        &state.db_pool,
        &entries,
        leaf_id.as_deref(),
    )
    .await
    {
        Ok(suggestion) => suggestion,
        Err(error) => {
            return error_response(
                StatusCode::BAD_REQUEST,
                "invalid_argument",
                error.to_string(),
            )
        }
    };
    if dry {
        return no_store_json(json!({
            "suggestion": suggestion.title,
            "existingName": existing_name,
            "source": suggestion.source,
        }));
    }
    let title = suggestion.title.clone();
    let write_path = path.clone();
    let title_for_write = title.clone();
    let result = tokio::task::spawn_blocking(move || -> anyhow::Result<()> {
        append_session_info(&write_path, &title_for_write)?;
        Ok(())
    })
    .await;
    match result {
        Ok(Ok(())) => {
            state.index.clear();
            no_store_json(json!({
                "ok": true,
                "sessionId": id,
                "name": title,
                "suggested": true,
                "source": suggestion.source,
            }))
        }
        Ok(Err(error)) => error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            error.to_string(),
        ),
        Err(error) => error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            error.to_string(),
        ),
    }
}

fn delete_session_files(
    config: &SessionConfig,
    state: &ChatApiState,
    roots: &[PathBuf],
) -> anyhow::Result<Vec<String>> {
    let mut files: Vec<PathBuf> = Vec::new();
    for root in roots {
        if root.exists() && !files.contains(root) {
            files.push(root.clone());
        }
    }
    if files.is_empty() {
        return Ok(Vec::new());
    }
    // Find direct/indirect child sessions by header.parentSession.
    let mut changed = true;
    let all_known: Vec<PathBuf> = crate::sessions::index::session_files(&config.sessions_dir);
    while changed {
        changed = false;
        let targets: Vec<String> = files
            .iter()
            .filter_map(|path| {
                crate::sessions::read_header(path)
                    .ok()
                    .map(|header| (path.clone(), header))
            })
            .flat_map(|(path, header)| {
                let mut ids = vec![header.id.clone()];
                ids.push(path.to_string_lossy().into_owned());
                ids
            })
            .collect();
        for candidate in &all_known {
            if files.contains(candidate) {
                continue;
            }
            if let Ok(header) = crate::sessions::read_header(candidate) {
                if let Some(parent) = header.parent_session.as_deref() {
                    let parent = parent.trim();
                    if targets.iter().any(|target| target == parent) {
                        files.push(candidate.clone());
                        changed = true;
                    }
                }
            }
        }
    }
    let mut deleted_ids: Vec<String> = Vec::new();
    for file in &files {
        if let Ok(header) = crate::sessions::read_header(file) {
            if !deleted_ids.contains(&header.id) {
                deleted_ids.push(header.id.clone());
            }
            state.registry.remove(&header.id);
            let attachment_dir = crate::config::CONFIG
                .chat_attachments_dir
                .join(&header.id);
            if attachment_dir.exists() {
                let _ = std::fs::remove_dir_all(&attachment_dir);
            }
            let safe_session_id = !header.id.is_empty()
                && header.id != "."
                && header.id != ".."
                && !header.id.chars().any(|ch| ch == '/' || ch == '\\');
            if safe_session_id && !header.cwd.trim().is_empty() {
                let upload_dir = Path::new(&header.cwd)
                    .join(".actforce")
                    .join("uploads")
                    .join(&header.id);
                if upload_dir.exists() {
                    let _ = std::fs::remove_dir_all(&upload_dir);
                }
            }
        }
        let _ = std::fs::remove_file(file);
    }
    Ok(deleted_ids)
}

fn parse_batch_delete_ids(body: &Value) -> Result<Vec<String>, String> {
    let object = body
        .as_object()
        .ok_or_else(|| "body must be a JSON object".to_string())?;
    let raw_ids = object
        .get("ids")
        .ok_or_else(|| "ids is required".to_string())?;
    let array = raw_ids
        .as_array()
        .ok_or_else(|| "ids must be an array".to_string())?;
    let mut ids = Vec::new();
    for value in array {
        let Some(raw) = value.as_str() else {
            continue;
        };
        let id = raw.trim();
        if !valid_lookup_id(id) || ids.iter().any(|existing| existing == id) {
            continue;
        }
        ids.push(id.to_string());
    }
    Ok(ids)
}

async fn delete_sessions(
    State(state): State<ChatApiState>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    let ids = match parse_batch_delete_ids(&body) {
        Ok(ids) => ids,
        Err(error) => return error_response(StatusCode::BAD_REQUEST, "invalid_argument", error),
    };
    for id in &ids {
        if let Err(response) = authorize_session(&state, &headers, id).await {
            return response;
        }
    }
    let mut roots: Vec<PathBuf> = Vec::new();
    for id in &ids {
        if let Some(path) = resolve_path(&state, id) {
            if !roots.contains(&path) {
                roots.push(path);
            }
        }
    }
    if roots.is_empty() {
        return no_store_json(json!({
            "ok": true,
            "deleted": false,
            "deletedSessionIds": [],
            "sessionUiStateRevision": state.ui_state.revision(),
        }));
    }
    let config = state.session_config.clone();
    let state_clone = state.clone();
    let result = tokio::task::spawn_blocking(move || {
        delete_session_files(&config, &state_clone, &roots)
    })
    .await;
    match result {
        Ok(Ok(deleted_ids)) => {
            state.index.clear();
            if let Err(error) = state.ui_state.remove_ids(&deleted_ids) {
                tracing::warn!(%error, "failed to prune deleted sessions from ui state");
            }
            no_store_json(json!({
                "ok": true,
                "deleted": !deleted_ids.is_empty(),
                "deletedSessionIds": deleted_ids,
                "sessionUiStateRevision": state.ui_state.revision(),
            }))
        }
        Ok(Err(error)) => error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            error.to_string(),
        ),
        Err(error) => error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            error.to_string(),
        ),
    }
}

async fn delete_session(
    State(state): State<ChatApiState>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Response {
    if let Err(response) = authorize_session(&state, &headers, &id).await {
        return response;
    }
    let Some(path) = resolve_path(&state, &id) else {
        return runtime_not_found("Session not found");
    };
    state.registry.remove(&id);
    let config = state.session_config.clone();
    let state_clone = state.clone();
    let result = tokio::task::spawn_blocking(move || -> anyhow::Result<Vec<String>> {
        delete_session_files(&config, &state_clone, &[path])
    })
    .await;
    match result {
        Ok(Ok(deleted_ids)) => {
            state.index.clear();
            if let Err(error) = state.ui_state.remove_ids(&deleted_ids) {
                tracing::warn!(%error, "failed to prune deleted session from ui state");
            }
            no_store_json(json!({
                "ok": true,
                "deleted": !deleted_ids.is_empty(),
                "deletedSessionIds": deleted_ids,
                "sessionUiStateRevision": state.ui_state.revision(),
            }))
        }
        Ok(Err(error)) => error_response(StatusCode::INTERNAL_SERVER_ERROR, "internal_error", error.to_string()),
        Err(error) => error_response(StatusCode::INTERNAL_SERVER_ERROR, "internal_error", error.to_string()),
    }
}

#[derive(Debug, Deserialize, Default)]
struct EntriesQuery {
    after: Option<String>,
    limit: Option<usize>,
    #[serde(rename = "previewChars")]
    preview_chars: Option<usize>,
}

async fn entries(
    State(state): State<ChatApiState>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    Query(query): Query<EntriesQuery>,
) -> Response {
    if let Err(response) = authorize_session(&state, &headers, &id).await {
        return response;
    }
    let Some(path) = resolve_path(&state, &id) else {
        return runtime_not_found("Session not found");
    };
    let result = tokio::task::spawn_blocking(move || -> Result<Value, String> {
        let session = crate::sessions::read_session(&path).map_err(|e| e.to_string())?;
        let total = session.entries.len();
        let start = match query.after.as_deref() {
            Some(after) => session
                .entries
                .iter()
                .position(|entry| entry_id(entry).as_deref() == Some(after))
                .map(|index| index + 1)
                .ok_or_else(|| "unknown_entry_cursor".to_string())?,
            None => 0,
        };
        let limit = query.limit.unwrap_or(400).clamp(1, 2000);
        let page: Vec<Value> = session
            .entries
            .iter()
            .skip(start)
            .take(limit)
            .cloned()
            .collect();
        let next_after = page.last().and_then(entry_id);
        let has_more = start + page.len() < total;
        Ok(json!({
            "sessionId": id,
            "leafId": session.leaf_id(),
            "entries": page,
            "total": total,
            "hasMore": has_more,
            "nextAfter": if has_more { next_after } else { None },
        }))
    })
    .await;
    match result {
        Ok(Ok(value)) => no_store_json(value),
        Ok(Err(code)) if code == "unknown_entry_cursor" => {
            error_response(StatusCode::BAD_REQUEST, "unknown_entry_cursor", "Unknown entry cursor")
        }
        Ok(Err(error)) => error_response(StatusCode::INTERNAL_SERVER_ERROR, "internal_error", error),
        Err(error) => error_response(StatusCode::INTERNAL_SERVER_ERROR, "internal_error", error.to_string()),
    }
}

#[derive(Debug, Deserialize, Default)]
struct ContextQuery {
    #[serde(rename = "leafId")]
    leaf_id: Option<String>,
    tail: Option<usize>,
    before: Option<String>,
    #[serde(rename = "deferThinking")]
    defer_thinking: Option<String>,
    #[serde(rename = "deferMedia")]
    defer_media: Option<String>,
}

async fn context(
    State(state): State<ChatApiState>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    Query(query): Query<ContextQuery>,
) -> Response {
    if let Err(response) = authorize_session(&state, &headers, &id).await {
        return response;
    }
    let Some(path) = resolve_path(&state, &id) else {
        return runtime_not_found("Session not found");
    };
    let running = state
        .registry
        .get(&id)
        .map(|runtime| runtime.is_running())
        .unwrap_or(false);
    let result = tokio::task::spawn_blocking(move || -> Result<Value, String> {
        let session = crate::sessions::read_session(&path).map_err(|e| e.to_string())?;
        let leaf = query.leaf_id.or_else(|| session.leaf_id());
        let tail = query.tail.unwrap_or(crate::sessions::DEFAULT_TAIL);
        let context = build_context(
            &id,
            &session.entries,
            leaf.as_deref(),
            tail,
            query.before.as_deref(),
            query.defer_thinking.as_deref().is_some_and(|v| v != "0"),
            query.defer_media.as_deref().is_some_and(|v| v != "0"),
        );
        let mut info = session.info();
        info.running = running;
        Ok(json!({
            "context": context,
            "info": info,
            "running": running,
            "leafId": leaf,
            "tail": tail,
            "before": query.before,
        }))
    })
    .await;
    match result {
        Ok(Ok(value)) => no_store_json(value),
        Ok(Err(error)) => error_response(StatusCode::INTERNAL_SERVER_ERROR, "internal_error", error),
        Err(error) => error_response(StatusCode::INTERNAL_SERVER_ERROR, "internal_error", error.to_string()),
    }
}

#[derive(Debug, Deserialize, Default)]
struct ArtifactsQuery {
    #[serde(rename = "leafId")]
    leaf_id: Option<String>,
}

async fn artifacts(
    State(state): State<ChatApiState>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    Query(query): Query<ArtifactsQuery>,
) -> Response {
    if let Err(response) = authorize_session(&state, &headers, &id).await {
        return response;
    }
    let Some(path) = resolve_path(&state, &id) else {
        return runtime_not_found("Session not found");
    };
    let leaf = query.leaf_id.filter(|value| !value.is_empty());
    let cache_key = format!("{}:{}", id, leaf.as_deref().unwrap_or(""));
    let cache = state.artifacts_cache.clone();
    let result = tokio::task::spawn_blocking(move || -> Result<Value, String> {
        let metadata = std::fs::metadata(&path).ok();
        let modified = metadata
            .as_ref()
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        let len = metadata.as_ref().map(|m| m.len()).unwrap_or(0);
        let quick_revision = format!("{}:{}:{}", modified, len, leaf.as_deref().unwrap_or(""));
        if let Some((revision, cached)) = cache.lock().get(&cache_key).cloned() {
            if revision == quick_revision {
                let mut value = cached;
                if let Some(artifacts) = value.get_mut("artifacts").and_then(Value::as_array_mut) {
                    for artifact in artifacts {
                        let path = artifact
                            .get("filePath")
                            .and_then(Value::as_str)
                            .map(str::to_owned);
                        if let (Some(path), Some(object)) = (path, artifact.as_object_mut()) {
                            object.insert("missing".into(), json!(!Path::new(&path).exists()));
                        }
                    }
                }
                return Ok(value);
            }
        }
        let session = crate::sessions::read_session(&path).map_err(|e| e.to_string())?;
        let cwd = PathBuf::from(&session.header.cwd);
        let active_leaf = leaf.or_else(|| session.leaf_id());
        let computed = crate::artifacts::collect_session_artifacts(
            &id,
            &session.entries,
            &cwd,
            active_leaf.as_deref(),
        );
        let revision = format!(
            "{}:{}:{}",
            modified,
            session.entries.len(),
            active_leaf.clone().unwrap_or_default()
        );
        let value = json!({
            "artifacts": computed.artifacts,
            "leafId": active_leaf,
            "checkpointAvailable": computed.checkpoint_available,
            "incomplete": computed.incomplete,
            "revision": revision,
        });
        let mut guard = cache.lock();
        if guard.len() >= 128 {
            guard.clear();
        }
        guard.insert(cache_key, (quick_revision, value.clone()));
        Ok(value)
    })
    .await;
    match result {
        Ok(Ok(value)) => no_store_json(value),
        Ok(Err(error)) => error_response(StatusCode::INTERNAL_SERVER_ERROR, "internal_error", error),
        Err(error) => error_response(StatusCode::INTERNAL_SERVER_ERROR, "internal_error", error.to_string()),
    }
}

async fn checkpoints(
    State(state): State<ChatApiState>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Response {
    if let Err(response) = authorize_session(&state, &headers, &id).await {
        return response;
    }
    let Some(path) = resolve_path(&state, &id) else {
        return runtime_not_found("Session not found");
    };
    let state_clone = state.clone();
    let result = tokio::task::spawn_blocking(move || -> Result<Value, String> {
        let session = crate::sessions::read_session(&path).map_err(|e| e.to_string())?;
        let cwd = PathBuf::from(&session.header.cwd);
        let manager = &state_clone.checkpoints;
        let availability = manager
            .inspect(&cwd)
            .map(|a| a.as_str().to_string())
            .unwrap_or_else(|e| format!("unsupported: {e}"));
        let _ = manager.reconcile(&path, &cwd);
        let records = manager.records(&path).unwrap_or_default();
        let baseline = crate::sessions::custom::checkpoint_baseline(&records)
            .map(|record| record.oid.clone());
        let latest = records.last().map(|record| record.oid.clone());
        let turn = records
            .iter()
            .filter(|record| record.kind == CheckpointKind::Turn)
            .map(|record| record.turn)
            .max()
            .unwrap_or(0);
        let turns: Vec<Value> = records
            .iter()
            .filter(|record| record.kind == CheckpointKind::Turn)
            .map(|record| {
                json!({
                    "oid": record.oid,
                    "shortOid": record.oid.chars().take(10).collect::<String>(),
                    "parent": record.parent,
                    "turn": record.turn,
                    "afterEntryId": record.after_entry_id,
                    "kind": "turn",
                    "createdAt": record.created_at,
                    "message": record.message,
                    "files": record.files,
                })
            })
            .collect();
        let enabled = availability == "ready" || !records.is_empty();
        Ok(json!({
            "enabled": enabled,
            "state": if availability == "ready" { "ready".to_string() } else { availability },
            "cwd": cwd.to_string_lossy(),
            "baseline": baseline,
            "latest": latest,
            "turn": turn,
            "turns": turns,
            "truncated": false,
            "error": Value::Null,
        }))
    })
    .await;
    match result {
        Ok(Ok(value)) => no_store_json(value),
        Ok(Err(error)) => error_response(StatusCode::INTERNAL_SERVER_ERROR, "internal_error", error),
        Err(error) => error_response(StatusCode::INTERNAL_SERVER_ERROR, "internal_error", error.to_string()),
    }
}

#[derive(Debug, Deserialize, Default)]
struct CheckpointStatusQuery {
    rev: Option<String>,
}

#[derive(Debug, Deserialize, Default)]
struct CheckpointDiffQuery {
    #[serde(rename = "from")]
    from: Option<String>,
    to: Option<String>,
    rev: Option<String>,
    path: Option<String>,
    file: Option<String>,
    mode: Option<String>,
}

fn valid_checkpoint_rev(value: &str) -> bool {
    let trimmed = value.trim();
    !trimmed.is_empty()
        && trimmed.len() <= 128
        && !trimmed.starts_with('-')
        && trimmed
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '.')
}

fn relative_checkpoint_path(cwd: &Path, path: &str) -> String {
    let cwd_norm = crate::projects::lexical_normalize(cwd);
    let raw = Path::new(path);
    let normalized = if raw.is_absolute() {
        crate::projects::lexical_normalize(raw)
    } else {
        crate::projects::lexical_normalize(&cwd_norm.join(raw))
    };
    normalized
        .strip_prefix(&cwd_norm)
        .ok()
        .map(|relative| relative.to_string_lossy().replace('\\', "/"))
        .filter(|relative| !relative.is_empty())
        .unwrap_or_else(|| path.to_string())
}

fn checkpoint_file_json(cwd: &Path, change: &CheckpointFileChange) -> Value {
    let relative = relative_checkpoint_path(cwd, &change.file_path);
    let original_relative = change
        .original_path
        .as_deref()
        .map(|path| relative_checkpoint_path(cwd, path));
    json!({
        "filePath": change.file_path,
        "path": relative,
        "relativePath": relative,
        "status": change.status,
        "originalPath": change.original_path,
        "originalRelativePath": original_relative,
    })
}

fn checkpoint_base_for(records: &[CheckpointRecord], record: &CheckpointRecord) -> Option<String> {
    if let Some(parent) = record.parent.as_ref().filter(|parent| !parent.is_empty()) {
        return Some(parent.clone());
    }
    if let Some(index) = records.iter().position(|item| item.oid == record.oid) {
        if index > 0 {
            return Some(records[index - 1].oid.clone());
        }
    }
    records
        .iter()
        .rev()
        .find(|item| item.kind == CheckpointKind::Baseline)
        .map(|item| item.oid.clone())
}

fn resolve_diff_revs(
    records: &[CheckpointRecord],
    from: Option<&str>,
    to: Option<&str>,
) -> Result<(String, String), (StatusCode, &'static str, String)> {
    let lookout = |rev: &str| {
        records
            .iter()
            .find(|record| record.oid == rev)
            .ok_or_else(|| {
                (
                    StatusCode::NOT_FOUND,
                    "checkpoint_not_found",
                    format!("Checkpoint not found: {rev}"),
                )
            })
    };
    match (from, to) {
        (Some(from), Some(to)) => Ok((from.to_string(), to.to_string())),
        (Some(from), None) => {
            let record = lookout(from)?;
            let base = checkpoint_base_for(records, record).unwrap_or_else(|| from.to_string());
            Ok((base, from.to_string()))
        }
        (None, Some(to)) => {
            let record = lookout(to)?;
            let base = checkpoint_base_for(records, record).unwrap_or_else(|| to.to_string());
            Ok((base, to.to_string()))
        }
        (None, None) => {
            let record = records
                .iter()
                .rev()
                .find(|item| item.kind == CheckpointKind::Turn)
                .or_else(|| records.last())
                .ok_or_else(|| {
                    (
                        StatusCode::NOT_FOUND,
                        "checkpoint_not_found",
                        "No checkpoints available".to_string(),
                    )
                })?;
            let base = checkpoint_base_for(records, record)
                .unwrap_or_else(|| record.oid.clone());
            Ok((base, record.oid.clone()))
        }
    }
}

async fn checkpoint_status(
    State(state): State<ChatApiState>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    Query(query): Query<CheckpointStatusQuery>,
) -> Response {
    if let Err(response) = authorize_session(&state, &headers, &id).await {
        return response;
    }
    let Some(path) = resolve_path(&state, &id) else {
        return runtime_not_found("Session not found");
    };
    let state_clone = state.clone();
    let result = tokio::task::spawn_blocking(move || -> Result<Value, (StatusCode, &'static str, String)> {
        let session = crate::sessions::read_session(&path)
            .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, "internal_error", error.to_string()))?;
        let cwd = PathBuf::from(&session.header.cwd);
        let manager = &state_clone.checkpoints;
        let records = manager.records(&path).unwrap_or_default();
        let requested = query
            .rev
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty());
        if let Some(rev) = requested {
            if !valid_checkpoint_rev(rev) {
                return Err((
                    StatusCode::BAD_REQUEST,
                    "invalid_argument",
                    "Invalid checkpoint revision".to_string(),
                ));
            }
        }
        let target_record = match requested {
            Some(rev) => records
                .iter()
                .find(|record| record.oid == rev)
                .cloned()
                .ok_or_else(|| {
                    (
                        StatusCode::NOT_FOUND,
                        "checkpoint_not_found",
                        format!("Checkpoint not found: {rev}"),
                    )
                })?,
            None => records
                .iter()
                .rev()
                .find(|record| record.kind == CheckpointKind::Turn)
                .or_else(|| records.last())
                .cloned()
                .ok_or_else(|| {
                    (
                        StatusCode::NOT_FOUND,
                        "checkpoint_not_found",
                        "No checkpoints available".to_string(),
                    )
                })?,
        };
        let availability = manager
            .inspect(&cwd)
            .unwrap_or_else(|error| CheckpointAvailability::Unsupported(error.to_string()));
        let state_name = availability.as_str().to_string();
        let unsupported = match &availability {
            CheckpointAvailability::Unsupported(message) => Some(message.clone()),
            _ => None,
        };
        let base = checkpoint_base_for(&records, &target_record);
        let mut enabled = availability.is_ready();
        let mut error = unsupported;
        let mut files: Vec<CheckpointFileChange> = Vec::new();
        if target_record.kind != CheckpointKind::Baseline {
            if availability.is_ready() {
                if let Some(base) = base.as_deref() {
                    match CheckpointStore::open(&cwd) {
                        Ok(OpenStore::Ready(store)) => match store.changed_files(base, Some(&target_record.oid)) {
                            Ok(changes) => {
                                files = changes
                                    .into_iter()
                                    .map(|change| CheckpointFileChange {
                                        file_path: change.file_path,
                                        status: change.status,
                                        original_path: change.original_path,
                                    })
                                    .collect()
                            },
                            Err(diff_error) => {
                                error = Some(diff_error.to_string());
                                files = target_record.files.clone().unwrap_or_default();
                            }
                        },
                        Ok(other) => {
                            enabled = false;
                            error = Some(match other {
                                OpenStore::NotInitialized => "checkpoint repository is not initialized".to_string(),
                                OpenStore::ForeignRepository => "the .fodelta directory is not managed by actforce".to_string(),
                                OpenStore::AncestorRepository => "an ancestor directory owns a .fodelta repository".to_string(),
                                OpenStore::Unsupported(message) => message,
                                OpenStore::Ready(_) => String::new(),
                            });
                            files = target_record.files.clone().unwrap_or_default();
                        }
                        Err(open_error) => {
                            enabled = false;
                            error = Some(open_error.to_string());
                            files = target_record.files.clone().unwrap_or_default();
                        }
                    }
                } else {
                    files = target_record.files.clone().unwrap_or_default();
                }
            } else {
                files = target_record.files.clone().unwrap_or_default();
            }
        }
        let files_json: Vec<Value> = files
            .iter()
            .map(|change| checkpoint_file_json(&cwd, change))
            .collect();
        Ok(json!({
            "enabled": enabled,
            "state": state_name,
            "cwd": cwd.to_string_lossy(),
            "rev": target_record.oid,
            "base": base,
            "turn": target_record.turn,
            "kind": target_record.kind,
            "files": files_json,
            "truncated": false,
            "error": error,
        }))
    })
    .await;
    match result {
        Ok(Ok(value)) => no_store_json(value),
        Ok(Err((status, code, message))) => error_response(status, code, message),
        Err(error) => error_response(StatusCode::INTERNAL_SERVER_ERROR, "internal_error", error.to_string()),
    }
}

async fn checkpoint_diff(
    State(state): State<ChatApiState>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    Query(query): Query<CheckpointDiffQuery>,
) -> Response {
    if let Err(response) = authorize_session(&state, &headers, &id).await {
        return response;
    }
    let Some(path) = resolve_path(&state, &id) else {
        return runtime_not_found("Session not found");
    };
    let mode = query
        .mode
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or("unified")
        .to_string();
    if mode != "unified" && mode != "split" {
        return error_response(
            StatusCode::BAD_REQUEST,
            "invalid_argument",
            "mode must be 'unified' or 'split'",
        );
    }
    let state_clone = state.clone();
    let result = tokio::task::spawn_blocking(move || -> Result<Value, (StatusCode, &'static str, String)> {
        let session = crate::sessions::read_session(&path)
            .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, "internal_error", error.to_string()))?;
        let cwd = PathBuf::from(&session.header.cwd);
        let from_query = query
            .from
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty());
        let to_query = query
            .to
            .as_deref()
            .or(query.rev.as_deref())
            .map(str::trim)
            .filter(|value| !value.is_empty());
        for rev in [from_query, to_query].into_iter().flatten() {
            if !valid_checkpoint_rev(rev) {
                return Err((
                    StatusCode::BAD_REQUEST,
                    "invalid_argument",
                    "Invalid checkpoint revision".to_string(),
                ));
            }
        }
        let requested_path = query
            .path
            .as_deref()
            .or(query.file.as_deref())
            .map(str::trim)
            .filter(|value| !value.is_empty());
        let relative_path = match requested_path {
            Some(raw) => Some(
                validate_diff_path(&cwd, raw)
                    .map_err(|message| (StatusCode::BAD_REQUEST, "invalid_path", message))?,
            ),
            None => None,
        };
        let manager = &state_clone.checkpoints;
        let availability = manager
            .inspect(&cwd)
            .unwrap_or_else(|error| CheckpointAvailability::Unsupported(error.to_string()));
        let state_name = availability.as_str().to_string();
        if !availability.is_ready() {
            let detail = match &availability {
                CheckpointAvailability::Unsupported(message) => Some(message.clone()),
                _ => None,
            };
            return Ok(json!({
                "enabled": false,
                "state": state_name,
                "cwd": cwd.to_string_lossy(),
                "from": from_query,
                "to": to_query,
                "path": relative_path,
                "mode": mode,
                "diff": "",
                "files": [],
                "truncated": false,
                "error": detail,
            }));
        }
        let records = manager.records(&path).unwrap_or_default();
        let (base, target) = resolve_diff_revs(&records, from_query, to_query)?;
        let store = match CheckpointStore::open(&cwd) {
            Ok(OpenStore::Ready(store)) => store,
            Ok(other) => {
                let state_name = crate::checkpoints::manager::CheckpointAvailability::from_open(&other)
                    .as_str()
                    .to_string();
                return Ok(json!({
                    "enabled": false,
                    "state": state_name,
                    "cwd": cwd.to_string_lossy(),
                    "from": base,
                    "to": target,
                    "path": relative_path,
                    "mode": mode,
                    "diff": "",
                    "files": [],
                    "truncated": false,
                    "error": Value::Null,
                }));
            }
            Err(error) => {
                return Err((
                    StatusCode::BAD_GATEWAY,
                    "checkpoint_diff_failed",
                    error.to_string(),
                ));
            }
        };
        let output = store
            .fodelta()
            .diff_patch(&base, Some(&target), relative_path.as_deref(), MAX_DIFF_BYTES)
            .map_err(|error| (StatusCode::BAD_GATEWAY, "checkpoint_diff_failed", error.to_string()))?;
        if !output.success() {
            let detail = if output.stderr.is_empty() {
                format!("fodelta diff failed ({})", output.status)
            } else {
                output.stderr.clone()
            };
            return Err((StatusCode::BAD_REQUEST, "checkpoint_diff_failed", detail));
        }
        let raw_text = String::from_utf8_lossy(&output.stdout).into_owned();
        let (diff_text, cap_truncated) = cap_diff_text(&raw_text, MAX_DIFF_BYTES);
        let truncated = output.truncated || cap_truncated || raw_text.len() > MAX_DIFF_BYTES;
        let files = parse_unified_diff(&diff_text);
        Ok(json!({
            "enabled": true,
            "state": state_name,
            "cwd": cwd.to_string_lossy(),
            "from": base,
            "to": target,
            "path": relative_path,
            "mode": mode,
            "diff": diff_text,
            "files": files,
            "truncated": truncated,
            "error": Value::Null,
        }))
    })
    .await;
    match result {
        Ok(Ok(value)) => no_store_json(value),
        Ok(Err((status, code, message))) => error_response(status, code, message),
        Err(error) => error_response(StatusCode::INTERNAL_SERVER_ERROR, "internal_error", error.to_string()),
    }
}

#[derive(Debug, Deserialize, Default)]
struct ThinkingQuery {
    #[serde(rename = "blockIndex")]
    block_index: Option<String>,
    #[serde(rename = "block_index")]
    block_index_snake: Option<String>,
}

fn valid_lookup_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 256
        && !value.contains('/')
        && !value.contains('\\')
        && !value.contains("..")
        && !value.chars().any(|ch| ch == '\0' || ch.is_control())
}

async fn entry_thinking(
    State(state): State<ChatApiState>,
    headers: HeaderMap,
    AxumPath((id, target_entry_id)): AxumPath<(String, String)>,
    Query(query): Query<ThinkingQuery>,
) -> Response {
    if let Err(response) = authorize_session(&state, &headers, &id).await {
        return response;
    }
    if !valid_lookup_id(&id) {
        return error_response(
            StatusCode::BAD_REQUEST,
            "invalid_argument",
            "invalid session id",
        );
    }
    let Some(path) = resolve_path(&state, &id) else {
        return runtime_not_found("Session not found");
    };
    if !valid_lookup_id(&target_entry_id) {
        return error_response(
            StatusCode::BAD_REQUEST,
            "invalid_argument",
            "invalid entry id",
        );
    }
    let raw_index = query
        .block_index
        .or(query.block_index_snake)
        .unwrap_or_default();
    let index = match raw_index.trim().parse::<usize>() {
        Ok(index) => index,
        Err(_) => {
            return error_response(
                StatusCode::BAD_REQUEST,
                "invalid_argument",
                "blockIndex must be a non-negative integer",
            );
        }
    };
    let result = tokio::task::spawn_blocking(move || -> Result<Value, (StatusCode, &'static str, String)> {
        let session = crate::sessions::read_session(&path).map_err(|error| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal_error",
                error.to_string(),
            )
        })?;
        let entry = session
            .entries
            .iter()
            .find(|entry| entry_id(entry).as_deref() == Some(target_entry_id.as_str()))
            .ok_or_else(|| {
                (
                    StatusCode::NOT_FOUND,
                    "entry_not_found",
                    "Entry not found".to_string(),
                )
            })?;
        if entry_type(entry) != Some("message") {
            return Err((
                StatusCode::BAD_REQUEST,
                "invalid_argument",
                "entry is not a message".to_string(),
            ));
        }
        let block = entry
            .pointer("/message/content")
            .and_then(Value::as_array)
            .and_then(|blocks| blocks.get(index))
            .ok_or_else(|| {
                (
                    StatusCode::BAD_REQUEST,
                    "invalid_argument",
                    "blockIndex is out of range".to_string(),
                )
            })?;
        if block.get("type").and_then(Value::as_str) != Some("thinking") {
            return Err((
                StatusCode::BAD_REQUEST,
                "invalid_argument",
                "block is not a thinking block".to_string(),
            ));
        }
        let thinking = block
            .get("thinking")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                (
                    StatusCode::BAD_REQUEST,
                    "invalid_argument",
                    "thinking content is not available".to_string(),
                )
            })?;
        let mut response = block.as_object().cloned().unwrap_or_default();
        response.insert("entryId".into(), Value::String(target_entry_id.clone()));
        response.insert("blockIndex".into(), json!(index));
        response.insert("thinking".into(), Value::String(thinking.to_string()));
        response.insert("deferred".into(), Value::Bool(false));
        Ok(Value::Object(response))
    })
    .await;
    match result {
        Ok(Ok(value)) => no_store_json(value),
        Ok(Err((status, code, message))) => error_response(status, code, message),
        Err(error) => error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            error.to_string(),
        ),
    }
}

async fn entry_media(
    State(state): State<ChatApiState>,
    headers: HeaderMap,
    AxumPath((id, target_entry_id, index)): AxumPath<(String, String, usize)>,
) -> Response {
    if let Err(response) = authorize_session(&state, &headers, &id).await {
        return response;
    }
    let Some(path) = resolve_path(&state, &id) else {
        return runtime_not_found("Session not found");
    };
    let result = tokio::task::spawn_blocking(move || -> Result<Option<(String, Vec<u8>)>, String> {
        let session = crate::sessions::read_session(&path).map_err(|e| e.to_string())?;
        let entry = session
            .entries
            .iter()
            .find(|entry| entry_id(entry).as_deref() == Some(target_entry_id.as_str()))
            .ok_or_else(|| "entry_not_found".to_string())?;
        let Some(block) = entry
            .pointer("/message/content")
            .and_then(Value::as_array)
            .and_then(|blocks| blocks.get(index))
        else {
            return Ok(None);
        };
        let mime = block
            .get("mimeType")
            .or_else(|| block.get("mediaType"))
            .or_else(|| block.get("mime_type"))
            .and_then(Value::as_str)
            .unwrap_or("image/png")
            .to_string();
        let data = block
            .get("data")
            .or_else(|| block.get("source").and_then(|s| s.get("data")))
            .and_then(Value::as_str)
            .unwrap_or("");
        if data.is_empty() {
            return Ok(None);
        }
        use base64::Engine;
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(data)
            .map_err(|e| e.to_string())?;
        Ok(Some((mime, bytes)))
    })
    .await;
    match result {
        Ok(Ok(Some((mime, bytes)))) => Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, mime)
            .header(header::CONTENT_LENGTH, bytes.len())
            .header(header::CACHE_CONTROL, "no-store")
            .body(axum::body::Body::from(bytes))
            .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response()),
        Ok(Ok(None)) => error_response(StatusCode::NOT_FOUND, "file_not_found", "Media not found"),
        Ok(Err(_)) => error_response(StatusCode::NOT_FOUND, "file_not_found", "Media not found"),
        Err(error) => error_response(StatusCode::INTERNAL_SERVER_ERROR, "internal_error", error.to_string()),
    }
}

#[allow(dead_code)]
fn _unused(_: &Path, _: &SessionConfig, _: &SessionInfo, _: &HeaderMap, _: &[Value]) {}

fn _entry_type_helper(entry: &Value) -> Option<&str> {
    entry_type(entry)
}

#[allow(dead_code)]
fn _slice(entries: &[Value], leaf: Option<&str>) -> Vec<Value> {
    slice_active_branch(entries, leaf, 50, false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sessions::codec::append_lines;
    use crate::sessions::create_session_file;
    use axum::body::Body;
    use axum::http::{Method, Request};
    use sqlx::sqlite::SqlitePoolOptions;
    use tower::ServiceExt;

    async fn state() -> (ChatApiState, tempfile::TempDir) {
        let temp = tempfile::tempdir().unwrap();
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        sqlx::migrate!("./migrations").run(&pool).await.unwrap();
        let config = SessionConfig::new(temp.path().join("sessions"), temp.path().join("cache"));
        std::fs::create_dir_all(&config.sessions_dir).unwrap();
        let registry = crate::agent_runtime::AgentRegistry::new(config.clone(), pool.clone(), Vec::new());
        let state = ChatApiState::new(pool, config, registry);
        (state, temp)
    }

    fn app(state: ChatApiState) -> Router {
        Router::new().nest("/api/sessions", router().with_state(state))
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
    async fn session_list_snapshot_rename_and_delete_work_without_identity() {
        let (state, temp) = state().await;
        let cwd = temp.path().join("project");
        std::fs::create_dir_all(&cwd).unwrap();
        let path = create_session_file(&state.session_config, &cwd).unwrap();
        let id = crate::sessions::codec::read_header(&path).unwrap().id;
        let user = json!({
            "type": "message", "id": "u1", "parentId": null, "timestamp": "2026-01-01T00:00:00.000Z",
            "message": {"role": "user", "content": "hello", "timestamp": 1}
        });
        let assistant = json!({
            "type": "message", "id": "a1", "parentId": "u1", "timestamp": "2026-01-01T00:00:01.000Z",
            "message": {
                "role": "assistant", "content": [{"type": "text", "text": "hi"}], "timestamp": 2,
                "usage": {"input": 100, "output": 50, "cacheRead": 200, "cacheWrite": 50, "totalTokens": 400}
            }
        });
        append_lines(&path, &[user, assistant]).unwrap();
        let _ = &temp;
        let app = app(state.clone());
        let (status, list) = call(&app, Method::GET, "/api/sessions?details=1", None).await;
        assert_eq!(status, StatusCode::OK, "{list}");
        assert_eq!(list["sessions"].as_array().unwrap().len(), 1);

        let (status, detail) = call(&app, Method::GET, &format!("/api/sessions/{id}"), None).await;
        assert_eq!(status, StatusCode::OK, "{detail}");
        assert_eq!(detail["context"]["messages"].as_array().unwrap().len(), 2);
        assert_eq!(detail["leafId"], "a1");
        assert_eq!(detail["contextUsage"]["tokens"], 400);
        assert!(detail["contextUsage"]["contextWindow"].as_u64().unwrap() > 0);
        assert!(detail["contextUsage"]["percent"].as_f64().unwrap() > 0.0);
        assert_eq!(detail["info"]["modelFallback"], false);

        let (status, renamed) = call(
            &app,
            Method::PATCH,
            &format!("/api/sessions/{id}"),
            Some(json!({"name": "新标题"})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{renamed}");
        let (status, detail) = call(&app, Method::GET, &format!("/api/sessions/{id}"), None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(detail["info"]["name"], "新标题");

        let (status, entries) = call(&app, Method::GET, &format!("/api/sessions/{id}/entries"), None).await;
        assert_eq!(status, StatusCode::OK, "{entries}");
        assert!(entries["entries"].as_array().unwrap().len() >= 2);

        let (status, context) = call(
            &app,
            Method::GET,
            &format!("/api/sessions/{id}/context?tail=1"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{context}");
        assert_eq!(context["context"]["hasMore"], true);

        let (status, deleted) = call(&app, Method::DELETE, &format!("/api/sessions/{id}"), None).await;
        assert_eq!(status, StatusCode::OK, "{deleted}");
        assert!(!path.exists());
        let (status, _) = call(&app, Method::GET, &format!("/api/sessions/{id}"), None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn checkpoint_status_and_diff_degrade_without_fodelta() {
        let (state, temp) = state().await;
        let cwd = temp.path().join("project");
        std::fs::create_dir_all(&cwd).unwrap();
        let path = create_session_file(&state.session_config, &cwd).unwrap();
        let id = crate::sessions::codec::read_header(&path).unwrap().id;
        let baseline = crate::sessions::custom::CheckpointRecord::baseline(&cwd, "base0".into(), None);
        crate::sessions::custom::append_checkpoint_entry(&path, &baseline).unwrap();
        let mut turn = crate::sessions::custom::CheckpointRecord::turn(
            &cwd,
            1,
            "base0".into(),
            "turn1".into(),
            Some("a1".into()),
            "actforce: test turn 1".into(),
        );
        turn.files = Some(vec![
            crate::sessions::custom::CheckpointFileChange {
                file_path: cwd.join("src/a.txt").to_string_lossy().into_owned(),
                status: "modified".into(),
                original_path: None,
            },
            crate::sessions::custom::CheckpointFileChange {
                file_path: cwd.join("old.txt").to_string_lossy().into_owned(),
                status: "renamed".into(),
                original_path: Some(cwd.join("before.txt").to_string_lossy().into_owned()),
            },
        ]);
        crate::sessions::custom::append_checkpoint_entry(&path, &turn).unwrap();
        let app = app(state.clone());

        let (status, body) = call(
            &app,
            Method::GET,
            &format!("/api/sessions/{id}/checkpoints/status?rev=turn1"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["enabled"], false);
        assert_eq!(body["state"], "not_initialized");
        assert_eq!(body["rev"], "turn1");
        assert_eq!(body["base"], "base0");
        assert_eq!(body["files"].as_array().unwrap().len(), 2);
        assert_eq!(body["files"][0]["path"], "src/a.txt");
        assert_eq!(body["files"][1]["originalPath"], cwd.join("before.txt").to_string_lossy().as_ref());

        let (status, missing) = call(
            &app,
            Method::GET,
            &format!("/api/sessions/{id}/checkpoints/status?rev=missing"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{missing}");
        assert_eq!(missing["code"], "checkpoint_not_found");

        let (status, invalid_path) = call(
            &app,
            Method::GET,
            &format!("/api/sessions/{id}/checkpoints/diff?to=turn1&path=../secret.txt"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{invalid_path}");
        assert_eq!(invalid_path["code"], "invalid_path");

        let (status, invalid_mode) = call(
            &app,
            Method::GET,
            &format!("/api/sessions/{id}/checkpoints/diff?to=turn1&mode=sideways"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{invalid_mode}");
        assert_eq!(invalid_mode["code"], "invalid_argument");

        let (status, degraded) = call(
            &app,
            Method::GET,
            &format!("/api/sessions/{id}/checkpoints/diff?to=turn1&path=src/a.txt"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{degraded}");
        assert_eq!(degraded["enabled"], false);
        assert_eq!(degraded["state"], "not_initialized");
        assert_eq!(degraded["path"], "src/a.txt");
        assert_eq!(degraded["diff"], "");
        assert!(degraded["files"].as_array().unwrap().is_empty());
    }

    #[tokio::test]
    async fn session_artifacts_endpoint_returns_tool_writes() {
        let (state, temp) = state().await;
        let cwd = temp.path().join("project");
        std::fs::create_dir_all(&cwd).unwrap();
        let path = create_session_file(&state.session_config, &cwd).unwrap();
        let id = crate::sessions::codec::read_header(&path).unwrap().id;
        let assistant = json!({
            "type": "message", "id": "a1", "parentId": null, "timestamp": "2026-01-01T00:00:00.000Z",
            "message": {
                "role": "assistant",
                "content": [{"type": "toolCall", "id": "c1", "name": "write", "arguments": {"path": "out.txt"}}],
                "timestamp": 1
            }
        });
        let result = json!({
            "type": "message", "id": "a2", "parentId": "a1", "timestamp": "2026-01-01T00:00:01.000Z",
            "message": {
                "role": "toolResult", "toolCallId": "c1", "toolName": "write",
                "content": [{"type": "text", "text": "ok"}], "isError": false, "timestamp": 2
            }
        });
        append_lines(&path, &[assistant, result]).unwrap();
        std::fs::write(cwd.join("out.txt"), "x").unwrap();
        let app = app(state.clone());
        let (status, body) = call(&app, Method::GET, &format!("/api/sessions/{id}/artifacts"), None).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["artifacts"].as_array().unwrap().len(), 1);
        assert_eq!(body["artifacts"][0]["relativePath"], "out.txt");
        assert_eq!(body["artifacts"][0]["sources"][0], "tool");
    }
    #[tokio::test]
    async fn deferred_thinking_full_text_endpoint_and_validation() {
        let (state, temp) = state().await;
        let cwd = temp.path().join("project");
        std::fs::create_dir_all(&cwd).unwrap();
        let path = create_session_file(&state.session_config, &cwd).unwrap();
        let id = crate::sessions::codec::read_header(&path).unwrap().id;
        let long_thinking = format!("{}END", "思".repeat(400));
        let user = json!({
            "type": "message", "id": "u1", "parentId": null, "timestamp": "2026-01-01T00:00:00.000Z",
            "message": {"role": "user", "content": "hi", "timestamp": 1}
        });
        let assistant = json!({
            "type": "message", "id": "a1", "parentId": "u1", "timestamp": "2026-01-01T00:00:01.000Z",
            "message": {
                "role": "assistant",
                "content": [
                    {"type": "thinking", "thinking": long_thinking},
                    {"type": "text", "text": "answer"}
                ],
                "timestamp": 2
            }
        });
        let custom = json!({
            "type": "custom", "id": "c1", "parentId": "a1", "timestamp": "2026-01-01T00:00:02.000Z",
            "customType": "actforce:tool-selection", "data": {"version": 1, "tools": []}
        });
        append_lines(&path, &[user, assistant, custom]).unwrap();
        let app = app(state.clone());

        let (status, detail) = call(
            &app,
            Method::GET,
            &format!("/api/sessions/{id}?deferThinking=1"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{detail}");
        let messages = detail["context"]["messages"].as_array().unwrap();
        let deferred = &messages
            .iter()
            .find(|message| message["role"] == "assistant")
            .unwrap()["content"][0];
        assert_eq!(deferred["deferred"], true);
        assert!(deferred["thinking"].as_str().unwrap().chars().count() <= 240);
        assert!(deferred["url"]
            .as_str()
            .unwrap()
            .contains("/entries/a1/thinking?blockIndex=0"));

        let (status, full) = call(
            &app,
            Method::GET,
            &format!("/api/sessions/{id}/entries/a1/thinking?blockIndex=0"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{full}");
        assert_eq!(full["thinking"], long_thinking);
        assert_eq!(full["deferred"], false);
        assert_eq!(full["entryId"], "a1");
        assert_eq!(full["blockIndex"], 0);

        let (status, missing_entry) = call(
            &app,
            Method::GET,
            &format!("/api/sessions/{id}/entries/nope/thinking?blockIndex=0"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{missing_entry}");
        assert_eq!(missing_entry["code"], "entry_not_found");

        let (status, bad_index) = call(
            &app,
            Method::GET,
            &format!("/api/sessions/{id}/entries/a1/thinking?blockIndex=9"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{bad_index}");
        assert_eq!(bad_index["code"], "invalid_argument");

        let (status, bad_type) = call(
            &app,
            Method::GET,
            &format!("/api/sessions/{id}/entries/a1/thinking?blockIndex=1"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{bad_type}");
        assert_eq!(bad_type["code"], "invalid_argument");

        let (status, bad_entry) = call(
            &app,
            Method::GET,
            &format!("/api/sessions/{id}/entries/c1/thinking?blockIndex=0"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{bad_entry}");
        assert_eq!(bad_entry["code"], "invalid_argument");

        let (status, missing_session) = call(
            &app,
            Method::GET,
            "/api/sessions/does-not-exist/entries/a1/thinking?blockIndex=0",
            None,
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{missing_session}");
        assert_eq!(missing_session["code"], "session_not_found");
    }

    #[tokio::test]
    async fn session_search_route_is_static_and_returns_query_results() {
        let (state, temp) = state().await;
        let cwd = temp.path().join("project");
        std::fs::create_dir_all(&cwd).unwrap();
        let path = create_session_file(&state.session_config, &cwd).unwrap();
        let id = crate::sessions::codec::read_header(&path).unwrap().id;
        append_lines(
            &path,
            &[
                json!({
                    "type": "session_info", "id": "s1", "parentId": null,
                    "name": "季度计划"
                }),
                json!({
                    "type": "message", "id": "u1", "parentId": "s1",
                    "timestamp": "2026-01-01T00:00:00.000Z",
                    "message": {"role": "user", "content": "find the needle here"}
                }),
                json!({
                    "type": "message", "id": "a1", "parentId": "u1",
                    "timestamp": "2026-01-01T00:00:01.000Z",
                    "message": {
                        "role": "assistant",
                        "content": [
                            {"type": "thinking", "thinking": "needle in thinking"},
                            {"type": "text", "text": "the needle answer"}
                        ]
                    }
                }),
            ],
        )
        .unwrap();
        let app = app(state.clone());

        let (status, body) = call(&app, Method::GET, "/api/sessions/search?q=needle", None).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["query"], "needle");
        assert_eq!(body["truncated"], false);
        let results = body["results"].as_array().unwrap();
        assert_eq!(results.len(), 1);
        assert_eq!(results[0]["sessionId"], id);
        assert_eq!(results[0]["entryId"], "u1");
        assert_eq!(results[0]["role"], "user");
        assert_eq!(results[0]["blockIndex"], 0);
        assert!(results[0]["snippet"].as_str().unwrap().contains("needle"));

        // Title search resolves through the static route, not `/{id}`.
        let (status, body) = call(
            &app,
            Method::GET,
            "/api/sessions/search?q=%E5%AD%A3%E5%BA%A6",
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["results"][0]["titleMatch"], true);
        assert_eq!(body["results"][0]["title"], "季度计划");

        let (status, _body) = call(&app, Method::GET, "/api/sessions/search?q=", None).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn session_ui_state_persists_across_restart_and_tolerates_invalid_input() {
        let (state, _temp) = state().await;
        let api = app(state.clone());

        let (status, initial) = call(&api, Method::GET, "/api/sessions/ui-state", None).await;
        assert_eq!(status, StatusCode::OK, "{initial}");
        assert_eq!(initial["revision"], 0);
        assert_eq!(initial["sessionUiStateRevision"], 0);
        assert_eq!(initial["pinnedSessionIds"].as_array().unwrap().len(), 0);

        let (status, updated) = call(
            &api,
            Method::POST,
            "/api/sessions/ui-state",
            Some(json!({
                "set": [
                    {"id": "s1", "pinned": true, "unread": true},
                    {"id": "s2", "archived": true}
                ]
            })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{updated}");
        assert_eq!(updated["revision"], 1);
        assert_eq!(updated["pinnedSessionIds"], json!(["s1"]));
        assert_eq!(updated["unreadSessionIds"], json!(["s1"]));
        assert_eq!(updated["archivedSessionIds"], json!(["s2"]));

        // The list/status revision tracks the ui-state store.
        let (status, list) = call(&api, Method::GET, "/api/sessions?details=1", None).await;
        assert_eq!(status, StatusCode::OK, "{list}");
        assert_eq!(list["sessionUiStateRevision"], 1);

        // Invalid entries are ignored; a non-object body is rejected cleanly.
        let (status, tolerated) = call(
            &api,
            Method::POST,
            "/api/sessions/ui-state",
            Some(json!({"set": [null, {"id": ""}, {"id": "../x", "pinned": true}]})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{tolerated}");
        assert_eq!(tolerated["revision"], 1);
        assert_eq!(tolerated["pinnedSessionIds"], json!(["s1"]));

        let (status, rejected) = call(
            &api,
            Method::POST,
            "/api/sessions/ui-state",
            Some(json!(["not", "an", "object"])),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{rejected}");
        assert_eq!(rejected["code"], "invalid_argument");

        // Recreate the API state from the same config to simulate a restart.
        let restarted = ChatApiState::new(
            state.db_pool.clone(),
            state.session_config.clone(),
            state.registry.clone(),
        );
        let restarted_app = app(restarted);
        let (status, restored) = call(&restarted_app, Method::GET, "/api/sessions/ui-state", None).await;
        assert_eq!(status, StatusCode::OK, "{restored}");
        assert_eq!(restored["revision"], 1);
        assert_eq!(restored["pinnedSessionIds"], json!(["s1"]));
        assert_eq!(restored["archivedSessionIds"], json!(["s2"]));
        assert_eq!(restored["unreadSessionIds"], json!(["s1"]));

        let (status, restored_archive) = call(
            &restarted_app,
            Method::POST,
            "/api/sessions/ui-state",
            Some(json!({"restore": ["s2"]})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{restored_archive}");
        assert_eq!(restored_archive["revision"], 2);
        assert_eq!(restored_archive["archivedSessionIds"].as_array().unwrap().len(), 0);
    }

    #[tokio::test]
    async fn batch_delete_cascades_children_and_prunes_ui_state() {
        let (state, temp) = state().await;
        let cwd = temp.path().join("project");
        std::fs::create_dir_all(&cwd).unwrap();
        let parent = create_session_file(&state.session_config, &cwd).unwrap();
        let parent_id = crate::sessions::codec::read_header(&parent).unwrap().id;
        let child = crate::sessions::create_session_file_with_parent(
            &state.session_config,
            &cwd,
            Some(&parent),
        )
        .unwrap();
        let child_id = crate::sessions::codec::read_header(&child).unwrap().id;
        let grandchild = crate::sessions::create_session_file_with_parent(
            &state.session_config,
            &cwd,
            Some(&child),
        )
        .unwrap();
        let grandchild_id = crate::sessions::codec::read_header(&grandchild).unwrap().id;
        let sibling = create_session_file(&state.session_config, &cwd).unwrap();
        let sibling_id = crate::sessions::codec::read_header(&sibling).unwrap().id;

        // Per-session uploads directory under the session cwd.
        let uploads = cwd
            .join(".actforce")
            .join("uploads")
            .join(&parent_id);
        std::fs::create_dir_all(&uploads).unwrap();
        std::fs::write(uploads.join("a.txt"), "x").unwrap();

        let app = app(state.clone());
        let (status, _) = call(
            &app,
            Method::POST,
            "/api/sessions/ui-state",
            Some(json!({
                "set": [
                    {"id": parent_id, "pinned": true},
                    {"id": child_id, "archived": true},
                    {"id": sibling_id, "unread": true}
                ]
            })),
        )
        .await;
        assert_eq!(status, StatusCode::OK);

        let (status, deleted) = call(
            &app,
            Method::POST,
            "/api/sessions/delete",
            Some(json!({"ids": [parent_id, "missing", parent_id, 42]})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{deleted}");
        assert_eq!(deleted["deleted"], true);
        let deleted_ids: Vec<String> = deleted["deletedSessionIds"]
            .as_array()
            .unwrap()
            .iter()
            .map(|value| value.as_str().unwrap().to_string())
            .collect();
        assert_eq!(deleted_ids.len(), 3);
        assert!(deleted_ids.contains(&parent_id));
        assert!(deleted_ids.contains(&child_id));
        assert!(deleted_ids.contains(&grandchild_id));
        assert!(!parent.exists());
        assert!(!child.exists());
        assert!(!grandchild.exists());
        assert!(!uploads.exists());
        assert!(sibling.exists());

        let (status, ui_state) = call(&app, Method::GET, "/api/sessions/ui-state", None).await;
        assert_eq!(status, StatusCode::OK, "{ui_state}");
        assert_eq!(ui_state["pinnedSessionIds"].as_array().unwrap().len(), 0);
        assert_eq!(ui_state["archivedSessionIds"].as_array().unwrap().len(), 0);
        assert_eq!(ui_state["unreadSessionIds"], json!([sibling_id]));

        // Invalid batch delete input is handled with a JSON error, empty list is a no-op.
        let (status, invalid) = call(
            &app,
            Method::POST,
            "/api/sessions/delete",
            Some(json!({"ids": "nope"})),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{invalid}");
        assert_eq!(invalid["code"], "invalid_argument");

        let (status, empty) = call(
            &app,
            Method::POST,
            "/api/sessions/delete",
            Some(json!({"ids": []})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{empty}");
        assert_eq!(empty["deletedSessionIds"].as_array().unwrap().len(), 0);
        assert!(sibling.exists());
    }

    fn branched_session_fixture(state: &ChatApiState, cwd: &Path) -> (String, PathBuf) {
        let path = create_session_file(&state.session_config, cwd).unwrap();
        let id = crate::sessions::codec::read_header(&path).unwrap().id;
        append_lines(
            &path,
            &[
                json!({
                    "type": "message", "id": "u1", "parentId": null,
                    "timestamp": "2026-01-01T00:00:00.000Z",
                    "message": {"role": "user", "content": "first question", "timestamp": 1}
                }),
                json!({
                    "type": "message", "id": "a1", "parentId": "u1",
                    "timestamp": "2026-01-01T00:00:01.000Z",
                    "message": {
                        "role": "assistant",
                        "content": [{"type": "text", "text": "first answer"}],
                        "timestamp": 2
                    }
                }),
                json!({
                    "type": "message", "id": "a2", "parentId": "u1",
                    "timestamp": "2026-01-01T00:00:02.000Z",
                    "message": {
                        "role": "assistant",
                        "content": [{"type": "text", "text": "alternative answer"}],
                        "timestamp": 3
                    }
                }),
                json!({
                    "type": "session_info", "id": "s1", "parentId": "a2",
                    "timestamp": "2026-01-01T00:00:03.000Z", "name": "Source Session"
                }),
            ],
        )
        .unwrap();
        (id, path)
    }

    #[tokio::test]
    async fn session_fork_branch_tree_and_validation() {
        let (state, temp) = state().await;
        let cwd = temp.path().join("project");
        std::fs::create_dir_all(&cwd).unwrap();
        let (id, source_path) = branched_session_fixture(&state, &cwd);
        let api = app(state.clone());

        let (status, fork) = call(
            &api,
            Method::POST,
            &format!("/api/sessions/{id}/fork"),
            Some(json!({"entryId": "a1"})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{fork}");
        let fork_id = fork["sessionId"].as_str().unwrap().to_string();
        assert_eq!(fork["parentSessionId"], id);
        assert_eq!(fork["title"], "Source Session (fork)");
        assert_eq!(fork["name"], fork["title"]);
        assert_eq!(fork["cwd"].as_str().unwrap(), cwd.to_string_lossy());
        let fork_path = PathBuf::from(fork["filePath"].as_str().unwrap());
        assert!(fork_path.is_file());
        let fork_header = crate::sessions::read_header(&fork_path).unwrap();
        assert_eq!(fork_header.id, fork_id);
        assert_eq!(
            fork_header.parent_session.as_deref(),
            Some(source_path.to_string_lossy().as_ref())
        );
        let fork_session = crate::sessions::read_session(&fork_path).unwrap();
        let ids: Vec<&str> = fork_session
            .entries
            .iter()
            .filter_map(|entry| entry["id"].as_str())
            .collect();
        assert!(ids.contains(&"u1"));
        assert!(ids.contains(&"a1"));
        assert!(!ids.contains(&"a2"));
        assert!(!ids.contains(&"s1"));

        let (status, tree_fork) = call(
            &api,
            Method::POST,
            &format!("/api/sessions/{id}/fork"),
            Some(json!({"mode": "tree"})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{tree_fork}");
        let tree_path = PathBuf::from(tree_fork["filePath"].as_str().unwrap());
        let tree_session = crate::sessions::read_session(&tree_path).unwrap();
        let tree_ids: Vec<&str> = tree_session
            .entries
            .iter()
            .filter_map(|entry| entry["id"].as_str())
            .collect();
        for expected in ["u1", "a1", "a2", "s1"] {
            assert!(tree_ids.contains(&expected), "missing {expected}: {tree_ids:?}");
        }

        let (status, custom) = call(
            &api,
            Method::POST,
            &format!("/api/sessions/{id}/fork"),
            Some(json!({"entryId": "a1", "title": "Custom Fork"})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{custom}");
        assert_eq!(custom["title"], "Custom Fork");

        // cwd migration validates existence and writes into the target folder.
        let other_cwd = temp.path().join("other-project");
        std::fs::create_dir_all(&other_cwd).unwrap();
        let (status, migrated) = call(
            &api,
            Method::POST,
            &format!("/api/sessions/{id}/fork"),
            Some(json!({"entryId": "a1", "cwd": other_cwd.to_string_lossy()})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{migrated}");
        assert_eq!(migrated["cwd"].as_str().unwrap(), other_cwd.to_string_lossy());
        let migrated_header = crate::sessions::read_header(Path::new(
            migrated["filePath"].as_str().unwrap(),
        ))
        .unwrap();
        assert_eq!(migrated_header.cwd, other_cwd.to_string_lossy());

        let (status, bad_mode) = call(
            &api,
            Method::POST,
            &format!("/api/sessions/{id}/fork"),
            Some(json!({"mode": "weird"})),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{bad_mode}");
        assert_eq!(bad_mode["code"], "invalid_argument");

        let (status, empty_entry) = call(
            &api,
            Method::POST,
            &format!("/api/sessions/{id}/fork"),
            Some(json!({"entryId": "  "})),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{empty_entry}");
        assert_eq!(empty_entry["code"], "invalid_argument");

        let (status, missing_entry) = call(
            &api,
            Method::POST,
            &format!("/api/sessions/{id}/fork"),
            Some(json!({"entryId": "does-not-exist"})),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{missing_entry}");
        assert_eq!(missing_entry["code"], "entry_not_found");

        let (status, bad_cwd) = call(
            &api,
            Method::POST,
            &format!("/api/sessions/{id}/fork"),
            Some(json!({"cwd": temp.path().join("missing-dir").to_string_lossy()})),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{bad_cwd}");
        assert_eq!(bad_cwd["code"], "invalid_cwd");

        let (status, missing_session) = call(
            &api,
            Method::POST,
            "/api/sessions/does-not-exist/fork",
            Some(json!({})),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{missing_session}");
        assert_eq!(missing_session["code"], "session_not_found");
    }

    #[tokio::test]
    async fn session_leaf_switch_persists_and_isolates_branch() {
        let (state, temp) = state().await;
        let cwd = temp.path().join("project");
        std::fs::create_dir_all(&cwd).unwrap();
        let (id, path) = branched_session_fixture(&state, &cwd);
        let api = app(state.clone());

        let (status, switched) = call(
            &api,
            Method::POST,
            &format!("/api/sessions/{id}/leaf"),
            Some(json!({"leafId": "a1"})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{switched}");
        assert_eq!(switched["leafId"], "a1");
        assert_eq!(switched["sessionId"], id);

        let (status, detail) = call(&api, Method::GET, &format!("/api/sessions/{id}"), None).await;
        assert_eq!(status, StatusCode::OK, "{detail}");
        assert_eq!(detail["leafId"], "a1");
        let messages = detail["context"]["messages"].as_array().unwrap();
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[1]["content"][0]["text"], "first answer");

        // The pointer is durable across a fresh read.
        assert_eq!(
            crate::sessions::read_session(&path).unwrap().leaf_id().as_deref(),
            Some("a1")
        );

        // Forking without an explicit entry uses the persisted leaf.
        let (status, fork) = call(
            &api,
            Method::POST,
            &format!("/api/sessions/{id}/fork"),
            Some(json!({})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{fork}");
        let fork_session = crate::sessions::read_session(Path::new(
            fork["filePath"].as_str().unwrap(),
        ))
        .unwrap();
        let fork_ids: Vec<&str> = fork_session
            .entries
            .iter()
            .filter_map(|entry| entry["id"].as_str())
            .collect();
        assert!(fork_ids.contains(&"a1"));
        assert!(!fork_ids.contains(&"a2"));

        let (status, empty) = call(
            &api,
            Method::POST,
            &format!("/api/sessions/{id}/leaf"),
            Some(json!({"leafId": " "})),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{empty}");
        assert_eq!(empty["code"], "invalid_argument");

        let (status, missing_entry) = call(
            &api,
            Method::POST,
            &format!("/api/sessions/{id}/leaf"),
            Some(json!({"leafId": "missing"})),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{missing_entry}");
        assert_eq!(missing_entry["code"], "entry_not_found");

        let (status, missing_session) = call(
            &api,
            Method::POST,
            "/api/sessions/does-not-exist/leaf",
            Some(json!({"leafId": "a1"})),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{missing_session}");
        assert_eq!(missing_session["code"], "session_not_found");
    }


    #[tokio::test]
    async fn session_reference_filters_truncates_leaf_and_handles_empty() {
        let (state, temp) = state().await;
        let cwd = temp.path().join("project");
        std::fs::create_dir_all(&cwd).unwrap();
        let path = create_session_file(&state.session_config, &cwd).unwrap();
        let id = crate::sessions::codec::read_header(&path).unwrap().id;

        // Empty session first.
        let app = app(state.clone());
        let (status, empty) = call(
            &app,
            Method::GET,
            &format!("/api/sessions/{id}/reference"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{empty}");
        assert_eq!(empty["sessionId"], id);
        assert_eq!(empty["markdown"], "");
        assert_eq!(empty["truncated"], false);
        assert_eq!(empty["title"], "");

        // Main branch with a tool round, thinking, system/custom entries, and
        // a side branch at an older leaf.
        let entries = vec![
            json!({
                "type": "message", "id": "u1", "parentId": null,
                "message": {"role": "user", "content": "first question", "timestamp": 1}
            }),
            json!({
                "type": "message", "id": "a1", "parentId": "u1",
                "message": {
                    "role": "assistant",
                    "content": [
                        {"type": "thinking", "thinking": "private thoughts"},
                        {"type": "text", "text": "looking"},
                        {"type": "toolCall", "id": "t1", "name": "bash", "arguments": {"command": "ls"}}
                    ],
                    "stopReason": "toolUse"
                }
            }),
            json!({
                "type": "message", "id": "r1", "parentId": "a1",
                "message": {"role": "toolResult", "toolCallId": "t1", "content": [{"type": "text", "text": "tool output"}]}
            }),
            json!({
                "type": "message", "id": "a2", "parentId": "r1",
                "message": {
                    "role": "assistant",
                    "content": [
                        {"type": "thinking", "thinking": "more thinking"},
                        {"type": "text", "text": "first answer"}
                    ],
                    "stopReason": "stop"
                }
            }),
            json!({
                "type": "message", "id": "u2", "parentId": "a2",
                "message": {"role": "user", "content": "second question"}
            }),
            json!({
                "type": "message", "id": "a3", "parentId": "u2",
                "message": {"role": "assistant", "content": [{"type": "text", "text": "second answer"}], "stopReason": "stop"}
            }),
            json!({
                "type": "message", "id": "ub", "parentId": "a1",
                "message": {"role": "user", "content": "side branch question"}
            }),
            json!({
                "type": "custom", "id": "c1", "parentId": "a3",
                "customType": "compaction", "content": "compaction summary"
            }),
        ];
        append_lines(&path, &entries).unwrap();
        let (status, renamed) = call(
            &app,
            Method::PATCH,
            &format!("/api/sessions/{id}"),
            Some(json!({"name": "Reference title"})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{renamed}");

        let (status, body) = call(
            &app,
            Method::GET,
            &format!("/api/sessions/{id}/reference"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["sessionId"], id);
        assert_eq!(body["title"], "Reference title");
        assert_eq!(body["truncated"], false);
        let markdown = body["markdown"].as_str().unwrap();
        assert!(markdown.contains("User: first question"));
        assert!(markdown.contains("Assistant: first answer"));
        assert!(markdown.contains("User: second question"));
        assert!(markdown.contains("Assistant: second answer"));
        assert!(!markdown.contains("private thoughts"));
        assert!(!markdown.contains("more thinking"));
        assert!(!markdown.contains("tool output"));
        assert!(!markdown.contains("looking"));
        assert!(!markdown.contains("compaction summary"));
        assert!(!markdown.contains("side branch question"));

        // maxMessages keeps whole turns and reports truncation.
        let (status, bounded) = call(
            &app,
            Method::GET,
            &format!("/api/sessions/{id}/reference?maxMessages=2"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{bounded}");
        assert_eq!(bounded["truncated"], true);
        let bounded_markdown = bounded["markdown"].as_str().unwrap();
        assert!(bounded_markdown.contains("omitted"));
        assert!(bounded_markdown.contains("second answer"));
        assert!(!bounded_markdown.contains("first question"));

        // maxChars caps the transcript.
        let (status, small) = call(
            &app,
            Method::GET,
            &format!("/api/sessions/{id}/reference?maxChars=60"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{small}");
        assert_eq!(small["truncated"], true);
        assert!(small["markdown"].as_str().unwrap().chars().count() <= 60);

        // Explicit leaf selects an older branch.
        let (status, leaf) = call(
            &app,
            Method::GET,
            &format!("/api/sessions/{id}/reference?leafId=a1"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{leaf}");
        assert_eq!(
            leaf["markdown"].as_str().unwrap(),
            "User: first question"
        );
    }

    async fn configure_dead_default_model(state: &ChatApiState) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        sqlx::query(
            "INSERT INTO llm_providers (id, name, api, base_url, is_enabled) \
             VALUES ('p_dead', 'Dead Provider', 'openai-completions', ?, 1)",
        )
        .bind(format!("http://127.0.0.1:{port}/v1"))
        .execute(&state.db_pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO llm_models (id, provider_id, model_id, is_enabled, is_default) \
             VALUES ('m_dead', 'p_dead', 'dead-model', 1, 1)",
        )
        .execute(&state.db_pool)
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn auto_name_dry_fallback_and_apply_work() {
        let (state, temp) = state().await;
        configure_dead_default_model(&state).await;
        let cwd = temp.path().join("project");
        std::fs::create_dir_all(&cwd).unwrap();
        let path = create_session_file(&state.session_config, &cwd).unwrap();
        let id = crate::sessions::codec::read_header(&path).unwrap().id;
        let entries = vec![
            json!({
                "type": "message", "id": "u1", "parentId": null,
                "timestamp": "2026-01-01T00:00:00.000Z",
                "message": {"role": "user", "content": "please fix the login redirect bug in auth", "timestamp": 1}
            }),
            json!({
                "type": "message", "id": "a1", "parentId": "u1",
                "timestamp": "2026-01-01T00:00:01.000Z",
                "message": {
                    "role": "assistant",
                    "content": [
                        {"type": "thinking", "thinking": "secret thoughts"},
                        {"type": "text", "text": "I will update the redirect."}
                    ],
                    "timestamp": 2
                }
            }),
        ];
        append_lines(&path, &entries).unwrap();
        let before = std::fs::read_to_string(&path).unwrap();
        let app = app(state.clone());

        let (status, dry) = call(
            &app,
            Method::POST,
            &format!("/api/sessions/{id}/auto-name?dry=1"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{dry}");
        assert_eq!(dry["source"], "fallback");
        assert_eq!(dry["existingName"], Value::Null);
        let suggestion = dry["suggestion"].as_str().unwrap();
        assert!(suggestion.starts_with("please fix the login"));
        assert!(suggestion.chars().count() <= crate::session_title::FALLBACK_TITLE_CHARS);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
        assert!(crate::sessions::session_title(
            &crate::sessions::read_session(&path).unwrap().entries
        )
        .is_none());

        let (status, dry_body) = call(
            &app,
            Method::POST,
            &format!("/api/sessions/{id}/auto-name"),
            Some(json!({"dry": true})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{dry_body}");
        assert_eq!(dry_body["source"], "fallback");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), before);

        let (status, applied) = call(
            &app,
            Method::POST,
            &format!("/api/sessions/{id}/auto-name"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{applied}");
        assert_eq!(applied["ok"], true);
        assert_eq!(applied["sessionId"], id);
        assert_eq!(applied["suggested"], true);
        assert_eq!(applied["name"], suggestion);
        let session = crate::sessions::read_session(&path).unwrap();
        assert_eq!(
            crate::sessions::session_title(&session.entries).as_deref(),
            Some(suggestion)
        );

        let (status, direct) = call(
            &app,
            Method::POST,
            &format!("/api/sessions/{id}/auto-name"),
            Some(json!({"title": "  手动应用标题  "})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{direct}");
        assert_eq!(direct["ok"], true);
        assert_eq!(direct["name"], "手动应用标题");
        assert_eq!(direct["suggested"], false);
        let session = crate::sessions::read_session(&path).unwrap();
        assert_eq!(
            crate::sessions::session_title(&session.entries).as_deref(),
            Some("手动应用标题")
        );
        // A dry explicit title reports what would be applied without writing.
        let (status, dry_direct) = call(
            &app,
            Method::POST,
            &format!("/api/sessions/{id}/auto-name?dry=1"),
            Some(json!({"title": "不应写入"})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{dry_direct}");
        assert_eq!(dry_direct["suggestion"], "不应写入");
        assert_eq!(dry_direct["existingName"], "手动应用标题");
        assert_eq!(dry_direct["source"], "manual");
        let session = crate::sessions::read_session(&path).unwrap();
        assert_eq!(
            crate::sessions::session_title(&session.entries).as_deref(),
            Some("手动应用标题")
        );

        let (status, missing) = call(
            &app,
            Method::POST,
            &format!("/api/sessions/{id}/auto-name"),
            Some(json!({"title": "   "})),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{missing}");
        assert_eq!(missing["code"], "invalid_argument");

        let (status, not_found) = call(
            &app,
            Method::POST,
            "/api/sessions/does-not-exist/auto-name?dry=1",
            None,
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{not_found}");
    }
}
