//! Pi v3 JSONL codec and harness `Entry`/`AgentMessage` conversion.

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::time::SystemTime;

use anyhow::{anyhow, Context, Result};
use chrono::{DateTime, SecondsFormat, TimeZone, Utc};
use quickpi_agent::message::AgentMessage;
use quickpi_ai::types::{
    Api, AssistantMessage, Content, StopReason, Usage,
};
use quickpi_harness::error::{SessionError, SessionResult};
use quickpi_harness::session::types::{
    EntryBase, MessageEntry,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::sessions::custom::is_tool_selection_type;
use crate::sessions::repo_ops::SessionFile;

pub use quickpi_harness::session::types::Entry;

/// Sentinel names used internally by the harness for “no tools”. They must
/// never be written into the pi-compatible v3 file.
pub const NO_TOOLS_SENTINEL: &str = "__actforce_no_tools__";
const LEGACY_NO_TOOLS_SENTINEL: &str = "__pi_star_no_tools__";

/// Append-only control line recording the active leaf/branch of a session.
/// It is not an entry and is filtered out by `read_session`; appends after the
/// pointer automatically advance the active leaf (the newest entry wins).
pub const LEAF_POINTER_TYPE: &str = "leaf_pointer";

pub fn is_no_tools_sentinel(name: &str) -> bool {
    name == NO_TOOLS_SENTINEL || name == LEGACY_NO_TOOLS_SENTINEL
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SessionHeader {
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub version: Option<u32>,
    pub id: String,
    pub timestamp: String,
    pub cwd: String,
    #[serde(default)]
    pub parent_session: Option<String>,
}

pub fn read_header(path: &Path) -> Result<SessionHeader> {
    let file = fs::File::open(path).with_context(|| format!("open {}", path.display()))?;
    let mut reader = BufReader::new(file);
    let mut line = String::new();
    reader.read_line(&mut line)?;
    let header: SessionHeader = serde_json::from_str(line.trim())
        .with_context(|| format!("parse session header {}", path.display()))?;
    if header.kind != "session" {
        return Err(anyhow!("{} is not a pi session", path.display()));
    }
    Ok(header)
}

pub fn parse_session_line(line: &[u8], path: &Path, entries: &mut Vec<Value>) {
    if line.iter().all(|byte| byte.is_ascii_whitespace()) {
        return;
    }
    match serde_json::from_slice::<Value>(line) {
        Ok(value) if value.get("type").and_then(Value::as_str) == Some("session") => {}
        Ok(value) if value.get("type").and_then(Value::as_str) == Some(LEAF_POINTER_TYPE) => {}
        Ok(value) => entries.push(value),
        Err(error) => {
            tracing::warn!(path = %path.display(), %error, "skipping invalid session line");
        }
    }
}

pub fn read_session(path: &Path) -> Result<SessionFile> {
    let header = read_header(path)?;
    let file = fs::File::open(path).with_context(|| format!("open {}", path.display()))?;
    let reader = BufReader::new(file);
    let mut entries: Vec<Value> = Vec::new();
    // (entry count when the pointer line was written, target leaf id)
    let mut last_pointer: Option<(usize, Option<String>)> = None;
    for line in reader.lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        match serde_json::from_str::<Value>(line.trim()) {
            Ok(value) => match value.get("type").and_then(Value::as_str) {
                Some("session") => {}
                Some(LEAF_POINTER_TYPE) => {
                    let target = value
                        .get("leafId")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|id| !id.is_empty())
                        .map(str::to_owned);
                    last_pointer = Some((entries.len(), target));
                }
                Some(_) => entries.push(value),
                None => entries.push(value),
            },
            Err(error) => {
                tracing::warn!(path = %path.display(), %error, "skipping invalid session line");
            }
        }
    }
    let entry_ids: std::collections::HashSet<&str> = entries
        .iter()
        .filter_map(|entry| entry.get("id").and_then(Value::as_str))
        .collect();
    let leaf_id_value = match last_pointer {
        // Entries appended after the pointer continue from that leaf, so the
        // newest entry is the active leaf.
        Some((pointer_entries, _)) if entries.len() > pointer_entries => {
            entries.last().and_then(entry_id)
        }
        Some((_, Some(target))) if entry_ids.contains(target.as_str()) => Some(target),
        _ => entries.last().and_then(entry_id),
    };
    Ok(SessionFile {
        path: path.to_path_buf(),
        header,
        entries,
        leaf_id_value,
    })
}

/// Persist the active leaf pointer as an append-only control line.
pub fn append_leaf_pointer(path: &Path, leaf_id: Option<&str>) -> Result<()> {
    let value = json!({
        "type": LEAF_POINTER_TYPE,
        "leafId": leaf_id,
        "timestamp": Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true),
    });
    append_lines(path, &[value])
}

pub fn read_entry(path: &Path, wanted: &str) -> Result<Option<Value>> {
    let file = fs::File::open(path).with_context(|| format!("open {}", path.display()))?;
    let reader = BufReader::new(file);
    for line in reader.lines() {
        let line = line?;
        if line.trim().is_empty() || !line.contains(wanted) {
            continue;
        }
        let Ok(value) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if value.get("type").and_then(Value::as_str) == Some("session") {
            continue;
        }
        if entry_id(&value).as_deref() == Some(wanted) {
            return Ok(Some(value));
        }
    }
    Ok(None)
}

pub fn append_lines(path: &Path, values: &[Value]) -> Result<()> {
    // Serialize appends across concurrent writers (e.g. multiple child
    // subagents settling into the same parent session, plus the wake
    // dispatcher's acks). O_APPEND alone is not enough because a JSON value is
    // written through several syscalls and can interleave with another line.
    static APPEND_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = APPEND_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .with_context(|| format!("open {}", path.display()))?;
    for value in values {
        serde_json::to_writer(&mut file, value)?;
        file.write_all(b"\n")?;
    }
    file.flush()?;
    Ok(())
}

pub fn new_entry(kind: &str, parent_id: Option<&str>, extra: Map<String, Value>) -> Value {
    let mut map = Map::new();
    map.insert("type".into(), Value::String(kind.to_string()));
    for (key, value) in extra {
        map.insert(key, value);
    }
    map.insert("id".into(), Value::String(short_id()));
    map.insert(
        "parentId".into(),
        parent_id.map_or(Value::Null, |id| Value::String(id.to_string())),
    );
    map.insert(
        "timestamp".into(),
        Value::String(Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)),
    );
    Value::Object(map)
}

pub fn entry_id(entry: &Value) -> Option<String> {
    entry
        .get("id")
        .and_then(Value::as_str)
        .map(str::to_owned)
}

pub fn entry_parent_id(entry: &Value) -> Option<String> {
    match entry.get("parentId") {
        Some(Value::String(id)) => Some(id.clone()),
        _ => None,
    }
}

pub fn entry_type(entry: &Value) -> Option<&str> {
    entry.get("type").and_then(Value::as_str)
}

pub fn message_text(entry: &Value) -> String {
    let message = entry.get("message").unwrap_or(entry);
    let content = message.get("content");
    match content {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(blocks)) => blocks
            .iter()
            .filter_map(|block| {
                if block.get("type").and_then(Value::as_str) == Some("text") {
                    block.get("text").and_then(Value::as_str)
                } else {
                    None
                }
            })
            .collect::<Vec<_>>()
            .join(" "),
        _ => String::new(),
    }
}

pub fn parse_iso_ms(value: &str) -> i64 {
    DateTime::parse_from_rfc3339(value)
        .map(|date| date.timestamp_millis())
        .unwrap_or(0)
}

pub fn ms_to_iso(ms: i64) -> String {
    Utc.timestamp_millis_opt(ms)
        .single()
        .unwrap_or_else(Utc::now)
        .to_rfc3339_opts(SecondsFormat::Millis, true)
}

pub fn format_time(time: SystemTime) -> String {
    let datetime: DateTime<Utc> = time.into();
    datetime.to_rfc3339_opts(SecondsFormat::Millis, true)
}

pub fn parse_timestamp(entry: &Value) -> Option<i64> {
    entry
        .pointer("/message/timestamp")
        .and_then(Value::as_i64)
        .or_else(|| {
            entry
                .get("timestamp")
                .and_then(Value::as_str)
                .and_then(|t| DateTime::parse_from_rfc3339(t).ok())
                .map(|t| t.timestamp_millis())
        })
}

pub fn short_id() -> String {
    uuid::Uuid::new_v4()
        .simple()
        .to_string()
        .chars()
        .take(8)
        .collect()
}

// ---------------------------------------------------------------------------
// AgentMessage <-> pi v3 message shape
// ---------------------------------------------------------------------------

pub fn message_to_v3(message: &AgentMessage) -> Value {
    let mut value = serde_json::to_value(message).unwrap_or(Value::Null);
    let Some(obj) = value.as_object_mut() else {
        return value;
    };
    let kind = obj
        .remove("kind")
        .and_then(|kind| kind.as_str().map(str::to_owned))
        .unwrap_or_default();
    if kind != "custom" {
        if let Some(stop) = value.get("stopReason").and_then(Value::as_str) {
            let normalized = match stop {
                "tooluse" => Some("toolUse"),
                _ => None,
            };
            if let Some(normalized) = normalized {
                if let Some(obj) = value.as_object_mut() {
                    obj.insert(
                        "stopReason".into(),
                        Value::String(normalized.to_string()),
                    );
                }
            }
        }
        return value;
    }

    let role = obj
        .remove("role")
        .and_then(|role| role.as_str().map(str::to_owned))
        .unwrap_or_else(|| "custom".to_string());
    let content = obj.remove("content").unwrap_or(Value::Null);
    let data = obj.remove("data").unwrap_or(Value::Null);
    let timestamp = obj.remove("timestamp").unwrap_or(Value::Null);

    if role == "bashExecution" {
        let mut out = data.as_object().cloned().unwrap_or_default();
        out.insert("role".into(), Value::String("bashExecution".into()));
        out.insert("timestamp".into(), timestamp);
        return Value::Object(out);
    }

    let content = match content {
        Value::Array(items) => Value::Array(
            items
                .into_iter()
                .filter(|block| {
                    matches!(
                        block.get("type").and_then(Value::as_str),
                        Some("text" | "image")
                    )
                })
                .collect(),
        ),
        other => other,
    };
    let display = data
        .get("display")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    json!({
        "role": "custom",
        "customType": role,
        "content": content,
        "display": display,
        "details": data,
        "timestamp": timestamp,
    })
}

pub fn message_from_v3(value: &Value, fallback_timestamp: i64) -> Result<AgentMessage, String> {
    let role = value
        .get("role")
        .and_then(Value::as_str)
        .ok_or_else(|| "message missing role".to_string())?;
    match role {
        "user" => {
            let mut obj = value
                .as_object()
                .cloned()
                .ok_or_else(|| "message is not an object".to_string())?;
            obj.insert("kind".into(), Value::String("user".into()));
            obj.entry("timestamp").or_insert(json!(fallback_timestamp));
            obj.entry("content").or_insert(json!(""));
            serde_json::from_value(Value::Object(obj)).map_err(|error| error.to_string())
        }
        "assistant" => {
            let mut obj = value
                .as_object()
                .cloned()
                .ok_or_else(|| "message is not an object".to_string())?;
            obj.insert("kind".into(), Value::String("assistant".into()));
            obj.entry("timestamp").or_insert(json!(fallback_timestamp));
            obj.entry("api").or_insert(json!("openai-completions"));
            obj.entry("provider").or_insert(json!(""));
            obj.entry("model").or_insert(json!(""));
            let stop = obj
                .get("stopReason")
                .and_then(Value::as_str)
                .unwrap_or("stop")
                .to_string();
            let stop = match stop.as_str() {
                "toolUse" => "tooluse".to_string(),
                _ => stop,
            };
            obj.insert("stopReason".into(), Value::String(stop));
            obj.entry("usage")
                .or_insert_with(|| serde_json::to_value(Usage::zero()).unwrap_or(Value::Null));
            let content = obj.remove("content").unwrap_or_else(|| json!([]));
            let content = match content {
                Value::String(text) => json!([{ "type": "text", "text": text }]),
                Value::Array(blocks) => Value::Array(
                    blocks
                        .into_iter()
                        .map(|mut block| {
                            if block.get("type").and_then(Value::as_str) == Some("toolCall") {
                                let id = block
                                    .get("id")
                                    .cloned()
                                    .or_else(|| block.get("toolCallId").cloned())
                                    .unwrap_or(Value::String(String::new()));
                                let name = block
                                    .get("name")
                                    .cloned()
                                    .or_else(|| block.get("toolName").cloned())
                                    .unwrap_or(Value::String(String::new()));
                                let arguments = block
                                    .get("arguments")
                                    .cloned()
                                    .or_else(|| block.get("input").cloned())
                                    .filter(|v| v.is_object())
                                    .unwrap_or_else(|| json!({}));
                                if let Some(map) = block.as_object_mut() {
                                    map.insert("id".into(), id);
                                    map.insert("name".into(), name);
                                    map.insert("arguments".into(), arguments);
                                    map.remove("rawInput");
                                }
                            }
                            block
                        })
                        .collect(),
                ),
                Value::Null => json!([]),
                other => other,
            };
            obj.insert("content".into(), content);
            serde_json::from_value(Value::Object(obj)).map_err(|error| error.to_string())
        }
        "toolResult" => {
            let mut obj = value
                .as_object()
                .cloned()
                .ok_or_else(|| "message is not an object".to_string())?;
            obj.insert("kind".into(), Value::String("tool_result".into()));
            obj.entry("timestamp").or_insert(json!(fallback_timestamp));
            obj.entry("toolCallId").or_insert(json!(""));
            obj.entry("toolName").or_insert(json!(""));
            obj.entry("content").or_insert(json!([]));
            obj.entry("isError").or_insert(json!(false));
            let content = obj.remove("content").unwrap_or_else(|| json!([]));
            if let Value::String(text) = &content {
                obj.insert(
                    "content".into(),
                    json!([{ "type": "text", "text": text.clone() }]),
                );
            } else {
                obj.insert("content".into(), content);
            }
            serde_json::from_value(Value::Object(obj)).map_err(|error| error.to_string())
        }
        "bashExecution" => {
            let mut data = value.as_object().cloned().unwrap_or_default();
            data.remove("role");
            data.remove("timestamp");
            Ok(AgentMessage::Custom(quickpi_agent::message::CustomMessage {
                role: "bashExecution".to_string(),
                content: Vec::new(),
                data: Value::Object(data),
                timestamp: value
                    .get("timestamp")
                    .and_then(Value::as_i64)
                    .unwrap_or(fallback_timestamp),
            }))
        }
        "custom" => {
            let custom_type = value
                .get("customType")
                .and_then(Value::as_str)
                .unwrap_or("custom")
                .to_string();
            let content_value = value.get("content").cloned().unwrap_or(Value::Null);
            let content: Vec<Content> = match content_value {
                Value::Array(_) => serde_json::from_value(content_value).unwrap_or_default(),
                Value::String(text) => vec![Content::text(text)],
                Value::Null => Vec::new(),
                other => serde_json::from_value(other).unwrap_or_default(),
            };
            Ok(AgentMessage::Custom(quickpi_agent::message::CustomMessage {
                role: custom_type,
                content,
                data: value.get("details").cloned().unwrap_or(Value::Null),
                timestamp: value
                    .get("timestamp")
                    .and_then(Value::as_i64)
                    .unwrap_or(fallback_timestamp),
            }))
        }
        other => Err(format!("unsupported message role {other}")),
    }
}

// ---------------------------------------------------------------------------
// harness Entry <-> pi v3 entry
// ---------------------------------------------------------------------------

pub fn entry_to_v3(entry: &Entry) -> Result<Value, String> {
    if let Entry::Raw(raw) = entry {
        let mut value = raw.value.clone();
        let obj = value
            .as_object_mut()
            .ok_or_else(|| "raw entry is not an object".to_string())?;
        obj.remove("seq");
        obj.insert(
            "timestamp".into(),
            Value::String(ms_to_iso(raw.base.timestamp)),
        );
        obj.entry("type")
            .or_insert_with(|| Value::String(raw.base.entry_type.clone()));
        obj.entry("id")
            .or_insert_with(|| Value::String(raw.base.id.clone()));
        obj.insert(
            "parentId".into(),
            raw.base
                .parent_id
                .clone()
                .map(Value::String)
                .unwrap_or(Value::Null),
        );
        return Ok(value);
    }

    let mut obj = Map::new();
    obj.insert("type".into(), Value::String(entry.entry_type().to_string()));
    obj.insert("id".into(), Value::String(entry.id().to_string()));
    obj.insert(
        "parentId".into(),
        entry
            .parent_id()
            .map(|id| Value::String(id.to_string()))
            .unwrap_or(Value::Null),
    );
    obj.insert(
        "timestamp".into(),
        Value::String(ms_to_iso(entry.base().timestamp)),
    );
    match entry {
        Entry::Message(message) => {
            obj.insert("message".into(), message_to_v3(&message.message));
            if let Some(terminate) = message.terminate {
                obj.insert("terminate".into(), Value::Bool(terminate));
            }
        }
        Entry::ModelChange(change) => {
            obj.insert("provider".into(), Value::String(change.provider.clone()));
            obj.insert("modelId".into(), Value::String(change.model_id.clone()));
        }
        Entry::ThinkingLevel(level) => {
            obj.insert(
                "thinkingLevel".into(),
                Value::String(level.thinking_level.clone()),
            );
        }
        Entry::ActiveTools(tools) => {
            obj.insert("type".into(), Value::String("custom".into()));
            obj.insert(
                "customType".into(),
                Value::String(crate::sessions::custom::TOOL_SELECTION_CUSTOM_TYPE.into()),
            );
            let names: Vec<&String> = tools
                .active_tool_names
                .iter()
                .filter(|name| !is_no_tools_sentinel(name.as_str()))
                .collect();
            obj.insert(
                "data".into(),
                json!({ "version": 1, "tools": names }),
            );
        }
        Entry::Compaction(compaction) => {
            obj.insert("summary".into(), Value::String(compaction.summary.clone()));
            obj.insert(
                "firstKeptEntryId".into(),
                Value::String(if compaction.first_kept_entry_id.is_empty() {
                    compaction.base.id.clone()
                } else {
                    compaction.first_kept_entry_id.clone()
                }),
            );
            obj.insert(
                "tokensBefore".into(),
                Value::Number(compaction.tokens_before.into()),
            );
            if let Some(details) = &compaction.details {
                obj.insert("details".into(), details.clone());
            }
            if let Some(usage) = &compaction.usage {
                obj.insert(
                    "usage".into(),
                    serde_json::to_value(usage).map_err(|error| error.to_string())?,
                );
            }
            if let Some(from_hook) = compaction.from_hook {
                obj.insert("fromHook".into(), Value::Bool(from_hook));
            }
            if let Some(system_message) = &compaction.system_message {
                obj.insert("systemMessage".into(), system_message.clone());
            }
        }
        Entry::BranchSummary(summary) => {
            obj.insert("fromId".into(), Value::String(summary.from_id.clone()));
            obj.insert("summary".into(), Value::String(summary.summary.clone()));
            if let Some(details) = &summary.details {
                obj.insert("details".into(), details.clone());
            }
            if let Some(usage) = &summary.usage {
                obj.insert(
                    "usage".into(),
                    serde_json::to_value(usage).map_err(|error| error.to_string())?,
                );
            }
            if let Some(from_hook) = summary.from_hook {
                obj.insert("fromHook".into(), Value::Bool(from_hook));
            }
        }
        Entry::Custom(custom) => {
            obj.insert(
                "customType".into(),
                Value::String(custom.custom_type.clone()),
            );
            if let Some(data) = &custom.data {
                obj.insert("data".into(), data.clone());
            }
        }
        Entry::Raw(_) => unreachable!("handled above"),
    }
    Ok(Value::Object(obj))
}

pub fn v3_to_entry(value: &Value, seq: u64) -> SessionResult<Entry> {
    let Some(obj) = value.as_object() else {
        return Err(SessionError::invalid_entry(
            "session entry is not an object",
        ));
    };
    let ty = obj
        .get("type")
        .and_then(Value::as_str)
        .ok_or_else(|| SessionError::invalid_entry("session entry missing type"))?;
    let timestamp = parse_iso_ms(
        obj.get("timestamp")
            .and_then(Value::as_str)
            .and_then(|value| (!value.is_empty()).then_some(value))
            .unwrap_or_default(),
    );

    let mut normalized = obj.clone();
    normalized.insert("seq".into(), Value::Number(seq.into()));
    normalized.insert("timestamp".into(), Value::Number(timestamp.into()));

    if ty == "message" {
        if let Some(message) = obj.get("message") {
            if let Ok(message) = message_from_v3(message, timestamp) {
                normalized.insert(
                    "message".into(),
                    serde_json::to_value(message).unwrap_or(Value::Null),
                );
            }
        }
    } else if ty == "custom" {
        let custom_type = obj.get("customType").and_then(Value::as_str);
        if is_tool_selection_type(custom_type) {
            if let Some(tools) = obj.get("data").and_then(|data| data.get("tools")).cloned() {
                let tools = tools
                    .as_array()
                    .map(|items| {
                        Value::Array(
                            items
                                .iter()
                                .filter(|item| {
                                    item.as_str()
                                        .map(|name| !is_no_tools_sentinel(name))
                                        .unwrap_or(true)
                                })
                                .cloned()
                                .collect(),
                        )
                    })
                    .unwrap_or(tools);
                normalized.insert(
                    "type".into(),
                    Value::String("active_tools_change".into()),
                );
                normalized.insert("activeToolNames".into(), tools);
            }
        }
    }

    serde_json::from_value(Value::Object(normalized))
        .map_err(|error| SessionError::invalid_entry(error.to_string()))
}

// Helper functions retained for callers that want to construct entries directly.
pub fn message_entry(
    id: impl Into<String>,
    parent_id: Option<String>,
    message: AgentMessage,
    timestamp: i64,
) -> Entry {
    Entry::Message(MessageEntry {
        base: EntryBase {
            entry_type: "message".into(),
            id: id.into(),
            seq: 0,
            parent_id,
            timestamp,
        },
        message,
        terminate: None,
    })
}

pub fn plain_assistant_message(
    provider: impl Into<String>,
    model: impl Into<String>,
    content: Vec<Content>,
    timestamp: i64,
) -> AgentMessage {
    let mut assistant = AssistantMessage::empty(
        Api::OpenaiCompletions,
        provider,
        model,
        timestamp,
    );
    assistant.content = content;
    assistant.stop_reason = StopReason::Stop;
    assistant.usage = Usage::zero();
    AgentMessage::Assistant(Box::new(assistant))
}

#[cfg(test)]
mod tests {
    use super::*;
    use quickpi_ai::types::{
        AssistantMessage, ImageContent, ImageContentType, StopReason, TextContent,
        TextContentType, ThinkingContent, ThinkingContentType, ToolCall, ToolCallType,
        ToolResultMessage, ToolResultRole, UserContent, UserMessage, Usage,
    };
    use quickpi_harness::session::types::{
        ActiveToolsEntry, BranchSummaryEntry, CompactionEntry, CustomEntry,
        MessageEntry, ModelChangeEntry, ThinkingLevelEntry,
    };

    fn base(kind: &str, id: &str, parent: Option<&str>, timestamp: i64) -> EntryBase {
        EntryBase {
            entry_type: kind.to_string(),
            id: id.to_string(),
            seq: 1,
            parent_id: parent.map(str::to_owned),
            timestamp,
        }
    }

    fn user_message(text: &str, timestamp: i64) -> AgentMessage {
        AgentMessage::User(UserMessage::new(text, timestamp))
    }

    fn assistant_message(timestamp: i64) -> AgentMessage {
        let mut assistant =
            AssistantMessage::empty(Api::AnthropicMessages, "anthropic", "claude", timestamp);
        assistant.stop_reason = StopReason::ToolUse;
        assistant.usage = Usage::zero();
        assistant.content = vec![
            Content::Thinking(ThinkingContent {
                kind: ThinkingContentType,
                thinking: "plan".into(),
                thinking_signature: Some("sig".into()),
                redacted: false,
            }),
            Content::Text(TextContent {
                kind: TextContentType,
                text: "hello".into(),
                text_signature: None,
            }),
            Content::Image(ImageContent {
                kind: ImageContentType,
                data: "aGVsbG8=".into(),
                mime_type: "image/png".into(),
            }),
            Content::ToolCall(ToolCall {
                kind: ToolCallType,
                id: "call-1".into(),
                name: "read".into(),
                arguments: json!({"path": "a.txt"}),
                thought_signature: None,
                namespace: None,
            }),
        ];
        AgentMessage::Assistant(Box::new(assistant))
    }

    fn tool_result_message(timestamp: i64) -> AgentMessage {
        AgentMessage::ToolResult(Box::new(ToolResultMessage {
            role: ToolResultRole,
            tool_call_id: "call-1".into(),
            tool_name: "read".into(),
            content: vec![Content::text("ok")],
            details: Some(json!({"lines": 1})),
            usage: Some(Usage::zero()),
            added_tool_names: Vec::new(),
            is_error: false,
            timestamp,
        }))
    }

    #[test]
    fn messages_round_trip_through_pi_v3() {
        let cases = vec![
            user_message("hi", 7),
            AgentMessage::User(UserMessage::new(
                UserContent::Blocks(vec![
                    Content::text("look"),
                    Content::Image(ImageContent {
                        kind: ImageContentType,
                        data: "YWJj".into(),
                        mime_type: "image/png".into(),
                    }),
                ]),
                8,
            )),
            assistant_message(9),
            tool_result_message(10),
            AgentMessage::Custom(quickpi_agent::message::CustomMessage {
                role: "note".into(),
                content: vec![Content::text("body")],
                data: json!({"a": 1}),
                timestamp: 11,
            }),
            AgentMessage::Custom(quickpi_agent::message::CustomMessage {
                role: "custom".into(),
                content: vec![Content::text("process")],
                data: json!({"customType": "actforce:process", "display": true, "details": {"x": 1}}),
                timestamp: 12,
            }),
            AgentMessage::Custom(quickpi_agent::message::CustomMessage {
                role: "bashExecution".into(),
                content: Vec::new(),
                data: json!({"command": "ls", "output": "ok", "exitCode": 0, "truncated": false}),
                timestamp: 13,
            }),
        ];
        for message in cases {
            let wire = message_to_v3(&message);
            assert!(wire.get("kind").is_none());
            let back = message_from_v3(&wire, 0).unwrap();
            assert_eq!(back, message, "wire was {wire}");
        }
    }

    #[test]
    fn assistant_tool_use_stop_reason_uses_contract_spelling() {
        let wire = message_to_v3(&assistant_message(5));
        assert_eq!(wire["stopReason"], "toolUse");
        let back = message_from_v3(&wire, 0).unwrap();
        assert_eq!(back, assistant_message(5));
    }

    #[test]
    fn all_harness_entry_variants_round_trip() {
        let entries = vec![
            Entry::Message(MessageEntry {
                base: base("message", "m1", Some("p"), 1000),
                message: user_message("hi", 1000),
                terminate: Some(true),
            }),
            Entry::ModelChange(ModelChangeEntry {
                base: base("model_change", "mc", None, 1001),
                provider: "p".into(),
                model_id: "m".into(),
            }),
            Entry::ThinkingLevel(ThinkingLevelEntry {
                base: base("thinking_level_change", "tl", Some("mc"), 1002),
                thinking_level: "medium".into(),
            }),
            Entry::ActiveTools(ActiveToolsEntry {
                base: base("active_tools_change", "at", Some("tl"), 1003),
                active_tool_names: vec!["read".into(), "bash".into()],
            }),
            Entry::Compaction(CompactionEntry {
                base: base("compaction", "c1", Some("at"), 1004),
                summary: "summary".into(),
                first_kept_entry_id: "m1".into(),
                tokens_before: 42,
                details: Some(json!({"d": 1})),
                usage: Some(Usage::zero()),
                from_hook: Some(true),
                system_message: Some(json!({"s": 1})),
            }),
            Entry::BranchSummary(BranchSummaryEntry {
                base: base("branch_summary", "bs", Some("c1"), 1005),
                from_id: "m1".into(),
                summary: "branch".into(),
                details: Some(json!({"x": 2})),
                usage: Some(Usage::zero()),
                from_hook: Some(false),
            }),
            Entry::Custom(CustomEntry {
                base: base("custom", "cu", Some("bs"), 1006),
                custom_type: "actforce:backend".into(),
                data: Some(json!({"version": 1, "backend": "quickpi"})),
            }),
        ];
        for entry in entries {
            let wire = entry_to_v3(&entry).unwrap();
            assert!(wire.get("seq").is_none());
            assert!(wire["timestamp"].as_str().unwrap().ends_with('Z'));
            let back = v3_to_entry(&wire, entry.seq()).unwrap();
            assert_eq!(back, entry, "wire was {wire}");
        }
    }

    #[test]
    fn active_tools_writes_actforce_tool_selection_and_reads_legacy() {
        let entry = Entry::ActiveTools(ActiveToolsEntry {
            base: base("active_tools_change", "tools", None, 0),
            active_tool_names: vec!["read".into()],
        });
        let wire = entry_to_v3(&entry).unwrap();
        assert_eq!(wire["type"], "custom");
        assert_eq!(wire["customType"], "actforce:tool-selection");
        let back = v3_to_entry(&wire, entry.seq()).unwrap();
        assert_eq!(back, entry);

        let mut legacy = wire.clone();
        legacy["customType"] = json!("pi-star:tool-selection");
        let back = v3_to_entry(&legacy, entry.seq()).unwrap();
        assert!(matches!(back, Entry::ActiveTools(_)));
    }

    #[test]
    fn raw_entries_and_system_messages_survive_a_roundtrip() {
        let wire = json!({
            "type": "message",
            "id": "sys",
            "parentId": null,
            "timestamp": "2026-01-01T00:00:00.000Z",
            "message": {"role": "system", "content": "", "sections": {"preamble": "p"}},
        });
        let entry = v3_to_entry(&wire, 1).unwrap();
        assert!(matches!(entry, Entry::Raw(_)));
        assert_eq!(entry_to_v3(&entry).unwrap(), wire);

        let usage = json!({
            "type": "usage",
            "id": "u1",
            "parentId": "sys",
            "timestamp": "2026-01-01T00:00:01.000Z",
            "kind": "summary",
            "usage": {"input": 1, "output": 2},
        });
        let entry = v3_to_entry(&usage, 2).unwrap();
        assert!(matches!(entry, Entry::Raw(_)));
        assert_eq!(entry_to_v3(&entry).unwrap(), usage);
    }

    #[test]
    fn read_session_preserves_corrupt_line_tolerance_and_append() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("s.jsonl");
        let header = json!({
            "type": "session",
            "version": 3,
            "id": "s1",
            "timestamp": "2026-01-01T00:00:00.000Z",
            "cwd": "/tmp/repo",
        });
        let user = json!({
            "type": "message",
            "id": "u1",
            "parentId": null,
            "timestamp": "2026-01-01T00:00:01.000Z",
            "message": message_to_v3(&user_message("hello", 1000)),
        });
        let body = format!(
            "{}\n{}\n{{\"type\":\"custom\", broken\n",
            header, user
        );
        std::fs::write(&path, body).unwrap();
        let parsed_header = read_header(&path).unwrap();
        assert_eq!(parsed_header.id, "s1");
        assert_eq!(parsed_header.version, Some(3));
        let session = read_session(&path).unwrap();
        assert_eq!(session.entries.len(), 1);
        assert_eq!(session.entries[0]["id"], "u1");

        let extra = new_entry(
            "custom",
            Some("u1"),
            [("customType".to_string(), json!("actforce:backend"))]
                .into_iter()
                .collect(),
        );
        append_lines(&path, &[extra]).unwrap();
        let session = read_session(&path).unwrap();
        assert_eq!(session.entries.len(), 2);
    }

    #[test]
    fn iso_and_epoch_millis_roundtrip() {
        let iso = "2026-10-30T12:34:56.789Z";
        assert_eq!(ms_to_iso(parse_iso_ms(iso)), iso);
    }

    #[test]
    fn no_tools_sentinel_is_never_persisted() {
        let entry = Entry::ActiveTools(ActiveToolsEntry {
            base: base("active_tools_change", "tools", None, 0),
            active_tool_names: vec![NO_TOOLS_SENTINEL.into(), "bash".into()],
        });
        let wire = entry_to_v3(&entry).unwrap();
        assert_eq!(wire["data"]["tools"], json!(["bash"]));
    }
}
