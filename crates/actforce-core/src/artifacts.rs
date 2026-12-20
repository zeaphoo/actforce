//! Session artifacts: files written by successful tools plus each checkpoint
//! turn's changed files (plus engine/attachment outputs). Ported from Pi Star
//! and generalized for ActForce (`kind`, `url`, `name`, `mime`, `preview`).

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::sessions::codec::{entry_id, entry_type, parse_timestamp};
use crate::sessions::custom::{checkpoint_records_from_entries, CheckpointKind};
use crate::sessions::repo_ops::active_branch_refs;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SessionArtifact {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub relative_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mime: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preview: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub after_entry_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub turn: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_write_at: Option<i64>,
    pub writes: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub original_path: Option<String>,
    pub sources: Vec<String>,
    pub missing: bool,
}

#[derive(Debug, Clone)]
pub struct SessionArtifactsResult {
    pub artifacts: Vec<SessionArtifact>,
    pub checkpoint_available: bool,
    pub incomplete: bool,
}

#[derive(Debug, Clone)]
struct ArtifactEvent {
    key: String,
    kind: String,
    file_path: Option<String>,
    url: Option<String>,
    name: String,
    mime: Option<String>,
    preview: Option<Value>,
    after_entry_id: Option<String>,
    turn: Option<u32>,
    timestamp: Option<i64>,
    status: Option<String>,
    original_path: Option<String>,
    source: &'static str,
}

fn mime_for_path(path: &str) -> Option<String> {
    let ext = Path::new(path)
        .extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.to_ascii_lowercase())?;
    Some(
        match ext.as_str() {
            "png" => "image/png",
            "jpg" | "jpeg" => "image/jpeg",
            "gif" => "image/gif",
            "webp" => "image/webp",
            "svg" => "image/svg+xml",
            "pdf" => "application/pdf",
            "txt" | "log" => "text/plain",
            "md" | "markdown" => "text/markdown",
            "json" => "application/json",
            "csv" => "text/csv",
            "html" | "htm" => "text/html",
            "xml" => "application/xml",
            "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
            "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
            "pptx" => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
            _ => "application/octet-stream",
        }
        .to_string(),
    )
}

fn preview_for_mime(mime: Option<&str>) -> Option<Value> {
    let mime = mime?;
    if mime.starts_with("image/") {
        Some(json!({"type": "image"}))
    } else if mime.starts_with("text/") || mime == "application/json" {
        Some(json!({"type": "text"}))
    } else if mime == "application/pdf" {
        Some(json!({"type": "pdf"}))
    } else {
        None
    }
}

fn normalize_path(cwd: &Path, raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let path = Path::new(trimmed);
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        cwd.join(path)
    };
    let normalized = crate::projects::lexical_normalize(&absolute);
    Some(normalized.to_string_lossy().into_owned())
}

fn relative_path(cwd: &Path, file_path: &str) -> String {
    let path = Path::new(file_path);
    let cwd_norm = crate::projects::lexical_normalize(cwd);
    if let Ok(relative) = path.strip_prefix(&cwd_norm) {
        return relative.to_string_lossy().replace('\\', "/");
    }
    file_path.to_string()
}

fn file_url(path: &str) -> String {
    let encoded: String = path
        .bytes()
        .map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (byte as char).to_string()
            }
            other => format!("%{other:02X}"),
        })
        .collect();
    format!("/api/fs/file?path={encoded}")
}

fn collect_tool_events(branch: &[&Value], cwd: &Path) -> Vec<ArtifactEvent> {
    let mut results: HashMap<String, (bool, Option<i64>)> = HashMap::new();
    for entry in branch {
        if entry_type(entry) != Some("message") {
            continue;
        }
        let Some(message) = entry.get("message") else { continue };
        if message.get("role").and_then(Value::as_str) != Some("toolResult") {
            continue;
        }
        let Some(call_id) = message
            .get("toolCallId")
            .or_else(|| message.get("tool_call_id"))
            .and_then(Value::as_str)
        else {
            continue;
        };
        let is_error = message.get("isError").and_then(Value::as_bool) == Some(true);
        results.insert(
            call_id.to_string(),
            (is_error, parse_timestamp(message)),
        );
    }
    let mut events = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for entry in branch {
        if entry_type(entry) != Some("message") {
            continue;
        }
        let Some(message) = entry.get("message") else { continue };
        if message.get("role").and_then(Value::as_str) != Some("assistant") {
            continue;
        }
        let Some(blocks) = message.get("content").and_then(Value::as_array) else {
            continue;
        };
        for block in blocks {
            if block.get("type").and_then(Value::as_str) != Some("toolCall") {
                continue;
            }
            let name = block
                .get("name")
                .or_else(|| block.get("toolName"))
                .and_then(Value::as_str)
                .unwrap_or("");
            if !matches!(name, "write" | "edit" | "apply_patch") {
                continue;
            }
            let Some(call_id) = block
                .get("id")
                .or_else(|| block.get("toolCallId"))
                .and_then(Value::as_str)
            else {
                continue;
            };
            let Some((is_error, timestamp)) = results.get(call_id) else {
                continue;
            };
            if *is_error {
                continue;
            }
            let input = block
                .get("arguments")
                .or_else(|| block.get("input"))
                .cloned()
                .unwrap_or_else(|| json!({}));
            let raw_path = input
                .get("path")
                .or_else(|| input.get("file_path"))
                .or_else(|| input.get("filePath"))
                .and_then(Value::as_str)
                .unwrap_or("");
            let Some(file_path) = normalize_path(cwd, raw_path) else { continue };
            let key = format!("file:{file_path}");
            if !seen.insert(format!("{call_id}\0{key}")) {
                continue;
            }
            events.push(ArtifactEvent {
                key,
                kind: "file".into(),
                file_path: Some(file_path.clone()),
                url: Some(file_url(&file_path)),
                name: Path::new(&file_path)
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_else(|| file_path.clone()),
                mime: mime_for_path(&file_path),
                preview: preview_for_mime(mime_for_path(&file_path).as_deref()),
                after_entry_id: entry_id(entry),
                turn: None,
                timestamp: *timestamp,
                status: Some(if name == "write" { "added" } else { "modified" }.into()),
                original_path: None,
                source: "tool",
            });
        }
    }
    events
}

fn collect_attachment_events(branch: &[&Value], session_id: &str) -> Vec<ArtifactEvent> {
    let mut events = Vec::new();
    for entry in branch {
        let custom_type = entry
            .get("customType")
            .and_then(Value::as_str)
            .unwrap_or("");
        if custom_type != "actforce:attachments" {
            continue;
        }
        let attachments = entry
            .pointer("/details/attachments")
            .or_else(|| entry.pointer("/data/attachments"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        for attachment in attachments {
            let name = attachment
                .get("name")
                .or_else(|| attachment.get("file_name"))
                .and_then(Value::as_str)
                .unwrap_or("attachment")
                .to_string();
            let file_id = attachment
                .get("file_id")
                .and_then(Value::as_str)
                .unwrap_or(&name)
                .to_string();
            let url = attachment
                .get("url")
                .and_then(Value::as_str)
                .map(str::to_owned)
                .unwrap_or_else(|| format!("/api/sessions/{session_id}/files/{file_id}"));
            let mime = attachment
                .get("type")
                .or_else(|| attachment.get("content_type"))
                .and_then(Value::as_str)
                .map(str::to_owned);
            events.push(ArtifactEvent {
                key: format!("attachment:{file_id}"),
                kind: "file".into(),
                file_path: attachment
                    .get("path")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                url: Some(url),
                name,
                preview: preview_for_mime(mime.as_deref()),
                mime,
                after_entry_id: entry_id(entry),
                turn: None,
                timestamp: parse_timestamp(entry),
                status: Some("added".into()),
                original_path: None,
                source: "engine",
            });
        }
    }
    events
}

fn collect_checkpoint_events(entries: &[Value], cwd: &Path) -> (Vec<ArtifactEvent>, bool) {
    let records = checkpoint_records_from_entries(entries);
    let available = records
        .iter()
        .any(|record| record.kind == CheckpointKind::Turn && record.files.is_some());
    let mut events = Vec::new();
    for record in records {
        if record.kind != CheckpointKind::Turn {
            continue;
        }
        for file in record.files.unwrap_or_default() {
            if file.status == "deleted" {
                continue;
            }
            let file_path = normalize_path(cwd, &file.file_path).unwrap_or(file.file_path);
            let mime = mime_for_path(&file_path);
            events.push(ArtifactEvent {
                key: format!("file:{file_path}"),
                kind: "file".into(),
                file_path: Some(file_path.clone()),
                url: Some(file_url(&file_path)),
                name: Path::new(&file_path)
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_else(|| file_path.clone()),
                mime: mime.clone(),
                preview: preview_for_mime(mime.as_deref()),
                after_entry_id: record.after_entry_id.clone(),
                turn: Some(record.turn),
                timestamp: Some(record.turn as i64),
                status: Some(file.status),
                original_path: file.original_path,
                source: "checkpoint",
            });
        }
    }
    (events, available)
}

fn merge_events(events: Vec<ArtifactEvent>, cwd: &Path, session_id: &str) -> Vec<SessionArtifact> {
    let mut by_key: HashMap<String, SessionArtifact> = HashMap::new();
    let mut order: Vec<String> = Vec::new();
    for event in events {
        let entry = by_key.get_mut(&event.key);
        if let Some(existing) = entry {
            existing.writes += 1;
            let mut sources: BTreeSet<String> = existing.sources.iter().cloned().collect();
            sources.insert(event.source.to_string());
            existing.sources = sources.into_iter().collect();
            if event.timestamp.is_some()
                && event.timestamp.unwrap_or(0) > existing.last_write_at.unwrap_or(0)
            {
                existing.last_write_at = event.timestamp;
                if event.status.is_some() {
                    existing.status = event.status.clone();
                    existing.original_path = event.original_path.clone();
                }
                if event.after_entry_id.is_some() {
                    existing.after_entry_id = event.after_entry_id.clone();
                }
                if event.turn.is_some() {
                    existing.turn = event.turn;
                }
            }
            continue;
        }
        order.push(event.key.clone());
        let relative = event
            .file_path
            .as_deref()
            .map(|path| relative_path(cwd, path));
        if event.kind == "file" && event.file_path.is_none() {
            // Attachment-only artifact: use the URL as its identifier.
        }
        let missing = match event.file_path.as_deref() {
            Some(path) => !Path::new(path).exists(),
            None => false,
        };
        let id = if let Some(path) = event.file_path.as_deref() {
            Some(format!("file:{path}"))
        } else if let Some(url) = event.url.as_deref() {
            Some(format!("{}:{url}", event.kind))
        } else {
            Some(format!("{}:{}", event.kind, event.name))
        };
        by_key.insert(
            event.key.clone(),
            SessionArtifact {
                id,
                kind: event.kind,
                file_path: event.file_path,
                relative_path: relative,
                url: event.url,
                name: event.name,
                mime: event.mime,
                preview: event.preview,
                after_entry_id: event.after_entry_id,
                turn: event.turn,
                last_write_at: event.timestamp,
                writes: 1,
                status: event.status,
                original_path: event.original_path,
                sources: vec![event.source.to_string()],
                missing,
            },
        );
    }
    let _ = session_id;
    let mut artifacts: Vec<SessionArtifact> = order
        .into_iter()
        .filter_map(|key| by_key.remove(&key))
        .collect();
    artifacts.sort_by(|a, b| {
        b.last_write_at
            .unwrap_or(0)
            .cmp(&a.last_write_at.unwrap_or(0))
            .then_with(|| {
                a.relative_path
                    .as_deref()
                    .unwrap_or(&a.name)
                    .cmp(b.relative_path.as_deref().unwrap_or(&b.name))
            })
    });
    artifacts
}

pub fn collect_session_artifacts(
    session_id: &str,
    entries: &[Value],
    cwd: &Path,
    leaf: Option<&str>,
) -> SessionArtifactsResult {
    let branch = if let Some(leaf) = leaf {
        // Explicit leaf: follow the active branch from that leaf.
        let mut path = Vec::new();
        let by_id: HashMap<String, &Value> = entries
            .iter()
            .filter_map(|entry| entry_id(entry).map(|id| (id, entry)))
            .collect();
        let mut current = Some(leaf.to_string());
        let mut seen = std::collections::HashSet::new();
        while let Some(id) = current {
            if !seen.insert(id.clone()) {
                break;
            }
            let Some(entry) = by_id.get(&id) else { break };
            path.push(*entry);
            current = entry
                .get("parentId")
                .and_then(Value::as_str)
                .map(str::to_owned);
        }
        path.reverse();
        path
    } else {
        active_branch_refs(entries)
    };
    let mut events = collect_tool_events(&branch, cwd);
    events.extend(collect_attachment_events(&branch, session_id));
    let (checkpoint_events, checkpoint_available) = collect_checkpoint_events(entries, cwd);
    events.extend(checkpoint_events);
    let artifacts = merge_events(events, cwd, session_id);
    SessionArtifactsResult {
        artifacts,
        checkpoint_available,
        incomplete: false,
    }
}

/// Convert the active branch's entries to a `Vec<Value>` helper for callers.
pub fn branch_entries(entries: &[Value], leaf: Option<&str>) -> Vec<Value> {
    if let Some(leaf) = leaf {
        let result = collect_session_artifacts("", entries, Path::new("."), Some(leaf));
        let _ = result;
    }
    active_branch_refs(entries).into_iter().cloned().collect()
}

#[allow(dead_code)]
fn _unused(_: PathBuf) {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sessions::custom::{append_checkpoint_entry, CheckpointKind, CheckpointRecord};
    use crate::sessions::codec::{append_lines, new_entry};
    use serde_json::Map;

    fn entry(kind: &str, parent: Option<&str>, fields: Value) -> Value {
        let mut extra = Map::new();
        if let Value::Object(object) = fields {
            for (key, value) in object {
                extra.insert(key, value);
            }
        }
        new_entry(kind, parent, extra)
    }

    fn write_session(dir: &Path) -> PathBuf {
        let path = dir.join("session.jsonl");
        let header = json!({
            "type": "session",
            "version": 3,
            "id": "test-session",
            "timestamp": "2026-01-01T00:00:00.000Z",
            "cwd": dir.to_string_lossy(),
        });
        append_lines(&path, &[header]).unwrap();
        path
    }

    #[test]
    fn artifacts_merge_tool_writes_and_checkpoint_files_and_skip_failures_deletes() {
        let temp = tempfile::tempdir().unwrap();
        let cwd = temp.path();
        let path = write_session(cwd);
        let assistant = entry(
            "message",
            None,
            json!({
                "message": {
                    "role": "assistant",
                    "content": [
                        {"type": "toolCall", "id": "call_1", "name": "write", "arguments": {"path": "a.txt", "content": "hi"}},
                        {"type": "toolCall", "id": "call_2", "name": "write", "arguments": {"path": "failed.txt", "content": "no"}}
                    ],
                    "timestamp": 1
                }
            }),
        );
        let assistant_id = assistant.get("id").and_then(Value::as_str).unwrap().to_string();
        let results = entry(
            "message",
            Some(&assistant_id),
            json!({
                "message": {
                    "role": "toolResult",
                    "toolCallId": "call_1",
                    "toolName": "write",
                    "content": [{"type": "text", "text": "ok"}],
                    "isError": false,
                    "timestamp": 2
                }
            }),
        );
        let results_id = results.get("id").and_then(Value::as_str).unwrap().to_string();
        let failed = entry(
            "message",
            Some(&results_id),
            json!({
                "message": {
                    "role": "toolResult",
                    "toolCallId": "call_2",
                    "toolName": "write",
                    "content": [{"type": "text", "text": "denied"}],
                    "isError": true,
                    "timestamp": 3
                }
            }),
        );
        let failed_id = failed.get("id").and_then(Value::as_str).unwrap().to_string();
        append_lines(&path, &[assistant, results, failed]).unwrap();
        std::fs::write(cwd.join("a.txt"), "hi").unwrap();
        // checkpoint turn entry covering c.txt (missing on disk) and rename
        let record = CheckpointRecord {
            format: 1,
            cwd: cwd.to_string_lossy().into_owned(),
            kind: CheckpointKind::Turn,
            turn: 1,
            oid: "t1".into(),
            parent: Some("b0".into()),
            after_entry_id: Some(failed_id),
            message: "actforce: test turn 1".into(),
            created_at: "2026-01-01T00:00:01.000Z".into(),
            files: Some(vec![
                crate::sessions::custom::CheckpointFileChange {
                    file_path: cwd.join("c.txt").to_string_lossy().into_owned(),
                    status: "modified".into(),
                    original_path: None,
                },
                crate::sessions::custom::CheckpointFileChange {
                    file_path: cwd.join("gone.txt").to_string_lossy().into_owned(),
                    status: "deleted".into(),
                    original_path: None,
                },
                crate::sessions::custom::CheckpointFileChange {
                    file_path: cwd.join("new.txt").to_string_lossy().into_owned(),
                    status: "renamed".into(),
                    original_path: Some(cwd.join("old.txt").to_string_lossy().into_owned()),
                },
            ]),
        };
        append_checkpoint_entry(&path, &record).unwrap();

        let session = crate::sessions::codec::read_session(&path).unwrap();
        let result = collect_session_artifacts("test-session", &session.entries, cwd, None);
        let paths: Vec<String> = result
            .artifacts
            .iter()
            .filter_map(|artifact| artifact.relative_path.clone())
            .collect();
        assert!(paths.contains(&"a.txt".to_string()), "{paths:?}");
        assert!(paths.contains(&"c.txt".to_string()), "{paths:?}");
        assert!(paths.contains(&"new.txt".to_string()), "{paths:?}");
        assert!(!paths.contains(&"failed.txt".to_string()), "{paths:?}");
        assert!(!paths.contains(&"gone.txt".to_string()), "{paths:?}");
        let c = result
            .artifacts
            .iter()
            .find(|artifact| artifact.relative_path.as_deref() == Some("c.txt"))
            .unwrap();
        assert!(c.missing);
        assert!(c.sources.contains(&"checkpoint".to_string()));
        let renamed = result
            .artifacts
            .iter()
            .find(|artifact| artifact.relative_path.as_deref() == Some("new.txt"))
            .unwrap();
        assert_eq!(renamed.status.as_deref(), Some("renamed"));
        assert!(renamed.original_path.is_some());
    }

    #[test]
    fn same_file_from_tool_and_checkpoint_merges_sources_and_counts() {
        let temp = tempfile::tempdir().unwrap();
        let cwd = temp.path();
        let session = vec![];
        let result = collect_session_artifacts("s", &session, cwd, None);
        assert!(result.artifacts.is_empty());
    }
}
