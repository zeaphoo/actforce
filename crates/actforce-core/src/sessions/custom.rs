//! `actforce:*` custom entry schemas and read/write helpers.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::Path;

use anyhow::{bail, Context, Result};
use chrono::{SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::config::AgentBackend;
use crate::sessions::codec::{
    append_lines, entry_id, entry_parent_id, entry_type, new_entry, read_session,
};

pub const BACKEND_CUSTOM_TYPE: &str = "actforce:backend";
pub const TOOL_SELECTION_CUSTOM_TYPE: &str = "actforce:tool-selection";
pub const CHECKPOINTS_CUSTOM_TYPE: &str = "actforce:checkpoints";
pub const PROCESS_CUSTOM_TYPE: &str = "actforce:process";
pub const SUBAGENT_STATUS_CUSTOM_TYPE: &str = "actforce:subagent-status";
pub const SUBAGENT_RESULT_CUSTOM_TYPE: &str = "actforce:subagent-result";
pub const SUBAGENT_META_CUSTOM_TYPE: &str = "actforce:subagent-meta";
pub const SUBAGENT_NOTIFICATION_CUSTOM_TYPE: &str = "actforce:subagent-notification";
pub const SUBAGENT_EVENT_CUSTOM_TYPE: &str = "actforce:subagent-event";
pub const SUBAGENT_EVENT_ACK_CUSTOM_TYPE: &str = "actforce:subagent-event-ack";
pub const COMPACTION_SETTINGS_CUSTOM_TYPE: &str = "actforce:compaction-settings";
pub const AUTONOMY_ROLE_CUSTOM_TYPE: &str = "actforce:autonomy-role";

// ---------------------------------------------------------------------------
// Type predicates (new writes are always `actforce:*`; reads tolerate legacy
// pi-star / pi-web spellings from ported files).
// ---------------------------------------------------------------------------

pub fn is_backend_type(custom_type: Option<&str>) -> bool {
    matches!(
        custom_type,
        Some("actforce:backend" | "pi-star:agent-backend" | "pi-web:agent-backend")
            | Some("pi-star:backend" | "pi-web:backend")
    )
}

pub fn is_tool_selection_type(custom_type: Option<&str>) -> bool {
    matches!(
        custom_type,
        Some(
            "actforce:tool-selection"
                | "pi-star:tool-selection"
                | "pi-web:tool-selection"
        )
    )
}

pub fn is_checkpoints_type(custom_type: Option<&str>) -> bool {
    matches!(
        custom_type,
        Some("actforce:checkpoints" | "pi-star:checkpoints" | "pi-web:checkpoints")
    )
}

pub fn is_process_type(custom_type: Option<&str>) -> bool {
    matches!(custom_type, Some("actforce:process"))
}

pub fn is_autonomy_role_type(custom_type: Option<&str>) -> bool {
    matches!(custom_type, Some(AUTONOMY_ROLE_CUSTOM_TYPE))
}

pub fn is_compaction_settings_type(custom_type: Option<&str>) -> bool {
    matches!(
        custom_type,
        Some("actforce:compaction-settings" | "pi-star:compaction-settings" | "pi-web:compaction-settings")
    )
}

pub fn is_subagent_status_type(custom_type: Option<&str>) -> bool {
    matches!(
        custom_type,
        Some(
            "actforce:subagent-status"
                | "pi-star:subagent-status"
                | "pi-web:subagent-status"
        )
    )
}

pub fn is_subagent_result_type(custom_type: Option<&str>) -> bool {
    matches!(
        custom_type,
        Some(
            "actforce:subagent-result"
                | "pi-star:subagent-result"
                | "pi-web:subagent-result"
        )
    )
}

pub fn is_subagent_meta_type(custom_type: Option<&str>) -> bool {
    matches!(
        custom_type,
        Some(
            "actforce:subagent-meta"
                | "pi-star:subagent"
                | "pi-web:subagent"
        )
    )
}

pub fn is_subagent_notification_type(custom_type: Option<&str>) -> bool {
    matches!(
        custom_type,
        Some(
            "actforce:subagent-notification"
                | "pi-star:subagent-notification"
                | "pi-web:subagent-notification"
                | "subagent-notification"
        )
    )
}

pub fn is_subagent_event_type(custom_type: Option<&str>) -> bool {
    matches!(
        custom_type,
        Some(
            "actforce:subagent-event"
                | "pi-star:subagent-event"
                | "pi-web:subagent-event"
        )
    )
}

pub fn is_subagent_event_ack_type(custom_type: Option<&str>) -> bool {
    matches!(
        custom_type,
        Some(
            "actforce:subagent-event-ack"
                | "pi-star:subagent-event-ack"
                | "pi-web:subagent-event-ack"
        )
    )
}

fn canonical_custom_type(custom_type: &str) -> Option<&'static str> {
    match custom_type {
        "actforce:backend" | "pi-star:agent-backend" | "pi-web:agent-backend"
        | "pi-star:backend" | "pi-web:backend" => Some(BACKEND_CUSTOM_TYPE),
        "actforce:tool-selection" | "pi-star:tool-selection" | "pi-web:tool-selection" => {
            Some(TOOL_SELECTION_CUSTOM_TYPE)
        }
        "actforce:checkpoints" | "pi-star:checkpoints" | "pi-web:checkpoints" => {
            Some(CHECKPOINTS_CUSTOM_TYPE)
        }
        "actforce:process" => Some(PROCESS_CUSTOM_TYPE),
        "actforce:compaction-settings" | "pi-star:compaction-settings" | "pi-web:compaction-settings" => {
            Some(COMPACTION_SETTINGS_CUSTOM_TYPE)
        }
        "actforce:subagent-status" | "pi-star:subagent-status" | "pi-web:subagent-status" => {
            Some(SUBAGENT_STATUS_CUSTOM_TYPE)
        }
        "actforce:subagent-result" | "pi-star:subagent-result" | "pi-web:subagent-result" => {
            Some(SUBAGENT_RESULT_CUSTOM_TYPE)
        }
        "actforce:subagent-meta" | "pi-star:subagent" | "pi-web:subagent" => {
            Some(SUBAGENT_META_CUSTOM_TYPE)
        }
        "actforce:subagent-notification"
        | "pi-star:subagent-notification"
        | "pi-web:subagent-notification"
        | "subagent-notification" => Some(SUBAGENT_NOTIFICATION_CUSTOM_TYPE),
        "actforce:subagent-event" | "pi-star:subagent-event" | "pi-web:subagent-event" => {
            Some(SUBAGENT_EVENT_CUSTOM_TYPE)
        }
        "actforce:subagent-event-ack"
        | "pi-star:subagent-event-ack"
        | "pi-web:subagent-event-ack" => Some(SUBAGENT_EVENT_ACK_CUSTOM_TYPE),
        _ => None,
    }
}

fn custom_type_matches(value: &Value, wanted: &str) -> bool {
    let Some(actual) = value.get("customType").and_then(Value::as_str) else {
        return false;
    };
    actual == wanted
        || canonical_custom_type(actual) == canonical_custom_type(wanted)
            && canonical_custom_type(wanted).is_some()
}

// ---------------------------------------------------------------------------
// Generic custom entry writing/reading
// ---------------------------------------------------------------------------

pub fn custom_entry_with_parent(
    custom_type: &str,
    data: Value,
    parent_id: Option<&str>,
) -> Value {
    let mut extra = Map::new();
    extra.insert(
        "customType".into(),
        Value::String(custom_type.to_string()),
    );
    extra.insert("data".into(), data);
    new_entry("custom", parent_id, extra)
}

/// Append a custom entry after the current leaf.
pub fn append_custom_entry(path: &Path, custom_type: &str, data: Value) -> Result<()> {
    let session = read_session(path)?;
    let parent = session.leaf_id();
    let entry = custom_entry_with_parent(custom_type, data, parent.as_deref());
    append_lines(path, &[entry])
}

/// Append several custom entries after the current leaf, each linked to the
/// previous entry (never creating an orphan root that would hide the branch).
pub fn append_custom_chain(path: &Path, entries: Vec<(&str, Value)>) -> Result<()> {
    if entries.is_empty() {
        return Ok(());
    }
    let mut parent = read_session(path).ok().and_then(|session| session.leaf_id());
    let mut values = Vec::with_capacity(entries.len());
    for (custom_type, data) in entries {
        let entry = custom_entry_with_parent(custom_type, data, parent.as_deref());
        parent = entry_id(&entry);
        values.push(entry);
    }
    append_lines(path, &values)
}

/// Append a pi-native `custom_message` entry (used by `actforce:process`).
pub fn append_custom_message_entry(
    path: &Path,
    custom_type: &str,
    content: Value,
    display: bool,
    details: Value,
) -> Result<()> {
    let parent = read_session(path).ok().and_then(|session| session.leaf_id());
    let mut extra = Map::new();
    extra.insert(
        "customType".into(),
        Value::String(custom_type.to_string()),
    );
    extra.insert("content".into(), content);
    extra.insert("display".into(), Value::Bool(display));
    extra.insert("details".into(), details);
    let entry = new_entry("custom_message", parent.as_deref(), extra);
    append_lines(path, &[entry])
}

/// All custom entries of one type, oldest first, ignoring corrupt lines.
pub fn custom_entries(path: &Path, custom_type: &str) -> Result<Vec<Value>> {
    let file = fs::File::open(path).with_context(|| format!("open {}", path.display()))?;
    let reader = BufReader::new(file);
    let needle = format!("\"{custom_type}\"");
    let mut entries = Vec::new();
    for line in reader.lines() {
        let line = line?;
        if !line.contains(&needle) && canonical_custom_type(custom_type).is_none() {
            continue;
        }
        match serde_json::from_str::<Value>(&line) {
            // Both native `custom` entries and pi `custom_message` entries carry
            // a `customType`; callers like subagent notifications need to find
            // either representation.
            Ok(value)
                if matches!(
                    value.get("type").and_then(Value::as_str),
                    Some("custom" | "custom_message")
                ) && custom_type_matches(&value, custom_type) =>
            {
                entries.push(value);
            }
            Ok(_) => {}
            Err(error) => {
                tracing::warn!(path = %path.display(), %error, "skipping invalid session line");
            }
        }
    }
    Ok(entries)
}

/// Filter already-loaded entries by custom type.
pub fn custom_entries_from_slice<'a>(
    entries: &'a [Value],
    custom_type: &str,
) -> Vec<&'a Value> {
    entries
        .iter()
        .filter(|entry| {
            matches!(entry_type(entry), Some("custom" | "custom_message"))
                && custom_type_matches(entry, custom_type)
        })
        .collect()
}

fn walk_branch_from<'a>(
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

// ---------------------------------------------------------------------------
// actforce:backend
// ---------------------------------------------------------------------------

pub fn append_backend_entry(path: &Path, backend: &str) -> Result<()> {
    let parsed = AgentBackend::parse(backend)
        .ok_or_else(|| anyhow::anyhow!("invalid backend: {backend}"))?;
    append_custom_entry(
        path,
        BACKEND_CUSTOM_TYPE,
        json!({
            "version": 1,
            "backend": parsed.as_str(),
        }),
    )
}

pub fn set_session_backend(path: &Path, backend: AgentBackend) -> Result<()> {
    append_backend_entry(path, backend.as_str())
}

/// Effective backend from the active branch; defaults to QuickPI.
pub fn backend_from_entries(entries: &[Value], leaf_id: Option<&str>) -> AgentBackend {
    for entry in walk_branch_from(entries, leaf_id).into_iter().rev() {
        if entry_type(entry) != Some("custom") {
            continue;
        }
        let custom_type = entry.get("customType").and_then(Value::as_str);
        if !is_backend_type(custom_type) {
            continue;
        }
        if let Some(raw) = entry.pointer("/data/backend").and_then(Value::as_str) {
            if let Some(parsed) = AgentBackend::parse(raw) {
                return parsed;
            }
        }
    }
    AgentBackend::default()
}

pub fn session_backend(path: &Path) -> AgentBackend {
    let Ok(session) = read_session(path) else {
        return AgentBackend::default();
    };
    backend_from_entries(&session.entries, session.leaf_id().as_deref())
}

// ---------------------------------------------------------------------------
// actforce:tool-selection
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ToolSelection {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset: Option<String>,
    #[serde(default)]
    pub tools: Vec<String>,
}

impl ToolSelection {
    pub fn new(tools: Vec<String>, preset: Option<String>) -> Self {
        Self { preset, tools }
    }

    pub fn to_data(&self) -> Value {
        let mut obj = Map::new();
        obj.insert("version".into(), json!(1));
        if let Some(preset) = &self.preset {
            obj.insert("preset".into(), Value::String(preset.clone()));
        }
        obj.insert(
            "tools".into(),
            Value::Array(
                self.tools
                    .iter()
                    .map(|tool| Value::String(tool.clone()))
                    .collect(),
            ),
        );
        Value::Object(obj)
    }

    pub fn from_data(data: &Value) -> Option<Self> {
        let tools = data.get("tools").and_then(Value::as_array)?;
        let tools = tools
            .iter()
            .filter_map(|value| value.as_str().map(str::to_owned))
            .collect::<Vec<_>>();
        let preset = data
            .get("preset")
            .and_then(Value::as_str)
            .filter(|preset| !preset.is_empty())
            .map(str::to_owned);
        Some(Self { preset, tools })
    }
}

pub fn append_tool_selection_entry(path: &Path, selection: &ToolSelection) -> Result<()> {
    append_custom_entry(path, TOOL_SELECTION_CUSTOM_TYPE, selection.to_data())
}

/// Effective tool selection from the active branch; `None` means no explicit
/// selection has been recorded (all enabled tools apply).
pub fn tool_selection_from_entries(
    entries: &[Value],
    leaf_id: Option<&str>,
) -> Option<ToolSelection> {
    for entry in walk_branch_from(entries, leaf_id).into_iter().rev() {
        if entry_type(entry) != Some("custom") {
            continue;
        }
        let custom_type = entry.get("customType").and_then(Value::as_str);
        if !is_tool_selection_type(custom_type) {
            continue;
        }
        let data = entry.get("data")?;
        if let Some(selection) = ToolSelection::from_data(data) {
            return Some(selection);
        }
    }
    None
}

// ---------------------------------------------------------------------------
// actforce:compaction-settings
// ---------------------------------------------------------------------------

/// Effective auto-compaction switch from the active branch. Defaults to on.
pub fn auto_compaction_from_entries(entries: &[Value], leaf_id: Option<&str>) -> bool {
    for entry in walk_branch_from(entries, leaf_id).into_iter().rev() {
        if entry_type(entry) != Some("custom") {
            continue;
        }
        let custom_type = entry.get("customType").and_then(Value::as_str);
        if !is_compaction_settings_type(custom_type) {
            continue;
        }
        if let Some(enabled) = entry.pointer("/data/enabled").and_then(Value::as_bool) {
            return enabled;
        }
    }
    true
}

pub fn compaction_settings_data(enabled: bool) -> Value {
    json!({"version": 1, "enabled": enabled})
}

// ---------------------------------------------------------------------------
// actforce:checkpoints
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CheckpointKind {
    Baseline,
    Turn,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckpointFileChange {
    pub file_path: String,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub original_path: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckpointRecord {
    pub format: u32,
    pub cwd: String,
    pub kind: CheckpointKind,
    pub turn: u32,
    pub oid: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after_entry_id: Option<String>,
    pub message: String,
    pub created_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub files: Option<Vec<CheckpointFileChange>>,
}

impl CheckpointRecord {
    pub fn baseline(cwd: &Path, oid: String, after_entry_id: Option<String>) -> Self {
        Self {
            format: 1,
            cwd: cwd.to_string_lossy().into_owned(),
            kind: CheckpointKind::Baseline,
            turn: 0,
            oid,
            parent: None,
            after_entry_id,
            message: "actforce: session start".to_string(),
            created_at: now_iso(),
            files: None,
        }
    }

    pub fn turn(
        cwd: &Path,
        turn: u32,
        parent: String,
        oid: String,
        after_entry_id: Option<String>,
        message: String,
    ) -> Self {
        Self {
            format: 1,
            cwd: cwd.to_string_lossy().into_owned(),
            kind: CheckpointKind::Turn,
            turn,
            oid,
            parent: Some(parent),
            after_entry_id,
            message,
            created_at: now_iso(),
            files: None,
        }
    }
}

fn now_iso() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}

pub fn append_checkpoint_entry(path: &Path, record: &CheckpointRecord) -> Result<()> {
    append_custom_entry(
        path,
        CHECKPOINTS_CUSTOM_TYPE,
        serde_json::to_value(record)?,
    )
}

fn parse_checkpoint(entry: &Value) -> Option<CheckpointRecord> {
    if entry_type(entry) != Some("custom") || !custom_type_matches(entry, CHECKPOINTS_CUSTOM_TYPE) {
        return None;
    }
    let record: CheckpointRecord =
        serde_json::from_value(entry.get("data")?.clone()).ok()?;
    (record.format == 1 && !record.oid.is_empty()).then_some(record)
}

fn trim_checkpoint_epoch(mut records: Vec<CheckpointRecord>) -> Vec<CheckpointRecord> {
    if let Some(start) = records
        .iter()
        .rposition(|record| record.kind == CheckpointKind::Baseline)
    {
        records = records.split_off(start);
    }
    records
}

pub fn checkpoint_records_from_entries(entries: &[Value]) -> Vec<CheckpointRecord> {
    trim_checkpoint_epoch(entries.iter().filter_map(parse_checkpoint).collect())
}

pub fn checkpoint_records(path: &Path) -> Result<Vec<CheckpointRecord>> {
    let entries = read_session(path)?;
    Ok(checkpoint_records_from_entries(&entries.entries))
}

pub fn checkpoint_baseline(records: &[CheckpointRecord]) -> Option<&CheckpointRecord> {
    records
        .iter()
        .rev()
        .find(|record| record.kind == CheckpointKind::Baseline)
}

pub fn checkpoint_next_turn(records: &[CheckpointRecord]) -> u32 {
    records
        .iter()
        .filter(|record| record.kind == CheckpointKind::Turn)
        .map(|record| record.turn)
        .max()
        .unwrap_or(0)
        + 1
}

pub fn turn_checkpoints_from_entries(entries: &[Value]) -> Vec<CheckpointRecord> {
    checkpoint_records_from_entries(entries)
        .into_iter()
        .filter(|record| record.kind == CheckpointKind::Turn)
        .collect()
}

pub fn checkpoint_message_for(turn: u32, session_id: &str) -> String {
    format!("actforce: {} turn {turn}", session_short(session_id))
}

pub fn session_short(session_id: &str) -> String {
    session_id.chars().take(12).collect()
}

// ---------------------------------------------------------------------------
// actforce:process
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProcessStatusData {
    pub version: u32,
    pub id: String,
    pub status: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub content: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress: Option<u32>,
}

impl ProcessStatusData {
    pub fn new(
        id: impl Into<String>,
        status: impl Into<String>,
        kind: impl Into<String>,
        content: impl Into<String>,
        progress: Option<u32>,
    ) -> Self {
        Self {
            version: 1,
            id: id.into(),
            status: status.into(),
            kind: kind.into(),
            content: content.into(),
            progress,
        }
    }
}

pub fn append_process_entry(path: &Path, process: &ProcessStatusData) -> Result<()> {
    let details = serde_json::to_value(process)?;
    append_custom_message_entry(
        path,
        PROCESS_CUSTOM_TYPE,
        Value::String(process.content.clone()),
        true,
        details,
    )
}

// ---------------------------------------------------------------------------
// actforce:subagent-status / actforce:subagent-result
// ---------------------------------------------------------------------------

pub const RUNNING_SUBAGENT_STATUSES: &[&str] = &["queued", "starting", "running"];
pub const TERMINAL_SUBAGENT_STATUSES: &[&str] = &["completed", "failed", "aborted", "interrupted"];

pub fn normalize_subagent_status(status: &str) -> String {
    if RUNNING_SUBAGENT_STATUSES.contains(&status) {
        "interrupted".to_string()
    } else {
        status.to_string()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentStatusData {
    pub version: u32,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wake_parent: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

impl SubagentStatusData {
    pub fn new(status: impl Into<String>) -> Self {
        Self {
            version: 1,
            status: status.into(),
            run_id: None,
            wake_parent: None,
            parent_session_id: None,
            profile: None,
            description: None,
        }
    }

    pub fn with_relation(
        mut self,
        parent_session_id: Option<String>,
        profile: Option<String>,
        description: Option<String>,
    ) -> Self {
        self.parent_session_id = parent_session_id;
        self.profile = profile;
        self.description = description;
        self
    }

    pub fn with_run_id(mut self, run_id: Option<String>) -> Self {
        self.run_id = run_id;
        self
    }

    pub fn with_wake_parent(mut self, wake_parent: Option<bool>) -> Self {
        self.wake_parent = wake_parent;
        self
    }
}

pub fn append_subagent_status(path: &Path, data: &SubagentStatusData) -> Result<()> {
    append_custom_entry(
        path,
        SUBAGENT_STATUS_CUSTOM_TYPE,
        serde_json::to_value(data)?,
    )
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentResultData {
    pub version: u32,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    #[serde(default)]
    pub result: Option<String>,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completed_at: Option<String>,
}

impl SubagentResultData {
    pub fn new(status: impl Into<String>) -> Self {
        Self {
            version: 1,
            status: status.into(),
            run_id: None,
            result: None,
            error: None,
            completed_at: Some(now_iso()),
        }
    }

    pub fn completed(result: impl Into<String>) -> Self {
        Self {
            version: 1,
            status: "completed".to_string(),
            run_id: None,
            result: Some(result.into()),
            error: None,
            completed_at: Some(now_iso()),
        }
    }

    pub fn failed(error: impl Into<String>) -> Self {
        Self {
            version: 1,
            status: "failed".to_string(),
            run_id: None,
            result: None,
            error: Some(error.into()),
            completed_at: Some(now_iso()),
        }
    }

    pub fn with_run_id(mut self, run_id: Option<String>) -> Self {
        self.run_id = run_id;
        self
    }
}

pub fn append_subagent_result(path: &Path, data: &SubagentResultData) -> Result<()> {
    append_custom_entry(
        path,
        SUBAGENT_RESULT_CUSTOM_TYPE,
        serde_json::to_value(data)?,
    )
}

/// Terminal notification written into the *parent* session when a child
/// subagent finishes. Stored as a displayed `custom_message` so the transcript
/// projection exposes it as a `role: "custom"` message with `details`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentNotificationData {
    pub version: u32,
    pub child_session_id: String,
    #[serde(default)]
    pub parent_session_id: Option<String>,
    #[serde(default)]
    pub profile: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    pub status: String,
    #[serde(default)]
    pub result: Option<String>,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub duration_ms: Option<u64>,
    #[serde(default)]
    pub created_at: Option<String>,
    #[serde(default)]
    pub completed_at: Option<String>,
}

impl SubagentNotificationData {
    /// Plain-text body for the custom message. The structured fields live in
    /// `details`; this keeps legacy text-rendering paths readable.
    pub fn content_text(&self) -> String {
        if let Some(result) = self.result.as_deref().map(str::trim).filter(|text| !text.is_empty()) {
            return result.to_string();
        }
        if let Some(error) = self.error.as_deref().map(str::trim).filter(|text| !text.is_empty()) {
            return error.to_string();
        }
        format!("Subagent {}", self.status)
    }
}

/// Append a subagent completion notification after the parent session's
/// current leaf. Append-only, so an explicit branch leaf pointer is preserved
/// and extended rather than rewritten.
pub fn append_subagent_notification(
    path: &Path,
    data: &SubagentNotificationData,
) -> Result<()> {
    let content = data.content_text();
    append_custom_message_entry(
        path,
        SUBAGENT_NOTIFICATION_CUSTOM_TYPE,
        Value::String(content),
        true,
        serde_json::to_value(data)?,
    )
}

// ---------------------------------------------------------------------------
// actforce:subagent-event / actforce:subagent-event-ack (hidden control plane)
// ---------------------------------------------------------------------------

pub const SUBAGENT_EVENT_KIND_TERMINAL: &str = "terminal";
pub const SUBAGENT_EVENT_TEXT_MAX_CHARS: usize = 1000;
pub const SUBAGENT_EVENT_ACK_OUTCOMES: &[&str] =
    &["delivered", "suppressed", "overflow"];

pub fn is_valid_subagent_event_kind(kind: &str) -> bool {
    matches!(kind, "terminal" | "progress" | "question")
}

pub fn is_valid_subagent_event_ack_outcome(outcome: &str) -> bool {
    SUBAGENT_EVENT_ACK_OUTCOMES.contains(&outcome)
}

fn default_subagent_event_kind() -> String {
    SUBAGENT_EVENT_KIND_TERMINAL.to_string()
}

pub fn truncate_subagent_event_text(text: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let trimmed = text.trim();
    if trimmed.chars().count() <= max_chars {
        return trimmed.to_string();
    }
    let mut out: String = trimmed.chars().take(max_chars - 1).collect();
    out.push('…');
    out
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentEventData {
    pub version: u32,
    pub event_id: String,
    #[serde(default)]
    pub run_id: String,
    pub child_session_id: String,
    pub parent_session_id: String,
    #[serde(default = "default_subagent_event_kind")]
    pub kind: String,
    pub status: String,
    #[serde(default)]
    pub profile: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub summary: Option<String>,
    #[serde(default)]
    pub error: Option<String>,
    pub created_at: String,
    #[serde(default)]
    pub wake: bool,
}

impl SubagentEventData {
    pub fn is_terminal(&self) -> bool {
        self.kind == SUBAGENT_EVENT_KIND_TERMINAL
    }

    fn bounded(mut self) -> Self {
        self.summary = self
            .summary
            .map(|text| truncate_subagent_event_text(&text, SUBAGENT_EVENT_TEXT_MAX_CHARS));
        self.error = self
            .error
            .map(|text| truncate_subagent_event_text(&text, SUBAGENT_EVENT_TEXT_MAX_CHARS));
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentEventAckData {
    pub version: u32,
    pub event_id: String,
    pub acked_at: String,
    pub outcome: String,
}

impl SubagentEventAckData {
    pub fn new(event_id: impl Into<String>, outcome: impl Into<String>) -> Result<Self> {
        let outcome = outcome.into();
        if !is_valid_subagent_event_ack_outcome(&outcome) {
            bail!("invalid subagent event ack outcome: {outcome}");
        }
        Ok(Self {
            version: 1,
            event_id: event_id.into(),
            acked_at: now_iso(),
            outcome,
        })
    }

    pub fn delivered(event_id: impl Into<String>) -> Self {
        Self {
            version: 1,
            event_id: event_id.into(),
            acked_at: now_iso(),
            outcome: "delivered".to_string(),
        }
    }
}

/// Append a hidden terminal event to a parent session. Event entries are
/// plain `custom` entries (never `custom_message`), so they stay out of the
/// model context and transcript UI.
pub fn append_subagent_event(path: &Path, data: &SubagentEventData) -> Result<()> {
    let mut normalized = data.clone().bounded();
    normalized.event_id = normalized.event_id.trim().to_string();
    if normalized.event_id.is_empty() {
        bail!("subagent event_id is required");
    }
    if !is_valid_subagent_event_kind(&normalized.kind) {
        bail!("invalid subagent event kind: {}", normalized.kind);
    }
    normalized.version = if normalized.version == 0 {
        1
    } else {
        normalized.version
    };
    append_custom_entry(
        path,
        SUBAGENT_EVENT_CUSTOM_TYPE,
        serde_json::to_value(&normalized)?,
    )
}

/// Append an idempotent ack for a subagent event. Re-acking an already
/// acknowledged event is a no-op and does not append another entry.
pub fn append_subagent_event_ack(path: &Path, data: &SubagentEventAckData) -> Result<()> {
    let event_id = data.event_id.trim();
    if event_id.is_empty() {
        bail!("subagent event_id is required");
    }
    if !is_valid_subagent_event_ack_outcome(&data.outcome) {
        bail!("invalid subagent event ack outcome: {}", data.outcome);
    }
    if subagent_event_acked(path, event_id)? {
        return Ok(());
    }
    let mut normalized = data.clone();
    normalized.event_id = event_id.to_string();
    normalized.version = if normalized.version == 0 {
        1
    } else {
        normalized.version
    };
    append_custom_entry(
        path,
        SUBAGENT_EVENT_ACK_CUSTOM_TYPE,
        serde_json::to_value(&normalized)?,
    )
}

fn parse_subagent_event(entry: &Value) -> Option<SubagentEventData> {
    if entry.get("type").and_then(Value::as_str) != Some("custom") {
        return None;
    }
    if !custom_type_matches(entry, SUBAGENT_EVENT_CUSTOM_TYPE) {
        return None;
    }
    let data = entry.get("data")?;
    match serde_json::from_value::<SubagentEventData>(data.clone()) {
        Ok(event)
            if !event.event_id.trim().is_empty()
                && is_valid_subagent_event_kind(&event.kind) =>
        {
            Some(event.bounded())
        }
        Ok(event) => {
            tracing::warn!(
                parent_session_id = %event.parent_session_id,
                child_session_id = %event.child_session_id,
                run_id = %event.run_id,
                event_id = %event.event_id,
                status = %event.status,
                kind = %event.kind,
                "ignoring invalid subagent event entry"
            );
            None
        }
        Err(error) => {
            tracing::warn!(%error, "skipping malformed subagent event entry");
            None
        }
    }
}

fn parse_subagent_event_ack(entry: &Value) -> Option<SubagentEventAckData> {
    if entry.get("type").and_then(Value::as_str) != Some("custom") {
        return None;
    }
    if !custom_type_matches(entry, SUBAGENT_EVENT_ACK_CUSTOM_TYPE) {
        return None;
    }
    let data = entry.get("data")?;
    match serde_json::from_value::<SubagentEventAckData>(data.clone()) {
        Ok(ack) if !ack.event_id.trim().is_empty() => Some(ack),
        Ok(_) => None,
        Err(error) => {
            tracing::warn!(%error, "skipping malformed subagent event ack entry");
            None
        }
    }
}

pub fn subagent_events_from_entries(entries: &[Value]) -> Vec<SubagentEventData> {
    entries.iter().filter_map(parse_subagent_event).collect()
}

pub fn subagent_event_acks_from_entries(entries: &[Value]) -> Vec<SubagentEventAckData> {
    entries
        .iter()
        .filter_map(parse_subagent_event_ack)
        .collect()
}

/// Scan a parent's entries in append order and return un-acked events.
/// Duplicate `event_id`s are collapsed to their first occurrence.
pub fn pending_subagent_events_from_entries(entries: &[Value]) -> Vec<SubagentEventData> {
    let acked: HashSet<String> = subagent_event_acks_from_entries(entries)
        .into_iter()
        .map(|ack| ack.event_id)
        .collect();
    let mut seen = HashSet::new();
    let mut pending = Vec::new();
    for event in subagent_events_from_entries(entries) {
        if !seen.insert(event.event_id.clone()) {
            continue;
        }
        if acked.contains(&event.event_id) {
            continue;
        }
        pending.push(event);
    }
    pending
}

pub fn subagent_events(path: &Path) -> Result<Vec<SubagentEventData>> {
    let session = read_session(path)?;
    Ok(subagent_events_from_entries(&session.entries))
}

pub fn subagent_event_acks(path: &Path) -> Result<Vec<SubagentEventAckData>> {
    let session = read_session(path)?;
    Ok(subagent_event_acks_from_entries(&session.entries))
}

pub fn pending_subagent_events(path: &Path) -> Result<Vec<SubagentEventData>> {
    let session = read_session(path)?;
    Ok(pending_subagent_events_from_entries(&session.entries))
}

pub fn subagent_event_acked(path: &Path, event_id: &str) -> Result<bool> {
    Ok(subagent_event_acks(path)?
        .iter()
        .any(|ack| ack.event_id == event_id))
}

#[allow(dead_code)]
fn _assert_anyhow_macro_available() -> Result<()> {
    if false {
        bail!("unreachable");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::AgentBackend;
    use crate::sessions::codec::{entry_parent_id, read_session};
    use crate::sessions::repo_ops::create_session_file;
    use crate::sessions::SessionConfig;

    fn temp_session() -> (tempfile::TempDir, std::path::PathBuf) {
        let temp = tempfile::tempdir().unwrap();
        let config = SessionConfig::from_data_root(temp.path());
        let cwd = temp.path().join("project");
        std::fs::create_dir_all(&cwd).unwrap();
        let path = create_session_file(&config, &cwd).unwrap();
        (temp, path)
    }

    #[test]
    fn backend_entries_round_trip_and_last_wins() {
        let (_temp, path) = temp_session();
        assert_eq!(session_backend(&path), AgentBackend::QuickPi);
        append_backend_entry(&path, "agentcore").unwrap();
        assert_eq!(session_backend(&path), AgentBackend::AgentCore);
        set_session_backend(&path, AgentBackend::QuickPi).unwrap();
        assert_eq!(session_backend(&path), AgentBackend::QuickPi);
        let entries = custom_entries(&path, BACKEND_CUSTOM_TYPE).unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[1]["data"]["backend"], "quickpi");
        assert_eq!(entries[1]["data"]["version"], 1);
        assert!(append_backend_entry(&path, "unknown").is_err());
    }

    #[test]
    fn tool_selection_round_trips_with_preset() {
        let (_temp, path) = temp_session();
        assert!(tool_selection_from_entries(&read_session(&path).unwrap().entries, None).is_none());
        let selection = ToolSelection::new(
            vec!["read".into(), "grep".into(), "find".into(), "ls".into()],
            Some("readonly".into()),
        );
        append_tool_selection_entry(&path, &selection).unwrap();
        let session = read_session(&path).unwrap();
        let resolved = tool_selection_from_entries(&session.entries, None).unwrap();
        assert_eq!(resolved, selection);
        assert_eq!(resolved.preset.as_deref(), Some("readonly"));
        assert_eq!(resolved.tools.len(), 4);
    }

    #[test]
    fn checkpoint_entries_parse_turns_and_reset_epochs() {
        let (_temp, path) = temp_session();
        let cwd = std::path::Path::new("/repo");
        let baseline = CheckpointRecord::baseline(cwd, "b0".into(), None);
        append_checkpoint_entry(&path, &baseline).unwrap();
        let mut turn = CheckpointRecord::turn(
            cwd,
            1,
            "b0".into(),
            "t1".into(),
            Some("e1".into()),
            checkpoint_message_for(1, "abcdef1234567890"),
        );
        turn.files = Some(vec![
            CheckpointFileChange {
                file_path: "/repo/a.txt".into(),
                status: "modified".into(),
                original_path: None,
            },
            CheckpointFileChange {
                file_path: "/repo/b.txt".into(),
                status: "renamed".into(),
                original_path: Some("/repo/old.txt".into()),
            },
        ]);
        append_checkpoint_entry(&path, &turn).unwrap();
        let records = checkpoint_records(&path).unwrap();
        assert_eq!(records.len(), 2);
        assert_eq!(records[0].kind, CheckpointKind::Baseline);
        assert_eq!(records[0].message, "actforce: session start");
        assert_eq!(records[1].files.as_ref().unwrap().len(), 2);
        assert_eq!(records[1].message, "actforce: abcdef123456 turn 1");
        let turns = turn_checkpoints_from_entries(&read_session(&path).unwrap().entries);
        assert_eq!(turns.len(), 1);
        assert_eq!(turns[0].oid, "t1");

        append_checkpoint_entry(
            &path,
            &CheckpointRecord::baseline(cwd, "b-new".into(), Some("x".into())),
        )
        .unwrap();
        let records = checkpoint_records(&path).unwrap();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].oid, "b-new");

        // Malformed checkpoint data is ignored rather than breaking the list.
        append_custom_entry(
            &path,
            CHECKPOINTS_CUSTOM_TYPE,
            json!({"format": 2, "cwd": "/repo", "kind": "turn", "turn": 1, "oid": "bad", "message": "x", "createdAt": "x"}),
        )
        .unwrap();
        assert_eq!(checkpoint_records(&path).unwrap().len(), 1);
    }

    #[test]
    fn process_entry_is_a_displayed_custom_message() {
        let (_temp, path) = temp_session();
        let process = ProcessStatusData::new(
            "agcore-step-1",
            "completed",
            "success",
            "检索完成",
            Some(100),
        );
        append_process_entry(&path, &process).unwrap();
        let session = read_session(&path).unwrap();
        let entry = session.entries.last().unwrap();
        assert_eq!(entry["type"], "custom_message");
        assert_eq!(entry["customType"], "actforce:process");
        assert_eq!(entry["content"], "检索完成");
        assert_eq!(entry["display"], true);
        assert_eq!(entry["details"]["id"], "agcore-step-1");
        assert_eq!(entry["details"]["type"], "success");
        assert_eq!(entry["details"]["progress"], 100);
    }

    #[test]
    fn subagent_status_and_result_chain_onto_the_previous_leaf() {
        let (_temp, path) = temp_session();
        let mut status = SubagentStatusData::new("running").with_relation(
            Some("parent-1".into()),
            Some("explore".into()),
            Some("inspect code".into()),
        );
        status.version = 1;
        append_subagent_status(&path, &status).unwrap();
        let result = SubagentResultData::completed("found 2 issues");
        append_subagent_result(&path, &result).unwrap();
        let session = read_session(&path).unwrap();
        assert_eq!(session.entries.len(), 2);
        let first = session.entries.first().unwrap();
        assert_eq!(entry_parent_id(first), None);
        let second = session.entries.last().unwrap();
        assert_eq!(entry_parent_id(second), first.get("id").and_then(Value::as_str).map(str::to_owned));
        assert_eq!(second["customType"], "actforce:subagent-result");
        assert_eq!(second["data"]["status"], "completed");
        assert_eq!(second["data"]["result"], "found 2 issues");
        assert_eq!(normalize_subagent_status("running"), "interrupted");
        assert_eq!(normalize_subagent_status("completed"), "completed");
    }

    #[test]
    fn subagent_run_id_round_trips_and_legacy_defaults_to_none() {
        let legacy_status: SubagentStatusData = serde_json::from_value(json!({
            "version": 1,
            "status": "completed",
            "parentSessionId": "parent-1"
        }))
        .unwrap();
        assert_eq!(legacy_status.run_id, None);
        let legacy_result: SubagentResultData = serde_json::from_value(json!({
            "version": 1,
            "status": "completed",
            "result": "old result"
        }))
        .unwrap();
        assert_eq!(legacy_result.run_id, None);

        let status = SubagentStatusData::new("running").with_run_id(Some("run-1".into()));
        let value = serde_json::to_value(&status).unwrap();
        assert_eq!(value["runId"], json!("run-1"));
        let result = SubagentResultData::completed("ok").with_run_id(Some("run-1".into()));
        let value = serde_json::to_value(&result).unwrap();
        assert_eq!(value["runId"], json!("run-1"));

        let without_run = serde_json::to_value(SubagentStatusData::new("queued")).unwrap();
        assert!(without_run.get("runId").is_none());
    }

    #[test]
    fn subagent_notification_is_appended_as_visible_custom_message() {
        let (_temp, path) = temp_session();
        // Simulate a branch pointer that is not the latest physical entry.
        let user = json!({
            "type": "message", "id": "u1", "parentId": null,
            "timestamp": "2026-01-01T00:00:00.000Z",
            "message": {"role": "user", "content": "hello"}
        });
        let assistant = json!({
            "type": "message", "id": "a1", "parentId": "u1",
            "timestamp": "2026-01-01T00:00:01.000Z",
            "message": {"role": "assistant", "content": [{"type": "text", "text": "hi"}]}
        });
        crate::sessions::append_lines(&path, &[user, assistant]).unwrap();
        crate::sessions::append_leaf_pointer(&path, Some("u1")).unwrap();
        let notification = SubagentNotificationData {
            version: 1,
            child_session_id: "child-1".into(),
            parent_session_id: Some("parent-1".into()),
            profile: Some("explore".into()),
            description: Some("Inspect".into()),
            status: "completed".into(),
            result: Some("looks good".into()),
            error: None,
            duration_ms: Some(1234),
            created_at: Some("2026-01-01T00:00:00.000Z".into()),
            completed_at: Some("2026-01-01T00:00:01.234Z".into()),
        };
        append_subagent_notification(&path, &notification).unwrap();

        let session = read_session(&path).unwrap();
        let emitted = session.entries.last().unwrap();
        assert_eq!(emitted["type"], "custom_message");
        assert_eq!(emitted["customType"], SUBAGENT_NOTIFICATION_CUSTOM_TYPE);
        assert_eq!(emitted["content"], "looks good");
        assert_eq!(emitted["display"], true);
        // Appended after the selected branch leaf (`u1`), not the old tip.
        assert_eq!(entry_parent_id(emitted).as_deref(), Some("u1"));
        assert_eq!(session.leaf_id().as_deref(), emitted["id"].as_str());
        let found = custom_entries(&path, SUBAGENT_NOTIFICATION_CUSTOM_TYPE).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0]["details"]["childSessionId"], "child-1");
        assert_eq!(found[0]["details"]["status"], "completed");
        assert_eq!(found[0]["details"]["result"], "looks good");
        assert_eq!(found[0]["details"]["durationMs"], 1234);
        assert_eq!(found[0]["details"]["error"], Value::Null);
    }

    fn event(event_id: &str, summary: Option<String>, error: Option<String>) -> SubagentEventData {
        SubagentEventData {
            version: 1,
            event_id: event_id.into(),
            run_id: "run-1".into(),
            child_session_id: "child-1".into(),
            parent_session_id: "parent-1".into(),
            kind: "terminal".into(),
            status: "completed".into(),
            profile: "general".into(),
            description: "Inspect".into(),
            summary,
            error,
            created_at: "2026-01-01T00:00:00.000Z".into(),
            wake: true,
        }
    }

    #[test]
    fn subagent_event_fields_round_trip_and_text_is_bounded() {
        let (_temp, path) = temp_session();
        let long_summary = "a".repeat(1500);
        let long_error = "b".repeat(1500);
        let data = event("evt_1", Some(long_summary), Some(long_error));
        append_subagent_event(&path, &data).unwrap();
        let entries = custom_entries(&path, SUBAGENT_EVENT_CUSTOM_TYPE).unwrap();
        assert_eq!(entries.len(), 1);
        let entry = &entries[0];
        assert_eq!(entry["type"], "custom");
        assert_eq!(entry["customType"], SUBAGENT_EVENT_CUSTOM_TYPE);
        let emitted = &entry["data"];
        for key in [
            "version",
            "eventId",
            "runId",
            "childSessionId",
            "parentSessionId",
            "kind",
            "status",
            "profile",
            "description",
            "summary",
            "error",
            "createdAt",
            "wake",
        ] {
            assert!(emitted.get(key).is_some(), "missing {key}: {emitted}");
        }
        let parsed = subagent_events(&path).unwrap();
        assert_eq!(parsed.len(), 1);
        let parsed = &parsed[0];
        assert_eq!(parsed.kind, "terminal");
        assert!(parsed.is_terminal());
        assert!(parsed.wake);
        let summary = parsed.summary.as_deref().unwrap();
        let error = parsed.error.as_deref().unwrap();
        assert!(summary.chars().count() <= 1000);
        assert!(error.chars().count() <= 1000);
        assert!(summary.ends_with('…'));
        assert!(error.ends_with('…'));

        let short = event("evt_short", Some("  short  ".into()), None);
        append_subagent_event(&path, &short).unwrap();
        let events = subagent_events(&path).unwrap();
        assert_eq!(events[1].summary.as_deref(), Some("short"));
        assert_eq!(events[1].error, None);
    }

    #[test]
    fn pending_events_dedupe_and_ack_is_idempotent() {
        let (_temp, path) = temp_session();
        append_subagent_event(&path, &event("evt_1", Some("one".into()), None)).unwrap();
        append_subagent_event(&path, &event("evt_1", Some("duplicate".into()), None)).unwrap();
        append_subagent_event(&path, &event("evt_2", Some("two".into()), None)).unwrap();
        let pending = pending_subagent_events(&path).unwrap();
        let ids: Vec<&str> = pending.iter().map(|event| event.event_id.as_str()).collect();
        assert_eq!(ids, vec!["evt_1", "evt_2"]);
        assert_eq!(pending[0].summary.as_deref(), Some("one"));

        let ack = SubagentEventAckData::new("evt_1", "delivered").unwrap();
        append_subagent_event_ack(&path, &ack).unwrap();
        append_subagent_event_ack(&path, &ack).unwrap();
        let acks = custom_entries(&path, SUBAGENT_EVENT_ACK_CUSTOM_TYPE).unwrap();
        assert_eq!(acks.len(), 1);
        assert_eq!(acks[0]["type"], "custom");
        let stored = subagent_event_acks(&path).unwrap();
        assert_eq!(stored.len(), 1);
        assert_eq!(stored[0].event_id, "evt_1");
        assert_eq!(stored[0].outcome, "delivered");
        assert_eq!(stored[0].version, 1);
        assert!(!stored[0].acked_at.is_empty());
        assert!(subagent_event_acked(&path, "evt_1").unwrap());
        assert!(!subagent_event_acked(&path, "evt_2").unwrap());

        let pending = pending_subagent_events(&path).unwrap();
        let ids: Vec<&str> = pending.iter().map(|event| event.event_id.as_str()).collect();
        assert_eq!(ids, vec!["evt_2"]);

        // Invalid outcomes are rejected before writing.
        let err = SubagentEventAckData::new("evt_2", "bogus").unwrap_err();
        assert!(err.to_string().contains("invalid subagent event ack outcome"));
        let mut bad = ack.clone();
        bad.event_id = "evt_2".into();
        bad.outcome = "bogus".into();
        assert!(append_subagent_event_ack(&path, &bad).is_err());
        assert_eq!(pending_subagent_events(&path).unwrap().len(), 1);
    }

    #[test]
    fn hidden_subagent_event_entries_do_not_enter_context_projection() {
        let (_temp, path) = temp_session();
        append_subagent_event(&path, &event("evt_1", Some("summary".into()), None)).unwrap();
        append_subagent_event_ack(
            &path,
            &SubagentEventAckData::new("evt_1", "delivered").unwrap(),
        )
        .unwrap();
        let session = read_session(&path).unwrap();
        assert!(session
            .entries
            .iter()
            .all(|entry| entry["type"] == "custom"));
        let context = crate::sessions::build_context(
            "session-1",
            &session.entries,
            session.leaf_id().as_deref(),
            50,
            None,
            false,
            false,
        );
        assert!(context.messages.is_empty(), "{:?}", context.messages);
        assert!(context.entry_ids.is_empty(), "{:?}", context.entry_ids);
        // Session-list projection also ignores hidden control-plane entries.
        let info = crate::sessions::read_session_info(&path).unwrap();
        assert!(info.relation.is_none());
        assert!(info.parent_session_id.is_none());
        assert!(info.subagent_status.is_none());
        assert_eq!(info.message_count, 0);
    }
}
