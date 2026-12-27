//! Session file reads, tree/branch operations, settings, stats and mutation
//! helpers operating on the raw pi v3 JSONL shape.

use std::collections::HashMap;
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::sessions::codec::{
    append_lines, entry_id, entry_parent_id, entry_type, format_time, message_text, ms_to_iso,
    new_entry, parse_iso_ms, parse_timestamp, read_header, read_session, short_id,
};
use crate::sessions::custom::{
    self, is_process_type, is_subagent_meta_type, is_subagent_notification_type,
    is_subagent_result_type, is_subagent_status_type, is_tool_selection_type, normalize_subagent_status,
    ToolSelection, PROCESS_CUSTOM_TYPE,
};
use crate::sessions::index::ProjectRef;
use crate::sessions::{encode_cwd, SessionConfig};

pub const DEFAULT_NO_MESSAGES: &str = "(no messages)";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum SessionRelation {
    Fork {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        origin_session_id: Option<String>,
    },
    Subagent {
        parent_session_id: String,
        profile: String,
        description: String,
        status: String,
    },
}

fn default_backend_string() -> String {
    "quickpi".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SessionInfo {
    pub path: String,
    pub id: String,
    pub cwd: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub created: String,
    pub modified: String,
    pub message_count: usize,
    pub first_message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub details_pending: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relation: Option<SessionRelation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_root: Option<String>,
    #[serde(default = "default_backend_string")]
    pub backend: String,
    #[serde(default)]
    pub running: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subagent_status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<ContextModel>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking_level: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_selection: Option<ToolSelection>,
    /// Role marker for hidden AutonomyAgent role sessions (interaction /
    /// thinking / execution). These remain readable by id for the work-channel
    /// execution viewer but are not ordinary sidebar conversations.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub autonomy_role: Option<String>,
}

impl SessionInfo {
    pub fn clear_project(&mut self) {
        self.project_id = None;
        self.project_name = None;
        self.project_root = None;
    }

    pub fn attach_project(&mut self, projects: &[ProjectRef]) {
        self.clear_project();
        if let Some(project) = projects.iter().find(|project| {
            crate::sessions::index::same_project_root(&self.cwd, &project.root_dir)
        }) {
            self.project_id = Some(project.id.clone());
            self.project_name = Some(project.name.clone());
            self.project_root = Some(project.root_dir.clone());
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ContextModel {
    pub provider: String,
    pub model_id: String,
}

pub type ModelRef = ContextModel;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SessionSettings {
    pub thinking_level: String,
    pub model: Option<ContextModel>,
    pub tool_selection: Option<ToolSelection>,
    pub backend: String,
    pub auto_compaction: bool,
    pub name: Option<String>,
    pub title: Option<String>,
}

impl Default for SessionSettings {
    fn default() -> Self {
        Self {
            thinking_level: "off".to_string(),
            model: None,
            tool_selection: None,
            backend: "quickpi".to_string(),
            auto_compaction: true,
            name: None,
            title: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionContext {
    pub messages: Vec<Value>,
    pub entry_ids: Vec<String>,
    pub oldest_entry_id: Option<String>,
    pub has_more: bool,
    pub turns_before: usize,
    pub thinking_level: String,
    pub model: Option<ContextModel>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct TokenStats {
    pub input: f64,
    pub output: f64,
    pub cache_read: f64,
    pub cache_write: f64,
    pub total: f64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SessionStats {
    pub user_messages: usize,
    pub assistant_messages: usize,
    pub tool_calls: usize,
    pub tool_results: usize,
    pub total_messages: usize,
    pub tokens: TokenStats,
    pub cost: f64,
}

/// Fallback context window used when the active model does not declare one.
pub const DEFAULT_CONTEXT_WINDOW: u64 = 32768;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContextUsage {
    pub tokens: u64,
    pub context_window: u64,
    pub percent: f64,
}

fn usage_number(usage: &Value, keys: &[&str]) -> f64 {
    for key in keys {
        if let Some(value) = usage.get(*key) {
            if let Some(number) = value.as_f64() {
                return number.max(0.0);
            }
            if let Some(text) = value.as_str() {
                if let Ok(number) = text.parse::<f64>() {
                    return number.max(0.0);
                }
            }
        }
    }
    0.0
}

fn context_tokens_from_usage(usage: &Value) -> u64 {
    let total = usage_number(usage, &["totalTokens", "total_tokens", "total"]);
    if total > 0.0 {
        return total.round() as u64;
    }
    let sum = usage_number(usage, &["input"])
        + usage_number(usage, &["output"])
        + usage_number(usage, &["cacheRead", "cache_read"])
        + usage_number(usage, &["cacheWrite", "cache_write"]);
    sum.round() as u64
}

/// Compute context usage from the last assistant message usage on the active
/// branch. Falls back to a sane default context window when the model does not
/// expose one.
pub fn compute_context_usage(
    entries: &[Value],
    leaf_id: Option<&str>,
    context_window: Option<u64>,
) -> ContextUsage {
    let context_window = context_window.filter(|value| *value > 0).unwrap_or(DEFAULT_CONTEXT_WINDOW);
    let branch: Vec<&Value> = if leaf_id.is_some() {
        walk_branch_from_leaf(entries, leaf_id)
    } else {
        entries.iter().collect()
    };
    let mut tokens = 0u64;
    for entry in branch.into_iter().rev() {
        if entry_type(entry) != Some("message") {
            continue;
        }
        if entry.pointer("/message/role").and_then(Value::as_str) != Some("assistant") {
            continue;
        }
        let stop = entry
            .pointer("/message/stopReason")
            .or_else(|| entry.pointer("/message/stop_reason"))
            .and_then(Value::as_str);
        if matches!(stop, Some("aborted" | "error")) {
            continue;
        }
        let Some(usage) = entry.pointer("/message/usage") else {
            continue;
        };
        let candidate = context_tokens_from_usage(usage);
        if candidate > 0 {
            tokens = candidate;
            break;
        }
    }
    let percent = (tokens as f64 / context_window as f64) * 100.0;
    ContextUsage {
        tokens,
        context_window,
        percent,
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TreeNode {
    pub entry: Value,
    pub children: Vec<TreeNode>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub compressed_entry_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch_preview: Option<BranchPreview>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BranchPreview {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    pub text: String,
}

#[derive(Debug, Clone)]
pub struct SessionFile {
    pub path: PathBuf,
    pub header: crate::sessions::codec::SessionHeader,
    pub entries: Vec<Value>,
    /// Resolved active leaf, honoring persisted `leaf_pointer` lines.
    pub leaf_id_value: Option<String>,
}

impl SessionFile {
    pub fn id(&self) -> &str {
        &self.header.id
    }

    pub fn cwd(&self) -> &str {
        &self.header.cwd
    }

    pub fn name(&self) -> Option<String> {
        session_title(&self.entries)
    }

    pub fn leaf_id(&self) -> Option<String> {
        self.leaf_id_value
            .clone()
            .or_else(|| self.entries.last().and_then(entry_id))
    }

    pub fn set_leaf_id(&mut self, leaf_id: Option<String>) {
        self.leaf_id_value = leaf_id;
    }

    pub fn first_user_text(&self) -> String {
        self.entries
            .iter()
            .find(|entry| {
                entry_type(entry) == Some("message")
                    && entry.pointer("/message/role").and_then(Value::as_str) == Some("user")
            })
            .map(message_text)
            .unwrap_or_default()
    }

    pub fn has_user_entry(&self) -> bool {
        self.entries.iter().any(|entry| {
            entry_type(entry) == Some("message")
                && entry.pointer("/message/role").and_then(Value::as_str) == Some("user")
        })
    }

    pub fn message_count(&self) -> usize {
        self.entries
            .iter()
            .filter(|entry| entry_type(entry) == Some("message"))
            .count()
    }

    pub fn info(&self) -> SessionInfo {
        let modified = fs::metadata(&self.path)
            .and_then(|m| m.modified())
            .ok()
            .map(format_time)
            .unwrap_or_else(|| self.header.timestamp.clone());
        let leaf = self.leaf_id();
        let settings = resolve_session_settings(&self.entries, leaf.as_deref());
        let (parent_session_id, relation, subagent_status) =
            relation_from_entries(&self.header, &self.entries);
        let first = self.first_user_text();
        let has_user_entry = self.has_user_entry();
        let autonomy_role = autonomy_role_from_entries(&self.entries);
        SessionInfo {
            path: self.path.to_string_lossy().into_owned(),
            id: self.header.id.clone(),
            cwd: self.header.cwd.clone(),
            name: self.name(),
            created: self.header.timestamp.clone(),
            modified,
            message_count: self.message_count(),
            first_message: if first.is_empty() {
                DEFAULT_NO_MESSAGES.to_string()
            } else {
                first
            },
            details_pending: if has_user_entry { None } else { Some(true) },
            parent_session_id,
            relation,
            project_id: None,
            project_name: None,
            project_root: None,
            backend: settings.backend,
            running: false,
            subagent_status,
            model: settings.model,
            thinking_level: Some(settings.thinking_level),
            tool_selection: settings.tool_selection,
            autonomy_role,
        }
    }
}

pub fn entry_text(entry: &Value) -> String {
    message_text(entry)
}

pub fn session_dir_for_cwd(config: &SessionConfig, cwd: &Path) -> PathBuf {
    config.sessions_dir.join(encode_cwd(cwd))
}

pub fn create_session_file(config: &SessionConfig, cwd: &Path) -> Result<PathBuf> {
    create_session_file_with_parent(config, cwd, None)
}

pub fn create_session_file_with_parent(
    config: &SessionConfig,
    cwd: &Path,
    parent_session: Option<&Path>,
) -> Result<PathBuf> {
    let dir = session_dir_for_cwd(config, cwd);
    fs::create_dir_all(&dir)
        .with_context(|| format!("create the session folder {}", dir.display()))?;
    let id = uuid::Uuid::now_v7().to_string();
    let now = Utc::now();
    let stamp = now
        .format("%Y-%m-%dT%H-%M-%S%.3fZ")
        .to_string()
        .replace('.', "-");
    let file_name = format!("{stamp}_{id}.jsonl");
    let path = dir.join(file_name);
    let mut header = json!({
        "type": "session",
        "version": 3,
        "id": id,
        "timestamp": now.to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
        "cwd": cwd.to_string_lossy(),
    });
    if let Some(parent) = parent_session {
        header["parentSession"] = Value::String(parent.to_string_lossy().into_owned());
    }
    append_lines(&path, &[header])?;
    Ok(path)
}

pub fn resolve_session_path(config: &SessionConfig, id: &str) -> Option<PathBuf> {
    crate::sessions::resolve_session_path(config, id)
}

pub fn load_session(config: &SessionConfig, id: &str) -> Result<SessionFile> {
    let path = resolve_session_path(config, id)
        .ok_or_else(|| anyhow::anyhow!("Session not found: {id}"))?;
    read_session(&path)
}

// ---------------------------------------------------------------------------
// Streaming info reads (used by the index)
// ---------------------------------------------------------------------------

fn resolve_parent_session_id(parent: &str) -> String {
    let path = Path::new(parent);
    if path.is_file() {
        if let Ok(header) = read_header(path) {
            return header.id;
        }
    }
    if let Some(stem) = path.file_stem().and_then(|stem| stem.to_str()) {
        if let Some(suffix) = stem.rsplit('_').next() {
            if !suffix.is_empty() {
                return suffix.to_string();
            }
        }
        return stem.to_string();
    }
    parent.to_string()
}

struct SubagentAccumulator {
    saw_custom: bool,
    status: Option<String>,
    result_status: Option<String>,
    parent_session_id: Option<String>,
    profile: Option<String>,
    description: Option<String>,
}

impl SubagentAccumulator {
    fn new() -> Self {
        Self {
            saw_custom: false,
            status: None,
            result_status: None,
            parent_session_id: None,
            profile: None,
            description: None,
        }
    }

    fn observe(&mut self, entry: &Value) {
        if entry_type(entry) != Some("custom") {
            return;
        }
        let custom_type = entry.get("customType").and_then(Value::as_str);
        let data = entry.get("data");
        if is_subagent_status_type(custom_type) {
            self.saw_custom = true;
            if let Some(status) = data
                .and_then(|data| data.get("status"))
                .and_then(Value::as_str)
            {
                self.status = Some(status.to_string());
            }
            self.capture_relation_fields(data);
        } else if is_subagent_result_type(custom_type) {
            self.saw_custom = true;
            if let Some(status) = data
                .and_then(|data| data.get("status"))
                .and_then(Value::as_str)
            {
                if matches!(status, "completed" | "failed" | "aborted" | "interrupted") {
                    self.result_status = Some(status.to_string());
                }
            }
        } else if is_subagent_meta_type(custom_type) {
            self.saw_custom = true;
            self.capture_relation_fields(data);
        }
    }

    fn capture_relation_fields(&mut self, data: Option<&Value>) {
        let Some(data) = data else { return };
        if let Some(parent) = data.get("parentSessionId").and_then(Value::as_str) {
            if !parent.is_empty() {
                self.parent_session_id = Some(parent.to_string());
            }
        }
        if let Some(profile) = data.get("profile").and_then(Value::as_str) {
            self.profile = Some(profile.to_string());
        }
        if let Some(description) = data.get("description").and_then(Value::as_str) {
            self.description = Some(description.to_string());
        }
    }

    fn finish(
        self,
        header: &crate::sessions::codec::SessionHeader,
    ) -> (Option<String>, Option<SessionRelation>, Option<String>) {
        let header_parent_id = header
            .parent_session
            .as_deref()
            .map(resolve_parent_session_id);
        let parent_session_id = header_parent_id
            .clone()
            .or_else(|| self.parent_session_id.clone());

        if self.saw_custom {
            let raw_status = self
                .result_status
                .or(self.status)
                .unwrap_or_else(|| "completed".to_string());
            let status = normalize_subagent_status(&raw_status);
            let relation = SessionRelation::Subagent {
                parent_session_id: parent_session_id.clone().unwrap_or_default(),
                profile: self.profile.unwrap_or_default(),
                description: self.description.unwrap_or_default(),
                status: status.clone(),
            };
            (parent_session_id, Some(relation), Some(status))
        } else if header.parent_session.is_some() {
            (
                parent_session_id.clone(),
                Some(SessionRelation::Fork {
                    origin_session_id: parent_session_id.clone(),
                }),
                None,
            )
        } else {
            (None, None, None)
        }
    }
}

fn relation_from_entries(
    header: &crate::sessions::codec::SessionHeader,
    entries: &[Value],
) -> (Option<String>, Option<SessionRelation>, Option<String>) {
    let mut acc = SubagentAccumulator::new();
    for entry in entries {
        acc.observe(entry);
    }
    acc.finish(header)
}

pub fn session_title(entries: &[Value]) -> Option<String> {
    entries
        .iter()
        .rev()
        .find(|entry| entry_type(entry) == Some("session_info"))
        .and_then(|entry| entry.get("name"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
}

pub fn read_session_info(path: &Path) -> Option<SessionInfo> {
    let file = fs::File::open(path).ok()?;
    use std::io::{BufRead, BufReader};
    let mut reader = BufReader::new(file);
    let mut line = String::new();
    reader.read_line(&mut line).ok()?;
    let header: crate::sessions::codec::SessionHeader =
        serde_json::from_str(line.trim()).ok()?;
    if header.kind != "session" {
        return None;
    }

    let mut message_count = 0usize;
    let mut first_message: Option<String> = None;
    let mut name: Option<String> = None;
    let mut backend: Option<String> = None;
    let mut thinking_level: Option<String> = None;
    let mut model_change: Option<ContextModel> = None;
    let mut response_model: Option<ContextModel> = None;
    let mut tool_selection: Option<ToolSelection> = None;
    let mut autonomy_role: Option<String> = None;
    let mut subagent = SubagentAccumulator::new();

    for line in reader.lines() {
        let Ok(line) = line else {
            break;
        };
        if line.trim().is_empty() {
            continue;
        }
        let value: Value = match serde_json::from_str(&line) {
            Ok(value) => value,
            Err(error) => {
                tracing::warn!(path = %path.display(), %error, "skipping invalid session line");
                continue;
            }
        };
        if entry_type(&value) == Some("session") {
            continue;
        }
        match entry_type(&value) {
            Some("message") => {
                message_count += 1;
                if first_message.is_none()
                    && value.pointer("/message/role").and_then(Value::as_str) == Some("user")
                {
                    first_message = Some(message_text(&value));
                }
                if value.pointer("/message/role").and_then(Value::as_str) == Some("assistant") {
                    let provider = value.pointer("/message/provider").and_then(Value::as_str);
                    let model = value.pointer("/message/model").and_then(Value::as_str);
                    if let (Some(provider), Some(model)) = (provider, model) {
                        if !provider.is_empty() && !model.is_empty() {
                            response_model = Some(ContextModel {
                                provider: provider.to_string(),
                                model_id: model.to_string(),
                            });
                        }
                    }
                }
            }
            Some("session_info") => {
                if let Some(text) = value.get("name").and_then(Value::as_str) {
                    let text = text.trim();
                    if !text.is_empty() {
                        name = Some(text.to_string());
                    }
                }
            }
            Some("model_change") => {
                let provider = value.get("provider").and_then(Value::as_str);
                let model_id = value.get("modelId").and_then(Value::as_str);
                if let (Some(provider), Some(model_id)) = (provider, model_id) {
                    if !provider.is_empty() && !model_id.is_empty() {
                        model_change = Some(ContextModel {
                            provider: provider.to_string(),
                            model_id: model_id.to_string(),
                        });
                    }
                }
            }
            Some("thinking_level_change") => {
                if let Some(level) = value
                    .get("thinkingLevel")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|level| !level.is_empty())
                {
                    thinking_level = Some(level.to_string());
                }
            }
            Some("custom") => {
                let custom_type = value.get("customType").and_then(Value::as_str);
                if custom::is_backend_type(custom_type) {
                    if let Some(raw) = value.pointer("/data/backend").and_then(Value::as_str) {
                        if let Some(parsed) = crate::config::AgentBackend::parse(raw) {
                            backend = Some(parsed.as_str().to_string());
                        }
                    }
                } else if is_tool_selection_type(custom_type) {
                    if let Some(data) = value.get("data") {
                        if let Some(selection) = ToolSelection::from_data(data) {
                            tool_selection = Some(selection);
                        }
                    }
                } else if custom::is_autonomy_role_type(custom_type) {
                    if let Some(role) = value.pointer("/data/role").and_then(Value::as_str) {
                        if !role.trim().is_empty() {
                            autonomy_role = Some(role.trim().to_string());
                        }
                    }
                } else {
                    subagent.observe(&value);
                }
            }
            Some("custom_message") => {
                // Only custom entries participate in subagent relation.
            }
            _ => {}
        }
    }

    let modified = fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .map(format_time)
        .unwrap_or_else(|| header.timestamp.clone());
    let (parent_session_id, relation, subagent_status) = subagent.finish(&header);
    let has_user_entry = first_message.is_some();
    let first = first_message.unwrap_or_default();
    let model = model_change.or(response_model);
    Some(SessionInfo {
        path: path.to_string_lossy().into_owned(),
        id: header.id,
        cwd: header.cwd,
        name,
        created: header.timestamp,
        modified,
        message_count,
        first_message: if first.is_empty() {
            DEFAULT_NO_MESSAGES.to_string()
        } else {
            first
        },
        details_pending: if has_user_entry { None } else { Some(true) },
        parent_session_id,
        relation,
        project_id: None,
        project_name: None,
        project_root: None,
        backend: backend.unwrap_or_else(default_backend_string),
        running: false,
        subagent_status,
        model,
        thinking_level: Some(thinking_level.unwrap_or_else(|| "off".to_string())),
        tool_selection,
        autonomy_role,
    })
}

pub fn read_header_only_info(path: &Path) -> Option<SessionInfo> {
    let header = read_header(path).ok()?;
    let modified = fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .map(format_time)
        .unwrap_or_else(|| header.timestamp.clone());
    let parent_session_id = header
        .parent_session
        .as_deref()
        .map(resolve_parent_session_id);
    Some(SessionInfo {
        path: path.to_string_lossy().into_owned(),
        id: header.id.clone(),
        cwd: header.cwd.clone(),
        name: None,
        created: header.timestamp.clone(),
        modified,
        message_count: 0,
        first_message: String::new(),
        details_pending: Some(true),
        parent_session_id: parent_session_id.clone(),
        relation: header.parent_session.as_ref().map(|_| SessionRelation::Fork {
            origin_session_id: parent_session_id,
        }),
        project_id: None,
        project_name: None,
        project_root: None,
        backend: default_backend_string(),
        running: false,
        subagent_status: None,
        model: None,
        thinking_level: None,
        tool_selection: None,
        autonomy_role: detect_autonomy_role_marker(path),
    })
}

fn autonomy_role_from_entries(entries: &[Value]) -> Option<String> {
    entries.iter().rev().find_map(|entry| {
        if entry_type(entry) != Some("custom") {
            return None;
        }
        let custom_type = entry.get("customType").and_then(Value::as_str);
        if !custom::is_autonomy_role_type(custom_type) {
            return None;
        }
        entry
            .pointer("/data/role")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|role| !role.is_empty())
            .map(str::to_string)
    })
}

/// Header-only scans skip the transcript; still inspect the small creation
/// prefix so hidden autonomy role sessions never leak into summary listings.
fn detect_autonomy_role_marker(path: &Path) -> Option<String> {
    let file = fs::File::open(path).ok()?;
    let reader = BufReader::new(file);
    let mut scanned_bytes = 0usize;
    for line in reader.lines().take(64) {
        let Ok(line) = line else { break };
        scanned_bytes += line.len();
        if scanned_bytes > 64 * 1024 {
            break;
        }
        let Ok(value) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if entry_type(&value) == Some("message") {
            break;
        }
        let custom_type = value.get("customType").and_then(Value::as_str);
        if custom::is_autonomy_role_type(custom_type) {
            return value
                .pointer("/data/role")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|role| !role.is_empty())
                .map(str::to_string);
        }
    }
    None
}

pub fn scan_sessions(config: &SessionConfig, summary: bool) -> Vec<SessionInfo> {
    let mut files = Vec::new();
    let Ok(projects) = fs::read_dir(&config.sessions_dir) else {
        return Vec::new();
    };
    for project in projects.flatten() {
        if !project.file_type().map(|t| t.is_dir()).unwrap_or(false) {
            continue;
        }
        let Ok(entries) = fs::read_dir(project.path()) else {
            continue;
        };
        for file in entries.flatten() {
            let path = file.path();
            if path.extension().and_then(|ext| ext.to_str()) == Some("jsonl") {
                files.push(path);
            }
        }
    }
    let mut sessions: Vec<SessionInfo> = files
        .into_iter()
        .filter_map(|path| {
            if summary {
                read_header_only_info(&path)
            } else {
                read_session_info(&path)
            }
        })
        .collect();
    sessions.sort_by(|a, b| b.modified.cmp(&a.modified));
    sessions
}

// ---------------------------------------------------------------------------
// Branches / leaves / tree
// ---------------------------------------------------------------------------

pub fn active_branch_refs(entries: &[Value]) -> Vec<&Value> {
    let by_id: HashMap<&str, &Value> = entries
        .iter()
        .filter_map(|entry| {
            entry
                .get("id")
                .and_then(Value::as_str)
                .map(|id| (id, entry))
        })
        .collect();
    let mut current = entries.last();
    let mut chain = Vec::new();
    let mut seen = std::collections::HashSet::new();
    while let Some(entry) = current {
        chain.push(entry);
        let Some(parent) = entry_parent_id(entry) else {
            break;
        };
        if !seen.insert(parent.clone()) {
            break;
        }
        current = by_id.get(parent.as_str()).copied();
    }
    chain.reverse();
    chain
}

pub fn active_branch(entries: &[Value]) -> Vec<Value> {
    active_branch_refs(entries)
        .into_iter()
        .cloned()
        .collect()
}

pub fn resolve_leaf_id(entries: &[Value], leaf_id: Option<&str>) -> Option<String> {
    if let Some(id) = leaf_id {
        if entries
            .iter()
            .any(|entry| entry.get("id").and_then(Value::as_str) == Some(id))
        {
            return Some(id.to_string());
        }
    }
    entries.last().and_then(entry_id)
}

const MIN_RAW_WINDOW_ENTRIES: usize = 200;

pub fn slice_active_branch_refs<'a>(
    entries: &'a [Value],
    leaf_id: Option<&str>,
    tail: usize,
    exclude_leaf: bool,
) -> Vec<&'a Value> {
    if tail == 0 {
        return entries.iter().collect();
    }
    let by_id: HashMap<&str, &Value> = entries
        .iter()
        .filter_map(|entry| {
            entry
                .get("id")
                .and_then(Value::as_str)
                .map(|id| (id, entry))
        })
        .collect();
    let mut leaf = leaf_id
        .and_then(|id| by_id.get(id).copied())
        .or_else(|| entries.last());
    if exclude_leaf {
        leaf = leaf
            .and_then(entry_parent_id)
            .and_then(|id| by_id.get(id.as_str()).copied());
    }
    let Some(mut current) = leaf else {
        return Vec::new();
    };
    let mut chain = Vec::new();
    let mut visible = 0usize;
    let raw_cap = MIN_RAW_WINDOW_ENTRIES.max(tail.saturating_mul(6));
    loop {
        chain.push(current);
        if counts_toward_tail(current) {
            visible += 1;
        }
        if visible >= tail || chain.len() >= raw_cap {
            break;
        }
        let Some(parent) = entry_parent_id(current).and_then(|id| by_id.get(id.as_str()).copied())
        else {
            break;
        };
        current = parent;
    }
    chain.reverse();
    chain
}

pub fn slice_active_branch(
    entries: &[Value],
    leaf_id: Option<&str>,
    tail: usize,
    exclude_leaf: bool,
) -> Vec<Value> {
    slice_active_branch_refs(entries, leaf_id, tail, exclude_leaf)
        .into_iter()
        .cloned()
        .collect()
}

fn counts_toward_tail(entry: &Value) -> bool {
    if entry_type(entry) == Some("compaction") {
        return true;
    }
    entry_type(entry) == Some("message")
        && matches!(
            entry.pointer("/message/role").and_then(Value::as_str),
            Some("user" | "assistant")
        )
}

struct BuildNode {
    id: String,
    kind: Option<String>,
    parent_id: Option<String>,
    timestamp: Option<String>,
    role: Option<String>,
    branch_preview: Option<BranchPreview>,
    children: Vec<BuildNode>,
    compressed_entry_ids: Vec<String>,
}

impl BuildNode {
    fn into_tree_node(self) -> TreeNode {
        let mut entry = Map::new();
        entry.insert("id".into(), Value::String(self.id));
        if let Some(kind) = self.kind {
            entry.insert("type".into(), Value::String(kind));
        }
        if let Some(parent) = self.parent_id {
            entry.insert("parentId".into(), Value::String(parent));
        }
        if let Some(timestamp) = self.timestamp {
            entry.insert("timestamp".into(), Value::String(timestamp));
        }
        if let Some(role) = self.role {
            entry.insert("message".into(), json!({ "role": role }));
        }
        TreeNode {
            entry: Value::Object(entry),
            children: self
                .children
                .into_iter()
                .map(BuildNode::into_tree_node)
                .collect(),
            compressed_entry_ids: self.compressed_entry_ids,
            branch_preview: self.branch_preview,
        }
    }
}

fn bounded_message_text(entry: &Value, limit: usize) -> (String, bool) {
    let message = entry.get("message").unwrap_or(entry);
    let mut out = String::new();
    let mut chars = 0usize;
    let mut pending_spaces = 0usize;
    let mut started = false;
    let mut exceeded = false;
    let mut feed = |text: &str| {
        for ch in text.chars() {
            if ch.is_whitespace() {
                if started {
                    pending_spaces += 1;
                }
                continue;
            }
            if !started {
                started = true;
            } else if pending_spaces > 0 {
                let room = limit.saturating_sub(chars);
                let take = pending_spaces.min(room);
                for _ in 0..take {
                    out.push(' ');
                }
                chars += take;
                pending_spaces = 0;
                if take == 0 || chars >= limit {
                    exceeded = true;
                    return false;
                }
            }
            if chars >= limit {
                exceeded = true;
                return false;
            }
            out.push(ch);
            chars += 1;
        }
        true
    };
    match message.get("content") {
        Some(Value::String(text)) => {
            feed(text);
        }
        Some(Value::Array(blocks)) => {
            let mut first = true;
            for block in blocks {
                if block.get("type").and_then(Value::as_str) != Some("text") {
                    continue;
                }
                if !first && !feed(" ") {
                    break;
                }
                first = false;
                if let Some(text) = block.get("text").and_then(Value::as_str) {
                    if !feed(text) {
                        break;
                    }
                }
            }
        }
        _ => {}
    }
    (out, exceeded)
}

fn preview_for_entry(entry: &Value) -> Option<BranchPreview> {
    if entry_type(entry) != Some("message") {
        return None;
    }
    let role = entry.pointer("/message/role").and_then(Value::as_str)?;
    if role == "system" {
        return None;
    }
    let (mut text, exceeded) = bounded_message_text(entry, 40);
    if exceeded {
        text.push('…');
    } else if text.is_empty() {
        text = if role == "assistant" {
            "[assistant]".to_string()
        } else {
            "message".to_string()
        };
    }
    Some(BranchPreview {
        role: matches!(role, "user" | "assistant").then(|| role.to_string()),
        text,
    })
}

pub fn build_tree(entries: &[Value]) -> Vec<TreeNode> {
    let mut nodes: HashMap<String, BuildNode> = HashMap::new();
    let mut order = Vec::new();
    for entry in entries {
        let Some(id) = entry_id(entry) else { continue };
        let role = if entry_type(entry) == Some("message") {
            entry
                .pointer("/message/role")
                .and_then(Value::as_str)
                .map(str::to_owned)
        } else {
            None
        };
        order.push(id.clone());
        nodes.insert(
            id.clone(),
            BuildNode {
                id,
                kind: entry_type(entry).map(str::to_owned),
                parent_id: entry_parent_id(entry),
                timestamp: entry
                    .get("timestamp")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                role,
                branch_preview: preview_for_entry(entry),
                children: Vec::new(),
                compressed_entry_ids: Vec::new(),
            },
        );
    }
    let mut roots = Vec::new();
    let mut attached: HashMap<String, Vec<String>> = HashMap::new();
    for entry in entries {
        let Some(id) = entry_id(entry) else { continue };
        match entry_parent_id(entry) {
            Some(parent) if nodes.contains_key(&parent) && parent != id => {
                attached.entry(parent).or_default().push(id);
            }
            _ => roots.push(id),
        }
    }
    fn take(
        id: &str,
        nodes: &mut HashMap<String, BuildNode>,
        attached: &HashMap<String, Vec<String>>,
    ) -> Option<BuildNode> {
        struct Frame {
            node: BuildNode,
            children: Vec<String>,
            next: usize,
        }
        let root = nodes.remove(id)?;
        let mut stack = vec![Frame {
            node: root,
            children: attached.get(id).cloned().unwrap_or_default(),
            next: 0,
        }];
        loop {
            let frame = stack.last_mut()?;
            if frame.next < frame.children.len() {
                let child_id = frame.children[frame.next].clone();
                frame.next += 1;
                if let Some(child) = nodes.remove(&child_id) {
                    let children = attached.get(&child_id).cloned().unwrap_or_default();
                    stack.push(Frame {
                        node: child,
                        children,
                        next: 0,
                    });
                }
                continue;
            }
            let finished = stack.pop()?;
            if let Some(parent) = stack.last_mut() {
                parent.node.children.push(finished.node);
            } else {
                return Some(finished.node);
            }
        }
    }
    let mut result = Vec::new();
    for root in roots {
        if let Some(node) = take(&root, &mut nodes, &attached) {
            result.push(node);
        }
    }
    for id in order {
        if nodes.contains_key(&id) {
            if let Some(node) = take(&id, &mut nodes, &attached) {
                result.push(node);
            }
        }
    }
    project_tree(result)
}

fn project_tree(nodes: Vec<BuildNode>) -> Vec<TreeNode> {
    fn keep(node: &BuildNode, root: bool) -> bool {
        root || node.children.len() != 1
    }
    fn project(node: BuildNode, root: bool, depth: usize) -> Option<BuildNode> {
        if depth > 200 {
            return Some(node);
        }
        if !keep(&node, root) {
            return project(node.children.into_iter().next()?, false, depth + 1);
        }
        let mut projected = BuildNode {
            id: node.id,
            kind: node.kind,
            parent_id: node.parent_id,
            timestamp: node.timestamp,
            role: node.role,
            branch_preview: node.branch_preview,
            children: Vec::new(),
            compressed_entry_ids: node.compressed_entry_ids,
        };
        for child in node.children {
            let mut compressed = Vec::new();
            let mut current = child;
            while !keep(&current, false) && current.children.len() == 1 {
                compressed.push(current.id);
                let preview = current.branch_preview;
                current = current.children.into_iter().next()?;
                if projected.branch_preview.is_none() {
                    projected.branch_preview = preview;
                }
            }
            if let Some(mut projected_child) = project(current, false, depth + 1) {
                projected_child.compressed_entry_ids = compressed;
                projected.children.push(projected_child);
            }
        }
        Some(projected)
    }
    nodes
        .into_iter()
        .filter_map(|node| project(node, true, 0))
        .map(BuildNode::into_tree_node)
        .collect()
}

// ---------------------------------------------------------------------------
// Settings / stats
// ---------------------------------------------------------------------------

pub fn last_assistant_entry_id(session: &SessionFile) -> Option<String> {
    session
        .entries
        .iter()
        .rev()
        .find(|entry| {
            entry_type(entry) == Some("message")
                && entry.pointer("/message/role").and_then(Value::as_str) == Some("assistant")
        })
        .and_then(entry_id)
}

fn walk_branch_from_leaf<'a>(
    entries: &'a [Value],
    leaf_id: Option<&str>,
) -> Vec<&'a Value> {
    let by_id: HashMap<&str, &Value> = entries
        .iter()
        .filter_map(|entry| {
            entry
                .get("id")
                .and_then(Value::as_str)
                .map(|id| (id, entry))
        })
        .collect();
    let mut current = leaf_id
        .and_then(|id| by_id.get(id).copied())
        .or_else(|| entries.last());
    let mut chain = Vec::new();
    let mut seen = std::collections::HashSet::new();
    while let Some(entry) = current {
        chain.push(entry);
        let Some(parent) = entry_parent_id(entry) else {
            break;
        };
        if !seen.insert(parent.clone()) {
            break;
        }
        current = by_id.get(parent.as_str()).copied();
    }
    chain.reverse();
    chain
}

pub fn resolve_session_settings(entries: &[Value], leaf_id: Option<&str>) -> SessionSettings {
    let branch = walk_branch_from_leaf(entries, leaf_id);
    let mut thinking: Option<String> = None;
    let mut model_change: Option<ContextModel> = None;
    let mut response_model: Option<ContextModel> = None;
    let mut backend: Option<String> = None;
    let mut tool_selection: Option<ToolSelection> = None;
    let mut auto_compaction: Option<bool> = None;

    for entry in branch.into_iter().rev() {
        match entry_type(entry) {
            Some("thinking_level_change") => {
                if thinking.is_none() {
                    if let Some(level) = entry
                        .get("thinkingLevel")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|level| !level.is_empty())
                    {
                        thinking = Some(level.to_string());
                    }
                }
            }
            Some("model_change") => {
                if model_change.is_none() {
                    let provider = entry
                        .get("provider")
                        .and_then(Value::as_str)
                        .filter(|value| !value.is_empty());
                    let model_id = entry
                        .get("modelId")
                        .and_then(Value::as_str)
                        .filter(|value| !value.is_empty());
                    if let (Some(provider), Some(model_id)) = (provider, model_id) {
                        model_change = Some(ContextModel {
                            provider: provider.to_string(),
                            model_id: model_id.to_string(),
                        });
                    }
                }
            }
            Some("message") => {
                if response_model.is_none()
                    && entry.pointer("/message/role").and_then(Value::as_str)
                        == Some("assistant")
                {
                    let provider = entry
                        .pointer("/message/provider")
                        .and_then(Value::as_str)
                        .filter(|value| !value.is_empty());
                    let model = entry
                        .pointer("/message/model")
                        .and_then(Value::as_str)
                        .filter(|value| !value.is_empty());
                    if let (Some(provider), Some(model)) = (provider, model) {
                        response_model = Some(ContextModel {
                            provider: provider.to_string(),
                            model_id: model.to_string(),
                        });
                    }
                }
            }
            Some("custom") => {
                let custom_type = entry.get("customType").and_then(Value::as_str);
                if backend.is_none() && custom::is_backend_type(custom_type) {
                    if let Some(raw) = entry.pointer("/data/backend").and_then(Value::as_str) {
                        if let Some(parsed) = crate::config::AgentBackend::parse(raw) {
                            backend = Some(parsed.as_str().to_string());
                        }
                    }
                } else if tool_selection.is_none() && is_tool_selection_type(custom_type) {
                    if let Some(data) = entry.get("data") {
                        tool_selection = ToolSelection::from_data(data);
                    }
                } else if auto_compaction.is_none()
                    && custom::is_compaction_settings_type(custom_type)
                {
                    auto_compaction = entry.pointer("/data/enabled").and_then(Value::as_bool);
                }
            }
            _ => {}
        }
    }

    let name = session_title(entries);
    SessionSettings {
        thinking_level: thinking.unwrap_or_else(|| "off".to_string()),
        model: model_change.or(response_model),
        tool_selection,
        backend: backend.unwrap_or_else(|| "quickpi".to_string()),
        auto_compaction: auto_compaction.unwrap_or(true),
        name: name.clone(),
        title: name,
    }
}

pub fn session_settings(
    entries: &[Value],
    leaf_id: Option<&str>,
) -> (String, Option<ContextModel>) {
    let settings = resolve_session_settings(entries, leaf_id);
    (settings.thinking_level, settings.model)
}

pub fn compute_stats(entries: &[Value]) -> SessionStats {
    let mut stats = SessionStats::default();
    for entry in entries {
        match entry_type(entry) {
            Some("compaction" | "branch_summary" | "usage") => {
                add_usage(&mut stats, entry.get("usage"));
            }
            Some("message") => {
                stats.total_messages += 1;
                match entry.pointer("/message/role").and_then(Value::as_str) {
                    Some("user") => stats.user_messages += 1,
                    Some("toolResult") => {
                        stats.tool_results += 1;
                        add_usage(&mut stats, entry.pointer("/message/usage"));
                    }
                    Some("assistant") => {
                        stats.assistant_messages += 1;
                        if let Some(content) =
                            entry.pointer("/message/content").and_then(Value::as_array)
                        {
                            stats.tool_calls += content
                                .iter()
                                .filter(|block| {
                                    block.get("type").and_then(Value::as_str) == Some("toolCall")
                                })
                                .count();
                        }
                        add_usage(&mut stats, entry.pointer("/message/usage"));
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
    stats.tokens.total = stats.tokens.input
        + stats.tokens.output
        + stats.tokens.cache_read
        + stats.tokens.cache_write;
    stats
}

fn add_usage(stats: &mut SessionStats, usage: Option<&Value>) {
    let Some(usage) = usage else { return };
    stats.tokens.input += usage.get("input").and_then(Value::as_f64).unwrap_or(0.0);
    stats.tokens.output += usage.get("output").and_then(Value::as_f64).unwrap_or(0.0);
    stats.tokens.cache_read += usage
        .get("cacheRead")
        .and_then(Value::as_f64)
        .unwrap_or(0.0);
    stats.tokens.cache_write += usage
        .get("cacheWrite")
        .and_then(Value::as_f64)
        .unwrap_or(0.0);
    stats.cost += usage
        .pointer("/cost/total")
        .and_then(Value::as_f64)
        .unwrap_or(0.0);
}

// ---------------------------------------------------------------------------
// Standard entry mutation helpers
// ---------------------------------------------------------------------------

pub fn append_session_info(path: &Path, name: &str) -> Result<()> {
    let session = read_session(path)?;
    let parent = session.leaf_id();
    let entry = new_entry(
        "session_info",
        parent.as_deref(),
        [("name".to_string(), Value::String(name.to_string()))]
            .into_iter()
            .collect(),
    );
    append_lines(path, &[entry])
}

pub fn append_model_change(path: &Path, provider: &str, model_id: &str) -> Result<()> {
    let session = read_session(path)?;
    let parent = session.leaf_id();
    let entry = new_entry(
        "model_change",
        parent.as_deref(),
        [
            ("provider".to_string(), Value::String(provider.to_string())),
            ("modelId".to_string(), Value::String(model_id.to_string())),
        ]
        .into_iter()
        .collect(),
    );
    append_lines(path, &[entry])
}

pub fn append_thinking_level_change(path: &Path, thinking_level: &str) -> Result<()> {
    let session = read_session(path)?;
    let parent = session.leaf_id();
    let entry = new_entry(
        "thinking_level_change",
        parent.as_deref(),
        [(
            "thinkingLevel".to_string(),
            Value::String(thinking_level.to_string()),
        )]
        .into_iter()
        .collect(),
    );
    append_lines(path, &[entry])
}

// ---------------------------------------------------------------------------
// Turns-before helper is used by projection
// ---------------------------------------------------------------------------

pub(crate) fn count_turns_before(entries: &[Value], oldest_parent: &str) -> usize {
    let by_id: HashMap<&str, &Value> = entries
        .iter()
        .filter_map(|entry| {
            entry
                .get("id")
                .and_then(Value::as_str)
                .map(|id| (id, entry))
        })
        .collect();
    let mut turns = 0;
    let mut current = by_id.get(oldest_parent).copied();
    while let Some(entry) = current {
        let anchor = match entry_type(entry) {
            Some("message") => {
                entry.pointer("/message/role").and_then(Value::as_str) == Some("user")
            }
            Some("compaction") => true,
            Some("branch_summary") => entry
                .get("summary")
                .and_then(Value::as_str)
                .is_some_and(|summary| !summary.is_empty()),
            Some("custom_message") => {
                let display = entry.get("display").and_then(Value::as_bool) != Some(false);
                let custom_type = entry.get("customType").and_then(Value::as_str);
                display
                    && (custom_type == Some("compaction")
                        || is_subagent_notification_type(custom_type))
            }
            _ => false,
        };
        if anchor {
            turns += 1;
        }
        current = entry_parent_id(entry).and_then(|id| by_id.get(id.as_str()).copied());
    }
    turns
}

// Re-exports for callers that expect the projection helpers under repo_ops.
pub use crate::sessions::projection::build_context;

#[allow(dead_code)]
fn _keep_process_import(_: Option<ProcessStatusDataKeep>) {}
#[allow(dead_code)]
type ProcessStatusDataKeep = ();

#[allow(dead_code)]
fn _keep_codec_imports(_: Option<fn(&Path) -> Result<crate::sessions::codec::SessionHeader>>) {
    let _ = is_process_type(Some(PROCESS_CUSTOM_TYPE));
    let _ = parse_iso_ms;
    let _ = parse_timestamp;
    let _ = short_id;
    let _ = ms_to_iso;
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn session_settings_resolve_overrides_and_fallbacks() {
        let entries = vec![
            json!({"type":"model_change","id":"m1","parentId":null,"provider":"a","modelId":"one"}),
            json!({"type":"message","id":"u1","parentId":"m1","message":{"role":"user","content":"hi"}}),
            json!({"type":"message","id":"a1","parentId":"u1","message":{"role":"assistant","provider":"a","model":"one","content":[]}}),
            json!({"type":"message","id":"other","parentId":"u1","message":{"role":"assistant","provider":"b","model":"other","content":[]}}),
            json!({"type":"thinking_level_change","id":"t1","parentId":"a1","thinkingLevel":"high"}),
            json!({"type":"model_change","id":"m2","parentId":"t1","provider":"b","modelId":"two"}),
            json!({"type":"custom","id":"b1","parentId":"m2","customType":"actforce:backend","data":{"version":1,"backend":"agentcore"}}),
            json!({"type":"custom","id":"b2","parentId":"b1","customType":"actforce:backend","data":{"version":1,"backend":"quickpi"}}),
            json!({"type":"custom","id":"tools","parentId":"b2","customType":"actforce:tool-selection","data":{"version":1,"preset":"readonly","tools":["read","ls"]}}),
            json!({"type":"session_info","id":"s1","parentId":"tools","name":"First"}),
            json!({"type":"session_info","id":"s2","parentId":"s1","name":"  Renamed  "}),
            json!({"type":"model_change","id":"m3","parentId":"s2","provider":"","modelId":""}),
        ];
        let settings = resolve_session_settings(&entries, Some("m3"));
        assert_eq!(settings.thinking_level, "high");
        assert_eq!(settings.model.unwrap().model_id, "two");
        assert_eq!(settings.backend, "quickpi");
        assert_eq!(
            settings.tool_selection,
            Some(ToolSelection {
                preset: Some("readonly".into()),
                tools: vec!["read".into(), "ls".into()],
            })
        );
        assert_eq!(settings.name.as_deref(), Some("Renamed"));
        assert_eq!(settings.title.as_deref(), Some("Renamed"));

        let (thinking, model) = session_settings(&entries, Some("m2"));
        assert_eq!(thinking, "high");
        let model = model.unwrap();
        assert_eq!(model.provider, "b");
        assert_eq!(model.model_id, "two");

        // Missing settings fall back to defaults / assistant response model.
        let fallback = vec![json!({
            "type":"message","id":"a","parentId":null,
            "message":{"role":"assistant","provider":"p","model":"m","content":[]}
        })];
        let settings = resolve_session_settings(&fallback, None);
        assert_eq!(settings.thinking_level, "off");
        assert_eq!(settings.backend, "quickpi");
        assert_eq!(settings.model.unwrap().model_id, "m");
        assert!(settings.tool_selection.is_none());
        assert!(settings.title.is_none());

        let defaults = resolve_session_settings(&[], None);
        assert_eq!(defaults.thinking_level, "off");
        assert_eq!(defaults.backend, "quickpi");
        assert!(defaults.model.is_none());
    }

    #[test]
    fn compute_context_usage_uses_last_assistant_usage_and_default_window() {
        let entries = vec![
            json!({"type":"message","id":"u1","parentId":null,"message":{"role":"user","content":"hi"}}),
            json!({
                "type":"message","id":"a1","parentId":"u1",
                "message":{
                    "role":"assistant","content":[],
                    "usage":{"input":100,"output":20,"cacheRead":300,"cacheWrite":40,"totalTokens":0}
                }
            }),
            json!({
                "type":"message","id":"a2","parentId":"a1",
                "message":{
                    "role":"assistant","content":[],
                    "usage":{"input":10,"output":5,"cacheRead":20,"cacheWrite":5,"totalTokens":400}
                }
            }),
            json!({
                "type":"message","id":"a3","parentId":"a2",
                "message":{
                    "role":"assistant","content":[],"stopReason":"error",
                    "usage":{"input":999,"output":1}
                }
            }),
        ];
        let usage = compute_context_usage(&entries, Some("a3"), Some(1000));
        assert_eq!(usage.tokens, 400);
        assert_eq!(usage.context_window, 1000);
        assert!((usage.percent - 40.0).abs() < 1e-9);

        let defaulted = compute_context_usage(&entries[..2], Some("a1"), None);
        assert_eq!(defaulted.tokens, 460);
        assert_eq!(defaulted.context_window, DEFAULT_CONTEXT_WINDOW);
        assert!(defaulted.percent > 0.0);

        let empty = compute_context_usage(&[], None, Some(0));
        assert_eq!(empty.tokens, 0);
        assert_eq!(empty.context_window, 32768);
        assert_eq!(empty.percent, 0.0);
    }

    #[test]
    fn compute_stats_counts_messages_tools_tokens_and_cost() {
        let entries = vec![
            json!({"type":"message","id":"u1","parentId":null,"message":{"role":"user","content":"hi"}}),
            json!({
                "type":"message","id":"a1","parentId":"u1",
                "message":{
                    "role":"assistant",
                    "content":[
                        {"type":"toolCall","id":"c1","name":"read","arguments":{}},
                        {"type":"toolCall","id":"c2","name":"bash","arguments":{}}
                    ],
                    "usage":{
                        "input":10,"output":5,"cacheRead":2,"cacheWrite":1,
                        "cost":{"input":0.1,"output":0.2,"cacheRead":0,"cacheWrite":0,"total":0.3}
                    }
                }
            }),
            json!({
                "type":"message","id":"t1","parentId":"a1",
                "message":{"role":"toolResult","toolCallId":"c1","toolName":"read","content":[{"type":"text","text":"ok"}],"isError":false}
            }),
            json!({"type":"compaction","id":"c","parentId":"t1","summary":"s","firstKeptEntryId":"u1","tokensBefore":1,"usage":{"input":1,"output":1,"cacheRead":0,"cacheWrite":0,"cost":{"total":0.05}}}),
        ];
        let stats = compute_stats(&entries);
        assert_eq!(stats.user_messages, 1);
        assert_eq!(stats.assistant_messages, 1);
        assert_eq!(stats.tool_calls, 2);
        assert_eq!(stats.tool_results, 1);
        assert_eq!(stats.total_messages, 3);
        assert_eq!(stats.tokens.input, 11.0);
        assert_eq!(stats.tokens.output, 6.0);
        assert_eq!(stats.tokens.cache_read, 2.0);
        assert_eq!(stats.tokens.cache_write, 1.0);
        assert_eq!(stats.tokens.total, 20.0);
        assert!((stats.cost - 0.35).abs() < 1e-9);
    }

    #[test]
    fn tree_builds_branches_orphans_and_compresses_linear_tails() {
        let entries = vec![
            json!({"type":"message","id":"u1","parentId":null,"timestamp":"2026-01-01T00:00:00.000Z","message":{"role":"user","content":"build a very long prompt ".repeat(100)}}),
            json!({"type":"message","id":"a1","parentId":"u1","timestamp":"2026-01-01T00:00:01.000Z","message":{"role":"assistant","content":[{"type":"text","text":"answer"}]}}),
            json!({"type":"message","id":"a2","parentId":"u1","timestamp":"2026-01-01T00:00:02.000Z","message":{"role":"assistant","content":[{"type":"text","text":"other"}]}}),
            json!({"type":"message","id":"orphan","parentId":"missing","message":{"role":"user","content":"root"}}),
            json!({"type":"session_info","id":"s1","parentId":"a2","name":"named"}),
        ];
        let tree = build_tree(&entries);
        // u1 root, a2 child with s1 compressed? a2 has one child s1, u1 has two children a1/a2.
        let root = tree.iter().find(|node| node.entry["id"] == "u1").unwrap();
        assert_eq!(root.entry["type"], "message");
        assert_eq!(root.entry["message"]["role"], "user");
        assert!(root.entry.pointer("/message/content").is_none());
        assert!(root.branch_preview.as_ref().unwrap().text.ends_with('…'));
        assert_eq!(root.children.len(), 2);
        assert!(tree.iter().any(|node| node.entry["id"] == "orphan"));

        let linear: Vec<Value> = (0..300)
            .map(|index| {
                json!({
                    "type":"message",
                    "id": format!("e{index}"),
                    "parentId": if index == 0 { Value::Null } else { json!(format!("e{}", index - 1)) },
                    "message": {"role": if index % 2 == 0 { "user" } else { "assistant" }, "content":"x"}
                })
            })
            .collect();
        let tree = build_tree(&linear);
        assert_eq!(tree.len(), 1);
        let mut nodes = 1;
        let mut current = &tree[0];
        while let Some(child) = current.children.first() {
            nodes += 1;
            current = child;
        }
        assert!(nodes <= 2, "expected compressed linear chain, got {nodes}");
    }

    #[test]
    fn slice_active_branch_respects_leaf_and_tail() {
        let entries = vec![
            json!({"type":"message","id":"u1","parentId":null,"message":{"role":"user","content":"hi"}}),
            json!({"type":"message","id":"a1","parentId":"u1","message":{"role":"assistant","content":[{"type":"text","text":"one"}]}}),
            json!({"type":"message","id":"a2","parentId":"u1","message":{"role":"assistant","content":[{"type":"text","text":"two"}]}}),
            json!({"type":"custom","id":"tip","parentId":"a2","customType":"actforce:backend","data":{"version":1,"backend":"quickpi"}}),
        ];
        let b1 = slice_active_branch(&entries, Some("a1"), 50, false);
        assert_eq!(
            b1.iter().filter_map(|e| e["id"].as_str()).collect::<Vec<_>>(),
            vec!["u1", "a1"]
        );
        let b2 = slice_active_branch(&entries, Some("tip"), 50, false);
        assert_eq!(
            b2.iter().filter_map(|e| e["id"].as_str()).collect::<Vec<_>>(),
            vec!["u1", "a2", "tip"]
        );
        let tail = slice_active_branch(&entries, Some("tip"), 1, false);
        assert_eq!(
            tail.iter().filter_map(|e| e["id"].as_str()).collect::<Vec<_>>(),
            vec!["a2", "tip"]
        );
        let before = slice_active_branch(&entries, Some("a2"), 50, true);
        assert_eq!(
            before.iter().filter_map(|e| e["id"].as_str()).collect::<Vec<_>>(),
            vec!["u1"]
        );
        let all = active_branch(&entries);
        assert_eq!(
            all.iter().filter_map(|e| e["id"].as_str()).collect::<Vec<_>>(),
            vec!["u1", "a2", "tip"]
        );
    }

    #[test]
    fn create_session_file_with_parent_writes_v3_header() {
        let temp = tempfile::tempdir().unwrap();
        let config = SessionConfig::from_data_root(temp.path());
        let cwd = temp.path().join("project");
        std::fs::create_dir_all(&cwd).unwrap();
        let parent = create_session_file(&config, &cwd).unwrap();
        let child = create_session_file_with_parent(&config, &cwd, Some(&parent)).unwrap();
        let header = read_header(&child).unwrap();
        assert_eq!(header.kind, "session");
        assert_eq!(header.version, Some(3));
        assert_eq!(header.cwd, cwd.to_string_lossy());
        assert_eq!(
            header.parent_session.as_deref(),
            Some(parent.to_string_lossy().as_ref())
        );
        assert_eq!(header.id.len(), 36);
        let parent_header = read_header(&parent).unwrap();
        assert_ne!(parent_header.id, header.id);
    }
}
