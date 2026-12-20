//! A QuickJS sandbox for model-written scripts that call tools.
//!
//! This is the QuickPI counterpart of pi's `codemode` tool: the model writes
//! JavaScript, the script runs in an embedded QuickJS VM (no filesystem, no
//! network, no timers), and the only capability it has is calling the tools the
//! host injects. Only the script's output and return value reach the model.
//!
//! The sandbox deliberately mirrors pi's `@earendil-works/quickpi-codemode`:
//! - scripts are the body of an async function (`await` and `return` work),
//! - an optional first line `// @options: {"max_output_tokens":…,"timeout_ms":…}`,
//! - `tools.<name>(args)` returns a promise; a failed call rejects,
//! - `text()`, `image()`, `console.*`, `exit()`, `store()`/`load()`, `ALL_TOOLS`,
//! - output laid out with `==> text N/M <==` separators and a `<console_output>`
//!   block, and the result starts with pi's `Script completed`/`Script failed`
//!   header so the interface renders it like the standard engine's cards.

mod source;

pub use source::{parse_source, SourceError, SourceOptions};

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use rquickjs::{Context, Function, Promise, Runtime};
use serde_json::{json, Map, Value};

/// One callable tool, as the script sees it.
#[derive(Debug, Clone)]
pub struct ToolSpec {
    /// The tool's real name, as the interface and the model know it.
    pub name: String,
    /// What the tool does, one line or a short paragraph.
    pub description: String,
}

/// What a script may call and how a call is executed.
pub trait ToolHost {
    fn tools(&self) -> Vec<ToolSpec>;
    /// Run one nested call. `Err` rejects the script's promise; a JSON value
    /// resolves it.
    fn call(&self, name: &str, args: Value) -> Result<Value, String>;
    /// Whether a currently running call may continue; checked before each call
    /// and by the VM's interrupt handler.
    fn is_cancelled(&self) -> bool {
        false
    }
}

/// Where a script stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    /// The script threw, or its source did not compile.
    Script,
    /// The deadline from `// @options` (or the caller) passed.
    Timeout,
    /// The caller cancelled the run.
    Aborted,
    /// The sandbox itself failed (VM error, output limit).
    Sandbox,
    /// The `// @options` line or the source text is invalid.
    InvalidSource,
}

impl ErrorKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ErrorKind::Script => "script",
            ErrorKind::Timeout => "timeout",
            ErrorKind::Aborted => "aborted",
            ErrorKind::Sandbox => "sandbox",
            ErrorKind::InvalidSource => "invalid-source",
        }
    }
}

#[derive(Debug, Clone)]
pub struct ScriptError {
    pub kind: ErrorKind,
    pub message: String,
    pub stack: Option<String>,
}

/// One item of the script's output, after formatting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContentItem {
    Text(String),
    Image { data: String, mime_type: String },
}

/// One nested tool call, as the transcript's codemode card lists it.
#[derive(Debug, Clone)]
pub struct CallRecord {
    pub id: String,
    pub name: String,
    /// Compact JSON of the arguments, truncated like pi's preview.
    pub args: String,
    /// `ok`, `error` or `cancelled`.
    pub status: &'static str,
    pub duration_ms: f64,
    pub error: Option<String>,
}

impl CallRecord {
    pub fn to_json(&self) -> Value {
        let mut object = Map::new();
        object.insert("id".into(), Value::String(self.id.clone()));
        object.insert("name".into(), Value::String(self.name.clone()));
        object.insert("args".into(), Value::String(self.args.clone()));
        object.insert("status".into(), Value::String(self.status.into()));
        object.insert("durationMs".into(), json!(self.duration_ms));
        if let Some(error) = &self.error {
            object.insert("error".into(), Value::String(error.clone()));
        }
        Value::Object(object)
    }
}

/// `store()` writes of a successful script, so the caller can persist them.
#[derive(Debug, Clone, Default)]
pub struct StoreWrites {
    pub set: Map<String, Value>,
    pub delete: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct ScriptResult {
    pub ok: bool,
    /// Formatted output; text and image items in the order the script produced
    /// them, with console lines last.
    pub output: Vec<ContentItem>,
    pub calls: Vec<CallRecord>,
    pub error: Option<ScriptError>,
    pub store_writes: StoreWrites,
    pub wall_time: Duration,
    /// The temp file holding the untruncated output, when it was truncated.
    pub full_output_path: Option<String>,
    /// Whether the caller aborted the run.
    pub aborted: bool,
}

pub const DEFAULT_MAX_OUTPUT_TOKENS: u64 = 10_000;
/// pi's sandbox heap limit.
pub const DEFAULT_MEMORY_LIMIT_BYTES: usize = 256 * 1024 * 1024;
const CHARS_PER_TOKEN: usize = 4;
/// pi's output limits: a script that floods the transcript fails instead of
/// swallowing the session.
const MAX_OUTPUT_CHARS: usize = 16_777_216;
const MAX_OUTPUT_CALLS: usize = 100_000;
const ARGS_PREVIEW_CHARS: usize = 200;
const ERROR_PREVIEW_CHARS: usize = 500;

/// Options the caller controls; the script's `// @options` line can only lower
/// the output budget or set a deadline.
#[derive(Debug, Clone)]
pub struct RunOptions {
    pub memory_limit_bytes: usize,
    /// `None` means "no deadline", like pi with no `// @options` line.
    pub timeout: Option<Duration>,
    pub max_output_tokens: u64,
    pub abort: Arc<AtomicBool>,
    /// Values from earlier scripts in the same session.
    pub store: Map<String, Value>,
}

impl Default for RunOptions {
    fn default() -> Self {
        Self {
            memory_limit_bytes: DEFAULT_MEMORY_LIMIT_BYTES,
            timeout: None,
            max_output_tokens: DEFAULT_MAX_OUTPUT_TOKENS,
            abort: Arc::new(AtomicBool::new(false)),
            store: Map::new(),
        }
    }
}

#[derive(Debug, Clone)]
enum Item {
    Text(String),
    Console(String),
    Image { data: String, mime_type: String },
}

#[derive(Default)]
struct State {
    items: Vec<Item>,
    calls: Vec<CallRecord>,
    chars: usize,
    count: usize,
}

impl State {
    fn push_text(&mut self, text: String) -> Result<(), String> {
        self.chars += text.len();
        self.count += 1;
        if self.chars > MAX_OUTPUT_CHARS || self.count > MAX_OUTPUT_CALLS {
            return Err("The script produced too much output; write large data with a tool and print only what matters.".into());
        }
        self.items.push(Item::Text(text));
        Ok(())
    }

    fn push_console(&mut self, text: String) -> Result<(), String> {
        self.chars += text.len();
        self.count += 1;
        if self.chars > MAX_OUTPUT_CHARS || self.count > MAX_OUTPUT_CALLS {
            return Err("The script produced too much output; write large data with a tool and print only what matters.".into());
        }
        self.items.push(Item::Console(text));
        Ok(())
    }
}

/// Run one script. Never panics: every failure becomes `ok: false` with an
/// error the caller can show.
pub fn run(host: Arc<dyn ToolHost>, input: &str, options: RunOptions) -> ScriptResult {
    let started = Instant::now();
    match execute(host, input, options, started) {
        Ok(mut result) => {
            result.wall_time = started.elapsed();
            result
        }
        Err(error) => ScriptResult {
            ok: false,
            output: Vec::new(),
            calls: Vec::new(),
            error: Some(error),
            store_writes: StoreWrites::default(),
            wall_time: started.elapsed(),
            full_output_path: None,
            aborted: false,
        },
    }
}

fn execute(
    host: Arc<dyn ToolHost>,
    input: &str,
    options: RunOptions,
    started: Instant,
) -> Result<ScriptResult, ScriptError> {
    let (code, source_options) = parse_source(input).map_err(|error| ScriptError {
        kind: ErrorKind::InvalidSource,
        message: error.to_string(),
        stack: None,
    })?;
    let timeout = source_options.timeout.or(options.timeout);
    let max_output_tokens = source_options
        .max_output_tokens
        .unwrap_or(options.max_output_tokens);

    let specs = host.tools();
    let state = Rc::new(RefCell::new(State::default()));
    let abort = options.abort.clone();
    // 0 = none, 1 = deadline, 2 = caller abort.
    let interrupted = Arc::new(AtomicU8::new(0));
    let deadline = timeout.map(|timeout| started + timeout);

    let runtime = Runtime::new().map_err(|error| ScriptError {
        kind: ErrorKind::Sandbox,
        message: format!("QuickJS runtime: {error}"),
        stack: None,
    })?;
    runtime.set_memory_limit(options.memory_limit_bytes);
    // Deep recursion must surface as a catchable RangeError, not a native
    // stack overflow that takes the process down.
    // pi's sandbox cap: deep recursion fails as a catchable RangeError instead
    // of overflowing the host thread's native stack.
    runtime.set_max_stack_size(512 * 1024);
    {
        let interrupted = interrupted.clone();
        let abort = abort.clone();
        runtime.set_interrupt_handler(Some(Box::new(move || {
            if abort.load(Ordering::Relaxed) {
                interrupted.store(2, Ordering::Relaxed);
                return true;
            }
            if let Some(deadline) = deadline {
                if Instant::now() >= deadline {
                    interrupted.store(1, Ordering::Relaxed);
                    return true;
                }
            }
            false
        })));
    }

    let context = Context::full(&runtime).map_err(|error| ScriptError {
        kind: ErrorKind::Sandbox,
        message: format!("QuickJS context: {error}"),
        stack: None,
    })?;
    let store_json = Value::Object(options.store.clone()).to_string();
    let specs_json = Value::Array(
        specs
            .iter()
            .map(|spec| {
                json!({
                    "name": identifier(&spec.name),
                    "real": spec.name,
                    "description": spec.description,
                })
            })
            .collect(),
    )
    .to_string();
    let tool_names: std::collections::HashMap<String, String> = specs
        .iter()
        .map(|spec| (identifier(&spec.name), spec.name.clone()))
        .collect();

    let outcome: Result<Value, ScriptError> = context.with(|ctx| {
        if let Err(error) = install(
            &ctx,
            host.clone(),
            state.clone(),
            tool_names,
            &specs_json,
            &store_json,
        ) {
            // A caller that aborts before the script starts interrupts the
            // setup eval itself.
            if let Some(interrupted) = interruption_error(&interrupted, timeout) {
                return Err(interrupted);
            }
            return Err(ScriptError {
                kind: ErrorKind::Sandbox,
                message: format!("codemode sandbox setup: {error}"),
                stack: None,
            });
        }
        let wrapped = wrap_script(&code);
        let promise = match ctx.eval::<Promise, _>(wrapped) {
            Ok(promise) => promise,
            Err(error) => {
                if let Some(interrupted) = interruption_error(&interrupted, timeout) {
                    return Err(interrupted);
                }
                if matches!(error, rquickjs::Error::WouldBlock) {
                    return Err(never_settled());
                }
                let value = ctx.catch();
                return Err(exception_error(&ctx, value, ErrorKind::Script));
            }
        };
        match promise.finish::<String>() {
            Ok(text) => serde_json::from_str::<Value>(&text).map_err(|error| ScriptError {
                kind: ErrorKind::Sandbox,
                message: format!("codemode returned an unreadable result: {error}"),
                stack: None,
            }),
            Err(error) => {
                if let Some(interrupted) = interruption_error(&interrupted, timeout) {
                    return Err(interrupted);
                }
                if matches!(error, rquickjs::Error::WouldBlock) {
                    return Err(never_settled());
                }
                let value = ctx.catch();
                let kind = if value.is_uncatchable_error() {
                    ErrorKind::Sandbox
                } else {
                    ErrorKind::Script
                };
                Err(exception_error(&ctx, value, kind))
            }
        }
    });

    let calls = state.borrow().calls.clone();

    let mut result = ScriptResult {
        ok: true,
        output: Vec::new(),
        calls,
        error: None,
        store_writes: StoreWrites::default(),
        wall_time: started.elapsed(),
        full_output_path: None,
        aborted: aborted(&interrupted),
    };

    let payload = match outcome {
        Ok(payload) => payload,
        Err(error) => {
            result.ok = false;
            result.aborted = error.kind == ErrorKind::Aborted;
            result.error = Some(error);
            // Keep the output produced before the failure, as pi does.
            let (output, spill) = format_output(&state.borrow().items, max_output_tokens);
            result.output = output;
            result.full_output_path = spill;
            return Ok(result);
        }
    };

    // An interrupt (deadline or caller abort) can surface through the script's
    // own catch; the flag is the authority on why the run stopped.
    let interruption = interrupted.load(Ordering::Relaxed);
    if interruption != 0 && payload.get("ok").and_then(Value::as_bool) != Some(true) {
        result.ok = false;
        result.aborted = interruption == 2;
        let kind = if interruption == 2 {
            ErrorKind::Aborted
        } else {
            ErrorKind::Timeout
        };
        result.error = Some(ScriptError {
            kind,
            message: if kind == ErrorKind::Timeout {
                format!(
                    "Execution timed out after {} ms",
                    timeout
                        .map(|timeout| timeout.as_millis())
                        .unwrap_or_default()
                )
            } else {
                "The caller aborted the script".into()
            },
            stack: None,
        });
        let (output, spill) = format_output(&state.borrow().items, max_output_tokens);
        result.output = output;
        result.full_output_path = spill;
        return Ok(result);
    }

    let exited = payload
        .get("exited")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if payload.get("ok").and_then(Value::as_bool) == Some(true) {
        if let Some(text) = payload.get("text").and_then(Value::as_str) {
            let mut state = state.borrow_mut();
            state.items.push(Item::Text(text.to_string()));
        }
        if let Some(store) = payload.get("store").and_then(Value::as_object) {
            result.store_writes.set = store
                .iter()
                .filter(|(_, value)| !value.is_null())
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect();
        }
        let (output, spill) = format_output(&state.borrow().items, max_output_tokens);
        result.output = output;
        result.full_output_path = spill;
        return Ok(result);
    }

    result.ok = false;
    let kind = if exited {
        ErrorKind::Script
    } else {
        match payload.get("error") {
            Some(error) => {
                let name = error.get("name").and_then(Value::as_str).unwrap_or("Error");
                let message = error.get("message").and_then(Value::as_str).unwrap_or("");
                let stack = error
                    .get("stack")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                result.error = Some(ScriptError {
                    kind: ErrorKind::Script,
                    message: if message.is_empty() {
                        name.to_string()
                    } else {
                        format!("{name}: {message}")
                    },
                    stack,
                });
                ErrorKind::Script
            }
            None => ErrorKind::Sandbox,
        }
    };
    if result.error.is_none() {
        result.error = Some(ScriptError {
            kind,
            message: "The script failed".into(),
            stack: None,
        });
    }
    let (output, spill) = format_output(&state.borrow().items, max_output_tokens);
    result.output = output;
    result.full_output_path = spill;
    Ok(result)
}

/// Why an interruption stopped the run, once the VM reports one.
fn interruption_error(
    interrupted: &Arc<AtomicU8>,
    timeout: Option<Duration>,
) -> Option<ScriptError> {
    match interrupted.load(Ordering::Relaxed) {
        2 => Some(ScriptError {
            kind: ErrorKind::Aborted,
            message: "The caller aborted the script".into(),
            stack: None,
        }),
        1 => Some(ScriptError {
            kind: ErrorKind::Timeout,
            message: format!(
                "Execution timed out after {} ms",
                timeout
                    .map(|timeout| timeout.as_millis())
                    .unwrap_or_default()
            ),
            stack: None,
        }),
        _ => None,
    }
}

/// The script returned a promise that nothing in the sandbox can settle.
fn never_settled() -> ScriptError {
    ScriptError {
        kind: ErrorKind::Sandbox,
        message: "The script waited on a promise nothing can settle".into(),
        stack: None,
    }
}

fn aborted(interrupted: &Arc<AtomicU8>) -> bool {
    interrupted.load(Ordering::Relaxed) == 2
}

fn install(
    ctx: &rquickjs::Ctx<'_>,
    host: Arc<dyn ToolHost>,
    state: Rc<RefCell<State>>,
    tool_names: std::collections::HashMap<String, String>,
    specs_json: &str,
    store_json: &str,
) -> Result<(), rquickjs::Error> {
    let globals = ctx.globals();
    let call_state = state.clone();
    let call_host = host.clone();
    let names = tool_names.clone();
    let call = Function::new(
        ctx.clone(),
        move |identifier: String, args: String| -> String {
            let name = names.get(&identifier).cloned().unwrap_or(identifier);
            let args = serde_json::from_str::<Value>(&args).unwrap_or(Value::Null);
            let args = if args.is_null() { json!({}) } else { args };
            let preview = truncate(&args.to_string(), ARGS_PREVIEW_CHARS);
            let started = Instant::now();
            let mut record = CallRecord {
                id: String::new(),
                name: name.clone(),
                args: preview,
                status: "ok",
                duration_ms: 0.0,
                error: None,
            };
            let outcome = if call_host.is_cancelled() {
                Err("The caller aborted the script".to_string())
            } else {
                call_host.call(&name, args)
            };
            record.duration_ms = started.elapsed().as_secs_f64() * 1000.0;
            {
                let mut state = call_state.borrow_mut();
                record.id = format!("codemode/{}", state.calls.len() + 1);
                match &outcome {
                    Ok(_) => record.status = "ok",
                    Err(error) => {
                        record.status = if call_host.is_cancelled() {
                            "cancelled"
                        } else {
                            "error"
                        };
                        record.error = Some(truncate(error, ERROR_PREVIEW_CHARS));
                    }
                }
                state.calls.push(record);
            }
            match outcome {
                Ok(value) => json!({ "ok": true, "value": value }).to_string(),
                Err(error) => json!({ "ok": false, "error": error }).to_string(),
            }
        },
    )?;
    globals.set("__call", call)?;

    let text_state = state.clone();
    let text = Function::new(
        ctx.clone(),
        move |text: String| -> Result<(), rquickjs::Error> {
            text_state
                .borrow_mut()
                .push_text(text)
                .map_err(|error| rquickjs::Error::new_from_js_message("text", "output", error))
        },
    )?;
    globals.set("__text", text)?;

    let console_state = state.clone();
    let console = Function::new(
        ctx.clone(),
        move |line: String| -> Result<(), rquickjs::Error> {
            console_state
                .borrow_mut()
                .push_console(line)
                .map_err(|error| rquickjs::Error::new_from_js_message("console", "output", error))
        },
    )?;
    globals.set("__console", console)?;

    let image_state = state.clone();
    let image = Function::new(ctx.clone(), move |value: String| -> String {
        let parsed = serde_json::from_str::<Value>(&value).unwrap_or(Value::Null);
        match image_block(&parsed) {
            Ok((data, mime_type)) => {
                let mut state = image_state.borrow_mut();
                state.count += 1;
                if state.count > MAX_OUTPUT_CALLS {
                    return "The script produced too many output items.".into();
                }
                state.items.push(Item::Image { data, mime_type });
                String::new()
            }
            Err(error) => error,
        }
    })?;
    globals.set("__image", image)?;

    let prelude = prelude()
        .replace("__SPECS__", specs_json)
        .replace("__STORE__", store_json);
    ctx.eval::<(), _>(prelude)?;
    Ok(())
}

fn image_block(value: &Value) -> Result<(String, String), String> {
    let (raw, mime) = if let Some(data) = value.as_str() {
        (data.to_string(), None)
    } else if let Some(url) = value.get("image_url").and_then(Value::as_str) {
        (url.to_string(), None)
    } else if value.get("type").and_then(Value::as_str) == Some("image") {
        (
            value
                .get("data")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            value
                .get("mimeType")
                .and_then(Value::as_str)
                .map(str::to_owned),
        )
    } else {
        return Err(
            "image() accepts a base64 data: URL, an { image_url } object, or an image block".into(),
        );
    };
    if raw.starts_with("http://") || raw.starts_with("https://") {
        return Err("Remote image URLs are not supported; pass base64 data instead".into());
    }
    let (mime, data) = match raw.strip_prefix("data:") {
        Some(rest) => match rest.split_once(";base64,") {
            Some((mime, data)) => (mime.to_string(), data.to_string()),
            None => return Err("image() needs a base64 data: URL".into()),
        },
        None => (mime.unwrap_or_else(|| "image/png".into()), raw.clone()),
    };
    if !mime.starts_with("image/") {
        return Err(format!("image() needs an image type, got {mime}"));
    }
    if data.is_empty() {
        return Err("image() needs image data".into());
    }
    Ok((data, mime))
}

fn prelude() -> &'static str {
    r#"
const __specs = __SPECS__;
const __store = __STORE__;
const __valueText = (value) => {
  if (typeof value === "string") return value;
  try {
    const text = JSON.stringify(value);
    return text === undefined ? String(value) : text;
  } catch (error) {
    return String(value);
  }
};
const tools = {};
for (const spec of __specs) {
  const call = function (args) {
    const outcome = JSON.parse(__call(spec.name, JSON.stringify(args === undefined ? null : args)));
    if (outcome.ok) return Promise.resolve(outcome.value);
    return Promise.reject(new Error(outcome.error));
  };
  tools[spec.name] = call;
  if (spec.real !== spec.name) tools[spec.real] = call;
}
globalThis.tools = tools;
globalThis.ALL_TOOLS = __specs.map((spec) => ({ name: spec.name, description: spec.description }));
globalThis.text = (value) => __text(__valueText(value));
globalThis.image = (value) => {
  const problem = __image(JSON.stringify(value));
  if (problem) throw new Error(problem);
};
globalThis.exit = () => { throw { __codemodeExit: true }; };
globalThis.console = {};
for (const level of ["log", "info", "warn", "error", "debug"]) {
  globalThis.console[level] = (...args) => __console(args.map(__valueText).join(" "));
}
globalThis.store = (key, value) => {
  if (value === undefined) delete __store[String(key)];
  else __store[String(key)] = value;
};
globalThis.load = (key) => __store[String(key)];
"#
}

fn wrap_script(code: &str) -> String {
    [
        "(async () => {\n  try {\n    const __value = await (async () => {\n",
        code,
        "\n    })();\n    const __result = { ok: true, exited: false };\n    if (__value !== undefined) {\n      try { __result.text = typeof __value === \"string\" ? __value : (JSON.stringify(__value) ?? String(__value)); }\n      catch (error) { __result.text = String(__value); }\n    }\n    try { __result.store = JSON.parse(JSON.stringify(__store)); } catch (error) { __result.store = {}; }\n    return JSON.stringify(__result);\n  } catch (__error) {\n    if (__error && __error.__codemodeExit) return JSON.stringify({ ok: true, exited: true });\n    const __failure = { ok: false, error: { name: \"Error\", message: String(__error && __error.message !== undefined ? __error.message : __error) } };\n    if (__error && typeof __error.name === \"string\") __failure.error.name = __error.name;\n    if (__error && typeof __error.stack === \"string\") __failure.error.stack = __error.stack;\n    return JSON.stringify(__failure);\n  }\n})()",
    ]
    .concat()
}

fn exception_error(
    ctx: &rquickjs::Ctx<'_>,
    value: rquickjs::Value<'_>,
    kind: ErrorKind,
) -> ScriptError {
    let exception = value
        .into_object()
        .and_then(rquickjs::Exception::from_object);
    let message = exception
        .as_ref()
        .and_then(|exception| exception.message())
        .unwrap_or_else(|| {
            let _ = ctx;
            "the script could not be evaluated".into()
        });
    let stack = exception.as_ref().and_then(|exception| exception.stack());
    ScriptError {
        kind,
        message,
        stack,
    }
}

/// The identifier a script uses for a tool, matching pi's
/// `toCodemodeIdentifier`: every character not valid in an identifier becomes
/// `_`, and an empty name becomes `_`.
pub fn identifier(name: &str) -> String {
    let mut identifier = String::new();
    for character in name.chars() {
        let valid = if identifier.is_empty() {
            character.is_ascii_alphabetic() || character == '_' || character == '$'
        } else {
            character.is_ascii_alphanumeric() || character == '_' || character == '$'
        };
        identifier.push(if valid { character } else { '_' });
    }
    if identifier.is_empty() {
        "_".into()
    } else {
        identifier
    }
}

fn truncate(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_string();
    }
    let mut truncated: String = text.chars().take(limit).collect();
    truncated.push('…');
    truncated
}

/// Lay out the script's output: text items get `==> text N/M <==` separators
/// when there is more than one, console lines follow in one block, and images
/// keep their place.
fn format_output(items: &[Item], max_output_tokens: u64) -> (Vec<ContentItem>, Option<String>) {
    let total = items
        .iter()
        .filter(|item| matches!(item, Item::Text(_)))
        .count();
    let mut output: Vec<ContentItem> = Vec::new();
    let mut console: Vec<String> = Vec::new();
    let mut index = 0;
    for item in items {
        match item {
            Item::Text(text) => {
                index += 1;
                let text = if total > 1 {
                    format!("==> text {index}/{total} <==\n{text}")
                } else {
                    text.clone()
                };
                output.push(ContentItem::Text(text));
            }
            Item::Console(line) => console.push(line.clone()),
            Item::Image { data, mime_type } => output.push(ContentItem::Image {
                data: data.clone(),
                mime_type: mime_type.clone(),
            }),
        }
    }
    if !console.is_empty() {
        output.push(ContentItem::Text(format!(
            "<console_output>\n{}\n</console_output>",
            console.join("\n")
        )));
    }
    let joined = join_adjacent_text(output);
    truncate_output(joined, max_output_tokens)
}

fn join_adjacent_text(items: Vec<ContentItem>) -> Vec<ContentItem> {
    let mut joined = Vec::new();
    let mut parts: Vec<String> = Vec::new();
    let mut last_part = String::new();
    let flush = |parts: &mut Vec<String>, last_part: &mut String, joined: &mut Vec<ContentItem>| {
        if !parts.is_empty() {
            joined.push(ContentItem::Text(parts.join("")));
        }
        parts.clear();
        last_part.clear();
    };
    for item in items {
        match item {
            ContentItem::Text(text) => {
                if !last_part.is_empty() && !last_part.ends_with('\n') {
                    parts.push("\n".into());
                    last_part = "\n".into();
                }
                parts.push(text.clone());
                if !text.is_empty() {
                    last_part = text;
                }
            }
            image => {
                flush(&mut parts, &mut last_part, &mut joined);
                joined.push(image);
            }
        }
    }
    flush(&mut parts, &mut last_part, &mut joined);
    joined
}

fn truncate_output(
    items: Vec<ContentItem>,
    max_output_tokens: u64,
) -> (Vec<ContentItem>, Option<String>) {
    let combined = items
        .iter()
        .filter_map(|item| match item {
            ContentItem::Text(text) => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n");
    let budget = usize::try_from(max_output_tokens)
        .unwrap_or(usize::MAX)
        .saturating_mul(CHARS_PER_TOKEN);
    if combined.is_empty() || combined.len() <= budget {
        return (items, None);
    }
    let head_chars = budget / 2;
    let tail_chars = budget - head_chars;
    let head: String = combined.chars().take(head_chars).collect();
    let tail: String = combined
        .chars()
        .rev()
        .take(tail_chars)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    let removed = combined
        .chars()
        .count()
        .saturating_sub(head_chars + tail_chars);
    let mut text = format!(
        "Warning: truncated output (original token count: {})\nTotal output lines: {}\n\n{head}…{} tokens truncated…{tail}",
        combined.chars().count().div_ceil(CHARS_PER_TOKEN),
        combined.lines().count(),
        removed.div_ceil(CHARS_PER_TOKEN),
    );
    let spill = spill_output(&combined);
    match &spill {
        Ok(path) => text.push_str(&format!(
            "\n\n[Full output: {path} (read with offset/limit)]"
        )),
        Err(error) => text.push_str(&format!("\n\n[Could not save the full output: {error}]")),
    }
    let mut truncated = vec![ContentItem::Text(text)];
    truncated.extend(
        items
            .into_iter()
            .filter(|item| matches!(item, ContentItem::Image { .. })),
    );
    (truncated, spill.ok())
}

fn spill_output(text: &str) -> Result<String, String> {
    let mut file = tempfile::Builder::new()
        .prefix("quickpi-codemode")
        .suffix(".txt")
        .tempfile()
        .map_err(|error| error.to_string())?;
    use std::io::Write;
    file.write_all(text.as_bytes())
        .map_err(|error| error.to_string())?;
    let (_file, path) = file.keep().map_err(|error| error.to_string())?;
    Ok(path.to_string_lossy().into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    struct FakeHost {
        tools: Vec<ToolSpec>,
        calls: Mutex<Vec<(String, Value)>>,
    }

    impl FakeHost {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                tools: vec![
                    ToolSpec {
                        name: "echo".into(),
                        description: "Echo the arguments back".into(),
                    },
                    ToolSpec {
                        name: "fail".into(),
                        description: "Always fails".into(),
                    },
                    ToolSpec {
                        name: "mcp__demo search".into(),
                        description: "A name that is not an identifier".into(),
                    },
                ],
                calls: Mutex::new(Vec::new()),
            })
        }
    }

    impl ToolHost for FakeHost {
        fn tools(&self) -> Vec<ToolSpec> {
            self.tools.clone()
        }

        fn call(&self, name: &str, args: Value) -> Result<Value, String> {
            self.calls
                .lock()
                .unwrap()
                .push((name.to_string(), args.clone()));
            match name {
                "echo" => Ok(args),
                "fail" => Err("the tool failed".into()),
                "mcp__demo search" => Ok(json!("searching")),
                other => Err(format!("unknown tool {other}")),
            }
        }
    }

    fn run_with(source: &str) -> ScriptResult {
        run(FakeHost::new(), source, RunOptions::default())
    }

    fn texts(result: &ScriptResult) -> Vec<String> {
        result
            .output
            .iter()
            .filter_map(|item| match item {
                ContentItem::Text(text) => Some(text.clone()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn text_and_a_returned_value_are_output() {
        let result = run_with("text(\"hello\"); return 1 + 1;");
        assert!(result.ok, "{:?}", result.error);
        assert_eq!(
            texts(&result),
            vec!["==> text 1/2 <==\nhello\n==> text 2/2 <==\n2"]
        );
    }

    #[test]
    fn a_tool_call_resolves_to_its_value() {
        let result = run_with("const value = await tools.echo({ x: 7 }); text(value.x);");
        assert!(result.ok, "{:?}", result.error);
        assert_eq!(texts(&result), vec!["7"]);
        assert_eq!(result.calls.len(), 1);
        assert_eq!(result.calls[0].name, "echo");
        assert_eq!(result.calls[0].status, "ok");
    }

    #[test]
    fn a_failed_call_rejects_and_can_be_caught() {
        let result = run_with("try { await tools.fail(); } catch (error) { text(error.message); }");
        assert!(result.ok, "{:?}", result.error);
        assert_eq!(texts(&result), vec!["the tool failed"]);
        assert_eq!(result.calls[0].status, "error");
    }

    #[test]
    fn all_settled_keeps_a_failing_call() {
        let result = run_with(
            "const results = await Promise.allSettled([tools.echo({}), tools.fail()]);\n\
             text(results.map((entry) => entry.status).join(\",\"));",
        );
        assert!(result.ok, "{:?}", result.error);
        assert_eq!(texts(&result), vec!["fulfilled,rejected"]);
    }

    #[test]
    fn a_tool_name_is_also_available_by_its_identifier() {
        let result = run_with("const value = await tools.mcp__demo_search({}); text(value);");
        assert!(result.ok, "{:?}", result.error);
        assert_eq!(texts(&result), vec!["searching"]);
    }

    #[test]
    fn every_text_item_is_numbered_when_there_is_more_than_one() {
        let result = run_with("text(\"a\"); text(\"b\");");
        assert!(result.ok, "{:?}", result.error);
        assert_eq!(
            texts(&result),
            vec!["==> text 1/2 <==\na\n==> text 2/2 <==\nb"]
        );
    }

    #[test]
    fn console_lines_follow_the_output() {
        let result = run_with("text(\"shown\"); console.log(\"a\", 1);");
        assert!(result.ok, "{:?}", result.error);
        assert_eq!(
            texts(&result),
            vec!["shown\n<console_output>\na 1\n</console_output>"]
        );
    }

    #[test]
    fn exit_keeps_the_output_and_succeeds() {
        let result = run_with("text(\"before\"); exit(); text(\"after\");");
        assert!(result.ok, "{:?}", result.error);
        assert_eq!(texts(&result), vec!["before"]);
    }

    #[test]
    fn a_script_error_is_reported_with_its_output() {
        let result = run_with("text(\"partial\"); throw new Error(\"boom\");");
        assert!(!result.ok);
        assert_eq!(result.error.as_ref().unwrap().kind, ErrorKind::Script);
        assert!(result.error.as_ref().unwrap().message.contains("boom"));
        assert_eq!(texts(&result), vec!["partial"]);
    }

    #[test]
    fn timeout_ms_stops_a_runaway_script() {
        let result = run_with("// @options: {\"timeout_ms\": 50}\nwhile (true) {}");
        assert!(!result.ok);
        assert_eq!(result.error.as_ref().unwrap().kind, ErrorKind::Timeout);
    }

    #[test]
    fn an_options_line_must_be_first_and_valid() {
        let late = run_with("text(\"a\");\n// @options: {\"timeout_ms\": 10}\ntext(\"b\");");
        assert!(!late.ok);
        assert_eq!(late.error.as_ref().unwrap().kind, ErrorKind::InvalidSource);
        assert!(late.error.as_ref().unwrap().message.contains("first line"));

        let unknown = run_with("// @options: {\"nope\": 1}\ntext(\"a\");");
        assert!(!unknown.ok);
        assert!(unknown.error.as_ref().unwrap().message.contains("nope"));

        let empty = run_with("   ");
        assert!(!empty.ok);
        assert_eq!(empty.error.as_ref().unwrap().kind, ErrorKind::InvalidSource);
    }

    #[test]
    fn a_long_output_is_truncated_and_spilled() {
        let result = run(
            FakeHost::new(),
            "for (let index = 0; index < 200; index++) text(\"0123456789\");",
            RunOptions {
                max_output_tokens: 20,
                ..RunOptions::default()
            },
        );
        assert!(result.ok, "{:?}", result.error);
        let text = texts(&result).join("\n");
        assert!(text.contains("Warning: truncated output"), "{text}");
        assert!(result.full_output_path.is_some());
        let path = result.full_output_path.unwrap();
        assert!(std::path::Path::new(&path).is_file());
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn the_caller_can_abort_a_run() {
        let abort = Arc::new(AtomicBool::new(true));
        let result = run(
            FakeHost::new(),
            "while (true) {}",
            RunOptions {
                abort,
                ..RunOptions::default()
            },
        );
        assert!(!result.ok);
        assert_eq!(result.error.as_ref().unwrap().kind, ErrorKind::Aborted);
    }

    #[test]
    fn identifiers_follow_pis_mapping() {
        assert_eq!(identifier("read"), "read");
        assert_eq!(identifier("mcp__demo__search"), "mcp__demo__search");
        assert_eq!(identifier("my-tool"), "my_tool");
        assert_eq!(identifier("1st"), "_st");
        assert_eq!(identifier(""), "_");
    }
}
