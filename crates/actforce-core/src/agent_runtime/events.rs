//! Structured wire events for the agent stream (`agent:<sessionId>`).
//!
//! Ported from Pi Star's `agent_event_to_wire` / `assistant_event_json` and
//! the client projection rules in `ui/src/lib/agent-event-wire.ts`.

use serde_json::{json, Value};

use quickpi_agent::events::AgentEvent;
use quickpi_agent::message::{assistant_json, AgentMessage};
use quickpi_agent::types::{AgentToolResult, TextContentOrImage};
use quickpi_ai::types::{
    AssistantMessage, AssistantMessageEvent, ImageContent, TextContent, ToolCall,
};

use crate::sessions::codec::message_to_v3;

/// Maximum bytes of a single string field in a wire event before clipping.
pub const MAX_FIELD_BYTES: usize = 64 * 1024;
/// Maximum bytes of a complete wire event before text fields are clipped.
pub const MAX_EVENT_BYTES: usize = 512 * 1024;

pub fn tool_result_json(result: &AgentToolResult) -> Value {
    json!({
        "content": result.content.iter().map(|block| match block {
            TextContentOrImage::Text(text) => json!({
                "type": "text",
                "text": text.text,
            }),
            TextContentOrImage::Image(image) => {
                serde_json::to_value(image).unwrap_or(Value::Null)
            }
        }).collect::<Vec<_>>(),
        "details": result.details,
        "usage": result.usage,
        "terminate": result.terminate,
    })
}

pub fn assistant_event_json(event: &AssistantMessageEvent) -> Value {
    use AssistantMessageEvent as E;
    match event {
        E::Start { partial } => json!({
            "type": "start",
            "partial": assistant_json(partial),
        }),
        E::TextStart { content_index, .. } => {
            json!({ "type": "text_start", "contentIndex": content_index })
        }
        E::TextDelta {
            content_index,
            delta,
            ..
        } => json!({ "type": "text_delta", "contentIndex": content_index, "delta": delta }),
        E::TextEnd {
            content_index,
            content,
            ..
        } => json!({ "type": "text_end", "contentIndex": content_index, "content": content }),
        E::ThinkingStart { content_index, .. } => {
            json!({ "type": "thinking_start", "contentIndex": content_index })
        }
        E::ThinkingDelta {
            content_index,
            delta,
            ..
        } => json!({ "type": "thinking_delta", "contentIndex": content_index, "delta": delta }),
        E::ThinkingEnd {
            content_index,
            content,
            ..
        } => json!({
            "type": "thinking_end",
            "contentIndex": content_index,
            "content": content,
        }),
        E::ToolCallStart {
            content_index,
            partial,
        } => {
            let mut value = json!({
                "type": "toolcall_start",
                "contentIndex": content_index,
            });
            if let Some(block) = partial.content.get(*content_index) {
                if let quickpi_ai::types::Content::ToolCall(call) = block {
                    value["id"] = Value::String(call.id.clone());
                    value["toolName"] = Value::String(call.name.clone());
                }
            }
            value
        }
        E::ToolCallDelta {
            content_index,
            delta,
            partial,
        } => {
            let mut value = json!({
                "type": "toolcall_delta",
                "contentIndex": content_index,
                "delta": delta,
            });
            if let Some(block) = partial.content.get(*content_index) {
                if let quickpi_ai::types::Content::ToolCall(call) = block {
                    value["id"] = Value::String(call.id.clone());
                    value["toolName"] = Value::String(call.name.clone());
                }
            }
            value
        }
        E::ToolCallEnd {
            content_index,
            tool_call,
            ..
        } => json!({
            "type": "toolcall_end",
            "contentIndex": content_index,
            "toolCall": tool_call_json(tool_call),
        }),
        E::Done { reason, message } => json!({
            "type": "done",
            "reason": reason.as_str(),
            "message": assistant_json(message),
        }),
        E::Error { reason, error } => json!({
            "type": "error",
            "reason": reason.as_str(),
            "error": assistant_json(error),
        }),
    }
}

pub fn tool_call_json(call: &ToolCall) -> Value {
    serde_json::to_value(call).unwrap_or(Value::Null)
}

pub fn assistant_json_value(message: &AssistantMessage) -> Value {
    serde_json::to_value(message).unwrap_or(Value::Null)
}

pub fn image_block(data: &str, mime_type: &str) -> ContentBlock {
    ContentBlock {
        data: data.to_string(),
        mime_type: mime_type.to_string(),
    }
}

pub struct ContentBlock {
    pub data: String,
    pub mime_type: String,
}

pub fn image_content(block: ContentBlock) -> ImageContent {
    ImageContent {
        kind: Default::default(),
        data: block.data,
        mime_type: block.mime_type,
    }
}

pub fn text_content(text: &str) -> TextContent {
    TextContent {
        kind: Default::default(),
        text: text.to_string(),
        text_signature: None,
    }
}

/// Convert a harness `AgentEvent` into the structured wire event. Returns
/// `None` for events intentionally omitted from the stream.
pub fn agent_event_to_wire(event: &AgentEvent) -> Option<Value> {
    Some(match event {
        AgentEvent::AgentStart => json!({ "type": "agent_start" }),
        AgentEvent::TurnStart => json!({ "type": "turn_start" }),
        AgentEvent::TurnEnd {
            message,
            tool_results,
        } => json!({
            "type": "turn_end",
            "message": message_to_v3(message),
            "toolResults": tool_results
                .iter()
                .map(|result| serde_json::to_value(result).unwrap_or(Value::Null))
                .collect::<Vec<_>>(),
        }),
        AgentEvent::MessageStart { message } => json!({
            "type": "message_start",
            "message": message_to_v3(message),
        }),
        AgentEvent::MessageUpdate {
            message,
            assistant_message_event,
        } => {
            if matches!(assistant_message_event, AssistantMessageEvent::Start { .. }) {
                return None;
            }
            json!({
                "type": "message_update",
                "message": assistant_json(message),
                "assistantMessageEvent": assistant_event_json(assistant_message_event),
            })
        }
        AgentEvent::MessageEnd { message } => json!({
            "type": "message_end",
            "message": message_to_v3(message),
        }),
        AgentEvent::ToolExecutionStart {
            tool_call_id,
            tool_name,
            args,
        } => json!({
            "type": "tool_execution_start",
            "toolCallId": tool_call_id,
            "toolName": tool_name,
            "args": args,
        }),
        AgentEvent::ToolExecutionUpdate {
            tool_call_id,
            tool_name,
            args,
            partial_result,
        } => json!({
            "type": "tool_execution_update",
            "toolCallId": tool_call_id,
            "toolName": tool_name,
            "args": args,
            "partialResult": tool_result_json(partial_result),
        }),
        AgentEvent::ToolExecutionEnd {
            tool_call_id,
            tool_name,
            result,
            is_error,
        } => json!({
            "type": "tool_execution_end",
            "toolCallId": tool_call_id,
            "toolName": tool_name,
            "result": tool_result_json(result),
            "isError": is_error,
        }),
        AgentEvent::RetryScheduled {
            attempt,
            max_retries,
            delay_ms,
            error,
        } => json!({
            "type": "retry_scheduled",
            "attempt": attempt,
            "maxRetries": max_retries,
            "delayMs": delay_ms,
            "errorMessage": error,
        }),
        AgentEvent::AgentEnd { .. } => json!({ "type": "agent_end" }),
    })
}

/// Client-side projection: apply the Pi Star event filters and size limits.
/// Used by tests and any Rust-side replay; the server sends the trimmed shape.
pub fn to_client_agent_event(mut event: Value) -> Option<Value> {
    let event_type_owned = event
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let event_type = event_type_owned.as_str();
    if matches!(event_type, "turn_start" | "turn_end" | "entry_appended") {
        return None;
    }
    if matches!(event_type, "message_start" | "message_end") {
        let role = event
            .pointer("/message/role")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let custom_type = event
            .pointer("/message/customType")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if role == "system" || (role == "custom" && custom_type == "system") {
            return None;
        }
        if event_type == "message_start" && role != "assistant" {
            // The browser only needs the role of non-assistant starts.
            if let Some(object) = event.as_object_mut() {
                object.insert("message".into(), json!({ "role": role }));
            }
        }
    }
    if event_type == "agent_end" {
        return Some(json!({ "type": "agent_end" }));
    }
    if matches!(
        event_type,
        "tool_execution_start" | "tool_execution_update" | "tool_execution_end"
    ) {
        let nested = event
            .get("parentToolCallId")
            .and_then(Value::as_str)
            .map(|value| !value.is_empty())
            .unwrap_or(false);
        if event_type == "tool_execution_update" && nested {
            return None;
        }
        if let Some(object) = event.as_object_mut() {
            if event_type == "tool_execution_end" {
                object.remove("result");
            }
            if event_type == "tool_execution_start" && nested {
                object.remove("args");
            }
        }
    }
    if let Some(object) = event.as_object_mut() {
        if event_type == "tool_execution_update" {
            let tool = object
                .get("toolName")
                .and_then(Value::as_str)
                .unwrap_or("");
            if tool == "codemode" {
                if let Some(details) = object
                    .get_mut("partialResult")
                    .and_then(|value| value.get_mut("details"))
                    .and_then(Value::as_object_mut)
                {
                    if let Some(calls) = details.get_mut("calls").and_then(Value::as_array_mut) {
                        if calls.len() > 200 {
                            let omitted = calls.len() - 200;
                            calls.drain(0..omitted);
                            details.insert("omittedCalls".into(), json!(omitted));
                        }
                    }
                }
            }
        }
    }
    clip_event(&mut event);
    Some(event)
}

fn clip_strings(value: &mut Value, max_bytes: usize) {
    match value {
        Value::String(text) => {
            if text.len() > max_bytes {
                // Clip on a char boundary to keep valid UTF-8.
                let mut end = max_bytes;
                while end > 0 && !text.is_char_boundary(end) {
                    end -= 1;
                }
                *text = format!("{}…[truncated]", &text[..end]);
            }
        }
        Value::Array(items) => {
            for item in items {
                clip_strings(item, max_bytes);
            }
        }
        Value::Object(map) => {
            for item in map.values_mut() {
                clip_strings(item, max_bytes);
            }
        }
        _ => {}
    }
}

fn clip_event(event: &mut Value) {
    clip_strings(event, MAX_FIELD_BYTES);
    let size = serde_json::to_string(event).map(|text| text.len()).unwrap_or(0);
    if size > MAX_EVENT_BYTES {
        clip_strings(event, 8 * 1024);
    }
}

/// Build the wire JSON for a custom host event (`turn_checkpoint`, etc.).
pub fn custom_event(event_type: &str, fields: Value) -> Value {
    let mut value = json!({ "type": event_type });
    if let (Some(target), Value::Object(extra)) = (value.as_object_mut(), fields) {
        for (key, item) in extra {
            target.insert(key, item);
        }
    }
    value
}

pub fn process_update(process: &Value, end: bool) -> Value {
    json!({
        "type": if end { "process_end" } else { "process_update" },
        "process": process,
    })
}

/// Serialize an `AgentMessage` in the wire shape used in snapshots.
pub fn agent_message_wire(message: &AgentMessage) -> Value {
    message_to_v3(message)
}


#[cfg(test)]
mod tests {
    use super::*;
    use quickpi_agent::message::AgentMessage;
    use quickpi_ai::types::{UserContent, UserMessage, UserRole};

    #[test]
    fn raw_turn_events_are_kept_but_client_projection_drops_them() {
        let start = agent_event_to_wire(&AgentEvent::TurnStart).unwrap();
        assert_eq!(start["type"], "turn_start");
        assert!(to_client_agent_event(start).is_none());

        let end = AgentEvent::TurnEnd {
            message: AgentMessage::User(UserMessage {
                role: UserRole,
                content: UserContent::Text("hello".into()),
                timestamp: 1,
            }),
            tool_results: Vec::new(),
        };
        let end = agent_event_to_wire(&end).unwrap();
        assert_eq!(end["type"], "turn_end");
        assert!(to_client_agent_event(end).is_none());

        // System messages stay raw for internal consumers but out of client wire.
        let system_event = AgentEvent::MessageEnd {
            message: AgentMessage::Custom(quickpi_agent::message::CustomMessage::new(
                "system",
                vec![quickpi_ai::types::Content::text("hidden")],
                Value::Null,
                1,
            )),
        };
        let system = agent_event_to_wire(&system_event).unwrap();
        assert_eq!(
            system.pointer("/message/customType").and_then(Value::as_str),
            Some("system")
        );
        assert!(to_client_agent_event(system).is_none());

        // Non-assistant starts are reduced to their role only for clients.
        let raw_start = json!({
            "type": "message_start",
            "message": {"role": "user", "content": "secret"},
        });
        let projected = to_client_agent_event(raw_start).unwrap();
        assert_eq!(projected["message"], json!({"role": "user"}));

        // message_end keeps the full message for every displayed role: the
        // client needs user content to settle its optimistic bubble and
        // toolResult content/toolCallId to render live tool results.
        let raw_user_end = json!({
            "type": "message_end",
            "message": {"role": "user", "content": "hello"},
        });
        let projected = to_client_agent_event(raw_user_end).unwrap();
        assert_eq!(projected["message"]["content"], json!("hello"));

        let raw_tool_end = json!({
            "type": "message_end",
            "message": {
                "role": "toolResult",
                "toolCallId": "call_1",
                "toolName": "read",
                "content": [{"type": "text", "text": "ok"}],
            },
        });
        let projected = to_client_agent_event(raw_tool_end).unwrap();
        assert_eq!(projected["message"]["toolCallId"], json!("call_1"));
        assert_eq!(projected["message"]["content"][0]["text"], json!("ok"));
    }

    #[test]
    fn settlement_events_pass_through_client_projection() {
        for raw in [
            json!({"type": "agent_settled", "aborted": true}),
            json!({"type": "prompt_done", "aborted": false}),
            json!({"type": "prompt_error", "errorMessage": "request aborted"}),
        ] {
            let projected = to_client_agent_event(raw.clone())
                .unwrap_or_else(|| panic!("projection dropped {raw}"));
            assert_eq!(projected, raw);
        }
    }
}
