//! The `codemode` tool for QuickPI: the model writes JavaScript that calls the
//! session's own tools, and only the script's output reaches the model.
//!
//! Ported from Pi Star's `agent/codemode_tool.rs` (Apache-2.0), adapted to the
//! vendored `quickpi-*` crates and ActForce's tool-selection / read-only rules.
//! Implementation notes:
//! - nested calls get ids of the form `<parent>/<n>` and carry
//!   `parentToolCallId` on emitted nested start/update/end events;
//! - `details.calls` is also streamed through the parent tool's `on_update` so
//!   the UI can show partial codemode progress;
//! - only active tools may be called, model-only subagent controls are never
//!   reachable from a script, and read-only sessions cannot reach write tools.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use quickpi_agent::agent_tool::AgentTool;
use quickpi_agent::error::AgentError;
use quickpi_agent::types::{AgentToolResult, TextContentOrImage, ToolResultPartial};
use quickpi_ai::types::{ImageContent, Schema, TextContent, Tool};
use quickpi_codemode::{
    CallRecord, ContentItem, DEFAULT_MEMORY_LIMIT_BYTES, ErrorKind, RunOptions, ScriptResult,
    ToolHost, ToolSpec,
};
use serde_json::{json, Map, Value};
use tokio_util::sync::CancellationToken;

use super::WRITE_CAPABLE_TOOLS;

/// Tools a script may not reach: subagent control tools are model-only, so a
/// codemode script should not start or steer children either.
pub const MODEL_ONLY_TOOLS: [&str; 13] = [
    "Agent",
    "subagent",
    "get_subagent_result",
    "get_subagent_results",
    "steer_subagent",
    "stop_subagent",
    "resume",
    "resume_subagent",
    "stopSubagent",
    crate::autonomy::roles::AUTONOMY_STATE_READ_TOOL,
    crate::autonomy::roles::AUTONOMY_STATE_UPDATE_TOOL,
    crate::autonomy::roles::AUTONOMY_REQUEST_NOTIFICATION_TOOL,
    crate::autonomy::roles::AUTONOMY_CONTROL_TOOL,
];

const DESCRIPTION: &str = "Run JavaScript in a sandbox: the input is the raw body of an async function (not JSON, no code fence). Tools are `await tools.<name>(args)`: the tools you are offered. Calls resolve to JSON values, or text for tools without an output type, and reject on failure. Only what you `return` or `text()` comes back, so filter, join and count inside the script. Also: `console.log()`, `image(dataUrlOrImageBlock)`, `exit()`, `store(key, value)`/`load(key)` across calls, an optional first line `// @options: {\"max_output_tokens\": 10000, \"timeout_ms\": 60000}`.";

/// Callback used to emit synthetic nested tool events into the session wire
/// stream. The event shape matches the server wire contract (`tool_execution_*`
/// with `parentToolCallId`).
pub type NestedEventSink = Arc<dyn Fn(Value) + Send + Sync>;

pub struct CodemodeTool {
    schema: Tool,
    /// The session's tools, by the name the model knows them by.
    tools: Arc<Vec<(String, Arc<dyn AgentTool>)>>,
    /// The session's active tool names; a script may only call what the model
    /// itself could call.
    active: Arc<parking_lot::RwLock<Vec<String>>>,
    read_only: bool,
    events: Option<NestedEventSink>,
}

impl CodemodeTool {
    pub fn new(
        tools: Arc<Vec<(String, Arc<dyn AgentTool>)>>,
        active: Arc<parking_lot::RwLock<Vec<String>>>,
    ) -> Self {
        Self {
            schema: Tool {
                name: "codemode".into(),
                description: DESCRIPTION.into(),
                parameters: Schema::new(json!({
                    "type": "object",
                    "properties": {
                        "code": {
                            "type": "string",
                            "description": "Raw JavaScript source."
                        }
                    },
                    "required": ["code"]
                })),
                constrained_sampling: None,
            },
            tools,
            active,
            read_only: false,
            events: None,
        }
    }

    /// Restrict the script to read-only tools even if the active list contains
    /// write-capable names.
    pub fn with_read_only(mut self, read_only: bool) -> Self {
        self.read_only = read_only;
        self
    }

    /// Emit nested `tool_execution_start/update/end` events for script calls.
    pub fn with_event_sink(mut self, sink: NestedEventSink) -> Self {
        self.events = Some(sink);
        self
    }
}

#[async_trait::async_trait]
impl AgentTool for CodemodeTool {
    fn schema(&self) -> &Tool {
        &self.schema
    }

    fn label(&self) -> &str {
        "codemode"
    }

    async fn execute(
        &self,
        tool_call_id: &str,
        params: Value,
        signal: CancellationToken,
        on_update: Arc<dyn Fn(ToolResultPartial) + Send + Sync>,
    ) -> Result<AgentToolResult, AgentError> {
        let code = params
            .get("code")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if code.trim().is_empty() {
            return Err(AgentError::tool(
                "code is required: write JavaScript source.",
            ));
        }

        let active = self.active.read().clone();
        let active_set: HashSet<&str> = active.iter().map(String::as_str).collect();
        let callable: Vec<(String, Arc<dyn AgentTool>)> = self
            .tools
            .iter()
            .filter(|(name, _)| active_set.contains(name.as_str()))
            .filter(|(name, _)| !MODEL_ONLY_TOOLS.contains(&name.as_str()))
            .filter(|(name, _)| !(self.read_only && WRITE_CAPABLE_TOOLS.contains(&name.as_str())))
            .filter(|(name, _)| name != "codemode")
            .cloned()
            .collect();

        let records = Arc::new(Mutex::new(Vec::<Value>::new()));
        let host = Arc::new(NestedHost {
            tools: callable.iter().cloned().collect(),
            specs: callable
                .iter()
                .map(|(name, tool)| ToolSpec {
                    name: name.clone(),
                    description: tool.schema().description.clone(),
                })
                .collect(),
            handle: tokio::runtime::Handle::current(),
            signal: signal.clone(),
            parent: tool_call_id.to_string(),
            calls: Arc::new(AtomicU64::new(0)),
            records: records.clone(),
            events: self.events.clone(),
            on_update: on_update.clone(),
        });

        let abort = Arc::new(AtomicBool::new(false));
        let abort_flag = abort.clone();
        let abort_signal = signal.clone();
        let watch = tokio::spawn(async move {
            abort_signal.cancelled().await;
            abort_flag.store(true, Ordering::Relaxed);
        });

        let parent_id = tool_call_id.to_string();
        let result = tokio::task::spawn_blocking(move || {
            quickpi_codemode::run(
                host,
                &code,
                RunOptions {
                    memory_limit_bytes: DEFAULT_MEMORY_LIMIT_BYTES,
                    timeout: None,
                    max_output_tokens: quickpi_codemode::DEFAULT_MAX_OUTPUT_TOKENS,
                    abort,
                    store: Map::new(),
                },
            )
        })
        .await
        .map_err(|error| AgentError::tool(format!("codemode task failed: {error}")))?;
        watch.abort();

        into_result(result, &parent_id)
    }
}

/// A nested call for the sandbox: it runs the real tool through the same
/// pipeline a model call would, with the parent's cancellation signal.
struct NestedHost {
    tools: HashMap<String, Arc<dyn AgentTool>>,
    specs: Vec<ToolSpec>,
    handle: tokio::runtime::Handle,
    signal: CancellationToken,
    parent: String,
    calls: Arc<AtomicU64>,
    records: Arc<Mutex<Vec<Value>>>,
    events: Option<NestedEventSink>,
    on_update: Arc<dyn Fn(ToolResultPartial) + Send + Sync>,
}

impl NestedHost {
    fn emit(&self, event: Value) {
        if let Some(sink) = &self.events {
            sink(event);
        }
    }

    fn detail_calls(&self) -> Value {
        let records = self.records.lock().expect("codemode calls poisoned");
        json!({
            "calls": records.clone(),
            "omittedCalls": 0,
        })
    }
}

impl ToolHost for NestedHost {
    fn tools(&self) -> Vec<ToolSpec> {
        self.specs.clone()
    }

    fn is_cancelled(&self) -> bool {
        self.signal.is_cancelled()
    }

    fn call(&self, name: &str, args: Value) -> Result<Value, String> {
        let tool = self
            .tools
            .get(name)
            .ok_or_else(|| format!("Unknown tool: {name}"))?;
        let ordinal = self.calls.fetch_add(1, Ordering::Relaxed) + 1;
        let id = format!("{}/{}", self.parent, ordinal);
        let preview = truncate(&args.to_string(), 200);
        let started = std::time::Instant::now();
        self.emit(json!({
            "type": "tool_execution_start",
            "toolCallId": id.clone(),
            "toolName": name,
            "parentToolCallId": self.parent,
            "args": args.clone(),
        }));
        let signal = self.signal.clone();
        let update_sink = self.events.clone();
        let update_id = id.clone();
        let update_name = name.to_string();
        let update_parent = self.parent.clone();
        let nested_updates: Arc<dyn Fn(ToolResultPartial) + Send + Sync> =
            Arc::new(move |partial: ToolResultPartial| {
                if let Some(sink) = &update_sink {
                    sink(json!({
                        "type": "tool_execution_update",
                        "toolCallId": update_id,
                        "toolName": update_name,
                        "parentToolCallId": update_parent,
                        "partialResult": crate::agent_runtime::events::tool_result_json(&partial),
                    }));
                }
            });
        let future = tool.execute(&id, args, signal, nested_updates);
        let outcome = self.handle.block_on(future);
        let duration_ms = started.elapsed().as_secs_f64() * 1000.0;
        let cancelled = self.signal.is_cancelled();
        let status = match &outcome {
            Ok(_) if cancelled => "cancelled",
            Ok(_) => "ok",
            Err(_) if cancelled => "cancelled",
            Err(_) => "error",
        };
        let is_error = !matches!(&outcome, Ok(_)) || cancelled;
        {
            let mut records = self.records.lock().expect("codemode calls poisoned");
            let mut record = json!({
                "id": id.clone(),
                "name": name,
                "args": preview,
                "status": status,
                "durationMs": duration_ms,
            });
            if let Err(error) = &outcome {
                record["error"] = Value::String(truncate(&error.to_string(), 500));
            } else if cancelled {
                record["error"] = Value::String("The caller aborted the script".into());
            }
            records.push(record);
        }
        (self.on_update)(AgentToolResult {
            content: Vec::new(),
            details: self.detail_calls(),
            usage: None,
            added_tool_names: Vec::new(),
            terminate: false,
        });
        let end_result = match &outcome {
            Ok(result) => crate::agent_runtime::events::tool_result_json(result),
            Err(error) => json!({
                "content": [{"type": "text", "text": error.to_string()}],
                "details": {},
                "usage": null,
                "terminate": false,
            }),
        };
        self.emit(json!({
            "type": "tool_execution_end",
            "toolCallId": id.clone(),
            "toolName": name,
            "parentToolCallId": self.parent,
            "result": end_result,
            "isError": is_error,
        }));
        match outcome {
            Ok(result) => Ok(content_to_value(result.content)),
            Err(error) => {
                if cancelled {
                    Err("The caller aborted the script".into())
                } else {
                    Err(error.to_string())
                }
            }
        }
    }
}

fn content_to_value(content: Vec<TextContentOrImage>) -> Value {
    let mut texts = Vec::new();
    let mut images = Vec::new();
    for block in content {
        match block {
            TextContentOrImage::Text(text) => texts.push(text.text),
            TextContentOrImage::Image(image) => images.push(json!({
                "type": "image",
                "data": image.data,
                "mimeType": image.mime_type,
            })),
        }
    }
    if images.is_empty() {
        return Value::String(texts.join("\n"));
    }
    if texts.is_empty() && images.len() == 1 {
        return images.remove(0);
    }
    let mut blocks: Vec<Value> = texts
        .into_iter()
        .map(|text| json!({ "type": "text", "text": text }))
        .collect();
    blocks.extend(images);
    Value::Array(blocks)
}

/// Turn a script result into the tool result the interface renders: the header
/// QuickPI codemode cards expect, the output blocks, and the nested calls.
fn into_result(
    result: ScriptResult,
    parent_id: &str,
) -> Result<AgentToolResult, AgentError> {
    let header = format!(
        "Script {}\nWall time {:.1} seconds\nOutput:\n",
        if result.ok { "completed" } else { "failed" },
        result.wall_time.as_secs_f64()
    );
    let mut content: Vec<TextContentOrImage> = vec![text_block(header)];
    for item in result.output {
        match item {
            ContentItem::Text(text) => content.push(text_block(text)),
            ContentItem::Image { data, mime_type } => {
                content.push(TextContentOrImage::Image(ImageContent {
                    kind: quickpi_ai::types::ImageContentType,
                    data,
                    mime_type,
                }));
            }
        }
    }
    let mut calls = result.calls;
    for (index, call) in calls.iter_mut().enumerate() {
        call.id = format!("{}/{}", parent_id, index + 1);
    }
    let mut details = calls_details(&calls);
    if let Some(path) = &result.full_output_path {
        details["fullOutputPath"] = Value::String(path.clone());
    }
    match result.error {
        Some(error) => {
            let message = error_message(&error);
            content.push(text_block(format!("Script error:\n{message}")));
            Err(AgentError::tool(
                content
                    .into_iter()
                    .filter_map(|block| match block {
                        TextContentOrImage::Text(text) => Some(text.text),
                        TextContentOrImage::Image(_) => None,
                    })
                    .collect::<Vec<_>>()
                    .join("\n"),
            ))
        }
        None => Ok(AgentToolResult {
            content,
            details,
            usage: None,
            added_tool_names: Vec::new(),
            terminate: false,
        }),
    }
}

fn calls_details(calls: &[CallRecord]) -> Value {
    json!({
        "calls": calls.iter().map(CallRecord::to_json).collect::<Vec<_>>(),
        "omittedCalls": 0,
    })
}

fn error_message(error: &quickpi_codemode::ScriptError) -> String {
    match error.kind {
        ErrorKind::Script => match &error.stack {
            Some(stack) if stack.contains(&error.message) || error.message.is_empty() => {
                stack.clone()
            }
            Some(stack) => format!("{}\n{stack}", error.message),
            None => error.message.clone(),
        },
        ErrorKind::Timeout => format!("Script timed out: {}", error.message),
        ErrorKind::Aborted => format!("Script aborted: {}", error.message),
        ErrorKind::Sandbox => format!("Script sandbox failed: {}", error.message),
        ErrorKind::InvalidSource => error.message.clone(),
    }
}

fn text_block(text: impl Into<String>) -> TextContentOrImage {
    TextContentOrImage::Text(TextContent {
        kind: quickpi_ai::types::TextContentType,
        text: text.into(),
        text_signature: None,
    })
}

fn truncate(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_string();
    }
    let mut truncated: String = text.chars().take(limit).collect();
    truncated.push('…');
    truncated
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    struct FakeTool {
        schema: Tool,
        hits: Arc<AtomicUsize>,
    }

    impl FakeTool {
        fn new(name: &str) -> Arc<Self> {
            Arc::new(Self {
                schema: Tool {
                    name: name.into(),
                    description: format!("{name} test tool"),
                    parameters: Schema::new(json!({"type": "object"})),
                    constrained_sampling: None,
                },
                hits: Arc::new(AtomicUsize::new(0)),
            })
        }
    }

    #[async_trait::async_trait]
    impl AgentTool for FakeTool {
        fn schema(&self) -> &Tool {
            &self.schema
        }
        fn label(&self) -> &str {
            &self.schema.name
        }
        async fn execute(
            &self,
            _tool_call_id: &str,
            params: Value,
            _signal: CancellationToken,
            _on_update: Arc<dyn Fn(ToolResultPartial) + Send + Sync>,
        ) -> Result<AgentToolResult, AgentError> {
            self.hits.fetch_add(1, Ordering::SeqCst);
            match self.schema.name.as_str() {
                "echo" => Ok(AgentToolResult::text(
                    params.get("value").cloned().unwrap_or(Value::Null).to_string(),
                )),
                "fail" => Err(AgentError::tool("the tool failed")),
                "write" => Ok(AgentToolResult::text("wrote")),
                other => Err(AgentError::tool(format!("unknown tool {other}"))),
            }
        }
    }

    fn make_tool(
        names: &[&str],
        active: Vec<&str>,
        read_only: bool,
        events: Option<NestedEventSink>,
    ) -> CodemodeTool {
        let tools: Vec<(String, Arc<dyn AgentTool>)> = names
            .iter()
            .map(|name| {
                let tool = FakeTool::new(name);
                (name.to_string(), tool as Arc<dyn AgentTool>)
            })
            .collect();
        let active = Arc::new(parking_lot::RwLock::new(
            active.into_iter().map(str::to_string).collect(),
        ));
        let mut tool = CodemodeTool::new(Arc::new(tools), active).with_read_only(read_only);
        if let Some(events) = events {
            tool = tool.with_event_sink(events);
        }
        tool
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn nested_calls_have_child_ids_parent_ids_events_and_details() {
        let events: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
        let events_sink = events.clone();
        let tool = make_tool(
            &["echo", "write"],
            vec!["echo", "write", "codemode"],
            false,
            Some(Arc::new(move |event| {
                events_sink.lock().unwrap().push(event);
            })),
        );
        let updates: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
        let updates_sink = updates.clone();
        let result = tool
            .execute(
                "call-1",
                json!({"code": "const v = await tools.echo({ value: 7 }); text(v); return 1;"}),
                CancellationToken::new(),
                Arc::new(move |partial| {
                    updates_sink.lock().unwrap().push(partial.details);
                }),
            )
            .await
            .unwrap();
        let text = result
            .content
            .iter()
            .filter_map(|block| match block {
                TextContentOrImage::Text(text) => Some(text.text.clone()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("Script completed"), "{text}");
        assert!(text.contains("7"), "{text}");
        assert_eq!(result.details["calls"][0]["id"], "call-1/1");
        assert_eq!(result.details["calls"][0]["name"], "echo");
        assert_eq!(result.details["calls"][0]["status"], "ok");
        assert_eq!(result.details["omittedCalls"], 0);
        assert!(!updates.lock().unwrap().is_empty());
        assert_eq!(updates.lock().unwrap()[0]["calls"][0]["id"], "call-1/1");
        let captured = events.lock().unwrap();
        let start = captured
            .iter()
            .find(|event| event["type"] == "tool_execution_start")
            .unwrap();
        assert_eq!(start["toolCallId"], "call-1/1");
        assert_eq!(start["parentToolCallId"], "call-1");
        assert_eq!(start["toolName"], "echo");
        let end = captured
            .iter()
            .find(|event| event["type"] == "tool_execution_end")
            .unwrap();
        assert_eq!(end["toolCallId"], "call-1/1");
        assert_eq!(end["parentToolCallId"], "call-1");
        assert_eq!(end["isError"], false);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn failed_nested_call_is_reported_and_script_can_catch() {
        let tool = make_tool(
            &["fail"],
            vec!["fail", "codemode"],
            false,
            None,
        );
        let result = tool
            .execute(
                "call-2",
                json!({"code": "try { await tools.fail(); } catch (error) { text(error.message); }"}),
                CancellationToken::new(),
                Arc::new(|_| {}),
            )
            .await
            .unwrap();
        assert_eq!(result.details["calls"][0]["status"], "error");
        assert!(result.details["calls"][0]["error"]
            .as_str()
            .unwrap()
            .contains("the tool failed"));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn inactive_readonly_and_model_only_tools_are_not_callable() {
        let tool = make_tool(
            &["echo", "write", "Agent"],
            vec!["echo", "write", "Agent", "codemode"],
            true,
            None,
        );
        let result = tool
            .execute(
                "call-3",
                json!({"code": "text(typeof tools.write + ',' + typeof tools.Agent + ',' + typeof tools.echo);"}),
                CancellationToken::new(),
                Arc::new(|_| {}),
            )
            .await
            .unwrap();
        let text = result
            .content
            .iter()
            .filter_map(|block| match block {
                TextContentOrImage::Text(text) => Some(text.text.clone()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("undefined,undefined,function"), "{text}");
    }
}
