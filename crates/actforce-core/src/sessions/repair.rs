//! Repair of interrupted tool calls in session files.

use std::path::Path;

use anyhow::Result;
use chrono::Utc;
use serde_json::{json, Map, Value};

use crate::sessions::codec::{
    append_lines, entry_id, entry_parent_id, entry_type, new_entry, read_session,
};
use crate::sessions::repo_ops::{active_branch_refs, SessionFile};

/// Text attached to the synthetic tool result that stands in for tool calls cut
/// off before their real result was written. The outcome is unknown, so neither
/// the user nor the model should assume the tool had no effect.
pub const INTERRUPTED_TOOL_RESULT_TEXT: &str = concat!(
    "Tool execution was interrupted before its result was recorded. ",
    "The external outcome is unknown: this tool may or may not have taken effect."
);

const INTERRUPTED_TOOL_RESULT_FIELD: &str = "actforceInterrupted";

static INTERRUPTED_REPAIR_LOCK: parking_lot::Mutex<()> = parking_lot::Mutex::new(());

fn branch_refs_from_leaf<'a>(entries: &'a [Value], leaf_id: Option<&str>) -> Vec<&'a Value> {
    let Some(leaf_id) = leaf_id else {
        return active_branch_refs(entries);
    };
    let by_id: std::collections::HashMap<&str, &Value> = entries
        .iter()
        .filter_map(|entry| {
            entry
                .get("id")
                .and_then(Value::as_str)
                .map(|id| (id, entry))
        })
        .collect();
    let mut current = by_id.get(leaf_id).copied().or_else(|| entries.last());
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

/// Trailing assistant tool calls on the active branch with no matching result.
pub fn unresolved_tool_calls(entries: &[Value]) -> Vec<(String, String)> {
    unresolved_tool_calls_for_leaf(entries, None)
}

pub fn unresolved_tool_calls_for_leaf(
    entries: &[Value],
    leaf_id: Option<&str>,
) -> Vec<(String, String)> {
    let branch = branch_refs_from_leaf(entries, leaf_id);
    let mut pending: Vec<(String, String)> = Vec::new();
    for entry in branch {
        match entry_type(entry) {
            Some("message") => {
                let Some(message) = entry.get("message") else {
                    continue;
                };
                match message.get("role").and_then(Value::as_str) {
                    Some("assistant") => {
                        pending.clear();
                        let Some(content) = message.get("content").and_then(Value::as_array)
                        else {
                            continue;
                        };
                        for block in content {
                            if block.get("type").and_then(Value::as_str) != Some("toolCall") {
                                continue;
                            }
                            let id = block
                                .get("toolCallId")
                                .or_else(|| block.get("id"))
                                .and_then(Value::as_str)
                                .unwrap_or("");
                            if id.is_empty()
                                || pending.iter().any(|(existing, _)| existing == id)
                            {
                                continue;
                            }
                            let name = block
                                .get("toolName")
                                .or_else(|| block.get("name"))
                                .and_then(Value::as_str)
                                .unwrap_or("");
                            pending.push((id.to_string(), name.to_string()));
                        }
                    }
                    Some("toolResult") => {
                        if let Some(id) = message.get("toolCallId").and_then(Value::as_str) {
                            pending.retain(|(existing, _)| existing != id);
                        }
                    }
                    Some("user") => pending.clear(),
                    _ => {}
                }
            }
            Some("custom_message" | "compaction" | "branch_summary") => pending.clear(),
            _ => {}
        }
    }
    pending
}

/// Append one synthetic error toolResult per unresolved call at the current
/// leaf. Returns the number of entries appended.
pub fn repair_interrupted_tool_calls(path: &Path, entries: &mut Vec<Value>) -> Result<usize> {
    repair_interrupted_tool_calls_at(path, entries, None)
}

fn repair_interrupted_tool_calls_at(
    path: &Path,
    entries: &mut Vec<Value>,
    leaf_id: Option<&str>,
) -> Result<usize> {
    let unresolved = unresolved_tool_calls_for_leaf(entries, leaf_id);
    if unresolved.is_empty() {
        return Ok(0);
    }
    let mut parent = leaf_id
        .map(str::to_owned)
        .or_else(|| entries.last().and_then(entry_id));
    let mut appended = Vec::with_capacity(unresolved.len());
    for (tool_call_id, tool_name) in &unresolved {
        let timestamp = Utc::now().timestamp_millis();
        let mut message = Map::new();
        message.insert("role".into(), Value::String("toolResult".into()));
        message.insert("toolCallId".into(), Value::String(tool_call_id.clone()));
        if !tool_name.is_empty() {
            message.insert("toolName".into(), Value::String(tool_name.clone()));
        }
        message.insert(
            "content".into(),
            json!([{"type": "text", "text": INTERRUPTED_TOOL_RESULT_TEXT}]),
        );
        message.insert("isError".into(), Value::Bool(true));
        message.insert(INTERRUPTED_TOOL_RESULT_FIELD.into(), Value::Bool(true));
        message.insert("timestamp".into(), json!(timestamp));
        let mut extra = Map::new();
        extra.insert("message".into(), Value::Object(message));
        let entry = new_entry("message", parent.as_deref(), extra);
        parent = entry_id(&entry);
        appended.push(entry);
    }
    append_lines(path, &appended)?;
    let count = appended.len();
    entries.extend(appended);
    Ok(count)
}

/// Read a session and repair tool calls left without a result by a process
/// that died mid-run. The repair is persisted before the transcript is
/// returned.
pub fn read_session_repairing_interruptions(path: &Path) -> Result<SessionFile> {
    let session = read_session(path)?;
    let leaf = session.leaf_id();
    if unresolved_tool_calls_for_leaf(&session.entries, leaf.as_deref()).is_empty() {
        return Ok(session);
    }
    let _guard = INTERRUPTED_REPAIR_LOCK.lock();
    let mut latest = read_session(path)?;
    let leaf = latest.leaf_id();
    if unresolved_tool_calls_for_leaf(&latest.entries, leaf.as_deref()).is_empty() {
        return Ok(latest);
    }
    let repaired = repair_interrupted_tool_calls_at(path, &mut latest.entries, leaf.as_deref())?;
    if repaired > 0 {
        latest.set_leaf_id(latest.entries.last().and_then(entry_id));
    }
    Ok(latest)
}

#[allow(dead_code)]
fn _keep_imports() {
    let _ = entry_parent_id;
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn write_fixture(path: &Path, entries: &[Value]) {
        let header = json!({
            "type": "session",
            "version": 3,
            "id": "s1",
            "timestamp": "2026-01-01T00:00:00.000Z",
            "cwd": "/tmp/repo",
        });
        let body = std::iter::once(header.to_string())
            .chain(entries.iter().map(Value::to_string))
            .collect::<Vec<_>>()
            .join("\n");
        std::fs::write(path, body + "\n").unwrap();
    }

    #[test]
    fn repairs_unresolved_tool_calls_and_is_idempotent() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("s.jsonl");
        let entries = vec![
            json!({"type":"message","id":"u1","parentId":null,"message":{"role":"user","content":"run"}}),
            json!({"type":"message","id":"a1","parentId":"u1","message":{"role":"assistant","content":[
                {"type":"toolCall","id":"call-1","name":"read","arguments":{"path":"a"}},
                {"type":"toolCall","id":"call-2","name":"bash","arguments":{"command":"sleep 9"}}
            ],"stopReason":"toolUse"}}),
            json!({"type":"message","id":"t1","parentId":"a1","message":{"role":"toolResult","toolCallId":"call-1","toolName":"read","content":[{"type":"text","text":"ok"}],"isError":false}}),
        ];
        write_fixture(&path, &entries);
        let repaired = read_session_repairing_interruptions(&path).unwrap();
        assert_eq!(repaired.entries.len(), 4);
        let appended = &repaired.entries[3];
        assert_eq!(appended["parentId"], "t1");
        assert_eq!(appended["message"]["role"], "toolResult");
        assert_eq!(appended["message"]["toolCallId"], "call-2");
        assert_eq!(appended["message"]["toolName"], "bash");
        assert_eq!(appended["message"]["isError"], true);
        assert_eq!(appended["message"]["actforceInterrupted"], true);
        assert_eq!(
            appended["message"]["content"][0]["text"],
            INTERRUPTED_TOOL_RESULT_TEXT
        );
        assert!(unresolved_tool_calls(&repaired.entries).is_empty());
        assert_eq!(
            repaired
                .entries
                .iter()
                .filter(|entry| entry.pointer("/message/toolCallId").and_then(Value::as_str)
                    == Some("call-1"))
                .count(),
            1
        );
        let reread = read_session_repairing_interruptions(&path).unwrap();
        assert_eq!(reread.entries.len(), 4);
    }

    #[test]
    fn closed_and_inactive_calls_are_not_repaired() {
        let entries = vec![
            json!({"type":"message","id":"u1","parentId":null,"message":{"role":"user","content":"run"}}),
            json!({"type":"message","id":"broken","parentId":"u1","message":{"role":"assistant","content":[
                {"type":"toolCall","id":"call-old","name":"bash","arguments":{}}
            ]}}),
            json!({"type":"message","id":"a2","parentId":"u1","message":{"role":"assistant","content":[{"type":"text","text":"done"}]}}),
        ];
        assert!(unresolved_tool_calls(&entries).is_empty());

        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("complete.jsonl");
        let complete = vec![
            json!({"type":"message","id":"u1","parentId":null,"message":{"role":"user","content":"run"}}),
            json!({"type":"message","id":"a1","parentId":"u1","message":{"role":"assistant","content":[
                {"type":"toolCall","id":"call-1","name":"bash","arguments":{}}
            ]}}),
            json!({"type":"message","id":"t1","parentId":"a1","message":{"role":"toolResult","toolCallId":"call-1","toolName":"bash","content":[],"isError":false}}),
        ];
        write_fixture(&path, &complete);
        let before = std::fs::read_to_string(&path).unwrap();
        let session = read_session_repairing_interruptions(&path).unwrap();
        assert_eq!(session.entries.len(), 3);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
    }

    #[test]
    fn an_older_dangling_batch_before_a_later_turn_is_left_alone() {
        let entries = vec![
            json!({"type":"message","id":"u1","parentId":null,"message":{"role":"user","content":"run"}}),
            json!({"type":"message","id":"a1","parentId":"u1","message":{"role":"assistant","content":[
                {"type":"toolCall","id":"call-old","name":"bash","arguments":{}}
            ]}}),
            json!({"type":"message","id":"u2","parentId":"a1","message":{"role":"user","content":"what happened?"}}),
            json!({"type":"message","id":"a2","parentId":"u2","message":{"role":"assistant","content":[{"type":"text","text":"retrying"}]}}),
        ];
        assert!(unresolved_tool_calls(&entries).is_empty());
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("history.jsonl");
        write_fixture(&path, &entries);
        let before = std::fs::read_to_string(&path).unwrap();
        let session = read_session_repairing_interruptions(&path).unwrap();
        assert_eq!(session.entries.len(), 4);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
    }
}
