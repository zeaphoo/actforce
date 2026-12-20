//! Single-user `/api/sessions/*` routes: list, snapshot, rename, delete,
//! entries, context, artifacts, checkpoints, and entry media.

use std::path::{Path, PathBuf};

use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::agent_runtime::RuntimeError;
use crate::chat_api::{error_response, runtime_error_response, ChatApiState};
use crate::sessions::custom::{turn_checkpoints_from_entries, CheckpointKind};
use crate::sessions::index::ProjectRef;
use crate::sessions::{
    append_session_info, build_context, build_tree, compute_stats, entry_id, entry_type,
    read_session_repairing_interruptions, resolve_session_path, resolve_session_settings,
    slice_active_branch, SessionConfig, SessionInfo,
};

pub fn router() -> Router<ChatApiState> {
    Router::new()
        .route("/", get(list_sessions))
        .route("/{id}", get(get_session).patch(rename_session).delete(delete_session))
        .route("/{id}/entries", get(entries))
        .route("/{id}/context", get(context))
        .route("/{id}/artifacts", get(artifacts))
        .route("/{id}/checkpoints", get(checkpoints))
        .route("/{id}/entries/{entry_id}/media/{index}", get(entry_media))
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

async fn list_sessions(State(state): State<ChatApiState>, Query(query): Query<ListQuery>) -> Response {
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
    for info in &mut sessions {
        attach_running(info, &state);
    }
    let running = state.registry.running_ids();
    no_store_json(json!({
        "sessions": sessions,
        "sessionListVersion": state.index.version(),
        "runningSessionIds": running,
        "awaitingInputSessionIds": [],
        "completionNotificationSuppressedSessionIds": [],
        "subagentsActiveSessionIds": [],
        "sessionUiStateRevision": 0,
    }))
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
    AxumPath(id): AxumPath<String>,
    Query(query): Query<SessionQuery>,
) -> Response {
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
                object.insert("model".into(), json!(settings.model));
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

#[derive(Debug, Deserialize)]
struct RenameBody {
    name: String,
}

async fn rename_session(
    State(state): State<ChatApiState>,
    AxumPath(id): AxumPath<String>,
    Json(body): Json<RenameBody>,
) -> Response {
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

async fn delete_session(
    State(state): State<ChatApiState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    let Some(path) = resolve_path(&state, &id) else {
        return runtime_not_found("Session not found");
    };
    state.registry.remove(&id);
    let config = state.session_config.clone();
    let state_clone = state.clone();
    let result = tokio::task::spawn_blocking(move || -> anyhow::Result<Vec<String>> {
        let mut files = vec![path.clone()];
        // Find direct/indirect child sessions by header.parentSession.
        let mut changed = true;
        let mut all_known: Vec<PathBuf> = crate::sessions::index::session_files(&config.sessions_dir);
        while changed {
            changed = false;
            let targets: Vec<String> = files
                .iter()
                .filter_map(|path| crate::sessions::read_header(path).ok())
                .flat_map(|header| {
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
                        if targets.iter().any(|target| target == parent || target == parent.trim()) {
                            files.push(candidate.clone());
                            changed = true;
                        }
                    }
                }
            }
        }
        let mut deleted_ids = Vec::new();
        for file in &files {
            if let Ok(header) = crate::sessions::read_header(file) {
                deleted_ids.push(header.id.clone());
                state_clone.registry.remove(&header.id);
                let attachment_dir = crate::config::CONFIG
                    .chat_attachments_dir
                    .join(&header.id);
                if attachment_dir.exists() {
                    let _ = std::fs::remove_dir_all(&attachment_dir);
                }
            }
            let _ = std::fs::remove_file(file);
        }
        let _ = all_known;
        Ok(deleted_ids)
    })
    .await;
    match result {
        Ok(Ok(deleted_ids)) => {
            state.index.clear();
            no_store_json(json!({
                "ok": true,
                "deleted": !deleted_ids.is_empty(),
                "deletedSessionIds": deleted_ids,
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
    AxumPath(id): AxumPath<String>,
    Query(query): Query<EntriesQuery>,
) -> Response {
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
    AxumPath(id): AxumPath<String>,
    Query(query): Query<ContextQuery>,
) -> Response {
    let Some(path) = resolve_path(&state, &id) else {
        return runtime_not_found("Session not found");
    };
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
        Ok(json!({
            "context": context,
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
    AxumPath(id): AxumPath<String>,
    Query(query): Query<ArtifactsQuery>,
) -> Response {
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
    AxumPath(id): AxumPath<String>,
) -> Response {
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

async fn entry_media(
    State(state): State<ChatApiState>,
    AxumPath((id, target_entry_id, index)): AxumPath<(String, String, usize)>,
) -> Response {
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
            "message": {"role": "assistant", "content": [{"type": "text", "text": "hi"}], "timestamp": 2}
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
}
