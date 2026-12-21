//! Fork / clone session files into a new v3 JSONL file.
//!
//! The source file remains untouched. The forked header points at the source
//! file via `parentSession`; branch mode copies only the root→entry path while
//! tree mode copies every entry (including other branches).

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use chrono::{SecondsFormat, Utc};
use serde_json::{json, Value};

use crate::sessions::codec::{
    append_lines, entry_id, entry_parent_id, ms_to_iso, read_session,
};
use crate::sessions::repo_ops::{session_dir_for_cwd, session_title, SessionFile};
use crate::sessions::SessionConfig;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ForkMode {
    Branch,
    Tree,
}

impl ForkMode {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim() {
            "" | "branch" => Some(Self::Branch),
            "tree" => Some(Self::Tree),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct ForkParams {
    pub mode: ForkMode,
    pub entry_id: Option<String>,
    pub title: Option<String>,
    pub cwd: Option<String>,
}

impl Default for ForkMode {
    fn default() -> Self {
        Self::Branch
    }
}

#[derive(Debug, Clone)]
pub struct ForkOutcome {
    pub session_id: String,
    pub file_path: PathBuf,
    pub cwd: String,
    pub title: Option<String>,
    pub parent_session_id: String,
}

#[derive(Debug, Clone)]
pub struct ForkError {
    pub status: u16,
    pub code: &'static str,
    pub message: String,
}

impl ForkError {
    fn new(status: u16, code: &'static str, message: impl Into<String>) -> Self {
        Self {
            status,
            code,
            message: message.into(),
        }
    }

    fn invalid_argument(message: impl Into<String>) -> Self {
        Self::new(400, "invalid_argument", message)
    }

    fn entry_not_found(message: impl Into<String>) -> Self {
        Self::new(404, "entry_not_found", message)
    }

    fn storage(message: impl Into<String>) -> Self {
        Self::new(500, "internal_error", message)
    }
}

fn branch_path(entries: &[Value], target_id: &str) -> Result<Vec<Value>, ForkError> {
    let by_id: HashMap<&str, &Value> = entries
        .iter()
        .filter_map(|entry| {
            entry
                .get("id")
                .and_then(Value::as_str)
                .map(|id| (id, entry))
        })
        .collect();
    if !by_id.contains_key(target_id) {
        return Err(ForkError::entry_not_found(format!(
            "Fork entry not found: {target_id}"
        )));
    }
    let mut path = Vec::new();
    let mut seen = HashSet::new();
    let mut current = Some(target_id.to_string());
    while let Some(id) = current {
        let Some(entry) = by_id.get(id.as_str()) else {
            // Orphan parent: stop at the last valid entry on the chain.
            break;
        };
        if !seen.insert(id.clone()) {
            break;
        }
        path.push((*entry).clone());
        current = entry_parent_id(entry);
    }
    path.reverse();
    Ok(path)
}

fn fork_title(session: &SessionFile, explicit: Option<&str>) -> Option<String> {
    if let Some(title) = explicit.map(str::trim).filter(|title| !title.is_empty()) {
        return Some(title.to_string());
    }
    let source = session
        .name()
        .map(|name| name.trim().to_string())
        .filter(|name| !name.is_empty())
        .or_else(|| {
            let first = session.first_user_text();
            let trimmed = first.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.chars().take(60).collect::<String>())
            }
        });
    Some(match source {
        Some(base) => format!("{base} (fork)"),
        None => "Fork".to_string(),
    })
}

fn selected_entries(session: &SessionFile, params: &ForkParams) -> Result<Vec<Value>, ForkError> {
    let explicit_entry = params
        .entry_id
        .as_deref()
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .map(str::to_owned);
    if params.entry_id.is_some() && explicit_entry.is_none() {
        return Err(ForkError::invalid_argument("entryId must not be empty"));
    }
    // Validate an explicit entry id in both modes so bad requests fail clearly.
    if let Some(target_id) = &explicit_entry {
        if !session
            .entries
            .iter()
            .any(|entry| entry_id(entry).as_deref() == Some(target_id.as_str()))
        {
            return Err(ForkError::entry_not_found(format!(
                "Fork entry not found: {target_id}"
            )));
        }
    }
    match params.mode {
        ForkMode::Tree => Ok(session.entries.clone()),
        ForkMode::Branch => {
            let target = explicit_entry
                .or_else(|| session.leaf_id())
                .ok_or_else(|| ForkError::invalid_argument("session has no entries to fork"))?;
            branch_path(&session.entries, &target)
        }
    }
}

fn resolve_target_cwd(session: &SessionFile, requested: Option<&str>) -> Result<String, ForkError> {
    let Some(requested) = requested.map(str::trim).filter(|cwd| !cwd.is_empty()) else {
        let cwd = session.header.cwd.trim();
        if cwd.is_empty() {
            return Err(ForkError::new(400, "invalid_cwd", "session has no cwd"));
        }
        return Ok(session.header.cwd.clone());
    };
    crate::projects::validate_project_root(requested)
        .map_err(|error| ForkError::new(400, "invalid_cwd", format!("{error}")))
}

pub fn fork_session_file(
    config: &SessionConfig,
    source_path: &Path,
    params: &ForkParams,
) -> Result<ForkOutcome, ForkError> {
    let session = read_session(source_path).map_err(|error| ForkError::storage(error.to_string()))?;
    let selected = selected_entries(&session, params)?;
    let target_cwd = resolve_target_cwd(&session, params.cwd.as_deref())?;
    let cwd_path = PathBuf::from(&target_cwd);
    let title = fork_title(&session, params.title.as_deref());
    let id = uuid::Uuid::now_v7().to_string();
    let now = Utc::now();
    let stamp = now
        .format("%Y-%m-%dT%H-%M-%S%.3fZ")
        .to_string()
        .replace('.', "-");
    let dir = session_dir_for_cwd(config, &cwd_path);
    fs::create_dir_all(&dir).map_err(|error| ForkError::storage(error.to_string()))?;
    let path = dir.join(format!("{stamp}_{id}.jsonl"));
    let mut header = json!({
        "type": "session",
        "version": 3,
        "id": id,
        "timestamp": ms_to_iso(now.timestamp_millis()),
        "cwd": target_cwd,
    });
    header["parentSession"] = Value::String(source_path.to_string_lossy().into_owned());
    let mut lines = Vec::with_capacity(selected.len() + 2);
    lines.push(header);
    lines.extend(selected.iter().cloned());
    if let Some(title) = title.as_deref() {
        let parent = selected.iter().rev().find_map(entry_id);
        let mut entry = serde_json::Map::new();
        entry.insert("type".into(), Value::String("session_info".into()));
        entry.insert("id".into(), Value::String(uuid::Uuid::new_v4().simple().to_string().chars().take(8).collect()));
        entry.insert(
            "parentId".into(),
            parent.map(Value::String).unwrap_or(Value::Null),
        );
        entry.insert(
            "timestamp".into(),
            Value::String(Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)),
        );
        entry.insert("name".into(), Value::String(title.to_string()));
        lines.push(Value::Object(entry));
    }
    let mut body = String::new();
    for line in &lines {
        let encoded = serde_json::to_string(line)
            .map_err(|error| ForkError::storage(error.to_string()))?;
        body.push_str(&encoded);
        body.push('\n');
    }
    fs::write(&path, body).map_err(|error| ForkError::storage(error.to_string()))?;
    let parent_session_id = session.header.id.clone();
    Ok(ForkOutcome {
        session_id: id,
        file_path: path,
        cwd: target_cwd,
        title: title.or_else(|| session_title(&session.entries)),
        parent_session_id,
    })
}

/// Append an `session_info` rename entry to an existing fork (used by callers
/// that want to rename after the file has been written).
pub fn append_fork_title(path: &Path, title: &str) -> Result<(), ForkError> {
    let session = read_session(path).map_err(|error| ForkError::storage(error.to_string()))?;
    let parent = session.leaf_id();
    let entry = json!({
        "type": "session_info",
        "id": uuid::Uuid::new_v4().simple().to_string().chars().take(8).collect::<String>(),
        "parentId": parent,
        "timestamp": Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true),
        "name": title,
    });
    append_lines(path, &[entry]).map_err(|error| ForkError::storage(error.to_string()))
}
