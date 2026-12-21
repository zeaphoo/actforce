//! Transcript projection (`build_context`) from raw pi v3 entries.

use serde_json::{json, Value};

use crate::sessions::codec::{entry_id, entry_parent_id, entry_type, parse_timestamp};
use crate::sessions::custom::{is_process_type, is_subagent_notification_type};
use crate::sessions::repo_ops::{
    count_turns_before, session_settings, slice_active_branch_refs, ContextModel, SessionContext,
};
use crate::sessions::MAX_TAIL;

fn is_context_entry(entry: &Value) -> bool {
    match entry_type(entry) {
        Some("message" | "compaction" | "branch_summary" | "custom_message") => true,
        Some("custom") => is_process_type(entry.get("customType").and_then(Value::as_str)),
        _ => false,
    }
}

pub fn build_context(
    session_id: &str,
    entries: &[Value],
    leaf_id: Option<&str>,
    tail: usize,
    before: Option<&str>,
    defer_thinking: bool,
    defer_media: bool,
) -> SessionContext {
    let tail = tail.clamp(1, MAX_TAIL);
    let (leaf, exclude) = match before {
        Some(before) => (Some(before.to_string()), true),
        None => (
            leaf_id
                .map(str::to_owned)
                .or_else(|| entries.last().and_then(entry_id)),
            false,
        ),
    };
    let mut branch_leaf = leaf;
    let mut sliced = slice_active_branch_refs(entries, branch_leaf.as_deref(), tail, exclude);
    // Older sub-agent files appended status/result custom entries with a null
    // parentId. If the chosen leaf contributes no transcript entries, fall back
    // to the newest message-bearing entry on the file.
    if before.is_none() && !sliced.iter().any(|entry| is_context_entry(entry)) {
        let fallback = entries
            .iter()
            .rev()
            .find(|entry| is_context_entry(entry))
            .and_then(entry_id);
        if let Some(fallback) = fallback {
            branch_leaf = Some(fallback.clone());
            sliced = slice_active_branch_refs(entries, Some(&fallback), tail, false);
        }
    }
    let has_more = sliced.first().copied().and_then(entry_parent_id).is_some();
    let turns_before = if has_more {
        sliced
            .first()
            .copied()
            .and_then(entry_parent_id)
            .map(|parent| count_turns_before(entries, &parent))
            .unwrap_or(0)
    } else {
        0
    };
    let mut messages = Vec::new();
    let mut entry_ids = Vec::new();
    for entry in sliced.iter().copied() {
        if let Some(message) = entry_to_ui_message(entry, session_id, defer_thinking, defer_media) {
            messages.push(message);
            if let Some(id) = entry_id(entry) {
                entry_ids.push(id);
            }
        }
    }
    let (thinking_level, model): (String, Option<ContextModel>) =
        session_settings(entries, branch_leaf.as_deref());
    SessionContext {
        messages,
        entry_ids,
        oldest_entry_id: sliced.first().copied().and_then(entry_id),
        has_more,
        turns_before,
        thinking_level,
        model,
    }
}

fn entry_to_ui_message(
    entry: &Value,
    session_id: &str,
    defer_thinking: bool,
    defer_media: bool,
) -> Option<Value> {
    match entry_type(entry)? {
        "message" => {
            let message = entry.get("message")?.clone();
            if message.get("role").and_then(Value::as_str) == Some("system") {
                return None;
            }
            let mut message = normalize_message(message);
            if defer_media {
                message = defer_message_images(message, session_id, entry_id(entry).as_deref());
            }
            if defer_thinking {
                mask_thinking(&mut message, session_id, entry_id(entry).as_deref());
            }
            Some(message)
        }
        "compaction" => Some(json!({
            "role": "custom",
            "customType": "compaction",
            "content": entry.get("summary").cloned().unwrap_or(Value::String(String::new())),
            "display": true,
            "details": {
                "tokensBefore": entry.get("tokensBefore").cloned().unwrap_or(Value::Null),
                "firstKeptEntryId": entry.get("firstKeptEntryId").cloned().unwrap_or(Value::Null),
            },
            "timestamp": parse_timestamp(entry),
        })),
        "branch_summary" => {
            let summary = entry.get("summary").and_then(Value::as_str)?;
            if summary.is_empty() {
                return None;
            }
            Some(json!({
                "role": "user",
                "content": format!("*The conversation briefly explored another branch and returned with this summary:*\n\n{summary}"),
                "timestamp": parse_timestamp(entry),
            }))
        }
        "custom_message" => Some(json!({
            "role": "custom",
            "customType": entry.get("customType").cloned().unwrap_or(Value::Null),
            "content": entry.get("content").cloned().unwrap_or(Value::Null),
            "display": entry.get("display").cloned().unwrap_or(Value::Bool(true)),
            "details": entry.get("details").cloned().unwrap_or(Value::Null),
            "timestamp": parse_timestamp(entry),
        })),
        "custom" => {
            let custom_type = entry.get("customType").and_then(Value::as_str);
            if !is_process_type(custom_type) {
                return None;
            }
            let data = entry.get("data").cloned().unwrap_or(Value::Null);
            let content = data
                .get("content")
                .cloned()
                .or_else(|| entry.get("content").cloned())
                .unwrap_or(Value::Null);
            Some(json!({
                "role": "custom",
                "customType": custom_type.unwrap_or("actforce:process"),
                "content": content,
                "display": true,
                "details": data,
                "timestamp": parse_timestamp(entry),
            }))
        }
        _ => None,
    }
}

fn normalize_message(mut message: Value) -> Value {
    let role = message
        .get("role")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    if role == "assistant" {
        if let Some(content) = message.get("content") {
            if let Some(text) = content.as_str() {
                message["content"] = json!([{ "type": "text", "text": text }]);
            }
        }
    }
    if matches!(role.as_str(), "assistant" | "toolResult") {
        if let Some(content) = message.get_mut("content").and_then(Value::as_array_mut) {
            for block in content {
                if block.get("type").and_then(Value::as_str) == Some("toolCall") {
                    let id = block
                        .get("toolCallId")
                        .or_else(|| block.get("id"))
                        .cloned()
                        .unwrap_or(Value::String(String::new()));
                    let name = block
                        .get("toolName")
                        .or_else(|| block.get("name"))
                        .cloned()
                        .unwrap_or(Value::String(String::new()));
                    let input = block
                        .get("input")
                        .or_else(|| block.get("arguments"))
                        .filter(|v| v.is_object())
                        .cloned()
                        .unwrap_or_else(|| json!({}));
                    if let Some(map) = block.as_object_mut() {
                        map.insert("toolCallId".into(), id);
                        map.insert("toolName".into(), name);
                        map.insert("input".into(), input);
                        map.remove("rawInput");
                    }
                }
            }
        }
        if role == "toolResult" {
            if let Some(content) = message.get("content").cloned() {
                if content.is_string() {
                    let text = content.as_str().unwrap_or_default().to_string();
                    message["content"] = json!([{ "type": "text", "text": text }]);
                }
            }
        }
    }
    message
}

fn mask_thinking(message: &mut Value, session_id: &str, entry_id: Option<&str>) {
    let Some(content) = message.get_mut("content").and_then(Value::as_array_mut) else {
        return;
    };
    for (index, block) in content.iter_mut().enumerate() {
        if block.get("type").and_then(Value::as_str) != Some("thinking") {
            continue;
        }
        let thinking = block
            .get("thinking")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim_start()
            .chars()
            .take(240)
            .collect::<String>();
        if let Some(map) = block.as_object_mut() {
            let deferred = !thinking.trim().is_empty();
            map.insert(
                "thinking".into(),
                Value::String(thinking.trim_end().to_string()),
            );
            map.insert("deferred".into(), Value::Bool(deferred));
            if deferred {
                if let Some(entry_id) = entry_id {
                    map.insert(
                        "url".into(),
                        Value::String(format!(
                            "/api/sessions/{}/entries/{}/thinking?blockIndex={}",
                            urlencoding(session_id),
                            urlencoding(entry_id),
                            index
                        )),
                    );
                }
            }
        }
    }
}

fn defer_message_images(mut message: Value, session_id: &str, entry_id: Option<&str>) -> Value {
    let Some(entry_id) = entry_id else {
        return message;
    };
    let Some(content) = message.get_mut("content").and_then(Value::as_array_mut) else {
        return message;
    };
    for (index, block) in content.iter_mut().enumerate() {
        if block.get("type").and_then(Value::as_str) != Some("image") {
            continue;
        }
        if block.get("deferred").and_then(Value::as_bool) == Some(true) {
            continue;
        }
        let media_type = block
            .get("mediaType")
            .or_else(|| block.get("media_type"))
            .or_else(|| block.pointer("/source/media_type"))
            .or_else(|| block.pointer("/source/mediaType"))
            .or_else(|| block.pointer("/source/mimeType"))
            .or_else(|| block.get("mimeType"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        *block = json!({
            "type": "image",
            "deferred": true,
            "mediaType": media_type,
            "url": format!(
                "/api/sessions/{}/entries/{}/media/{}",
                urlencoding(session_id),
                urlencoding(entry_id),
                index
            ),
        });
    }
    message
}

fn urlencoding(value: &str) -> String {
    value
        .bytes()
        .map(|byte| {
            if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
                (byte as char).to_string()
            } else {
                format!("%{byte:02X}")
            }
        })
        .collect()
}

#[allow(dead_code)]
fn _keep_notification_import() {
    let _ = is_subagent_notification_type(Some("actforce:subagent-notification"));
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn msg(id: &str, parent: Option<&str>, role: &str, content: Value, ts: i64) -> Value {
        json!({
            "type": "message",
            "id": id,
            "parentId": parent,
            "timestamp": format!("2026-01-01T00:00:00.{ts:03}Z"),
            "message": {"role": role, "content": content, "timestamp": ts},
        })
    }

    fn linear_entries(turns: usize) -> Vec<Value> {
        let mut entries = Vec::new();
        let mut parent: Option<String> = None;
        for turn in 0..turns {
            let user = format!("u{turn}");
            let assistant = format!("a{turn}");
            entries.push(msg(
                &user,
                parent.as_deref(),
                "user",
                json!(format!("prompt {turn}")),
                turn as i64 * 2,
            ));
            entries.push(msg(
                &assistant,
                Some(&user),
                "assistant",
                json!([{"type": "text", "text": format!("answer {turn}")}]),
                turn as i64 * 2 + 1,
            ));
            parent = Some(assistant);
        }
        entries
    }

    #[test]
    fn build_context_tail_paginates_and_reports_turns_before() {
        let entries = linear_entries(10);
        let leaf = entries.last().and_then(|e| e["id"].as_str());
        let context = build_context("s", &entries, leaf, 2, None, false, false);
        assert_eq!(context.entry_ids, vec!["u9", "a9"]);
        assert_eq!(context.messages.len(), 2);
        assert_eq!(context.oldest_entry_id.as_deref(), Some("u9"));
        assert!(context.has_more);
        assert_eq!(context.turns_before, 9);
        assert_eq!(context.thinking_level, "off");

        let older = build_context("s", &entries, leaf, 2, Some("u9"), false, false);
        assert_eq!(older.entry_ids, vec!["u8", "a8"]);
        assert_eq!(older.oldest_entry_id.as_deref(), Some("u8"));
        assert!(older.has_more);
        assert_eq!(older.turns_before, 8);

        let first = build_context("s", &entries, None, 50, None, false, false);
        assert_eq!(first.entry_ids.len(), 20);
        assert!(!first.has_more);
        assert_eq!(first.turns_before, 0);
    }

    #[test]
    fn build_context_defers_thinking_and_media_without_dropping_ids() {
        let long_thinking = "思".repeat(400);
        let entries = vec![
            msg(
                "u1",
                None,
                "user",
                json!([
                    {"type": "text", "text": "look"},
                    {"type": "image", "data": "aGVsbG8=", "mimeType": "image/png"}
                ]),
                1,
            ),
            msg(
                "a1",
                Some("u1"),
                "assistant",
                json!([
                    {"type": "thinking", "thinking": long_thinking},
                    {"type": "text", "text": "ok"}
                ]),
                2,
            ),
            msg(
                "t1",
                Some("a1"),
                "toolResult",
                json!([
                    {"type": "text", "text": "done"},
                    {"type": "image", "data": "aGVsbG8=", "mimeType": "image/png"}
                ]),
                3,
            ),
        ];
        let context = build_context("sess-1", &entries, Some("t1"), 50, None, true, true);
        assert_eq!(context.entry_ids, vec!["u1", "a1", "t1"]);
        let user_media = &context.messages[0]["content"][1];
        assert_eq!(user_media["deferred"], true);
        assert_eq!(user_media["mediaType"], "image/png");
        assert_eq!(
            user_media["url"],
            "/api/sessions/sess-1/entries/u1/media/1"
        );
        assert!(user_media.get("data").is_none());
        let thinking = &context.messages[1]["content"][0];
        assert_eq!(thinking["deferred"], true);
        assert!(thinking["thinking"].as_str().unwrap().chars().count() <= 240);
        let tool_media = &context.messages[2]["content"][1];
        assert_eq!(tool_media["deferred"], true);
        assert!(tool_media["url"]
            .as_str()
            .unwrap()
            .contains("/entries/t1/media/1"));

        let full = build_context("sess-1", &entries, Some("t1"), 50, None, false, false);
        assert_eq!(full.messages[0]["content"][1]["data"], "aGVsbG8=");
        assert!(full.messages[1]["content"][0].get("deferred").is_none());
    }

    #[test]
    fn build_context_hides_system_and_ignores_unknown_entries() {
        let entries = vec![
            msg("u1", None, "user", json!("hello"), 1),
            json!({"type":"message","id":"sys","parentId":"u1","message":{"role":"system","content":"hidden"}}),
            json!({"type":"custom","id":"unk","parentId":"sys","customType":"actforce:unknown","data":{}}),
            json!({"type":"future_entry","id":"future","parentId":"unk","payload":{}}),
            msg("a1", Some("future"), "assistant", json!([{"type":"text","text":"hi"}]), 2),
        ];
        let context = build_context("s", &entries, Some("a1"), 50, None, false, false);
        assert_eq!(context.entry_ids, vec!["u1", "a1"]);
        assert_eq!(context.messages.len(), 2);
        assert_eq!(context.messages[0]["role"], "user");
        assert_eq!(context.messages[1]["role"], "assistant");
    }

    #[test]
    fn build_context_maps_compaction_branch_summary_and_process_custom_message() {
        let entries = vec![
            msg("u1", None, "user", json!("go"), 1),
            json!({
                "type": "compaction",
                "id": "c1",
                "parentId": "u1",
                "summary": "compacted",
                "firstKeptEntryId": "u1",
                "tokensBefore": 100
            }),
            json!({
                "type": "branch_summary",
                "id": "b1",
                "parentId": "c1",
                "fromId": "u1",
                "summary": "branch note"
            }),
            json!({
                "type": "custom_message",
                "id": "p1",
                "parentId": "b1",
                "customType": "actforce:process",
                "content": "检索完成",
                "display": true,
                "details": {"version":1,"id":"step-1","status":"completed","type":"success","content":"检索完成","progress":100}
            }),
            msg("a1", Some("p1"), "assistant", json!([{"type":"text","text":"done"}]), 2),
        ];
        let context = build_context("s", &entries, Some("a1"), 50, None, false, false);
        assert_eq!(context.entry_ids, vec!["u1", "c1", "b1", "p1", "a1"]);
        assert_eq!(context.messages[1]["customType"], "compaction");
        assert_eq!(context.messages[1]["details"]["tokensBefore"], 100);
        assert_eq!(context.messages[2]["role"], "user");
        assert!(context.messages[2]["content"]
            .as_str()
            .unwrap()
            .contains("branch note"));
        assert_eq!(context.messages[3]["role"], "custom");
        assert_eq!(context.messages[3]["customType"], "actforce:process");
        assert_eq!(context.messages[3]["content"], "检索完成");
    }

    #[test]
    fn trailing_orphan_subagent_entries_do_not_empty_transcript() {
        let entries = vec![
            json!({"type":"custom","id":"meta","parentId":null,"customType":"actforce:subagent-meta","data":{"parentSessionId":"p"}}),
            msg("u1", Some("meta"), "user", json!("task"), 1),
            msg("a1", Some("u1"), "assistant", json!([{"type":"text","text":"done"}]), 2),
            json!({"type":"custom","id":"s1","parentId":null,"customType":"actforce:subagent-status","data":{"status":"completed"}}),
            json!({"type":"custom","id":"r1","parentId":null,"customType":"actforce:subagent-result","data":{"status":"completed"}}),
        ];
        let leaf = entries.last().and_then(|e| e["id"].as_str());
        let context = build_context("s", &entries, leaf, 50, None, false, false);
        assert_eq!(context.entry_ids, vec!["u1", "a1"]);
        assert_eq!(context.messages.len(), 2);
    }
}
